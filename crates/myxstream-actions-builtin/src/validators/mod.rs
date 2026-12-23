//! Pure built-in settings and container validators shared by daemon and CLI.

mod settings;
pub mod texts;

pub use settings::{TimeZoneCatalog, Validators};

/// Whole-profile validation policy. Store loading can admit a stored
/// absolute Timer sound path without checking its file type.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StoredSettingsPolicy {
    HostPublication,
    StorePublication,
}

/// Masks values that remain valid only for stored-data compatibility.
/// The caller validates this copy and retains the stored bytes unchanged.
pub fn mask_stored_settings(value: &mut serde_json::Value, policy: StoredSettingsPolicy) {
    match value {
        serde_json::Value::Object(object) => {
            let is_timer = object
                .get("action")
                .and_then(|action| action.get("uuid"))
                .and_then(serde_json::Value::as_str)
                == Some(crate::ids::DECK_TIMER);
            if is_timer
                && let Some(settings) = object
                    .get_mut("settings")
                    .and_then(serde_json::Value::as_object_mut)
            {
                let stored_custom_file = policy == StoredSettingsPolicy::StorePublication
                    && settings.get("sound").and_then(serde_json::Value::as_str) == Some("custom")
                    && settings
                        .get("soundFile")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|file| {
                            !file.is_empty() && std::path::Path::new(file).is_absolute()
                        });
                if stored_custom_file {
                    settings.insert(
                        "soundFile".into(),
                        serde_json::Value::String("/stored.wav".into()),
                    );
                }
                if settings
                    .get("duration")
                    .and_then(serde_json::Value::as_u64)
                    .is_some_and(|duration| duration > 3600)
                {
                    settings.insert("duration".into(), serde_json::Value::from(3600));
                }
            }
            let is_system_gauge = object
                .get("action")
                .and_then(|action| action.get("uuid"))
                .and_then(serde_json::Value::as_str)
                .is_some_and(|action| {
                    matches!(
                        action,
                        crate::ids::SYSTEM_INFO | crate::ids::SYSTEM_AI_USAGE
                    )
                });
            if is_system_gauge
                && let Some(settings) = object
                    .get_mut("settings")
                    .and_then(serde_json::Value::as_object_mut)
            {
                if settings
                    .get("background")
                    .is_some_and(|value| !settings::valid_gauge_background(value))
                {
                    settings.insert(
                        "background".into(),
                        serde_json::Value::String("transparent".into()),
                    );
                }
                if settings
                    .get("plateColour")
                    .is_some_and(|value| !settings::valid_plate_colour(value))
                {
                    settings.insert(
                        "plateColour".into(),
                        serde_json::Value::String("cyan".into()),
                    );
                }
            }
            for child in object.values_mut() {
                mask_stored_settings(child, policy);
            }
        }
        serde_json::Value::Array(values) => {
            for child in values {
                mask_stored_settings(child, policy);
            }
        }
        _ => {}
    }
}
