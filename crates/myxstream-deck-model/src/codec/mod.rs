//! Pure codecs of deckd's stores: bytes in, typed documents out, and back. No I/O.
//!
//! - [`deck_state`](crate::codec::deck_state): `C/deck-state.json`.
//! - [`device_settings`](crate::codec::device_settings): `C/devices/<Id>.toml`, on the
//!   syntax-preserving TOML layer `myxstream_core::toml_doc`.
//! - [`assets`](crate::codec::assets): `D/assets/index.json`.
//! - [`cache`](crate::codec::cache): `K/index.json`.
//!
//! **JSON.** The machine stores use the strict reader of `json` (RFC 8259,
//! duplicate member names refused, finite numbers only, at most 128 levels)
//! and one canonical writer: compact, object members sorted by name,
//! members equal to their default left out, a final newline. A document's
//! bytes are therefore a function of its model. The `myxstream-ipc` codec
//! is not used: `myxstream-deck-model` is Tier 0 and may not depend on a
//! Tier 1 crate.
//!
//! **Split with deckd**: these codecs enforce the storage rules. The measures that need
//! the wire DTOs or the wire encoder run in deckd's `wire.rs` after a
//! successful decode: the stored-control cap (the reply `Control`
//! form), the 15 MiB `AuthoringState` bound, and the `JsonObject` byte and
//! integer bounds (the single measuring point of `myxstream-ipc`). The
//! provider rules (built-in settings, container acceptance, `$` keys) run
//! through deckd's `LoadChecks` (`check_control`, `check_budgets`), which
//! [`Decoded::admit`](crate::codec::deck_state::Decoded::admit) runs: the
//! only way to a persistable catalog.

use std::fmt;

/// `C/deck-state.json`.
pub mod deck_state;

/// `C/devices/<Id>.toml`.
pub mod device_settings;

/// `D/assets/index.json`.
pub mod assets;

/// `K/index.json`.
pub mod cache;

/// The bounded value types of the store records.
pub mod values;

mod fields;
mod json;
mod timestamp;

pub use timestamp::StoredTimestamp;

/// Why a store document failed its load: the document classes of
/// `StoreStatus.reason`. The
/// store layer adds the file-system classes. `Display` is the reason token.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum LoadReason {
    /// Not UTF-8 without a BOM, not one strict JSON or TOML 1.0 text, a
    /// duplicate member, a non-finite number, or (TOML) a layout the editor
    /// cannot write back.
    Syntax,
    /// `schema_version` is absent or is not the integer 1.
    Version,
    /// Over the file's byte cap, or an encoded-size bound of the codec
    /// (the collection cap).
    Size,
    /// A known member has the wrong type or value, a count is out of range,
    /// or the document nests deeper than 128 levels.
    Bounds,
    /// A key does not match its record's id, or an id or name that must be
    /// unique is not.
    Identity,
    /// A reference does not resolve.
    Reference,
}

impl fmt::Display for LoadReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Syntax => "syntax",
            Self::Version => "version",
            Self::Size => "size",
            Self::Bounds => "bounds",
            Self::Identity => "identity",
            Self::Reference => "reference",
        })
    }
}

/// A failed load. The path names known members, array indexes and
/// validated ids only, never a value, so it is safe to log.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("store document failed its load ({reason}){}", path_suffix(.path.as_deref()))]
pub struct LoadError {
    reason: LoadReason,
    path: Option<String>,
}

fn path_suffix(path: Option<&str>) -> String {
    path.map_or_else(String::new, |path| format!(" at `{path}`"))
}

impl LoadError {
    /// A failure of the whole document. deckd's load checks
    /// ([`deck_state::LoadChecks`]) build their failures with this and
    /// [`LoadError::at`].
    #[must_use]
    pub fn new(reason: LoadReason) -> Self {
        Self { reason, path: None }
    }

    /// A failure at a member path (known member names, indexes and
    /// validated ids only, never a value).
    #[must_use]
    pub fn at(reason: LoadReason, path: impl Into<String>) -> Self {
        Self {
            reason,
            path: Some(path.into()),
        }
    }

    /// The `StoreStatus.reason` of this failure.
    #[must_use]
    pub fn reason(&self) -> LoadReason {
        self.reason
    }

    /// Where the failure is, when it is at a member.
    #[must_use]
    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }
}

/// A model that cannot be written. The caller writes nothing and the file on
/// disk stays as it was.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum WriteError {
    /// The model breaks a rule a load would refuse; the error says which.
    #[error("the document would not load: {0}")]
    Invalid(LoadError),
    /// The serialised document is over its byte cap.
    #[error("the serialised document is over its byte cap")]
    TooLarge,
    /// The JSON encoder failed (unreachable for an in-memory value).
    #[error("JSON encoding failed")]
    Encoding,
    /// The TOML document layer refused the edit.
    #[error("TOML write failed: {0}")]
    Toml(myxstream_core::toml_doc::TomlWriteError),
}

