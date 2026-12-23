//! Typed host → plugin and host → Property Inspector events and the
//! `-info` launch payload.
//!
//! Shapes follow the Stream Deck SDK and `OpenAction` API:
//! `dialRotate.pressed` is the
//! real flag, `titleParametersDidChange` carries the real coordinates, the
//! `controller` and the state's font family, and `-info` reports
//! `platform: "linux"` and `devicePixelRatio: 1`. Encoder instance payloads
//! carry `state` and `isInMultiAction` like keypad ones.
//!
//! **Outbound depth rule**: settings are admitted once, as a
//! `JsonObject` (≤ 32 levels). The envelope adds levels around them, so the
//! encoder applies no whole-message depth check stricter than the IPC
//! encoder's 128: anything admitted is always deliverable. The only outbound
//! bound is the WebSocket message size (8 MiB), enforced by
//! [`super::ws::encode_text`].
//!
//! Decoding exists for the in-memory test peers and the transcript replay.

use myxstream_actions::Controller;
use myxstream_core::skin::ProtocolHints;
#[cfg(test)]
use myxstream_ipc::codec::decode;
use myxstream_ipc::codec::{EncodeError, Number, Value, encode_compact};
use myxstream_ipc::types::JsonObject;

#[cfg(test)]
use super::inbound::as_object;
use super::inbound::{Envelope, member};
use super::info_colors::colors;

/// A slot position.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Coordinates {
    /// `column`.
    pub(crate) column: u16,
    /// `row`.
    pub(crate) row: u16,
}

/// The instance an event addresses.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Instance {
    /// The action UUID.
    pub(crate) action: String,
    /// The host-minted context.
    pub(crate) context: String,
    /// The device id.
    pub(crate) device: String,
}

/// The `GenericInstancePayload`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct InstancePayload {
    /// Stored settings, else authored, else `{}`.
    pub(crate) settings: JsonObject,
    /// Slot position.
    pub(crate) coordinates: Coordinates,
    /// `Keypad` or `Encoder`.
    pub(crate) controller: Controller,
    /// The current state.
    pub(crate) state: u16,
    /// True when this instance is a contained action.
    pub(crate) is_in_multi_action: bool,
    /// The container's requested state, on a contained key edge only.
    pub(crate) user_desired_state: Option<u16>,
    /// The action resources, when the resource store exists (an extra SDK
    /// member the host supports).
    pub(crate) resources: Option<JsonObject>,
}

/// The dial payload of `dialDown`/`dialUp`/`dialRotate`/`touchTap`:
/// no `state`, no `isInMultiAction`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DialPayload {
    /// Settings.
    pub(crate) settings: JsonObject,
    /// `column` = dial index, `row` = 0.
    pub(crate) coordinates: Coordinates,
    /// The action resources, when the resource store exists.
    pub(crate) resources: Option<JsonObject>,
}

/// `titleParameters.fontStyle`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FontStyle {
    /// `Regular`.
    Regular,
    /// `Bold`.
    Bold,
    /// `Italic`.
    Italic,
    /// `Bold Italic`.
    BoldItalic,
}

impl FontStyle {
    const fn wire(self) -> &'static str {
        match self {
            Self::Regular => "Regular",
            Self::Bold => "Bold",
            Self::Italic => "Italic",
            Self::BoldItalic => "Bold Italic",
        }
    }

    pub(crate) fn from_wire(text: &str) -> Option<Self> {
        match text {
            "Regular" => Some(Self::Regular),
            "Bold" => Some(Self::Bold),
            "Italic" => Some(Self::Italic),
            "Bold Italic" => Some(Self::BoldItalic),
            _ => None,
        }
    }
}

/// `titleParameters.titleAlignment`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TitleAlignment {
    /// `top`.
    Top,
    /// `middle`.
    Middle,
    /// `bottom`.
    Bottom,
}

