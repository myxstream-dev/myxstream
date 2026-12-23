//! Admission of the installed content root.

use std::os::fd::OwnedFd;
use std::path::Path;

use rustix::fs::{Mode, OFlags, ResolveFlags};

/// Why the content directory was refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RootRefusal {
    /// The path is not the named plugin's installed folder.
    OutsideStore,
    /// The store or plugin folder could not be opened as a real directory.
    Unavailable,
}

/// Opens the one installed directory named by the session, beneath an
/// already-open store descriptor. `WebKit` resolves requests from this descriptor.
///
/// # Errors
/// The requested root is absent, outside the store or a link.
pub fn admit(content_root: &Path, plugins: &Path, package: &str) -> Result<OwnedFd, RootRefusal> {
    let name = format!("{package}.sdPlugin");
    if content_root != plugins.join(&name) {
        return Err(RootRefusal::OutsideStore);
    }
    let store = crate::protocol::open_root(plugins).map_err(|_| RootRefusal::Unavailable)?;
    rustix::fs::openat2(
        store,
        name.as_str(),
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    )
    .map_err(|_| RootRefusal::Unavailable)
}

#[cfg(test)]
mod tests;
