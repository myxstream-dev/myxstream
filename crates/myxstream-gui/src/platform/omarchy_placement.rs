//! `OmarchyHyprlandPlacement`: the one [`WindowPlacement`], including the corner-rounding query.
//!
//! It talks to Hyprland's request socket
//! (`$XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE/.socket.sock`)
//! instead of spawning `hyprctl`: the request text is what `hyprctl` sends
//! (`j/clients`, `j/getoption decoration:rounding`, `/dispatch <expr>`,
//! `/eval <expr>`), so the effect is identical and there is no subprocess.
//! Every interpolated value is a validated client address, a bounded
//! integer or a validated window class. It acts only on the single client
//! whose `pid` is this process, whose title is `myXstream` and whose address
//! matches `^0x[0-9a-fA-F]+$`; zero or several matches are a no-op. Every
//! failure is a silent `debug` log.

use std::ffi::OsStr;
use std::io::{self, Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use myxstream_store::app_settings::WindowMode;
use serde_json::Value;

use crate::inspector::{COMPANION_MIN_HEIGHT, COMPANION_WIDTH, HELPER_CLASS};
use crate::platform::placement::{CompanionPlacement, FullSize, WindowPlacement};

/// The per-request bound.
const REQUEST_TIMEOUT: Duration = Duration::from_millis(350);
/// The rounding query's bound.
const ROUNDING_TIMEOUT: Duration = Duration::from_secs(1);
/// The largest reply read (`hyprctl -j clients` with many windows).
const MAX_REPLY_BYTES: u64 = 4 * 1024 * 1024;
/// The window title the adapter selects.
const TITLE: &str = "myXstream";

/// The Hyprland window placement of this process.
#[derive(Clone, Debug)]
pub struct OmarchyHyprlandPlacement {
    socket: Option<PathBuf>,
    pid: u32,
}

/// The selected client (`_owned_hyprland_client`).
#[derive(Clone, Debug, Eq, PartialEq)]
struct Client {
    address: String,
    floating: bool,
    fullscreen: bool,
}

impl OmarchyHyprlandPlacement {
    fn restore_expressions(client: &Client, size: FullSize) -> Vec<String> {
        let mut expressions = Vec::with_capacity(3);
        if !client.floating {
            expressions.push(Self::float_expression(true, client));
        }
        expressions.push(format!(
            "hl.dsp.window.resize({{ x = {}, y = {}, window = \"address:{}\" }})",
            size.width, size.height, client.address
        ));
        expressions.push(format!(
            "hl.dsp.window.center({{ window = \"address:{}\" }})",
            client.address
        ));
        expressions
    }

    /// The request socket from the process environment; without both
    /// variables (another desktop) every request is declined.
    #[must_use]
    pub fn from_env() -> Self {
        let socket = match (
            std::env::var_os("XDG_RUNTIME_DIR"),
            std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE"),
        ) {
            (Some(runtime), Some(signature)) => socket_path(&runtime, &signature),
            _ => None,
        };
        Self {
            socket,
            pid: std::process::id(),
        }
    }

    /// A placement on an explicit socket for process `pid` (tests).
    #[must_use]
    pub fn with_socket(socket: PathBuf, pid: u32) -> Self {
        Self {
            socket: Some(socket),
            pid,
        }
    }

    fn request(&self, command: &str, timeout: Duration) -> io::Result<Vec<u8>> {
        let socket = self
            .socket
            .as_deref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no compositor socket"))?;
        let mut stream = UnixStream::connect(socket)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        stream.write_all(command.as_bytes())?;
        let mut reply = Vec::new();
        stream.take(MAX_REPLY_BYTES + 1).read_to_end(&mut reply)?;
        if reply.len() as u64 > MAX_REPLY_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "reply too large",
            ));
        }
        Ok(reply)
    }

    fn json(&self, command: &str, timeout: Duration) -> io::Result<Value> {
        let reply = self.request(command, timeout)?;
        serde_json::from_slice(&reply)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    /// The Hyprland client owned by this process.
    fn owned_client(&self) -> io::Result<Option<Client>> {
        let clients = self.json("j/clients", REQUEST_TIMEOUT)?;
        let Value::Array(clients) = clients else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "clients is not a list",
            ));
        };
        let mut matches = clients.iter().filter_map(|entry| {
            let entry = entry.as_object()?;
            let owned = entry.get("pid").and_then(Value::as_u64) == Some(u64::from(self.pid))
                && entry.get("title").and_then(Value::as_str) == Some(TITLE);
            let address = entry.get("address").and_then(Value::as_str)?;
            (owned && valid_address(address)).then(|| Client {
                address: address.to_owned(),
                floating: entry.get("floating").is_some_and(truthy),
                // Hyprland's eFullscreenMode uses 1 for maximised and 2 for fullscreen.
                fullscreen: entry.get("fullscreen").and_then(Value::as_u64) == Some(2),
            })
        });
        match (matches.next(), matches.next()) {
            (Some(client), None) => Ok(Some(client)),
            _ => Ok(None),
        }
    }

    /// Apply a resize and its move before returning to the compositor loop.
    fn dispatch_companion(
        &self,
        expressions: &[String],
        resize: bool,
        raise: Option<(&str, &str)>,
    ) -> io::Result<()> {
        if let Some((main, companion)) = raise {
            // Guard focus in the compositor, where it cannot race this dispatch.
            use std::fmt::Write as _;
            let mut script = checked_dispatches(expressions);
            let _ = write!(
                script,
                r#"
local active = hl.get_active_window()
{ADDRESS_HELPER}
if active and same_address(active.address, "{main}") then
  assert(hl.dispatch(hl.dsp.window.alter_zorder({{ mode = "top", window = "address:{companion}" }})).ok)
end"#
            );
            return self.eval_companion(&script);
        }
        match expressions {
            [] => {}
            [expression] => self.dispatch(expression)?,
            _ if !resize => {
                for expression in expressions {
                    self.dispatch(expression)?;
                }
            }
            _ => self.eval_companion(&checked_dispatches(expressions))?,
        }
        Ok(())
    }

    fn app_is_active(&self, main_address: &str) -> bool {
        self.json("j/activewindow", REQUEST_TIMEOUT)
            .is_ok_and(|value| {
                value.get("pid").and_then(Value::as_u64) == Some(u64::from(self.pid))
                    && value
                        .get("address")
                        .and_then(Value::as_str)
                        .is_some_and(|active| same_address(active, main_address))
            })
    }

    fn eval_companion(&self, script: &str) -> io::Result<()> {
        let reply = self.request(&format!("/eval {script}"), REQUEST_TIMEOUT)?;
        if reply.trim_ascii() == b"ok" {
            Ok(())
        } else {
            Err(io::Error::other(
                "the compositor refused companion placement",
            ))
        }
    }

    /// `hyprctl dispatch <expr>`: `ok` on success.
    fn dispatch(&self, expression: &str) -> io::Result<()> {
        let reply = self.request(&format!("/dispatch {expression}"), REQUEST_TIMEOUT)?;
        if reply.trim_ascii() == b"ok" {
            Ok(())
        } else {
            Err(io::Error::other("the compositor refused the dispatch"))
        }
    }

    /// Monitor-relative opening bounds for the map rule, at the opening
    /// size. `None` leaves the opening position to the desktop.
    fn companion_opening(&self, editor: iced::Rectangle<i32>) -> io::Result<Option<Bounds>> {
        let clients = self.json("j/clients", REQUEST_TIMEOUT)?;
        let Some(main) = clients.as_array().and_then(|clients| {
            unique_client(clients, self.pid, |client| {
                client["title"].as_str() == Some(TITLE)
            })
        }) else {
            return Ok(None);
        };
        let monitor_id = main["monitor"].as_i64();
        let monitors = self.json("j/monitors", REQUEST_TIMEOUT)?;
        let monitor = monitors.as_array().and_then(|monitors| {
            monitors.iter().find(|value| {
                value["id"]
                    .as_i64()
                    .is_some_and(|id| Some(id) == monitor_id)
            })
        });
        let Some((monitor, area)) =
            monitor.and_then(|monitor| Some((monitor, Bounds::work_area(monitor)?)))
        else {
            return Ok(None);
        };
        let (Some(main), Some(origin_x), Some(origin_y)) = (
            Bounds::client(main),
            monitor["x"].as_i64(),
            monitor["y"].as_i64(),
        ) else {
            return Ok(None);
        };
        if area.width <= 0 || area.height <= 0 {
            return Ok(None);
        }
        let target = Bounds {
            x: 0,
            y: 0,
            width: i64::from(COMPANION_WIDTH).min(area.width),
            height: i64::from(COMPANION_MIN_HEIGHT).min(area.height),
        };
        // A map rule positions a window relative to its monitor.
        Ok(area
            .companion_position(main, target, editor)
            .map(|(x, y)| Bounds {
                x: x.saturating_sub(origin_x),
                y: y.saturating_sub(origin_y),
                ..target
            }))
    }

    fn float_expression(enable: bool, client: &Client) -> String {
        let action = if enable { "enable" } else { "disable" };
        format!(
            "hl.dsp.window.float({{ action = \"{action}\", window = \"address:{}\" }})",
            client.address
        )
    }
}