impl TitleAlignment {
    const fn wire(self) -> &'static str {
        match self {
            Self::Top => "top",
            Self::Middle => "middle",
            Self::Bottom => "bottom",
        }
    }

    pub(crate) fn from_wire(text: &str) -> Option<Self> {
        match text {
            "top" => Some(Self::Top),
            "middle" => Some(Self::Middle),
            "bottom" => Some(Self::Bottom),
            _ => None,
        }
    }
}

/// `titleParameters`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct TitleParameters {
    /// The state's font family.
    pub(crate) font_family: String,
    /// Font size in points.
    pub(crate) font_size: u16,
    /// Font style.
    pub(crate) font_style: FontStyle,
    /// Whether the title is shown.
    pub(crate) show_title: bool,
    /// Vertical alignment.
    pub(crate) title_alignment: TitleAlignment,
    /// `#rrggbb`.
    pub(crate) title_color: String,
}

/// The `titleParametersDidChange` payload.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TitlePayload {
    /// Settings.
    pub(crate) settings: JsonObject,
    /// Real slot coordinates.
    pub(crate) coordinates: Coordinates,
    /// The controller.
    pub(crate) controller: Controller,
    /// The action resources, when the resource store exists.
    pub(crate) resources: Option<JsonObject>,
    /// The state the title belongs to.
    pub(crate) state: u16,
    /// The title text.
    pub(crate) title: String,
    /// Title style.
    pub(crate) title_parameters: TitleParameters,
}

/// `deviceInfo` and a `-info` device entry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DeviceInfo {
    /// The device id (also the `device` member of events).
    pub(crate) id: String,
    /// Product name.
    pub(crate) name: String,
    /// Key columns.
    pub(crate) columns: u16,
    /// Key rows.
    pub(crate) rows: u16,
    /// Elgato device type (original 0, mini 1, xl 2, pedal 5, plus 7,
    /// neo 9, Studio 10, virtual 11, Plus XL 13).
    pub(crate) kind: u8,
}

