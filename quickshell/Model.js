// Defensive, pure presentation and wire model for the Quickshell surface.
// Every export is total over plain JSON values: malformed daemon/theme data
// must degrade here rather than throw inside the unsandboxed desktop shell.

// Keyboard and wheel nudges are five percent.
var LEVEL_STEP = 0.05
var MAX_BUFFER_FRAMES = 4096
var MAX_BUFFER_BYTES = 4194304

// The most rows the audio service has of each kind, and the most level
// readings in one frame. A model never holds more.
var MAX_ROWS = { channels: 16, mixes: 16, outputs: 256 }
var MAX_LEVELS = 48
// The most revisions kept since the last snapshot, removed rows included: one
// for the settings, one for each row a snapshot can bring, and one for each
// notification that can be buffered behind it.
var MAX_REVISIONS = 1 + 16 + 16 + 256 + MAX_BUFFER_FRAMES

function _array(value) { return Array.isArray(value) ? value : [] }
function _object(value) { return value && typeof value === "object" && !Array.isArray(value) ? value : {} }
function _isObject(value) { return value && typeof value === "object" && !Array.isArray(value) }
function _text(value, fallback) { return typeof value === "string" && value.length ? value : fallback }
function _finite(value, fallback) { return typeof value === "number" && isFinite(value) ? value : fallback }
function _revision(value) {
  return typeof value === "number" && isFinite(value) && Math.floor(value) === value &&
    value >= 0 && value <= Number.MAX_SAFE_INTEGER ? value : null
}
function clamp01(value, fallback) {
  return Math.max(0, Math.min(1, _finite(value, fallback === undefined ? 0 : fallback)))
}

// Small touchpad deltas accumulate to a conventional 120-unit notch and a
// sign change discards the opposite-direction remainder.
function wheelSteps(accumulator, delta) {
  delta = Math.max(-120, Math.min(120, delta))
  if (accumulator * delta < 0) accumulator = 0
  var total = accumulator + delta
  var steps = total < 0 ? Math.ceil(total / 120) : Math.floor(total / 120)
  return { steps: steps, remainder: total - steps * 120 }
}

function channelRows(channels) {
  var seen = {}, rows = []
  _array(channels).forEach(function (candidate) {
    var source = _object(candidate), id = _text(source.id, "")
    var seenKey = "$" + id
    if (!id || seen[seenKey]) return
    seen[seenKey] = true
    rows.push({
      id: id,
      name: _text(source.name, id),
      icon: _text(source.icon, "letter"),
      volume: clamp01(source.volume, 1),
      muted: source.muted === true,
      levelKey: "input:" + id
    })
  })
  return rows
}

function outputChannels(mixes, outputs) {
  var seen = {}, rows = []
  _array(mixes).forEach(function (candidate) {
    var source = _object(candidate), id = _text(source.id, "")
    var seenKey = "$" + id
    if (!id || seen[seenKey]) return
    seen[seenKey] = true
    var desiredOutput = typeof source.desiredOutput === "string" ? source.desiredOutput : ""
    var attachedOutput = typeof source.attachedOutput === "string" && source.attachedOutput.length
      ? source.attachedOutput : null
    var pinState = desiredOutput === "" ? "virtual" : "unavailable"
    if (attachedOutput !== null) {
      _array(outputs).some(function(candidate) {
        var output = _object(candidate)
        if (output.name !== attachedOutput) return false
        pinState = "pinned"
        return true
      })
    }
    rows.push({
      id: id,
      name: _text(source.name, id),
      icon: _text(source.icon, "letter"),
      volume: clamp01(source.volume, 1),
      muted: source.muted === true,
      monitored: source.monitored === true,
      virtualName: _text(source.virtualName, "Virtual capture source"),
      desiredOutput: desiredOutput,
      attachedOutput: attachedOutput,
      pinState: pinState
    })
  })
  return rows
}

// The bar's Output Channel. Nothing selected yet starts on the first Output
// Channel. A selection that disappears is repaired to monitored, else first.
function chooseSelectedOutputId(currentId, mixes) {
  var rows = outputChannels(mixes)
  if (!rows.length) return ""
  if (!currentId) return rows[0].id
  for (var i = 0; i < rows.length; i++) if (rows[i].id === currentId) return currentId
  for (var j = 0; j < rows.length; j++) if (rows[j].monitored) return rows[j].id
  return rows[0].id
}

