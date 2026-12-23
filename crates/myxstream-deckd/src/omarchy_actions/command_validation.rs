//! Command validation responsibilities.

use myxstream_core::ids::is_desktop_id;

use super::*;

pub(super) fn text<'a>(args: &'a Map<String, Value>, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| String::from("Configure action"))
}

pub(super) fn checked_url(url: &str) -> Result<&str, String> {
    let url = url.trim();
    if url.len() > 2048
        || url.chars().any(|character| character < ' ')
        || crate::desktop_http::website_uri(url).is_none()
    {
        Err(String::from(
            "URL must be an HTTP(S) address without credentials",
        ))
    } else {
        Ok(url)
    }
}

/// Open and Run Command: Open takes viewable non-executables; Run
/// Command takes strict absolute, regular, non-set-id,
/// non-group/world-writable executables.
pub(super) fn safe_file(path: &Path) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    file_allowed(path, &metadata)
}

pub(super) fn file_allowed(path: &Path, metadata: &std::fs::Metadata) -> bool {
    (metadata.is_file() || metadata.is_dir())
        && path
            .extension()
            .is_none_or(|suffix| !suffix.eq_ignore_ascii_case("desktop"))
        && !(metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

/// Expands `~` and paths beginning with `~/` against the current user's home.
/// Tilde prefixes naming another user and other relative paths are invalid.
/// The caller stores the authoring-normalised text and expands it only at
/// the desktop probe or launch boundary.
pub(super) fn expand_home_path(value: &str, home: Option<&Path>) -> Option<PathBuf> {
    use std::path::Component;

    if value.contains('\0') {
        return None;
    }
    let path = Path::new(value);
    if path.is_absolute() {
        return Some(lexical_normalise(path));
    }
    if value == "~" {
        return home.map(Path::to_path_buf);
    }
    let relative = value.strip_prefix("~/")?.trim_start_matches('/');
    let mut suffix = PathBuf::new();
    for component in Path::new(relative).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                suffix.pop().then_some(())?;
            }
            Component::Normal(part) => suffix.push(part),
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    home.map(|home| home.join(suffix))
}

pub(super) fn safe_executable(path: &Path) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    executable_mode_allowed(path, &metadata)
        && rustix::fs::access(path, rustix::fs::Access::EXEC_OK).is_ok()
}

pub(super) fn executable_mode_allowed(path: &Path, metadata: &std::fs::Metadata) -> bool {
    let mode = metadata.permissions().mode();
    path.is_absolute() && metadata.is_file() && mode & 0o022 == 0 && mode & 0o6000 == 0
}

/// A Run Command working folder must already exist and be a directory.
pub(super) fn safe_directory(path: &Path) -> bool {
    path.is_absolute() && path.metadata().is_ok_and(|metadata| metadata.is_dir())
}

