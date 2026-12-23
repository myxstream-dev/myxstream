import QtQuick

Item {
  id: root

  required property var theme
  property color tint: theme.heroForeground
  readonly property bool ready: markCanvas.imageReady

  implicitWidth: theme.space(32)
  implicitHeight: theme.space(32)

  Image {
    id: mask
    source: Qt.resolvedUrl("assets/myxstream-mark-alpha.png")
    visible: false
  }

  Canvas {
    id: markCanvas
    anchors.fill: parent
    readonly property bool imageReady: mask.status === Image.Ready && canvasImageLoaded
    property bool canvasImageLoaded: false
    renderTarget: Canvas.Image
    renderStrategy: Canvas.Immediate

    Component.onCompleted: {
      loadImage(mask.source)
      canvasImageLoaded = isImageLoaded(mask.source)
    }
    onImageLoaded: {
      canvasImageLoaded = isImageLoaded(mask.source)
    }
    onImageReadyChanged: requestPaint()
    onWidthChanged: requestPaint()
    onHeightChanged: requestPaint()
    onPaint: {
      var context = getContext("2d")
      context.clearRect(0, 0, width, height)
      if (!imageReady || width < 1 || height < 1) return
      var scale = Math.min(width / mask.sourceSize.width, height / mask.sourceSize.height)
      var drawnWidth = Math.max(1, Math.floor(mask.sourceSize.width * scale))
      var drawnHeight = Math.max(1, Math.floor(mask.sourceSize.height * scale))
      var left = Math.floor((width - drawnWidth) / 2)
      var top = Math.floor((height - drawnHeight) / 2)

      context.save()
      context.fillStyle = root.tint
      context.fillRect(left, top, drawnWidth, drawnHeight)
      context.globalCompositeOperation = "qt-multiply"
      context.drawImage(mask.source, left, top, drawnWidth, drawnHeight)
      context.globalCompositeOperation = "destination-in"
      context.drawImage(mask.source, left, top, drawnWidth, drawnHeight)
      context.restore()
    }
  }

  onTintChanged: markCanvas.requestPaint()
}
