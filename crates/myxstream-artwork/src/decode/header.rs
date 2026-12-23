//! Header inspection before any decoder is built: the declared size of every
//! image the decoder could allocate for, and the animation frame count.
//!
//! The decoders are not trusted to compare sizes before they allocate:
//! `image-webp` 0.2.4 decodes a `VP8 ` frame at its own size and compares it
//! with the `VP8X` canvas only afterwards, and the
//! `png`/`zune-jpeg` decoders reject a zero side as malformed rather than as
//! a size. Reading the sizes here makes every size refusal
//! `image_dimensions` and bounds every pixel buffer by the product limit.
//!
//! Every function is linear in the input and allocates nothing: chunk lists
//! are walked lazily, never collected.

use crate::raster::dimensions_allowed;

/// Why a header was refused before decoding.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Refusal {
    /// A declared size is zero, over the limit, or (WebP) disagrees with
    /// the canvas it must fill.
    Dimensions,
    /// The container cannot be read far enough to find its sizes.
    Malformed,
}

/// Declared sizes and frame count of a container.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Header {
    pub(super) pixels: u64,
    /// Frames in the animation, or 1 for a still image: only exactly one
    /// frame is a still image.
    pub(super) frames: u64,
    /// PNG only: an `iCCP` chunk precedes the image data.
    pub(super) has_icc_profile: bool,
}

fn size(width: u32, height: u32) -> Result<(), Refusal> {
    if dimensions_allowed(width, height) {
        Ok(())
    } else {
        Err(Refusal::Dimensions)
    }
}

fn u24_le(bytes: &[u8], at: usize) -> Option<u32> {
    let [low, middle, high] = *bytes.get(at..at + 3)?.first_chunk::<3>()?;
    Some(u32::from_le_bytes([low, middle, high, 0]))
}

fn u32_be(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        *bytes.get(at..at + 4)?.first_chunk::<4>()?,
    ))
}

fn u16_be(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        *bytes.get(at..at + 2)?.first_chunk::<2>()?,
    ))
}

/// Largest accepted APNG frame count. Zero or any larger count gives a still image.
const PNG_MAX_HONOURED_FRAMES: u32 = 1 << 31;

/// Reads the size from the initial `IHDR` and the frame count from `acTL`.
/// If no `fcTL` precedes the first `IDAT`, count the separate default
/// image as one additional frame. A repeated `acTL` gives a still image.
pub(super) fn png(bytes: &[u8]) -> Result<Header, Refusal> {
    if bytes.get(12..16) != Some(b"IHDR") {
        return Err(Refusal::Malformed);
    }
    let width = u32_be(bytes, 16).ok_or(Refusal::Malformed)?;
    let height = u32_be(bytes, 20).ok_or(Refusal::Malformed)?;
    size(width, height)?;
    let mut animation_frames: Option<u32> = None;
    let mut frame_control_first = false;
    let mut has_icc_profile = false;
    let mut position = 8;
    while let (Some(length), Some(kind)) = (
        u32_be(bytes, position),
        bytes.get(position + 4..position + 8),
    ) {
        if kind == b"IDAT" {
            break;
        }
        has_icc_profile |= kind == b"iCCP";
        frame_control_first |= kind == b"fcTL";
        if kind == b"acTL" {
            animation_frames = if animation_frames.is_some() {
                None
            } else {
                u32_be(bytes, position + 8)
                    .filter(|count| (1..=PNG_MAX_HONOURED_FRAMES).contains(count))
            };
        }
        let Some(next) = usize::try_from(length)
            .ok()
            .and_then(|length| position.checked_add(12)?.checked_add(length))
        else {
            break;
        };
        position = next;
    }
    let frames = animation_frames.map_or(1, |count| {
        u64::from(count) + u64::from(!frame_control_first)
    });
    Ok(Header {
        pixels: u64::from(width) * u64::from(height),
        frames,
        has_icc_profile,
    })
}

