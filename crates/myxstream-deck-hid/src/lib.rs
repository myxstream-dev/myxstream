//! Stream Deck HID adapter: discovery, per-model framing, the open sequence,
//! reader threads, the writer/discovery thread and input decode.
//!
//! Threads: one writer/discovery thread
//! ([`HidService`]) and one reader thread per open deck, each on its own
//! handle. They are bridged to the async engine by [`HidSubmitter`] (submit)
//! and a non-blocking [`HidEventSink`] (a latest-value device set, plus
//! droppable results and input). No tokio type is
//! used here.
//!
//! The OS-facing transport is a seam ([`HidTransport`]); only deckd's
//! product `main` constructs [`HidapiTransport`]. Tests and
//! harness builds use the recording fake in [`fake`].

mod blank;
mod framing;
mod hidapi_transport;
mod input;
mod model;
mod queue;
mod reader;
mod transport;
mod worker;

#[cfg(any(test, feature = "dev-harness"))]
pub mod fake;

#[cfg(test)]
mod tests;

pub use framing::TouchRegion;
pub use hidapi_transport::{HidapiDevice, HidapiTransport};
pub use input::{InputEvent, TouchKind};
pub use model::{
    ELGATO_VENDOR_ID, ImageEncoding, ImageSpec, JpegChroma, ModelClass, class_for_product,
};
pub use queue::WriteClass;
pub use transport::{DevicePath, HidDevice, HidDeviceInfo, HidTransport, TransportError};
pub use worker::{
    BackendProblem, BackendState, BackendStatus, DeckInfo, DeviceSet, HidConfig, HidCounters,
    HidEvent, HidEventSink, HidService, HidSnapshot, HidSubmitter, Operation, Region, Serial,
    SubmitError, Submitted, WriteResult,
};
