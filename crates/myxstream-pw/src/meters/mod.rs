//! In-process meters.
//!
//! The pure parts live here and are tested with synthetic buffers: the DSP
//! ([`dsp`]), the loudness analyser ([`loudness`]), the tap description and
//! its properties ([`tap`]), the meter thread's tap table ([`table`]), the
//! per-tap runtime that the stream callback drives ([`runtime`]), and the
//! hooks the engine uses to decide which taps run and what it publishes
//! ([`watch_set`], [`select`]), the engine-facing [`plane`] and the meter
//! thread's loop ([`thread`]). The `PipeWire` stream binding is a thin
//! adapter in `crate::binding::meters`.

pub(crate) mod dsp;
pub(crate) mod loudness;
pub(crate) mod plane;
pub(crate) mod runtime;
pub(crate) mod select;
pub(crate) mod table;
pub(crate) mod tap;
pub(crate) mod thread;
pub(crate) mod watch_set;
