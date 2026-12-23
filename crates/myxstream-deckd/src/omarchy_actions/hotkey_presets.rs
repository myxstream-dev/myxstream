//! Omarchy-owned hotkey preset table and live binding overlay.

use super::{
    HotkeyModifier, HotkeyPresetRow, Map, OmarchyActions, Value, command_validation::keysym,
};

const NONE: &[HotkeyModifier] = &[];
const CTRL: &[HotkeyModifier] = &[HotkeyModifier::Ctrl];
const ALT: &[HotkeyModifier] = &[HotkeyModifier::Alt];
const SHIFT_SUPER: &[HotkeyModifier] = &[HotkeyModifier::Shift, HotkeyModifier::Super];
const CTRL_SHIFT: &[HotkeyModifier] = &[HotkeyModifier::Ctrl, HotkeyModifier::Shift];
const CTRL_SUPER: &[HotkeyModifier] = &[HotkeyModifier::Ctrl, HotkeyModifier::Super];
const ALT_SUPER: &[HotkeyModifier] = &[HotkeyModifier::Alt, HotkeyModifier::Super];
const SUPER: &[HotkeyModifier] = &[HotkeyModifier::Super];

struct Definition {
    group: &'static str,
    label: &'static str,
    modifiers: &'static [HotkeyModifier],
    key: &'static str,
    description: Option<&'static str>,
}

// rpc-01-read.norm.jsonl, response id 20. Binding descriptions are the
// Omarchy adapter's mapping from the current desktop to those fixed rows.
const DEFINITIONS: [Definition; 28] = [
    Definition {
        group: "Editing",
        label: "Cut",
        modifiers: CTRL,
        key: "X",
        description: None,
    },
    Definition {
        group: "Editing",
        label: "Copy",
        modifiers: CTRL,
        key: "C",
        description: None,
    },
    Definition {
        group: "Editing",
        label: "Paste",
        modifiers: CTRL,
        key: "V",
        description: None,
    },
    Definition {
        group: "Editing",
        label: "Undo",
        modifiers: CTRL,
        key: "Z",
        description: None,
    },
    Definition {
        group: "Editing",
        label: "Redo",
        modifiers: CTRL_SHIFT,
        key: "Z",
        description: None,
    },
    Definition {
        group: "Editing",
        label: "Select All",
        modifiers: CTRL,
        key: "A",
        description: None,
    },
    Definition {
        group: "Editing",
        label: "Save",
        modifiers: CTRL,
        key: "S",
        description: None,
    },
    Definition {
        group: "Editing",
        label: "Print",
        modifiers: CTRL,
        key: "P",
        description: None,
    },
    Definition {
        group: "Editing",
        label: "Emoji Picker",
        modifiers: CTRL_SUPER,
        key: "E",
        description: Some("Emojis"),
    },
    Definition {
        group: "Editing",
        label: "Universal Copy",
        modifiers: SUPER,
        key: "C",
        description: Some("Universal copy"),
    },
    Definition {
        group: "Editing",
        label: "Universal Paste",
        modifiers: SUPER,
        key: "V",
        description: Some("Universal paste"),
    },
    Definition {
        group: "Editing",
        label: "Universal Cut",
        modifiers: SUPER,
        key: "X",
        description: Some("Universal cut"),
    },
    Definition {
        group: "General",
        label: "Open File Manager",
        modifiers: SHIFT_SUPER,
        key: "F",
        description: Some("File manager"),
    },
    Definition {
        group: "General",
        label: "Open System Menu",
        modifiers: SUPER,
        key: "ESCAPE",
        description: Some("System menu"),
    },
    Definition {
        group: "General",
        label: "Open App Launcher",
        modifiers: ALT_SUPER,
        key: "SPACE",
        description: Some("Omarchy menu"),
    },
    Definition {
        group: "General",
        label: "Open Terminal",
        modifiers: SUPER,
        key: "RETURN",
        description: Some("Terminal"),
    },
    Definition {
        group: "Window Management",
        label: "Swap Window Left",
        modifiers: SHIFT_SUPER,
        key: "LEFT",
        description: Some("Swap window to the left"),
    },
    Definition {
        group: "Window Management",
        label: "Swap Window Right",
        modifiers: SHIFT_SUPER,
        key: "RIGHT",
        description: Some("Swap window to the right"),
    },
    Definition {
        group: "Window Management",
        label: "Full Screen",
        modifiers: SUPER,
        key: "F",
        description: Some("Full screen"),
    },
    Definition {
        group: "Window Management",
        label: "Move Window to Scratchpad",
        modifiers: ALT_SUPER,
        key: "S",
        description: Some("Move window to scratchpad"),
    },
    Definition {
        group: "Window Management",
        label: "Close Window",
        modifiers: SUPER,
        key: "W",
        description: Some("Close window"),
    },
    Definition {
        group: "Window Management",
        label: "Toggle Floating",
        modifiers: SUPER,
        key: "T",
        description: Some("Toggle window floating/tiling"),
    },
    Definition {
        group: "Screenshots",
        label: "Screenshot",
        modifiers: NONE,
        key: "PRINT",
        description: Some("Screenshot"),
    },
    Definition {
        group: "Screenshots",
        label: "Screen Recording",
        modifiers: ALT,
        key: "PRINT",
        description: Some("Screenrecording"),
    },
    Definition {
        group: "Screenshots",
        label: "Colour Picker",
        modifiers: SUPER,
        key: "PRINT",
        description: Some("Color picker"),
    },
    Definition {
        group: "Omarchy",
        label: "Lock System",
        modifiers: CTRL_SUPER,
        key: "L",
        description: Some("Lock system"),
    },
    Definition {
        group: "Omarchy",
        label: "Clipboard Manager",
        modifiers: CTRL_SUPER,
        key: "V",
        description: Some("Clipboard manager"),
    },
    Definition {
        group: "Omarchy",
        label: "Toggle Night Light",
        modifiers: CTRL_SUPER,
        key: "N",
        description: Some("Toggle nightlight"),
    },
];

