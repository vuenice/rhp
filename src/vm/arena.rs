//! # Request-Scoped Arena Allocation (Bump Allocator)
//!
//! Provides high-performance, request-scoped memory allocation for worker threads
//! and fibers with instantaneous, zero-overhead $O(1)$ cleanup upon request completion.
//!
//! Key Architecture Guarantees:
//! - **Zero GC Pauses**: Memory allocated during a request is not traversed or traced.
//! - **$O(1)$ Instantaneous Drop**: Dropping/resetting the arena resets bump pointers to offset 0,
//!   instantly reclaiming all temporary strings, arrays, and objects in a single CPU instruction.
//! - **Buffer Reuse**: Committed virtual memory chunks remain allocated across requests,
//!   eliminating kernel syscalls and memory fragmentation for subsequent HTTP requests.
//! - **Resource DropList**: External operating system resources (file descriptors, sockets,
//!   uncommitted DB transactions) are tracked and explicitly cleaned up, while pure data memory
//!   is wiped in bulk.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicUsize, Ordering};

use indexmap::IndexMap;

use crate::vm::value::PhpValue;

/// Default capacity for each arena chunk (64 KB).
pub const DEFAULT_ARENA_CHUNK_SIZE: usize = 64 * 1024;

// Global atomic telemetry counters for arena metrics across all worker threads.
static ARENA_CURRENT_ALLOCATED: AtomicUsize = AtomicUsize::new(0);
static ARENA_PEAK_ALLOCATED: AtomicUsize = AtomicUsize::new(0);
static ARENA_TOTAL_CAPACITY: AtomicUsize = AtomicUsize::new(0);
static ARENA_TOTAL_RESETS: AtomicUsize = AtomicUsize::new(0);

/// Telemetry metrics for the request arena.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestArenaStats {
    /// Currently allocated bytes in the active request arena.
    pub allocated_bytes: usize,
    /// Peak allocated bytes across request executions.
    pub peak_bytes: usize,
    /// Total pre-allocated chunk capacity in bytes.
    pub capacity_bytes: usize,
    /// Total number of instantaneous O(1) arena drops/resets executed.
    pub reset_count: usize,
    /// Number of pre-allocated memory chunks.
    pub chunk_count: usize,
}

impl RequestArenaStats {
    /// Convert metrics into a subtyped RHP Dictionary for script consumption (`Memory::arenaStats()`).
    pub fn to_dict(&self) -> PhpValue {
        let mut map = IndexMap::new();
        map.insert(
            "allocated_bytes".to_string(),
            PhpValue::Int(self.allocated_bytes as i64),
        );
        map.insert(
            "peak_bytes".to_string(),
            PhpValue::Int(self.peak_bytes as i64),
        );
        map.insert(
            "capacity_bytes".to_string(),
            PhpValue::Int(self.capacity_bytes as i64),
        );
        map.insert(
            "reset_count".to_string(),
            PhpValue::Int(self.reset_count as i64),
        );
        map.insert(
            "chunk_count".to_string(),
            PhpValue::Int(self.chunk_count as i64),
        );
        map.insert("zero_gc_drop".to_string(), PhpValue::Bool(true));
        PhpValue::dict_from_map(map)
    }
}

/// Statistics recorded upon dropping a request arena.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestDropStats {
    /// Total bytes reclaimed by this drop.
    pub bytes_reclaimed: usize,
    /// Lifetime reset count for this arena.
    pub reset_count: usize,
    /// Total resources closed via DropList.
    pub resources_closed: usize,
}

/// Savepoint marker for nested memory scopes (`Memory::scope()`).
#[derive(Debug, Clone, Copy)]
pub struct ArenaMarker {
    pub chunk_idx: usize,
    pub offset: usize,
    pub allocated_bytes: usize,
}

/// Request-scoped bump allocator bound to a worker VM's request lifecycle.
pub struct RequestArena {
    /// Pre-allocated continuous memory buffers (uninitialized until written).
    /// Each chunk is boxed so its heap address never moves if `chunks` grows.
    chunks: RefCell<Vec<Box<[std::mem::MaybeUninit<u8>]>>>,
    /// Current active chunk index.
    current_chunk: Cell<usize>,
    /// Current bump offset within the active chunk.
    offset: Cell<usize>,
    /// Standard size for newly allocated chunks.
    chunk_size: usize,
    /// Total bytes currently allocated during this request.
    allocated_bytes: Cell<usize>,
    /// High-water mark of allocated bytes for this arena instance.
    peak_bytes: Cell<usize>,
    /// Total number of O(1) request drops executed by this arena.
    reset_count: Cell<usize>,
    /// Destructor hooks for non-memory external resources.
    drop_list: RefCell<Vec<Box<dyn FnOnce() + Send>>>,
}

impl Default for RequestArena {
    fn default() -> Self {
        Self::new()
    }
}

impl RequestArena {
    #[inline]
    fn alloc_uninit_chunk(len: usize) -> Box<[std::mem::MaybeUninit<u8>]> {
        let mut chunk = Vec::with_capacity(len);
        // SAFETY: `MaybeUninit<u8>` requires no initialization; callers only read bytes they wrote.
        unsafe { chunk.set_len(len) };
        chunk.into_boxed_slice()
    }

