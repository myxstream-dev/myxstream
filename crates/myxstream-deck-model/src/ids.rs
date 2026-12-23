//! Generated ids (`Id`): every id deckd generates (profile, page,
//! control, rule and every other) is **exactly 32 characters**, which the
//! stored-control measure relies on.
//!
//! An id is 16 lowercase hex digits of a per-process session value followed
//! by 16 of a counter, so ids from one [`IdAllocator`](crate::ids::IdAllocator) are unique by
//! construction, and ids from two allocators differ unless their 64-bit
//! session values collide. This crate does no I/O: deckd reads the session
//! value from the OS random source once per process.

use myxstream_core::values::Id;

use crate::Error;
use crate::authoring::IdGenerator;

/// The length of every generated id.
pub const GENERATED_ID_CHARS: usize = 32;

/// Whether `id` has the generated width, as a `.myxbackup` restore requires
/// of every profile and page id (the `backup_configuration` check).
#[must_use]
pub fn has_generated_width(id: &Id) -> bool {
    id.as_str().len() == GENERATED_ID_CHARS
}

/// Allocates 32-character ids for one deckd process.
///
/// **Seeding**: deckd fills `session` once per
/// process from the OS random source (`rustix::rand::getrandom`), and fails
/// closed if that call fails: never from the clock, a counter, a constant or
/// zero. Two processes then share a session value with probability 2^-64,
/// and only then can their ids collide. deckd's tests check that two
/// allocators get different sessions.
///
/// **Not for credentials.** The ids are sequential within a session and
/// publicly visible in stored layouts. They identify records; they must
/// never mint a secret (Property Inspector session ids, plugin registration
/// tokens), which needs full-entropy randomness of its own.
#[derive(Debug)]
pub struct IdAllocator {
    session: u64,
    next: u64,
}

impl IdAllocator {
    /// An allocator for a session; `session` must be fresh OS randomness
    /// (see the type documentation).
    #[must_use]
    pub fn new(session: [u8; 8]) -> Self {
        Self {
            session: u64::from_be_bytes(session),
            next: 0,
        }
    }

    /// The next id.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] after 2^64 ids (unreachable in practice).
    pub fn allocate(&mut self) -> Result<Id, Error> {
        let counter = self.next;
        self.next = counter
            .checked_add(1)
            .ok_or(Error::Invalid("id space exhausted"))?;
        Id::new(format!("{:016x}{counter:016x}", self.session))
            .map_err(|_| Error::Invalid("generated id is not an Id"))
    }
}

impl IdGenerator for IdAllocator {
    fn next_id(&mut self) -> Result<String, Error> {
        self.allocate().map(|id| id.as_str().to_owned())
    }
}

#[cfg(test)]
mod tests;