pub(super) fn valid_address(value: &str) -> bool {
    value.strip_prefix("0x").is_some_and(|digits| {
        !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}

#[derive(Debug)]
pub(super) struct ApplicationIdentity {
    pub(super) windows: HashSet<String>,
    pub(super) terminal: bool,
    pub(super) terminal_program: Option<TerminalProgram>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct TerminalProgram {
    /// The PATH-found path passed to the desktop launcher, without following
    /// symbolic links.
    pub(super) launch_path: PathBuf,
    /// The canonical executable or script identity used only for matching.
    pub(super) canonical_path: PathBuf,
    /// A script's canonical shebang interpreter; `None` for a binary.
    pub(super) interpreter: Option<PathBuf>,
    /// False for a shell, `env`, or a bare interpreter desktop command.
    pub(super) direct_match_allowed: bool,
}

pub(super) fn identities(
    roots: &[PathBuf],
    processes: &dyn ProcessSeam,
    desktop_id: &str,
) -> Option<ApplicationIdentity> {
    if !is_desktop_id(desktop_id) {
        return None;
    }
    let entry = desktop_entry(roots, processes, desktop_id)?;
    let mut identities = HashSet::from([desktop_id.trim_end_matches(".desktop").to_lowercase()]);
    for key in ["StartupWMClass", "Exec"] {
        if let Some(value) = entry.get(key) {
            let value = if key == "Exec" {
                Path::new(value.split_whitespace().next().unwrap_or(""))
                    .file_name()?
                    .to_string_lossy()
                    .into_owned()
            } else {
                // clone: the identity set owns the desktop-entry value.
                value.clone()
            };
            if !value.is_empty() {
                identities.insert(value.to_lowercase());
            }
        }
    }
    let terminal = entry.get("Terminal").is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes"
        )
    });
    let terminal_program = terminal
        .then(|| entry.get("Exec").and_then(|exec| exec_program(exec)))
        .flatten()
        .and_then(|program| processes.resolve_program(OsStr::new(&program)))
        .map(|launch_path| {
            let canonical_path = processes.canonical_program(&launch_path);
            let interpreter = processes.script_interpreter(&launch_path);
            let direct_match_allowed =
                interpreter.is_some() || !ambiguous_terminal_program(&launch_path);
            TerminalProgram {
                launch_path,
                canonical_path,
                interpreter,
                direct_match_allowed,
            }
        });
    Some(ApplicationIdentity {
        windows: identities,
        terminal,
        terminal_program,
    })
}

/// Programs whose identity describes a command runner rather than the app
/// that owns a terminal window. This conservative list is confined to the
/// terminal matcher; ordinary launches still receive the PATH-found argv[0].
fn ambiguous_terminal_program(program: &Path) -> bool {
    let Some(name) = program.file_name().and_then(OsStr::to_str) else {
        return true;
    };
    let name = name.to_ascii_lowercase();
    matches!(
        name.as_str(),
        "sh" | "bash"
            | "dash"
            | "zsh"
            | "fish"
            | "nu"
            | "ksh"
            | "mksh"
            | "csh"
            | "tcsh"
            | "env"
            | "perl"
            | "ruby"
            | "node"
            | "nodejs"
            | "php"
            | "lua"
            | "luajit"
            | "tclsh"
            | "wish"
    ) || name == "python"
        || name == "python2"
        || name == "python3"
        || name.strip_prefix("python").is_some_and(|version| {
            !version.is_empty() && version.chars().all(|c| c.is_ascii_digit() || c == '.')
        })
}

/// The executable word of a desktop entry's `Exec` line. Desktop field
/// codes occur after this word; quoting and backslash escaping are decoded
/// only far enough to resolve the program through the launch seam.
fn exec_program(exec: &str) -> Option<String> {
    let mut word = String::new();
    let mut quote = None;
    let mut escaped = false;
    for character in exec.trim_start().chars() {
        if escaped {
            word.push(character);
            escaped = false;
        } else if character == '\\' {
            escaped = true;
        } else if let Some(end) = quote {
            if character == end {
                quote = None;
            } else {
                word.push(character);
            }
        } else if matches!(character, '\'' | '"') {
            quote = Some(character);
        } else if character.is_whitespace() {
            break;
        } else {
            word.push(character);
        }
    }
    (!word.is_empty() && quote.is_none() && !escaped).then_some(word)
}

/// The first visible entry with this id in data-root order; `None` as
/// soon as a file with that id cannot be read.
pub(super) fn desktop_entry(
    roots: &[PathBuf],
    processes: &dyn ProcessSeam,
    desktop_id: &str,
) -> Option<BTreeMap<String, String>> {
    for (id, path) in omarchy_entries::files(roots) {
        if id != OsStr::new(desktop_id) {
            continue;
        }
        let entry = omarchy_entries::read(&path)?;
        if omarchy_entries::visible(&entry, |tool| processes.tool_available(tool)) {
            return Some(entry);
        }
    }
    None
}

