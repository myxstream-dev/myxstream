import QtQuick

Item {
  id: root

  required property var theme
  property string set: "channel"
  property string iconId: "letter"
  property string name: ""
  property color tint: theme.fg

  implicitWidth: theme.space(14)
  implicitHeight: theme.space(14)

  readonly property bool useLetter: iconId === "letter" || iconCanvas.imageFailed

  Canvas {
    id: iconCanvas
    anchors.fill: parent
    readonly property url source: root.iconId === "letter" ? ""
                                                            : Qt.resolvedUrl("icons/" + root.set + "/" + root.iconId + ".svg")
    property bool imageFailed: false
    visible: !root.useLetter
    renderTarget: Canvas.Image
    renderStrategy: Canvas.Immediate

    function loadSource() {
      imageFailed = false
      if (String(source) !== "") loadImage(source)
      requestPaint()
    }

    Component.onCompleted: loadSource()
    onSourceChanged: loadSource()
    onImageLoaded: {
      imageFailed = isImageError(source)
      requestPaint()
    }
    onWidthChanged: requestPaint()
    onHeightChanged: requestPaint()
    onPaint: {
      var context = getContext("2d")
      context.clearRect(0, 0, width, height)
      if (!isImageLoaded(source)) return
      context.save()
      context.drawImage(source, 0, 0, width, height)
      context.globalCompositeOperation = "source-in"
      context.fillStyle = root.tint
      context.fillRect(0, 0, width, height)
      context.restore()
    }
  }

  Text {
    anchors.fill: parent
    visible: root.useLetter
    text: root.name.length > 0 ? root.name[0] : ""
    textFormat: Text.PlainText
    color: root.tint
    font.family: root.theme.fontFamily
    font.pixelSize: root.theme.fontFallbackIcon
    font.weight: root.theme.fontFallbackIconWeight
    horizontalAlignment: Text.AlignHCenter
    verticalAlignment: Text.AlignVCenter
  }

  onTintChanged: iconCanvas.requestPaint()
}
