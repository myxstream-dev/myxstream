import QtQuick

Item {
  id: root
  property real value: 0
  property real meter: 0
  property bool muted: false
  property bool connected: true
  property bool showKnob: true
  property bool plainGreen: false
  property color trackColor: "#161616"
  property color dividerColor: "#1fffffff"
  property color knobColor: "#ffffff"
  property color green: "#74b260"
  property color yellow: "#b5b668"
  property color red: "#ae7659"

  readonly property real safeValue: Math.max(0, Math.min(1, Number(value) || 0))
  readonly property real safeMeter: muted || !connected ? 0 : Math.max(0, Math.min(1, Number(meter) || 0))
  readonly property bool compact: !showKnob

  implicitHeight: compact ? 0 : 16

  Rectangle {
    id: track
    objectName: "barMeterTrack"
    x: 0
    y: root.compact ? 0 : 5
    width: parent.width
    height: root.compact ? root.height : 6
    color: root.trackColor
  }

  Item {
    id: meterClip
    objectName: "barMeterExtent"
    x: 0
    y: root.compact ? 0 : 6
    width: root.width * root.safeMeter
    height: root.compact ? root.height : 4
    clip: true

    Rectangle { objectName: "barMeterGreen"; x: 0; width: parent.width * (root.plainGreen ? 1 : 0.70); height: parent.height; color: root.green }
    Rectangle { objectName: "barMeterYellow"; visible: !root.plainGreen; x: parent.width * 0.70; width: parent.width * 0.18; height: parent.height; color: root.yellow }
    Rectangle { objectName: "barMeterRed"; visible: !root.plainGreen; x: parent.width * 0.88; width: parent.width * 0.12; height: parent.height; color: root.red }
  }

  Rectangle {
    visible: !root.compact
    x: 0; y: 5; width: parent.width; height: 1
    color: root.dividerColor
  }

  Rectangle {
    objectName: "barMeterKnob"
    visible: root.showKnob
    width: 16; height: 16
    x: Math.max(0, Math.min(root.width - width, root.safeValue * root.width - width / 2))
    y: 0
    color: root.knobColor
  }
}
