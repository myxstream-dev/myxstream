//! Typed plugin → host and Property Inspector → host messages.
//!
//! Ignore unknown top-level and payload members so extra fields can travel
//! without invalidating the event. Refuse wrong types and values
//! outside the host gates for text lengths, control characters and `target`.
//! The firewall counts each [`DropReason`] and keeps the session alive.
//!
//! Settings (`setSettings`, `setGlobalSettings`) are admitted through
//! `JsonObject` (16 KiB, 32 levels, finite numbers and safe integers).
//! Opaque payloads that the host forwards or
//! consumes (`sendToPropertyInspector`, `sendToPlugin`, `setFeedback`,
//! `setResources`) are refused when they carry an integer literal outside
//! `±(2^53 − 1)` or a `$serde_json::private::` member name: no host
//! encoder can write either, so every accepted payload is deliverable.
//!
//! Every plugin text obeys the `ExternalText` exclusion list; the
//! registration token is held as `Secret<String>`.
//!
//! Encoding exists for the in-memory test peers and the transcript replay
//! (decode → re-encode equality).

use myxstream_core::secret::Secret;
use myxstream_ipc::codec::{Number, Value, decode};
use myxstream_ipc::types::{JsonObject, is_forbidden_external};

use crate::capabilities::{Capability, Kind, Status, lookup};

use super::firewall::DropReason;
use super::json::{has_unencodable_members, is_data_uri, is_unencodable};
use super::limits::{
    MAX_IMAGE_DATA_URI_BYTES, MAX_JSON_STRING_CHARS, MAX_LAYOUT_REF_CHARS, MAX_LOG_MESSAGE_CHARS,
    MAX_PROFILE_NAME_CHARS, MAX_REQUEST_ID_CHARS, MAX_TITLE_CHARS, MAX_TRIGGER_DESCRIPTION_CHARS,
};

pub(crate) fn command_capability(
    message: &Value,
    kind: Kind,
) -> Result<&'static Capability, DropReason> {
    let event = message
        .member("event")
        .and_then(|value| match value {
            Value::String(text) => Some(text.as_str()),
            _ => None,
        })
        .ok_or(DropReason::MalformedEnvelope)?;
    lookup(kind, event).ok_or(DropReason::UnsupportedEvent)
}

/// The `target` of `setTitle`/`setImage`: hardware and software, hardware
/// only, software only.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Target {
    /// `0`.
    Both,
    /// `1`.
    Hardware,
    /// `2`.
    Software,
}

impl Target {
    pub(crate) const fn display(self) -> myxstream_actions::events::DisplayTarget {
        use myxstream_actions::events::DisplayTarget;
        match self {
            Self::Both => DisplayTarget::Both,
            Self::Hardware => DisplayTarget::Hardware,
            Self::Software => DisplayTarget::Software,
        }
    }

    #[cfg(test)]
    const fn wire(self) -> i64 {
        match self {
            Self::Both => 0,
            Self::Hardware => 1,
            Self::Software => 2,
        }
    }
}

/// One `setTriggerDescription` member: absent (unchanged), `null` (clear)
/// or a text.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) enum Trigger {
    /// Not sent.
    #[default]
    Absent,
    /// `null`: clear this description.
    Clear,
    /// The description text (≤ 1024 characters).
    Text(String),
}

