import QtQuick
import Quickshell
import Quickshell.Io
import qs.Ui
import qs.Commons
// Qt 6.12's QtQuick Color singleton shadows a bare Color.
import qs.Commons as Commons
import "skins/Skins.js" as Skins
import "Model.js" as Model

Panel {
  id: root
  moduleName: "app.myxstream"
  readonly property string outputName:
    String(root.QsWindow.window?.screen?.name ?? "")
  readonly property bool shownInstance:
    root.visible && root.width > 0 && root.height > 0
  ipcTarget: !shownInstance || outputName === "" ? "" : moduleName + "-" + outputName

  readonly property var service: bar?.shell?.serviceFor("app.myxstream") ?? null
  readonly property bool connected: service?.connected ?? false
  readonly property bool showBarIcon: service?.settings?.bar?.showIcon !== false
  readonly property bool showSelectedMixName: service?.settings?.bar?.showMixName !== false
  readonly property bool showLevelMeter: service?.settings?.bar?.showLevelMeter !== false
  readonly property bool verticalBar: bar ? bar.vertical : false
  readonly property color foreground: bar ? bar.barForeground : Commons.Color.bar.text
  readonly property string fontFamily: bar ? bar.fontFamily : Style.font.family
  readonly property bool developmentSkinOverride: {
    const harnessDir = Quickshell.env("MYXSTREAM_DEV_HARNESS_DIR")
    return typeof harnessDir === "string" && harnessDir.length > 0
  }

  property string skinOverride: Quickshell.env("MYXSTREAM_BAR_SKIN")
  property var skinSelection: Skins.select("omarchy", skinOverride,
                                           developmentSkinOverride)
  property var effectiveSkinSelection: skinSelection
  property bool skinWarningIssued: false
  readonly property var theme: themeLoader.item
  readonly property var skin: panelLoader.item
  readonly property string effectiveSkinId: effectiveSkinSelection.id || ""

  BarController {
    id: ctl
    service: root.service
    opened: root.opened
    showIcon: root.showBarIcon
    showLevelMeter: root.showLevelMeter
    onCursorMoved: if (root.skin) root.skin.revealFocus()
  }

  property alias coreController: ctl
  property alias panelHost: panel

  property alias selectedOutputId: ctl.selectedOutputId
  property alias outputOptions: ctl.outputOptions
  property alias selectedOutput: ctl.selectedOutput
  property alias inputKeys: ctl.inputKeys
  property alias pendingLevels: ctl.pendingLevels
  property alias pendingMutes: ctl.pendingMutes
  property alias cursorActive: ctl.cursorActive
  property alias cursorRowId: ctl.cursorRowId
  property int wheelAccumulator: 0
  property alias selectedOutputShownMuted: ctl.selectedOutputShownMuted

  implicitWidth: showBarIcon ? button.implicitWidth : 0
  implicitHeight: showBarIcon ? button.implicitHeight : 0

  // Open reloads the command override before reading it.
  FileView {
    id: devOpenFile
    path: Model.devOpenPath(Quickshell.env("XDG_RUNTIME_DIR"))
    blockAllReads: true
    printErrors: false
  }
  function openArgv() {
    devOpenFile.reload()
    return Model.openArgv(devOpenFile.text())
  }

  function pendingKey(kind, id) { return ctl.pendingKey(kind, id) }
  function inputForId(id) { return ctl.inputForId(id) }
  function commitLevel(id, kind, value) { ctl.commitLevel(id, kind, value) }
  function requestMute(id, kind) { ctl.requestMute(id, kind) }
  function cycleSelectedOutput() { ctl.cycleSelectedOutput() }
  function moveCursor(delta) { ctl.moveCursor(delta) }
  function adjustCursor(delta) { ctl.adjustCursor(delta) }
  function toggleCursorMute() { ctl.toggleCursorMute() }
  function hoverCursor(id, kind) { ctl.hoverCursor(id, kind) }

  function skinUrl(path) {
    if (String(path).charAt(0) === "/") return "file://" + path
    return Qt.resolvedUrl("skins/" + path)
  }
  function warnSkin(message) {
    if (skinWarningIssued) return
    skinWarningIssued = true
    console.warn("myXstream bar: " + message)
  }
  function loadTheme() {
    themeLoader.setSource(skinUrl(effectiveSkinSelection.theme), {
      "barFontFamily": root.fontFamily
    })
  }
  function loadSkin() {
    if (!themeLoader.item) return
    panelLoader.setSource(skinUrl(effectiveSkinSelection.panel), {
      "coreState": ctl,
      "theme": themeLoader.item
    })
  }
  function fallBackAfterLoaderError(kind) {
    warnSkin(kind + " loader failed for " + effectiveSkinSelection.requested)
    if (effectiveSkinSelection.id === "omarchy") return
    effectiveSkinSelection = Skins.select("omarchy", "", developmentSkinOverride)
    loadTheme()
  }
  function selectSkin() {
    skinWarningIssued = false
    skinSelection = Skins.select("omarchy", skinOverride, developmentSkinOverride)
    effectiveSkinSelection = skinSelection
    if (skinSelection.fallback)
      warnSkin("unknown skin " + skinSelection.requested + "; using omarchy")
    loadTheme()
  }

  onShowBarIconChanged: if (!showBarIcon && opened) close()

  Loader {
    id: themeLoader
    asynchronous: false
    onLoaded: root.loadSkin()
    onStatusChanged: if (status === Loader.Error) root.fallBackAfterLoaderError("theme")
  }

  Binding {
    target: themeLoader.item
    property: "barFontFamily"
    value: root.fontFamily
    when: themeLoader.item !== null
  }

  Component.onCompleted: {
    selectSkin()
    skinOverrideChanged.connect(selectSkin)
  }

  WidgetButton {
    id: button
    objectName: "barSegmentButton"
    anchors.fill: parent
    // No tooltip; the name stays for assistive
    // technology.
    Accessible.role: Accessible.Button
    Accessible.name: "myXstream"
    bar: root.bar
    visible: root.showBarIcon
    labelVisible: false
    text: " "
    fixedWidth: segment.implicitWidth
    fixedHeight: root.verticalBar ? Style.bar.iconSlot : segment.implicitHeight
    dimmed: !root.connected
    onPressed: function(mouseButton) {
      if (mouseButton === Qt.LeftButton) {
        root.toggle()
        return
      }
      if (!root.connected || !root.selectedOutput || root.selectedOutput.available === false) return
      if (mouseButton === Qt.RightButton) root.cycleSelectedOutput()
      else if (mouseButton === Qt.MiddleButton) root.requestMute(root.selectedOutput.id, "output")
    }
    onWheelMoved: function(delta) {
      if (!root.connected || !root.selectedOutput || root.selectedOutput.available === false) return
      var result = Util.wheelSteps(root.wheelAccumulator, delta)
      root.wheelAccumulator = result.remainder
      if (!result.steps) return
      var key = root.pendingKey("output", root.selectedOutput.id)
      var current = root.pendingLevels[key]
      if (current === undefined) current = root.selectedOutput.volume
      root.commitLevel(root.selectedOutput.id, "output", current + result.steps * ctl.levelStep)
    }

    BarSegment {
      id: segment
      objectName: "barSegment"
      anchors.centerIn: parent
      outputName: root.selectedOutput ? root.selectedOutput.name : "myXstream"
      meter: root.selectedOutput ? root.selectedOutput.meter : 0
      muted: root.selectedOutputShownMuted
      connected: root.connected
      showName: root.showSelectedMixName
      showMeter: root.showLevelMeter
      vertical: root.verticalBar
      segmentHeight: Style.space(26)
      barThickness: button.barSize
      gap: Style.space(6)
      horizontalPadding: Style.space(16)
      horizontalMeterLength: Style.space(24)
      meterThickness: Style.space(3)
      verticalMeterLength: Style.space(18)
      verticalInset: Style.space(4)
      fontFamily: root.fontFamily; fontSize: Style.font.body
      foreground: root.foreground
      selectedFill: Style.selectedFillFor(root.foreground, Commons.Color.accent, Commons.Color.urgent)
      trackColor: root.theme ? root.theme.bgDeeper : Commons.Color.popups.background
      green: root.theme ? root.theme.green : Commons.Color.accent
    }
  }

  KeyboardPanel {
    id: panel
    anchorItem: button
    owner: root
    bar: root.bar
    open: root.opened
    padding: 0
    borderSpec: Border.flat(root.theme ? root.theme.panelBorder : Commons.Color.popups.border,
                            root.theme ? root.theme.borderWidth : 0)
    contentWidth: panel.fittedContentWidth(root.theme ? root.theme.cardWidth : 0)
    contentHeight: panel.fittedContentHeight(root.skin ? root.skin.implicitHeight : 0)
    focusTarget: keyCatcher

    PanelKeyCatcher {
      id: keyCatcher
      anchors.fill: parent
      onMoveRequested: function(dx, dy) {
        if (dy) root.moveCursor(dy)
        else if (dx) root.coreController.nudgeCursor(dx)
      }
      onActivateRequested: root.toggleCursorMute()
      onCloseRequested: root.close()
      onTabRequested: function(direction) { root.switchPanel(direction) }
      onTextKey: function(key) { if (key === "m" || key === "M") root.toggleCursorMute() }

      Loader {
        id: panelLoader
        anchors.fill: parent
        asynchronous: false
        onStatusChanged: if (status === Loader.Error) root.fallBackAfterLoaderError("panel")
      }

      Binding {
        target: root.skin
        property: "maxHeight"
        value: panel.availableCardHeight - panel.verticalContentInset
        when: root.skin !== null
      }

      Connections {
        target: root.skin
        ignoreUnknownSignals: true
        function onOpenRequested() { Util.execArgv(root.openArgv()); root.close() }
        function onStartRequested() { Util.execArgv(["systemctl", "--user", "start", "myxstream-audiod"]) }
        function onOutputSelected(id) { root.selectedOutputId = id }
        function onRowFocused(rowId) { ctl.focusRow(rowId) }
        function onLevelSet(rowId, value) { ctl.setLevel(rowId, value) }
        function onLevelWheeled(rowId, angleDeltaY) { ctl.wheelLevel(rowId, angleDeltaY) }
        function onMuteToggled(rowId) { ctl.toggleMute(rowId) }
      }
    }
  }
}
