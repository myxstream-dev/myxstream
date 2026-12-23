//! Input report decode and edge detection.
//!
//! A read is decoded exactly as the library sees it: the transport hands the
//! parser a zeroed buffer of the model's input length holding the bytes
//! read, so a short read is zero-padded and nothing past that length exists.
//! Decoding is total: every report yields events or an [`Ignored`] reason.

use crate::model::ModelClass;

/// Firmware touch classification (the host adds no timing).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TouchKind {
    /// Firmware `SHORT` (1).
    Short,
    /// Firmware `LONG` (2).
    Long,
    /// Firmware `DRAG` (3), with an end point.
    Drag,
}

/// A normalised input event, one per library callback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum InputEvent {
    /// A key changed state (`on_key_event`).
    Key {
        /// Row-major key index, below the model's input key count.
        index: u8,
        /// Pressed or released.
        pressed: bool,
    },
    /// A dial was pressed or released (`"press"`/`"release"`).
    DialPush {
        /// Dial index.
        index: u8,
        /// Pressed or released.
        pressed: bool,
    },
    /// A dial turned by signed ticks, clockwise positive (`"rotate"`).
    DialRotate {
        /// Dial index.
        index: u8,
        /// Signed ticks, never zero.
        ticks: i8,
    },
    /// A touch-strip gesture classified by the firmware.
    Touch {
        /// Short, long or drag.
        kind: TouchKind,
        /// Start x in strip pixels.
        x: u16,
        /// Start y in strip pixels.
        y: u16,
        /// Drag end point (`x_out`, `y_out`); `None` for short and long.
        end: Option<(u16, u16)>,
    },
}

/// Why a report produced no event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) enum Ignored {
    /// Nothing was read (the library's "no report").
    NoReport,
    /// The event-type byte is not keys, touch or dials.
    UnknownEvent(u8),
    /// The dial action byte is neither push (0) nor turn (1).
    UnknownDialAction(u8),
    /// The touch kind byte is not 1, 2 or 3.
    UnknownTouchKind(u8),
    /// Studio NFC report. NFC actions are outside v1.
    Nfc,
    /// A touch coordinate lies outside the strip. The library
    /// passed such reports through; no in-bounds gesture is affected.
    TouchOutsideStrip,
    /// The report changed no key or dial state, or turned no dial.
    NoChange,
}

/// The largest input key count of any class (Plus XL).
const MAX_KEYS: usize = 36;
/// The largest dial count of any class (Plus XL).
const MAX_DIALS: usize = 6;

/// Per-deck decoder holding the last key and dial-push states, as the
/// library's reader caches them. One per reader thread.
#[derive(Debug, Clone)]
pub(crate) struct InputDecoder {
    class: ModelClass,
    keys: [bool; MAX_KEYS],
    dials: [bool; MAX_DIALS],
}

/// A view of one read, zero-padded and truncated to the model's input length.
struct Report<'a> {
    raw: &'a [u8],
    len: usize,
}

impl Report<'_> {
    fn at(&self, index: usize) -> u8 {
        if index < self.len {
            self.raw.get(index).copied().unwrap_or(0)
        } else {
            0
        }
    }

    fn u16_at(&self, index: usize) -> u16 {
        u16::from_le_bytes([self.at(index), self.at(index + 1)])
    }
}

impl InputDecoder {
    pub(crate) fn new(class: ModelClass) -> Self {
        Self {
            class,
            keys: [false; MAX_KEYS],
            dials: [false; MAX_DIALS],
        }
    }

    /// Decodes one read and emits its events in the library's order: keys
    /// by index, dial pushes by index, then dial turns by index.
    pub(crate) fn decode(
        &mut self,
        raw: &[u8],
        mut emit: impl FnMut(InputEvent),
    ) -> Result<(), Ignored> {
        if raw.is_empty() {
            return Err(Ignored::NoReport);
        }
        let report = Report {
            raw,
            len: self.class.input_report_len(),
        };
        match self.class {
            ModelClass::Plus | ModelClass::Studio | ModelClass::PlusXl => {
                self.decode_typed(&report, &mut emit)
            }
            ModelClass::Mini => self.keys_from(|key| report.at(1 + key), &mut emit),
            ModelClass::Original => {
                self.keys_from(|key| report.at(1 + mirror_original(key)), &mut emit)
            }
            ModelClass::OriginalV2 | ModelClass::Xl | ModelClass::Neo | ModelClass::Pedal => {
                self.keys_from(|key| report.at(4 + key), &mut emit)
            }
        }
    }