// Lua windows use 0x-prefixed addresses. Accept the same hex identity
// when a compositor query emits a different spelling.
const ADDRESS_HELPER: &str = r#"local function same_address(a, b)
  local function normalise(value)
    return (value:lower():gsub("^0x", ""):gsub("^0+", ""))
  end
  return a and b and normalise(a) == normalise(b)
end"#;

fn same_address(a: &str, b: &str) -> bool {
    fn parse(value: &str) -> Option<u64> {
        let value = value
            .strip_prefix("0x")
            .or_else(|| value.strip_prefix("0X"))
            .unwrap_or(value);
        if !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        u64::from_str_radix(value, 16).ok()
    }
    parse(a).is_some_and(|address| Some(address) == parse(b))
}

fn checked_dispatches(expressions: &[String]) -> String {
    expressions
        .iter()
        .map(|expression| format!("assert(hl.dispatch({expression}).ok)"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Resolve the instance directory before appending the request socket.
/// A runtime directory can be a long path whose `hypr` entry links to the
/// real runtime. Connecting through the unresolved
/// spelling can exceed `sockaddr_un.sun_path`; the canonical spelling fits.
/// If the instance is not present yet, keep Hyprland's documented joined path
/// so ordinary startup retains its previous best-effort behaviour.
fn socket_path(runtime: &OsStr, signature: &OsStr) -> Option<PathBuf> {
    if !Path::new(runtime).is_absolute() || signature.is_empty() {
        return None;
    }
    let instance = PathBuf::from(runtime).join("hypr").join(signature);
    let instance = std::fs::canonicalize(&instance).unwrap_or(instance);
    Some(instance.join(".socket.sock"))
}

/// `_ADDRESS = re.compile(r"0x[0-9a-fA-F]+\Z")`.
fn valid_address(address: &str) -> bool {
    address
        .strip_prefix("0x")
        .is_some_and(|hex| !hex.is_empty() && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

/// Truthiness of a JSON value: null, false, zero and empty strings, arrays
/// and objects are false.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(members) => !members.is_empty(),
    }
}

#[derive(Clone, Copy)]
struct Bounds {
    x: i64,
    y: i64,
    width: i64,
    height: i64,
}

impl Bounds {
    fn client(value: &Value) -> Option<Self> {
        let (x, y) = pair(&value["at"])?;
        let (width, height) = pair(&value["size"])?;
        (width > 0 && height > 0).then_some(Self {
            x,
            y,
            width,
            height,
        })
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "round down to whole logical pixels"
    )]
    fn work_area(value: &Value) -> Option<Self> {
        let scale = value["scale"].as_f64().filter(|scale| *scale > 0.0)?;
        let width = u32::try_from(value["width"].as_u64()?).ok()?;
        let height = u32::try_from(value["height"].as_u64()?).ok()?;
        let (width, height) = match value["transform"].as_i64()? {
            1 | 3 | 5 | 7 => (height, width),
            _ => (width, height),
        };
        let [left, top, right, bottom] = value["reserved"].as_array()?.as_slice() else {
            return None;
        };
        let (left, top, right, bottom) = (
            left.as_i64()?,
            top.as_i64()?,
            right.as_i64()?,
            bottom.as_i64()?,
        );
        Some(Self {
            x: value["x"].as_i64()?.saturating_add(left),
            y: value["y"].as_i64()?.saturating_add(top),
            width: ((f64::from(width) / scale).floor() as i64)
                .saturating_sub(left)
                .saturating_sub(right),
            height: ((f64::from(height) / scale).floor() as i64)
                .saturating_sub(top)
                .saturating_sub(bottom),
        })
    }

    fn companion_position(
        self,
        main: Self,
        companion: Self,
        editor: iced::Rectangle<i32>,
    ) -> Option<(i64, i64)> {
        const GAP: i64 = 8;
        if self.height < companion.height || self.width < companion.width {
            return None;
        }
        let right = main.x.saturating_add(main.width).saturating_add(GAP);
        let left = main.x.saturating_sub(companion.width).saturating_sub(GAP);
        let max_x = self.x.saturating_add(self.width - companion.width);
        let inside = main
            .x
            .saturating_add(i64::from(editor.x))
            .saturating_sub(companion.width);
        let x = [inside, right, left]
            .into_iter()
            .find(|x| (self.x..=max_x).contains(x))?;
        let max_y = self.y.saturating_add(self.height - companion.height);
        let y = main
            .y
            .saturating_add(i64::from(editor.y))
            .clamp(self.y, max_y);
        Some((x, y))
    }
}

fn pair(value: &Value) -> Option<(i64, i64)> {
    let [x, y] = value.as_array()?.as_slice() else {
        return None;
    };
    Some((x.as_i64()?, y.as_i64()?))
}

fn unique_client(
    clients: &[Value],
    pid: u32,
    matches_window: impl Fn(&Value) -> bool,
) -> Option<&Value> {
    let mut matches = clients.iter().filter(|client| {
        client["pid"].as_u64() == Some(u64::from(pid))
            && client["address"].as_str().is_some_and(valid_address)
            && matches_window(client)
    });
    let client = matches.next()?;
    matches.next().is_none().then_some(client)
}

impl WindowPlacement for OmarchyHyprlandPlacement {
    fn monitors(&self) -> Vec<String> {
        let result = (|| {
            let monitors = self.json("j/monitors", REQUEST_TIMEOUT)?;
            let Value::Array(monitors) = monitors else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "monitors is not a list",
                ));
            };
            let mut names = Vec::new();
            for monitor in monitors {
                let Some(name) = monitor.get("name").and_then(Value::as_str) else {
                    continue;
                };
                if !name.is_empty() && name.len() <= 256 && !names.iter().any(|seen| seen == name) {
                    names.push(name.to_owned());
                }
            }
            Ok::<_, io::Error>(names)
        })();
        result.unwrap_or_else(|error| {
            tracing::debug!(%error, "monitor list unavailable");
            Vec::new()
        })
    }

    fn force_opaque(&self) -> bool {
        let result = (|| {
            let Some(client) = self.owned_client()? else {
                return Ok(false);
            };
            // Omarchy's default rule tags every app with `default-opacity`.
            // Remove it only from this window, then override active and
            // inactive opacity separately. Hyprland 0.56 accepts one value
            // per property and derives the fullscreen value from these.
            self.dispatch(&format!(
                "hl.dsp.window.tag({{ tag = \"-default-opacity\", window = \"address:{}\" }})",
                client.address
            ))?;
            self.dispatch(&format!(
                "hl.dsp.window.set_prop({{ prop = \"opacity\", value = \"1 override\", window = \"address:{}\" }})",
                client.address
            ))?;
            self.dispatch(&format!(
                "hl.dsp.window.set_prop({{ prop = \"opacity_inactive\", value = \"1 override\", window = \"address:{}\" }})",
                client.address
            ))?;
            Ok::<_, io::Error>(true)
        })();
        result.unwrap_or_else(|error| {
            tracing::debug!(%error, "opaque window override unavailable");
            false
        })
    }

    fn restore_mode(&self, saved: WindowMode) -> bool {
        let result = (|| {
            let Some(client) = self.owned_client()? else {
                return Ok(false);
            };
            let floating = matches!(saved, WindowMode::Floating);
            if client.floating == floating {
                return Ok(true);
            }
            self.dispatch(&Self::float_expression(floating, &client))?;
            Ok::<_, io::Error>(true)
        })();
        result.unwrap_or_else(|error| {
            tracing::debug!(%error, "window restore unavailable");
            false
        })
    }

    fn remember_mode(&self) -> Option<WindowMode> {
        match self.owned_client() {
            Ok(client) => client.map(|client| {
                if client.floating {
                    WindowMode::Floating
                } else {
                    WindowMode::Tiled
                }
            }),
            Err(error) => {
                tracing::debug!(%error, "window mode unavailable");
                None
            }
        }
    }

    fn open_full(&self, size: FullSize) -> bool {
        if !size.acceptable() {
            return false;
        }
        let result = (|| {
            let Some(client) = self.owned_client()? else {
                return Ok(false);
            };
            if !client.floating {
                self.dispatch(&Self::float_expression(true, &client))?;
            }
            self.dispatch(&format!(
                "hl.dsp.window.resize({{ x = {}, y = {}, window = \"address:{}\" }})",
                size.width, size.height, client.address
            ))?;
            Ok::<_, io::Error>(true)
        })();
        result.unwrap_or_else(|error| {
            tracing::debug!(%error, "window request unavailable; falling back to the toolkit");
            false
        })
    }

    fn restore_window(&self, size: FullSize) -> bool {
        if !size.acceptable() {
            return false;
        }
        let result = (|| {
            let Some(client) = self.owned_client()? else {
                return Ok(false);
            };
            for expression in Self::restore_expressions(&client, size) {
                self.dispatch(&expression)?;
            }
            Ok::<_, io::Error>(true)
        })();
        result.unwrap_or_else(|error| {
            tracing::debug!(%error, "recovery window placement unavailable; falling back to the toolkit");
            false
        })
    }

    fn rounding(&self) -> u32 {
        let global = match self.json("j/getoption decoration:rounding", ROUNDING_TIMEOUT) {
            Ok(value) => value
                .get("int")
                .and_then(Value::as_i64)
                .map_or(0, |rounding| {
                    u32::try_from(rounding.max(0)).unwrap_or(u32::MAX)
                }),
            Err(error) => {
                tracing::debug!(%error, "compositor rounding unavailable");
                0
            }
        };
        if global > 0
            && self
                .owned_client()
                .is_ok_and(|client| client.is_some_and(|client| client.fullscreen))
        {
            return 0;
        }
        global
    }

    fn companion_map_rule(&self, enabled: bool, editor: Option<iced::Rectangle<i32>>) {
        if self.socket.is_none() {
            return;
        }
        // Without an opening position the window maps where the desktop
        // puts it and the first placement check moves it.
        let opening = editor
            .filter(|_| enabled)
            .and_then(|editor| {
                self.companion_opening(editor)
                    .inspect_err(
                        |error| tracing::debug!(%error, "companion opening position unavailable"),
                    )
                    .ok()
                    .flatten()
            })
            .map(|bounds| {
                format!(
                    ", move = {{ {}, {} }}, size = {{ {}, {} }}",
                    bounds.x, bounds.y, bounds.width, bounds.height
                )
            })
            .unwrap_or_default();
        let name = format!("myxstream-companion-{}", self.pid);
        let cleanup = format!(
            r#"
local previous = _G["{name}"]
if previous then
  _G["{name}"] = nil
  if previous.subscription then previous.subscription:remove() end
  if previous.pending then previous.pending:set_enabled(false) end
end
"#
        );
        let script = if enabled {
            format!(
                r#"{cleanup}
hl.window_rule({{ name = "{name}", match = {{ class = "^{HELPER_CLASS}$" }}, float = true, no_initial_focus = true, no_follow_mouse = true{opening} }})
{ADDRESS_HELPER}
local entry = {{}}
_G["{name}"] = entry
entry.subscription = hl.on("window.active", function(window)
  if not entry.pid or not window or window.pid ~= {owner} or window.title ~= "{TITLE}" then return end
  if not window.floating and window.fullscreen == 0 then return end
  if entry.pending then return end
  local address = window.address
  -- The click handler raises its target after sending window.active.
  entry.pending = hl.timer(function()
    entry.pending = nil
    if _G["{name}"] ~= entry then return end
    local active = hl.get_active_window()
    if not active or active.pid ~= {owner} or not same_address(active.address, address) then return end
    local companion
    for _, candidate in ipairs(hl.get_windows({{ class = "{HELPER_CLASS}" }})) do
      if candidate.pid == entry.pid and candidate.mapped then
        if companion then return end
        companion = candidate
      end
    end
    if companion and companion.floating and companion.workspace == active.workspace
      and companion.address:match("^0x[%da-fA-F]+$") then
      hl.dispatch(hl.dsp.window.alter_zorder({{ mode = "top", window = "address:" .. companion.address }}))
    end
  end, {{ timeout = 1, type = "oneshot" }})
end)"#,
                owner = self.pid
            )
        } else {
            format!(r#"{cleanup}hl.window_rule({{ name = "{name}", enabled = false }})"#)
        };
        if let Err(error) = self.eval_companion(&script) {
            tracing::debug!(%error, "companion map rule unavailable");
        }
    }

    fn companion_process(&self, pid: u32) {
        let script = format!(
            r#"local entry = _G["myxstream-companion-{}"]
if entry then entry.pid = {pid} end"#,
            self.pid
        );
        if self.socket.is_some()
            && let Err(error) = self.eval_companion(&script)
        {
            tracing::debug!(%error, "companion stacking subscription unavailable");
        }
    }

    fn supports_companion_resize(&self) -> bool {
        self.socket.is_some()
    }

    fn dock_companion(
        &self,
        pid: u32,
        editor: Option<iced::Rectangle<i32>>,
        height: Option<u32>,
    ) -> CompanionPlacement {
        use CompanionPlacement::{Applied, Retry, Unsupported};
        if self.socket.is_none() {
            return Unsupported;
        }
        let result = (|| {
            let clients = self.json("j/clients", REQUEST_TIMEOUT)?;
            let Some(clients) = clients.as_array() else {
                return Ok(Retry);
            };
            let Some(main) = unique_client(clients, self.pid, |client| {
                client["title"].as_str() == Some(TITLE)
            }) else {
                return Ok(Retry);
            };
            let Some(companion) = unique_client(clients, pid, |client| {
                client["class"].as_str() == Some(HELPER_CLASS)
            }) else {
                return Ok(Retry);
            };
            let (Some(main_address), Some(address)) =
                (main["address"].as_str(), companion["address"].as_str())
            else {
                return Ok(Retry);
            };
            if !companion["floating"].as_bool().unwrap_or(false) {
                self.dispatch(&format!(
                    "hl.dsp.window.float({{ action = \"enable\", window = \"address:{address}\" }})"
                ))?;
                return Ok(Retry);
            }
            let monitor_id = main["monitor"].as_i64();
            let monitors = self.json("j/monitors", REQUEST_TIMEOUT)?;
            let area = monitors
                .as_array()
                .and_then(|monitors| {
                    monitors.iter().find(|value| {
                        value["id"]
                            .as_i64()
                            .is_some_and(|id| Some(id) == monitor_id)
                    })
                })
                .and_then(Bounds::work_area);
            let (Some(area), Some(main_bounds), Some(actual)) =
                (area, Bounds::client(main), Bounds::client(companion))
            else {
                return Ok(Retry);
            };
            if area.width <= 0 || area.height <= 0 {
                return Ok(Retry);
            }
            let target = height.map_or(actual, |height| Bounds {
                width: i64::from(COMPANION_WIDTH).min(area.width),
                height: i64::from(height.max(COMPANION_MIN_HEIGHT)).min(area.height),
                ..actual
            });
            let mut expressions = Vec::new();
            let resize = (target.width, target.height) != (actual.width, actual.height);
            if resize {
                expressions.push(format!(
                    "hl.dsp.window.resize({{ x = {}, y = {}, window = \"address:{address}\" }})",
                    target.width, target.height,
                ));
            }
            let main_workspace = &main["workspace"];
            let same_workspace = main_workspace == &companion["workspace"];
            let workspace = (!same_workspace)
                .then(|| workspace_selector(main_workspace, main_address))
                .flatten();
            if let Some(workspace) = &workspace {
                expressions.push(format!(
                    "hl.dsp.window.move({{ workspace = {workspace}, follow = false, window = \"address:{address}\" }})"
                ));
            }
            if (same_workspace || workspace.is_some())
                && let Some((x, y)) =
                    editor.and_then(|pane| area.companion_position(main_bounds, target, pane))
                && (resize || workspace.is_some() || (x, y) != (actual.x, actual.y))
            {
                // The client list reports the animation goal. Reuse the new
                // dimensions for this move, before the compositor draws a frame.
                expressions.push(format!(
                    "hl.dsp.window.move({{ x = {x}, y = {y}, relative = false, window = \"address:{address}\" }})"
                ));
            }
            let raise = (same_workspace || workspace.is_some())
                && needs_companion_raise(clients, main, companion, workspace.is_some())
                && self.app_is_active(main_address);
            self.dispatch_companion(
                &expressions,
                resize,
                raise.then_some((main_address, address)),
            )?;
            Ok::<_, io::Error>(Applied)
        })();
        result.unwrap_or_else(|error| {
            tracing::debug!(%error, "settings companion placement will retry");
            Retry
        })
    }
}

fn workspace_selector(workspace: &Value, main_address: &str) -> Option<String> {
    if let Some(id) = workspace["id"].as_i64().filter(|id| *id > 0) {
        return Some(format!(r#""{id}""#));
    }
    // Use the compositor's workspace object for named and special workspaces.
    workspace["name"].as_str().filter(|name| !name.is_empty())?;
    Some(format!(
        r#"assert(hl.get_window("address:{main_address}").workspace)"#
    ))
}

fn needs_companion_raise(clients: &[Value], main: &Value, companion: &Value, moved: bool) -> bool {
    let fullscreen = main["fullscreen"].as_u64().is_some_and(|mode| mode != 0);
    if fullscreen && (moved || companion["allowedOverFullscreen"].as_bool() == Some(false)) {
        return true;
    }
    // The client list is in bottom-to-top order. Floating clients already
    // draw above ordinary tiled clients, independently of their list order.
    main["floating"].as_bool() == Some(true)
        && clients
            .iter()
            .take_while(|client| !std::ptr::eq(*client, main))
            .any(|client| std::ptr::eq(client, companion))
}

#[cfg(test)]
#[expect(
    clippy::indexing_slicing,
    reason = "the fake socket reads into a fixed buffer"
)]
mod tests;
