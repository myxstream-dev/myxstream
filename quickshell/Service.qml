pragma ComponentBehavior: Bound
import QtQuick
import Quickshell
import Quickshell.Io
import "Model.js" as Model

// The myXstream JSON-RPC client service owns the Unix-socket connection and
// the cached model consumed by the bar. keepLoaded in manifest.json keeps this
// instance and its levels subscription alive while the popup is closed.
//
// Everything here runs unsandboxed inside omarchy-shell: an uncaught exception
// takes the user's desktop shell down. Daemon data is untrusted, so every
// access is type-checked and no signal handler lets an exception escape.
Item {
  id: root

  property var shell: null

  // Public module contract.
  property bool connected: false
  property int revision: 0
  property var channels: []
  property var mixes: []
  property var outputs: []
  property var settings: ({
    audio: { followDefaultOutput: true, pausePlaybackOnDeviceRemoval: false },
    bar: { showIcon: true, showMixName: true, showLevelMeter: true }
  })
  property var levels: ({})
  property bool levelsWanted: false

  signal snapshotApplied()
  signal structureChanged()

  readonly property string socketPath: Model.socketPath(Quickshell.env("XDG_RUNTIME_DIR"))

  property var _state: Model.emptyState()
  property int _nextId: 1
  property var _pending: ({})
  property var _activeSock: null
  property var _held: Model.emptyFrame()
  readonly property int _maxFrameBytes: 4194304
  // The audio daemon sends no notification above 64 KiB. Its ASCII form is at
  // most three times as long.
  readonly property int _maxRawNotificationBytes: 65536
  readonly property int _maxAsciiNotificationBytes: 196608
  property int _maxNotificationBytes: _maxAsciiNotificationBytes
  property bool _protocolWarningLogged: false
  property bool _runtimeWarningLogged: false
  property bool _snapshotInFlight: false
  property bool _snapshotQueued: false

  property int _retryInterval: 1000
  readonly property int _retryIntervalMin: 1000
  readonly property int _retryIntervalMax: 30000

  function _isObject(value) {
    return value && typeof value === "object" && !Array.isArray(value)
  }

  function _finiteJson(value, depth) {
    if (depth > 128) return false
    if (value === null || typeof value === "string" || typeof value === "boolean") return true
    if (typeof value === "number") return isFinite(value)
    if (Array.isArray(value)) {
      for (let i = 0; i < value.length; i++) {
        if (!_finiteJson(value[i], depth + 1)) return false
      }
      return true
    }
    if (!_isObject(value)) return false
    for (const key in value) {
      if (!_finiteJson(value[key], depth + 1)) return false
    }
    return true
  }

  function _utf8Bytes(text) {
    let bytes = 0
    for (let i = 0; i < text.length; i++) {
      const code = text.charCodeAt(i)
      if (code < 0x80) bytes += 1
      else if (code < 0x800) bytes += 2
      else if (code >= 0xD800 && code <= 0xDBFF && i + 1 < text.length) {
        const low = text.charCodeAt(i + 1)
        if (low >= 0xDC00 && low <= 0xDFFF) { bytes += 4; i += 1 }
        else bytes += 3
      } else bytes += 3
    }
    return bytes
  }

  function _callOnSocket(sock, requireConnected, method, params, onResult, onError) {
    if (!sock || !sock.connected || (requireConnected && !root.connected)) return false
    var safeParams = root._isObject(params) ? params : ({})
    if (typeof method !== "string" || !method.length || !root._finiteJson(safeParams, 0))
      return false

    var id = root._nextId++
    var frame
    try {
      frame = JSON.stringify({
        jsonrpc: "2.0", id: id, method: method, params: safeParams
      })
    } catch (error) {
      return false
    }
    if (typeof frame !== "string") return false
    if (root._utf8Bytes(frame) + 1 > 1048576) {
      if (typeof onError === "function") {
        try {
          onError({
            code: -32600,
            message: "The request exceeds the frame size limit.",
            data: { kind: "limit_exceeded", limit: 1048576 }
          })
        } catch (error) {}
      }
      return false
    }

    if (onResult || onError) root._pending[id] = { result: onResult, error: onError }
    try {
      sock.write(frame + "\n")
      sock.flush()
      return true
    } catch (error) {
      // A write racing a disconnect is ordinary. Drop its callback; a fresh
      // connection will resubscribe and resnapshot rather than replay it.
      delete root._pending[id]
      return false
    }
  }

  // Requests are never queued while disconnected. onResult and onError are
  // kept separately so an RPC error can roll back an optimistic edit without
  // being confused with a successful result whose members happen to be absent.
  function call(method, params, onResult, onError) {
    return root._callOnSocket(root._activeSock, true, method, params, onResult, onError)
  }

  function setLevelsSubscribed(on) {
    var wanted = on === true
    if (root.levelsWanted === wanted) return
    root.levelsWanted = wanted
    root.call(wanted ? "system.subscribe" : "system.unsubscribe", { topics: ["levels"] })
    if (!wanted) root.levels = ({})
  }

  function _syncPublic(resetRevision) {
    const state = root._state
    root.channels = Array.isArray(state.channels) ? state.channels : []
    root.mixes = Array.isArray(state.mixes) ? state.mixes : []
    root.outputs = Array.isArray(state.outputs) ? state.outputs : []
    root.settings = root._isObject(state.settings) ? state.settings : Model.emptyState().settings
    let observedRevision = state.revision
    if (root._isObject(state.entityRevisions)) {
      for (const key in state.entityRevisions) {
        const candidate = state.entityRevisions[key]
        if (typeof candidate === "number" && isFinite(candidate))
          observedRevision = Math.max(observedRevision, candidate)
      }
    }
    if (typeof observedRevision === "number" && isFinite(observedRevision)) {
      root.revision = resetRevision === true
        ? observedRevision : Math.max(root.revision, observedRevision)
    }
  }

  function _prepareForSnapshot() {
    root._state.snapshotApplied = false
    root._state.buffer = []
    root._state.bufferBytes = 0
  }

  function _finishSnapshot(result) {
    root._snapshotInFlight = false
    var applied
    try {
      applied = Model.applySnapshot(root._state, result)
    } catch (error) {
      applied = { state: root._state, resnapshot: true, applied: false }
    }
    if (applied && root._isObject(applied.state)) root._state = applied.state
    if (!applied || applied.applied !== true) {
      root._protocolFailure()
      return
    }
    root._syncPublic(true)
    root.snapshotApplied()
    root.structureChanged()
    if (applied && applied.resnapshot === true) root._snapshotQueued = true
    root._runQueuedSnapshot()
  }

  function _failSnapshot(errorObject) {
    root._snapshotInFlight = false
    // A connection-wide failure may itself fail this pending callback after
    // _onDisconnected; avoid recursively failing an already-dead connection.
    if (root.connected) root._protocolFailure(errorObject)
  }

  // A service from before this request answers that it has no such method. Its
  // frames may hold a character that is cut between two reads.
  function _failAsciiFrames(errorObject) {
    // A connection-wide failure fails this pending callback too.
    if (!root.connected) return
    if (root._isObject(errorObject) && errorObject.code === -32601) {
      root._maxNotificationBytes = root._maxRawNotificationBytes
      console.warn("myXstream bar: the audio daemon cannot send ASCII frames; a name may show a damaged character")
    } else root._protocolFailure(errorObject)
  }

  function _runQueuedSnapshot() {
    if (!root._snapshotQueued || root._snapshotInFlight || !root.connected) return
    root._snapshotQueued = false
    root._requestSnapshot()
  }

  function _requestSnapshot() {
    if (!root.connected) return
    if (root._snapshotInFlight) {
      root._snapshotQueued = true
      return
    }
    root._snapshotInFlight = true
    root._prepareForSnapshot()
    if (!root.call("mixer.snapshot", {}, root._finishSnapshot, root._failSnapshot))
      root._snapshotInFlight = false
  }

  function _onConnected(sock) {
    root._activeSock = sock
    root._held = Model.emptyFrame()
    root._maxNotificationBytes = root._maxAsciiNotificationBytes
    root._retryInterval = root._retryIntervalMin
    root._nextId = 1
    root._pending = ({})
    root._protocolWarningLogged = false
    root._snapshotInFlight = false
    root._snapshotQueued = false
    root._prepareForSnapshot()

    // These calls are intentionally adjacent in the same signal handler. The
    // event loop cannot deliver a reply between them, so all three frames are
    // on the wire before any reply is read, with ids 1 to 3 on every
    // connection. The first makes every frame sent back plain ASCII, which a
    // read boundary cannot damage.
    var topics = ["mixer", "devices"]
    if (root.levelsWanted) topics.push("levels")
    var asked = root._callOnSocket(
      sock, false, "system.asciiFrames", {}, null, root._failAsciiFrames)
    var subscribed = asked && root._callOnSocket(sock, false, "system.subscribe", { topics: topics })
    root._snapshotInFlight = true
    var requested = subscribed && root._callOnSocket(
      sock, false, "mixer.snapshot", {}, root._finishSnapshot, root._failSnapshot)
    if (!subscribed || !requested) {
      root._snapshotInFlight = false
      root._protocolFailure()
      return
    }
    root.connected = true
  }

  function _onDisconnected(sock) {
    if (root._activeSock && sock && root._activeSock !== sock) return
    root._activeSock = null
    root._held = Model.emptyFrame()
    root.connected = false
    root.levels = ({})
    root._pending = ({})
    root._snapshotInFlight = false
    root._snapshotQueued = false
    root._state.snapshotApplied = false
    root._state.buffer = []
    root._state.bufferBytes = 0
  }

  function _protocolFailure(errorObject) {
    if (!root._protocolWarningLogged) {
      root._protocolWarningLogged = true
      console.warn("myXstream bar: invalid audio daemon frame; reconnecting")
    }
    const pendingCalls = root._pending
    // Do not recreate the Socket here. Mark the service disconnected and let
    // the ordinary retry timer destroy this attempt on its next tick.
    root._onDisconnected(root._activeSock)
    for (const id in pendingCalls) {
      const pending = pendingCalls[id]
      try {
        if (root._isObject(pending) && typeof pending.error === "function")
          pending.error(errorObject)
      } catch (error) {}
    }
  }

  function _receiveReply(msg) {
    var id = msg.id
    if (!Object.prototype.hasOwnProperty.call(root._pending, id)) return
    var pending = root._pending[id]
    if (!pending || !root._isObject(pending)) return
    delete root._pending[id]
    try {
      if (Object.prototype.hasOwnProperty.call(msg, "error")) {
        if (!root._isObject(msg.error)) {
          root._protocolFailure()
        } else if (typeof pending.error === "function") {
          pending.error(msg.error)
        }
      } else if (Object.prototype.hasOwnProperty.call(msg, "result")) {
        if (typeof pending.result === "function") pending.result(msg.result)
      } else {
        root._protocolFailure()
      }
    } catch (error) {
      // Callbacks are plugin code too; a bad callback must not crash the shell.
    }
  }

  function _receiveLevels(params) {
    if (!root._isObject(params) || !Array.isArray(params.readings)) return
    const readings = params.readings
    const next = ({})
    for (let i = 0; i < readings.length; i++) {
      const reading = readings[i]
      if (!root._isObject(reading) || typeof reading.peak !== "number" || !isFinite(reading.peak) ||
          typeof reading.rms !== "number" || !isFinite(reading.rms) ||
          typeof reading.heldPeak !== "number" || !isFinite(reading.heldPeak)) continue
      const key = Model.levelKey(reading.source)
      if (!key) continue
      const rms = Model.clamp01(reading.rms, 0)
      const peak = Model.clamp01(reading.peak, rms)
      const held = Model.clamp01(reading.heldPeak, peak)
      next[key] = { peak: peak, rms: rms, heldPeak: held }
    }
    if (Object.keys(next).length > Model.MAX_LEVELS) {
      root._protocolFailure()
      return
    }
    root.levels = next
  }

  function _receiveNotification(msg, frameBytes) {
    if (msg.method === "meter.levels") {
      if (root.levelsWanted) root._receiveLevels(msg.params)
      return
    }

    const beforeChannels = root._state.channels
    const beforeMixes = root._state.mixes
    const beforeOutputs = root._state.outputs
    const beforeSettings = root._state.settings
    let applied
    try {
      applied = Model.applyNotification(root._state, msg, frameBytes)
    } catch (error) {
      applied = { state: root._state, resnapshot: true }
    }
    if (!applied || !root._isObject(applied.state)) return
    root._state = applied.state
    if (applied.overflow === true) {
      root._protocolFailure()
      return
    }
    const changed = beforeChannels !== root._state.channels || beforeMixes !== root._state.mixes ||
      beforeOutputs !== root._state.outputs || beforeSettings !== root._state.settings
    if (changed) {
      const observed = root._isObject(msg.params) ? msg.params.revision : null
      root._syncPublic(false)
      if (typeof observed === "number" && isFinite(observed))
        root.revision = Math.max(root.revision, observed)
      root.structureChanged()
    }
    if (msg.method === "mixer.invalidated" && applied.resnapshot === true &&
        root._isObject(msg.params) && typeof msg.params.revision === "number" &&
        isFinite(msg.params.revision))
      root.revision = Math.max(root.revision, msg.params.revision)
    if (applied.resnapshot === true) root._requestSnapshot()
  }

  // One read of the socket: any number of frames, the first and the last of
  // which may be partial. A failed connection's socket stays open until the
  // retry timer replaces it, and what it still delivers is dropped here.
  function _receiveRead(sock, read) {
    if (!root.connected || sock !== root._activeSock) return
    const assembled = Model.assembleFrames(root._held, read, root._maxFrameBytes)
    // Stored before the frames are handled: a failure among them resets it.
    root._held = assembled.held
    for (const line of assembled.lines) root._receive(line)
    if (assembled.overflow && root.connected) root._protocolFailure(null)
  }

  function _receive(line) {
    if (line === "") return
    if (!root.connected) return
    var classified
    try { classified = Model.classifyLine(line, root._maxFrameBytes, root._maxNotificationBytes) }
    catch (error) { classified = { kind: "protocol-failure", msg: null } }
    if (!classified || classified.kind === "ignore") return
    if (classified.kind === "protocol-failure") {
      root._protocolFailure(root._isObject(classified.msg) ? classified.msg.error : null)
      return
    }
    if (classified.kind === "reply") {
      root._receiveReply(classified.msg)
      return
    }
    if (classified.kind === "notification") root._receiveNotification(classified.msg, classified.bytes)
  }

  // The Socket is rebuilt from scratch on every attempt. Quickshell's Socket
  // clears its internal QLocalSocket only after a connection that succeeded
  // later disconnects; an object whose first attempt failed cannot be toggled
  // into a second attempt. Loader recreation gives every retry a fresh socket.
  //
  // _activeSock is assigned from the Socket's own handler, not Loader.item.
  // A local connection can complete during construction, before Loader.item is
  // assigned, and the first subscribe/snapshot frames would otherwise vanish.
  Loader {
    id: sockLoader
    active: root.socketPath !== ""

    sourceComponent: Component {
      Socket {
        id: sock
        path: root.socketPath
        connected: true

        // The empty marker hands over each read as it arrives. With a marker
        // the parser itself would hold an unterminated frame, without a limit.
        parser: SplitParser {
          splitMarker: ""
          onRead: function(data) {
            try { root._receiveRead(sock, data) } catch (error) { root._protocolFailure() }
          }
        }

        onConnectionStateChanged: {
          try {
            if (sock.connected) root._onConnected(sock)
            else root._onDisconnected(sock)
          } catch (error) {
            root._onDisconnected(sock)
          }
        }

        // Never set sock.connected=false here. For an attempt that never
        // connected, Quickshell's disconnecting flag would remain stuck. The
        // timer destroys this object and constructs the next fresh attempt.
        onError: function(error) {
          try { root._onDisconnected(sock) } catch (ignored) {}
        }
      }
    }
  }

  // Frozen reconnect cadence: 1, 2, 4, 8, 16, 30 seconds, capped at 30,
  // reset on connect and grown only when the newly-created attempt failed.
  Timer {
    id: reconnectTimer
    interval: root._retryInterval
    repeat: true
    running: root.socketPath !== "" && !root.connected
    onTriggered: {
      sockLoader.active = false
      sockLoader.active = true
      if (!root.connected)
        root._retryInterval = Math.min(root._retryInterval * 2, root._retryIntervalMax)
    }
  }

  Component.onCompleted: {
    if (root.socketPath === "" && !root._runtimeWarningLogged) {
      root._runtimeWarningLogged = true
      console.warn("myXstream bar: XDG_RUNTIME_DIR is empty; audio service disabled")
    }
  }
}
