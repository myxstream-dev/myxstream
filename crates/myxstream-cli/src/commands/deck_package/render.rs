//! CLI output for bundled profiles.

use crate::output::PlainValue;

/// The member at the dotted `path` (`dict.get` per step).
fn at<'a>(value: &'a PlainValue, path: &str) -> Option<&'a PlainValue> {
    path.split('.').try_fold(value, |value, key| value.get(key))
}

/// `str()` of the member at `path`; `''` when absent.
fn text(value: &PlainValue, path: &str) -> String {
    at(value, path).map_or_else(String::new, PlainValue::display)
}

/// The list at `path`; empty when absent or not a list.
fn items<'a>(value: &'a PlainValue, path: &str) -> &'a [PlainValue] {
    match at(value, path) {
        Some(PlainValue::List(items)) => items,
        _ => &[],
    }
}

fn truthy(value: &PlainValue, path: &str) -> bool {
    at(value, path).is_some_and(PlainValue::is_truthy)
}

/// The bundled profiles text over a `BundledProfileListing`; `serial` shows an
/// `installed[].deviceId` as its device's serial.
pub(super) fn bundled_profiles(
    listing: &PlainValue,
    serial: impl Fn(&PlainValue) -> String,
) -> String {
    let profiles = items(listing, "profiles");
    if profiles.is_empty() {
        return String::from("This package contains no bundled profiles.");
    }
    let mut lines = vec![format!("Installation: {}", text(listing, "installationId"))];
    for profile in profiles {
        let mut attributes = vec![format!("device type {}", text(profile, "deviceType"))];
        attributes.push(String::from(
            if matches!(at(profile, "importSupport"), Some(PlainValue::Str(support)) if support == "eligible")
            {
                "eligible for bounded import"
            } else {
                "device not yet supported"
            },
        ));
        attributes.push(String::from(if truthy(profile, "autoInstall") {
            "auto-install"
        } else {
            "explicit install"
        }));
        if truthy(profile, "readonly") {
            attributes.push(String::from("read-only"));
        }
        let installs = items(profile, "installed");
        let installed = if installs.is_empty() {
            String::from("not installed")
        } else {
            installs
                .iter()
                .map(|row| format!("{} as {}", serial(row), text(row, "name")))
                .collect::<Vec<_>>()
                .join(", ")
        };
        lines.push(format!(
            "{} — {}\n  {installed}",
            text(profile, "name"),
            attributes.join(" · ")
        ));
    }
    lines.join("\n")
}

/// The bundled install text over the `plugin.package.installProfile` result;
/// `serial` is the CLI's argument.
pub(super) fn bundled_install(result: &PlainValue, serial: &str) -> String {
    let state = if truthy(result, "installed") {
        "Installed"
    } else {
        "Already installed"
    };
    format!(
        "{state}: {}\nDevice: {serial}\nProfile: {}",
        text(result, "name"),
        text(result, "profileId")
    )
}

#[cfg(test)]
mod tests;