/// A plugin → host message admitted by shape.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Inbound {
    /// `registerPlugin` (only meaningful as the first message).
    RegisterPlugin {
        /// The registration token echoed back (a credential: redacted in
        /// `Debug`).
        uuid: Secret<String>,
    },
    /// `setTitle`.
    SetTitle {
        /// Action context.
        context: String,
        /// `None` when absent or `null`.
        title: Option<String>,
        /// `None` when absent or `null`: every state.
        state: Option<u16>,
        /// `None` when absent or `null`.
        target: Option<Target>,
    },
    /// `setImage`.
    SetImage {
        /// Action context.
        context: String,
        /// A data URI or a package-relative path; `None` when absent or
        /// `null`.
        image: Option<String>,
        /// `None` when absent or `null`: every state.
        state: Option<u16>,
        /// `None` when absent or `null`.
        target: Option<Target>,
    },
    /// `setState`.
    SetState {
        /// Action context.
        context: String,
        /// The state index.
        state: u16,
    },
    /// `showOk`.
    ShowOk {
        /// Action context.
        context: String,
    },
    /// `showAlert`.
    ShowAlert {
        /// Action context.
        context: String,
    },
    /// `setFeedback`: the payload object, interpreted by the
    /// layout runtime.
    SetFeedback {
        /// Action context.
        context: String,
        /// Payload members, in order.
        payload: Vec<(String, Value)>,
    },
    /// `setFeedbackLayout`.
    SetFeedbackLayout {
        /// Action context.
        context: String,
        /// A built-in layout id or a package-relative `.json` path.
        layout: String,
    },
    /// `setTriggerDescription` (an extra SDK event the host supports).
    SetTriggerDescription {
        /// Action context.
        context: String,
        /// `longTouch`.
        long_touch: Trigger,
        /// `push`.
        push: Trigger,
        /// `rotate`.
        rotate: Trigger,
        /// `touch`.
        touch: Trigger,
    },
    /// `setSettings` from the plugin.
    SetSettings {
        /// Action context.
        context: String,
        /// The admitted settings.
        settings: JsonObject,
    },
    /// `getSettings` (the request `id` is never echoed).
    GetSettings {
        /// Action context.
        context: String,
    },
    /// `sendToPropertyInspector`.
    SendToPropertyInspector {
        /// Action context.
        context: String,
        /// Any JSON value, forwarded unchanged.
        payload: Value,
    },
    /// `switchToProfile`.
    SwitchToProfile {
        /// Action context.
        context: String,
        /// The device the plugin names; must be the context's device.
        device: String,
        /// The bundled profile name; `None` pops the previous profile.
        profile: Option<String>,
        /// The page index.
        page: Option<u32>,
    },
    /// `getResources`.
    GetResources {
        /// Action context.
        context: String,
        /// Echoed on `didReceiveResources`.
        id: Option<String>,
    },
    /// `setResources`.
    SetResources {
        /// Action context.
        context: String,
        /// The resources object.
        payload: Vec<(String, Value)>,
    },
    /// `setGlobalSettings`; `context` is the registration token.
    SetGlobalSettings {
        /// Must equal the registration token (redacted in `Debug`).
        context: Secret<String>,
        /// The admitted settings.
        settings: JsonObject,
    },
    /// `getGlobalSettings` (the request `id` is never echoed).
    GetGlobalSettings {
        /// Must equal the registration token (redacted in `Debug`).
        context: Secret<String>,
    },
    /// `openUrl`.
    OpenUrl {
        /// The URL text passed to the desktop opener.
        url: String,
    },
    /// `logMessage` (the text is never logged by the host).
    LogMessage {
        /// The message text.
        message: String,
    },
}