macro_rules! outbound_events {
    ($( $(@cfg($config:meta))? $(#[doc = $doc:literal])* $variant:ident $(($($tuple:tt)*))? $({$($named:tt)*})?
        => $wire:literal [$($kind:ident),*]; )*) => {
        /// One host → plugin or host → Property Inspector event.
        #[derive(Clone, Debug, PartialEq)]
        pub(crate) enum Outbound {
            $($(#[cfg($config)])? $(#[doc = $doc])* $variant $(($($tuple)*))? $({$($named)*})?,)*
        }

        impl Outbound {
            /// The event name.
            pub(crate) const fn event(&self) -> &'static str {
                match self {
                    $($(#[cfg($config)])? Self::$variant { .. } => $wire,)*
                }
            }

            #[cfg(test)]
            const ROUTES: &[(&str, &[crate::capabilities::Kind])] = &[
                $(($wire, &[$(crate::capabilities::Kind::$kind),*]),)*
            ];
        }
    };
}

outbound_events! {
    /// `deviceDidConnect`.
    DeviceDidConnect(DeviceInfo) => "deviceDidConnect" [PluginEvent];
    /// `deviceDidDisconnect`.
    DeviceDidDisconnect {
        /// The device id.
        device: String,
    } => "deviceDidDisconnect" [PluginEvent];
    /// `willAppear`.
    WillAppear(Instance, InstancePayload) => "willAppear" [PluginEvent];
    /// `willDisappear`.
    WillDisappear(Instance, InstancePayload) => "willDisappear" [PluginEvent];
    /// `keyDown`.
    KeyDown(Instance, InstancePayload) => "keyDown" [PluginEvent];
    /// `keyUp` (the payload carries the post-toggle state).
    KeyUp(Instance, InstancePayload) => "keyUp" [PluginEvent];
    /// `didReceiveSettings` (to the plugin or to the PI).
    DidReceiveSettings(Instance, InstancePayload) => "didReceiveSettings" [PluginEvent, PageEvent];
    /// `didReceiveResources` (echoes the request `id`).
    DidReceiveResources(Instance, InstancePayload, Option<String>) => "didReceiveResources" [PluginEvent];
    /// `dialDown`.
    DialDown(Instance, DialPayload) => "dialDown" [PluginEvent];
    /// `dialUp`.
    DialUp(Instance, DialPayload) => "dialUp" [PluginEvent];
    /// `dialRotate`.
    DialRotate {
        /// The instance.
        instance: Instance,
        /// Settings and coordinates.
        payload: DialPayload,
        /// Signed detents, never zero.
        ticks: i32,
        /// Whether a press on this dial is held.
        pressed: bool,
    } => "dialRotate" [PluginEvent];
    /// `touchTap`.
    TouchTap {
        /// The instance.
        instance: Instance,
        /// Settings and coordinates.
        payload: DialPayload,
        /// `[x, y]` inside the segment.
        tap_pos: [u16; 2],
        /// A long press.
        hold: bool,
    } => "touchTap" [PluginEvent];
    /// `titleParametersDidChange`.
    TitleParametersDidChange(Instance, TitlePayload) => "titleParametersDidChange" [PluginEvent];
    /// `didReceiveGlobalSettings`.
    DidReceiveGlobalSettings {
        /// The plugin's global settings.
        settings: JsonObject,
    } => "didReceiveGlobalSettings" [PluginEvent, PageEvent];
    /// `systemDidWakeUp`.
    SystemDidWakeUp => "systemDidWakeUp" [PluginEvent];
    /// `propertyInspectorDidAppear`.
    PropertyInspectorDidAppear(Instance) => "propertyInspectorDidAppear" [PluginEvent];
    /// `propertyInspectorDidDisappear`.
    PropertyInspectorDidDisappear(Instance) => "propertyInspectorDidDisappear" [PluginEvent];
    /// `sendToPlugin` (a PI message re-emitted with the instance action).
    SendToPlugin(Instance, Value) => "sendToPlugin" [PluginEvent];
    /// `sendToPropertyInspector` (to the open PI only).
    SendToPropertyInspector(Instance, Value) => "sendToPropertyInspector" [PageEvent];
    @cfg(test)
    /// `applicationDidLaunch` (recorded transcript only).
    ApplicationDidLaunch {
        /// The exact process name.
        application: String,
    } => "applicationDidLaunch" [];
    @cfg(test)
    /// `applicationDidTerminate`.
    ApplicationDidTerminate {
        /// The exact process name.
        application: String,
    } => "applicationDidTerminate" [];
}

/// Why an outbound event cannot be written.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub(crate) enum OutboundError {
    #[error("the host does not provide this SDK event")]
    Unprovided,
    /// The value breaks the encoder's rules (only possible for a forwarded
    /// payload, which the ingress already refuses).
    #[error("outbound event does not encode: {0}")]
    Encode(#[from] EncodeError),
}

/// Why a frame is not a well-formed host event (test peers only).
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("not a host event: {0}")]
pub(crate) struct OutboundDecodeError(&'static str);

impl Outbound {
    /// The compact JSON text of the event.
    ///
    /// # Errors
    ///
    /// Returns why the event does not encode.
    pub(crate) fn encode_for(
        self,
        kind: crate::capabilities::Kind,
    ) -> Result<String, OutboundError> {
        if crate::capabilities::lookup(kind, self.event())
            .is_none_or(|row| row.status != crate::capabilities::Status::Provided)
        {
            return Err(OutboundError::Unprovided);
        }
        Ok(encode_compact(&self.into_value())?)
    }

    /// The event as a value tree.
    pub(crate) fn into_value(self) -> Value {
        let mut out = Envelope::new(self.event());
        match self {
            Self::DeviceDidConnect(info) => {
                out.string("device", &info.id);
                out.member("deviceInfo", device_info_value(&info));
            }
            Self::DeviceDidDisconnect { device } => out.member("device", Value::String(device)),
            Self::WillAppear(instance, payload)
            | Self::WillDisappear(instance, payload)
            | Self::KeyDown(instance, payload)
            | Self::KeyUp(instance, payload)
            | Self::DidReceiveSettings(instance, payload) => {
                instance_members(&mut out, instance);
                out.payload(instance_payload_members(payload));
            }
            Self::DidReceiveResources(instance, payload, id) => {
                instance_members(&mut out, instance);
                out.payload(instance_payload_members(payload));
                if let Some(id) = id {
                    out.member("id", Value::String(id));
                }
            }
            Self::DialDown(instance, payload) | Self::DialUp(instance, payload) => {
                instance_members(&mut out, instance);
                out.payload(dial_payload_members(payload));
            }
            Self::DialRotate {
                instance,
                payload,
                ticks,
                pressed,
            } => {
                instance_members(&mut out, instance);
                let mut members = dial_payload_members(payload);
                members.push((String::from("ticks"), int(i64::from(ticks))));
                members.push((String::from("pressed"), Value::Bool(pressed)));
                out.payload(members);
            }
            Self::TouchTap {
                instance,
                payload,
                tap_pos,
                hold,
            } => {
                instance_members(&mut out, instance);
                let mut members = dial_payload_members(payload);
                let [x, y] = tap_pos;
                members.push((
                    String::from("tapPos"),
                    Value::Array(vec![int(i64::from(x)), int(i64::from(y))]),
                ));
                members.push((String::from("hold"), Value::Bool(hold)));
                out.payload(members);
            }
            Self::TitleParametersDidChange(instance, payload) => {
                instance_members(&mut out, instance);
                out.payload(title_payload_members(payload));
            }
            Self::DidReceiveGlobalSettings { settings } => {
                out.payload(vec![(String::from("settings"), settings.into_value())]);
            }
            Self::SystemDidWakeUp => {}
            Self::PropertyInspectorDidAppear(instance)
            | Self::PropertyInspectorDidDisappear(instance) => instance_members(&mut out, instance),
            Self::SendToPlugin(instance, payload)
            | Self::SendToPropertyInspector(instance, payload) => {
                out.member("action", Value::String(instance.action));
                out.member("context", Value::String(instance.context));
                out.member("payload", payload);
            }
            #[cfg(test)]
            Self::ApplicationDidLaunch { application }
            | Self::ApplicationDidTerminate { application } => out.payload(vec![(
                String::from("application"),
                Value::String(application),
            )]),
        }
        out.finish()
    }
}

// ---------------------------------------------------------------------------
// `-info`
// ---------------------------------------------------------------------------

/// The application version reported to plugins (`@elgato/
/// streamdeck` v3 checks `requiresVersion(7.1, …)`).
pub(crate) const APPLICATION_VERSION: &str = "7.1.0";

/// Runtime platform presented in SDK registration.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RegistrationPlatform {
    /// Native Linux and the running kernel's release.
    Linux(String),
    /// Compatibility platform for Node.js and its settings pages.
    Node,
}

impl RegistrationPlatform {
    fn wire(&self) -> (&str, &str) {
        match self {
            Self::Linux(kernel) => ("linux", kernel),
            Self::Node => ("windows", "10.0.19045"),
        }
    }
}

/// The `-info` launch argument and the Property Inspector's `inInfo`.
/// `version` and `devicePixelRatio` are constants;
/// `application.font` and `colors` are the skin's hints,
/// read when the payload is built: `-info` at each plugin
/// launch, `inInfo` at each Property Inspector open.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LaunchInfo {
    /// `application.language`.
    pub(crate) language: String,
    /// `application.platform` and `application.platformVersion`.
    pub(crate) platform: RegistrationPlatform,
    /// `plugin.uuid`: the manifest `UUID`.
    pub(crate) plugin_uuid: String,
    /// `plugin.version`: the manifest `Version`.
    pub(crate) plugin_version: String,
    /// Devices known at launch (empty for a dormant spawn).
    pub(crate) devices: Vec<DeviceInfo>,
    /// `application.font` and `colors`, from the skin.
    pub(crate) hints: ProtocolHints,
}

impl LaunchInfo {
    /// The value tree.
    pub(crate) fn to_value(&self) -> Value {
        let text = |value: &str| Value::String(value.to_owned());
        let named = |members: Vec<(&str, Value)>| {
            Value::Object(
                members
                    .into_iter()
                    .map(|(name, value)| (name.to_owned(), value))
                    .collect(),
            )
        };
        let (platform, platform_version) = self.platform.wire();
        named(vec![
            (
                "application",
                named(vec![
                    ("font", text(self.hints.font)),
                    ("language", text(&self.language)),
                    ("platform", text(platform)),
                    ("platformVersion", text(platform_version)),
                    ("version", text(APPLICATION_VERSION)),
                ]),
            ),
            (
                "plugin",
                named(vec![
                    ("uuid", text(&self.plugin_uuid)),
                    ("version", text(&self.plugin_version)),
                ]),
            ),
            ("devicePixelRatio", int(1)),
            (
                "colors",
                named(
                    colors(&self.hints)
                        .into_iter()
                        .map(|(name, value)| (name, Value::String(value)))
                        .collect(),
                ),
            ),
            (
                "devices",
                Value::Array(self.devices.iter().map(device_info_value).collect()),
            ),
        ])
    }

    /// The compact JSON text passed as `-info`.
    ///
    /// # Errors
    ///
    /// Never in practice: every member is a string or a small integer.
    pub(crate) fn encode(&self) -> Result<String, OutboundError> {
        Ok(encode_compact(&self.to_value())?)
    }

    /// Decodes `-info` (test peers and transcript replay). The constant
    /// members must hold their constant values, and `application.font` and
    /// `colors` the `hints` the host injected, member for member in wire
    /// order.
    ///
    /// # Errors
    ///
    /// Returns which member is missing or differs.
    #[cfg(test)]
    pub(crate) fn decode(
        value: &Value,
        hints: &ProtocolHints,
    ) -> Result<Self, OutboundDecodeError> {
        let members = as_object(value).ok_or(OutboundDecodeError("not an object"))?;
        let application = object(members, "application")?;
        let plugin = object(members, "plugin")?;
        let constant = |members: &[(String, Value)], name: &'static str, expected: &str| {
            if string(members, name)? == expected {
                Ok(())
            } else {
                Err(OutboundDecodeError(name))
            }
        };
        constant(application, "font", hints.font)?;
        let platform = match string(application, "platform")?.as_str() {
            "linux" => RegistrationPlatform::Linux(string(application, "platformVersion")?),
            "windows" => {
                let platform = RegistrationPlatform::Node;
                constant(application, "platformVersion", platform.wire().1)?;
                platform
            }
            _ => return Err(OutboundDecodeError("platform")),
        };
        constant(application, "version", APPLICATION_VERSION)?;
        if integer(members, "devicePixelRatio")? != 1 {
            return Err(OutboundDecodeError("devicePixelRatio"));
        }
        let sent = object(members, "colors")?;
        let expected = colors(hints);
        if sent.len() != expected.len()
            || sent
                .iter()
                .zip(&expected)
                .any(|((name, _), (wire_name, _))| name != wire_name)
        {
            return Err(OutboundDecodeError("colors"));
        }
        for (name, value) in &expected {
            constant(sent, name, value)?;
        }
        let devices = match member(members, "devices") {
            Some(Value::Array(items)) => items
                .iter()
                .map(|item| {
                    as_object(item)
                        .ok_or(OutboundDecodeError("devices"))
                        .and_then(device_info)
                })
                .collect::<Result<Vec<_>, _>>()?,
            _ => return Err(OutboundDecodeError("devices")),
        };
        Ok(Self {
            language: string(application, "language")?,
            platform,
            plugin_uuid: string(plugin, "uuid")?,
            plugin_version: string(plugin, "version")?,
            devices,
            hints: *hints,
        })
    }
}

// ---------------------------------------------------------------------------
// Member builders
// ---------------------------------------------------------------------------

const fn int(value: i64) -> Value {
    Value::Number(Number::Int(value))
}

const fn controller_wire(controller: Controller) -> &'static str {
    match controller {
        Controller::Keypad => "Keypad",
        Controller::Encoder => "Encoder",
        Controller::Neo => "Neo",
    }
}