function selectedOutputState(selectedId, mixes, outputs) {
  var options = outputChannels(mixes, outputs), selected = null
  for (var i = 0; i < options.length; i++) {
    if (options[i].id === selectedId) selected = options[i]
  }
  if (!selected) return {
    id: "", name: "", icon: "letter", volume: 0, muted: false, physical: false,
    available: false, physicalNode: "", pinnedLabel: "No Output Channel selected",
    pinState: "unavailable", levelKey: ""
  }
  if (selected.desiredOutput === "") return {
    id: selected.id, name: selected.name, icon: selected.icon,
    volume: selected.volume, muted: selected.muted,
    physical: false, available: true, physicalNode: "",
    pinnedLabel: selected.virtualName, pinState: "virtual",
    levelKey: "output:" + selected.id
  }
  if (selected.attachedOutput === null) return {
    id: selected.id, name: selected.name, icon: selected.icon,
    volume: selected.volume, muted: selected.muted,
    physical: true, available: false, physicalNode: selected.desiredOutput,
    pinnedLabel: "Unavailable — " + selected.desiredOutput,
    pinState: "unavailable", levelKey: ""
  }
  // An attached node absent from the output list is unavailable.
  var device = null
  _array(outputs).some(function (candidate) {
    var row = _object(candidate)
    if (row.name === selected.attachedOutput) { device = row; return true }
    return false
  })
  if (!device) return {
    id: selected.id, name: selected.name, icon: selected.icon,
    volume: selected.volume, muted: selected.muted,
    physical: true, available: false, physicalNode: selected.attachedOutput,
    pinnedLabel: "Unavailable — " + selected.attachedOutput,
    pinState: "unavailable", levelKey: ""
  }
  return {
    id: selected.id,
    name: selected.name,
    icon: selected.icon,
    volume: clamp01(device.volume, selected.volume),
    muted: typeof device.muted === "boolean" ? device.muted : selected.muted,
    physical: true,
    available: true,
    physicalNode: selected.attachedOutput,
    pinnedLabel: _text(device.description, selected.attachedOutput),
    pinState: "pinned",
    levelKey: "device:" + selected.id
  }
}

function levelKey(source) {
  var row = _object(source)
  if (row.kind === "input" && typeof row.channelId === "string" && row.channelId.length)
    return "input:" + row.channelId
  if (row.kind === "output" && typeof row.mixId === "string" && row.mixId.length)
    return "output:" + row.mixId
  if (row.kind === "device" && typeof row.mixId === "string" && row.mixId.length)
    return "device:" + row.mixId
  return ""
}

function _defaultSettings() {
  return {
    audio: { followDefaultOutput: true, pausePlaybackOnDeviceRemoval: false },
    bar: { showIcon: true, showMixName: true, showLevelMeter: true }
  }
}

function _settings(value) {
  var defaults = _defaultSettings(), source = _object(value)
  var audio = _object(source.audio), bar = _object(source.bar)
  return {
    audio: {
      followDefaultOutput: typeof audio.followDefaultOutput === "boolean"
        ? audio.followDefaultOutput : defaults.audio.followDefaultOutput,
      pausePlaybackOnDeviceRemoval: typeof audio.pausePlaybackOnDeviceRemoval === "boolean"
        ? audio.pausePlaybackOnDeviceRemoval : defaults.audio.pausePlaybackOnDeviceRemoval
    },
    bar: {
      showIcon: typeof bar.showIcon === "boolean" ? bar.showIcon : true,
      showMixName: typeof bar.showMixName === "boolean" ? bar.showMixName : true,
      showLevelMeter: typeof bar.showLevelMeter === "boolean" ? bar.showLevelMeter : true
    }
  }
}

function _settingsValid(value) {
  if (!_isObject(value) || !_isObject(value.audio) || !_isObject(value.bar)) return false
  return typeof value.audio.followDefaultOutput === "boolean" &&
    typeof value.audio.pausePlaybackOnDeviceRemoval === "boolean" &&
    typeof value.bar.showIcon === "boolean" &&
    typeof value.bar.showMixName === "boolean" &&
    typeof value.bar.showLevelMeter === "boolean"
}

