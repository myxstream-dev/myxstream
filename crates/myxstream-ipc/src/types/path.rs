//! `ClientPath`.

use super::text::is_forbidden_external;
use super::{ValueError, string_wire_type};
use crate::error::Reason;
use crate::limits::MAX_PATH_BYTES;
use icu_properties::CodePointMapData;
use icu_properties::props::{GeneralCategory, GeneralCategoryGroup};

/// Whether `text` contains a scalar in any Unicode `C*` general category.
///
/// The compiled ICU4X 2.3 property data follows Unicode 17.0.0. Rust strings
/// cannot contain surrogate code points (`Cs`), but the group also covers
/// controls (`Cc`), formats (`Cf`), private use (`Co`) and unassigned scalars
/// (`Cn`).
#[must_use]
pub fn contains_general_category_other(text: &str) -> bool {
    let categories = CodePointMapData::<GeneralCategory>::new();
    text.chars()
        .any(|character| GeneralCategoryGroup::Other.contains(categories.get(character)))
}

/// An absolute, normalised path a client chose or staged:
/// starts with `/`, at most 4096 UTF-8 bytes, no NUL, and no empty, `.` or
/// `..` segment. The opening and writing rules belong to the daemon.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ClientPath(String);

impl ClientPath {
    /// The path, if it is absolute and normalised.
    ///
    /// # Errors
    ///
    /// Returns `too_long` or `bad_format` (a relative or unnormalised path).
    pub fn new(path: impl Into<String>) -> Result<Self, ValueError> {
        let path = path.into();
        if path.len() > MAX_PATH_BYTES {
            return Err(ValueError::new(Reason::TooLong));
        }
        let normalised = !path.contains('\0')
            && path.strip_prefix('/').is_some_and(|relative| {
                relative
                    .split('/')
                    .all(|segment| !matches!(segment, "" | "." | ".."))
            });
        if normalised {
            Ok(Self(path))
        } else {
            Err(ValueError::new(Reason::BadFormat))
        }
    }

    /// The path.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

string_wire_type!(ClientPath);

/// A safe relative path: at most
/// `MAX_BYTES` UTF-8 bytes; no empty, `.` or `..` component; no `\`, no
/// leading `/`; no drive prefix (a first component that is an ASCII letter
/// followed by `:`); none of the `ExternalText` exclusions
/// (C0 including NUL, DEL, C1, bidirectional and zero-width
/// controls, U+2028/U+2029, U+FEFF, U+FFFE/U+FFFF) in any component, because
/// these paths are displayed; in
/// Unicode Normalization Form C (Unicode 16.0.0, [`myxstream_core::nfc`]).
/// It names a member inside a package or runtime tree; it is never opened
/// as given.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SafeRelPath<const MAX_BYTES: usize>(String);

impl<const MAX_BYTES: usize> SafeRelPath<MAX_BYTES> {
    /// The path, if it is a safe relative path within `MAX_BYTES`.
    ///
    /// # Errors
    ///
    /// Returns `too_long` past `MAX_BYTES`, otherwise `bad_format` for any
    /// rule above (including the empty path and a non-NFC path).
    pub fn new(path: impl Into<String>) -> Result<Self, ValueError> {
        let path = path.into();
        if path.len() > MAX_BYTES {
            return Err(ValueError::new(Reason::TooLong));
        }
        let components_safe = path
            .split('/')
            .all(|component| !matches!(component, "" | "." | ".."));
        let safe = components_safe
            && !path.contains('\\')
            && !path.chars().any(is_forbidden_external)
            && !has_drive_prefix(&path)
            && myxstream_core::nfc::is_nfc(&path);
        if safe {
            Ok(Self(path))
        } else {
            Err(ValueError::new(Reason::BadFormat))
        }
    }

    /// The path.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

string_wire_type!(SafeRelPath<const MAX_BYTES: usize>);

/// Whether `path` starts with a drive designator such as `C:`.
fn has_drive_prefix(path: &str) -> bool {
    let mut bytes = path.bytes();
    matches!(
        (bytes.next(), bytes.next()),
        (Some(letter), Some(b':')) if letter.is_ascii_alphabetic()
    )
}

#[cfg(test)]
mod tests;
