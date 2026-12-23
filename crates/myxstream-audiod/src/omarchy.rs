//! Arch/Omarchy prerequisite and device-volume-key seam.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use myxstream_audiod::device_keys::{AudioKeyDesktop, DesktopDevice};
use myxstream_core::roots::Roots;

const MARKER: &str = "myXstream device-volume-keys";
const INCLUDE_NAME: &str = "device-volume-keys.lua";
const INCLUDE_LIMIT: usize = 64 * 1024;
const HYPRLAND_TIMEOUT: Duration = Duration::from_secs(1);
const HYPRLAND_REPLY_LIMIT: u64 = 4096;
const DESKTOP_CONFIG_HOME: &str = "MYXSTREAM_DESKTOP_CONFIG_HOME";

#[derive(Clone, Debug)]
struct Paths {
    include: PathBuf,
    hyprland: PathBuf,
}

#[derive(Clone, Debug)]
struct Invocation {
    cli: PathBuf,
    runtime: PathBuf,
}

#[async_trait]
trait Hyprland: Send + Sync + std::fmt::Debug {
    async fn reload(&self) -> io::Result<()>;
}

#[derive(Clone, Debug)]
struct ProductHyprland {
    socket: Option<PathBuf>,
}

impl ProductHyprland {
    fn system() -> Self {
        Self {
            socket: match (
                std::env::var_os("XDG_RUNTIME_DIR"),
                std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE"),
            ) {
                (Some(runtime), Some(signature)) => hyprland_socket(&runtime, &signature),
                _ => None,
            },
        }
    }

    fn request_reload(socket: &Path) -> io::Result<()> {
        let mut stream = UnixStream::connect(socket)?;
        stream.set_read_timeout(Some(HYPRLAND_TIMEOUT))?;
        stream.set_write_timeout(Some(HYPRLAND_TIMEOUT))?;
        stream.write_all(b"reload")?;
        let mut reply = Vec::new();
        stream
            .take(HYPRLAND_REPLY_LIMIT + 1)
            .read_to_end(&mut reply)?;
        if reply.len() as u64 > HYPRLAND_REPLY_LIMIT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Hyprland reply exceeds 4096 bytes",
            ));
        }
        if reply.trim_ascii() == b"ok" {
            Ok(())
        } else {
            Err(io::Error::other("Hyprland refused the reload"))
        }
    }
}

#[async_trait]
impl Hyprland for ProductHyprland {
    async fn reload(&self) -> io::Result<()> {
        let socket = self
            .socket
            .clone() // clone: the blocking request owns its resolved compositor socket.
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no compositor socket"))?;
        tokio::task::spawn_blocking(move || Self::request_reload(&socket))
            .await
            .map_err(io::Error::other)?
    }
}

/// Omarchy's generated binding and reload implementation.
#[derive(Clone, Debug)]
pub(crate) struct OmarchyAudioKeys {
    paths: Paths,
    invocation: Invocation,
    hyprland: Arc<dyn Hyprland>,
}

#[async_trait]
impl AudioKeyDesktop for OmarchyAudioKeys {
    async fn reconcile(&self, devices: &[DesktopDevice], enabled: bool) -> io::Result<bool> {
        let paths = self.paths.clone(); // clone: the blocking file operation owns both paths.
        let invocation = self.invocation.clone(); // clone: generation owns stable CLI and runtime paths.
        let devices = devices.to_vec();
        let changed = tokio::task::spawn_blocking(move || {
            reconcile_files(&paths, &invocation, &devices, enabled)
        })
        .await
        .map_err(io::Error::other)??;
        if changed {
            // Hyprland 0.56 exposes no supported Lua-evaluation command;
            // reload reparses the config but does not restart the compositor.
            if let Err(error) = self.hyprland.reload().await {
                let paths = self.paths.clone(); // clone: rollback owns both paths after the failed reload.
                let invocation = self.invocation.clone(); // clone: rollback retains the generated command contract.
                let _cleaned = tokio::task::spawn_blocking(move || {
                    reconcile_files(&paths, &invocation, &[], false)
                })
                .await;
                return Err(error);
            }
        }
        Ok(changed)
    }
}

