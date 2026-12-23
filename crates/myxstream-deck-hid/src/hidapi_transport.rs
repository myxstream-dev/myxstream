//! The system HID transport over `hidapi` (`linux-shared-hidraw`). The only
//! module that imports `hidapi`.
//!
//! Constructed only by `myxstream-deckd`'s product `main`.
//!
//! A library enumeration reads every HID device's sysfs attributes and
//! report descriptor, which costs tens of milliseconds of CPU on a desktop
//! with many HID devices, once per discovery pass. Each pass
//! therefore first reads a cheap stamp of the hidraw class directory and
//! reuses the previous pass's list while the stamp is unchanged.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use hidapi::{HidApi, HidError};

use crate::model::ELGATO_VENDOR_ID;
use crate::transport::{DevicePath, HidDevice, HidDeviceInfo, HidTransport, TransportError};

/// Where the kernel lists every hidraw node, one symlink per node.
const HIDRAW_CLASS_DIR: &str = "/sys/class/hidraw";

/// `hidapi` over hidraw, linked against the system library.
pub struct HidapiTransport {
    api: Option<HidApi>,
    cache: EnumerationCache,
}

impl std::fmt::Debug for HidapiTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HidapiTransport")
            .field("initialised", &self.api.is_some())
            .field("cached", &self.cache.0.is_some())
            .finish()
    }
}

impl HidapiTransport {
    #[expect(
        clippy::new_without_default,
        reason = "the system seam is built only by name, in deckd's main"
    )]
    /// A transport that initialises the library lazily on the first
    /// enumeration, on the writer/discovery thread, so an initialisation
    /// failure is a retried `unavailable` state, not a start-up failure.
    #[must_use]
    pub fn new() -> Self {
        Self {
            api: None,
            cache: EnumerationCache::default(),
        }
    }
}

fn io(error: &HidError) -> TransportError {
    TransportError::Io(error.to_string())
}

impl HidapiTransport {
    /// One library enumeration, reduced to the Elgato devices.
    fn enumerate_library(&mut self) -> Result<Vec<HidDeviceInfo>, TransportError> {
        let api = match &mut self.api {
            Some(api) => {
                // Only Elgato devices can be decks, and discovery
                // keeps no other device, so the library filters by vendor
                // and skips every other device's descriptor work.
                api.reset_devices().map_err(|error| unavailable(&error))?;
                api.add_devices(ELGATO_VENDOR_ID, 0)
                    .map_err(|error| unavailable(&error))?;
                api
            }
            empty @ None => {
                // `HidApi::new` runs `hid_init` once per process and
                // enumerates every device.
                let api = HidApi::new().map_err(|error| unavailable(&error))?;
                empty.insert(api)
            }
        };
        Ok(api
            .device_list()
            .filter(|info| info.vendor_id() == ELGATO_VENDOR_ID)
            .map(|info| HidDeviceInfo {
                path: DevicePath::new(info.path().to_owned()),
                vendor_id: info.vendor_id(),
                product_id: info.product_id(),
            })
            .collect())
    }
}

fn unavailable(error: &HidError) -> TransportError {
    TransportError::Unavailable(error.to_string())
}

impl HidTransport for HidapiTransport {
    type Device = HidapiDevice;

    fn enumerate(&mut self) -> Result<Vec<HidDeviceInfo>, TransportError> {
        // Read before enumerating, so a node that appears or vanishes while
        // the library enumerates makes the stamp and the list disagree, and
        // that pass is not cached.
        let stamp = HidrawStamp::read(Path::new(HIDRAW_CLASS_DIR));
        if let Some(listed) = self.cache.reuse(stamp.as_ref()) {
            return Ok(listed);
        }
        let outcome = self.enumerate_library();
        self.cache.record(stamp, &outcome);
        outcome
    }

    fn open(&mut self, path: &DevicePath) -> Result<HidapiDevice, TransportError> {
        let api = self
            .api
            .as_ref()
            .ok_or_else(|| TransportError::Unavailable("not initialised".to_owned()))?;
        let device = api.open_path(path.as_c_str()).map_err(|error| io(&error))?;
        Ok(HidapiDevice { device })
    }
}

/// The previous pass's stamp and list, kept only while they agree exactly
/// (see [`HidrawStamp::matches_listed`]).
#[derive(Debug, Default)]
pub(crate) struct EnumerationCache(Option<(HidrawStamp, Vec<HidDeviceInfo>)>);

impl EnumerationCache {
    /// The cached list, when there is one and `stamp` equals the stamp it
    /// was recorded under. No current stamp means no reuse.
    pub(crate) fn reuse(&self, stamp: Option<&HidrawStamp>) -> Option<Vec<HidDeviceInfo>> {
        match (stamp, &self.0) {
            (Some(stamp), Some((cached_stamp, listed))) if stamp == cached_stamp => {
                // clone: the worker owns each pass's list; the cache keeps its own.
                Some(listed.clone())
            }
            _ => None,
        }
    }

