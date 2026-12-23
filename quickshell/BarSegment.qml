import QtQuick

Item {
  id: root
  property string outputName: ""
  property real meter: 0
  property bool connected: true
  property bool muted: false
  property bool showName: true
  property bool showMeter: true
  property bool vertical: false
  property int segmentHeight: 26
  property int barThickness: 26
  property int gap: 6
  property int horizontalPadding: 16
  property int horizontalMeterLength: 24
  property int meterThickness: 3
  property int verticalMeterLength: 18
  property int verticalInset: 4
  property string fontFamily: "monospace"
  property int fontSize: 12
  property color foreground: "#c0caf5"
  property color selectedFill: "#2ec0caf5"
  property color trackColor: "#16161e"
  property color green: "#9ece6a"

  implicitWidth: vertical ? barThickness : iconLabel.implicitWidth
    + (showName ? gap + outputLabel.implicitWidth : 0)
    + (showMeter ? gap + horizontalMeterLength : 0) + horizontalPadding
  implicitHeight: segmentHeight

  Rectangle { anchors.fill: parent; color: root.selectedFill }

  Row {
    id: row
    visible: !root.vertical
    anchors.centerIn: parent
    spacing: root.gap
    Text {
      id: iconLabel
      objectName: "barSegmentIcon"
      text: ""; textFormat: Text.PlainText; color: root.foreground
      font.family: root.fontFamily; font.pixelSize: root.fontSize
      anchors.verticalCenter: parent.verticalCenter
    }
    Text {
      id: outputLabel
      objectName: "barSegmentName"
      visible: root.showName
      text: root.outputName; textFormat: Text.PlainText; color: root.foreground
      font.family: root.fontFamily; font.pixelSize: root.fontSize
      anchors.verticalCenter: parent.verticalCenter
    }
    BarMeter {
      visible: root.showMeter
      width: root.showMeter ? root.horizontalMeterLength : 0
      height: root.meterThickness; anchors.verticalCenter: parent.verticalCenter
      showKnob: false; plainGreen: true
      meter: root.meter; muted: root.muted; connected: root.connected
      trackColor: root.trackColor; green: root.green
    }
  }

  Item {
    visible: root.vertical
    anchors.fill: parent
    Text {
      objectName: "barSegmentVerticalIcon"
      x: root.showMeter ? root.verticalInset : Math.round((parent.width - width) / 2)
      anchors.verticalCenter: parent.verticalCenter
      text: ""; color: root.foreground
      font.family: root.fontFamily; font.pixelSize: root.fontSize
    }
    Item {
      objectName: "barSegmentVerticalMeter"
      visible: root.showMeter
      x: parent.width - root.verticalInset - width
      width: root.meterThickness; height: root.verticalMeterLength
      anchors.verticalCenter: parent.verticalCenter
      Rectangle { anchors.fill: parent; color: root.trackColor }
      Rectangle { anchors.bottom: parent.bottom; width: parent.width; height: parent.height * Math.max(0, Math.min(1, root.connected && !root.muted ? root.meter : 0)); color: root.green }
    }
  }
}
