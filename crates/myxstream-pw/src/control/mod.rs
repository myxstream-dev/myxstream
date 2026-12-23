//! The `PipeWire` control thread.
//!
//! One named non-runtime thread owns a `MainLoop`, the registry mirror and
//! the pending-wait table. Its logic is pure ([`state::ControlState`] fed by
//! [`event::GraphEvent`]s, driven by [`driver::drive`] over a [`driver::Graph`]);
//! only `crate::binding` touches the `pipewire` crate.

pub(crate) mod driver;
pub(crate) mod event;
pub(crate) mod handle;
pub(crate) mod mirror;
pub(crate) mod request;
pub(crate) mod state;

#[cfg(test)]
pub(crate) mod tests;