fn instance_members(out: &mut Envelope, instance: Instance) {
    out.member("action", Value::String(instance.action));
    out.member("context", Value::String(instance.context));
    out.member("device", Value::String(instance.device));
}

fn coordinates_value(coordinates: Coordinates) -> Value {
    Value::Object(vec![
        (String::from("row"), int(i64::from(coordinates.row))),
        (String::from("column"), int(i64::from(coordinates.column))),
    ])
}

fn instance_payload_members(payload: InstancePayload) -> Vec<(String, Value)> {
    let mut members = vec![
        (String::from("settings"), payload.settings.into_value()),
        (
            String::from("coordinates"),
            coordinates_value(payload.coordinates),
        ),
        (
            String::from("controller"),
            Value::String(controller_wire(payload.controller).to_owned()),
        ),
    ];
    if let Some(resources) = payload.resources {
        members.push((String::from("resources"), resources.into_value()));
    }
    members.push((String::from("state"), int(i64::from(payload.state))));
    members.push((
        String::from("isInMultiAction"),
        Value::Bool(payload.is_in_multi_action),
    ));
    if let Some(state) = payload.user_desired_state {
        members.push((String::from("userDesiredState"), int(i64::from(state))));
    }
    members
}

fn dial_payload_members(payload: DialPayload) -> Vec<(String, Value)> {
    let mut members = vec![
        (String::from("settings"), payload.settings.into_value()),
        (
            String::from("coordinates"),
            coordinates_value(payload.coordinates),
        ),
        (
            String::from("controller"),
            Value::String(controller_wire(Controller::Encoder).to_owned()),
        ),
    ];
    if let Some(resources) = payload.resources {
        members.push((String::from("resources"), resources.into_value()));
    }
    members
}