    /// Create a new request arena pre-seeded with a default chunk.
    pub fn new() -> Self {
        Self::with_chunk_size(DEFAULT_ARENA_CHUNK_SIZE)
    }

    /// Create a new request arena with a customized chunk size.
    pub fn with_chunk_size(chunk_size: usize) -> Self {
        let initial_chunk = Self::alloc_uninit_chunk(chunk_size);

        ARENA_TOTAL_CAPACITY.fetch_add(chunk_size, Ordering::Relaxed);

        Self {
            chunks: RefCell::new(vec![initial_chunk]),
            current_chunk: Cell::new(0),
            offset: Cell::new(0),
            chunk_size,
            allocated_bytes: Cell::new(0),
            peak_bytes: Cell::new(0),
            reset_count: Cell::new(0),
            drop_list: RefCell::new(Vec::new()),
        }
    }

    /// Total capacity across all pre-allocated chunks.
    pub fn capacity(&self) -> usize {
        self.chunks.borrow().iter().map(|c| c.len()).sum()
    }

    /// Bytes currently allocated in the current request.
    pub fn allocated_bytes(&self) -> usize {
        self.allocated_bytes.get()
    }

    /// Peak bytes allocated across requests.
    pub fn peak_bytes(&self) -> usize {
        self.peak_bytes.get()
    }

    /// Total number of O(1) drops executed.
    pub fn reset_count(&self) -> usize {
        self.reset_count.get()
    }

    /// Pre-allocate raw aligned memory within the arena.
    pub fn alloc(&self, size: usize, align: usize) -> *mut u8 {
        if size == 0 {
            return std::ptr::null_mut();
        }

        let align = align.max(1);
        let align_mask = align - 1;
        let aligned_offset = (self.offset.get() + align_mask) & !align_mask;

        let mut chunks = self.chunks.borrow_mut();
        let cur = self.current_chunk.get();

        if aligned_offset
            .checked_add(size)
            .is_some_and(|end| end <= chunks[cur].len())
        {
            // SAFETY: `aligned_offset + size <= chunk.len()`, so `add(aligned_offset)` stays in-bounds.
            let ptr = unsafe { chunks[cur].as_mut_ptr().cast::<u8>().add(aligned_offset) };
            self.offset.set(aligned_offset + size);
            self.record_alloc(size);
            return ptr;
        }

        // Advance past any reused chunks that are too small for `size` (aligned to `align` at offset 0).
        let mut next = cur + 1;
        while next < chunks.len() && chunks[next].len() < size {
            next += 1;
        }

        if next >= chunks.len() {
            let new_size = self.chunk_size.max(size);
            let new_chunk = Self::alloc_uninit_chunk(new_size);
            ARENA_TOTAL_CAPACITY.fetch_add(new_size, Ordering::Relaxed);
            chunks.push(new_chunk);
        }

        self.current_chunk.set(next);
        let ptr = chunks[next].as_mut_ptr().cast::<u8>();
        self.offset.set(size);
        self.record_alloc(size);
        ptr
    }

