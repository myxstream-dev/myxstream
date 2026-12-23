//! The HID transport seam.
//!
//! Only the daemon's product `main` constructs the system implementation
//! ([`crate::HidapiTransport`]); tests and harness builds use the recording
//! fake. Each open handle is owned by exactly one thread: the writer and
//! every reader open their own handle and never share one behind a lock.

use std::ffi::{CStr, CString};
use std::fmt;
use std::time::Duration;

/// A HID device path: the identity of a deck before it is opened.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct DevicePath(CString);

impl DevicePath {
    /// Wraps a platform path such as `/dev/hidraw3`.
    #[must_use]
    pub fn new(path: CString) -> Self {
        Self(path)
    }

    /// The path as the C library takes it.
    #[must_use]
    pub fn as_c_str(&self) -> &CStr {
        &self.0
    }
}

impl fmt::Debug for DevicePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.to_string_lossy())
    }
}

impl fmt::Display for DevicePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.to_string_lossy())
    }
}

/// One enumerated HID device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HidDeviceInfo {
    /// Platform path.
    pub path: DevicePath,
    /// USB vendor id.
    pub vendor_id: u16,
    /// USB product id.
    pub product_id: u16,
}

/// A transport failure. Texts carry the library's detail for logs; they
/// never include report contents.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TransportError {
    /// The HID library could not initialise or enumerate
    /// (`library_unavailable`).
    #[error("HID library unavailable: {0}")]
    Unavailable(String),
    /// An I/O failure on an open handle or while opening one.
    #[error("{0}")]
    Io(String),
    /// The handle is closed (after a reader failure the library closes the
    /// device; later calls fail as `No HID device.` did).
    #[error("no HID device")]
    Closed,
    /// The device accepted fewer bytes than the report holds.
    #[error("short write: {written} of {expected} bytes")]
    ShortWrite {
        /// Bytes accepted.
        written: usize,
        /// Report length.
        expected: usize,
    },
}

/// Enumeration and open: the part of the transport the writer/discovery
/// thread owns.
pub trait HidTransport: Send + 'static {
    /// An open handle.
    type Device: HidDevice;

    /// The attached HID devices that may be decks: at least every device
    /// with the Elgato vendor id; others may be listed too, and discovery
    /// ignores them. The library is initialised on first use;
    /// failure is [`TransportError::Unavailable`].
    ///
    /// # Errors
    /// [`TransportError::Unavailable`] if the library cannot initialise or
    /// enumerate.
    fn enumerate(&mut self) -> Result<Vec<HidDeviceInfo>, TransportError>;

    /// Opens a new handle on `path`. Calling it twice gives two independent
    /// handles (one for the writer, one for the reader).
    ///
    /// # Errors
    /// [`TransportError::Io`] if the device cannot be opened (for example a
    /// missing `uaccess` permission).
    fn open(&mut self, path: &DevicePath) -> Result<Self::Device, TransportError>;
}

/// One open handle, owned by one thread.
pub trait HidDevice: Send + 'static {
    /// `hid_write`: one output report, report id first. Returns the bytes
    /// written.
    ///
    /// # Errors
    /// Any transport failure.
    fn write(&mut self, report: &[u8]) -> Result<usize, TransportError>;

    /// `hid_send_feature_report`.
    ///
    /// # Errors
    /// Any transport failure.
    fn send_feature_report(&mut self, report: &[u8]) -> Result<(), TransportError>;

    /// `hid_get_feature_report`: `buffer[0]` holds the report id on entry.
    ///
    /// # Errors
    /// Any transport failure.
    fn get_feature_report(&mut self, buffer: &mut [u8]) -> Result<usize, TransportError>;

    /// `hid_read_timeout`: blocks up to `timeout`; `Ok(0)` means no report
    /// arrived.
    ///
    /// # Errors
    /// Any transport failure; the reader then stops.
    fn read_timeout(
        &mut self,
        buffer: &mut [u8],
        timeout: Duration,
    ) -> Result<usize, TransportError>;
}
