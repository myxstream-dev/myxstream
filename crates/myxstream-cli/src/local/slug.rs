//! Slug ids (`sanitise_id`, `myxstream_core::ids::sanitise_id`).

use myxstream_core::ids::sanitise_id;

/// `channel add`, `mix create`, `profile save`: `--id` when it is a
/// non-empty string (sent as given), else `sanitise_id(name)`.
pub(crate) fn id_or_slug(explicit: Option<&str>, name: &str) -> String {
    match explicit {
        Some(id) if !id.is_empty() => id.to_owned(),
        _ => sanitise_id(name),
    }
}

/// `channel effects add`: the base id `sanitise_id(--id or kind)`; the
/// explicit id is slugged too.
pub(crate) fn effect_base(explicit: Option<&str>, kind: &str) -> String {
    match explicit {
        Some(id) if !id.is_empty() => sanitise_id(id),
        _ => sanitise_id(kind),
    }
}

#[cfg(test)]
mod tests;
