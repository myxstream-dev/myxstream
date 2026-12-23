//! Compositor-layout virtual-keyboard injection.

use std::fmt;
use std::fs::File;
use std::io::Write as _;
use std::os::fd::AsFd as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
use rustix::io::Errno;
use rustix::time::{ClockId, clock_gettime};
use serde_json::{Map, Value};
use smithay_client_toolkit::reexports::client::protocol::{wl_callback, wl_registry, wl_seat};
use smithay_client_toolkit::reexports::client::{
    Connection, Dispatch, EventQueue, QueueHandle, delegate_noop,
};
use smithay_client_toolkit::reexports::protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1, zwp_virtual_keyboard_v1,
};
use tracing::{debug, warn};

use super::ProcessSeam;

const XKB_V1_FORMAT: u32 = 1;
const MAX_KEYMAP_BYTES: usize = 4 * 1024 * 1024;
const SEND_LIMIT: Duration = Duration::from_secs(4);
const PROTOCOL_RESERVE: Duration = Duration::from_millis(250);
const PROBE_DEADLINE: Duration = Duration::from_millis(250);
const REFUSAL: &str = "The desktop refused that hotkey";
const DESKTOP_CLASH: &str = "The desktop uses that key";
const VIRTUAL_KEYBOARD_PREFIX: &str = "hl-virtual-keyboard";

