//! Build-time installation paths.
//!
//! The one source for every binary that locates a private helper or the
//! package's data: `packaging/<distro>/` exports `MYXSTREAM_LIBEXECDIR` and
//! `MYXSTREAM_DATADIR` for the build (Arch: `/usr/lib/myxstream`,
//! `/usr/share/myxstream`; Debian can choose `/usr/libexec/myxstream`).
//! Pure constants: nothing is read at run time, and no `PATH` lookup is
//! made through them.

/// Private settings-page and launch-shim helpers.
/// `MYXSTREAM_LIBEXECDIR` at build time, else `/usr/lib/myxstream`.
pub const LIBEXECDIR: &str = match option_env!("MYXSTREAM_LIBEXECDIR") {
    Some(directory) => directory,
    None => "/usr/lib/myxstream",
};

/// Package data:
/// `MYXSTREAM_DATADIR` at build time, else `/usr/share/myxstream`.
pub const DATADIR: &str = match option_env!("MYXSTREAM_DATADIR") {
    Some(directory) => directory,
    None => "/usr/share/myxstream",
};

/// Whether `path` is absolute (starts with `/`), at compile time.
const fn absolute(path: &str) -> bool {
    matches!(path.as_bytes().first(), Some(b'/'))
}

// A misconfigured build (a relative `MYXSTREAM_LIBEXECDIR` or
// `MYXSTREAM_DATADIR`) fails to compile: a relative
// helper path could resolve through the working directory.
const _: () = assert!(
    absolute(LIBEXECDIR),
    "MYXSTREAM_LIBEXECDIR must be absolute"
);
const _: () = assert!(absolute(DATADIR), "MYXSTREAM_DATADIR must be absolute");

#[cfg(test)]
mod tests;