fn reconcile_files(
    paths: &Paths,
    invocation: &Invocation,
    devices: &[DesktopDevice],
    enabled: bool,
) -> io::Result<bool> {
    let wanted = enabled && !devices.is_empty();
    if !wanted {
        let mut changed = remove_registration(&paths.hyprland)?;
        changed |= remove_include(&paths.include)?;
        return Ok(changed);
    }

    let original = readable_writable_regular(&paths.hyprland)?;
    ensure_executable(&invocation.cli)?;
    let generated = generate_include(devices, invocation);
    if generated.len() > INCLUDE_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "generated Hyprland include exceeds 64 KiB",
        ));
    }
    let outcome = (|| {
        let mut changed = write_if_changed(&paths.include, generated.as_bytes())?;
        changed |= ensure_registration(&paths.hyprland, &paths.include, &original)?;
        Ok(changed)
    })();
    match outcome {
        Ok(changed) => Ok(changed),
        Err(error) => {
            let _unregistered = remove_registration(&paths.hyprland);
            let _removed = remove_include(&paths.include);
            Err(error)
        }
    }
}

fn readable_writable_regular(path: &Path) -> io::Result<String> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("refusing symlink {}", path.display()),
        ));
    }
    if !metadata.file_type().is_file() || metadata.permissions().mode() & 0o222 == 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("refusing unwritable non-regular file {}", path.display()),
        ));
    }
    fs::read_to_string(path)
}

fn ensure_executable(path: &Path) -> io::Result<()> {
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o111 == 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "device-key CLI is not an executable regular file: {}",
                path.display()
            ),
        ));
    }
    Ok(())
}

/// Resolve Hyprland's request socket exactly as the GUI placement seam does:
/// canonicalise the instance directory so a linked runtime directory keeps
/// the Unix socket pathname below `sockaddr_un`'s limit.
fn hyprland_socket(runtime: &OsStr, signature: &OsStr) -> Option<PathBuf> {
    if !Path::new(runtime).is_absolute() || signature.is_empty() {
        return None;
    }
    let instance = PathBuf::from(runtime).join("hypr").join(signature);
    let instance = fs::canonicalize(&instance).unwrap_or(instance);
    Some(instance.join(".socket.sock"))
}

fn desktop_config_home(roots: &Roots, override_home: Option<&OsStr>) -> io::Result<PathBuf> {
    let fallback = roots
        .config_dir()
        .parent()
        .ok_or_else(|| io::Error::other("myXstream config root has no parent"))?;
    let selected = override_home
        .filter(|value| !value.is_empty())
        .map_or_else(|| fallback.to_path_buf(), PathBuf::from);
    if !selected.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{DESKTOP_CONFIG_HOME} must be an absolute path"),
        ));
    }
    Ok(selected)
}

fn cli_beside(executable: &Path) -> io::Result<PathBuf> {
    let directory = executable
        .parent()
        .ok_or_else(|| io::Error::other("audiod executable has no parent"))?;
    // The CLI binary is `myxstream` in every build.
    let candidate = directory.join("myxstream");
    if ensure_executable(&candidate).is_ok() {
        return Ok(candidate);
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!(
            "no myxstream CLI executable beside {}",
            executable.display()
        ),
    ))
}

fn write_if_changed(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("refusing symlink {}", path.display()),
            ));
        }
        Ok(metadata) if !metadata.file_type().is_file() => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("refusing non-regular file {}", path.display()),
            ));
        }
        Ok(_) if fs::read(path)? == bytes => return Ok(false),
        Ok(_) | Err(_) => {}
    }
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("generated include has no parent"))?;
    fs::create_dir_all(parent)?;
    let temporary = parent.join(format!(".{INCLUDE_NAME}.tmp-{}", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _removed = fs::remove_file(&temporary);
    }
    result.map(|()| true)
}

