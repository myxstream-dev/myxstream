//! The installed settings page’s package-only URI scheme.

mod unicode_c;

use std::fmt::Write as _;
use std::fs::File;
use std::io::Read as _;
use std::os::fd::{BorrowedFd, OwnedFd};
use std::path::Path;

use rustix::fs::{FileType, Mode, OFlags, ResolveFlags};

/// The custom scheme every package request uses.
pub const SCHEME: &str = "myx-pi";
/// The one host of the scheme: the session's content root.
pub const HOST: &str = "plugin";
/// The largest file served.
pub const MAX_INSPECTOR_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// The longest package-relative path, in characters.
pub const MAX_INSPECTOR_PATH_CHARS: usize = 512;

/// Standard types for package assets that a browser can interpret.
const CONTENT_TYPES: &[(&str, &str)] = &[
    (".html", "text/html"),
    (".htm", "text/html"),
    (".js", "application/javascript"),
    (".mjs", "application/javascript"),
    (".cjs", "application/javascript"),
    (".css", "text/css"),
    (".json", "application/json"),
    (".map", "application/json"),
    (".wasm", "application/wasm"),
    (".txt", "text/plain"),
    (".xml", "application/xml"),
    (".png", "image/png"),
    (".jpg", "image/jpeg"),
    (".jpeg", "image/jpeg"),
    (".gif", "image/gif"),
    (".webp", "image/webp"),
    (".avif", "image/avif"),
    (".svg", "image/svg+xml"),
    (".ico", "image/x-icon"),
    (".woff", "font/woff"),
    (".woff2", "font/woff2"),
    (".ttf", "font/ttf"),
    (".otf", "font/otf"),
    (".aac", "audio/aac"),
    (".flac", "audio/flac"),
    (".m4a", "audio/mp4"),
    (".mp3", "audio/mpeg"),
    (".oga", "audio/ogg"),
    (".ogg", "audio/ogg"),
    (".opus", "audio/ogg"),
    (".wav", "audio/wav"),
    (".mp4", "video/mp4"),
    (".m4v", "video/mp4"),
    (".ogv", "video/ogg"),
    (".webm", "video/webm"),
];

/// Whether `character` is in Unicode `General_Category` `C*` (Unicode
/// 16.0.0, the frozen interpreter's tables).
#[must_use]
pub fn is_category_c(character: char) -> bool {
    let code = u32::from(character);
    let table = &unicode_c::CATEGORY_C;
    // The ranges are sorted and disjoint: binary search over range indices.
    let (mut low, mut high) = (0_usize, table.len() / 2);
    while low < high {
        let middle = low + (high - low) / 2;
        let (Some(&first), Some(&last)) = (table.get(2 * middle), table.get(2 * middle + 1)) else {
            return false;
        };
        if code < first {
            high = middle;
        } else if code > last {
            low = middle + 1;
        } else {
            return true;
        }
    }
    false
}

/// A canonical package-relative path, or `None` when it is unsafe
/// `url_path` is already percent-decoded.
/// The rules mirror the package admission that admitted the inspector
/// path: bounded length, no backslash, no leading slash, NFC, canonical,
/// and no `C*` character.
#[must_use]
pub fn relative_path(url_path: &str) -> Option<&str> {
    let text = url_path.strip_prefix('/').unwrap_or(url_path);
    let refused = text.is_empty()
        || text.chars().count() > MAX_INSPECTOR_PATH_CHARS
        || text.starts_with('/')
        || text.contains('\\')
        || text.chars().any(is_category_c)
        || !myxstream_core::nfc::is_nfc(text)
        || text.split('/').any(|part| matches!(part, "" | "." | ".."));
    // `str(PurePosixPath(text)) != text` refuses only what the segment rule
    // above already refuses (empty, `.` and `..` segments, a trailing `/`).
    (!refused).then_some(text)
}

/// The suffix of `path`: the final component without leading dots, from
/// its last dot (`a.` → `.`).
fn suffix(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    let name = name.trim_start_matches('.');
    name.rfind('.')
        .and_then(|index| name.get(index..))
        .unwrap_or_default()
}

/// The content type of a package-relative path. Unknown types are opaque.
#[must_use]
pub fn content_type(path: &str) -> &'static str {
    let suffix = suffix(path).to_lowercase();
    CONTENT_TYPES
        .iter()
        .find_map(|(extension, kind)| (*extension == suffix).then_some(*kind))
        .unwrap_or("application/octet-stream")
}

/// One served file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Served {
    /// The package file bytes.
    pub body: Vec<u8>,
    /// The content type, from [`CONTENT_TYPES`].
    pub content_type: &'static str,
}

/// Opens a content root as the directory descriptor every request resolves
/// beneath: `O_DIRECTORY | O_NOFOLLOW`, so the root itself is never a
/// symlink.
///
/// # Errors
///
/// When the root cannot be opened as a directory.
pub fn open_root(path: &Path) -> std::io::Result<OwnedFd> {
    Ok(rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?)
}

