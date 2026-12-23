//! Numeric limits of the plugin protocol ingress and egress.

use std::time::Duration;

const KIB: usize = 1_024;
const MIB: usize = 1_024 * KIB;

/// Largest inbound text message admitted (8 MiB).
/// A larger message is drained and dropped, never fatal.
pub(crate) const MAX_MESSAGE_BYTES: usize = 8 * MIB;

/// The SDK WebSocket uses the same ceiling in both directions.
pub(crate) const MAX_OUTBOUND_MESSAGE_BYTES: usize = MAX_MESSAGE_BYTES;

/// Largest image data URI (`setImage`, a `setFeedback` pixmap) in bytes
/// (8 MiB).
pub(crate) const MAX_IMAGE_DATA_URI_BYTES: usize = 8 * MIB;

/// The tungstenite-scale hard cap: a frame or message declaring more than
/// this ends the session, as a conforming server also would.
pub(crate) const HARD_CAP_BYTES: u64 = 64 * MIB as u64;

/// JSON nesting levels per message, counted so that the root value
/// is level 1 and every value inside, scalar or container, is one level
/// deeper than its container.
pub(crate) const MAX_JSON_DEPTH: usize = 32;

/// Objects plus arrays per message.
pub(crate) const MAX_JSON_CONTAINERS: usize = 2_048;

/// Characters (Unicode scalar values) per string or member name,
/// except string values that are data URIs, which are bounded by
/// [`MAX_IMAGE_DATA_URI_BYTES`] instead.
pub(crate) const MAX_JSON_STRING_CHARS: usize = 32 * KIB;

/// Registration window for a normal dormant spawn
/// (60 s).
pub(crate) const REGISTRATION_WINDOW: Duration = Duration::from_secs(60);

/// Largest WebSocket opening handshake.
pub(crate) const MAX_HANDSHAKE_BYTES: usize = 16 * KIB;

/// Largest control-frame payload (RFC 6455 §5.5).
pub(crate) const MAX_CONTROL_PAYLOAD_BYTES: usize = 125;

/// The close code the host sends when it ends a session.
pub(crate) const HOST_CLOSE_CODE: u16 = 1_000;

/// `setTitle` title characters.
pub(crate) const MAX_TITLE_CHARS: usize = 4_096;

/// `setTriggerDescription` value characters.
pub(crate) const MAX_TRIGGER_DESCRIPTION_CHARS: usize = 1_024;

/// `setFeedbackLayout` layout reference characters.
pub(crate) const MAX_LAYOUT_REF_CHARS: usize = 512;

/// `logMessage` message characters.
pub(crate) const MAX_LOG_MESSAGE_CHARS: usize = 4_096;

/// A request `id` that is echoed (`getResources`).
pub(crate) const MAX_REQUEST_ID_CHARS: usize = 128;

/// A `switchToProfile` profile name.
pub(crate) const MAX_PROFILE_NAME_CHARS: usize = 255;

/// Retired contexts a session remembers, so a late frame for one of them is
/// reported as `stale-context` rather than `foreign-context`.
pub(crate) const RETIRED_CONTEXT_MEMORY: usize = 256;