impl Inbound {
    /// The event name.
    pub(crate) const fn event(&self) -> &'static str {
        match self {
            Self::RegisterPlugin { .. } => "registerPlugin",
            Self::SetTitle { .. } => "setTitle",
            Self::SetImage { .. } => "setImage",
            Self::SetState { .. } => "setState",
            Self::ShowOk { .. } => "showOk",
            Self::ShowAlert { .. } => "showAlert",
            Self::SetFeedback { .. } => "setFeedback",
            Self::SetFeedbackLayout { .. } => "setFeedbackLayout",
            Self::SetTriggerDescription { .. } => "setTriggerDescription",
            Self::SetSettings { .. } => "setSettings",
            Self::GetSettings { .. } => "getSettings",
            Self::SendToPropertyInspector { .. } => "sendToPropertyInspector",
            Self::SwitchToProfile { .. } => "switchToProfile",
            Self::GetResources { .. } => "getResources",
            Self::SetResources { .. } => "setResources",
            Self::SetGlobalSettings { .. } => "setGlobalSettings",
            Self::GetGlobalSettings { .. } => "getGlobalSettings",
            Self::OpenUrl { .. } => "openUrl",
            Self::LogMessage { .. } => "logMessage",
        }
    }

    /// The action context of an action-scoped command.
    pub(crate) fn action_context(&self) -> Option<&str> {
        match self {
            Self::SetTitle { context, .. }
            | Self::SetImage { context, .. }
            | Self::SetState { context, .. }
            | Self::ShowOk { context }
            | Self::ShowAlert { context }
            | Self::SetFeedback { context, .. }
            | Self::SetFeedbackLayout { context, .. }
            | Self::SetTriggerDescription { context, .. }
            | Self::SetSettings { context, .. }
            | Self::GetSettings { context }
            | Self::SendToPropertyInspector { context, .. }
            | Self::SwitchToProfile { context, .. }
            | Self::GetResources { context, .. }
            | Self::SetResources { context, .. } => Some(context),
            Self::RegisterPlugin { .. }
            | Self::SetGlobalSettings { .. }
            | Self::GetGlobalSettings { .. }
            | Self::OpenUrl { .. }
            | Self::LogMessage { .. } => None,
        }
    }

    /// Decodes one parsed message.
    ///
    /// # Errors
    ///
    /// Returns the drop reason for an unknown event or a malformed message.
    pub(crate) fn decode(message: &Value) -> Result<Self, DropReason> {
        Self::decode_command(message, command_capability(message, Kind::PluginCommand)?)
    }

    pub(crate) fn decode_command(
        message: &Value,
        capability: &Capability,
    ) -> Result<Self, DropReason> {
        if capability.status != Status::Provided {
            return Err(DropReason::UnsupportedEvent);
        }
        let members = as_object(message).ok_or(DropReason::MalformedEnvelope)?;
        let event = capability.wire;
        let context = || required_string(members, "context");
        let payload = || required_object(members, "payload");
        Ok(match event {
            "registerPlugin" => Self::RegisterPlugin {
                uuid: Secret::new(required_string(members, "uuid")?),
            },
            "setTitle" | "setImage" => decode_display(event, context()?, payload()?)?,
            "setState" => {
                let context = context()?;
                let state = match member(payload()?, "state") {
                    Some(value) => state_index(value)?,
                    None => return Err(DropReason::InvalidState),
                };
                Self::SetState { context, state }
            }
            "showOk" => Self::ShowOk {
                context: context()?,
            },
            "showAlert" => Self::ShowAlert {
                context: context()?,
            },
            "setFeedback" => Self::SetFeedback {
                context: context()?,
                payload: opaque_object(payload()?)?,
            },
            "setFeedbackLayout" => {
                let context = context()?;
                let layout = optional_text(payload()?, "layout", TextRule::LAYOUT)?
                    .ok_or(DropReason::InvalidField)?;
                Self::SetFeedbackLayout { context, layout }
            }
            "setTriggerDescription" => {
                let context = context()?;
                let payload = payload()?;
                Self::SetTriggerDescription {
                    context,
                    long_touch: trigger(payload, "longTouch")?,
                    push: trigger(payload, "push")?,
                    rotate: trigger(payload, "rotate")?,
                    touch: trigger(payload, "touch")?,
                }
            }
            "setSettings" => Self::SetSettings {
                context: context()?,
                settings: settings(members)?,
            },
            "getSettings" => Self::GetSettings {
                context: context()?,
            },
            "sendToPropertyInspector" => Self::SendToPropertyInspector {
                context: context()?,
                payload: forwarded_payload(members)?,
            },
            "switchToProfile" => decode_switch_to_profile(context()?, members)?,
            "getResources" => Self::GetResources {
                context: context()?,
                id: optional_text(members, "id", TextRule::REQUEST_ID)?,
            },
            "setResources" => Self::SetResources {
                context: context()?,
                payload: opaque_object(payload()?)?,
            },
            "setGlobalSettings" => Self::SetGlobalSettings {
                context: Secret::new(context()?),
                settings: settings(members)?,
            },
            "getGlobalSettings" => Self::GetGlobalSettings {
                context: Secret::new(context()?),
            },
            "openUrl" => Self::OpenUrl {
                url: optional_text(payload()?, "url", TextRule::URL)?
                    .ok_or(DropReason::InvalidField)?,
            },
            "logMessage" => Self::LogMessage {
                message: optional_text(payload()?, "message", TextRule::LOG)?
                    .ok_or(DropReason::InvalidField)?,
            },
            _ => return Err(DropReason::UnsupportedEvent),
        })
    }

    /// Encodes the message as a plugin would send it.
    #[cfg(test)]
    pub(crate) fn to_value(&self) -> Value {
        let mut out = Envelope::new(self.event());
        match self {
            Self::RegisterPlugin { uuid } => out.string("uuid", uuid.expose()),
            Self::SetTitle {
                context,
                title,
                state,
                target,
            } => {
                out.string("context", context);
                out.payload(display_payload("title", title.as_deref(), *state, *target));
            }
            Self::SetImage {
                context,
                image,
                state,
                target,
            } => {
                out.string("context", context);
                out.payload(display_payload("image", image.as_deref(), *state, *target));
            }
            Self::SetState { context, state } => {
                out.string("context", context);
                out.payload(vec![(
                    String::from("state"),
                    Value::Number(Number::Int(i64::from(*state))),
                )]);
            }
            Self::ShowOk { context }
            | Self::ShowAlert { context }
            | Self::GetSettings { context } => {
                out.string("context", context);
            }
            Self::GetGlobalSettings { context } => out.string("context", context.expose()),
            Self::SetFeedback { context, payload } | Self::SetResources { context, payload } => {
                out.string("context", context);
                // clone: the encoder builds an owned tree from a borrowed message.
                out.payload(payload.clone());
            }
            Self::SetFeedbackLayout { context, layout } => {
                out.string("context", context);
                out.payload(vec![(
                    String::from("layout"),
                    Value::String(layout.to_owned()),
                )]);
            }
            Self::SetTriggerDescription {
                context,
                long_touch,
                push,
                rotate,
                touch,
            } => {
                out.string("context", context);
                out.payload(trigger_payload([
                    ("longTouch", long_touch),
                    ("push", push),
                    ("rotate", rotate),
                    ("touch", touch),
                ]));
            }
            Self::SetSettings { context, settings } => {
                out.string("context", context);
                out.member("payload", json_object_value(settings));
            }
            Self::SetGlobalSettings { context, settings } => {
                out.string("context", context.expose());
                out.member("payload", json_object_value(settings));
            }
            Self::SendToPropertyInspector { context, payload } => {
                out.string("context", context);
                // clone: the encoder builds an owned tree from a borrowed message.
                out.member("payload", payload.clone());
            }
            Self::SwitchToProfile {
                context,
                device,
                profile,
                page,
            } => {
                out.string("context", context);
                out.string("device", device);
                out.payload(profile_payload(profile.as_deref(), *page));
            }
            Self::GetResources { context, id } => {
                out.string("context", context);
                if let Some(id) = id {
                    out.string("id", id);
                }
            }
            Self::OpenUrl { url } => {
                out.payload(vec![(String::from("url"), Value::String(url.to_owned()))]);
            }
            Self::LogMessage { message } => out.payload(vec![(
                String::from("message"),
                Value::String(message.to_owned()),
            )]),
        }
        out.finish()
    }
}