function emptyState() {
  return {
    revision: 0,
    channels: [],
    mixes: [],
    outputs: [],
    settings: _defaultSettings(),
    entityRevisions: {},
    // The number of entries in entityRevisions, which is slow to count.
    revisionCount: 0,
    snapshotApplied: false,
    buffer: [],
    bufferBytes: 0
  }
}

function _state(value) {
  if (!_isObject(value)) return emptyState()
  if (!Array.isArray(value.channels)) value.channels = []
  if (!Array.isArray(value.mixes)) value.mixes = []
  if (!Array.isArray(value.outputs)) value.outputs = []
  if (!_isObject(value.settings)) value.settings = _defaultSettings()
  if (!_isObject(value.entityRevisions)) value.entityRevisions = {}
  if (_revision(value.revisionCount) === null)
    value.revisionCount = Object.keys(value.entityRevisions).length
  if (!Array.isArray(value.buffer)) value.buffer = []
  if (typeof value.bufferBytes !== "number" || !isFinite(value.bufferBytes) || value.bufferBytes < 0)
    value.bufferBytes = 0
  if (_revision(value.revision) === null) value.revision = 0
  value.snapshotApplied = value.snapshotApplied === true
  return value
}

function _validRows(value, key) {
  var rows = []
  var candidates = _array(value)
  for (var i = 0; i < candidates.length; i++) {
    var row = candidates[i]
    // Row-local degradation: malformed candidates are skipped without
    // discarding valid neighbours.
    if (!_isObject(row) || typeof row[key] !== "string" || !row[key].length) continue
    rows.push(row)
  }
  return rows
}

function _recordSnapshotRevisions(state, revision) {
  var revisions = { settings: revision }
  state.channels.forEach(function (row) { revisions["channel:" + row.id] = revision })
  state.mixes.forEach(function (row) { revisions["mix:" + row.id] = revision })
  state.outputs.forEach(function (row) { revisions["device:" + row.name] = revision })
  state.entityRevisions = revisions
  state.revisionCount = Object.keys(revisions).length
}

function applySnapshot(value, result) {
  var state = _state(value)
  if (!_isObject(result)) return { state: state, resnapshot: true, applied: false }
  var snapshot = result
  var revision = _revision(snapshot.revision)
  var channels = _validRows(snapshot.channels, "id")
  var mixes = _validRows(snapshot.mixes, "id")
  var outputs = _validRows(snapshot.outputs, "name")
  if (revision === null || channels.length > MAX_ROWS.channels ||
      mixes.length > MAX_ROWS.mixes || outputs.length > MAX_ROWS.outputs) {
    return { state: state, resnapshot: true, applied: false }
  }

  var buffered = state.buffer.slice()
  state.revision = revision
  state.channels = channels
  state.mixes = mixes
  state.outputs = outputs
  state.settings = _settings(snapshot.settings)
  state.snapshotApplied = true
  state.buffer = []
  state.bufferBytes = 0
  _recordSnapshotRevisions(state, revision)

  var resnapshot = false
  for (var i = 0; i < buffered.length; i++) {
    var replay = applyNotification(state, buffered[i])
    state = replay.state
    if (replay.overflow) return { state: state, resnapshot: true, applied: false }
    if (replay.resnapshot) resnapshot = true
  }
  return { state: state, resnapshot: resnapshot, applied: true }
}

function _structuralMethod(method) {
  return method === "channel.changed" || method === "channel.removed" ||
    method === "mix.changed" || method === "mix.removed" ||
    method === "device.outputChanged" || method === "device.outputRemoved" ||
    method === "settings.changed" || method === "mixer.invalidated"
}

function _frameBytes(msg, receivedBytes) {
  if (typeof receivedBytes === "number" && isFinite(receivedBytes) && receivedBytes >= 0)
    return receivedBytes
  var encoded
  try { encoded = JSON.stringify(msg) } catch (error) { return MAX_BUFFER_BYTES + 1 }
  return _utf8Bytes(typeof encoded === "string" ? encoded : "") + 1
}