pub(super) fn close_executable(
    proc_root: &Path,
    processes: &dyn ProcessSeam,
    path: &str,
    force: bool,
) -> usize {
    let target = Path::new(path);
    if !target.is_absolute() || path.contains('\0') {
        return 0;
    }
    let Ok(target) = target.canonicalize() else {
        return 0;
    };
    let target = lexical_normalise(&target);
    let pids = fs::read_dir(proc_root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().to_string_lossy().parse::<u32>().ok())
        .filter(|pid| {
            fs::read_link(proc_root.join(pid.to_string()).join("exe"))
                .is_ok_and(|exe| lexical_normalise(&without_deleted(&exe)) == target)
        })
        .collect::<std::collections::BTreeSet<_>>();
    let own = rustix::process::getuid().as_raw();
    pids.into_iter()
        .filter(|pid| *pid > 1 && *pid != std::process::id())
        .filter(|pid| process_uid(proc_root, *pid) == Some(own))
        .take(MAX_SIGNALS)
        .filter(|pid| processes.signal_path(*pid, &target, force).is_ok())
        .count()
}

/// The process seam takes owned argv; fixed vectors are written as `&str`.
pub(super) fn owned_argv(argv: &[&str]) -> Vec<String> {
    argv.iter().map(|part| (*part).to_owned()).collect()
}

pub(super) fn without_deleted(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    PathBuf::from(text.strip_suffix(" (deleted)").unwrap_or(&text))
}

pub(super) fn process_uid(proc_root: &Path, pid: u32) -> Option<u32> {
    status_uid(&fs::read_to_string(proc_root.join(pid.to_string()).join("status")).ok()?)
}

/// The real uid on the `Uid:` line of a `/proc/<pid>/status` text. Shared
/// with `signal`, so the scan and the pre-signal re-check read it alike.
pub(super) fn status_uid(status: &str) -> Option<u32> {
    status.lines().find_map(|line| {
        line.strip_prefix("Uid:")
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|value| value.parse().ok())
    })
}

/// Lexical `.` and `..` normalisation without resolving links, so an authored
/// path and a `/proc/<pid>/exe` target compare alike.
pub(super) fn lexical_normalise(path: &Path) -> PathBuf {
    use std::path::Component;

    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                let _popped = normal.pop();
            }
            Component::RootDir => normal.push(component.as_os_str()),
            Component::Normal(part) => normal.push(part),
            Component::Prefix(_) => return path.to_path_buf(),
        }
    }
    normal
}

/// Validate an authored chord before the virtual-keyboard seam sees it.
pub(super) fn hotkey_stroke(
    hotkey: &Map<String, Value>,
) -> Result<virtual_keyboard::HotkeyStroke, String> {
    let mods = hotkey
        .get("mods")
        .and_then(Value::as_array)
        .ok_or("Configure action")?
        .iter()
        .map(Value::as_str)
        .collect::<Option<Vec<_>>>()
        .ok_or("Configure action")?;
    let key = hotkey
        .get("key")
        .and_then(Value::as_str)
        .ok_or("Configure action")?;
    stroke(&mods, key)
}

/// The validated chord for these modifiers and key; every refusal is
/// `Configure action`.
pub(super) fn stroke(mods: &[&str], key: &str) -> Result<virtual_keyboard::HotkeyStroke, String> {
    let mut families = HashSet::new();
    for &modifier in mods {
        let family = modifier.split('_').next().unwrap_or(modifier);
        if !families.insert(family) {
            return Err(String::from("Configure action"));
        }
        match modifier {
            "CTRL" | "ALT" | "SHIFT" | "SUPER" | "CTRL_L" | "CTRL_R" | "SHIFT_L" | "SHIFT_R"
            | "ALT_L" | "ALT_R" | "SUPER_L" | "SUPER_R" => {}
            _ => return Err(String::from("Configure action")),
        }
    }
    if (key.is_empty() && mods.is_empty()) || (!key.is_empty() && keysym(key).is_none()) {
        return Err(String::from("Configure action"));
    }
    Ok(virtual_keyboard::HotkeyStroke {
        modifiers: mods.iter().map(|modifier| (*modifier).to_owned()).collect(),
        key: key.to_owned(),
    })
}