/// A Property Inspector → host message.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum InspectorInbound {
    /// `registerPropertyInspector` (the first frame).
    Register {
        /// The context the page registers for.
        uuid: String,
    },
    /// `setSettings` (`action` is ignored).
    SetSettings {
        /// Must be the inspected context.
        context: String,
        /// The admitted settings.
        settings: JsonObject,
    },
    /// `getSettings`.
    GetSettings {
        /// Must be the inspected context.
        context: String,
    },
    /// `setGlobalSettings`.
    SetGlobalSettings {
        /// Must be the inspected context.
        context: String,
        /// The admitted settings.
        settings: JsonObject,
    },
    /// `getGlobalSettings`.
    GetGlobalSettings {
        /// Must be the inspected context.
        context: String,
    },
    /// `sendToPlugin`: any payload, optional (ignored) `action`.
    SendToPlugin {
        /// Must be the inspected context.
        context: String,
        /// The page's `action`, kept only so the frame re-encodes exactly.
        action: Option<String>,
        /// Forwarded unchanged.
        payload: Value,
    },
    /// `openUrl` (not context-checked).
    OpenUrl {
        /// The URL text.
        url: String,
    },
    /// `logMessage` (not context-checked).
    LogMessage {
        /// The message text.
        message: String,
    },
}

