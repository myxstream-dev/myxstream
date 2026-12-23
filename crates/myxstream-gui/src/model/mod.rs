//! Typed mirrors of the daemons' snapshots: the only
//! daemon state the GUI holds. View models ([`crate::vm`]) project from
//! them; the application applies the link events to them in order.

pub mod audio;
pub mod deck;
pub mod plugin;

#[cfg(test)]
mod tests;
