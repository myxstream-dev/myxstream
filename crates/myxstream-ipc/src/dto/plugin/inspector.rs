//! Property Inspector DTOs and `plugin.inspector.*`.

use std::fmt;

use myxstream_core::secret::Secret;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::values::{Checked, Rules, rule};
use crate::codec::reject;
use crate::dto::audio::method;
use crate::dto::deck::common::{NonEmptyExternalText, SlotKind, SlotRef, SlotRefInput};
use crate::error::Reason;
use crate::types::{
    ActionUuid, ClientPath, Controller, Count, Id, Int, JsonObject, PackageId, Revision,
    SafeRelPath, Text, non_null, rules,
};

/// The byte bound of `InspectorSession.inspectorPath`.
pub const MAX_INSPECTOR_PATH_BYTES: usize = 512;

/// A Property Inspector session handle (an `Id`). Never logged:
/// its `Debug` is redacted, so a derived `Debug` of any DTO that carries it
/// cannot print it.
#[derive(Clone, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct SessionId(Id);

impl SessionId {
    /// The handle `id`.
    #[must_use]
    pub const fn new(id: Id) -> Self {
        Self(id)
    }

    /// The handle, for the wire and the session table only.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Debug for SessionId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SessionId(<redacted>)")
    }
}

/// The port and per-open value supplied to the SDK connect hook.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Registration {
    /// The plugin endpoint's host loopback port.
    pub port: Int<1, 65_535>,
    /// Only the owning helper receives this credential.
    pub value: RegistrationValue,
}

impl Registration {
    /// Builds the endpoint identity from the listener's bound port and value.
    #[must_use]
    pub fn new(port: u16, value: String) -> Option<Self> {
        Some(Self {
            port: Int::new(i64::from(port))?,
            value: RegistrationValue::new(value)?,
        })
    }
}

/// A 128-bit SDK routing value encoded as uppercase hexadecimal.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RegistrationValue(Secret<String>);

impl RegistrationValue {
    fn new(value: String) -> Option<Self> {
        (value.len() == 32
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'A'..=b'F').contains(&byte)))
        .then(|| Self(Secret::new(value)))
    }

    /// The string passed through the helper channel and into the page.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.expose()
    }
}

impl Serialize for RegistrationValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for RegistrationValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::new(String::deserialize(deserializer)?).ok_or_else(|| reject(Reason::BadFormat))
    }
}

/// One URL handed to the desktop because a page tried to navigate or open a window.
/// URLs may contain credentials, so their `Debug` representation is redacted.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PageUrl(Secret<String>);

impl PageUrl {
    /// Admits an absolute URL under the page URL input limits.
    #[must_use]
    pub fn new(value: String) -> Option<Self> {
        Self::scheme(&value)?;
        Some(Self(Secret::new(value)))
    }

    /// The scheme of a URL admitted under the page URL input limits.
    #[must_use]
    pub fn scheme(url: &str) -> Option<&str> {
        if url.len() > 8_192
            || url.bytes().any(|byte| byte.is_ascii_control())
            || url.chars().any(char::is_whitespace)
        {
            return None;
        }
        let (scheme, _) = url.split_once(':')?;
        let mut bytes = scheme.bytes();
        (bytes.next().is_some_and(|byte| byte.is_ascii_alphabetic())
            && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.')))
        .then_some(scheme)
    }

    /// Access for the opener only.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.expose()
    }
}

impl Serialize for PageUrl {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for PageUrl {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::new(String::deserialize(deserializer)?).ok_or_else(|| reject(Reason::BadFormat))
    }
}

/// The plugin-visible context: non-empty `Text(128)`.
pub type InspectorContext = Text<128, { rules::NON_EMPTY }>;