impl InspectorInbound {
    /// The event name.
    #[cfg(test)]
    pub(crate) const fn event(&self) -> &'static str {
        match self {
            Self::Register { .. } => "registerPropertyInspector",
            Self::SetSettings { .. } => "setSettings",
            Self::GetSettings { .. } => "getSettings",
            Self::SetGlobalSettings { .. } => "setGlobalSettings",
            Self::GetGlobalSettings { .. } => "getGlobalSettings",
            Self::SendToPlugin { .. } => "sendToPlugin",
            Self::OpenUrl { .. } => "openUrl",
            Self::LogMessage { .. } => "logMessage",
        }
    }

    /// Decodes one parsed page frame.
    ///
    /// # Errors
    ///
    /// Returns the drop reason (P-9: unknown events and malformed frames are
    /// dropped and counted, never fatal).
    pub(crate) fn decode(message: &Value) -> Result<Self, DropReason> {
        Self::decode_command(message, command_capability(message, Kind::PageCommand)?)
    }

    pub(crate) fn decode_command(
        message: &Value,
        capability: &Capability,
    ) -> Result<Self, DropReason> {
        if capability.status != Status::Provided {
            return Err(DropReason::UnsupportedEvent);
        }
        let members = as_object(message).ok_or(DropReason::MalformedEnvelope)?;
        let event = capability.wire;
        let context = || required_string(members, "context");
        Ok(match event {
            "registerPropertyInspector" => Self::Register {
                uuid: required_string(members, "uuid")?,
            },
            "setSettings" => Self::SetSettings {
                context: context()?,
                settings: settings(members)?,
            },
            "getSettings" => Self::GetSettings {
                context: context()?,
            },
            "setGlobalSettings" => Self::SetGlobalSettings {
                context: context()?,
                settings: settings(members)?,
            },
            "getGlobalSettings" => Self::GetGlobalSettings {
                context: context()?,
            },
            "sendToPlugin" => Self::SendToPlugin {
                context: context()?,
                action: match member(members, "action") {
                    Some(Value::String(action)) => Some(action.to_owned()),
                    _ => None,
                },
                payload: forwarded_payload(members)?,
            },
            "openUrl" => {
                let url = required_string(required_object(members, "payload")?, "url")?;
                if myxstream_ipc::dto::plugin::inspector::PageUrl::scheme(&url).is_none() {
                    return Err(DropReason::InvalidField);
                }
                Self::OpenUrl { url }
            }
            "logMessage" => Self::LogMessage {
                message: optional_text(
                    required_object(members, "payload")?,
                    "message",
                    TextRule::LOG,
                )?
                .ok_or(DropReason::InvalidField)?,
            },
            _ => return Err(DropReason::UnsupportedEvent),
        })
    }

    /// Encodes the frame as a page would send it.
    #[cfg(test)]
    pub(crate) fn to_value(&self) -> Value {
        let mut out = Envelope::new(self.event());
        match self {
            Self::Register { uuid } => out.string("uuid", uuid),
            Self::SetSettings { context, settings }
            | Self::SetGlobalSettings { context, settings } => {
                out.string("context", context);
                out.member("payload", json_object_value(settings));
            }
            Self::GetSettings { context } | Self::GetGlobalSettings { context } => {
                out.string("context", context);
            }
            Self::SendToPlugin {
                context,
                action,
                payload,
            } => {
                if let Some(action) = action {
                    out.string("action", action);
                }
                out.string("context", context);
                // clone: the encoder builds an owned tree from a borrowed message.
                out.member("payload", payload.clone());
            }
            Self::OpenUrl { url } => {
                out.payload(vec![(String::from("url"), Value::String(url.to_owned()))]);
            }
            Self::LogMessage { message } => out.payload(vec![(
                String::from("message"),
                Value::String(message.to_owned()),
            )]),
        }
        out.finish()
    }
}

