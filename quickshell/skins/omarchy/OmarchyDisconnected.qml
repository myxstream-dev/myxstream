import QtQuick

Item {
  id: root

  required property var coreState
  required property var theme

  signal startRequested()

  implicitHeight: theme.space(12 + 16 + 14)
                  + (coreState.startActionAvailable ? theme.space(8 + 28) : 0)

  Text {
    id: waitingText
    objectName: "barPanelWaiting"
    x: root.theme.space(16)
    y: root.theme.space(12)
    width: root.width - root.theme.space(32)
    height: root.theme.space(16)
    text: root.coreState.waitingText
    textFormat: Text.PlainText
    color: root.theme.fgMuted
    font.family: root.theme.fontFamily
    font.pixelSize: root.theme.fontRow
    horizontalAlignment: Text.AlignHCenter
    verticalAlignment: Text.AlignVCenter
  }

  Rectangle {
    id: startButton
    objectName: "barPanelStartDaemon"
    x: (root.width - width) / 2
    y: waitingText.y + waitingText.height + root.theme.space(8)
    width: startLabel.implicitWidth + root.theme.space(16)
    height: root.theme.space(28)
    visible: root.coreState.startActionAvailable
    color: startHit.containsMouse ? root.theme.stateFillHover : root.theme.stateFill
    border.width: root.theme.space(1)
    border.color: startHit.containsMouse ? root.theme.stateBorderHover : root.theme.stateBorder
    Accessible.role: Accessible.Button
    Accessible.name: root.coreState.startActionText

    Text {
      id: startLabel
      anchors.fill: parent
      text: root.coreState.startActionText
      textFormat: Text.PlainText
      color: root.theme.fg
      font.family: root.theme.fontFamily
      font.pixelSize: root.theme.fontButton
      horizontalAlignment: Text.AlignHCenter
      verticalAlignment: Text.AlignVCenter
    }

    MouseArea {
      id: startHit
      anchors.fill: parent
      hoverEnabled: true
      cursorShape: Qt.PointingHandCursor
      onClicked: root.startRequested()
    }
  }
}
