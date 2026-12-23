//! Package archives: admission (`archive`), the strict ZIP directory reader
//! (`zipdir`), effective manifests and unpacking.

pub mod archive;
mod links;
pub mod manifest;
pub mod report;
pub mod unpack;
mod zipdir;

/// The built-in provider id and the prefix of its reserved action namespace.
pub const RESERVED_NAMESPACE: &str = "app.myxstream";