// ---------------------------------------------------------------------------
// Decoding helpers
// ---------------------------------------------------------------------------

/// `setTitle` / `setImage`.
fn decode_display(
    event: &str,
    context: String,
    payload: &[(String, Value)],
) -> Result<Inbound, DropReason> {
    let state = optional_state(payload)?;
    let target = optional_target(payload)?;
    Ok(if event == "setTitle" {
        Inbound::SetTitle {
            context,
            title: optional_text(payload, "title", TextRule::TITLE)?,
            state,
            target,
        }
    } else {
        Inbound::SetImage {
            context,
            image: optional_image(payload)?,
            state,
            target,
        }
    })
}

/// `switchToProfile`.
fn decode_switch_to_profile(
    context: String,
    members: &[(String, Value)],
) -> Result<Inbound, DropReason> {
    let device = required_string(members, "device")?;
    let payload = required_object(members, "payload")?;
    let profile = optional_text(payload, "profile", TextRule::PROFILE)?;
    let page = match member(payload, "page") {
        None | Some(Value::Null) => None,
        Some(Value::Number(Number::Int(page))) => {
            Some(u32::try_from(*page).map_err(|_| DropReason::InvalidField)?)
        }
        Some(_) => return Err(DropReason::InvalidField),
    };
    Ok(Inbound::SwitchToProfile {
        context,
        device,
        profile,
        page,
    })
}

#[cfg(test)]
fn trigger_payload(members: [(&str, &Trigger); 4]) -> Vec<(String, Value)> {
    members
        .into_iter()
        .filter_map(|(name, trigger)| match trigger {
            Trigger::Absent => None,
            Trigger::Clear => Some((String::from(name), Value::Null)),
            Trigger::Text(text) => Some((String::from(name), Value::String(text.to_owned()))),
        })
        .collect()
}

#[cfg(test)]
fn profile_payload(profile: Option<&str>, page: Option<u32>) -> Vec<(String, Value)> {
    let mut members = Vec::new();
    if let Some(profile) = profile {
        members.push((String::from("profile"), Value::String(profile.to_owned())));
    }
    if let Some(page) = page {
        members.push((
            String::from("page"),
            Value::Number(Number::Int(i64::from(page))),
        ));
    }
    members
}

pub(crate) fn as_object(value: &Value) -> Option<&[(String, Value)]> {
    match value {
        Value::Object(members) => Some(members),
        _ => None,
    }
}

pub(crate) fn member<'v>(members: &'v [(String, Value)], name: &str) -> Option<&'v Value> {
    members
        .iter()
        .find_map(|(key, value)| (key == name).then_some(value))
}

fn required_string(members: &[(String, Value)], name: &str) -> Result<String, DropReason> {
    match member(members, name) {
        Some(Value::String(text)) => Ok(text.to_owned()),
        _ => Err(DropReason::MalformedEnvelope),
    }
}

fn required_object<'v>(
    members: &'v [(String, Value)],
    name: &str,
) -> Result<&'v [(String, Value)], DropReason> {
    member(members, name)
        .and_then(as_object)
        .ok_or(DropReason::MalformedEnvelope)
}