pub(super) fn defaults() -> Vec<HotkeyPresetRow> {
    DEFINITIONS
        .iter()
        .map(|definition| HotkeyPresetRow {
            group: definition.group.to_owned(),
            label: definition.label.to_owned(),
            modifiers: definition.modifiers.to_vec(),
            key: definition.key.to_owned(),
        })
        .collect()
}

impl OmarchyActions {
    pub(super) async fn read_hotkey_presets(&self) -> Result<Vec<HotkeyPresetRow>, String> {
        let output = self.run(&["hyprctl", "-j", "binds"]).await?;
        if output.code != 0 {
            return Err(String::from("Desktop binding query failed"));
        }
        let bindings = serde_json::from_slice::<Value>(&output.stdout)
            .ok()
            .and_then(|value| value.as_array().cloned())
            .ok_or_else(|| String::from("Desktop binding query was invalid"))?;
        let mut presets = defaults();
        for (definition, preset) in DEFINITIONS.iter().zip(&mut presets) {
            let Some(description) = definition.description else {
                continue;
            };
            let Some((modifiers, key)) = bindings
                .iter()
                .filter_map(Value::as_object)
                .filter(|row| {
                    row.get("description")
                        .and_then(Value::as_str)
                        .is_some_and(|value| value.eq_ignore_ascii_case(description))
                })
                .find_map(binding_hotkey)
            else {
                continue;
            };
            preset.modifiers = modifiers;
            preset.key = key;
        }
        Ok(presets)
    }
}

fn binding_hotkey(row: &Map<String, Value>) -> Option<(Vec<HotkeyModifier>, String)> {
    const KNOWN_MASK: u64 = 1 | 4 | 8 | 64;

    if row.get("submap").and_then(Value::as_str) != Some("")
        || row.get("mouse").and_then(Value::as_bool) != Some(false)
    {
        return None;
    }
    let mask = row.get("modmask").and_then(Value::as_u64)?;
    if mask & !KNOWN_MASK != 0 {
        return None;
    }
    let modifiers = [
        (4, HotkeyModifier::Ctrl),
        (8, HotkeyModifier::Alt),
        (1, HotkeyModifier::Shift),
        (64, HotkeyModifier::Super),
    ]
    .into_iter()
    .filter(|(bit, _)| mask & bit != 0)
    .map(|(_, modifier)| modifier)
    .collect::<Vec<_>>();
    let key = row.get("key").and_then(Value::as_str)?.to_ascii_uppercase();
    if key.len() > 32 || keysym(&key).is_none() || key.is_empty() && modifiers.is_empty() {
        return None;
    }
    Some((modifiers, key))
}
