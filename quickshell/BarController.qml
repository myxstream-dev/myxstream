import QtQuick
import "Model.js" as Model

Item {
  id: root

  property var service: null
  property bool opened: false
  property bool showIcon: true
  property bool showLevelMeter: true
  readonly property string mutedText: "Muted"
  readonly property string unavailableText: "Unavailable"

  readonly property bool connected: service?.connected ?? false
  property string selectedOutputId: ""
  readonly property var outputOptions: Model.outputChannels(
    service ? service.mixes : [], service ? service.outputs : [])
  readonly property var selectedOutput: {
    var state = Model.selectedOutputState(selectedOutputId,
      service ? service.mixes : [], service ? service.outputs : [])
    if (!state.id) return null
    state.meter = meterFor(state.levelKey)
    return state
  }
  readonly property var normalizedInputs: Model.channelRows(service ? service.channels : [])
  property var inputKeys: []
  property var pendingLevels: ({})
  property var pendingMutes: ({})
  property var queuedLevelWrites: ({})
  property var levelWriteOrder: []
  property string activeLevelWriteKey: ""
  property bool cursorActive: false
  property string cursorRowId: ""
  readonly property var valueTextByRowId: {
    const values = ({})
    if (selectedOutput) {
      const outputKey = pendingKey("output", selectedOutput.id)
      const outputValue = pendingLevels[outputKey]
      const outputMuted = pendingMutes[outputKey]
      values["output:" + selectedOutput.id] = formatLevelText(
        outputValue === undefined ? selectedOutput.volume : outputValue,
        outputMuted === undefined ? selectedOutput.muted : outputMuted,
        selectedOutput.available !== false)
    }
    for (let index = 0; index < normalizedInputs.length; index++) {
      const row = normalizedInputs[index]
      const inputKey = pendingKey("input", row.id)
      const inputValue = pendingLevels[inputKey]
      const inputMuted = pendingMutes[inputKey]
      values["input:" + row.id] = formatLevelText(
        inputValue === undefined ? row.volume : inputValue,
        inputMuted === undefined ? row.muted : inputMuted, true)
    }
    return values
  }
  property int wheelAccumulator: 0
  property string wheelRowId: ""

  readonly property bool hasStructure: outputOptions.length > 0 || inputKeys.length > 0
  readonly property bool startActionAvailable: !connected && !hasStructure
  readonly property string productName: "myXstream"
  readonly property string statusText: connected ? "AUDIOD · CONNECTED" : "AUDIOD · DISCONNECTED"
  readonly property string waitingText: "Waiting for audiod…"
  readonly property string startActionText: "Start myxstream-audiod"
  readonly property string openActionName: "Open myXstream"
  readonly property string outputSectionLabel: "OUTPUT"
  readonly property string inputsSectionLabel: "INPUTS"
  readonly property string noOutputsText: "No Output Channels"
  // Escape closes, unadvertised.
  readonly property string keyHint: "↑↓ rows · h / l level · m mutes"
  readonly property alias focusRowId: root.cursorRowId
  readonly property alias focusVisible: root.cursorActive
  readonly property real levelStep: Model.LEVEL_STEP

  readonly property var outputRow: makeOutputRow()
  readonly property var deviceRows: makeDeviceRows()
  readonly property var inputRows: makeInputRows()
  readonly property bool selectedOutputShownMuted: {
    if (!selectedOutput) return true
    var pending = pendingMutes[pendingKey("output", selectedOutput.id)]
    return pending === undefined ? selectedOutput.muted : pending
  }

  signal cursorMoved()

  // The core owns user-visible value copy and formatting; panel skins render
  // valueTextByRowId verbatim.
  function formatLevelText(value, muted, available) {
    if (available === false) return unavailableText
    if (muted === true) return mutedText
    return Math.round(Model.clamp01(Number(value) || 0) * 100) + "%"
  }

  function meterReading(levelKey) {
    if (!connected || !levelKey) return ({ peak: 0, held: 0 })
    var meter = service ? (service.levels || {})[levelKey] : null
    var peak = meter ? meter.peak : 0
    var held = meter ? meter.heldPeak : 0
    return {
      peak: typeof peak === "number" && isFinite(peak) ? Model.clamp01(peak) : 0,
      held: typeof held === "number" && isFinite(held) ? Model.clamp01(held) : 0
    }
  }

  function meterFor(levelKey) { return meterReading(levelKey).peak }

  function shownLevel(kind, id, fallback) {
    var pending = pendingLevels[pendingKey(kind, id)]
    return pending === undefined ? Model.clamp01(fallback) : Model.clamp01(pending)
  }

  function shownMuted(kind, id, fallback) {
    var pending = pendingMutes[pendingKey(kind, id)]
    return pending === undefined ? fallback === true : pending === true
  }

  function makeOutputRow() {
    if (!selectedOutput) return null
    var muted = shownMuted("output", selectedOutput.id, selectedOutput.muted)
    var meter = meterReading(selectedOutput.levelKey)
    return {
      rowId: "output:" + selectedOutput.id, kind: "output", id: selectedOutput.id,
      name: selectedOutput.name, icon: selectedOutput.icon || "letter",
      value: shownLevel("output", selectedOutput.id, selectedOutput.volume),
      muted: muted, available: selectedOutput.available !== false,
      level: muted || !connected ? 0 : meter.peak,
      held: muted || !connected ? 0 : meter.held,
      meta: metaText(selectedOutput.pinState)
    }
  }

  // Only an absent chosen device is labelled; a bound, present device is the
  // normal state.
  function metaText(pinState) {
    return pinState === "unavailable" ? "Unavailable" : ""
  }

  function makeDeviceRows() {
    return outputOptions.map(function(row) {
      return {
        id: row.id, name: row.name, icon: row.icon || "letter",
        selected: row.id === selectedOutputId,
        available: row.pinState !== "unavailable",
        meta: metaText(row.pinState)
      }
    })
  }

  function makeInputRows() {
    return normalizedInputs.map(function(row) {
      var muted = shownMuted("input", row.id, row.muted)
      var meter = meterReading(row.levelKey)
      return {
        rowId: "input:" + row.id, kind: "input", id: row.id,
        name: row.name, icon: row.icon || "letter",
        value: shownLevel("input", row.id, row.volume), muted: muted,
        level: muted || !connected ? 0 : meter.peak,
        held: muted || !connected ? 0 : meter.held
      }
    })
  }

  function repairSelection() {
    var repaired = Model.chooseSelectedOutputId(selectedOutputId, service ? service.mixes : [])
    if (repaired !== selectedOutputId) selectedOutputId = repaired
    syncInputKeys()
    clampCursor()
  }

  function syncInputKeys() {
    var previousRows = rowIds()
    var previousIndex = previousRows.indexOf(cursorRowId)
    var keys = normalizedInputs.map(function(row) { return row.id })
    if (JSON.stringify(keys) === JSON.stringify(inputKeys)) return
    inputKeys = keys
    var rows = rowIds()
    if (rows.length && rows.indexOf(cursorRowId) < 0 && previousIndex >= 0)
      cursorRowId = rows[Math.min(previousIndex, rows.length - 1)]
  }

  function inputForId(id) {
    for (let i = 0; i < normalizedInputs.length; i++) {
      if (normalizedInputs[i].id !== id) continue
      const row = Object.assign({}, normalizedInputs[i])
      row.meter = row.muted ? 0 : meterFor(row.levelKey)
      return row
    }
    return null
  }

  function pendingKey(kind, id) { return kind + ":" + id }
  function setPending(mapName, kind, id, value) {
    var next = Object.assign({}, root[mapName])
    next[pendingKey(kind, id)] = value
    root[mapName] = next
  }
  function clearPending() {
    pendingLevels = ({}); pendingMutes = ({})
    queuedLevelWrites = ({}); levelWriteOrder = []
    activeLevelWriteKey = ""
    levelWriteTimer.stop()
  }
  function removePending(mapName, key) {
    if (root[mapName][key] === undefined) return
    var next = Object.assign({}, root[mapName])
    delete next[key]
    root[mapName] = next
  }
  function reconcilePending() {
    const nextLevels = Object.assign({}, pendingLevels)
    const nextMutes = Object.assign({}, pendingMutes)
    for (const key in nextLevels) {
      const split = key.indexOf(":")
      const kind = key.slice(0, split)
      const id = key.slice(split + 1)
      const row = kind === "output" ? selectedOutput : inputForId(id)
      if (!row || row.id !== id || Math.abs(row.volume - nextLevels[key]) < 0.001)
        delete nextLevels[key]
    }
    for (const muteKey in nextMutes) {
      const muteSplit = muteKey.indexOf(":")
      const muteKind = muteKey.slice(0, muteSplit)
      const muteId = muteKey.slice(muteSplit + 1)
      const muteRow = muteKind === "output" ? selectedOutput : inputForId(muteId)
      if (!muteRow || muteRow.id !== muteId || muteRow.muted === nextMutes[muteKey])
        delete nextMutes[muteKey]
    }
    pendingLevels = nextLevels
    pendingMutes = nextMutes
  }

  // A reply settles the write it answers. A physical output reads back at
  // two decimals (`wpctl get-volume`; crates/myxstream-pw/src/devices/
  // wpctl.rs `state`), so waiting for the daemon value to equal the written
  // one within 0.001 would never end after a drag and the row would ignore
  // every later device change. The commit's notifications precede its reply,
  // so either reply leaves the daemon value in the model:
  // drop the pending value unless the row has a newer one.
  function settleLevelWrite(key) {
    if (queuedLevelWrites[key] === undefined) removePending("pendingLevels", key)
    finishLevelWrite(key)
  }
  // Mutes follow the same rule: a success reply drops the pending mute it
  // wrote; a newer toggle in flight keeps its own.
  function settleMute(key, value) {
    if (pendingMutes[key] === value) removePending("pendingMutes", key)
  }

  function rowIds() {
    const rows = []
    if (selectedOutput) rows.push("output:" + selectedOutput.id)
    for (let i = 0; i < inputKeys.length; i++) rows.push("input:" + inputKeys[i])
    return rows
  }
  function clampCursor() {
    var rows = rowIds()
    if (!rows.length) { cursorRowId = ""; cursorActive = false; return }
    if (rows.indexOf(cursorRowId) < 0) cursorRowId = rows[0]
  }
  function moveCursor(delta) {
    var rows = rowIds()
    if (!rows.length) return
    var index = rows.indexOf(cursorRowId)
    if (index < 0) index = 0
    cursorRowId = rows[Math.max(0, Math.min(rows.length - 1, index + delta))]
    cursorActive = true
    cursorMoved()
  }
  function focusRow(rowId) {
    if (rowIds().indexOf(rowId) < 0) return
    cursorRowId = rowId
    cursorActive = true
  }
  function rowParts(rowId) {
    var split = String(rowId || "").indexOf(":")
    return split < 0 ? ["", ""]
      : [rowId.slice(0, split), rowId.slice(split + 1)]
  }
  function setLevel(rowId, value) {
    var parts = rowParts(rowId)
    commitLevel(parts[1], parts[0], value)
  }
  function toggleMute(rowId) {
    var parts = rowParts(rowId)
    requestMute(parts[1], parts[0])
  }
  function nudgeRow(rowId, steps) {
    var parts = rowParts(rowId)
    var row = parts[0] === "output" ? selectedOutput
      : (parts[0] === "input" ? inputForId(parts[1]) : null)
    if (!row || !connected || (parts[0] === "output" && row.available === false)) return
    var key = pendingKey(parts[0], parts[1])
    var current = pendingLevels[key]
    if (current === undefined) current = row.volume
    commitLevel(parts[1], parts[0], current + Number(steps) * Model.LEVEL_STEP)
  }
  function nudgeCursor(steps) {
    if (rowIds().indexOf(cursorRowId) < 0) return
    cursorActive = true
    nudgeRow(cursorRowId, steps)
  }
  function wheelLevel(rowId, angleDeltaY) {
    if (wheelRowId !== rowId) {
      wheelRowId = rowId
      wheelAccumulator = 0
    }
    var result = Model.wheelSteps(wheelAccumulator, Number(angleDeltaY) || 0)
    wheelAccumulator = result.remainder
    if (result.steps) nudgeRow(rowId, result.steps)
  }
  function hoverCursor(id, kind) { cursorRowId = kind + ":" + id; cursorActive = true }
  function cursorParts() {
    var split = cursorRowId.indexOf(":")
    return split < 0 ? ["", ""] : [cursorRowId.slice(0, split), cursorRowId.slice(split + 1)]
  }
  function cursorRow() {
    var parts = cursorParts()
    if (parts[0] === "output") return selectedOutput
    if (parts[0] === "input") return inputForId(parts[1])
    return null
  }
  function adjustCursor(delta) {
    var parts = cursorParts(), row = cursorRow()
    if (!row || !connected || (parts[0] === "output" && row.available === false)) return
    var key = pendingKey(parts[0], parts[1])
    var current = pendingLevels[key]
    if (current === undefined) current = row.volume
    commitLevel(parts[1], parts[0], current + delta)
  }
  function toggleCursorMute() {
    var parts = cursorParts(), row = cursorRow()
    if (!row || !connected || (parts[0] === "output" && row.available === false)) return
    requestMute(parts[1], parts[0])
  }

  function commitLevel(id, kind, value) {
    if (!service || !connected) return
    var numeric = Number(value)
    if (!isFinite(numeric)) return
    var clamped = Model.clamp01(numeric)
    var method = "", params = ({})
    if (kind === "output") {
      if (!selectedOutput || selectedOutput.id !== id || selectedOutput.available === false) return
      method = selectedOutput.physical === true ? "mix.setOutputVolume" : "mix.update"
      params = selectedOutput.physical === true
        ? { mixId: id, volume: clamped } : { id: id, volume: clamped }
    } else if (kind === "input") {
      if (!inputForId(id)) return
      method = "channel.update"
      params = { id: id, volume: clamped }
    } else {
      return
    }
    setPending("pendingLevels", kind, id, clamped)
    queueLevelWrite(pendingKey(kind, id), method, params)
  }

  function queueLevelWrite(key, method, params) {
    var writes = Object.assign({}, queuedLevelWrites)
    var isNew = writes[key] === undefined
    writes[key] = { key: key, method: method, params: params }
    queuedLevelWrites = writes
    if (isNew) levelWriteOrder = levelWriteOrder.concat([key])
    if (!activeLevelWriteKey && !levelWriteTimer.running) levelWriteTimer.start()
  }

  function finishLevelWrite(key) {
    if (activeLevelWriteKey === key) activeLevelWriteKey = ""
    if (levelWriteOrder.length) levelWriteTimer.restart()
  }

  function flushLevelWrite() {
    if (activeLevelWriteKey || !levelWriteOrder.length || !service || !connected) return
    const key = levelWriteOrder[0]
    levelWriteOrder = levelWriteOrder.slice(1)
    const write = queuedLevelWrites[key]
    const writes = Object.assign({}, queuedLevelWrites)
    delete writes[key]
    queuedLevelWrites = writes
    if (!write) {
      if (levelWriteOrder.length) levelWriteTimer.restart()
      return
    }
    activeLevelWriteKey = key
    // On error and on success alike (settleLevelWrite) a newer queued value
    // wins.
    const accepted = service.call(write.method, write.params, function() {
      root.settleLevelWrite(key)
    }, function() {
      root.settleLevelWrite(key)
    })
    if (accepted === false) {
      const refusedWrites = Object.assign({}, queuedLevelWrites)
      if (refusedWrites[key] === undefined) {
        refusedWrites[key] = write
        queuedLevelWrites = refusedWrites
        levelWriteOrder = [key].concat(levelWriteOrder)
      }
      activeLevelWriteKey = ""
    }
  }

  Timer {
    id: levelWriteTimer
    interval: 50
    repeat: false
    onTriggered: root.flushLevelWrite()
  }

  function requestMute(id, kind) {
    if (!service || !connected) return
    var key = pendingKey(kind, id)
    var row = kind === "output" ? selectedOutput : (kind === "input" ? inputForId(id) : null)
    if (!row || row.id !== id || (kind === "output" && row.available === false)) return
    var current = pendingMutes[key]
    if (current === undefined) current = row.muted
    var next = !current
    setPending("pendingMutes", kind, id, next)
    var method = kind === "output" ? "mix.setOutputMuted" : "channel.update"
    var params = kind === "output" ? { mixId: id, muted: next } : { id: id, muted: next }
    service.call(method, params, function() {
      root.settleMute(key, next)
    }, function() {
      root.removePending("pendingMutes", key)
    })
  }

  function cycleSelectedOutput() {
    if (!connected || outputOptions.length === 0) return
    let index = -1
    for (let i = 0; i < outputOptions.length; i++)
      if (outputOptions[i].id === selectedOutputId) index = i
    selectedOutputId = outputOptions[(index + 1 + outputOptions.length) % outputOptions.length].id
  }

  function updateConsumers() {
    if (service) service.setLevelsSubscribed((showIcon && showLevelMeter) || opened)
  }

  onShowIconChanged: updateConsumers()
  onShowLevelMeterChanged: updateConsumers()
  onOpenedChanged: {
    updateConsumers()
    if (opened) {
      repairSelection()
      cursorRowId = inputKeys.length ? "input:" + inputKeys[0]
        : (selectedOutput ? "output:" + selectedOutput.id : "")
      cursorActive = cursorRowId !== ""
      wheelAccumulator = 0
      wheelRowId = ""
    }
  }
  onOutputOptionsChanged: { repairSelection(); reconcilePending() }
  onNormalizedInputsChanged: { syncInputKeys(); reconcilePending() }
  onSelectedOutputChanged: reconcilePending()
  onSelectedOutputIdChanged: { clearPending(); clampCursor() }
  onConnectedChanged: { clearPending(); repairSelection(); updateConsumers() }
  onServiceChanged: { clearPending(); repairSelection(); updateConsumers() }
  Component.onCompleted: { repairSelection(); updateConsumers() }
  Component.onDestruction: service?.setLevelsSubscribed(false)

  Connections {
    target: root.service
    function onStructureChanged() {
      root.repairSelection()
      root.reconcilePending()
    }
  }
}
