use std::hash::Hash;

use lru::LruCache;

/// Default cache bounds. Both caches are byte-accounted as well as bounded
/// by entry count, so unusually large future surfaces cannot defeat the cap.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CacheLimits {
    /// Completed key/segment compositions.
    pub composed_bytes: usize,
    /// Themed Deck-Key/glyph rasters.
    pub glyph_bytes: usize,
}

impl Default for CacheLimits {
    fn default() -> Self {
        Self {
            composed_bytes: 32 * 1024 * 1024,
            glyph_bytes: 16 * 1024 * 1024,
        }
    }
}

/// A stable caller-owned key for one immutable composition snapshot.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct CompositionKey(pub [u8; 32]);

/// Observable cache accounting used by tests and diagnostics.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CacheStats {
    pub entries: usize,
    pub bytes: usize,
    pub byte_limit: usize,
}

pub(crate) struct ByteLru<K, V> {
    entries: LruCache<K, Weighted<V>>,
    bytes: usize,
    byte_limit: usize,
    entry_limit: usize,
}

struct Weighted<V> {
    value: V,
    bytes: usize,
}

impl<K: Hash + Eq, V> ByteLru<K, V> {
    pub(crate) fn new(byte_limit: usize, entry_limit: usize) -> Self {
        Self {
            entries: LruCache::unbounded(),
            bytes: 0,
            byte_limit,
            entry_limit,
        }
    }

    pub(crate) fn get(&mut self, key: &K) -> Option<&V> {
        self.entries.get(key).map(|weighted| &weighted.value)
    }

    pub(crate) fn put(&mut self, key: K, value: V, bytes: usize) {
        if let Some(previous) = self.entries.put(key, Weighted { value, bytes }) {
            self.bytes = self.bytes.saturating_sub(previous.bytes);
        }
        self.bytes = self.bytes.saturating_add(bytes);
        while self.bytes > self.byte_limit || self.entries.len() > self.entry_limit {
            let Some((_key, removed)) = self.entries.pop_lru() else {
                self.bytes = 0;
                break;
            };
            self.bytes = self.bytes.saturating_sub(removed.bytes);
        }
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }

    pub(crate) fn stats(&self) -> CacheStats {
        CacheStats {
            entries: self.entries.len(),
            bytes: self.bytes,
            byte_limit: self.byte_limit,
        }
    }
}
