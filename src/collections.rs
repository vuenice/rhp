//! High-performance collections and fast non-cryptographic hashing primitives.
//!
//! Inspired by Bun's `bun_hash` and `bun_collections`:
//! - Internal compiler, IR, type-system, and VM symbol tables use `FxHashMap` / `FxHashSet`
//!   (`rustc_hash`) instead of SipHash-1-3 (`std::collections::HashMap`).
//! - Insertion-ordered internal maps use `FxIndexMap` / `FxIndexSet` (`indexmap` + `FxBuildHasher`).
//! - Reusable object pools (`ObjectPool<T>`) eliminate repeated heap allocations on hot paths.
//!
//! Note: User-facing hash maps (`PhpValue::HashMap`, `PhpValue::Dict`) keep randomized
//! hashing where untrusted keys may be inserted to preserve HashDoS resistance.

pub use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet, FxHasher};

/// Insertion-ordered map using fast non-cryptographic `FxBuildHasher`.
pub type FxIndexMap<K, V> = indexmap::IndexMap<K, V, FxBuildHasher>;

/// Insertion-ordered set using fast non-cryptographic `FxBuildHasher`.
pub type FxIndexSet<T> = indexmap::IndexSet<T, FxBuildHasher>;

/// Construct an empty [`FxIndexMap`].
#[inline]
pub fn fx_index_map<K, V>() -> FxIndexMap<K, V> {
    indexmap::IndexMap::with_hasher(FxBuildHasher)
}

/// Construct an empty [`FxIndexMap`] with pre-allocated capacity.
#[inline]
pub fn fx_index_map_with_capacity<K, V>(capacity: usize) -> FxIndexMap<K, V> {
    indexmap::IndexMap::with_capacity_and_hasher(capacity, FxBuildHasher)
}

/// Construct an empty [`FxIndexSet`].
#[inline]
pub fn fx_index_set<T>() -> FxIndexSet<T> {
    indexmap::IndexSet::with_hasher(FxBuildHasher)
}

/// Bounded free-list pool for reusing heap-allocated objects (buffers, scratch vecs,
/// parser states) across requests or iterations without hitting the global allocator.
pub struct ObjectPool<T> {
    idle: Vec<T>,
    max_cached: usize,
}

impl<T> ObjectPool<T> {
    /// Create a new pool retaining at most `max_cached` idle instances.
    #[inline]
    pub fn new(max_cached: usize) -> Self {
        Self {
            idle: Vec::with_capacity(max_cached.min(64)),
            max_cached,
        }
    }

    /// Pop a pooled instance or construct a fresh one with `init`.
    #[inline]
    pub fn acquire_with(&mut self, init: impl FnOnce() -> T) -> T {
        self.idle.pop().unwrap_or_else(init)
    }

    /// Return an instance to the pool, resetting it via `reset` first.
    /// If the pool is already at capacity, `item` is dropped immediately.
    #[inline]
    pub fn release_with(&mut self, mut item: T, reset: impl FnOnce(&mut T)) {
        if self.idle.len() < self.max_cached {
            reset(&mut item);
            self.idle.push(item);
        }
    }

    /// Number of idle objects currently cached in the pool.
    #[inline]
    pub fn len(&self) -> usize {
        self.idle.len()
    }

    /// Returns `true` if no idle objects are cached.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.idle.is_empty()
    }

    /// Clear all cached instances.
    #[inline]
    pub fn clear(&mut self) {
        self.idle.clear();
    }
}

impl<T: Default> ObjectPool<T> {
    /// Pop a pooled instance or construct `T::default()`.
    #[inline]
    pub fn acquire(&mut self) -> T {
        self.idle.pop().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fx_index_map_preserves_insertion_order() {
        let mut map = fx_index_map();
        map.insert("b", 2);
        map.insert("a", 1);
        map.insert("c", 3);
        let keys: Vec<_> = map.keys().copied().collect();
        assert_eq!(keys, vec!["b", "a", "c"]);
    }

    #[test]
    fn test_object_pool_reuse_and_bound() {
        let mut pool: ObjectPool<Vec<u8>> = ObjectPool::new(2);
        let mut v1 = pool.acquire();
        v1.extend_from_slice(b"hello");
        let cap1 = v1.capacity();

        pool.release_with(v1, |v| v.clear());
        assert_eq!(pool.len(), 1);

        let v2 = pool.acquire();
        assert!(v2.is_empty());
        assert_eq!(v2.capacity(), cap1);

        // Respects max_cached bound
        pool.release_with(Vec::new(), |v| v.clear());
        pool.release_with(Vec::new(), |v| v.clear());
        pool.release_with(Vec::new(), |v| v.clear());
        assert_eq!(pool.len(), 2);
    }
}