/// A host text rule: a maximum length in
/// characters, whether `""` and `\n` are allowed, and no character of the
/// `ExternalText` exclusion list.
#[derive(Clone, Copy)]
struct TextRule {
    max_chars: usize,
    allow_empty: bool,
    allow_newline: bool,
}

impl TextRule {
    const TITLE: Self = Self {
        max_chars: MAX_TITLE_CHARS,
        allow_empty: true,
        allow_newline: true,
    };
    const LAYOUT: Self = Self {
        max_chars: MAX_LAYOUT_REF_CHARS,
        allow_empty: false,
        allow_newline: false,
    };
    const TRIGGER: Self = Self {
        max_chars: MAX_TRIGGER_DESCRIPTION_CHARS,
        allow_empty: true,
        allow_newline: false,
    };
    const PROFILE: Self = Self {
        max_chars: MAX_PROFILE_NAME_CHARS,
        allow_empty: false,
        allow_newline: false,
    };
    const REQUEST_ID: Self = Self {
        max_chars: MAX_REQUEST_ID_CHARS,
        allow_empty: false,
        allow_newline: false,
    };
    const URL: Self = Self {
        // The opener applies the shared byte limit.
        max_chars: MAX_JSON_STRING_CHARS,
        allow_empty: false,
        allow_newline: false,
    };
    const LOG: Self = Self {
        max_chars: MAX_LOG_MESSAGE_CHARS,
        allow_empty: true,
        allow_newline: true,
    };

    /// The `ExternalText` exclusion list applies; `\n` is
    /// kept only where the rule allows it (title, log message).
    fn admits(self, text: &str) -> bool {
        (self.allow_empty || !text.is_empty())
            && text.chars().count() <= self.max_chars
            && !text.chars().any(|character| {
                is_forbidden_external(character) && !(self.allow_newline && character == '\n')
            })
    }
}

/// An optional text member: absent or `null` is `None`.
fn optional_text(
    members: &[(String, Value)],
    name: &str,
    rule: TextRule,
) -> Result<Option<String>, DropReason> {
    match member(members, name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if rule.admits(text) => Ok(Some(text.to_owned())),
        Some(_) => Err(DropReason::InvalidField),
    }
}

/// `setImage.image`: data URLs can carry SVG whitespace. Other values
/// are ordinary strings and the image resolver checks package paths.
fn optional_image(payload: &[(String, Value)]) -> Result<Option<String>, DropReason> {
    match member(payload, "image") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(image)) => {
            let data_uri = is_data_uri(image);
            if image_has_forbidden_text(image, data_uri) {
                return Err(DropReason::InvalidField);
            }
            let fits = if data_uri {
                image.len() <= MAX_IMAGE_DATA_URI_BYTES
            } else {
                image.chars().count() <= MAX_JSON_STRING_CHARS
            };
            if fits {
                Ok(Some(image.to_owned()))
            } else {
                Err(DropReason::ImageTooLarge)
            }
        }
        Some(_) => Err(DropReason::InvalidField),
    }
}

fn image_has_forbidden_text(image: &str, data_uri: bool) -> bool {
    if image.trim().is_empty() {
        return false;
    }
    if image.is_ascii() {
        // Every byte of ASCII text is one character, so no decoding is needed.
        image.bytes().any(|byte| {
            is_forbidden_external(char::from(byte))
                && !(data_uri && matches!(byte, b'\r' | b'\n' | b'\t'))
        })
    } else {
        image.chars().any(|character| {
            is_forbidden_external(character)
                && !(data_uri && matches!(character, '\r' | '\n' | '\t'))
        })
    }
}

fn state_index(value: &Value) -> Result<u16, DropReason> {
    match value {
        Value::Number(Number::Int(state)) => {
            u16::try_from(*state).map_err(|_| DropReason::InvalidState)
        }
        _ => Err(DropReason::InvalidState),
    }
}

