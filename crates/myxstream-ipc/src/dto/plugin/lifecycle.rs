//! Plugin state labels in the deck diagnostics response.

use serde::{Deserialize, Serialize};

/// `LifecycleState`: the in-memory status.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleState {
    /// Not running and not enabled.
    Disabled,
    /// Starting.
    Starting,
    /// Running (enabled).
    Running,
    /// Stopping.
    Stopping,
    /// Failed; `failure` names why.
    Failed,
}