function _replaceBy(rows, key, entity) {
  var next = rows.slice(), found = false
  for (var i = 0; i < next.length; i++) {
    if (_object(next[i])[key] === entity[key]) { next[i] = entity; found = true; break }
  }
  if (!found) next.push(entity)
  return next
}

function _removeBy(rows, key, id) {
  return rows.filter(function (candidate) { return _object(candidate)[key] !== id })
}

// _applyEntity and _applyRemoval return 1 for a change, 0 for an invalid
// member, -1 for one that is out of date and -2 for one that would take the
// model past a maximum, which leaves the model as it was.
function _applyEntity(state, revision, entityKey, collection, member, key) {
  var entity = _object(member), id = entity[key]
  if (typeof id !== "string" || !id.length) return 0
  var previous = _revision(state.entityRevisions[entityKey + id])
  if (previous !== null && revision < previous) return -1
  if (previous === null && state.revisionCount >= MAX_REVISIONS) return -2
  var rows = _replaceBy(state[collection], key, entity)
  if (rows.length > MAX_ROWS[collection]) return -2
  state[collection] = rows
  state.entityRevisions[entityKey + id] = revision
  if (previous === null) state.revisionCount += 1
  return 1
}

function _applyRemoval(state, revision, entityKey, collection, id, key) {
  if (typeof id !== "string" || !id.length) return 0
  var previous = _revision(state.entityRevisions[entityKey + id])
  if (previous !== null && revision < previous) return -1
  if (previous === null && state.revisionCount >= MAX_REVISIONS) return -2
  state[collection] = _removeBy(state[collection], key, id)
  state.entityRevisions[entityKey + id] = revision
  if (previous === null) state.revisionCount += 1
  return 1
}

// `overflow` is set when the message would take the model past a maximum. The
// connection must then be dropped.
function applyNotification(value, message, receivedBytes) {
  var state = _state(value), msg = _object(message), method = msg.method
  if (typeof method !== "string" || !_structuralMethod(method))
    return { state: state, resnapshot: false, changed: false }

  if (!state.snapshotApplied) {
    var bytes = _frameBytes(msg, receivedBytes)
    if (state.buffer.length >= MAX_BUFFER_FRAMES || state.bufferBytes + bytes > MAX_BUFFER_BYTES) {
      state.buffer = []
      state.bufferBytes = 0
      return { state: state, resnapshot: true, changed: false }
    }
    state.buffer.push(msg)
    state.bufferBytes += bytes
    return { state: state, resnapshot: false, changed: false }
  }

  var params = _object(msg.params), revision = _revision(params.revision)
  if (revision === null) return { state: state, resnapshot: true, changed: false }
  if (revision <= state.revision) {
    // The covering snapshot wins over every structural notification at or
    // below its revision. Per-key comparisons below govern later revisions.
    return { state: state, resnapshot: false, changed: false }
  }

  if (method === "mixer.invalidated") {
    return { state: state, resnapshot: true, changed: false }
  }

  var outcome = 0
  if (method === "channel.changed")
    outcome = _applyEntity(state, revision, "channel:", "channels", params.channel, "id")
  else if (method === "channel.removed")
    outcome = _applyRemoval(state, revision, "channel:", "channels", params.id, "id")
  else if (method === "mix.changed")
    outcome = _applyEntity(state, revision, "mix:", "mixes", params.mix, "id")
  else if (method === "mix.removed")
    outcome = _applyRemoval(state, revision, "mix:", "mixes", params.id, "id")
  else if (method === "device.outputChanged")
    outcome = _applyEntity(state, revision, "device:", "outputs", params.device, "name")
  else if (method === "device.outputRemoved")
    outcome = _applyRemoval(state, revision, "device:", "outputs", params.name, "name")
  else if (method === "settings.changed") {
    if (_settingsValid(params.settings)) {
      var previous = _revision(state.entityRevisions.settings)
      outcome = -1
      if (previous === null || revision >= previous) {
        state.settings = _settings(params.settings)
        state.entityRevisions.settings = revision
        outcome = 1
      }
    }
  }
  if (outcome === -2) return { state: state, resnapshot: false, changed: false, overflow: true }
  if (outcome === 0) return { state: state, resnapshot: true, changed: false }
  return { state: state, resnapshot: false, changed: outcome === 1 }
}

