//! Pure XKB resolution and virtual-keyboard event planning.

use std::path::{Path, PathBuf};

use xkbcommon::xkb;

use super::{HotkeyStroke, RefusalReason};
use crate::omarchy_actions::command_validation::keysym;

const KEYCODE_OFFSET: u32 = 8;
const KEY_RELEASED: u32 = 0;
const KEY_PRESSED: u32 = 1;
const DESKTOP_CONFIG_HOME: &str = "MYXSTREAM_DESKTOP_CONFIG_HOME";
const EXTENDED_FUNCTION_KEY_SYMBOLS: &str = "\
\treplace key <FK13> { type= \"ONE_LEVEL\", symbols[1]= [ F13 ] };\n\
\treplace key <FK14> { type= \"ONE_LEVEL\", symbols[1]= [ F14 ] };\n\
\treplace key <FK15> { type= \"ONE_LEVEL\", symbols[1]= [ F15 ] };\n\
\treplace key <FK16> { type= \"ONE_LEVEL\", symbols[1]= [ F16 ] };\n\
\treplace key <FK17> { type= \"ONE_LEVEL\", symbols[1]= [ F17 ] };\n\
\treplace key <FK18> { type= \"ONE_LEVEL\", symbols[1]= [ F18 ] };\n\
\treplace key <FK19> { type= \"ONE_LEVEL\", symbols[1]= [ F19 ] };\n\
\treplace key <FK20> { type= \"ONE_LEVEL\", symbols[1]= [ F20 ] };\n\
\treplace key <FK21> { type= \"ONE_LEVEL\", symbols[1]= [ F21 ] };\n\
\treplace key <FK22> { type= \"ONE_LEVEL\", symbols[1]= [ F22 ] };\n\
\treplace key <FK23> { type= \"ONE_LEVEL\", symbols[1]= [ F23 ] };\n\
\treplace key <FK24> { type= \"ONE_LEVEL\", symbols[1]= [ F24 ] };\n";
const SYMBOLS_SECTION_END: &str = "\n};\n\n};";

type KeymapAmender = fn(&xkb::Context, &xkb::Keymap) -> Result<xkb::Keymap, RefusalReason>;

struct CompiledKeymap {
    keymap: xkb::Keymap,
    desktop_clash_key: Option<DesktopClashKey>,
    amendment_failed: bool,
}

#[derive(Debug)]
pub(super) struct DesktopClashKey {
    keycode: u32,
    symbols: Vec<u32>,
    matches_empty_key: bool,
}

impl DesktopClashKey {
    pub(super) const fn keycode(&self) -> u32 {
        self.keycode
    }

    pub(super) fn matches_symbol_name(&self, name: &str) -> bool {
        if name.is_empty() {
            return self.matches_empty_key;
        }
        let symbol = xkb::keysym_from_name(name, xkb::KEYSYM_CASE_INSENSITIVE);
        symbol != xkb::keysyms::KEY_NoSymbol.into() && self.symbols.contains(&symbol.raw())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::omarchy_actions) struct Rmlvo {
    pub(in crate::omarchy_actions) rules: String,
    pub(in crate::omarchy_actions) model: String,
    pub(in crate::omarchy_actions) layout: String,
    pub(in crate::omarchy_actions) variant: String,
    pub(in crate::omarchy_actions) options: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::omarchy_actions) struct ResolvedKey {
    pub(in crate::omarchy_actions) keycode: u32,
    pub(in crate::omarchy_actions) modifiers: u32,
    pub(in crate::omarchy_actions) layout: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::omarchy_actions) struct ResolvedModifier {
    pub(in crate::omarchy_actions) keycode: u32,
    pub(in crate::omarchy_actions) mask: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::omarchy_actions) struct ResolvedStroke {
    pub(in crate::omarchy_actions) modifiers: Vec<ResolvedModifier>,
    pub(in crate::omarchy_actions) key: Option<ResolvedKey>,
    layout: u32,
}

#[derive(Debug)]
pub(in crate::omarchy_actions) struct PreparedStroke {
    keymap: Vec<u8>,
    resolved: ResolvedStroke,
    desktop_clash_key: Option<DesktopClashKey>,
}

impl PreparedStroke {
    pub(in crate::omarchy_actions) fn keymap(&self) -> &[u8] {
        &self.keymap
    }

    pub(in crate::omarchy_actions) fn resolved(&self) -> &ResolvedStroke {
        &self.resolved
    }

