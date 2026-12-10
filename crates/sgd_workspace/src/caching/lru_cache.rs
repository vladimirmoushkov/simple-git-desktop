//! Port of `Caching/LruCache.cs`.
//!
//! Thread-safe least-recently-used cache bounded by entry count and estimated bytes.
//!
//! Deviations: values are returned by clone (`V: Clone`; store an `Arc` for big values), and the key's equality is its
//! `Eq`/`Hash` (C#'s optional `IEqualityComparer` becomes a key wrapper where a caller needs one).

use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;
use std::sync::Mutex;

type SizeOf<V> = Box<dyn Fn(&V) -> i64 + Send + Sync>;

struct Entry<V> {
    value: V,
    bytes: i64,
    /// The recency stamp: the entry's key in `order`.
    stamp: u64,
}

struct State<K, V> {
    map: HashMap<K, Entry<V>>,
    /// Stamp -> key, oldest first; the smallest stamp is the least recently used.
    order: BTreeMap<u64, K>,
    next_stamp: u64,
    bytes: i64,
}

/// C#: `LruCache<TKey, TValue>`.
pub struct LruCache<K, V> {
    max_entries: usize,
    max_bytes: i64,
    size: SizeOf<V>,
    state: Mutex<State<K, V>>,
}

impl<K: Hash + Eq + Clone, V: Clone> LruCache<K, V> {
    /// A cache of at most `max_entries` entries (at least 1) and no byte limit.
    pub fn new(max_entries: usize) -> Self {
        Self::with_limits(max_entries, i64::MAX, |_| 0)
    }

    /// A cache bounded by entries and by `max_bytes` of `size(value)` (C#'s `maxBytes` and `size` arguments).
    ///
    /// # Panics
    /// When `max_entries` is 0 (C#: `ArgumentOutOfRangeException`).
    pub fn with_limits(max_entries: usize, max_bytes: i64, size: impl Fn(&V) -> i64 + Send + Sync + 'static) -> Self {
        assert!(max_entries >= 1, "max_entries must be at least 1");
        Self {
            max_entries,
            max_bytes,
            size: Box::new(size),
            state: Mutex::new(State { map: HashMap::new(), order: BTreeMap::new(), next_stamp: 0, bytes: 0 }),
        }
    }

    pub fn max_entries(&self) -> usize {
        self.max_entries
    }

    pub fn max_bytes(&self) -> i64 {
        self.max_bytes
    }

    pub fn count(&self) -> usize {
        self.state.lock().unwrap().map.len()
    }

    pub fn bytes(&self) -> i64 {
        self.state.lock().unwrap().bytes
    }

    /// The cached value, which becomes the most recently used.
    pub fn try_get(&self, key: &K) -> Option<V> {
        let mut state = self.state.lock().unwrap();
        let State { map, order, next_stamp, .. } = &mut *state;
        let entry = map.get_mut(key)?;
        order.remove(&entry.stamp);
        entry.stamp = *next_stamp;
        *next_stamp += 1;
        order.insert(entry.stamp, key.clone());
        Some(entry.value.clone())
    }

    pub fn set(&self, key: K, value: V) {
        let bytes = (self.size)(&value).max(0);
        let mut state = self.state.lock().unwrap();
        if let Some(existing) = state.map.remove(&key) {
            state.order.remove(&existing.stamp);
            state.bytes -= existing.bytes;
        }
        // An entry larger than the whole budget is not retained.
        if bytes > self.max_bytes {
            return;
        }
        let stamp = state.next_stamp;
        state.next_stamp += 1;
        state.order.insert(stamp, key.clone());
        state.map.insert(key, Entry { value, bytes, stamp });
        state.bytes += bytes;
        while state.map.len() > self.max_entries || state.bytes > self.max_bytes {
            let Some((_, oldest)) = state.order.pop_first() else { break };
            if let Some(removed) = state.map.remove(&oldest) {
                state.bytes -= removed.bytes;
            }
        }
    }

    pub fn remove(&self, key: &K) -> bool {
        let mut state = self.state.lock().unwrap();
        let Some(entry) = state.map.remove(key) else { return false };
        state.order.remove(&entry.stamp);
        state.bytes -= entry.bytes;
        true
    }

    pub fn clear(&self) {
        let mut state = self.state.lock().unwrap();
        state.map.clear();
        state.order.clear();
        state.bytes = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // C#: LruCacheTests.
    #[test]
    fn evicts_least_recently_used_entry_beyond_the_entry_limit() {
        let cache = LruCache::<String, i32>::new(2);
        cache.set("a".into(), 1);
        cache.set("b".into(), 2);
        assert!(cache.try_get(&"a".into()).is_some()); // a is now most recent
        cache.set("c".into(), 3);

        assert!(cache.try_get(&"a".into()).is_some());
        assert!(cache.try_get(&"b".into()).is_none());
        assert!(cache.try_get(&"c".into()).is_some());
    }

    #[test]
    fn evicts_until_under_the_byte_limit_and_drops_oversized_entries() {
        let cache = LruCache::<String, Vec<u8>>::with_limits(10, 100, |value| value.len() as i64);
        cache.set("a".into(), vec![0; 40]);
        cache.set("b".into(), vec![0; 40]);
        cache.set("c".into(), vec![0; 40]);
        assert!(cache.try_get(&"a".into()).is_none());
        assert_eq!(cache.bytes(), 80);

        cache.set("huge".into(), vec![0; 500]);
        assert!(cache.try_get(&"huge".into()).is_none());
        assert_eq!(cache.count(), 2);
    }

    // Not in the C# tests: replacing, removing and clearing keep the byte count right.
    #[test]
    fn replacing_removing_and_clearing_keep_the_counts() {
        let cache = LruCache::<&str, Vec<u8>>::with_limits(10, 1000, |value| value.len() as i64);
        cache.set("a", vec![0; 10]);
        cache.set("a", vec![0; 30]);
        assert_eq!((cache.count(), cache.bytes()), (1, 30));
        // An oversized replacement drops the old entry too, as in C#.
        cache.set("a", vec![0; 2000]);
        assert_eq!((cache.count(), cache.bytes()), (0, 0));
        cache.set("a", vec![0; 5]);
        cache.set("b", vec![0; 5]);
        assert!(cache.remove(&"a"));
        assert!(!cache.remove(&"a"));
        assert_eq!((cache.count(), cache.bytes()), (1, 5));
        cache.clear();
        assert_eq!((cache.count(), cache.bytes()), (0, 0));
    }
}