fn title_payload_members(payload: TitlePayload) -> Vec<(String, Value)> {
    let parameters = payload.title_parameters;
    let mut members = vec![
        (String::from("settings"), payload.settings.into_value()),
        (
            String::from("coordinates"),
            coordinates_value(payload.coordinates),
        ),
        (
            String::from("controller"),
            Value::String(controller_wire(payload.controller).to_owned()),
        ),
    ];
    if let Some(resources) = payload.resources {
        members.push((String::from("resources"), resources.into_value()));
    }
    members.extend([
        (String::from("state"), int(i64::from(payload.state))),
        (String::from("title"), Value::String(payload.title)),
        (
            String::from("titleParameters"),
            Value::Object(vec![
                (
                    String::from("fontFamily"),
                    Value::String(parameters.font_family),
                ),
                (
                    String::from("fontSize"),
                    int(i64::from(parameters.font_size)),
                ),
                (
                    String::from("fontStyle"),
                    Value::String(parameters.font_style.wire().to_owned()),
                ),
                (String::from("fontUnderline"), Value::Bool(false)),
                (
                    String::from("showTitle"),
                    Value::Bool(parameters.show_title),
                ),
                (
                    String::from("titleAlignment"),
                    Value::String(parameters.title_alignment.wire().to_owned()),
                ),
                (
                    String::from("titleColor"),
                    Value::String(parameters.title_color),
                ),
            ]),
        ),
    ]);
    members
}

