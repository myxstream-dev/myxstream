//! `HttpUrl`.

use super::{ValueError, string_wire_type};
use crate::error::Reason;

/// Maximum scalar values of an `HttpUrl` (`Text(2048)`).
const MAX_URL_CHARS: usize = 2_048;
/// Maximum bytes of the host.
const MAX_HOST_BYTES: usize = 255;

/// An absolute `http` or `https` URL (shape only; host policy is
/// not applied here): lowercase scheme, a non-empty ASCII host of at
/// most 255 bytes (an IDN travels as punycode), an optional port `0…65535`,
/// no userinfo, no whitespace, control characters or `\`.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct HttpUrl(String);

impl HttpUrl {
    /// The URL, if it has the admitted shape.
    ///
    /// # Errors
    ///
    /// Returns `too_long` or `bad_format`.
    pub fn new(url: impl Into<String>) -> Result<Self, ValueError> {
        let url = url.into();
        if url.chars().nth(MAX_URL_CHARS).is_some() {
            return Err(ValueError::new(Reason::TooLong));
        }
        if is_well_formed(&url) {
            Ok(Self(url))
        } else {
            Err(ValueError::new(Reason::BadFormat))
        }
    }

    /// The URL.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

string_wire_type!(HttpUrl);

fn is_well_formed(url: &str) -> bool {
    if url
        .chars()
        .any(|character| character.is_whitespace() || character.is_control() || character == '\\')
    {
        return false;
    }
    let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return false;
    }
    let (host, port) = if let Some(literal) = authority.strip_prefix('[') {
        let Some((address, tail)) = literal.split_once(']') else {
            return false;
        };
        let address_ok = !address.is_empty()
            && address
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || matches!(byte, b':' | b'.'));
        if !address_ok {
            return false;
        }
        match tail.strip_prefix(':') {
            Some(port) => (address, Some(port)),
            None if tail.is_empty() => (address, None),
            None => return false,
        }
    } else {
        let (host, port) = match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        };
        let host_ok = host.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'-' | b'.'
                        | b'_'
                        | b'~'
                        | b'%'
                        | b'!'
                        | b'$'
                        | b'&'
                        | b'\''
                        | b'('
                        | b')'
                        | b'*'
                        | b'+'
                        | b','
                        | b';'
                        | b'='
                )
        });
        if !host_ok {
            return false;
        }
        (host, port)
    };
    let host_ok = !host.is_empty() && host.len() <= MAX_HOST_BYTES;
    let port_ok = port.is_none_or(|port| {
        (1..=5).contains(&port.len())
            && port.bytes().all(|byte| byte.is_ascii_digit())
            && port.parse::<u16>().is_ok()
    });
    host_ok && port_ok
}
