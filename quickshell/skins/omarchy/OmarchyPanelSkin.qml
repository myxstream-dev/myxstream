pragma ComponentBehavior: Bound
import QtQuick
import qs.Ui

Item {
  id: root
  objectName: "barPanelSkin"

  required property var coreState
  required property var theme
  property real maxHeight: 0

  signal openRequested()
  signal startRequested()
  signal outputSelected(string id)
  signal rowFocused(string rowId)
  signal levelSet(string rowId, real value)
  signal levelWheeled(string rowId, real angleDeltaY)
  signal muteToggled(string rowId)

  readonly property real naturalHeight: header.implicitHeight + headerHairline.implicitHeight
                                        + outputSection.naturalHeight + outputHairline.implicitHeight
                                        + inputsSection.naturalHeight + inputsHairline.implicitHeight
                                        + footer.implicitHeight
  readonly property real fixedHeight: header.implicitHeight + headerHairline.implicitHeight
                                      + outputSection.naturalHeight + outputHairline.implicitHeight
                                      + inputsSection.frameHeight + inputsHairline.implicitHeight
                                      + footer.implicitHeight
  readonly property bool constrained: coreState.connected && maxHeight > 0
                                      && naturalHeight > maxHeight
  readonly property real inputsViewportHeight: constrained
                                               ? Math.max(0, maxHeight - fixedHeight)
                                               : inputsSection.blocksHeight

  implicitWidth: theme.cardWidth - 2 * theme.borderWidth
  implicitHeight: coreState.connected ? (constrained ? maxHeight : naturalHeight)
                                  : header.implicitHeight + headerHairline.implicitHeight
                                    + disconnected.implicitHeight + inputsHairline.implicitHeight
                                    + footer.implicitHeight

  function resetScroll() {
    inputsFlick.contentY = 0
  }

  function valueTextFor(row) {
    var key = String(row.rowId || "")
    var projected = coreState.valueTextByRowId || ({})
    return projected[key] === undefined ? String(row.valueText || "")
                                        : String(projected[key])
  }

  function revealFocus() {
    if (!coreState.connected || !inputsFlick.interactive) return
    const rows = coreState.inputRows || []
    const wanted = String(coreState.focusRowId || "")
    for (let index = 0; index < rows.length; index++) {
      if (String(rows[index].rowId) !== wanted) continue
      const block = inputRepeater.itemAt(index)
      if (!block) return
      const margin = theme.space(6)
      const top = index * (theme.space(64) + theme.space(12))
      const bottom = top + block.height
      let next = inputsFlick.contentY
      if (top < next + margin) next = top - margin
      else if (bottom > next + inputsFlick.height - margin)
        next = bottom - inputsFlick.height + margin
      inputsFlick.contentY = Math.max(0, Math.min(next,
        Math.max(0, inputsFlick.contentHeight - inputsFlick.height)))
      return
    }
  }

  onVisibleChanged: if (visible) resetScroll()

  Connections {
    target: root.coreState
    function onConnectedChanged() { root.resetScroll() }
  }

  Column {
    id: panelColumn
    width: parent.width

    OmarchyHeader {
      id: header
      objectName: "barPanelHeader"
      width: parent.width
      height: implicitHeight
      coreState: root.coreState
      theme: root.theme
      onOpenRequested: root.openRequested()
    }

    PanelSeparator {
      id: headerHairline
      objectName: "barPanelHairlineHeader"
      width: parent.width
      foreground: root.theme.fg
      height: implicitHeight
    }

    Item {
      id: outputSection
      objectName: "barOutputSection"
      width: parent.width
      visible: root.coreState.connected
      height: visible ? naturalHeight : 0

      readonly property bool hasOutput: root.coreState.outputRow !== null
      readonly property int deviceCount: (root.coreState.deviceRows || []).length
      readonly property real blockHeight: outputBlock.implicitHeight
      readonly property real devicesHeight: deviceCount * root.theme.space(32)
      readonly property real devicesGap: deviceCount > 0 && hasOutput ? root.theme.space(12) : 0
      readonly property real emptyGap: hasOutput ? 0 : root.theme.space(8)
      readonly property real emptyHeight: hasOutput ? 0 : root.theme.space(32)
      readonly property real naturalHeight: root.theme.space(12) + blockHeight + devicesGap
                                            + devicesHeight + emptyGap + emptyHeight
                                            + root.theme.space(14)

      Item {
        id: outputContent
        x: root.theme.space(16)
        y: root.theme.space(12)
        width: parent.width - root.theme.space(32)
        height: parent.height - root.theme.space(26)

        OmarchyChannelBlock {
          id: outputBlock
          objectName: "barOutputBlock"
          width: parent.width + root.theme.space(16)
          theme: root.theme
          row: outputSection.hasOutput ? root.coreState.outputRow : ({})
          valueText: root.valueTextFor(row)
          outputBlock: true
          sectionLabel: root.coreState.outputSectionLabel
          hasControls: outputSection.hasOutput
          focused: outputSection.hasOutput && root.coreState.focusVisible
                   && String(root.coreState.focusRowId) === String(row.rowId)
          onRowFocused: function(rowId) { root.rowFocused(rowId) }
          onLevelSet: function(rowId, value) { root.levelSet(rowId, value) }
          onLevelWheeled: function(rowId, angleDeltaY) { root.levelWheeled(rowId, angleDeltaY) }
          onMuteToggled: function(rowId) { root.muteToggled(rowId) }
        }

        Text {
          objectName: "barOutputEmpty"
          x: 0
          y: outputBlock.height + root.theme.space(8)
          width: parent.width
          height: root.theme.space(32)
          visible: !outputSection.hasOutput
          text: root.coreState.noOutputsText
          textFormat: Text.PlainText
          color: root.theme.fgMuted
          font.family: root.theme.fontFamily
          font.pixelSize: root.theme.fontRow
          verticalAlignment: Text.AlignVCenter
        }

        Column {
          id: deviceColumn
          x: 0
          y: outputBlock.height + outputSection.devicesGap
          width: parent.width
          visible: outputSection.hasOutput

          Repeater {
            id: deviceRepeater
            model: root.coreState.deviceRows || []

            delegate: OmarchyDeviceRow {
              required property var modelData
              objectName: "barDeviceRow_" + String(modelData.id)
              width: deviceColumn.width + root.theme.space(16)
              theme: root.theme
              row: modelData
              onOutputSelected: function(id) { root.outputSelected(id) }
            }
          }
        }
      }
    }

    PanelSeparator {
      id: outputHairline
      objectName: "barPanelHairlineOutput"
      width: parent.width
      visible: root.coreState.connected
      foreground: root.theme.fg
      height: visible ? implicitHeight : 0
    }

    Item {
      id: inputsSection
      objectName: "barInputsSection"
      width: parent.width
      visible: root.coreState.connected
      height: visible ? frameHeight + root.inputsViewportHeight : 0

      readonly property int rowCount: (root.coreState.inputRows || []).length
      readonly property real blocksHeight: rowCount > 0
                                           ? rowCount * root.theme.space(64)
                                             + (rowCount - 1) * root.theme.space(12)
                                           : 0
      readonly property real frameHeight: root.theme.space(12 + 16 + 12 + 14)
      readonly property real naturalHeight: frameHeight + blocksHeight

      PanelSectionHeader {
        objectName: "barInputsSectionLabel"
        x: root.theme.space(16)
        y: root.theme.space(12)
        width: parent.width - root.theme.space(32)
        height: root.theme.space(16)
        text: root.coreState.inputsSectionLabel
        foreground: root.theme.sectionForeground
        fontFamily: root.theme.fontFamily
        fontSize: root.theme.fontSectionLabel
        verticalAlignment: Text.AlignVCenter
      }

      Flickable {
        id: inputsFlick
        objectName: "barInputsFlick"
        x: root.theme.space(16)
        y: root.theme.space(40)
        width: parent.width - root.theme.space(32)
        height: root.inputsViewportHeight
        contentWidth: width
        // The constrained tail margin lets revealFocus keep the final block
        // six pixels clear of the viewport edge without changing natural size.
        contentHeight: inputColumn.implicitHeight
                       + (root.constrained ? root.theme.space(6) : 0)
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        flickableDirection: Flickable.VerticalFlick
        interactive: contentHeight > height

        Item {
          id: inputColumn
          width: inputsFlick.width
          implicitHeight: inputsSection.blocksHeight

          Repeater {
            id: inputRepeater
            // Keep delegates alive while projected row values change during
            // a pointer drag; only structural row-count changes rebuild them.
            model: (root.coreState.inputRows || []).length

            delegate: OmarchyChannelBlock {
              required property int index
              readonly property var rowData: (root.coreState.inputRows || [])[index] || ({})
              objectName: "barInputBlock_" + String(rowData.id)
              y: index * (root.theme.space(64) + root.theme.space(12))
              width: inputColumn.width + root.theme.space(16)
              theme: root.theme
              row: rowData
              valueText: root.valueTextFor(rowData)
              focused: root.coreState.focusVisible
                       && String(root.coreState.focusRowId) === String(rowData.rowId)
              onRowFocused: function(rowId) { root.rowFocused(rowId) }
              onLevelSet: function(rowId, value) { root.levelSet(rowId, value) }
              onLevelWheeled: function(rowId, angleDeltaY) { root.levelWheeled(rowId, angleDeltaY) }
              onMuteToggled: function(rowId) { root.muteToggled(rowId) }
            }
          }
        }
      }
    }

    OmarchyDisconnected {
      id: disconnected
      objectName: "barPanelDisconnected"
      width: parent.width
      visible: !root.coreState.connected
      height: visible ? implicitHeight : 0
      coreState: root.coreState
      theme: root.theme
      onStartRequested: root.startRequested()
    }

    PanelSeparator {
      id: inputsHairline
      objectName: "barPanelHairlineInputs"
      width: parent.width
      foreground: root.theme.fg
      height: implicitHeight
    }

    Item {
      id: footer
      objectName: "barPanelFooter"
      width: parent.width
      implicitHeight: root.theme.space(36)
      height: implicitHeight

      Text {
        objectName: "barKeyboardHint"
        x: root.theme.space(16)
        y: root.theme.space(10)
        width: parent.width - root.theme.space(32)
        height: root.theme.space(14)
        text: root.coreState.keyHint
        textFormat: Text.PlainText
        color: root.theme.fgMuted
        font.family: root.theme.fontFamily
        font.pixelSize: root.theme.fontFooter
        horizontalAlignment: Text.AlignHCenter
        verticalAlignment: Text.AlignVCenter
        wrapMode: Text.NoWrap
        elide: Text.ElideNone
      }
    }
  }
}