    pub(super) fn desktop_clash_key(&self) -> Option<&DesktopClashKey> {
        self.desktop_clash_key.as_ref()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::omarchy_actions) enum PlannedEvent {
    Key { keycode: u32, state: u32 },
    Modifiers { depressed: u32, layout: u32 },
}

fn xkb_context(desktop_config_home: Option<&Path>) -> Result<xkb::Context, RefusalReason> {
    let mut context = if desktop_config_home.is_some() {
        xkb::Context::new(xkb::CONTEXT_NO_DEFAULT_INCLUDES)
    } else {
        xkb::Context::new(xkb::CONTEXT_NO_FLAGS)
    };
    // xkbcommon 0.8 has no safe Rust log callback, so keep its diagnostics
    // from bypassing deckd's logging and writing directly to stderr.
    context.set_log_level(xkb::LogLevel::Critical);

    if let Some(config_home) = desktop_config_home {
        if !config_home.is_absolute() {
            return Err(RefusalReason::KeymapCompile);
        }
        let xkb_home = config_home.join("xkb");
        match std::fs::metadata(&xkb_home) {
            Ok(metadata) if metadata.is_dir() => {
                if !context.include_path_append(&xkb_home) {
                    return Err(RefusalReason::KeymapCompile);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Ok(_) | Err(_) => return Err(RefusalReason::KeymapCompile),
        }
        if !context.include_path_append_default() {
            return Err(RefusalReason::KeymapCompile);
        }
    }
    Ok(context)
}

fn compile_with_amender(
    names: &Rmlvo,
    amend: KeymapAmender,
    desktop_config_home: Option<&Path>,
    stroke: Option<&HotkeyStroke>,
) -> Result<CompiledKeymap, RefusalReason> {
    if [
        &names.rules,
        &names.model,
        &names.layout,
        &names.variant,
        &names.options,
    ]
    .into_iter()
    .any(|name| name.as_bytes().contains(&0))
    {
        return Err(RefusalReason::KeymapCompile);
    }
    let context = xkb_context(desktop_config_home)?;
    let keymap = xkb::Keymap::new_from_names(
        &context,
        &names.rules,
        &names.model,
        &names.layout,
        &names.variant,
        Some(names.options.clone()), // clone: xkbcommon owns its mutable options buffer.
        xkb::COMPILE_NO_FLAGS,
    )
    .ok_or(RefusalReason::KeymapCompile)?;
    let desktop_clash_key = stroke.and_then(|stroke| desktop_clash_key(&keymap, stroke));
    match amend(&context, &keymap) {
        Ok(keymap) => Ok(CompiledKeymap {
            keymap,
            desktop_clash_key,
            amendment_failed: false,
        }),
        Err(RefusalReason::KeymapAmendmentCompile) => Ok(CompiledKeymap {
            keymap,
            desktop_clash_key,
            amendment_failed: true,
        }),
        Err(reason) => Err(reason),
    }
}

fn add_extended_function_keys(
    context: &xkb::Context,
    keymap: &xkb::Keymap,
) -> Result<xkb::Keymap, RefusalReason> {
    let mut text = keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1);
    let symbols_end = text
        .rfind(SYMBOLS_SECTION_END)
        .ok_or(RefusalReason::KeymapAmendmentCompile)?;
    text.insert_str(symbols_end, EXTENDED_FUNCTION_KEY_SYMBOLS);
    xkb::Keymap::new_from_string(
        context,
        text,
        xkb::KEYMAP_FORMAT_TEXT_V1,
        xkb::COMPILE_NO_FLAGS,
    )
    .ok_or(RefusalReason::KeymapAmendmentCompile)
}

fn desktop_clash_key(keymap: &xkb::Keymap, stroke: &HotkeyStroke) -> Option<DesktopClashKey> {
    let number = extended_function_key_number(&stroke.key)?;
    let keycode = keymap.key_by_name(&format!("FK{number}"))?;
    let depressed = stroke.modifiers.iter().try_fold(0_u32, |mask, modifier| {
        Some(mask | resolve_modifier(keymap, modifier)?.mask)
    })?;
    let mut state = xkb::State::new(keymap);
    state.update_mask(depressed, 0, 0, 0, 0, 0);

    // Hyprland normally resolves the key through an xkb state carrying the
    // stroke's exact modifiers. Live evidence also shows unshifted binding
    // identity can win, so retain group zero's level-one symbol as well.
    let state_symbol = state.key_get_one_sym(keycode).raw();
    let level_one_symbol = keymap
        .key_get_syms_by_level(keycode, 0, 0)
        .first()
        .map_or(xkb::keysyms::KEY_NoSymbol, |symbol| symbol.raw());
    let no_symbol = xkb::keysyms::KEY_NoSymbol;
    let matches_empty_key = state_symbol == no_symbol || level_one_symbol == no_symbol;
    let mut symbols = [state_symbol, level_one_symbol]
        .into_iter()
        .filter(|symbol| *symbol != no_symbol)
        .collect::<Vec<_>>();
    symbols.sort_unstable();
    symbols.dedup();
    Some(DesktopClashKey {
        keycode: keycode.raw(),
        symbols,
        matches_empty_key,
    })
}

fn serialise(keymap: &xkb::Keymap) -> Vec<u8> {
    let mut bytes = keymap
        .get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1)
        .into_bytes();
    bytes.push(0);
    bytes
}

pub(in crate::omarchy_actions) fn prepare_stroke(
    names: &Rmlvo,
    stroke: &HotkeyStroke,
) -> Result<PreparedStroke, RefusalReason> {
    let desktop_config_home = std::env::var_os(DESKTOP_CONFIG_HOME)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    prepare_stroke_with_amender(
        names,
        stroke,
        add_extended_function_keys,
        desktop_config_home.as_deref(),
    )
}

fn prepare_stroke_with_amender(
    names: &Rmlvo,
    stroke: &HotkeyStroke,
    amend: KeymapAmender,
    desktop_config_home: Option<&Path>,
) -> Result<PreparedStroke, RefusalReason> {
    let mut compiled = compile_with_amender(names, amend, desktop_config_home, Some(stroke))?;
    if compiled.amendment_failed && extended_function_key_number(&stroke.key).is_some() {
        return Err(RefusalReason::KeymapAmendmentCompile);
    }
    let desktop_clash_key = compiled.desktop_clash_key.take();
    let resolved = resolve(&compiled.keymap, stroke).ok_or(RefusalReason::KeyNotInLayout)?;
    Ok(PreparedStroke {
        keymap: serialise(&compiled.keymap),
        resolved,
        desktop_clash_key,
    })
}

fn resolve(keymap: &xkb::Keymap, stroke: &HotkeyStroke) -> Option<ResolvedStroke> {
    let modifiers = stroke
        .modifiers
        .iter()
        .map(|modifier| resolve_modifier(keymap, modifier))
        .collect::<Option<Vec<_>>>()?;
    let authored = modifiers
        .iter()
        .fold(0_u32, |mask, modifier| mask | modifier.mask);
    let key = if stroke.key.is_empty() {
        None
    } else {
        Some(resolve_symbol(keymap, &stroke.key, authored)?)
    };
    if key.is_none() && modifiers.is_empty() {
        return None;
    }
    let layout = key.map_or(0, |resolved| resolved.layout);
    Some(ResolvedStroke {
        modifiers,
        key,
        layout,
    })
}

fn resolve_symbol(keymap: &xkb::Keymap, key: &str, authored: u32) -> Option<ResolvedKey> {
    let symbol = keysym(key)?;
    let wanted = xkb::keysym_from_name(&symbol, xkb::KEYSYM_NO_FLAGS);
    if wanted == xkb::keysyms::KEY_NoSymbol.into() {
        return None;
    }
    if let Some(number) = extended_function_key_number(&symbol) {
        let keycode = keymap.key_by_name(&format!("FK{number}"))?;
        if !keymap
            .key_get_syms_by_level(keycode, 0, 0)
            .contains(&wanted)
        {
            return None;
        }
        return Some(ResolvedKey {
            keycode: keycode.raw().checked_sub(KEYCODE_OFFSET)?,
            modifiers: authored,
            layout: 0,
        });
    }
    let mut best: Option<(u32, ResolvedKey)> = None;
    keymap.key_for_each(|keymap, keycode| {
        for layout in 0..keymap.num_layouts_for_key(keycode) {
            for level in 0..keymap.num_levels_for_key(keycode, layout) {
                if !keymap
                    .key_get_syms_by_level(keycode, layout, level)
                    .contains(&wanted)
                {
                    continue;
                }
                let Some(level_mask) = modifier_mask_for_level(keymap, keycode, layout, level)
                else {
                    continue;
                };
                let Some(real_keycode) = keycode.raw().checked_sub(KEYCODE_OFFSET) else {
                    continue;
                };
                let candidate = ResolvedKey {
                    keycode: real_keycode,
                    modifiers: authored | level_mask,
                    layout,
                };
                let weight = level_mask.count_ones();
                if best.is_none_or(|(best_weight, best_key)| {
                    (weight, layout, real_keycode)
                        < (best_weight, best_key.layout, best_key.keycode)
                }) {
                    best = Some((weight, candidate));
                }
            }
        }
    });
    best.map(|(_, resolved)| resolved)
}

fn extended_function_key_number(symbol: &str) -> Option<u8> {
    symbol
        .strip_prefix('F')?
        .parse::<u8>()
        .ok()
        .filter(|number| (13..=24).contains(number))
}

fn resolve_modifier(keymap: &xkb::Keymap, modifier: &str) -> Option<ResolvedModifier> {
    let name = match modifier {
        "CTRL" | "CTRL_L" => "LCTL",
        "CTRL_R" => "RCTL",
        "ALT" | "ALT_L" => "LALT",
        "ALT_R" => "RALT",
        "SHIFT" | "SHIFT_L" => "LFSH",
        "SHIFT_R" => "RTSH",
        "SUPER" | "SUPER_L" => "LWIN",
        "SUPER_R" => "RWIN",
        _ => return None,
    };
    let keycode = keymap.key_by_name(name)?;
    let mut state = xkb::State::new(keymap);
    state.update_key(keycode, xkb::KeyDirection::Down);
    let mask = state.serialize_mods(xkb::STATE_MODS_DEPRESSED);
    Some(ResolvedModifier {
        keycode: keycode.raw().checked_sub(KEYCODE_OFFSET)?,
        mask,
    })
}

pub(in crate::omarchy_actions) fn planned_events(stroke: &ResolvedStroke) -> Vec<PlannedEvent> {
    let mut events = Vec::new();
    let mut depressed = 0_u32;
    for modifier in &stroke.modifiers {
        events.push(PlannedEvent::Key {
            keycode: modifier.keycode,
            state: KEY_PRESSED,
        });
        depressed |= modifier.mask;
        events.push(PlannedEvent::Modifiers {
            depressed,
            layout: stroke.layout,
        });
    }
    if let Some(key) = stroke.key {
        if key.modifiers != depressed {
            events.push(PlannedEvent::Modifiers {
                depressed: key.modifiers,
                layout: stroke.layout,
            });
        }
        events.push(PlannedEvent::Key {
            keycode: key.keycode,
            state: KEY_PRESSED,
        });
        events.push(PlannedEvent::Key {
            keycode: key.keycode,
            state: KEY_RELEASED,
        });
        if key.modifiers != depressed || stroke.modifiers.is_empty() {
            events.push(PlannedEvent::Modifiers {
                depressed,
                layout: stroke.layout,
            });
        }
    }
    for (index, modifier) in stroke.modifiers.iter().enumerate().rev() {
        events.push(PlannedEvent::Key {
            keycode: modifier.keycode,
            state: KEY_RELEASED,
        });
        depressed = stroke
            .modifiers
            .iter()
            .take(index)
            .fold(0_u32, |mask, modifier| mask | modifier.mask);
        events.push(PlannedEvent::Modifiers {
            depressed,
            layout: stroke.layout,
        });
    }
    events
}

fn modifier_mask_for_level(
    keymap: &xkb::Keymap,
    keycode: xkb::Keycode,
    layout: u32,
    level: u32,
) -> Option<u32> {
    let modifier_count = keymap.num_mods().min(u32::BITS);
    let mut state = xkb::State::new(keymap);
    for mask in modifier_candidates(modifier_count) {
        state.update_mask(mask, 0, 0, layout, 0, 0);
        if state.key_get_layout(keycode) == layout && state.key_get_level(keycode, layout) == level
        {
            return Some(mask);
        }
    }
    None
}

fn modifier_candidates(count: u32) -> Vec<u32> {
    let mut masks = vec![0];
    for first in 0..count {
        masks.push(1_u32 << first);
    }
    for first in 0..count {
        for second in (first + 1)..count {
            masks.push((1_u32 << first) | (1_u32 << second));
        }
    }
    for first in 0..count {
        for second in (first + 1)..count {
            for third in (second + 1)..count {
                masks.push((1_u32 << first) | (1_u32 << second) | (1_u32 << third));
            }
        }
    }
    masks
}

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(in crate::omarchy_actions) use fixture_tests::{
    compile_keymap, has_level_one_symbol, has_only_level_one_symbol,
    prepare_stroke_with_config_home, prepare_stroke_with_failed_amendment, resolve_stroke,
    state_resolves_symbol,
};
