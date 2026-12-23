//! Provider-neutral action identities and shared JSON settings.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// A provider-owned settings object. Unknown provider keys are retained.
pub type Settings = Map<String, Value>;

macro_rules! string_id {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            /// Creates an identity without applying provider-specific policy.
            #[must_use]
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            /// Returns the identity text.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
    };
}

string_id!(ProviderId, "The provider that owns an action.");
string_id!(PluginUuid, "The persisted plugin/package identity.");
string_id!(ActionUuid, "An action identity within its plugin/package.");
string_id!(ContextId, "One appeared action instance.");
string_id!(DeviceId, "A provider-neutral device identity.");

impl ContextId {
    /// Names a deployment when persisted control IDs can repeat across devices.
    #[must_use]
    pub fn on_device(device: &str, control: &str) -> Self {
        Self(format!("{device}/{control}"))
    }

    /// Returns the optional device scope and the underlying control id.
    #[must_use]
    pub fn deployment_parts(&self) -> (Option<&str>, &str) {
        self.0
            .split_once('/')
            .map_or((None, self.as_str()), |(device, control)| {
                (Some(device), control)
            })
    }
}

/// The persisted plugin/package and action identity.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionId {
    /// Plugin/package identity, independent of the transport provider.
    pub plugin: PluginUuid,
    /// Plugin-owned action identity.
    pub action: ActionUuid,
}

/// The physical control family on which an action appears.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum Controller {
    /// A key/button surface.
    Keypad,
    /// A dial and touch-strip surface.
    Encoder,
    /// The Stream Deck Neo Infobar: display only, no input.
    Neo,
}