/// JPEG: the size in the first start-of-frame segment.
pub(super) fn jpeg(bytes: &[u8]) -> Result<Header, Refusal> {
    let mut position = 2;
    loop {
        // Skip to the next marker byte pair, as the decoder does.
        while bytes.get(position) != Some(&0xff) {
            if position >= bytes.len() {
                return Err(Refusal::Malformed);
            }
            position += 1;
        }
        let marker = *bytes.get(position + 1).ok_or(Refusal::Malformed)?;
        position += 2;
        match marker {
            0xff | 0x00 => position -= 1,
            0x01 | 0xd0..=0xd8 => {}
            0xd9 | 0xda => return Err(Refusal::Malformed),
            _ => {
                let length = usize::from(u16_be(bytes, position).ok_or(Refusal::Malformed)?);
                let start_of_frame =
                    (0xc0..=0xcf).contains(&marker) && !matches!(marker, 0xc4 | 0xc8 | 0xcc);
                if start_of_frame {
                    let height = u16_be(bytes, position + 3).ok_or(Refusal::Malformed)?;
                    let width = u16_be(bytes, position + 5).ok_or(Refusal::Malformed)?;
                    size(u32::from(width), u32::from(height))?;
                    return Ok(Header {
                        pixels: u64::from(width) * u64::from(height),
                        frames: 1,
                        has_icc_profile: false,
                    });
                }
                position += length;
            }
        }
    }
}

/// One RIFF chunk: its `FourCC` and payload.
struct Chunk<'a> {
    kind: &'a [u8],
    data: &'a [u8],
}

/// The RIFF chunks in `bytes[start..end]`, walked lazily without
/// collecting them; a chunk running past `end` yields one `Malformed` and
/// ends the walk (the decoders would read it).
struct RiffChunks<'a> {
    bytes: &'a [u8],
    position: usize,
    end: usize,
}

fn riff_chunks(bytes: &[u8], start: usize, end: usize) -> RiffChunks<'_> {
    RiffChunks {
        bytes,
        position: start,
        end,
    }
}

/// The chunk at `position` and the offset after it (with its pad byte).
fn riff_chunk_at(bytes: &[u8], position: usize, end: usize) -> Option<(Chunk<'_>, usize)> {
    let kind = bytes.get(position..position + 4)?;
    let length = usize::try_from(u32_le_at(bytes, position + 4)?).ok()?;
    let data_end = (position + 8).checked_add(length)?;
    if data_end > end {
        return None;
    }
    let data = bytes.get(position + 8..data_end)?;
    Some((Chunk { kind, data }, data_end + (length & 1)))
}

impl<'a> Iterator for RiffChunks<'a> {
    type Item = Result<Chunk<'a>, Refusal>;

    fn next(&mut self) -> Option<Self::Item> {
        let position = self.position;
        if position + 8 > self.end {
            return None;
        }
        if let Some((chunk, next)) = riff_chunk_at(self.bytes, position, self.end) {
            self.position = next;
            Some(Ok(chunk))
        } else {
            self.position = self.end;
            Some(Err(Refusal::Malformed))
        }
    }
}

/// The size a `VP8 ` (lossy key frame) or `VP8L` (lossless) bitstream
/// declares, or `None` for any other chunk.
fn bitstream_size(chunk: &Chunk<'_>) -> Option<Result<(u32, u32), Refusal>> {
    match chunk.kind {
        b"VP8 " => Some(vp8_size(chunk.data)),
        b"VP8L" => Some(vp8l_size(chunk.data)),
        _ => None,
    }
}

/// A lossy key frame: frame tag bit 0 clear, the start code, then two
/// 14-bit sides (the top two bits are a scale hint).
fn vp8_size(data: &[u8]) -> Result<(u32, u32), Refusal> {
    let tag = *data.first().ok_or(Refusal::Malformed)?;
    if tag & 1 != 0 || data.get(3..6) != Some(&[0x9d, 0x01, 0x2a]) {
        return Err(Refusal::Malformed);
    }
    let side = |at: usize| {
        data.get(at..at + 2)
            .and_then(|raw| raw.first_chunk::<2>())
            .map(|raw| u32::from(u16::from_le_bytes(*raw) & 0x3fff))
            .ok_or(Refusal::Malformed)
    };
    Ok((side(6)?, side(8)?))
}

