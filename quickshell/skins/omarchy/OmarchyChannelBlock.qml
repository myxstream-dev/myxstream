import QtQuick
import qs.Ui

Item {
  id: root

  required property var theme
  required property var row
  property string valueText: String(row.valueText || "")
  property bool outputBlock: false
  property string sectionLabel: ""
  property bool hasControls: true
  property bool focused: false

  signal rowFocused(string rowId)
  signal levelSet(string rowId, real value)
  signal levelWheeled(string rowId, real angleDeltaY)
  signal muteToggled(string rowId)

  readonly property bool available: row.available !== false
  readonly property bool muted: row.muted === true
  readonly property real labelHeight: theme.space(outputBlock ? 16 : 20)
  readonly property color textColor: !available ? theme.fgMuted : (muted ? theme.fg : theme.fgBright)
  readonly property color valueColor: !available ? theme.fgMuted
                                                 : (muted ? theme.redText
                                                          : (outputBlock ? theme.accentText : theme.fgBright))

  x: -theme.space(8)
  width: parent ? parent.width + theme.space(16) : implicitWidth
  implicitHeight: hasControls ? theme.space(outputBlock ? 60 : 64) : labelHeight
  height: implicitHeight
  Accessible.role: Accessible.Grouping
  Accessible.name: row.name || sectionLabel
  Accessible.focused: focused

  Rectangle {
    objectName: "barBlockFocusFill"
    anchors.fill: parent
    color: root.theme.stateFillHover
    visible: root.focused
  }

  MouseArea {
    anchors.fill: parent
    enabled: root.hasControls
    acceptedButtons: Qt.LeftButton
    onPressed: root.rowFocused(String(root.row.rowId || ""))
  }

  Item {
    id: labelRow
    objectName: root.outputBlock ? "barOutputLabelRow" : "barRowLabel"
    x: root.theme.space(8)
    y: root.outputBlock && !root.hasControls ? 0 : root.theme.space(6)
    width: root.width - root.theme.space(16)
    height: root.labelHeight

    OmarchyIcon {
      objectName: "barRowIcon"
      visible: !root.outputBlock
      x: 0
      y: (parent.height - height) / 2
      width: root.theme.space(14)
      height: root.theme.space(14)
      theme: root.theme
      set: "channel"
      iconId: root.row.icon || "letter"
      name: root.row.name || ""
      tint: root.textColor
    }

    PanelSectionHeader {
      objectName: "barOutputSectionLabel"
      visible: root.outputBlock
      x: 0
      y: 0
      width: valueTextItem.x - root.theme.space(8) - x
      height: parent.height
      text: root.sectionLabel
      foreground: root.theme.sectionForeground
      fontFamily: root.theme.fontFamily
      fontSize: root.theme.fontSectionLabel
      verticalAlignment: Text.AlignVCenter
      elide: Text.ElideRight
    }

    Text {
      objectName: "barRowName"
      visible: !root.outputBlock
      x: root.theme.space(24)
      y: 0
      width: valueTextItem.x - root.theme.space(8) - x
      height: parent.height
      text: root.row.name || ""
      textFormat: Text.PlainText
      color: root.textColor
      font.family: root.theme.fontFamily
      font.pixelSize: root.theme.fontRow
      verticalAlignment: Text.AlignVCenter
      elide: Text.ElideRight
    }

    Text {
      id: valueTextItem
      objectName: root.outputBlock ? "barOutputValue" : "barRowValue"
      anchors.right: parent.right
      y: 0
      width: Math.min(implicitWidth, parent.width / 2)
      height: parent.height
      visible: root.hasControls
      text: root.valueText
      textFormat: Text.PlainText
      color: root.valueColor
      font.family: root.theme.fontFamily
      font.pixelSize: root.theme.fontValue
      font.features: ({"tnum": 1})
      horizontalAlignment: Text.AlignRight
      verticalAlignment: Text.AlignVCenter
    }

    MouseArea {
      anchors.fill: parent
      enabled: root.hasControls
      acceptedButtons: Qt.LeftButton | Qt.RightButton
      onPressed: function(mouse) {
        if (mouse.button === Qt.RightButton) {
          if (root.available) root.muteToggled(String(root.row.rowId || ""))
        } else if (mouse.button === Qt.LeftButton) {
          root.rowFocused(String(root.row.rowId || ""))
        }
      }
    }
  }

  OmarchyFader {
    id: fader
    objectName: root.outputBlock ? "barOutputFader" : "barRowFader"
    x: root.theme.space(8)
    y: labelRow.y + labelRow.height + root.theme.space(6)
    width: root.width - root.theme.space(16)
    height: root.theme.space(16)
    visible: root.hasControls
    enabled: root.available
    opacity: root.muted || !root.available ? root.theme.mutedOpacity : 1
    theme: root.theme
    rowId: String(root.row.rowId || "")
    value: Number(root.row.value || 0)
    Accessible.name: String(root.row.name || root.sectionLabel) + " level, "
                     + Math.round(shownValue * 100) + " percent"
    onPressed: function(rowId) { root.rowFocused(rowId) }
    onLevelSet: function(rowId, value) { root.levelSet(rowId, value) }
    onLevelWheeled: function(rowId, angleDeltaY) { root.levelWheeled(rowId, angleDeltaY) }
    onMuteToggled: function(rowId) { if (root.available) root.muteToggled(rowId) }
  }

  OmarchyMeter {
    objectName: root.outputBlock ? "barOutputMeter" : "barRowMeter"
    x: root.theme.space(8)
    y: fader.y + fader.height + root.theme.space(6)
    width: root.width - root.theme.space(16)
    height: root.theme.space(4)
    visible: root.hasControls
    opacity: root.muted || !root.available ? root.theme.mutedOpacity : 1
    theme: root.theme
    level: root.muted || !root.available ? 0 : Number(root.row.level || 0)
    held: root.muted || !root.available ? 0 : Number(root.row.held || 0)
  }
}
