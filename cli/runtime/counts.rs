//! Counting a program's memory work: `BURI_RT_COUNTS=1`.
//!
//! A program run with `BURI_RT_COUNTS=1` set prints one line to standard
//! error on the way out:
//!
//! ```text
//! buri counts: allocations=1204 copies=3 copied-bytes=96 map-copies=1
//! ```
//!
//! * `allocations`: heap blocks allocated, the heap's own total.
//! * `copies`: fresh blocks the runtime filled from a value it couldn't change
//!   in place. That's an append, insert, replace or removal on a shared list,
//!   a concatenation onto a shared string, and a scope's copy out.
//! * `copied-bytes`: the bytes those copies took from the values they copied.
//! * `map-copies`: writes to a `core/map` map something else held, each of
//!   which copied the map's entries. Each is also one of `copies`.
//!
//! A release build also open-codes string concatenation, so only a dev build
//! counts copies of shared strings.
//!
//! Retains and releases are counted only by a toolchain built with
//! `--features rc-counts`, which only the instruction benchmark turns on. Its
//! release builds made with `BURI_RC_COUNTS=1` add one to `buri_rt_retains` or
//! `buri_rt_releases` at every retain and release their own code makes, and
//! the line ends ` retains=… releases=…`. The runtime's own retains, and a dev
//! build's, aren't counted, and a program that counted none prints neither.
//!
//! **Off costs a shipped program nothing.** A copy allocates through
//! [`crate::memory::alloc_copy`], whose fast path is `buri_rt_alloc`'s. Only a
//! cache miss asks whether counting is on. Counting sets a bit in the heap's
//! gate, so that every allocation takes the miss path and every copy is seen.

use std::sync::atomic::{AtomicU64, Ordering};

/// Copies counted, and the bytes they copied.
static COPIES: AtomicU64 = AtomicU64::new(0);
static COPIED_BYTES: AtomicU64 = AtomicU64::new(0);

/// Map entries copied, counted whether or not counting is on: one add on a
/// path that already allocates and copies every entry.
static MAP_COPIES: AtomicU64 = AtomicU64::new(0);

/// Retains and releases, which only `rc-counts` code adds to.
#[cfg(feature = "rc-counts")]
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
pub static buri_rt_retains: AtomicU64 = AtomicU64::new(0);
#[cfg(feature = "rc-counts")]
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
pub static buri_rt_releases: AtomicU64 = AtomicU64::new(0);

/// Whether this process was asked to count.
pub(crate) fn asked() -> bool {
    crate::memory::env_eq(c"BURI_RT_COUNTS", b"1")
}

/// A copy of `bytes` bytes, seen while counting.
pub(crate) fn copied(bytes: usize) {
    COPIES.fetch_add(1, Ordering::Relaxed);
    COPIED_BYTES.fetch_add(bytes as u64, Ordering::Relaxed);
}

/// A map's entries copied because something else held them.
pub(crate) fn map_copied() {
    MAP_COPIES.fetch_add(1, Ordering::Relaxed);
}

/// Prints the counts. Registered with `atexit` when counting starts.
pub(crate) extern "C" fn report() {
    crate::host::buri_rt_flush();
    let allocs = crate::memory::HeapDigits::of(crate::memory::allocated_blocks());
    let copies = crate::memory::HeapDigits::of(COPIES.load(Ordering::Relaxed));
    let copied_bytes = crate::memory::HeapDigits::of(COPIED_BYTES.load(Ordering::Relaxed));
    let map_copies = crate::memory::HeapDigits::of(MAP_COPIES.load(Ordering::Relaxed));
    crate::overflow::write_all(2, b"buri counts: allocations=");
    crate::overflow::write_all(2, allocs.as_bytes());
    crate::overflow::write_all(2, b" copies=");
    crate::overflow::write_all(2, copies.as_bytes());
    crate::overflow::write_all(2, b" copied-bytes=");
    crate::overflow::write_all(2, copied_bytes.as_bytes());
    crate::overflow::write_all(2, b" map-copies=");
    crate::overflow::write_all(2, map_copies.as_bytes());
    #[cfg(feature = "rc-counts")]
    {
        let retains = buri_rt_retains.load(Ordering::Relaxed);
        let releases = buri_rt_releases.load(Ordering::Relaxed);
        if retains != 0 || releases != 0 {
            let r = crate::memory::HeapDigits::of(retains);
            let d = crate::memory::HeapDigits::of(releases);
            crate::overflow::write_all(2, b" retains=");
            crate::overflow::write_all(2, r.as_bytes());
            crate::overflow::write_all(2, b" releases=");
            crate::overflow::write_all(2, d.as_bytes());
        }
    }
    crate::overflow::write_all(2, b"\n");
}
