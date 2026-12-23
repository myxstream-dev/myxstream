.pragma library

var SKINS = {
  omarchy: {
    panel: "omarchy/OmarchyPanelSkin.qml",
    theme: "omarchy/OmarchyPanelTheme.qml"
  }
}

function select(hostId, override, allowDevelopment) {
  var requested = typeof override === "string" && override.length ? override : hostId
  var at = requested.indexOf("@")
  if (allowDevelopment === true && at > 0) {
    var id = requested.slice(0, at)
    var directory = requested.slice(at + 1)
    if (directory.charAt(0) === "/") return {
      id: id,
      panel: directory + "/PanelSkin.qml",
      theme: directory + "/PanelTheme.qml",
      fallback: false,
      requested: requested
    }
  }
  if (Object.prototype.hasOwnProperty.call(SKINS, requested)) return {
    id: requested,
    panel: SKINS[requested].panel,
    theme: SKINS[requested].theme,
    fallback: false,
    requested: requested
  }
  return {
    id: "omarchy",
    panel: SKINS.omarchy.panel,
    theme: SKINS.omarchy.theme,
    fallback: true,
    requested: requested
  }
}