pub(super) fn keysym(key: &str) -> Option<String> {
    if key.len() == 1 && key.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return Some(key.to_ascii_lowercase());
    }
    if let Some(number) = key
        .strip_prefix('F')
        .and_then(|value| value.parse::<u8>().ok())
        .filter(|number| (1..=24).contains(number))
    {
        return Some(format!("F{number}"));
    }
    if let Some(number) = key
        .strip_prefix("NUMPAD_")
        .and_then(|value| value.parse::<u8>().ok())
        .filter(|number| *number <= 9)
    {
        return Some(format!("KP_{number}"));
    }
    Some(String::from(match key {
        "LEFT" => "Left",
        "RIGHT" => "Right",
        "UP" => "Up",
        "DOWN" => "Down",
        "TAB" => "Tab",
        "SPACE" => "space",
        "ESCAPE" => "Escape",
        "RETURN" => "Return",
        "BACKSPACE" => "BackSpace",
        "HOME" => "Home",
        "END" => "End",
        "PAGEUP" => "Prior",
        "PAGEDOWN" => "Next",
        "HELP" => "Help",
        "DELETE" => "Delete",
        "EXECUTE" => "Execute",
        "INSERT" => "Insert",
        "PRINT" => "Print",
        "SELECT" => "Select",
        "MENU" => "Menu",
        "PAUSE" => "Pause",
        "CLEAR" => "Clear",
        "NUMPAD_MULTIPLY" => "KP_Multiply",
        "NUMPAD_ADD" => "KP_Add",
        "NUMPAD_SUBTRACT" => "KP_Subtract",
        "NUMPAD_DECIMAL" => "KP_Decimal",
        "NUMPAD_DIVIDE" => "KP_Divide",
        "NUMPAD_ENTER" => "KP_Enter",
        "NUMPAD_CLEAR" => "KP_Begin",
        "COMMA" => "comma",
        "MINUS" => "minus",
        "PERIOD" => "period",
        "SLASH" => "slash",
        "SEMICOLON" => "semicolon",
        "EQUAL" => "equal",
        "APOSTROPHE" => "apostrophe",
        "NUMBERSIGN" => "numbersign",
        "BRACKETLEFT" => "bracketleft",
        "BRACKETRIGHT" => "bracketright",
        "BACKSLASH" => "backslash",
        "GRAVE" => "grave",
        "BROWSER_BACK" => "XF86Back",
        "BROWSER_FORWARD" => "XF86Forward",
        "BROWSER_REFRESH" => "XF86Refresh",
        "BROWSER_SEARCH" => "XF86Search",
        "BROWSER_FAVORITES" => "XF86Favorites",
        "BROWSER_HOME" => "XF86HomePage",
        "BROWSER_STOP" => "XF86Stop",
        "LAUNCH_0" => "XF86Launch0",
        "LAUNCH_1" => "XF86Launch1",
        "LAUNCH_MAIL" => "XF86Mail",
        "LAUNCH_MEDIA" => "XF86AudioMedia",
        "MEDIA_NEXT" => "XF86AudioNext",
        "MEDIA_PLAY" => "XF86AudioPlay",
        "MEDIA_PREVIOUS" => "XF86AudioPrev",
        "MEDIA_STOP" => "XF86AudioStop",
        "VOLUME_DOWN" => "XF86AudioLowerVolume",
        "VOLUME_MUTE" => "XF86AudioMute",
        "VOLUME_UP" => "XF86AudioRaiseVolume",
        "SLEEP" => "XF86Sleep",
        "ZOOM" => "XF86ZoomIn",
        _ => return None,
    }))
}
