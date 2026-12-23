import QtQuick

Item {
  id: root

  required property var theme
  property string rowId: ""
  property real value: 0

  readonly property bool dragging: hit.dragging
  readonly property real shownValue: hit.dragging ? hit.dragValue : clamp01(value)

  signal levelSet(string rowId, real value)
  signal levelWheeled(string rowId, real angleDeltaY)
  signal muteToggled(string rowId)
  signal pressed(string rowId)

  implicitHeight: theme.space(16)
  Accessible.role: Accessible.Slider

  function clamp01(candidate) {
    return Math.max(0, Math.min(1, Number(candidate) || 0))
  }

  Rectangle {
    objectName: "barFaderTrack"
    x: 0
    y: root.theme.space(6)
    width: root.width
    height: root.theme.space(4)
    color: root.theme.borderDivider
  }

  Rectangle {
    objectName: "barFaderFill"
    x: 0
    y: root.theme.space(6)
    width: knob.x + knob.width / 2
    height: root.theme.space(4)
    color: root.theme.accent
  }

  Rectangle {
    id: knob
    objectName: "barFaderKnob"
    x: root.shownValue * (root.width - width)
    y: root.theme.space(2)
    width: root.theme.space(12)
    height: root.theme.space(12)
    radius: height / 2
    color: root.theme.accent
  }

  MouseArea {
    id: hit
    objectName: "barFaderHit"
    anchors.fill: parent
    enabled: root.enabled
    acceptedButtons: Qt.LeftButton | Qt.RightButton
    cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor

    property bool dragging: false
    property real dragValue: 0

    function positionValue(pointerX) {
      return root.clamp01((pointerX - root.theme.space(6))
                          / (width - root.theme.space(12)))
    }

    onPressed: function(mouse) {
      if (mouse.button === Qt.RightButton) {
        root.muteToggled(root.rowId)
        return
      }
      if (mouse.button !== Qt.LeftButton) return
      dragging = true
      dragValue = positionValue(mouse.x)
      root.pressed(root.rowId)
      root.levelSet(root.rowId, dragValue)
    }

    onPositionChanged: function(mouse) {
      if (!dragging || !(mouse.buttons & Qt.LeftButton)) return
      dragValue = positionValue(mouse.x)
      root.levelSet(root.rowId, dragValue)
    }

    onReleased: function(mouse) {
      if (mouse.button !== Qt.LeftButton || !dragging) return
      dragValue = positionValue(mouse.x)
      root.levelSet(root.rowId, dragValue)
      dragging = false
    }

    onCanceled: dragging = false

    onWheel: function(wheel) {
      root.levelWheeled(root.rowId, wheel.angleDelta.y)
      wheel.accepted = true
    }
  }
}