impl From<LoadError> for WriteError {
    fn from(error: LoadError) -> Self {
        Self::Invalid(error)
    }
}

impl From<myxstream_core::toml_doc::TomlWriteError> for WriteError {
    fn from(error: myxstream_core::toml_doc::TomlWriteError) -> Self {
        Self::Toml(error)
    }
}

/// The root member of every store document.
const SCHEMA_VERSION: &str = "schema_version";

/// The heap a store's parse may use: 16 × its byte cap. A realistic catalogue is charged about
/// 10.5 bytes of heap per input byte, so a file within its cap fits; a
/// pathological one (a dense array of one-digit numbers, charged about 62
/// bytes per input byte) fails with `size` instead of exhausting memory.
/// The budget covers the whole load, the typed decode included; the `load_memory` integration test proves the
/// charge an upper bound under an address-space limit.
pub const PARSE_BUDGET_PER_CAP_BYTE: usize = 16;

/// The heap a `deck-state.json` parse may use: 1 GiB.
pub const DECK_STATE_PARSE_BUDGET: usize =
    PARSE_BUDGET_PER_CAP_BYTE * deck_state::DECK_STATE_MAX_BYTES;

/// The heap an asset or cache index parse may use: 256 MiB.
pub const INDEX_PARSE_BUDGET: usize = PARSE_BUDGET_PER_CAP_BYTE * 16 * 1024 * 1024;

/// The heap the parse of one untrusted archive member may use
/// (`.myxbackup` `catalog.json`, `.myxprofile` `profile.json` and their
/// manifests): 208 MiB. Derivation: such a member holds at most one
/// collection, which is capped at 12 MiB, plus its envelope (one device
/// record or the profile wrapper and manifest keys), allowed 1 MiB; 16 ×
/// (12 + 1) MiB. It is not derived from the 64 MiB member cap, so a hostile
/// archive cannot claim a 1 GiB parse; a member that needs more is refused
/// with `size`, which no valid export produces.
pub const ARCHIVE_MEMBER_PARSE_BUDGET: usize = PARSE_BUDGET_PER_CAP_BYTE * 13 * 1024 * 1024;

fn json_error(fault: json::JsonFault) -> LoadError {
    LoadError::new(match fault {
        json::JsonFault::Syntax => LoadReason::Syntax,
        json::JsonFault::Depth => LoadReason::Bounds,
        json::JsonFault::Budget => LoadReason::Size,
    })
}

/// Parses one strict JSON text within `budget` bytes of heap, for
/// the archive member codecs (with
/// [`ARCHIVE_MEMBER_PARSE_BUDGET`]).
///
/// # Errors
///
/// `syntax` for text that is not one strict JSON text, `bounds` past 128
/// levels, `size` past the budget.
pub fn parse_member(bytes: &[u8], budget: usize) -> Result<serde_json::Value, LoadError> {
    json::parse(bytes, budget).map_err(json_error)
}

/// The peak heap a strict parse of `bytes` charges, for budget checks and
/// tests.
///
/// # Errors
///
/// As [`parse_member`] without a budget.
pub fn parse_cost(bytes: &[u8]) -> Result<usize, LoadError> {
    json::parse_measured(bytes, usize::MAX)
        .map(|(_, peak)| peak)
        .map_err(json_error)
}

/// Reads a JSON store document's root under its byte cap, charging
/// its heap budget, in the load order: size, syntax (and depth `bounds`,
/// heap `size`), then `schema_version`. The decode that follows keeps
/// charging the same budget.
fn read_root(
    bytes: &[u8],
    max_bytes: usize,
    budget: &mut json::Budget,
) -> Result<fields::Fields, LoadError> {
    if bytes.len() > max_bytes {
        return Err(LoadError::new(LoadReason::Size));
    }
    let value = json::parse_charged(bytes, budget).map_err(json_error)?;
    let mut root = fields::Fields::new(value, String::new())
        .map_err(|_| LoadError::new(LoadReason::Version))?;
    match root.take(SCHEMA_VERSION) {
        Some(version) if version.as_i64() == Some(1) => Ok(root),
        _ => Err(LoadError::at(LoadReason::Version, SCHEMA_VERSION)),
    }
}

/// Starts a JSON store document's root object with `schema_version = 1`.
fn root_object<'a>() -> fields::Obj<'a> {
    let mut root = fields::Obj::new();
    root.put(SCHEMA_VERSION, fields::Node::Int(1));
    root
}
