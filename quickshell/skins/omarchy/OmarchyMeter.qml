import QtQuick

Item {
  id: root

  required property var theme
  property real level: 0
  property real held: 0

  readonly property real shownLevel: clamp01(level)
  readonly property real shownHeld: clamp01(held)

  implicitHeight: theme.space(4)

  function clamp01(candidate) {
    return Math.max(0, Math.min(1, Number(candidate) || 0))
  }

  Rectangle {
    objectName: "barMeterBase"
    anchors.fill: parent
    color: root.theme.stateFill
  }

  Item {
    objectName: "barMeterExtent"
    x: 0
    y: 0
    width: root.shownLevel * root.width
    height: root.height
    clip: true

    Rectangle {
      objectName: "barMeterGreen"
      x: 0
      y: 0
      width: root.width * 0.70
      height: parent.height
      color: root.theme.green
    }

    Rectangle {
      objectName: "barMeterYellow"
      x: root.width * 0.70
      y: 0
      width: root.width * 0.18
      height: parent.height
      color: root.theme.yellow
    }

    Rectangle {
      objectName: "barMeterRed"
      x: root.width * 0.88
      y: 0
      width: root.width * 0.12
      height: parent.height
      color: root.theme.red
    }
  }

  Rectangle {
    objectName: "barMeterPeak"
    x: Math.max(0, Math.min(root.width - width, root.shownHeld * root.width))
    y: -root.theme.space(2)
    width: root.theme.space(1)
    height: root.theme.space(8)
    color: root.theme.fgBright
    visible: Number(root.held) >= 0.01
  }
}