/// The members of an [`InspectorSession`].
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectorSessionFields {
    /// The session handle, valid only on the owning connection; not a
    /// credential, never logged.
    pub session_id: SessionId,
    /// The installation.
    pub installation_id: Id,
    /// The package's manifest `UUID`.
    pub package_id: PackageId,
    /// Window header.
    pub package_name: NonEmptyExternalText<128>,
    /// The inspected action.
    pub action_uuid: ActionUuid,
    /// Window header.
    pub action_name: NonEmptyExternalText<128>,
    /// The page's `inActionInfo.context`.
    pub context: InspectorContext,
    /// The SDK endpoint and per-open page registration.
    pub registration: Registration,
    /// The inspected control.
    pub slot: SlotRef,
    /// The control's controller (`Keypad` for a key, `Encoder` for a dial).
    pub controller: Controller,
    /// The effective PI path inside the content root (≤ 512 bytes).
    pub inspector_path: SafeRelPath<MAX_INSPECTOR_PATH_BYTES>,
    /// The installed plugin directory, read only by the helper.
    pub content_root: ClientPath,
    /// The page's `inInfo` object.
    pub info: JsonObject,
    /// The page's `inActionInfo` object.
    pub action_info: JsonObject,
}

impl Rules for InspectorSessionFields {
    fn check(&self) -> Result<(), Reason> {
        let expected = match self.slot.kind {
            SlotKind::Key => Controller::Keypad,
            SlotKind::Dial => Controller::Encoder,
            SlotKind::Infobar => Controller::Neo,
        };
        rule(self.controller == expected, Reason::BadFormat)
    }
}

/// `InspectorSession`: everything the GUI hands the helper;
/// `controller` matches the slot's kind.
pub type InspectorSession = Checked<InspectorSessionFields>;

/// `InspectorCounters`.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectorCounters {
    /// Page frames admitted.
    pub accepted: Count,
    /// Page frames dropped (unknown, malformed, wrong context, over-size).
    pub dropped: Count,
    /// Frames delivered to the page.
    pub sent: Count,
    /// Settings writes.
    pub settings_changed: Count,
    /// Requests the helper blocked (reported at close).
    pub blocked: Count,
}

/// `plugin.inspector.open` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OpenParams {
    /// The control to inspect.
    pub slot: SlotRefInput,
    /// A live child context on that slot. Absent inspects the slot's own
    /// plugin context.
    #[serde(
        default,
        deserialize_with = "non_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub context: Option<Id>,
    /// The profile and page the editor is inspecting.
    pub deployment: InspectorDeployment,
}

/// A settings page's expected live profile and page.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InspectorDeployment {
    pub profile_id: Id,
    pub page_id: Id,
}

/// `plugin.inspector.open` result.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct OpenResult {
    /// The stream revision.
    pub revision: Revision,
    /// The session, owned by the calling connection.
    pub session: InspectorSession,
}

/// `plugin.inspector.openUrl` params for navigation leaving the settings page.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OpenUrlParams {
    /// The connection-owned session.
    pub session_id: SessionId,
    /// The destination.
    pub url: PageUrl,
}

/// `plugin.inspector.close` params.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CloseParams {
    /// The session.
    pub session_id: SessionId,
    /// Requests the helper blocked, 0…1,000,000.
    pub blocked_requests: Int<0, 1_000_000>,
}

/// `plugin.inspector.close` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloseResult {
    /// The stream revision.
    pub revision: Revision,
    /// The closed session.
    pub session_id: SessionId,
    /// Its final counters.
    pub counters: InspectorCounters,
}

method!(
    /// `plugin.inspector.open`.
    Open,
    "plugin.inspector.open",
    OpenParams,
    OpenResult
);
method!(
    /// `plugin.inspector.openUrl`.
    OpenUrl,
    "plugin.inspector.openUrl",
    OpenUrlParams,
    crate::dto::inspector_channel::Empty
);
method!(
    /// `plugin.inspector.close`.
    Close,
    "plugin.inspector.close",
    CloseParams,
    CloseResult
);
