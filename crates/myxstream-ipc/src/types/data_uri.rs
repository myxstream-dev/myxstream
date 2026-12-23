//! `DataUri(bytes, side)`.
//!
//! Base64 is implemented here because the approved `base64` crate is
//! confined to `myxstream-plugins`.

use std::fmt;

use serde::de::{Error, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::ValueError;
use crate::codec::reject;
use crate::error::Reason;
use crate::limits::{MAX_DATA_URI_PIXELS, MAX_DATA_URI_SIDE, MAX_INLINE_BINARY_MEMBER_BYTES};

const PREFIX: &str = "data:image/png;base64,";
const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
const IHDR_LENGTH: [u8; 4] = [0, 0, 0, 13];

/// An inline PNG: `data:image/png;base64,` + RFC 4648 base64 (standard
/// alphabet, padded, no whitespace, canonical), decoding to 1…`MAX_BYTES`
/// bytes that start with the PNG signature and an `IHDR` chunk whose width
/// and height are 1…`MAX_SIDE` with at most 8 000 000 pixels. All of this is
/// checked before any pixel is decoded.
#[derive(Clone, Eq, PartialEq)]
pub struct DataUri<const MAX_BYTES: usize, const MAX_SIDE: u32> {
    png: Vec<u8>,
    width: u32,
    height: u32,
}

impl<const MAX_BYTES: usize, const MAX_SIDE: u32> DataUri<MAX_BYTES, MAX_SIDE> {
    const BOUNDS: () = assert!(
        1 <= MAX_BYTES
            && MAX_BYTES <= MAX_INLINE_BINARY_MEMBER_BYTES
            && 1 <= MAX_SIDE
            && MAX_SIDE <= MAX_DATA_URI_SIDE,
        "DataUri bounds must be within 256 KiB and 4096 px"
    );

    /// Wraps PNG bytes a daemon produced.
    ///
    /// # Errors
    ///
    /// Returns `too_short`, `too_long`, `bad_format` or `out_of_range`.
    pub fn from_png(png: Vec<u8>) -> Result<Self, ValueError> {
        let () = Self::BOUNDS;
        if png.is_empty() {
            return Err(ValueError::new(Reason::TooShort));
        }
        if png.len() > MAX_BYTES {
            return Err(ValueError::new(Reason::TooLong));
        }
        let (width, height) = png_dimensions(&png).ok_or(ValueError::new(Reason::BadFormat))?;
        let pixels = u64::from(width).saturating_mul(u64::from(height));
        if !(1..=MAX_SIDE).contains(&width)
            || !(1..=MAX_SIDE).contains(&height)
            || pixels > MAX_DATA_URI_PIXELS
        {
            return Err(ValueError::new(Reason::OutOfRange));
        }
        Ok(Self { png, width, height })
    }

    /// Parses the wire text.
    ///
    /// # Errors
    ///
    /// Returns `bad_format`, `too_short`, `too_long` or `out_of_range`.
    pub fn parse(text: &str) -> Result<Self, ValueError> {
        let encoded = text
            .strip_prefix(PREFIX)
            .ok_or(ValueError::new(Reason::BadFormat))?;
        let max_encoded = MAX_BYTES.div_ceil(3).saturating_mul(4);
        if encoded.len() > max_encoded {
            return Err(ValueError::new(Reason::TooLong));
        }
        let png = decode_base64(encoded.as_bytes()).ok_or(ValueError::new(Reason::BadFormat))?;
        Self::from_png(png)
    }

    /// The PNG bytes.
    #[must_use]
    pub fn png(&self) -> &[u8] {
        &self.png
    }

    /// The `IHDR` width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// The `IHDR` height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// The wire text.
    #[must_use]
    pub fn to_wire(&self) -> String {
        let mut text = String::with_capacity(
            PREFIX
                .len()
                .saturating_add(self.png.len().div_ceil(3).saturating_mul(4)),
        );
        text.push_str(PREFIX);
        encode_base64(&self.png, &mut text);
        text
    }
}

impl<const MAX_BYTES: usize, const MAX_SIDE: u32> fmt::Debug for DataUri<MAX_BYTES, MAX_SIDE> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DataUri")
            .field("bytes", &self.png.len())
            .field("width", &self.width)
            .field("height", &self.height)
            .finish()
    }
}