fn remove_include(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => {
            fs::remove_file(path)?;
            Ok(true)
        }
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("refusing non-regular generated include {}", path.display()),
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn ensure_registration(main: &Path, include: &Path, original: &str) -> io::Result<bool> {
    let (without, removed) = strip_registration(original);
    let separator_added = !without.is_empty() && !without.ends_with('\n');
    let line = registration_line(include, separator_added);
    let desired = if separator_added {
        format!("{without}\n{line}\n")
    } else {
        format!("{without}{line}\n")
    };
    if !removed && desired == original {
        return Ok(false);
    }
    if desired == original {
        return Ok(false);
    }
    replace_regular(main, desired.as_bytes())?;
    Ok(true)
}

fn remove_registration(main: &Path) -> io::Result<bool> {
    let original = match fs::symlink_metadata(main) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("refusing symlink {}", main.display()),
            ));
        }
        Ok(metadata)
            if !metadata.file_type().is_file() || metadata.permissions().mode() & 0o222 == 0 =>
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("refusing unwritable non-regular file {}", main.display()),
            ));
        }
        Ok(_) => fs::read_to_string(main)?,
    };
    let (desired, removed) = strip_registration(&original);
    if removed {
        replace_regular(main, desired.as_bytes())?;
    }
    Ok(removed)
}

fn replace_regular(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("Hyprland config has no parent"))?;
    let temporary = parent.join(format!(
        ".hyprland.lua.myxstream-tmp-{}",
        std::process::id()
    ));
    let mode = fs::metadata(path)?.permissions().mode() & 0o777;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&temporary)?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _removed = fs::remove_file(&temporary);
    }
    result
}

fn strip_registration(text: &str) -> (String, bool) {
    let mut output = String::with_capacity(text.len());
    let mut removed = false;
    let lines = text.split_inclusive('\n').collect::<Vec<_>>();
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        let generated = trimmed.starts_with("local p = ")
            && trimmed
                .contains("; local f = io.open(p, \"r\"); if f then f:close(); dofile(p) end -- ")
            && trimmed.contains(MARKER);
        if generated {
            if line.contains("separator-added")
                && index + 1 == lines.len()
                && output.ends_with('\n')
            {
                output.pop();
            }
            removed = true;
        } else {
            output.push_str(line);
        }
    }
    (output, removed)
}

fn registration_line(include: &Path, separator_added: bool) -> String {
    let marker = if separator_added {
        "myXstream device-volume-keys separator-added"
    } else {
        MARKER
    };
    let path = lua_quote(&include.to_string_lossy());
    format!(
        "local p = {path}; local f = io.open(p, \"r\"); if f then f:close(); dofile(p) end -- {marker}"
    )
}

fn generate_include(devices: &[DesktopDevice], invocation: &Invocation) -> String {
    let devices = devices
        .iter()
        .map(|device| device.name.as_str())
        .collect::<BTreeSet<_>>();
    let list = devices
        .iter()
        .map(|name| lua_quote(name))
        .collect::<Vec<_>>()
        .join(", ");
    let mut out = String::from("-- Generated by myXstream. Do not edit.\nlocal excluded = {");
    out.push_str(&list);
    out.push_str("}\n\n");
    for binding in bindings() {
        let _ = writeln!(out, "hl.unbind({})", lua_quote(binding.key));
    }
    out.push('\n');
    for binding in bindings() {
        push_binding(&mut out, binding, binding.omarchy, false, "excluded");
    }
    for device in devices {
        out.push('\n');
        let one = format!("{{{}}}", lua_quote(device));
        for binding in bindings() {
            let runtime = format!(
                "MYXSTREAM_AUDIO_RUNTIME_DIR={}",
                invocation.runtime.to_string_lossy()
            );
            let command = format!(
                "env {} {} output device-key {} {}",
                shell_quote(&runtime),
                shell_quote(&invocation.cli.to_string_lossy()),
                shell_quote(device),
                shell_quote(binding.action)
            );
            push_binding(&mut out, binding, &command, true, &one);
        }
    }
    out
}

