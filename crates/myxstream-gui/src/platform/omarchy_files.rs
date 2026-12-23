//! Resolves the desktop's `FileChooser` backend using `portals.conf(5)`.

use std::collections::BTreeSet;
use std::env;
use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use super::files::CatchAll;

const SUBDIR: &str = "xdg-desktop-portal";
const FILE_CHOOSER: &str = "org.freedesktop.impl.portal.FileChooser";
// Flea appends its own unrestricted choice to the caller filters.
const SUPPLIES_CATCH_ALL: &[&str] = &["flea"];
const USES_CALLER_FILTERS: &[&str] = &["gtk"];

pub(super) fn catch_all() -> CatchAll {
    let (config, backends) = lookup_paths(|key| env::var_os(key));
    let desktops = env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    resolve(&desktops, config.iter().map(PathBuf::as_path), &backends)
}

fn lookup_paths(mut env: impl FnMut(&str) -> Option<OsString>) -> (Vec<PathBuf>, PathBuf) {
    if let Some(override_dir) = env("XDG_DESKTOP_PORTAL_DIR").map(PathBuf::from) {
        // clone: both lookup roots own the override path.
        return (vec![override_dir.clone()], override_dir);
    }
    let home = env("HOME").map(PathBuf::from);
    let config = user_dir(env("XDG_CONFIG_HOME"), home.as_deref(), ".config")
        .into_iter()
        .chain(system_dirs(env("XDG_CONFIG_DIRS"), "/etc/xdg"))
        .chain([PathBuf::from("/etc")])
        .chain(user_dir(
            env("XDG_DATA_HOME"),
            home.as_deref(),
            ".local/share",
        ))
        .chain(system_dirs(
            env("XDG_DATA_DIRS"),
            "/usr/local/share:/usr/share",
        ))
        .chain([PathBuf::from("/usr/share")])
        .map(|path| path.join(SUBDIR));
    let mut config: Vec<_> = config.collect();
    config.dedup();
    (config, Path::new("/usr/share").join(SUBDIR).join("portals"))
}

fn user_dir(value: Option<OsString>, home: Option<&Path>, default: &str) -> Option<PathBuf> {
    value
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| home.map(|home| home.join(default)))
}

fn system_dirs(value: Option<OsString>, default: &str) -> Vec<PathBuf> {
    let value = value
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| default.into());
    env::split_paths(&value)
        .filter(|dir| dir.is_absolute())
        .collect()
}

fn resolve<'a>(
    desktops: &str,
    config_dirs: impl IntoIterator<Item = &'a Path>,
    portal_dir: &Path,
) -> CatchAll {
    let desktops: Vec<_> = desktops
        .split(':')
        .filter(|name| valid_name(name))
        .collect();
    let names: Vec<_> = desktops
        .iter()
        .map(|name| format!("{}-portals.conf", name.to_ascii_lowercase()))
        .chain([String::from("portals.conf")])
        .collect();
    for dir in config_dirs {
        for name in &names {
            let config = match std::fs::read_to_string(dir.join(name)) {
                Ok(config) => config,
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(_) => return CatchAll::Unknown,
            };
            let preferences = group(&config, "preferred");
            let interface = preferences.get(FILE_CHOOSER);
            let default = preferences.get("default");
            if interface
                .or(default)
                .is_some_and(|value| list(value).any(|name| name == "none"))
            {
                return CatchAll::Unknown;
            }
            for name in interface
                .into_iter()
                .chain(default)
                .flat_map(|value| list(value))
            {
                if name == "*" {
                    return wildcard(portal_dir, &desktops);
                }
                if valid_name(name) {
                    match chooser_rank(portal_dir, name, &desktops) {
                        Ok(Some(_)) => return behaviour(name),
                        Ok(None) => {}
                        Err(_) => return CatchAll::Unknown,
                    }
                }
            }
            return CatchAll::Unknown;
        }
    }
    CatchAll::Unknown
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn group<'a>(source: &'a str, name: &str) -> std::collections::BTreeMap<&'a str, &'a str> {
    let mut in_group = false;
    let mut keys = std::collections::BTreeMap::new();
    for line in source.lines().map(str::trim) {
        if let Some(section) = line
            .strip_prefix('[')
            .and_then(|line| line.strip_suffix(']'))
        {
            in_group = section == name;
        } else if in_group
            && !line.starts_with('#')
            && let Some((key, value)) = line.split_once('=')
        {
            keys.insert(key.trim(), value.trim());
        }
    }
    keys
}

fn list(value: &str) -> impl Iterator<Item = &str> {
    value.split(';').map(str::trim)
}

// The portal ranks wildcard matches by the first matching
// UseIn desktop, then backend name. An explicit name ignores the rank.
fn chooser_rank(dir: &Path, name: &str, desktops: &[&str]) -> std::io::Result<Option<usize>> {
    let portal = match std::fs::read_to_string(dir.join(format!("{name}.portal"))) {
        Ok(portal) => portal,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let keys = group(&portal, "portal");
    let supported = keys.get("DBusName").is_some_and(|value| !value.is_empty())
        && keys
            .get("Interfaces")
            .is_some_and(|value| list(value).any(|interface| interface == FILE_CHOOSER));
    let rank = desktops.iter().position(|desktop| {
        keys.get("UseIn")
            .is_some_and(|value| list(value).any(|name| name.eq_ignore_ascii_case(desktop)))
    });
    Ok(supported.then_some(rank.unwrap_or(desktops.len())))
}

fn wildcard(dir: &Path, desktops: &[&str]) -> CatchAll {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return CatchAll::Unknown;
    };
    let mut names = BTreeSet::new();
    for entry in entries {
        let Ok(entry) = entry else {
            return CatchAll::Unknown;
        };
        if let Some(name) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_suffix(".portal"))
        {
            names.insert(name.to_owned());
        }
    }
    let mut best = None;
    for name in &names {
        match chooser_rank(dir, name, desktops) {
            Ok(Some(rank)) if best.is_none_or(|(previous, _)| rank < previous) => {
                best = Some((rank, name));
            }
            Ok(_) => {}
            Err(_) => return CatchAll::Unknown,
        }
    }
    best.map_or(CatchAll::Unknown, |(_, backend)| behaviour(backend))
}

fn behaviour(backend: &str) -> CatchAll {
    if SUPPLIES_CATCH_ALL.contains(&backend) {
        CatchAll::Supplied
    } else if USES_CALLER_FILTERS.contains(&backend) {
        CatchAll::Absent
    } else {
        CatchAll::Unknown
    }
}

#[cfg(test)]
mod tests;