impl<const MAX_BYTES: usize, const MAX_SIDE: u32> Serialize for DataUri<MAX_BYTES, MAX_SIDE> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_wire())
    }
}

impl<'de, const MAX_BYTES: usize, const MAX_SIDE: u32> Deserialize<'de>
    for DataUri<MAX_BYTES, MAX_SIDE>
{
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_str(DataUriVisitor::<MAX_BYTES, MAX_SIDE>)
    }
}

struct DataUriVisitor<const MAX_BYTES: usize, const MAX_SIDE: u32>;

impl<const MAX_BYTES: usize, const MAX_SIDE: u32> Visitor<'_>
    for DataUriVisitor<MAX_BYTES, MAX_SIDE>
{
    type Value = DataUri<MAX_BYTES, MAX_SIDE>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a string")
    }

    fn visit_str<E: Error>(self, text: &str) -> Result<Self::Value, E> {
        DataUri::parse(text).map_err(|error| reject(error.reason()))
    }
}

fn png_dimensions(png: &[u8]) -> Option<(u32, u32)> {
    let header = png.get(..24)?;
    let (signature, chunk) = header.split_at_checked(8)?;
    let (length, chunk) = chunk.split_at_checked(4)?;
    let (kind, size) = chunk.split_at_checked(4)?;
    let (width, height) = size.split_at_checked(4)?;
    if signature != PNG_SIGNATURE || length != IHDR_LENGTH || kind != b"IHDR" {
        return None;
    }
    Some((
        u32::from_be_bytes(width.try_into().ok()?),
        u32::from_be_bytes(height.try_into().ok()?),
    ))
}

fn sextet(character: u8) -> Option<u8> {
    match character {
        b'A'..=b'Z' => Some(character - b'A'),
        b'a'..=b'z' => Some(character - b'a' + 26),
        b'0'..=b'9' => Some(character - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn sextet_char(value: u8) -> char {
    char::from(match value & 0x3F {
        value @ 0..=25 => b'A' + value,
        value @ 26..=51 => b'a' + (value - 26),
        value @ 52..=61 => b'0' + (value - 52),
        62 => b'+',
        _ => b'/',
    })
}

/// Strict RFC 4648 §4 decoding: padded, no whitespace, zero padding bits.
fn decode_base64(text: &[u8]) -> Option<Vec<u8>> {
    let (quads, remainder) = text.as_chunks::<4>();
    if !remainder.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(quads.len().saturating_mul(3));
    let last = quads.len().checked_sub(1);
    for (index, &[first, second, third, fourth]) in quads.iter().enumerate() {
        let (a, b) = (sextet(first)?, sextet(second)?);
        let final_quad = Some(index) == last;
        match (third, fourth) {
            (b'=', b'=') if final_quad => {
                if b & 0x0F != 0 {
                    return None;
                }
                out.push(a << 2 | b >> 4);
            }
            (_, b'=') if final_quad => {
                let c = sextet(third)?;
                if c & 0x03 != 0 {
                    return None;
                }
                out.extend_from_slice(&[a << 2 | b >> 4, b << 4 | c >> 2]);
            }
            _ => {
                let (c, d) = (sextet(third)?, sextet(fourth)?);
                out.extend_from_slice(&[a << 2 | b >> 4, b << 4 | c >> 2, c << 6 | d]);
            }
        }
    }
    Some(out)
}

pub(super) fn encode_base64(bytes: &[u8], out: &mut String) {
    for chunk in bytes.chunks(3) {
        match *chunk {
            [a, b, c] => {
                out.push(sextet_char(a >> 2));
                out.push(sextet_char(a << 4 | b >> 4));
                out.push(sextet_char(b << 2 | c >> 6));
                out.push(sextet_char(c));
            }
            [a, b] => {
                out.push(sextet_char(a >> 2));
                out.push(sextet_char(a << 4 | b >> 4));
                out.push(sextet_char(b << 2));
                out.push('=');
            }
            [a] => {
                out.push(sextet_char(a >> 2));
                out.push(sextet_char(a << 4));
                out.push_str("==");
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;