    /// Plus, Studio and Plus XL: `raw[1]` selects keys, touch or dials.
    fn decode_typed(
        &mut self,
        report: &Report<'_>,
        emit: &mut impl FnMut(InputEvent),
    ) -> Result<(), Ignored> {
        let event = report.at(1);
        match event {
            0x00 => self.keys_from(|key| report.at(4 + key), emit),
            0x02 if self.class != ModelClass::Studio => decode_touch(self.class, report, emit),
            0x03 => self.decode_dials(report, emit),
            0x04 if self.class == ModelClass::Studio => Err(Ignored::Nfc),
            other => Err(Ignored::UnknownEvent(other)),
        }
    }

    fn keys_from(
        &mut self,
        state: impl Fn(usize) -> u8,
        emit: &mut impl FnMut(InputEvent),
    ) -> Result<(), Ignored> {
        let count = usize::from(self.class.input_key_count());
        let mut changed = false;
        for (index, cached) in self.keys.iter_mut().take(count).enumerate() {
            let pressed = state(index) != 0;
            if *cached != pressed {
                *cached = pressed;
                changed = true;
                emit(InputEvent::Key {
                    index: narrow(index),
                    pressed,
                });
            }
        }
        if changed {
            Ok(())
        } else {
            Err(Ignored::NoChange)
        }
    }

    fn decode_dials(
        &mut self,
        report: &Report<'_>,
        emit: &mut impl FnMut(InputEvent),
    ) -> Result<(), Ignored> {
        let count = usize::from(self.class.dial_count());
        let action = report.at(4);
        let mut changed = false;
        match action {
            0x00 => {
                for (index, cached) in self.dials.iter_mut().take(count).enumerate() {
                    let pressed = report.at(5 + index) != 0;
                    if *cached != pressed {
                        *cached = pressed;
                        changed = true;
                        emit(InputEvent::DialPush {
                            index: narrow(index),
                            pressed,
                        });
                    }
                }
            }
            0x01 => {
                for index in 0..count {
                    let ticks = i8::from_le_bytes([report.at(5 + index)]);
                    if ticks != 0 {
                        changed = true;
                        emit(InputEvent::DialRotate {
                            index: narrow(index),
                            ticks,
                        });
                    }
                }
            }
            other => return Err(Ignored::UnknownDialAction(other)),
        }
        if changed {
            Ok(())
        } else {
            Err(Ignored::NoChange)
        }
    }
}

fn decode_touch(
    class: ModelClass,
    report: &Report<'_>,
    emit: &mut impl FnMut(InputEvent),
) -> Result<(), Ignored> {
    let kind = match report.at(4) {
        1 => TouchKind::Short,
        2 => TouchKind::Long,
        3 => TouchKind::Drag,
        other => return Err(Ignored::UnknownTouchKind(other)),
    };
    let x = report.u16_at(6);
    let y = report.u16_at(8);
    let end = (kind == TouchKind::Drag).then(|| (report.u16_at(10), report.u16_at(12)));
    let (width, height) = class
        .touchscreen()
        .map_or((0, 0), |screen| (screen.width, screen.height));
    let inside = |(px, py): (u16, u16)| px < width && py < height;
    if !inside((x, y)) || end.is_some_and(|point| !inside(point)) {
        return Err(Ignored::TouchOutsideStrip);
    }
    emit(InputEvent::Touch { kind, x, y, end });
    Ok(())
}

/// The Original's column mirror (`_convert_key_id_origin`, 5 columns).
fn mirror_original(key: usize) -> usize {
    let col = key % 5;
    key - col + (4 - col)
}

/// Key and dial indices are below 36 by construction.
fn narrow(index: usize) -> u8 {
    u8::try_from(index).unwrap_or(u8::MAX)
}

#[cfg(test)]
mod impl_tests;