function _utf8Bytes(text) {
  if (!/[^\x00-\x7f]/.test(text)) return text.length
  var bytes = 0
  for (var i = 0; i < text.length; i++) {
    var code = text.charCodeAt(i)
    if (code < 0x80) bytes += 1
    else if (code < 0x800) bytes += 2
    else if (code >= 0xD800 && code <= 0xDBFF && i + 1 < text.length) {
      var low = text.charCodeAt(i + 1)
      if (low >= 0xDC00 && low <= 0xDFFF) { bytes += 4; i += 1 }
      else bytes += 3
    } else bytes += 3
  }
  return bytes
}

// What a connection holds between two reads: the text of the frame that has
// no newline yet, and its size in UTF-8 bytes.
function emptyFrame() { return { text: "", bytes: 0 } }

// Splits one read into frames. `held` is the last call's `held`, or
// emptyFrame() on a new connection. Returns the `lines` that `read` completes,
// without their newline, the frame to hold next, and whether a frame counted
// with its newline passed `maxBytes`. After that nothing is held, the rest of
// `read` is dropped, and the connection must be too.
//
// Only `read` is searched and counted. The text is appended, not joined from
// parts: the engine keeps a concatenation as a reference to its two halves.
function assembleFrames(held, read, maxBytes) {
  var lines = []
  var text = held.text
  var bytes = held.bytes
  var start = 0
  while (start < read.length) {
    var newline = read.indexOf("\n", start)
    var end = newline < 0 ? read.length : newline
    var part = read.slice(start, end)
    bytes += _utf8Bytes(part)
    if (bytes + 1 > maxBytes) return { lines: lines, held: emptyFrame(), overflow: true }
    text += part
    if (newline < 0) break
    lines.push(text)
    text = ""
    bytes = 0
    start = newline + 1
  }
  return { lines: lines, held: { text: text, bytes: bytes }, overflow: false }
}

// `maxNotificationBytes` is the smaller limit of a message with a method and no
// id. It is `maxBytes` when left out.
function classifyLine(text, maxBytes, maxNotificationBytes) {
  if (typeof text !== "string") return { kind: "protocol-failure", msg: null }
  var limit = typeof maxBytes === "number" && isFinite(maxBytes) && maxBytes >= 0
    ? maxBytes : 0
  var bytes = _utf8Bytes(text) + 1
  if (bytes > limit) return { kind: "protocol-failure", msg: null, bytes: bytes }
  var msg
  try { msg = JSON.parse(text) } catch (error) {
    return { kind: "protocol-failure", msg: null, bytes: bytes }
  }
  if (!_isObject(msg)) return { kind: "ignore", msg: msg, bytes: bytes }
  if (Object.prototype.hasOwnProperty.call(msg, "error") && msg.id === null)
    return { kind: "protocol-failure", msg: msg, bytes: bytes }
  if (Object.prototype.hasOwnProperty.call(msg, "id")) return { kind: "reply", msg: msg, bytes: bytes }
  if (typeof msg.method === "string" && bytes > maxNotificationBytes)
    return { kind: "protocol-failure", msg: null, bytes: bytes }
  if (typeof msg.method === "string" && _isObject(msg.params))
    return { kind: "notification", msg: msg, bytes: bytes }
  return { kind: "ignore", msg: msg, bytes: bytes }
}

function socketPath(runtimeDir) {
  return typeof runtimeDir === "string" && runtimeDir.length
    ? runtimeDir + "/myxstream-audio.sock" : ""
}

if (typeof module !== "undefined") module.exports = {
  LEVEL_STEP: LEVEL_STEP,
  MAX_LEVELS: MAX_LEVELS,
  wheelSteps: wheelSteps,
  channelRows: channelRows,
  outputChannels: outputChannels,
  chooseSelectedOutputId: chooseSelectedOutputId,
  selectedOutputState: selectedOutputState,
  levelKey: levelKey,
  clamp01: clamp01,
  emptyState: emptyState,
  applySnapshot: applySnapshot,
  applyNotification: applyNotification,
  emptyFrame: emptyFrame,
  assembleFrames: assembleFrames,
  classifyLine: classifyLine,
  socketPath: socketPath
}