mod keymap;
pub(in crate::omarchy_actions) use keymap::PreparedStroke;
pub(super) use keymap::Rmlvo;
use keymap::prepare_stroke;
pub(super) use keymap::{PlannedEvent, planned_events};
#[cfg(test)]
pub(super) use keymap::{
    ResolvedKey, ResolvedStroke, compile_keymap, has_level_one_symbol, has_only_level_one_symbol,
    prepare_stroke as prepare_stroke_from_environment, prepare_stroke_with_config_home,
    prepare_stroke_with_failed_amendment, resolve_stroke, state_resolves_symbol,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct HotkeyStroke {
    pub(super) modifiers: Vec<String>,
    pub(super) key: String,
}

#[async_trait]
pub(super) trait HotkeyInjector: Send + Sync + fmt::Debug {
    async fn send(&self, stroke: &HotkeyStroke, repeat: u64) -> Result<(), String>;
}

#[async_trait]
pub(in crate::omarchy_actions) trait DesktopBindingQuery:
    Send + Sync + fmt::Debug
{
    /// `None` means this desktop has no binding query and therefore no known
    /// clashes; `Err` is a failed query and is deliberately fail-open.
    async fn bindings(&self) -> Result<Option<Vec<u8>>, String>;
}

#[derive(Debug)]
struct OmarchyDesktopBindingQuery {
    processes: Arc<dyn ProcessSeam>,
}

#[async_trait]
impl DesktopBindingQuery for OmarchyDesktopBindingQuery {
    async fn bindings(&self) -> Result<Option<Vec<u8>>, String> {
        let output = self
            .processes
            .run(
                vec![
                    String::from("hyprctl"),
                    String::from("-j"),
                    String::from("binds"),
                ],
                None,
            )
            .await?;
        if output.code != 0 {
            return Err(String::from("desktop binding query failed"));
        }
        Ok(Some(output.stdout))
    }
}

pub(in crate::omarchy_actions) trait KeyboardProtocol:
    Send + Sync + fmt::Debug
{
    fn send(
        &self,
        prepared: &PreparedStroke,
        stroke: &HotkeyStroke,
        deadline: Instant,
    ) -> Result<(), RefusalReason>;
}

#[derive(Debug)]
struct WaylandKeyboardProtocol;

impl KeyboardProtocol for WaylandKeyboardProtocol {
    fn send(
        &self,
        prepared: &PreparedStroke,
        _stroke: &HotkeyStroke,
        deadline: Instant,
    ) -> Result<(), RefusalReason> {
        connect_and_send(prepared, deadline)
    }
}

#[derive(Debug)]
pub(super) struct SystemHotkeyInjector {
    processes: Arc<dyn ProcessSeam>,
    bindings: Arc<dyn DesktopBindingQuery>,
    protocol: Arc<dyn KeyboardProtocol>,
    prepare: fn(&Rmlvo, &HotkeyStroke) -> Result<PreparedStroke, RefusalReason>,
    send_limit: Duration,
}

impl SystemHotkeyInjector {
    pub(super) fn new(processes: Arc<dyn ProcessSeam>) -> Self {
        Self {
            bindings: Arc::new(OmarchyDesktopBindingQuery {
                // clone: layout and binding queries share the bounded Omarchy process seam.
                processes: Arc::clone(&processes),
            }),
            processes,
            protocol: Arc::new(WaylandKeyboardProtocol),
            prepare: prepare_stroke,
            send_limit: SEND_LIMIT,
        }
    }
}

#[async_trait]
impl HotkeyInjector for SystemHotkeyInjector {
    async fn send(&self, stroke: &HotkeyStroke, repeat: u64) -> Result<(), String> {
        if repeat == 0 {
            return Ok(());
        }
        let deadline = Instant::now() + self.send_limit;
        let needs_clash_check = extended_function_key_number(&stroke.key).is_some();
        let preparation_deadline = if needs_clash_check {
            deadline.checked_sub(PROTOCOL_RESERVE).unwrap_or(deadline)
        } else {
            deadline
        };
        let preparation_timeout = tokio::time::Instant::from_std(preparation_deadline);
        let names = match tokio::time::timeout_at(
            preparation_timeout,
            configured_layout(self.processes.as_ref()),
        )
        .await
        {
            Ok(Ok(names)) => names,
            Ok(Err(reason)) => return refuse(reason, &stroke.key),
            Err(_) => return refuse(RefusalReason::Deadline, &stroke.key),
        };
        let binding_bytes = if needs_clash_check {
            let query =
                tokio::time::timeout_at(preparation_timeout, self.bindings.bindings()).await;
            if let Ok(Ok(bytes)) = query {
                bytes
            } else {
                debug!(
                    key = stroke.key,
                    "desktop binding query failed; hotkey allowed"
                );
                None
            }
        } else {
            None
        };
        // clone: the blocking preparation worker owns the validated stroke.
        let preparation_stroke = stroke.clone();
        let prepare = self.prepare;
        let prepared = tokio::task::spawn_blocking(move || {
            let prepared = prepare(&names, &preparation_stroke)?;
            let clash = binding_bytes.as_deref().map_or(Ok(false), |bytes| {
                desktop_binding_clashes(bytes, &prepared, &preparation_stroke)
            });
            Ok::<_, RefusalReason>((prepared, clash))
        });
        let (prepared, clash) = match tokio::time::timeout_at(preparation_timeout, prepared).await {
            Ok(Ok(Ok(prepared))) => prepared,
            Ok(Ok(Err(reason))) => return refuse(reason, &stroke.key),
            Ok(Err(_)) => return refuse(RefusalReason::Protocol, &stroke.key),
            Err(_) => return refuse(RefusalReason::Deadline, &stroke.key),
        };
        match clash {
            Ok(true) => return refuse_desktop_clash(&stroke.key),
            Ok(false) => {}
            Err(()) => debug!(
                key = stroke.key,
                "desktop binding query was invalid; hotkey allowed"
            ),
        }
        if Instant::now() >= deadline {
            return refuse(RefusalReason::Deadline, &stroke.key);
        }
        let key = stroke.key.clone(); // clone: the warning log owns the key name after the worker starts.
        // clone: the blocking injection worker owns the validated stroke.
        let owned_stroke = stroke.clone();
        // clone: the blocking injection worker owns its protocol seam.
        let protocol = Arc::clone(&self.protocol);
        let result = tokio::task::spawn_blocking(move || {
            for _ in 0..repeat {
                if Instant::now() >= deadline {
                    return Err(RefusalReason::Deadline);
                }
                protocol.send(&prepared, &owned_stroke, deadline)?;
            }
            Ok(())
        })
        .await
        .unwrap_or(Err(RefusalReason::Protocol));
        match result {
            Ok(()) => Ok(()),
            Err(reason) => refuse(reason, &key),
        }
    }
}

fn extended_function_key_number(key: &str) -> Option<u8> {
    key.strip_prefix('F')?
        .parse::<u8>()
        .ok()
        .filter(|number| (13..=24).contains(number))
}

pub(in crate::omarchy_actions) fn compositor_modifier_mask(stroke: &HotkeyStroke) -> Option<u64> {
    stroke.modifiers.iter().try_fold(0_u64, |mask, modifier| {
        let bit = match modifier.as_str() {
            "SHIFT" | "SHIFT_L" | "SHIFT_R" => 1,
            "CTRL" | "CTRL_L" | "CTRL_R" => 4,
            "ALT" | "ALT_L" | "ALT_R" => 8,
            "SUPER" | "SUPER_L" | "SUPER_R" => 64,
            _ => return None,
        };
        Some(mask | bit)
    })
}

fn desktop_binding_clashes(
    bytes: &[u8],
    prepared: &PreparedStroke,
    stroke: &HotkeyStroke,
) -> Result<bool, ()> {
    let key = prepared.desktop_clash_key().ok_or(())?;
    let wanted_mask = compositor_modifier_mask(stroke).ok_or(())?;
    let value = serde_json::from_slice::<Value>(bytes).map_err(|_| ())?;
    let rows = value.as_array().ok_or(())?;
    for (binding_index, row) in rows.iter().enumerate() {
        let Some(row) = row.as_object() else {
            debug!(binding_index, "unreadable desktop binding row skipped");
            continue;
        };
        let match_fields = (
            row.get("key").and_then(Value::as_str),
            row.get("keycode").and_then(Value::as_u64),
            row.get("modmask").and_then(Value::as_u64),
        );
        let (Some(binding_key), Some(binding_keycode), Some(mask)) = match_fields else {
            debug!(binding_index, "unreadable desktop binding row skipped");
            continue;
        };
        // An unreadable submap is kept in play as the default submap. Likewise,
        // an unreadable universal flag is treated as universal and an unreadable
        // mouse flag as a keyboard binding: each is the safe, clash-preserving side.
        let submap = row.get("submap").and_then(Value::as_str).unwrap_or("");
        let submap_universal = match row.get("submap_universal") {
            Some(Value::Bool(value)) => *value,
            Some(Value::String(value)) if value == "true" => true,
            Some(Value::String(value)) if value == "false" => false,
            _ => true,
        };
        if !submap.is_empty() && !submap_universal {
            continue;
        }
        let mouse = match row.get("mouse") {
            Some(Value::Bool(value)) => *value,
            _ => false,
        };
        if mouse {
            continue;
        }
        if mask != wanted_mask {
            continue;
        }
        if binding_keycode == u64::from(key.keycode()) || key.matches_symbol_name(binding_key) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn refuse_desktop_clash(key: &str) -> Result<(), String> {
    warn!(key, "hotkey refused because the desktop uses that key");
    Err(String::from(DESKTOP_CLASH))
}

fn refuse(reason: RefusalReason, key: &str) -> Result<(), String> {
    warn!(reason = reason.label(), key, "hotkey refused");
    Err(String::from(REFUSAL))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::omarchy_actions) enum RefusalReason {
    NoConnection,
    NoSeatOrManager,
    LayoutQuery,
    KeymapCompile,
    KeymapAmendmentCompile,
    KeyNotInLayout,
    Protocol,
    Deadline,
}

impl RefusalReason {
    pub(in crate::omarchy_actions) const fn label(self) -> &'static str {
        match self {
            Self::NoConnection => "no connection",
            Self::NoSeatOrManager => "no seat or manager",
            Self::LayoutQuery => "layout query failed",
            Self::KeymapCompile => "keymap compile failed",
            Self::KeymapAmendmentCompile => "F13-F24 keymap amendment failed",
            Self::KeyNotInLayout => "key not in layout",
            Self::Protocol => "protocol error",
            Self::Deadline => "deadline",
        }
    }
}

/// Checks the exact protocol capability used by hotkey actions without sending input.
pub(crate) fn virtual_keyboard_available() -> bool {
    probe(PROBE_DEADLINE).is_ok()
}

pub(in crate::omarchy_actions) async fn configured_layout(
    processes: &dyn ProcessSeam,
) -> Result<Rmlvo, RefusalReason> {
    let devices = processes
        .run(
            vec![
                String::from("hyprctl"),
                String::from("-j"),
                String::from("devices"),
            ],
            None,
        )
        .await
        .map_err(|_| RefusalReason::LayoutQuery)?;
    if devices.code != 0 {
        return Err(RefusalReason::LayoutQuery);
    }
    if let Some(names) = layout_from_devices(&devices.stdout)? {
        return Ok(names);
    }

    let (rules, model, layout, variant, options) = tokio::try_join!(
        get_option(processes, "input:kb_rules"),
        get_option(processes, "input:kb_model"),
        get_option(processes, "input:kb_layout"),
        get_option(processes, "input:kb_variant"),
        get_option(processes, "input:kb_options"),
    )?;
    Ok(Rmlvo {
        rules,
        model,
        layout,
        variant,
        options,
    })
}

async fn get_option(processes: &dyn ProcessSeam, option: &str) -> Result<String, RefusalReason> {
    let output = processes
        .run(
            vec![
                String::from("hyprctl"),
                String::from("-j"),
                String::from("getoption"),
                option.to_owned(),
            ],
            None,
        )
        .await
        .map_err(|_| RefusalReason::LayoutQuery)?;
    if output.code != 0 {
        return Err(RefusalReason::LayoutQuery);
    }
    serde_json::from_slice::<Value>(&output.stdout)
        .ok()
        .and_then(|value| value.get("str")?.as_str().map(str::to_owned))
        .ok_or(RefusalReason::LayoutQuery)
}

fn layout_from_devices(bytes: &[u8]) -> Result<Option<Rmlvo>, RefusalReason> {
    let value = serde_json::from_slice::<Value>(bytes).map_err(|_| RefusalReason::LayoutQuery)?;
    let keyboards = value
        .get("keyboards")
        .and_then(Value::as_array)
        .ok_or(RefusalReason::LayoutQuery)?;
    let mut real = Vec::new();
    for keyboard in keyboards {
        let keyboard = keyboard.as_object().ok_or(RefusalReason::LayoutQuery)?;
        let name = string_member(keyboard, "name")?;
        // Hyprland's `name_vk_after_proc` contract keeps this prefix when it
        // appends the creating process name to a protocol virtual keyboard.
        if !name.starts_with(VIRTUAL_KEYBOARD_PREFIX) {
            real.push(keyboard);
        }
    }
    let Some(selected) = real
        .iter()
        .copied()
        .find(|keyboard| keyboard.get("main").and_then(Value::as_bool) == Some(true))
        .or_else(|| real.first().copied())
    else {
        return Ok(None);
    };
    let active = selected
        .get("active_layout_index")
        .and_then(Value::as_u64)
        .and_then(|index| usize::try_from(index).ok())
        .ok_or(RefusalReason::LayoutQuery)?;
    let (layout, variant) = prefer_active_layout(
        string_member(selected, "layout")?,
        string_member(selected, "variant")?,
        active,
    );
    Ok(Some(Rmlvo {
        rules: string_member(selected, "rules")?.to_owned(),
        model: string_member(selected, "model")?.to_owned(),
        layout,
        variant,
        options: string_member(selected, "options")?.to_owned(),
    }))
}

fn string_member<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a str, RefusalReason> {
    object
        .get(name)
        .and_then(Value::as_str)
        .ok_or(RefusalReason::LayoutQuery)
}

fn prefer_active_layout(layout: &str, variant: &str, active: usize) -> (String, String) {
    let layouts = layout.split(',').collect::<Vec<_>>();
    let variants = variant.split(',').collect::<Vec<_>>();
    let active = if active < layouts.len() { active } else { 0 };
    let order = std::iter::once(active)
        .chain((0..layouts.len()).filter(|index| *index != active))
        .collect::<Vec<_>>();
    let layout = order
        .iter()
        .filter_map(|index| layouts.get(*index).copied())
        .collect::<Vec<_>>()
        .join(",");
    let variant = order
        .iter()
        .map(|index| variants.get(*index).copied().unwrap_or(""))
        .collect::<Vec<_>>()
        .join(",");
    (layout, variant)
}

fn probe(timeout: Duration) -> Result<(), RefusalReason> {
    let connection = Connection::connect_to_env().map_err(|_| RefusalReason::NoConnection)?;
    let mut queue = connection.new_event_queue();
    let handle = queue.handle();
    let display = connection.display();
    display.get_registry(&handle, ());
    display.sync(&handle, SyncPoint::Registry);
    let deadline = Instant::now() + timeout;
    let mut state = KeyboardState::default();
    dispatch_until(&connection, &mut queue, &mut state, deadline, |state| {
        state.registry_done
    })?;
    if state.seat.is_none() || state.manager.is_none() {
        return Err(RefusalReason::NoSeatOrManager);
    }
    Ok(())
}

fn connect_and_send(stroke: &PreparedStroke, deadline: Instant) -> Result<(), RefusalReason> {
    if Instant::now() >= deadline {
        return Err(RefusalReason::Deadline);
    }
    let keymap = stroke.keymap();
    let keymap_file = sealed_keymap(keymap)?;
    let keymap_size = u32::try_from(keymap.len()).map_err(|_| RefusalReason::KeymapCompile)?;
    let connection = Connection::connect_to_env().map_err(|_| RefusalReason::NoConnection)?;
    let mut queue = connection.new_event_queue();
    let handle = queue.handle();
    let display = connection.display();
    display.get_registry(&handle, ());
    display.sync(&handle, SyncPoint::Registry);

    let mut state = KeyboardState::default();
    dispatch_until(&connection, &mut queue, &mut state, deadline, |state| {
        state.registry_done
    })?;
    if Instant::now() >= deadline {
        return Err(RefusalReason::Deadline);
    }
    let seat = state.seat.as_ref().ok_or(RefusalReason::NoSeatOrManager)?;
    let manager = state
        .manager
        .as_ref()
        .ok_or(RefusalReason::NoSeatOrManager)?;
    let keyboard = manager.create_virtual_keyboard(seat, &handle, ());
    keyboard.keymap(XKB_V1_FORMAT, keymap_file.as_fd(), keymap_size);
    for event in planned_events(stroke.resolved()) {
        match event {
            PlannedEvent::Key { keycode, state } => {
                keyboard.key(event_time_millis(), keycode, state);
            }
            PlannedEvent::Modifiers { depressed, layout } => {
                keyboard.modifiers(depressed, 0, 0, layout);
            }
        }
    }
    keyboard.destroy();
    display.sync(&handle, SyncPoint::Sent);
    dispatch_until(&connection, &mut queue, &mut state, deadline, |state| {
        state.sent_done
    })
}

pub(in crate::omarchy_actions) fn sealed_keymap(bytes: &[u8]) -> Result<File, RefusalReason> {
    if bytes.is_empty() || bytes.len() > MAX_KEYMAP_BYTES {
        return Err(RefusalReason::KeymapCompile);
    }
    let fd = memfd_create(
        "myxstream-hotkey-keymap",
        MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
    )
    .map_err(|_| RefusalReason::Protocol)?;
    let mut file = File::from(fd);
    file.write_all(bytes).map_err(|_| RefusalReason::Protocol)?;
    fcntl_add_seals(
        &file,
        SealFlags::SHRINK | SealFlags::GROW | SealFlags::WRITE | SealFlags::SEAL,
    )
    .map_err(|_| RefusalReason::Protocol)?;
    Ok(file)
}

fn event_time_millis() -> u32 {
    let now = clock_gettime(ClockId::Monotonic);
    let seconds = u128::from(u64::try_from(now.tv_sec).unwrap_or(0));
    let nanos = u128::from(u64::try_from(now.tv_nsec).unwrap_or(0));
    let millis = seconds.saturating_mul(1_000) + nanos / 1_000_000;
    u32::try_from(millis % (u128::from(u32::MAX) + 1)).unwrap_or(0)
}

fn dispatch_until(
    connection: &Connection,
    queue: &mut EventQueue<KeyboardState>,
    state: &mut KeyboardState,
    deadline: Instant,
    complete: impl Fn(&KeyboardState) -> bool,
) -> Result<(), RefusalReason> {
    'dispatch: loop {
        queue
            .dispatch_pending(state)
            .map_err(|_| RefusalReason::Protocol)?;
        if complete(state) {
            return Ok(());
        }
        connection.flush().map_err(|_| RefusalReason::Protocol)?;
        let Some(read) = queue.prepare_read() else {
            continue;
        };
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or(RefusalReason::Deadline)?;
        let timeout = Timespec {
            tv_sec: i64::try_from(remaining.as_secs()).unwrap_or(i64::MAX),
            tv_nsec: i64::from(remaining.subsec_nanos()),
        };
        {
            let mut descriptors = [PollFd::new(queue, PollFlags::IN)];
            let ready = match poll(&mut descriptors, Some(&timeout)) {
                Ok(ready) => ready,
                Err(Errno::INTR) => continue 'dispatch,
                Err(_) => return Err(RefusalReason::Protocol),
            };
            if ready == 0 {
                return Err(RefusalReason::Deadline);
            }
            if descriptors.first().is_some_and(|descriptor| {
                descriptor
                    .revents()
                    .intersects(PollFlags::ERR | PollFlags::HUP | PollFlags::NVAL)
            }) {
                return Err(RefusalReason::Protocol);
            }
        }
        read.read().map_err(|_| RefusalReason::Protocol)?;
    }
}

#[derive(Debug, Default)]
struct KeyboardState {
    registry_done: bool,
    sent_done: bool,
    seat: Option<wl_seat::WlSeat>,
    manager: Option<zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1>,
}

#[derive(Clone, Copy, Debug)]
enum SyncPoint {
    Registry,
    Sent,
}

impl Dispatch<wl_registry::WlRegistry, ()> for KeyboardState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _connection: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        else {
            return;
        };
        match interface.as_str() {
            "wl_seat" if state.seat.is_none() => {
                state.seat =
                    Some(registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(9), handle, ()));
            }
            "zwp_virtual_keyboard_manager_v1" if state.manager.is_none() => {
                state.manager = Some(
                    registry
                        .bind::<zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1, _, _>(
                            name,
                            1,
                            handle,
                            (),
                        ),
                );
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_callback::WlCallback, SyncPoint> for KeyboardState {
    fn event(
        state: &mut Self,
        _callback: &wl_callback::WlCallback,
        event: wl_callback::Event,
        point: &SyncPoint,
        _connection: &Connection,
        _handle: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_callback::Event::Done { .. }) {
            match point {
                SyncPoint::Registry => state.registry_done = true,
                SyncPoint::Sent => state.sent_done = true,
            }
        }
    }
}

delegate_noop!(KeyboardState: ignore wl_seat::WlSeat);
delegate_noop!(KeyboardState: ignore zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1);
delegate_noop!(KeyboardState: ignore zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1);

#[cfg(test)]
mod impl_tests;