fn device_info_value(info: &DeviceInfo) -> Value {
    Value::Object(vec![
        // clone: the encoder builds an owned tree from a borrowed event.
        (String::from("id"), Value::String(info.id.clone())),
        // clone: the encoder builds an owned tree from a borrowed event.
        (String::from("name"), Value::String(info.name.clone())),
        (
            String::from("size"),
            Value::Object(vec![
                (String::from("rows"), int(i64::from(info.rows))),
                (String::from("columns"), int(i64::from(info.columns))),
            ]),
        ),
        (String::from("type"), int(i64::from(info.kind))),
    ])
}

// ---------------------------------------------------------------------------
// Member readers (decoding)
// ---------------------------------------------------------------------------

fn string(members: &[(String, Value)], name: &'static str) -> Result<String, OutboundDecodeError> {
    match member(members, name) {
        Some(Value::String(text)) => Ok(text.to_owned()),
        _ => Err(OutboundDecodeError(name)),
    }
}

#[cfg(test)]
fn object<'v>(
    members: &'v [(String, Value)],
    name: &'static str,
) -> Result<&'v [(String, Value)], OutboundDecodeError> {
    member(members, name)
        .and_then(as_object)
        .ok_or(OutboundDecodeError(name))
}

fn integer(members: &[(String, Value)], name: &'static str) -> Result<i64, OutboundDecodeError> {
    match member(members, name) {
        Some(Value::Number(Number::Int(value))) => Ok(*value),
        _ => Err(OutboundDecodeError(name)),
    }
}