    /// Allocate and copy a byte slice into the arena, borrowing from `self`.
    pub fn alloc_bytes(&self, bytes: &[u8]) -> &[u8] {
        if bytes.is_empty() {
            return &[];
        }
        let ptr = self.alloc(bytes.len(), 1);
        // SAFETY: `alloc(bytes.len(), 1)` returns a valid writable buffer of `bytes.len()` bytes
        // owned by a boxed chunk in `self` that does not overlap `bytes` and does not move while `&self` is borrowed.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
            std::slice::from_raw_parts(ptr, bytes.len())
        }
    }

    /// Allocate and copy a string slice into the arena, borrowing from `self`.
    pub fn alloc_str(&self, s: &str) -> &str {
        let bytes = self.alloc_bytes(s.as_bytes());
        // SAFETY: `bytes` was copied verbatim from valid UTF-8 `&str`.
        unsafe { std::str::from_utf8_unchecked(bytes) }
    }

    /// Register a non-memory resource cleanup hook (e.g. database rollback, file descriptor).
    pub fn register_resource_drop(&mut self, cleanup: impl FnOnce() + Send + 'static) {
        self.drop_list.borrow_mut().push(Box::new(cleanup));
    }

    /// Capture an arena marker for scoped sub-allocation (`Memory::scope()`).
    pub fn mark(&self) -> ArenaMarker {
        ArenaMarker {
            chunk_idx: self.current_chunk.get(),
            offset: self.offset.get(),
            allocated_bytes: self.allocated_bytes.get(),
        }
    }

    /// Roll back allocations to a previous marker ($O(1)$ scoped deallocation).
    pub fn reset_to_marker(&mut self, marker: ArenaMarker) -> usize {
        let cur_alloc = self.allocated_bytes.get();
        let reclaimed = cur_alloc.saturating_sub(marker.allocated_bytes);
        let max_idx = self.chunks.borrow().len().saturating_sub(1);
        self.current_chunk.set(marker.chunk_idx.min(max_idx));
        self.offset.set(marker.offset);
        self.allocated_bytes.set(marker.allocated_bytes);
        ARENA_CURRENT_ALLOCATED.fetch_sub(reclaimed, Ordering::Relaxed);
        reclaimed
    }

    /// The Instantaneous $O(1)$ Drop Mechanism:
    ///
    /// The moment the request finishes and the response is flushed to the client,
    /// the entire arena is dropped in a single operation:
    /// 1. Runs non-memory resource drops (files, DB transactions).
    /// 2. Resets bump pointers to 0.
    /// 3. Retains pre-allocated virtual memory buffers for the next incoming request.
    pub fn drop_request(&mut self) -> RequestDropStats {
        let mut drop_list = self.drop_list.borrow_mut();
        let resources_closed = drop_list.len();
        // 1. Run external resource drops
        for cleanup in drop_list.drain(..) {
            cleanup();
        }

        let bytes_reclaimed = self.allocated_bytes.get();

        // 2. Instantaneous O(1) Pointer Reset
        self.current_chunk.set(0);
        self.offset.set(0);
        self.allocated_bytes.set(0);
        let resets = self.reset_count.get() + 1;
        self.reset_count.set(resets);

        // Update atomic counters
        ARENA_CURRENT_ALLOCATED.store(0, Ordering::Relaxed);
        ARENA_TOTAL_RESETS.fetch_add(1, Ordering::Relaxed);

        RequestDropStats {
            bytes_reclaimed,
            reset_count: resets,
            resources_closed,
        }
    }

    /// Get current telemetry statistics for this arena.
    pub fn stats(&self) -> RequestArenaStats {
        RequestArenaStats {
            allocated_bytes: self.allocated_bytes.get(),
            peak_bytes: self.peak_bytes.get(),
            capacity_bytes: self.capacity(),
            reset_count: self.reset_count.get(),
            chunk_count: self.chunks.borrow().len(),
        }
    }

    #[inline]
    fn record_alloc(&self, bytes: usize) {
        let new_alloc = self.allocated_bytes.get() + bytes;
        self.allocated_bytes.set(new_alloc);
        if new_alloc > self.peak_bytes.get() {
            self.peak_bytes.set(new_alloc);
        }

        ARENA_CURRENT_ALLOCATED.fetch_add(bytes, Ordering::Relaxed);

        // Update global peak
        let mut cur_peak = ARENA_PEAK_ALLOCATED.load(Ordering::Relaxed);
        while new_alloc > cur_peak {
            match ARENA_PEAK_ALLOCATED.compare_exchange_weak(
                cur_peak,
                new_alloc,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => cur_peak = actual,
            }
        }
    }
}

impl Drop for RequestArena {
    fn drop(&mut self) {
        let cap = self.capacity();
        ARENA_TOTAL_CAPACITY.fetch_sub(cap, Ordering::Relaxed);
        for cleanup in self.drop_list.borrow_mut().drain(..) {
            cleanup();
        }
    }
}

/// Retrieve global telemetry statistics for all active arenas.
pub fn get_global_arena_stats() -> RequestArenaStats {
    RequestArenaStats {
        allocated_bytes: ARENA_CURRENT_ALLOCATED.load(Ordering::Relaxed),
        peak_bytes: ARENA_PEAK_ALLOCATED.load(Ordering::Relaxed),
        capacity_bytes: ARENA_TOTAL_CAPACITY.load(Ordering::Relaxed),
        reset_count: ARENA_TOTAL_RESETS.load(Ordering::Relaxed),
        chunk_count: 1,
    }
}

/// Reset global arena telemetry counters (for test isolation).
pub fn reset_global_arena_stats() {
    ARENA_CURRENT_ALLOCATED.store(0, Ordering::Relaxed);
    ARENA_PEAK_ALLOCATED.store(0, Ordering::Relaxed);
    ARENA_TOTAL_CAPACITY.store(0, Ordering::Relaxed);
    ARENA_TOTAL_RESETS.store(0, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_alloc_skips_undersized_reused_chunk() {
        let mut arena = RequestArena::with_chunk_size(64);
        let _ = arena.alloc_bytes(&[1u8; 48]);
        let _ = arena.alloc_bytes(&[2u8; 48]);
        arena.drop_request();

        // Fill chunk 0 so `alloc` must advance to chunk 1 (which is 64 bytes),
        // then request 128 bytes — must skip chunk 1 and allocate a 128-byte chunk.
        let _ = arena.alloc_bytes(&[3u8; 48]);
        let big = arena.alloc_bytes(&[4u8; 128]);
        assert_eq!(big.len(), 128);
        assert!(big.iter().all(|&b| b == 4));
    }

    #[test]
    fn test_alloc_respects_alignment() {
        let arena = RequestArena::with_chunk_size(256);
        let _ = arena.alloc(1, 1);
        let p = arena.alloc(16, 16);
        assert_eq!((p as usize) % 16, 0);
    }
}