/// A lossless bitstream: signature `0x2f`, then 14-bit `width − 1` and
/// `height − 1`.
fn vp8l_size(data: &[u8]) -> Result<(u32, u32), Refusal> {
    if data.first() != Some(&0x2f) {
        return Err(Refusal::Malformed);
    }
    let bits = u32_le_at(data, 1).ok_or(Refusal::Malformed)?;
    Ok(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
}

/// Every bitstream among `chunks` must declare exactly `expected`; at least
/// one must exist.
fn bitstreams_match<'a>(
    chunks: impl Iterator<Item = Result<Chunk<'a>, Refusal>>,
    expected: (u32, u32),
) -> Result<(), Refusal> {
    let mut found = false;
    for chunk in chunks {
        let Some(declared) = bitstream_size(&chunk?) else {
            continue;
        };
        if declared? != expected {
            return Err(Refusal::Dimensions);
        }
        found = true;
    }
    if found {
        Ok(())
    } else {
        Err(Refusal::Malformed)
    }
}

const VP8X_ANIMATION: u8 = 0x02;

/// WebP: the simple-format bitstream size, or the `VP8X` canvas and every
/// bitstream inside it - top-level for a still image, per `ANMF` frame for
/// an animation, where each frame must also lie inside the canvas.
pub(super) fn webp(bytes: &[u8]) -> Result<Header, Refusal> {
    let declared = u32_le_at(bytes, 4).ok_or(Refusal::Malformed)?;
    let end = usize::try_from(declared)
        .ok()
        .and_then(|declared| declared.checked_add(8))
        .map_or(bytes.len(), |end| end.min(bytes.len()));
    let first = riff_chunks(bytes, 12, end)
        .next()
        .ok_or(Refusal::Malformed)??;
    if first.kind != b"VP8X" {
        let (width, height) = bitstream_size(&first).ok_or(Refusal::Malformed)??;
        size(width, height)?;
        return Ok(Header {
            pixels: u64::from(width) * u64::from(height),
            frames: 1,
            has_icc_profile: false,
        });
    }
    let flags = *first.data.first().ok_or(Refusal::Malformed)?;
    let canvas = (
        u24_le(first.data, 4).ok_or(Refusal::Malformed)? + 1,
        u24_le(first.data, 7).ok_or(Refusal::Malformed)? + 1,
    );
    size(canvas.0, canvas.1)?;
    if flags & VP8X_ANIMATION == 0 {
        bitstreams_match(riff_chunks(bytes, 12, end), canvas)?;
        return Ok(Header {
            pixels: u64::from(canvas.0) * u64::from(canvas.1),
            frames: 1,
            has_icc_profile: false,
        });
    }
    let mut frames = 0;
    for chunk in riff_chunks(bytes, 12, end) {
        let chunk = chunk?;
        if chunk.kind != b"ANMF" {
            continue;
        }
        let data = chunk.data;
        let field = |at: usize| u24_le(data, at).ok_or(Refusal::Malformed);
        let (x, y) = (field(0)? * 2, field(3)? * 2);
        let (width, height) = (field(6)? + 1, field(9)? + 1);
        if x + width > canvas.0 || y + height > canvas.1 {
            return Err(Refusal::Dimensions);
        }
        bitstreams_match(riff_chunks(data, 16, data.len()), (width, height))?;
        frames += 1;
    }
    Ok(Header {
        pixels: u64::from(canvas.0) * u64::from(canvas.1),
        frames,
        has_icc_profile: false,
    })
}

fn u32_le_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        *bytes.get(at..at + 4)?.first_chunk::<4>()?,
    ))
}

#[cfg(test)]
mod tests;
