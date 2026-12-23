import QtQuick
import qs.Ui

Item {
  id: root

  required property var coreState
  required property var theme

  signal openRequested()

  implicitHeight: theme.space(60)

  PanelHero {
    id: hero
    objectName: "barPanelHero"
    x: root.theme.space(16)
    y: root.theme.space(14)
    width: parent.width - root.theme.space(32)
    height: root.theme.space(32)
    title: root.coreState.productName
    meta: root.coreState.statusText
    foreground: root.theme.heroForeground
    fontFamily: root.theme.fontFamily

    iconComponent: Component {
      Item {
        width: root.theme.space(32)
        height: root.theme.space(32)

        OmarchyMark {
          objectName: "barPanelMark"
          anchors.fill: parent
          theme: root.theme
          // PanelHero owns the icon/title foreground for this first-party row.
          tint: hero.foreground
        }
      }
    }

    trailingControl: Component {
      PanelActionButton {
        objectName: "barPanelOpen"
        iconText: String.fromCodePoint(0xF03CC)
        foreground: root.theme.fg
        hoverColor: root.theme.accent
        fontFamily: root.theme.fontFamily
        fontSize: root.theme.fontActionIcon
        size: root.theme.space(28)
        bordered: true
        Accessible.role: Accessible.Button
        Accessible.name: root.coreState.openActionName
        onClicked: root.openRequested()
      }
    }
  }
}
