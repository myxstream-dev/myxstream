//! Logging writers shared by long-running product processes.

use std::io;

/// A writer that discards terminal write failures without stopping its owner.
///
/// Interrupted operations are returned so [`io::Write::write_all`] can retry
/// them. Every other write error is treated as a discarded complete write;
/// every other flush error is discarded.
#[derive(Debug)]
pub struct NonFatalWriter<W>(W);

impl<W> NonFatalWriter<W> {
    /// Wraps `writer` with the non-fatal logging policy.
    pub const fn new(writer: W) -> Self {
        Self(writer)
    }
}

/// Builds the non-fatal writer used by plain-text tracing subscribers.
#[must_use]
pub fn non_fatal_stderr() -> NonFatalWriter<io::Stderr> {
    NonFatalWriter::new(io::stderr())
}

impl<W: io::Write> io::Write for NonFatalWriter<W> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        match self.0.write(buffer) {
            Ok(written) => Ok(written),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => Err(error),
            Err(_) => Ok(buffer.len()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self.0.flush() {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => Err(error),
            Ok(()) | Err(_) => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests;