/// Resolves one decoded request path beneath the held content root
/// `None` is answered as not found
/// and counted as blocked.
///
/// The file is opened with `openat2` beneath the root's descriptor with no
/// symlink anywhere on the path (symlinks are refused even inside the
/// root), no magic link and no mount crossing, and checked on the open
/// descriptor: a regular file of at most 4 MiB with exactly one link (a
/// hard link could expose a file from outside the installed package).
/// Nothing can be swapped between check and read.
#[must_use]
pub fn resolve_package_file(root: BorrowedFd<'_>, url_path: &str) -> Option<Served> {
    let relative = relative_path(url_path)?;
    let content_type = content_type(relative);
    let body = read_beneath(root, relative)?;
    Some(Served { body, content_type })
}

/// Reads `relative` beneath `root` under the rules of
/// [`resolve_package_file`].
fn read_beneath(root: BorrowedFd<'_>, relative: &str) -> Option<Vec<u8>> {
    let descriptor = rustix::fs::openat2(
        root,
        relative,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
        ResolveFlags::BENEATH
            | ResolveFlags::NO_SYMLINKS
            | ResolveFlags::NO_MAGICLINKS
            | ResolveFlags::NO_XDEV,
    )
    .ok()?;
    let stat = rustix::fs::fstat(&descriptor).ok()?;
    let size = u64::try_from(stat.st_size).ok()?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
        || size > MAX_INSPECTOR_FILE_BYTES
        || stat.st_nlink != 1
    {
        return None;
    }
    let mut body = Vec::new();
    // The admitted size is a capacity hint. The bounded read still checks
    // the actual length if the file changes or the reservation fails.
    let _ = body.try_reserve_exact(usize::try_from(size).unwrap_or_default());
    File::from(descriptor)
        .take(MAX_INSPECTOR_FILE_BYTES.saturating_add(1))
        .read_to_end(&mut body)
        .ok()?;
    (u64::try_from(body.len()).ok()? <= MAX_INSPECTOR_FILE_BYTES).then_some(body)
}

/// The content type a response declares: text types are UTF-8, so the
/// engine never guesses the charset.
#[must_use]
pub fn response_content_type(content_type: &str) -> String {
    match content_type {
        "text/html"
        | "text/css"
        | "text/plain"
        | "application/javascript"
        | "application/json"
        | "application/xml"
        | "image/svg+xml" => format!("{content_type}; charset=utf-8"),
        other => other.to_owned(),
    }
}

/// Decodes `%XX` escapes in a URL path; `None` for a malformed escape or a
/// result that is not UTF-8.
#[must_use]
pub fn percent_decode(path: &str) -> Option<String> {
    let mut out = Vec::with_capacity(path.len());
    let mut bytes = path.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let high = hex_value(bytes.next()?)?;
            let low = hex_value(bytes.next()?)?;
            out.push((high << 4) | low);
        } else {
            out.push(byte);
        }
    }
    String::from_utf8(out).ok()
}

const fn hex_value(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        b'A'..=b'F' => Some(digit - b'A' + 10),
        _ => None,
    }
}

/// Percent-encodes a package-relative path for a URL: RFC 3986 unreserved
/// characters and `/` stay, every other byte is escaped.
#[must_use]
pub fn percent_encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(char::from(byte));
        } else {
            // Writing to a `String` cannot fail.
            let _written = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// The session document's URL.
#[must_use]
pub fn session_url(inspector_path: &str) -> String {
    format!("{SCHEME}://{HOST}/{}", percent_encode_path(inspector_path))
}

/// The parts of a `myx-pi` URL this host understands.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PackageUrl {
    /// The authority.
    pub host: String,
    /// The percent-decoded path, starting with `/`.
    pub path: String,
}

/// Splits a `myx-pi:` URL into host and decoded path;
/// `None` for another scheme or a malformed URL.
#[must_use]
pub fn parse_package_url(url: &str) -> Option<PackageUrl> {
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case(SCHEME) {
        return None;
    }
    let rest = rest.split_once('#').map_or(rest, |(before, _)| before);
    let rest = rest.split_once('?').map_or(rest, |(before, _)| before);
    let (host, path) = match rest.find('/') {
        Some(index) => rest.split_at(index),
        None => (rest, "/"),
    };
    Some(PackageUrl {
        host: host.to_ascii_lowercase(),
        path: percent_decode(path)?,
    })
}

/// Whether `url` is the session document itself: the [`HOST`], the
/// inspector path, with any query and fragment.
#[must_use]
pub fn is_session_url(url: &str, inspector_path: &str) -> bool {
    parse_package_url(url).is_some_and(|parsed| {
        parsed.host == HOST && parsed.path.strip_prefix('/') == Some(inspector_path)
    })
}

/// What the scheme handler answers for one request URL.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Answer {
    /// Serve the file.
    Serve(Served),
    /// Not found; counted as blocked.
    Refuse,
}

/// Decides one scheme-handler request:
/// another host or a refused path is refused.
#[must_use]
pub fn answer(root: BorrowedFd<'_>, url: &str) -> Answer {
    let Some(parsed) = parse_package_url(url) else {
        return Answer::Refuse;
    };
    if parsed.host != HOST {
        return Answer::Refuse;
    }
    resolve_package_file(root, &parsed.path).map_or(Answer::Refuse, Answer::Serve)
}

#[cfg(test)]
mod tests;
