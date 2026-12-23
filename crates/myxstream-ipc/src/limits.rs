//! Frame and structural limits of the wire.
//!
//! Every limit the codec enforces is named here; no other module repeats a
//! limit number.

const KIB: usize = 1_024;
const MIB: usize = 1_024 * KIB;

/// A maximum frame size in bytes, **including** the terminating `\n`.
///
/// The same type bounds a channel's `maxFrameBytes` (replies and
/// notifications), its `maxRequestBytes` (requests) and the tighter
/// per-class notification caps, because all are measured the
/// same way and share one boundary rule.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct FrameLimit(usize);

impl FrameLimit {
    /// audiod's `maxFrameBytes`: 4 MiB.
    pub const AUDIOD: Self = Self(4 * MIB);
    /// deckd's `maxFrameBytes`: 16 MiB.
    pub const DECKD: Self = Self(16 * MIB);
    /// The inspector helper channel's `maxFrameBytes`: 2 MiB.
    pub const INSPECTOR_HELPER: Self = Self(2 * MIB);
    /// audiod's `maxRequestBytes`: 1 MiB.
    pub const AUDIOD_REQUEST: Self = Self(MIB);
    /// deckd's `maxRequestBytes`: 2 MiB.
    pub const DECKD_REQUEST: Self = Self(2 * MIB);
    /// The inspector helper channel's `maxRequestBytes`: 2 MiB.
    pub const INSPECTOR_HELPER_REQUEST: Self = Self(2 * MIB);
    /// A structural notification frame: 64 KiB.
    pub const STRUCTURAL_NOTIFICATION: Self = Self(64 * KIB);
    /// An owned-connection notification frame: 2 MiB.
    pub const OWNED_CONNECTION_NOTIFICATION: Self = Self(2 * MIB);
    /// An audiod realtime notification frame: 64 KiB.
    pub const REALTIME_NOTIFICATION: Self = Self(64 * KIB);
    /// A deckd `deck.device.frames` notification frame: 96 KiB.
    pub const DECKD_REALTIME_NOTIFICATION: Self = Self(96 * KIB);

    /// Builds a limit of `bytes`, which must leave room for at least one
    /// content byte before the `\n`.
    #[must_use]
    pub const fn new(bytes: usize) -> Option<Self> {
        if bytes >= 2 { Some(Self(bytes)) } else { None }
    }

    /// The limit in bytes, including the `\n`.
    #[must_use]
    pub const fn get(self) -> usize {
        self.0
    }
}

/// A product channel with its own frame limit.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Channel {
    /// Audio RPC on `R/myxstream-audio.sock`, including the deckd peer.
    Audiod,
    /// Deck RPC on `R/myxstream-deck.sock`.
    Deckd,
    /// The GUI ↔ inspector helper `socketpair`.
    InspectorHelper,
}

impl Channel {
    /// The channel's `maxFrameBytes`: the limit of replies and
    /// notifications, enforced by the sender and by the client's reader.
    #[must_use]
    pub const fn max_frame_bytes(self) -> FrameLimit {
        match self {
            Self::Audiod => FrameLimit::AUDIOD,
            Self::Deckd => FrameLimit::DECKD,
            Self::InspectorHelper => FrameLimit::INSPECTOR_HELPER,
        }
    }

    /// The channel's `maxRequestBytes`: the limit of client→daemon frames,
    /// enforced by the server's reader and refused locally by the
    /// client before sending.
    #[must_use]
    pub const fn max_request_bytes(self) -> FrameLimit {
        match self {
            Self::Audiod => FrameLimit::AUDIOD_REQUEST,
            Self::Deckd => FrameLimit::DECKD_REQUEST,
            Self::InspectorHelper => FrameLimit::INSPECTOR_HELPER_REQUEST,
        }
    }
}

/// Request frames up to this many bytes (including `\n`) parse without the
/// daemon's single large-parse permit. With
/// [`crate::codec::PARSE_BYTES_PER_INPUT_BYTE`] = 48 this bounds a free parse
/// at 768 KiB of heap.
pub const FREE_PARSE_BYTES: usize = 16 * KIB;

/// Largest wire integer magnitude, `2^53 − 1`.
pub(crate) const MAX_SAFE_INTEGER: u64 = myxstream_core::limits::MAX_SAFE_BINARY64_INTEGER;
/// [`MAX_SAFE_INTEGER`] as a signed bound.
pub(crate) const MAX_SAFE_INTEGER_I64: i64 = (1_i64 << 53) - 1;
/// Maximum container nesting of any frame.
/// The top-level object is nesting level 1.
pub(crate) const MAX_NESTING: usize = 128;
/// Maximum UTF-8 length of a method name.
pub(crate) const MAX_METHOD_BYTES: usize = 128;
/// Maximum characters of a string request id.
pub(crate) const MAX_REQUEST_ID_CHARS: usize = 64;
/// Maximum UTF-8 length of a `JsonPointer`.
pub(crate) const MAX_JSON_POINTER_BYTES: usize = 1_024;
/// Maximum UTF-8 length of a `ClientPath` and of a `StoreStatus.path`.
pub(crate) const MAX_PATH_BYTES: usize = 4_096;
/// Maximum decoded bytes of one inline binary member.
pub(crate) const MAX_INLINE_BINARY_MEMBER_BYTES: usize = 256 * KIB;
/// Maximum PNG side of a `DataUri`.
pub(crate) const MAX_DATA_URI_SIDE: u32 = myxstream_core::limits::MAX_DIMENSION;
/// Maximum PNG pixel count of a `DataUri`.
pub(crate) const MAX_DATA_URI_PIXELS: u64 = myxstream_core::limits::MAX_DECODED_PIXELS;
