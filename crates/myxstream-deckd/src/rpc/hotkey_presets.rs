//! Seam-neutral hotkey preset wire conversion.

use myxstream_ipc::dto::deck::general::{
    Hotkey, HotkeyParts, HotkeyPreset, Modifier, PresetsResult,
};
use myxstream_ipc::error::{RpcError, ToRpc};
use myxstream_ipc::types::{BoundedVec, Text};

use crate::desktop::{HotkeyModifier, HotkeyPresetRow};

use crate::wire::wire_invariant;

pub(super) fn result(
    revision: myxstream_ipc::types::Revision,
    rows: Vec<HotkeyPresetRow>,
) -> Result<PresetsResult, RpcError> {
    let presets = rows
        .into_iter()
        .map(|row| {
            let group_bytes = row.group.len();
            let label_bytes = row.label.len();
            let key_bytes = row.key.len();
            Ok(HotkeyPreset {
                group: Text::new(row.group).map_err(|error| {
                    wire_invariant(
                        "hotkey_presets::result",
                        "group",
                        error.reason(),
                        Some(group_bytes),
                    )
                    .to_rpc()
                })?,
                label: Text::new(row.label).map_err(|error| {
                    wire_invariant(
                        "hotkey_presets::result",
                        "label",
                        error.reason(),
                        Some(label_bytes),
                    )
                    .to_rpc()
                })?,
                hotkey: Hotkey::new(HotkeyParts {
                    mods: BoundedVec::new(row.modifiers.into_iter().map(wire_modifier).collect())
                        .map_err(|error| {
                        wire_invariant(
                            "hotkey_presets::result",
                            "hotkey.mods",
                            error.reason(),
                            None,
                        )
                        .to_rpc()
                    })?,
                    key: Text::new(row.key).map_err(|error| {
                        wire_invariant(
                            "hotkey_presets::result",
                            "key",
                            error.reason(),
                            Some(key_bytes),
                        )
                        .to_rpc()
                    })?,
                })
                .map_err(|error| {
                    wire_invariant("hotkey_presets::result", "Hotkey", error.reason(), None)
                        .to_rpc()
                })?,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(PresetsResult {
        revision,
        presets: BoundedVec::new(presets).map_err(|error| {
            wire_invariant("hotkey_presets::result", "presets", error.reason(), None).to_rpc()
        })?,
    })
}

const fn wire_modifier(modifier: HotkeyModifier) -> Modifier {
    match modifier {
        HotkeyModifier::Ctrl => Modifier::Ctrl,
        HotkeyModifier::Alt => Modifier::Alt,
        HotkeyModifier::Shift => Modifier::Shift,
        HotkeyModifier::Super => Modifier::Super,
    }
}
