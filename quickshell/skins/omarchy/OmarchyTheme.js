// Omarchy theme parsing is isolated here so the functional model contains no
// colour knowledge.
var DEFAULT_ROLES = {
  background: "#121212", dark_background: "#161616", darker_background: "#0e0e0e",
  foreground: "#ffffff", bright_foreground: "#ffffff", light_foreground: "#d0d0d0",
  dark_foreground: "#bfbfbf", accent: "#5d7fb2", muted: "#9e9e9e",
  green: "#74b260", yellow: "#b5b668", red: "#ae7659"
}
var ROLE_FALLBACKS = {
  dark_background: ["darker_background", "background"],
  darker_background: ["dark_background", "background"],
  bright_foreground: ["foreground"],
  light_foreground: ["dark_foreground", "foreground"],
  dark_foreground: ["light_foreground", "foreground"]
}
var LIGHT_METER_RAMP = { green: "#237a43", yellow: "#8a5600", red: "#b3261e" }
var DARK_METER_RAMP = { green: DEFAULT_ROLES.green, yellow: DEFAULT_ROLES.yellow, red: DEFAULT_ROLES.red }

function _isHex(value) { return typeof value === "string" && /^#[0-9a-fA-F]{6}$/.test(value) }
function _hexRgb(value) { return _isHex(value) ? [parseInt(value.slice(1,3),16), parseInt(value.slice(3,5),16), parseInt(value.slice(5,7),16)] : null }
function _tomlRoles(raw) {
  var parsed = {}
  String(raw || "").split(/\r?\n/).forEach(function (line) {
    var match = line.match(/^\s*([A-Za-z0-9_]+)\s*=\s*["'](#[0-9a-fA-F]{6})["']\s*(?:#.*)?$/)
    if (match) parsed[match[1]] = match[2].toLowerCase()
  })
  return parsed
}
function _luminance(hex) {
  var rgb = _hexRgb(hex) || [0,0,0]
  return [0,1,2].reduce(function (total, i) {
    var channel = rgb[i] / 255
    var linear = channel <= 0.04045 ? channel / 12.92 : Math.pow((channel + 0.055) / 1.055, 2.4)
    return total + [0.2126,0.7152,0.0722][i] * linear
  }, 0)
}
function _contrast(first, second) { var a=_luminance(first), b=_luminance(second); return (Math.max(a,b)+0.05)/(Math.min(a,b)+0.05) }
function _rgba(value) {
  var fromHex = _hexRgb(value)
  if (fromHex) return [fromHex[0] / 255, fromHex[1] / 255, fromHex[2] / 255, 1]
  if (Array.isArray(value) && value.length >= 3) {
    return [Number(value[0]), Number(value[1]), Number(value[2]),
            value.length > 3 && isFinite(Number(value[3])) ? Number(value[3]) : 1]
  }
  if (value && isFinite(Number(value.r)) && isFinite(Number(value.g))
      && isFinite(Number(value.b))) {
    return [Number(value.r), Number(value.g), Number(value.b),
            isFinite(Number(value.a)) ? Number(value.a) : 1]
  }
  return [0, 0, 0, 1]
}
function _hex(value) {
  var rgba = _rgba(value)
  return "#" + [0, 1, 2].map(function(index) {
    var encoded = Math.max(0, Math.min(255, Math.round(rgba[index] * 255))).toString(16)
    return encoded.length < 2 ? "0" + encoded : encoded
  }).join("")
}
function _linearLuminance(value) {
  var rgba = _rgba(value)
  return [0, 1, 2].reduce(function(total, index) {
    var channel = rgba[index]
    var linear = channel <= 0.04045 ? channel / 12.92
                                         : Math.pow((channel + 0.055) / 1.055, 2.4)
    return total + [0.2126, 0.7152, 0.0722][index] * linear
  }, 0)
}
function contrastRatio(first, second) {
  var a = _linearLuminance(first), b = _linearLuminance(second)
  return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05)
}
function composite(foreground, background) {
  var fg = _rgba(foreground), bg = _rgba(background), alpha = fg[3]
  return _hex([fg[0] * alpha + bg[0] * (1 - alpha),
               fg[1] * alpha + bg[1] * (1 - alpha),
               fg[2] * alpha + bg[2] * (1 - alpha), 1])
}
function darker(value, factor) {
  var rgba = _rgba(value), divisor = Math.max(1, Number(factor) || 1)
  return _hex([rgba[0] / divisor, rgba[1] / divisor, rgba[2] / divisor, rgba[3]])
}
function _minimumContrast(foreground, backgrounds, transform) {
  var shown = transform ? transform(foreground) : foreground
  var minimum = Infinity
  for (var index = 0; index < backgrounds.length; index++)
    minimum = Math.min(minimum, contrastRatio(shown, backgrounds[index]))
  return minimum
}
function _passes(foreground, backgrounds, transform) {
  return _minimumContrast(foreground, backgrounds, transform) >= 4.5
}
function _mix(value, endpoint, amount) {
  var rgba = _rgba(value)
  return _hex([rgba[0] * (1 - amount) + endpoint * amount,
               rgba[1] * (1 - amount) + endpoint * amount,
               rgba[2] * (1 - amount) + endpoint * amount, 1])
}
function _adjusted(value, backgrounds, transform) {
  var original = _hex(value)
  if (_passes(original, backgrounds, transform)) return original
  for (var step = 1; step <= 200; step++) {
    var amount = step / 200
    var towardBlack = _mix(original, 0, amount)
    var towardWhite = _mix(original, 1, amount)
    var blackPasses = _passes(towardBlack, backgrounds, transform)
    var whitePasses = _passes(towardWhite, backgrounds, transform)
    if (blackPasses && whitePasses) {
      return _minimumContrast(towardBlack, backgrounds, transform)
             >= _minimumContrast(towardWhite, backgrounds, transform)
             ? towardBlack : towardWhite
    }
    if (blackPasses) return towardBlack
    if (whitePasses) return towardWhite
  }
  return contrastRatio("#000000", backgrounds[0])
         >= contrastRatio("#ffffff", backgrounds[0]) ? "#000000" : "#ffffff"
}
function _preferredOrFallback(preferred, fallback, backgrounds) {
  var wanted = _hex(preferred), firstParty = _hex(fallback)
  if (_passes(wanted, backgrounds)) return wanted
  if (_passes(firstParty, backgrounds)) return firstParty
  return _adjusted(firstParty, backgrounds)
}
function _darkerSource(preferred, fallback, backgrounds) {
  function transform(value) { return darker(value, 1.4) }
  var wanted = _hex(preferred), firstParty = _hex(fallback)
  if (_passes(wanted, backgrounds) && _passes(wanted, backgrounds, transform)) return wanted
  if (_passes(firstParty, backgrounds) && _passes(firstParty, backgrounds, transform))
    return firstParty
  return _adjusted(wanted, backgrounds, transform)
}

// Text roles are resolved against the effective panel fills, not merely the
// raw palette. Raw bright/light roles remain preferred so passing dark themes
// do not change. If that independent file view is stale during a theme swap,
// the first-party popup text role wins; semantic text is shifted only as far
// as WCAG AA requires. PanelHero and PanelSectionHeader darken their input.
function panelTextRoles(values) {
  var background = _hex(values.background)
  var hover = composite(values.hoverFill, background)
  var selected = composite(values.selectedFill, background)
  var bodyBackgrounds = [background, hover, selected]
  var activeBackgrounds = [background, hover]
  var foreground = _hex(values.foreground)
  return {
    fgBright: _preferredOrFallback(values.bright, foreground, bodyBackgrounds),
    fgMuted: _preferredOrFallback(values.muted, foreground, bodyBackgrounds),
    accentText: _adjusted(values.accent, activeBackgrounds),
    redText: _adjusted(values.red, activeBackgrounds),
    heroForeground: _darkerSource(values.bright, foreground, [background]),
    sectionForeground: _darkerSource(values.accent, foreground, [background])
  }
}
function _hsv(hex) {
  var rgb=_hexRgb(hex)||[0,0,0], r=rgb[0]/255, g=rgb[1]/255, b=rgb[2]/255
  var max=Math.max(r,g,b), min=Math.min(r,g,b), delta=max-min, hue=0
  if (delta) { if(max===r) hue=((g-b)/delta)%6; else if(max===g) hue=(b-r)/delta+2; else hue=(r-g)/delta+4; hue/=6; if(hue<0) hue+=1 }
  return [hue, max===0 ? 0 : delta/max, max]
}
function _meterRampUsable(roles) {
  if (!_isHex(roles.background)) return false
  var green=_hsv(roles.green), yellow=_hsv(roles.yellow), red=_hsv(roles.red)
  if(green[1]<0.22 || yellow[1]<0.22 || red[1]<0.22) return false
  if(!(green[0]>=0.20 && green[0]<=0.48) || !(yellow[0]>=0.07 && yellow[0]<=0.20)) return false
  if(!(red[0]<=0.09 || red[0]>=0.90)) return false
  return [roles.green,roles.yellow,roles.red].every(function(value){ return _contrast(value,roles.background)>=4.5 })
}

function parseThemeRoles(raw) {
  var supplied=_tomlRoles(raw), roles={}
  Object.keys(DEFAULT_ROLES).forEach(function(name){ roles[name]=_isHex(supplied[name])?supplied[name]:DEFAULT_ROLES[name] })
  Object.keys(ROLE_FALLBACKS).forEach(function(name){
    if(_isHex(supplied[name])) return
    var chain=ROLE_FALLBACKS[name]
    for(var i=0;i<chain.length;i++) if(_isHex(supplied[chain[i]])){ roles[name]=supplied[chain[i]]; break }
  })
  if(!_meterRampUsable(roles)) {
    var fallback=_luminance(roles.background)>0.5?LIGHT_METER_RAMP:DARK_METER_RAMP
    roles.green=fallback.green; roles.yellow=fallback.yellow; roles.red=fallback.red
  }
  return roles
}

if (typeof module !== "undefined") module.exports = {
  parseThemeRoles: parseThemeRoles,
  DEFAULT_ROLES: DEFAULT_ROLES,
  ROLE_FALLBACKS: ROLE_FALLBACKS,
  LIGHT_METER_RAMP: LIGHT_METER_RAMP,
  DARK_METER_RAMP: DARK_METER_RAMP,
  _meterRampUsable: _meterRampUsable,
  contrastRatio: contrastRatio,
  composite: composite,
  darker: darker,
  panelTextRoles: panelTextRoles
}