fn optional_state(payload: &[(String, Value)]) -> Result<Option<u16>, DropReason> {
    match member(payload, "state") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => state_index(value).map(Some),
    }
}

fn optional_target(payload: &[(String, Value)]) -> Result<Option<Target>, DropReason> {
    match member(payload, "target") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(Number::Int(0))) => Ok(Some(Target::Both)),
        Some(Value::Number(Number::Int(1))) => Ok(Some(Target::Hardware)),
        Some(Value::Number(Number::Int(2))) => Ok(Some(Target::Software)),
        Some(_) => Err(DropReason::InvalidTarget),
    }
}

fn trigger(payload: &[(String, Value)], name: &str) -> Result<Trigger, DropReason> {
    match member(payload, name) {
        None => Ok(Trigger::Absent),
        Some(Value::Null) => Ok(Trigger::Clear),
        Some(Value::String(text)) if TextRule::TRIGGER.admits(text) => {
            Ok(Trigger::Text(text.to_owned()))
        }
        Some(_) => Err(DropReason::InvalidTriggerDescription),
    }
}

/// The `payload` of a settings write, admitted through `JsonObject` (the
/// single measuring point).
fn settings(members: &[(String, Value)]) -> Result<JsonObject, DropReason> {
    match member(members, "payload") {
        Some(payload @ Value::Object(_)) => {
            decode::<JsonObject>(payload).map_err(|_| DropReason::SettingsRefused)
        }
        _ => Err(DropReason::MalformedEnvelope),
    }
}

/// A forwarded `payload` of any type.
fn forwarded_payload(members: &[(String, Value)]) -> Result<Value, DropReason> {
    let payload = member(members, "payload").ok_or(DropReason::MalformedEnvelope)?;
    if is_unencodable(payload) {
        return Err(DropReason::UnencodablePayload);
    }
    // clone: the command owns its payload; the parsed message is dropped.
    Ok(payload.clone())
}

/// An object payload the host consumes.
fn opaque_object(payload: &[(String, Value)]) -> Result<Vec<(String, Value)>, DropReason> {
    if has_unencodable_members(payload) {
        return Err(DropReason::UnencodablePayload);
    }
    Ok(payload.to_vec())
}

// ---------------------------------------------------------------------------
// Encoding helpers
// ---------------------------------------------------------------------------

/// Builds an envelope object with `event` first.
pub(crate) struct Envelope {
    members: Vec<(String, Value)>,
}

impl Envelope {
    pub(crate) fn new(event: &str) -> Self {
        Self {
            members: vec![(String::from("event"), Value::String(event.to_owned()))],
        }
    }

    pub(crate) fn member(&mut self, name: &str, value: Value) {
        self.members.push((name.to_owned(), value));
    }

    pub(crate) fn string(&mut self, name: &str, value: &str) {
        self.member(name, Value::String(value.to_owned()));
    }

    pub(crate) fn payload(&mut self, members: Vec<(String, Value)>) {
        self.member("payload", Value::Object(members));
    }

    pub(crate) fn finish(self) -> Value {
        Value::Object(self.members)
    }
}

/// An admitted object can be embedded whole, regardless of the plugin
/// ingress limits on containers and depth.
#[cfg(test)]
fn json_object_value(settings: &JsonObject) -> Value {
    // clone: the envelope owns its value tree.
    settings.as_value().clone()
}

#[cfg(test)]
fn display_payload(
    name: &str,
    text: Option<&str>,
    state: Option<u16>,
    target: Option<Target>,
) -> Vec<(String, Value)> {
    let mut members = Vec::new();
    if let Some(text) = text {
        members.push((name.to_owned(), Value::String(text.to_owned())));
    }
    if let Some(state) = state {
        members.push((
            String::from("state"),
            Value::Number(Number::Int(i64::from(state))),
        ));
    }
    if let Some(target) = target {
        members.push((
            String::from("target"),
            Value::Number(Number::Int(target.wire())),
        ));
    }
    members
}

#[cfg(test)]
mod tests;
