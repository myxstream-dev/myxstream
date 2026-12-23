import QtQuick
import qs.Ui

Item {
  id: root

  required property var theme
  required property var row

  signal outputSelected(string id)

  x: -theme.space(8)
  width: parent ? parent.width + theme.space(16) : implicitWidth
  implicitHeight: theme.space(32)
  height: implicitHeight
  Accessible.role: Accessible.ListItem
  Accessible.name: row.name
  Accessible.selected: row.selected === true

  Rectangle {
    id: rowFill
    objectName: "barDeviceFill"
    anchors.fill: parent
    color: root.row.selected === true ? root.theme.stateFillSelected : root.theme.stateFillHover
    border.width: 0
    visible: root.row.selected === true || rowHit.containsMouse
  }

  OmarchyIcon {
    objectName: "barDeviceIcon"
    x: root.theme.space(8)
    y: (root.height - height) / 2
    width: root.theme.space(14)
    height: root.theme.space(14)
    theme: root.theme
    set: "device"
    iconId: root.row.icon || "letter"
    name: root.row.name || ""
    tint: root.row.selected === true ? root.theme.fgBright : root.theme.fg
  }

  Text {
    objectName: "barDeviceName"
    x: root.theme.space(32)
    y: 0
    width: metaText.x - root.theme.space(8) - x
    height: root.height
    text: root.row.name || ""
    textFormat: Text.PlainText
    color: root.row.selected === true ? root.theme.fgBright : root.theme.fg
    font.family: root.theme.fontFamily
    font.pixelSize: root.theme.fontRow
    verticalAlignment: Text.AlignVCenter
    elide: Text.ElideRight
  }

  Text {
    id: metaText
    objectName: "barDeviceMeta"
    anchors.right: parent.right
    anchors.rightMargin: root.theme.space(8)
    y: 0
    width: Math.min(implicitWidth, root.width / 2)
    height: root.height
    text: root.row.meta || ""
    textFormat: Text.PlainText
    color: root.theme.fgMuted
    font.family: root.theme.fontFamily
    font.pixelSize: root.theme.fontValue
    horizontalAlignment: Text.AlignRight
    verticalAlignment: Text.AlignVCenter
    elide: Text.ElideRight

  }

  MouseArea {
    id: rowHit
    anchors.fill: parent
    hoverEnabled: true
    cursorShape: Qt.PointingHandCursor
    onClicked: root.outputSelected(String(root.row.id))
  }
}
