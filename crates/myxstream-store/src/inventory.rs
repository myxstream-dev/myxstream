//! Store-layer facts about the inventory, keyed by the core
//! [`Store`] list (which owns the names, paths and owners).

use myxstream_core::roots::inventory::Store;

const KIB: u64 = 1024;
const MIB: u64 = 1024 * KIB;

/// The byte cap of one file of `store`: the primary, its `.bak` and
/// its `<file>.failed-<Id>` copies. For `packages` and `runtimes` it is the
/// cap of each `installation.json` and `integrity.json` record.
#[must_use]
pub const fn byte_cap(store: Store) -> u64 {
    match store {
        Store::Mixer => 4 * MIB,
        Store::MixerProfiles => 6 * MIB,
        Store::DeckdPresentation | Store::DeckdSettings => 4 * KIB,
        Store::AppSettings | Store::DeviceSettings => 64 * KIB,
        Store::DeckState => 64 * MIB,
        Store::PluginSettings => 9 * MIB,
        Store::AssetIndex | Store::CacheIndex => 16 * MIB,
    }
}
