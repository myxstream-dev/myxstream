//! Pure mixer state, graph rendering, profiles, and backend contracts.

mod error;
pub mod spa;

pub mod backend;
pub mod codec;
pub mod effect_graph;
pub mod gain;
pub mod model;
pub mod profiles;
pub mod transition;

pub use error::Error;

#[cfg(test)]
mod test_strategy;
