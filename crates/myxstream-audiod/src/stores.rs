//! audiod's three stores and their one load sequence: the check is the load.
//!
//! Every entry point that judges a store file calls the same two steps:
//!
//! - [`read`] runs under the store's lock: locate and read the primary
//!   with the `AtomicConfig::load` rules: a first run, the bytes,
//!   recovery-needed, or the file-system failure class.
//! - [`decode`] runs on bytes: the pure codec (syntax, version,
//!   bounds, identity, size, references), then the wire budgets.
//!
//! The startup load runs both under its exclusive lock;
//! `check-config` reads under its shared lock set, releases it, then decodes;
//! a restore decodes the `.bak` bytes with [`decode`] as its
//! validator. So a store is valid in the report exactly when the
//! startup load would arm it, and a backup is `valid` exactly when a restore
//! would accept it.

use myxstream_core::roots::inventory::Store;
use myxstream_core::toml_doc::{LoadReason, TomlLoadError};
use myxstream_mixer::codec::{MixerDocument, ProfilesDocument};
use myxstream_store::FailureReason;
use myxstream_store::app_settings::AppSettingsDocument;
use myxstream_store::atomic::{AtomicConfig, Loaded, PersistAfterLoad};
use myxstream_store::locks::LockSet;

use crate::error::BudgetedEntity;
use crate::wire::Item;
use crate::wire::budget::{BudgetCheckError, BudgetExcess, check_mixer_load, check_profiles_load};

/// audiod's stores in `StoreName` order, which is also the lock
/// order and the order stores load in.
pub(crate) const STORES: [Store; 3] = [Store::Mixer, Store::MixerProfiles, Store::AppSettings];

/// A store document that passed its codec and, for the two mixer stores,
/// the wire budgets.
#[derive(Debug)]
pub(crate) enum Decoded {
    /// `mixer.toml`.
    Mixer(MixerDocument),
    /// `mixer-profiles.toml`.
    Profiles(ProfilesDocument),
    /// `app.toml`, the whole document (`[presentation]` included).
    App(AppSettingsDocument),
}

/// One typed startup load. Keeping the document type in the variant makes a
/// wrong store/decoder pairing impossible and is shared by product/tests.
#[derive(Debug)]
pub(crate) enum StoreLoad<D> {
    Document(D, PersistAfterLoad),
    FirstRun(PersistAfterLoad),
    Failed(Failure),
}

/// Why a store's bytes fail their load: the failure class, and the dotted
/// path of the known member that failed, for logs. The path is built by the
/// codec from known member names and indexes only, never from file contents.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Failure {
    /// The `StoreStatus.reason` class.
    pub(crate) reason: FailureReason,
    /// The failing member, when the codec or the budget check named one.
    pub(crate) at: Option<String>,
    /// The wire budget a model exceeded (reason `size`): a restore
    /// answers it with the entity-budget or state-budget refusal instead of
    /// an invalid-backup refusal.
    pub(crate) budget: Option<BudgetExcess>,
}

/// The stable snake-case spelling of a store failure for structured logs.
pub(crate) const fn reason_token(reason: FailureReason) -> &'static str {
    match reason {
        FailureReason::Syntax => "syntax",
        FailureReason::Version => "version",
        FailureReason::Size => "size",
        FailureReason::Bounds => "bounds",
        FailureReason::Identity => "identity",
        FailureReason::Reference => "reference",
        FailureReason::Permissions => "permissions",
        FailureReason::Ownership => "ownership",
        FailureReason::Io => "io",
        FailureReason::Conflict => "conflict",
        FailureReason::RecoveryNeeded => "recovery_needed",
    }
}

impl Failure {
    /// A failure without a member path (file-system classes).
    pub(crate) const fn reason(reason: FailureReason) -> Self {
        Self {
            reason,
            at: None,
            budget: None,
        }
    }

    fn codec(error: &TomlLoadError) -> Self {
        Self {
            reason: load_reason(error.reason()),
            at: error.path().map(str::to_owned),
            budget: None,
        }
    }

    /// A step-7 failure of the model at `prefix` (`""` for `mixer.toml`,
    /// `profiles[i].snapshot.` for a profile): `size` with the budget, or a
    /// conversion defect as `bounds`. The path names the entity kind and
    /// index (and the wire member of a defect), never contents.
    fn wire(error: BudgetCheckError, prefix: &str) -> Self {
        let list = |kind: &str, index: usize| format!("{prefix}{kind}[{index}]");
        let (at, budget) = match error {
            BudgetCheckError::Budget(excess @ BudgetExcess::Entity { entity, index }) => {
                let kind = match entity {
                    BudgetedEntity::Channel => "channels",
                    BudgetedEntity::Mix => "mixes",
                    BudgetedEntity::Route => "routes",
                };
                (Some(list(kind, index)), Some(excess))
            }
            BudgetCheckError::Budget(excess @ BudgetExcess::Model) => {
                (Some(prefix.trim_end_matches('.').to_owned()), Some(excess))
            }
            BudgetCheckError::Conversion(defect) => {
                let kind = match defect.item {
                    Item::Channel => "channels",
                    Item::Mix => "mixes",
                    Item::Route => "routes",
                };
                (
                    Some(format!("{}.{}", list(kind, defect.index), defect.field)),
                    None,
                )
            }
        };
        Self {
            reason: error.reason(),
            at: at.filter(|path| !path.is_empty()),
            budget,
        }
    }
}

