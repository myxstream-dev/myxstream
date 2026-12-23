//! Opaque context, inspector-session and staging ids.
//! Plugin registration uses `launch::registration_value`.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest as _, Sha256};

/// Random bytes per token.
const TOKEN_BYTES: usize = 32;

/// What a token names.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TokenKind {
    /// A Property Inspector session id.
    Inspector,
    /// A private staging-directory name.
    Nonce,
}

impl TokenKind {
    const fn prefix(self) -> &'static str {
        match self {
            Self::Inspector => "pi",
            Self::Nonce => "n",
        }
    }
}

/// `getrandom(2)` failed; no token is issued (fail closed).
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("the system random source is unavailable")]
pub struct EntropyUnavailable;

/// Mints one token of `kind`.
///
/// # Errors
///
/// [`EntropyUnavailable`].
pub(crate) fn mint(kind: TokenKind) -> Result<String, EntropyUnavailable> {
    let mut bytes = [0_u8; TOKEN_BYTES];
    fill(&mut bytes)?;
    Ok(format!(
        "{}_{}",
        kind.prefix(),
        URL_SAFE_NO_PAD.encode(bytes)
    ))
}

/// The per-control HMAC-SHA-256. Length framing keeps the device,
/// profile, control, package and action fields distinct. The key is 32 bytes.
pub(crate) fn context(key: &[u8; TOKEN_BYTES], identity: [&str; 5]) -> String {
    let mut inner_pad = [0x36; 64];
    let mut outer_pad = [0x5c; 64];
    for ((inner, outer), byte) in inner_pad.iter_mut().zip(&mut outer_pad).zip(key) {
        *inner ^= byte;
        *outer ^= byte;
    }
    let mut inner = Sha256::new();
    inner.update(inner_pad);
    inner.update(b"myxstream-sdk-context-v1");
    for field in identity {
        inner.update(u64::try_from(field.len()).unwrap_or(u64::MAX).to_be_bytes());
        inner.update(field.as_bytes());
    }
    let mut outer = Sha256::new();
    outer.update(outer_pad);
    outer.update(inner.finalize());
    format!("ctx_{}", URL_SAFE_NO_PAD.encode(outer.finalize()))
}

/// Mints a private staging-directory name.
///
/// # Errors
///
/// [`EntropyUnavailable`].
pub fn nonce() -> Result<String, EntropyUnavailable> {
    mint(TokenKind::Nonce)
}

/// Fills `buffer` from `getrandom(2)`, retrying `EINTR` and short reads.
pub(crate) fn fill(buffer: &mut [u8]) -> Result<(), EntropyUnavailable> {
    let mut filled = 0;
    while filled < buffer.len() {
        let rest = buffer.get_mut(filled..).ok_or(EntropyUnavailable)?;
        match rustix::rand::getrandom(rest, rustix::rand::GetRandomFlags::empty()) {
            Ok(0) => return Err(EntropyUnavailable),
            Ok(read) => filled = filled.saturating_add(read),
            Err(rustix::io::Errno::INTR) => {}
            Err(_) => return Err(EntropyUnavailable),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
