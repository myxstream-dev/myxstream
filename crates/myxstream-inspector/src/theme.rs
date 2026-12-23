//! Skin-token templates for the native chrome and the plugin page.
//!
//! The GUI sends typed values, never CSS. This module turns them into two
//! stylesheets with fixed templates, so the same tokens and template version
//! always give byte-identical CSS:
//!
//! - [`chrome_css`]: GTK CSS for the window's own header, status strip and
//!   footer (`myxstream-*` classes set in `ui`). It is ours, so it may set
//!   padding and spacing.
//! - [`page_css`]: the page's `WebKit` user stylesheet (user origin,
//!   `!important`). It sets look properties only: colours, border colour
//!   and radius, outline, font family on text-bearing elements, font size
//!   and weight on the root and form controls, accent, selection, scroll
//!   bars, `color-scheme`, and the colour and font custom properties of
//!   sdpi-components. It never sets `display`, `position`, sizes, margins,
//!   padding or flex/grid properties, and it injects no script or DOM
//!   change.
//!
//! **Icon fonts** (template version 2): CSS cannot read an element's font,
//! so the template never touches `i`, `span` or `div` (where icon glyphs
//! live) and skips every element whose class names a recognised icon font
//! ([`ICON_CLASS_MARKERS`]). An author's inline `color` is kept. Text made
//! only of Private Use Area code points is skipped by the readability check.
//!
//! [`READABILITY_SCRIPT`] is the post-load check: every visible text's
//! colour against its effective background at WCAG AA (4.5:1, or 3:1 for
//! large text). It runs in the page's realm; a hostile page can only make
//! it fail, which turns theming off (a cosmetic outcome).

use std::fmt::Write as _;
use std::time::Duration;

use myxstream_ipc::dto::inspector_channel::{InspectorTokens, THEME_TEMPLATE_VERSION, ThemeColor};

/// How long after the themed document loads the check runs: layout and
/// the page's own start-up scripts (including its registration) have
/// settled by then. A fixed schedule, so the outcome is deterministic. A
/// page that has sent no frame by then is taken to have failed to register
/// and is reloaded once unthemed, since a reload after a registration would
/// register twice.
pub const CHECK_DELAY: Duration = Duration::from_millis(500);

/// Class-name markers of the icon fonts template version 2 recognises
/// (Font Awesome, Material Icons and Symbols, Elgato's and generic icon
/// classes). Matched case-insensitively anywhere in `class`.
pub const ICON_CLASS_MARKERS: [&str; 6] = [
    "fa-",
    "material-icons",
    "material-symbols",
    "icon",
    "glyph",
    "sdpi-icon",
];

/// Font Awesome's bare style classes, matched as whole class names.
const FA_CLASSES: [&str; 6] = ["fa", "fas", "far", "fab", "fal", "fad"];

/// Whether `tokens` were built for this helper's template.
#[must_use]
pub fn template_matches(tokens: &InspectorTokens) -> bool {
    tokens.template_version.get() == i64::from(THEME_TEMPLATE_VERSION)
}

pub(crate) fn colour(value: ThemeColor) -> String {
    format!(
        "#{:02x}{:02x}{:02x}",
        value.red.get(),
        value.green.get(),
        value.blue.get()
    )
}