#[derive(Clone, Copy)]
struct Binding {
    key: &'static str,
    description: &'static str,
    omarchy: &'static str,
    action: &'static str,
    repeating: bool,
}

fn bindings() -> &'static [Binding; 5] {
    &[
        Binding {
            key: "XF86AudioRaiseVolume",
            description: "Volume up",
            omarchy: "omarchy-audio-output-volume raise",
            action: "raise",
            repeating: true,
        },
        Binding {
            key: "XF86AudioLowerVolume",
            description: "Volume down",
            omarchy: "omarchy-audio-output-volume lower",
            action: "lower",
            repeating: true,
        },
        Binding {
            key: "XF86AudioMute",
            description: "Mute",
            omarchy: "omarchy-audio-output-volume mute-toggle",
            action: "mute-toggle",
            repeating: false,
        },
        Binding {
            key: "ALT + XF86AudioRaiseVolume",
            description: "Volume up precise",
            omarchy: "omarchy-audio-output-volume +1",
            action: "raise-precise",
            repeating: true,
        },
        Binding {
            key: "ALT + XF86AudioLowerVolume",
            description: "Volume down precise",
            omarchy: "omarchy-audio-output-volume -1",
            action: "lower-precise",
            repeating: true,
        },
    ]
}

fn push_binding(out: &mut String, binding: &Binding, command: &str, inclusive: bool, list: &str) {
    let repeating = if binding.repeating {
        ", repeating = true"
    } else {
        ""
    };
    let _ = writeln!(
        out,
        "hl.bind({}, hl.dsp.exec_cmd({}), {{ description = {}, locked = true{repeating}, device = {{ inclusive = {inclusive}, list = {list} }} }})",
        lua_quote(binding.key),
        lua_quote(command),
        lua_quote(binding.description),
    );
}

fn lua_quote(text: &str) -> String {
    let mut out = String::from("\"");
    for character in text.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            character => out.push(character),
        }
    }
    out.push('"');
    out
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\"'\"'"))
}

/// Builds the desktop-key implementation at the product platform seam.
pub(crate) fn audio_keys(roots: &Roots) -> Arc<dyn AudioKeyDesktop> {
    let configured = (|| {
        let config_home =
            desktop_config_home(roots, std::env::var_os(DESKTOP_CONFIG_HOME).as_deref())?;
        let executable = std::env::current_exe()?;
        Ok::<_, io::Error>(OmarchyAudioKeys {
            paths: Paths {
                include: roots.config_dir().join("hypr").join(INCLUDE_NAME),
                hyprland: config_home.join("hypr").join("hyprland.lua"),
            },
            invocation: Invocation {
                cli: cli_beside(&executable)?,
                runtime: roots.runtime_dir().to_path_buf(),
            },
            hyprland: Arc::new(ProductHyprland::system()),
        })
    })();
    match configured {
        Ok(desktop) => Arc::new(desktop),
        Err(error) => Arc::new(UnavailableAudioKeys(error.to_string())),
    }
}

#[derive(Debug)]
struct UnavailableAudioKeys(String);

#[async_trait]
impl AudioKeyDesktop for UnavailableAudioKeys {
    async fn reconcile(&self, _devices: &[DesktopDevice], _enabled: bool) -> io::Result<bool> {
        Err(io::Error::other(self.0.clone())) // clone: each retry owns its diagnostic error.
    }
}

/// The per-distro package installation hint used by the startup gate.
pub(crate) fn install_hint(package: &str) -> String {
    format!("sudo pacman -S {package}")
}

#[cfg(test)]
mod tests;
