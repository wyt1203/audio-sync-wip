#![forbid(unsafe_code)]
//! Library for the `audiosync-rs` demo/benchmark binary.

pub mod alloc_counter {
    use std::sync::atomic::{AtomicU64, Ordering};

    static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);

    /// Called by the binary's counting global allocator.
    #[inline]
    pub fn record_alloc() {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn allocations() -> u64 {
        ALLOCATIONS.load(Ordering::SeqCst)
    }

    #[inline]
    pub fn reset_allocations() {
        ALLOCATIONS.store(0, Ordering::SeqCst);
    }
}

pub mod audio_cmd;
pub mod bench;
pub mod demo;
pub mod discover_cli;
pub mod session_cli;