fn small<T: TryFrom<i64>>(
    members: &[(String, Value)],
    name: &'static str,
) -> Result<T, OutboundDecodeError> {
    T::try_from(integer(members, name)?).map_err(|_| OutboundDecodeError(name))
}

fn boolean(members: &[(String, Value)], name: &'static str) -> Result<bool, OutboundDecodeError> {
    match member(members, name) {
        Some(Value::Bool(value)) => Ok(*value),
        _ => Err(OutboundDecodeError(name)),
    }
}

/// Decodes a `titleParameters` object; the runtime's
/// `TitleParametersChanged` event carries the same shape.
pub(crate) fn title_parameters(
    parameters: &[(String, Value)],
) -> Result<TitleParameters, OutboundDecodeError> {
    let _: bool = boolean(parameters, "fontUnderline")?;
    Ok(TitleParameters {
        font_family: string(parameters, "fontFamily")?,
        font_size: small(parameters, "fontSize")?,
        font_style: FontStyle::from_wire(&string(parameters, "fontStyle")?)
            .ok_or(OutboundDecodeError("fontStyle"))?,
        show_title: boolean(parameters, "showTitle")?,
        title_alignment: TitleAlignment::from_wire(&string(parameters, "titleAlignment")?)
            .ok_or(OutboundDecodeError("titleAlignment"))?,
        title_color: string(parameters, "titleColor")?,
    })
}

/// `{action, context, device, payload}`: the Property Inspector's
/// `inActionInfo`.
pub(crate) fn action_info_value(instance: &Instance, payload: InstancePayload) -> Value {
    Value::Object(vec![
        // clone: the encoder builds an owned tree from a borrowed instance.
        (
            String::from("action"),
            Value::String(instance.action.clone()), // clone: the new value owns its copy.
        ),
        // clone: the encoder builds an owned tree from a borrowed instance.
        (
            String::from("context"),
            Value::String(instance.context.clone()), // clone: the new value owns its copy.
        ),
        // clone: the encoder builds an owned tree from a borrowed instance.
        (
            String::from("device"),
            Value::String(instance.device.clone()), // clone: the new value owns its copy.
        ),
        (
            String::from("payload"),
            Value::Object(instance_payload_members(payload)),
        ),
    ])
}

#[cfg(test)]
fn device_info(members: &[(String, Value)]) -> Result<DeviceInfo, OutboundDecodeError> {
    let size = object(members, "size")?;
    Ok(DeviceInfo {
        id: string(members, "id")?,
        name: string(members, "name")?,
        columns: small(size, "columns")?,
        rows: small(size, "rows")?,
        kind: small(members, "type")?,
    })
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod impl_tests;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
use fixture_tests::{dial_payload, instance_payload, optional_string, settings, title_payload};