    /// Records a library pass made after reading `stamp`. The list is kept
    /// only when the stamp exists and matches it exactly; an enumeration
    /// error, a missing stamp or a mismatch clears the cache, so the next
    /// pass enumerates.
    pub(crate) fn record(
        &mut self,
        stamp: Option<HidrawStamp>,
        outcome: &Result<Vec<HidDeviceInfo>, TransportError>,
    ) {
        self.0 = match (stamp, outcome) {
            (Some(stamp), Ok(listed)) if stamp.matches_listed(listed) => {
                // clone: the cache keeps a copy of the list it hands out.
                Some((stamp, listed.clone()))
            }
            _ => None,
        };
    }
}

/// The sorted (entry name, symlink target) pairs of a hidraw class
/// directory: a cheap identity of the attached hidraw nodes.
///
/// A target names the HID device instance, for example
/// `../../devices/.../0003:0FD9:0084.0031/hidraw/hidraw5`. The kernel numbers
/// instances from a counter that only grows, so a replug changes the stamp
/// even when the node gets the same `hidrawN` name back.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct HidrawStamp(Vec<(OsString, PathBuf)>);

impl HidrawStamp {
    /// Reads the stamp of `dir`; `None` when the directory or any entry
    /// cannot be read, so the caller enumerates instead.
    pub(crate) fn read(dir: &Path) -> Option<Self> {
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(dir).ok()? {
            let entry = entry.ok()?;
            let target = std::fs::read_link(entry.path()).ok()?;
            entries.push((entry.file_name(), target));
        }
        entries.sort_unstable();
        Some(Self(entries))
    }

    /// Whether the stamp's possible decks, as `/dev/<entry>` paths, are
    /// exactly the listed paths. A possible deck is an Elgato entry or one
    /// whose target does not name a HID instance. Only then may the list be
    /// reused for an equal stamp:
    /// - a deck the library missed (for example one read mid-hot-plug) is
    ///   enumerated again at the next pass;
    /// - a deck listed but absent from the stamp (it appeared after the
    ///   stamp was read) is never handed out again once it has gone.
    ///
    /// HID instance numbers only grow, so an equal stamp then means that no
    /// node appeared or vanished since the cached pass.
    pub(crate) fn matches_listed(&self, listed: &[HidDeviceInfo]) -> bool {
        let candidates: BTreeSet<Vec<u8>> = self
            .0
            .iter()
            .filter(|(_, target)| {
                hid_vendor(target).is_none_or(|vendor| vendor == ELGATO_VENDOR_ID)
            })
            .map(|(name, _)| [b"/dev/", name.as_bytes()].concat())
            .collect();
        let listed: BTreeSet<Vec<u8>> = listed
            .iter()
            .map(|info| info.path.as_c_str().to_bytes().to_vec())
            .collect();
        candidates == listed
    }
}

/// The vendor id in a hidraw node's link target: the HID instance directory
/// two levels up is named `BBBB:VVVV:PPPP.NNNN` (bus, vendor, product and
/// instance, in hexadecimal).
fn hid_vendor(target: &Path) -> Option<u16> {
    let instance = target.parent()?.parent()?.file_name()?.to_str()?;
    let mut fields = instance.split(':');
    let (_bus, vendor, rest) = (fields.next()?, fields.next()?, fields.next()?);
    if fields.next().is_some() || !rest.contains('.') || vendor.len() != 4 {
        return None;
    }
    u16::from_str_radix(vendor, 16).ok()
}

/// One `hidapi` handle.
pub struct HidapiDevice {
    device: hidapi::HidDevice,
}

impl std::fmt::Debug for HidapiDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HidapiDevice").finish_non_exhaustive()
    }
}

impl HidDevice for HidapiDevice {
    fn write(&mut self, report: &[u8]) -> Result<usize, TransportError> {
        self.device.write(report).map_err(|error| io(&error))
    }

    fn send_feature_report(&mut self, report: &[u8]) -> Result<(), TransportError> {
        self.device
            .send_feature_report(report)
            .map_err(|error| io(&error))
    }

    fn get_feature_report(&mut self, buffer: &mut [u8]) -> Result<usize, TransportError> {
        self.device
            .get_feature_report(buffer)
            .map_err(|error| io(&error))
    }

    fn read_timeout(
        &mut self,
        buffer: &mut [u8],
        timeout: Duration,
    ) -> Result<usize, TransportError> {
        let millis = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
        self.device
            .read_timeout(buffer, millis)
            .map_err(|error| io(&error))
    }
}
