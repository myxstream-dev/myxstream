import QtQuick
import Quickshell
import Quickshell.Io
import qs.Commons
import qs.Commons as Commons
import "OmarchyTheme.js" as OmarchyTheme

QtObject {
  id: root

  property string barFontFamily: ""
  readonly property string stateHome: Quickshell.env("XDG_STATE_HOME") || ((Quickshell.env("HOME") || "") + "/.local/state")
  readonly property string colorsPath: stateHome + "/omarchy/current/theme/colors.toml"
  property var namedRoles: OmarchyTheme.parseThemeRoles("")

  // Commons.Color, never a bare Color: from Qt 6.12 QtQuick exports its own
  // Color singleton, which shadows qs.Commons' Color.
  readonly property color panelBorder: Commons.Color.popups.border
  readonly property color accent: Commons.Color.accent
  readonly property color bg: Commons.Color.popups.background
  readonly property color fg: Commons.Color.popups.text
  readonly property color borderDivider: Util.alpha(fg, 0.12)
  readonly property color stateFill: Style.normalFillFor(fg, accent, Commons.Color.urgent)
  readonly property color stateFillHover: Style.hoverFillFor(fg, accent, Commons.Color.urgent)
  readonly property color stateFillSelected: Style.selectedFillFor(fg, accent, Commons.Color.urgent)
  readonly property color stateBorder: Style.normalBorderFor(fg, accent, Commons.Color.urgent)
  readonly property color stateBorderHover: Style.hoverBorderFor(fg, accent, Commons.Color.urgent)
  readonly property color green: namedRoles.green
  readonly property color yellow: namedRoles.yellow
  readonly property color red: namedRoles.red
  readonly property var textRoles: OmarchyTheme.panelTextRoles({
    background: bg,
    foreground: fg,
    bright: namedRoles.bright_foreground,
    muted: namedRoles.light_foreground,
    accent: accent,
    red: red,
    hoverFill: stateFillHover,
    selectedFill: stateFillSelected
  })
  readonly property color fgBright: textRoles.fgBright
  readonly property color fgMuted: textRoles.fgMuted
  readonly property color accentText: textRoles.accentText
  readonly property color redText: textRoles.redText
  readonly property color heroForeground: textRoles.heroForeground
  readonly property color sectionForeground: textRoles.sectionForeground

  // The host still supplies barFontFamily as part of the generic skin-theme
  // contract. Panel text deliberately terminates at the same Style source as
  // first-party panels instead of trusting a bar-widget facade to mirror it.
  // P-06 supplies a conflicting barFontFamily to keep this distinction live.
  readonly property string fontFamily: Style.font.family
  // Raw text which has no fitting qs.Ui component still follows the agents
  // panel role for role. PanelHero and PanelSectionHeader own their exact
  // title/meta/section font metrics themselves.
  readonly property int fontSectionLabel: Style.font.caption
  readonly property int fontRow: Style.font.body
  readonly property int fontValue: Style.font.caption
  readonly property int fontFooter: Style.font.caption
  readonly property int fontButton: Style.font.bodySmall
  readonly property int fontActionIcon: Style.font.icon
  readonly property int fontFallbackIcon: Style.font.bodySmall
  readonly property int fontFallbackIconWeight: Font.Bold
  readonly property real mutedOpacity: 0.45
  readonly property real scale: Style.spacing.scale
  readonly property real cardWidth: Style.space(380)
  readonly property real borderWidth: Style.space(2)

  // Segment aliases.
  readonly property color bgDeeper: namedRoles.darker_background

  function space(px) { return Style.space(px) }

  property FileView colorsFile: FileView {
    path: root.colorsPath
    watchChanges: true
    printErrors: false
    onLoaded: root.namedRoles = OmarchyTheme.parseThemeRoles(text())
    onFileChanged: reload()
    onLoadFailed: root.namedRoles = OmarchyTheme.parseThemeRoles("")
  }
}
