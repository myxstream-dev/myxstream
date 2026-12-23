//! Shared validated wire value types.
//!
//! Admission is decoding: each type checks its bounds in its
//! `Deserialize` impl and reports an error reason, so a DTO built from
//! these types needs no separate validator. Every constructor applies the
//! same checks, so daemon output built from these types is in bounds.
//!
//! **Enum spelling.** Every enum value of ours on the wire is
//! snake_case, the config vocabulary spelling: derive with
//! `#[serde(rename_all = "snake_case")]` unless the config already spells the
//! value otherwise. External vocabularies pass through verbatim
//! ([`Controller`]). Member names are lowerCamelCase.

mod data_uri;
mod fields;
mod json_object;
mod names;
mod number;
mod path;
mod store;
mod text;
mod timestamp;
mod url;

pub use data_uri::DataUri;
pub use fields::{BoundedVec, Patch, UniqueVec, non_null, nullable};
pub use json_object::{JsonObject, MAX_JSON_OBJECT_BYTES, MAX_JSON_OBJECT_DEPTH};
/// The Elgato controller vocabulary, `"Keypad"` | `"Encoder"`, verbatim
/// Re-used from the action provider contract.
pub use myxstream_actions::Controller;
/// The shared types (`Id`, `AudioId`, `PackageId`, `Digest`,
/// `Asset`, `HexColor` for `Color`, `ColorOrTheme`, `DeckColourRole`),
/// defined once in `myxstream-core` for config and wire. Their faults
/// display as error reason tokens, which the codec reports as `data.reason`.
pub use myxstream_core::values::{
    Asset, AudioId, ColorOrTheme, DeckColourRole, Digest, FaceBackground, HexColor, Id, PackageId,
    PlateColour, ValueFault,
};
pub use names::{FeatureToken, TopicName};
pub use number::{Count, Finite, Float, FloatRange, Int, Revision, StateIndex};
pub use path::{ClientPath, SafeRelPath, contains_general_category_other};
pub use store::{StoreFailure, StoreItemId, StoreName, StoreState, StoreStatus};
pub use text::{
    ActionUuid, ExternalText, Glyph, Line, Name, Sentence, Text, Trimmed, is_forbidden_external,
    rules,
};
pub use timestamp::Timestamp;
pub use url::HttpUrl;

use crate::error::Reason;

/// A value outside its wire type, with the error reason a decoder would
/// report for it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("invalid wire value: {reason}")]
pub struct ValueError {
    reason: Reason,
}

impl ValueError {
    pub(crate) const fn new(reason: Reason) -> Self {
        Self { reason }
    }

    /// The reason.
    #[must_use]
    pub const fn reason(self) -> Reason {
        self.reason
    }
}

/// Implements `Serialize` as a string and `Deserialize` through `parse` for
/// a validated string newtype.
macro_rules! string_wire_type {
    ($name:ident $(<$(const $param:ident: $kind:ty),+>)?) => {
        impl$(<$(const $param: $kind),+>)? serde::Serialize for $name$(<$($param),+>)? {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de $($(, const $param: $kind)+)?> serde::Deserialize<'de> for $name$(<$($param),+>)? {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = String::deserialize(deserializer)?;
                Self::new(text).map_err(|error| crate::codec::reject(error.reason()))
            }
        }

        impl$(<$(const $param: $kind),+>)? std::fmt::Display for $name$(<$($param),+>)? {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(self.as_str())
            }
        }
    };
}

pub(crate) use string_wire_type;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(crate) use fixture_tests::is_snake_case_token;