/// WCAG relative luminance of `value`.
fn luminance(value: ThemeColor) -> f64 {
    let channel = |raw: i64| {
        let value = f64::from(u8::try_from(raw).unwrap_or(0)) / 255.0;
        if value <= 0.040_45 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(value.red.get())
        + 0.7152 * channel(value.green.get())
        + 0.0722 * channel(value.blue.get())
}

/// Quotes a font family as one CSS string token: quote and backslash are
/// escaped, control characters become hex escapes ended by a space.
fn css_string(value: &str) -> String {
    let mut out = String::from("\"");
    for character in value.chars() {
        match character {
            '"' | '\\' => {
                out.push('\\');
                out.push(character);
            }
            control if control.is_control() => {
                let _ = write!(out, "\\{:x} ", u32::from(control));
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// Both toolkits use the same neutral button look. Author CSS can still
/// set padding on a page button because its padding default is not important.
fn button_declarations(tokens: &InspectorTokens, priority: &str) -> String {
    let surface = colour(tokens.surface);
    let text = colour(tokens.text);
    let border = colour(tokens.border);
    let radius = tokens.radius_px.get();
    let body = tokens.body_px.get();
    let font = css_string(tokens.font_family.as_str());
    let space = tokens.spacing_px.get();
    format!(
        "background-color: {surface}{priority}; color: {text}{priority}; \
         border-color: {border}{priority}; border-radius: {radius}px{priority}; \
         font-family: {font}{priority}; font-size: {body}px{priority}; \
         font-weight: 400{priority}; padding: {space}px;"
    )
}

/// The native chrome's GTK CSS: the window, the header, status and
/// footer bars, the package badge, secondary text, separators and buttons,
/// all from the GUI's skin values.
#[must_use]
pub fn chrome_css(tokens: &InspectorTokens) -> String {
    let background = colour(tokens.background);
    let surface = colour(tokens.surface);
    let accent = colour(tokens.accent);
    let on_accent = colour(tokens.on_accent);
    let text = colour(tokens.text);
    let secondary = colour(tokens.text_secondary);
    let border = colour(tokens.border);
    let focus = colour(tokens.focus);
    let font = css_string(tokens.font_family.as_str());
    let body = tokens.body_px.get();
    let caption = tokens.caption_px.get();
    let radius = tokens.radius_px.get();
    let space = tokens.spacing_px.get();
    let button = button_declarations(tokens, "");
    format!(
        ".myxstream-window {{ background-color: {background}; color: {text}; \
         font-family: {font}; font-size: {body}px; }}\n\
         .myxstream-content {{ background-color: {surface}; }}\n\
         .myxstream-chrome {{ background-color: {surface}; color: {text}; padding: {space}px; }}\n\
         .myxstream-chrome > * {{ margin-right: {space}px; }}\n\
         .myxstream-badge {{ border-radius: {radius}px; padding: 0 {space}px; \
         background-color: {accent}; color: {on_accent}; font-weight: bold; }}\n\
         .myxstream-action {{ color: {text}; font-weight: bold; }}\n\
         .myxstream-secondary {{ color: {secondary}; font-size: {caption}px; opacity: 1; }}\n\
         .myxstream-window separator {{ background-color: {border}; }}\n\
         .myxstream-window button {{ background-image: none; background-color: {surface}; \
         color: {text}; border-color: {border}; border-radius: {radius}px; }}\n\
         .myxstream-window button.myxstream-close {{ background-image: none; box-shadow: none; \
         text-shadow: none; border-width: 1px; border-style: solid; min-height: {body}px; \
         {button} margin: {space}px 0; }}\n\
         .myxstream-window button:focus {{ outline-color: {focus}; border-color: {focus}; }}\n"
    )
}

/// The chrome without skin values: the GTK
/// theme's own colours (named colours, no literals), the
/// loop-0 badge, and the chrome's spacing, so it stays usable.
pub const FALLBACK_CHROME_CSS: &str = ".myxstream-content { background-color: @theme_bg_color; }\n\
     .myxstream-chrome { padding: 6px 12px; }\n\
     .myxstream-chrome > * { margin-right: 8px; }\n\
     .myxstream-badge { border-radius: 4px; padding: 1px 6px; \
     background-color: @theme_selected_bg_color; color: @theme_selected_fg_color; \
     font-weight: bold; }\n\
     .myxstream-action { font-weight: bold; }\n\
     .myxstream-window button.myxstream-close { background-image: none; box-shadow: none; \
     text-shadow: none; background-color: @theme_bg_color; color: @theme_fg_color; \
     border: 1px solid @borders; padding: 6px; margin: 6px 0; }\n";

/// `:not(…)` over the recognised icon-font classes.
fn not_icon() -> String {
    let mut markers: Vec<String> = ICON_CLASS_MARKERS
        .iter()
        .map(|marker| format!("[class*=\"{marker}\" i]"))
        .collect();
    markers.extend(
        FA_CLASSES
            .iter()
            .map(|class| format!("[class~=\"{class}\"]")),
    );
    format!(":not({})", markers.join(", "))
}

/// The page's user stylesheet, template version 2.
#[must_use]
pub fn page_css(tokens: &InspectorTokens) -> String {
    let surface = colour(tokens.surface);
    let field = colour(tokens.background);
    let accent = colour(tokens.accent);
    let on_accent = colour(tokens.on_accent);
    let text = colour(tokens.text);
    let secondary = colour(tokens.text_secondary);
    let border = colour(tokens.border);
    let focus = colour(tokens.focus);
    let destructive = colour(tokens.destructive);
    let font = css_string(tokens.font_family.as_str());
    let body = tokens.body_px.get();
    let radius = tokens.radius_px.get();
    let scheme = if luminance(tokens.surface) < 0.5 {
        "dark"
    } else {
        "light"
    };
    let icon = not_icon();
    let inked = ":not([style*=\"color\" i])";
    let text_elements = "p, label, legend, li, dt, dd, td, th, caption, figcaption, \
                         summary, h1, h2, h3, h4, h5, h6";
    let fields = "input:not([type=\"checkbox\" i]):not([type=\"radio\" i])\
                  :not([type=\"range\" i]):not([type=\"color\" i]):not([type=\"image\" i]), \
                  select, textarea";
    let button = button_declarations(tokens, " !important");
    format!(
        "/* myXstream page theme, template {THEME_TEMPLATE_VERSION} */\n\
         :root {{ color-scheme: {scheme} !important; accent-color: {accent} !important; \
         scrollbar-color: {secondary} {surface} !important; }}\n\
         * {{ --window-bg-color: {surface} !important; --font-color: {secondary} !important; \
         --input-bg-color: {field} !important; --input-font-color: {text} !important; \
         --font-family: {font} !important; --font-size: {body}px !important; }}\n\
         html, body {{ background-color: {surface} !important; color: {text} !important; \
         font-family: {font} !important; font-size: {body}px !important; \
         font-weight: 400 !important; }}\n\
         :is({text_elements}){icon} {{ font-family: {font} !important; }}\n\
         :is({text_elements}){icon}{inked} {{ color: {text} !important; }}\n\
         :is({fields}){icon} {{ background-color: {field} !important; color: {text} !important; \
         border-color: {border} !important; border-radius: {radius}px !important; \
         font-family: {font} !important; font-size: {body}px !important; \
         font-weight: 400 !important; }}\n\
         :is(button, input[type=\"button\" i], input[type=\"submit\" i]){icon} {{ \
         {button} }}\n\
         a{icon}{inked} {{ color: {accent} !important; }}\n\
         ::selection {{ background-color: {accent} !important; color: {on_accent} !important; }}\n\
         :focus-visible {{ outline-color: {focus} !important; }}\n\
         :is(.sdpi-item-label, .sdpi-heading){icon}{inked} {{ color: {secondary} !important; \
         font-family: {font} !important; }}\n\
         :is(.error, [aria-invalid=\"true\" i]){inked} {{ color: {destructive} !important; }}\n"
    )
}

/// The post-load readability check, evaluated in the page's realm; it
/// yields a boolean.
pub const READABILITY_SCRIPT: &str = r"(function () {
  function rgb(text) { var m = String(text).match(/[\d.]+/g); return m && m.length >= 3 && (m.length < 4 || Number(m[3]) > 0) ? m.slice(0, 3).map(Number) : null; }
  function lum(c) { return c.map(function (v) { v /= 255; return v <= 0.04045 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4); }).reduce(function (a, v, i) { return a + v * [0.2126, 0.7152, 0.0722][i]; }, 0); }
  function back(e) { for (; e; e = e.parentElement) { var c = rgb(getComputedStyle(e).backgroundColor); if (c) return c; } return [255, 255, 255]; }
  function readable(e) { var s = getComputedStyle(e), f = rgb(s.color), b = back(e); if (!f) return false; var a = lum(f), c = lum(b), ratio = (Math.max(a, c) + 0.05) / (Math.min(a, c) + 0.05), size = parseFloat(s.fontSize), large = size >= 24 || (size >= 18.66 && Number(s.fontWeight) >= 700); return ratio >= (large ? 3 : 4.5); }
  function pua(t) { return Array.from(t).every(function (c) { var x = c.codePointAt(0); return (x >= 0xe000 && x <= 0xf8ff) || x >= 0xf0000; }); }
  if (!document.body) return false;
  var walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT), n;
  while ((n = walker.nextNode())) { var e = n.parentElement, t = n.data.trim(); if (!t || !e || e.closest('svg,canvas,script,style,template') || e.offsetParent === null || pua(t)) continue; if (!readable(e)) return false; }
  return Array.prototype.every.call(document.querySelectorAll('input,select,textarea,button'), function (e) { return e.offsetParent === null || readable(e); });
})()";

#[cfg(test)]
mod tests;
