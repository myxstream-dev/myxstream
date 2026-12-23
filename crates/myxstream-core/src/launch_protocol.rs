//! Pure state for the launch-shim proof protocol.

/// The record emitted when the launch shim starts processing a request.
pub const REACHED_RECORD: &[u8] = b"R\n";
const MAX_PROOF_BYTES: usize = 64;

/// Successful states admitted by the launch-proof reader.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LaunchProof {
    /// The shim reported arrival and its proof descriptor closed on exec.
    Executed,
    /// The shim reported arrival, but the launcher retained the descriptor.
    ReachedTimedOut,
}

/// Launch-proof refusals visible to the process boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LaunchProofFailure {
    /// The proof records were malformed or reported a launch failure.
    Protocol,
    /// The shim never reported arrival before the deadline.
    UnreachedTimeout,
}

/// Bounded state machine shared by synchronous and asynchronous pipe readers.
#[derive(Debug, Default)]
pub struct LaunchProofReader {
    proof: Vec<u8>,
}

impl LaunchProofReader {
    /// Adds one pipe-read chunk, refusing an overlong proof.
    ///
    /// # Errors
    ///
    /// Returns [`LaunchProofFailure::Protocol`] when the bounded proof would
    /// exceed 64 bytes.
    pub fn push(&mut self, bytes: &[u8]) -> Result<(), LaunchProofFailure> {
        if self.proof.len().saturating_add(bytes.len()) > MAX_PROOF_BYTES {
            return Err(LaunchProofFailure::Protocol);
        }
        self.proof.extend_from_slice(bytes);
        Ok(())
    }

    /// Classifies proof EOF.
    ///
    /// # Errors
    ///
    /// Returns [`LaunchProofFailure::Protocol`] unless the complete proof is
    /// exactly the shim's reached record.
    pub fn finish(&self) -> Result<LaunchProof, LaunchProofFailure> {
        if self.proof == REACHED_RECORD {
            Ok(LaunchProof::Executed)
        } else {
            Err(LaunchProofFailure::Protocol)
        }
    }

    /// Classifies a read deadline.
    ///
    /// # Errors
    ///
    /// Returns [`LaunchProofFailure::UnreachedTimeout`] when the proof does
    /// not begin with the shim's reached marker.
    pub fn timed_out(&self) -> Result<LaunchProof, LaunchProofFailure> {
        if self.proof.first() == Some(&b'R') {
            Ok(LaunchProof::ReachedTimedOut)
        } else {
            Err(LaunchProofFailure::UnreachedTimeout)
        }
    }
}
