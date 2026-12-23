//! audiod's only domain ↔ DTO boundary.
//!
//! - [`entity`]: the mixer model (`myxstream-mixer`) to the reply
//!   DTOs (`Channel`, `Mix`, `Route`, `Effect`, `MixerState`).
//! - [`request`]: request DTOs to domain values, applying the request
//!   defaults (the defaults the DTOs leave to the
//!   daemon, `myxstream-ipc` `dto::audio` module docs).
//! - [`observed`]: the ingest rules for `PipeWire`-sourced text
//!   (`NodeName`, `ObservedText`, `Stream.app`), the device, source and
//!   stream rows, latency reports, and which desired outputs can be
//!   attached (a `Text(4096)` desired output becomes a 256-byte `NodeName`).
//! - [`state`]: settings, profile summaries and store vocabulary.
//! - [`control`]: the control-surface rows.
//! - [`budget`]: the wire budgets and
//!   their load and restore outcomes.
//! - [`errors`]: [`crate::error::AudioError`] to its fixed wire row.
//!
//! Domain → DTO conversions are fallible only for values the domain should
//! never hold (a [`ConversionError`] is a defect: the codecs and the DTOs
//! share their bounds). Request conversions are total: admission has
//! already decoded every request member into its bounded type.

pub(crate) mod budget;
pub(crate) mod control;
pub(crate) mod entity;
mod errors;
pub(crate) mod observed;
pub(crate) mod request;
pub(crate) mod state;

#[cfg(test)]
mod tests;

/// The kind of value a domain → DTO conversion failed in (for logs: kind,
/// index and member name, never contents).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Item {
    /// An Input Channel (or one of its effects).
    Channel,
    /// An Output Channel.
    Mix,
    /// A Mix Channel (route) or its ducking record.
    Route,
}

/// A domain value outside its wire type: a defect, because the domain
/// enforces the same bounds. `field` is the wire member name.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("{item:?} {index}: `{field}` is outside its wire type")]
pub(crate) struct ConversionError {
    /// The kind of entity.
    pub(crate) item: Item,
    /// Its index in display (or file) order.
    pub(crate) index: usize,
    /// The wire member whose value did not convert.
    pub(crate) field: &'static str,
}

/// The wire member of a single entity that did not convert; the caller
/// that knows the entity's position turns it into a [`ConversionError`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct FieldError(pub(crate) &'static str);

impl FieldError {
    /// This failure, located at `index` among the `item`s.
    pub(crate) const fn at(self, item: Item, index: usize) -> ConversionError {
        ConversionError {
            item,
            index,
            field: self.0,
        }
    }
}

/// `value`, or the member name that failed.
fn member<T, E>(value: Result<T, E>, field: &'static str) -> Result<T, FieldError> {
    value.map_err(|_| FieldError(field))
}

/// `value`, or the member name that failed.
fn present<T>(value: Option<T>, field: &'static str) -> Result<T, FieldError> {
    value.ok_or(FieldError(field))
}
