//! Container-structure checks that the pixel decoders do not make.
//!
//! The admission rule refuses an image that does not verify and fully load.
//! Two cases the `image` decoders accept are refused here:
//!
//! - PNG: every chunk up to `IEND` is walked and its CRC checked. The `png`
//!   crate stops after the image data, so chunks after it, and a missing
//!   `IEND`, go unchecked.
//! - JPEG: a stream that ends before the decoder is done is refused
//!   ("image file is truncated"). `image` runs `zune-jpeg` in its lenient
//!   mode, which fills missing scan data instead of failing.
//!
//! Both walks are linear in the input and allocate nothing.

/// A structurally invalid container.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Malformed;

const PNG_SIGNATURE_LEN: usize = 8;
/// Largest chunk length the PNG specification allows (2³¹ − 1).
const PNG_MAX_CHUNK: u32 = 0x7fff_ffff;

/// Walks the PNG chunk sequence to `IEND`, checking every chunk type and CRC
/// before it. The `IEND` chunk itself is excluded.
pub(super) fn verify_png(bytes: &[u8]) -> Result<(), Malformed> {
    let mut position = PNG_SIGNATURE_LEN;
    loop {
        let header = bytes.get(position..position + 8).ok_or(Malformed)?;
        let (length, kind) = header.split_at(4);
        let length = u32::from_be_bytes(length.try_into().map_err(|_| Malformed)?);
        if length > PNG_MAX_CHUNK || !kind.iter().all(u8::is_ascii_alphabetic) {
            return Err(Malformed);
        }
        if kind == b"IEND" {
            return Ok(());
        }
        let data_end = position
            .checked_add(8)
            .and_then(|start| start.checked_add(usize::try_from(length).ok()?))
            .ok_or(Malformed)?;
        let checked = bytes.get(position + 4..data_end).ok_or(Malformed)?;
        let stored = bytes.get(data_end..data_end + 4).ok_or(Malformed)?;
        let stored = u32::from_be_bytes(stored.try_into().map_err(|_| Malformed)?);
        if crc32(checked) != stored {
            return Err(Malformed);
        }
        position = data_end + 4;
    }
}

/// Walks JPEG markers from `SOI` until `EOI`, skipping each segment by its
/// length and each scan's entropy-coded data up to the next marker.
pub(super) fn verify_jpeg(bytes: &[u8]) -> Result<(), Malformed> {
    // `SourceFormat::sniff` already matched `FF D8 FF`.
    let mut position = 2;
    loop {
        // Find the next marker: `FF` followed by a code that is neither
        // another fill `FF` nor a stuffed `00`. Bytes before it are the
        // extraneous data libjpeg skips with a warning.
        let marker = loop {
            let byte = *bytes.get(position).ok_or(Malformed)?;
            position += 1;
            if byte != 0xff {
                continue;
            }
            let code = *bytes.get(position).ok_or(Malformed)?;
            if code != 0xff && code != 0x00 {
                position += 1;
                break code;
            }
        };
        match marker {
            0xd9 => return Ok(()),
            // Standalone markers carry no length.
            0x01 | 0xd0..=0xd8 => {}
            _ => {
                let length = bytes.get(position..position + 2).ok_or(Malformed)?;
                let length = usize::from(u16::from_be_bytes(
                    length.try_into().map_err(|_| Malformed)?,
                ));
                if length < 2 || position + length > bytes.len() {
                    return Err(Malformed);
                }
                position += length;
                if marker == 0xda {
                    position = skip_entropy_data(bytes, position)?;
                }
            }
        }
    }
}

/// Returns the offset of the `FF` that starts the first marker after a
/// scan's entropy-coded data (restart markers belong to the scan).
fn skip_entropy_data(bytes: &[u8], mut position: usize) -> Result<usize, Malformed> {
    loop {
        let byte = *bytes.get(position).ok_or(Malformed)?;
        if byte == 0xff {
            let code = *bytes.get(position + 1).ok_or(Malformed)?;
            match code {
                0x00 | 0xd0..=0xd7 => position += 2,
                0xff => position += 1,
                _ => return Ok(position),
            }
        } else {
            position += 1;
        }
    }
}

/// CRC-32 (IEEE 802.3, reflected), as PNG chunks use.
#[expect(
    clippy::cast_possible_truncation,
    clippy::indexing_slicing,
    reason = "each lookup index is one byte, including the CRC's low byte in the tail"
)]
fn crc32(bytes: &[u8]) -> u32 {
    let (words, tail) = bytes.as_chunks::<4>();
    let mut crc = u32::MAX;
    for word in words {
        let [a, b, c, d] = (crc ^ u32::from_le_bytes(*word)).to_le_bytes();
        crc = CRC_TABLES[3][usize::from(a)]
            ^ CRC_TABLES[2][usize::from(b)]
            ^ CRC_TABLES[1][usize::from(c)]
            ^ CRC_TABLES[0][usize::from(d)];
    }
    for &byte in tail {
        crc = CRC_TABLES[0][usize::from(crc as u8 ^ byte)] ^ (crc >> 8);
    }
    !crc
}

const CRC_TABLES: [[u32; 256]; 4] = crc_tables();

#[expect(
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    reason = "const evaluation: loop bounds and byte indices stay inside the tables"
)]
const fn crc_tables() -> [[u32; 256]; 4] {
    let mut tables = [[0_u32; 256]; 4];
    let mut index: u32 = 0;
    while index < 256 {
        let mut crc = index;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 == 1 {
                0xedb8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
            bit += 1;
        }
        tables[0][index as usize] = crc;
        index += 1;
    }
    // Each successive table advances that byte's contribution by one more byte.
    let mut row = 1;
    while row < tables.len() {
        let mut index = 0;
        while index < tables[row].len() {
            let crc = tables[row - 1][index];
            tables[row][index] = tables[0][crc as u8 as usize] ^ (crc >> 8);
            index += 1;
        }
        row += 1;
    }
    tables
}

#[cfg(test)]
mod tests;