/// The load result under the lock `locks` holds for `file`: the primary's
/// bytes, a first run, or recovery-needed (no primary beside a `.bak`); a
/// symlink, non-regular, oversized or foreign-owned primary, an unsafe
/// parent or an I/O error is its failure class.
pub(crate) fn read(file: &AtomicConfig, locks: &LockSet) -> Result<Loaded, FailureReason> {
    file.load(locks).map_err(|error| error.failure_reason())
}

fn load_typed<D>(
    file: &AtomicConfig,
    locks: &LockSet,
    decode: fn(&[u8]) -> Result<D, Failure>,
) -> StoreLoad<D> {
    match read(file, locks) {
        Ok(Loaded::Primary { bytes, snapshot }) => match decode(&bytes) {
            Ok(document) => {
                let mut gate = PersistAfterLoad::default();
                gate.arm(snapshot);
                StoreLoad::Document(document, gate)
            }
            Err(failure) => StoreLoad::Failed(failure),
        },
        Ok(Loaded::FirstRun { snapshot }) => {
            let mut gate = PersistAfterLoad::default();
            gate.arm(snapshot);
            StoreLoad::FirstRun(gate)
        }
        Ok(Loaded::RecoveryNeeded) => {
            StoreLoad::Failed(Failure::reason(FailureReason::RecoveryNeeded))
        }
        Err(reason) => StoreLoad::Failed(Failure::reason(reason)),
    }
}

pub(crate) fn load_mixer(file: &AtomicConfig, locks: &LockSet) -> StoreLoad<MixerDocument> {
    load_typed(file, locks, decode_mixer)
}

pub(crate) fn load_profiles(file: &AtomicConfig, locks: &LockSet) -> StoreLoad<ProfilesDocument> {
    load_typed(file, locks, decode_profiles)
}

pub(crate) fn load_settings(
    file: &AtomicConfig,
    locks: &LockSet,
) -> StoreLoad<AppSettingsDocument> {
    load_typed(file, locks, decode_settings)
}

/// The codec and the wire budgets on the bytes of `store`'s file (a primary,
/// or a `.bak` a check or a restore validates). The item budget runs
/// first, inside the codec's parse, before the tree is built.
///
/// `store` must be one of [`STORES`]; any other store is refused with
/// `bounds`, as no audiod load accepts it.
pub(crate) fn decode(store: Store, bytes: &[u8]) -> Result<Decoded, Failure> {
    match store {
        Store::Mixer => decode_mixer(bytes).map(Decoded::Mixer),
        Store::MixerProfiles => decode_profiles(bytes).map(Decoded::Profiles),
        Store::AppSettings => decode_settings(bytes).map(Decoded::App),
        _ => Err(Failure::reason(FailureReason::Bounds)),
    }
}

/// Typed `mixer.toml` steps 3–7. Startup uses this directly so a wrong
/// decoder/store pairing is representable as an error, never `unreachable!`.
pub(crate) fn decode_mixer(bytes: &[u8]) -> Result<MixerDocument, Failure> {
    let document = MixerDocument::parse(bytes).map_err(|error| Failure::codec(&error))?;
    check_mixer_load(document.model()).map_err(|error| Failure::wire(error, ""))?;
    let pins = document.discarded_system_pins();
    if !pins.is_empty() {
        // The System channel holds no pins.
        // The same bytes may be the primary or its `.bak` (a check or a
        // restore validates the backup through this decoder).
        tracing::warn!(
            store = "mixer",
            ?pins,
            "discarded the pins of the System channel, which holds none, from mixer.toml or its backup"
        );
    }
    Ok(document)
}

/// Typed `mixer-profiles.toml` steps 3–7.
pub(crate) fn decode_profiles(bytes: &[u8]) -> Result<ProfilesDocument, Failure> {
    let document = ProfilesDocument::parse(bytes).map_err(|error| Failure::codec(&error))?;
    check_profiles_load(document.profiles()).map_err(|failure| {
        Failure::wire(
            failure.error,
            &format!("profiles[{}].snapshot.", failure.profile),
        )
    })?;
    let pins = document.discarded_system_pins();
    if !pins.is_empty() {
        // The System channel holds no pins.
        // The same bytes may be the primary or its `.bak` (a check or a
        // restore validates the backup through this decoder).
        tracing::warn!(
            store = "mixer_profiles",
            ?pins,
            "discarded the pins of the System channel, which holds none, from mixer-profiles.toml or its backup"
        );
    }
    Ok(document)
}

/// Typed `app.toml` steps 3–7 (this store has no mixer wire budget).
pub(crate) fn decode_settings(bytes: &[u8]) -> Result<AppSettingsDocument, Failure> {
    AppSettingsDocument::parse(bytes).map_err(|error| Failure::codec(&error))
}

/// A codec's [`LoadReason`] as the failure class it reports.
fn load_reason(reason: LoadReason) -> FailureReason {
    match reason {
        LoadReason::Syntax => FailureReason::Syntax,
        LoadReason::Version => FailureReason::Version,
        LoadReason::Size => FailureReason::Size,
        LoadReason::Identity => FailureReason::Identity,
        LoadReason::Reference => FailureReason::Reference,
        // `LoadReason` is non-exhaustive: a class this build does not know is
        // still a refused value (`bounds`), never a pass.
        _ => FailureReason::Bounds,
    }
}

#[cfg(test)]
mod tests;
