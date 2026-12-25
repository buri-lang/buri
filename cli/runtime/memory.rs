//! Allocation, the 16-byte header, and the reference-count slow paths.
//!
//! The fast paths — `incref`, `decref`, and one day the size-class `alloc` —
//! are open-coded by both backends and never reach this file; what is here is
//! the block itself, the free path, drop-glue dispatch, and the non-inlined
//! forms the runtime uses on its own values.
#![expect(
    clippy::arithmetic_side_effects,
    reason = "the arithmetic here is the allocator's: a payload plus a fixed header, block and \
              byte counters bounded by what the process holds, ring positions taken modulo their \
              length, and offsets inside a stack mapping"
)]

use crate::abort::buri_rt_abort_oom;
use crate::allocator::valgrind;
use crate::sync::{Mutex, MutexGuard};
use std::alloc::{GlobalAlloc, Layout};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

/// Look up an environment variable via POSIX `getenv`, avoiding `std::env`
/// (which pulls `Vec`/`String`/`alloc` error paths into every binary).
pub(crate) fn env_bytes(name: &core::ffi::CStr) -> Option<&'static [u8]> {
    unsafe extern "C" {
        fn getenv(name: *const core::ffi::c_char) -> *const core::ffi::c_char;
    }
    // SAFETY: `name` is a valid NUL-terminated C string.
    let ptr = unsafe { getenv(name.as_ptr()) };
    if ptr.is_null() {
        return None;
    }
    // SAFETY: `getenv` returns a NUL-terminated string valid for the process.
    Some(unsafe { core::ffi::CStr::from_ptr(ptr) }.to_bytes())
}

/// Whether environment variable `name` is set to `want`.
pub(crate) fn env_eq(name: &core::ffi::CStr, want: &[u8]) -> bool {
    env_bytes(name) == Some(want)
}

/// The installed allocator, with the calling thread's heap looked up inline
/// rather than through the call `allocator::TaskAllocator` makes for it.
///
/// No memory entry switches threads, so no frame on these paths moves while
/// it holds the lookup. A path inlined into one that does would show in the
/// runtime test `no_frame_that_can_switch_threads_reads_a_thread_local`.
#[cfg(not(test))]
static BLOCKS: crate::allocator::Allocator = crate::allocator::Allocator;
/// A test build's installed allocator, which is the system's.
#[cfg(test)]
static BLOCKS: std::alloc::System = std::alloc::System;

#[inline(always)]
unsafe fn alloc(layout: Layout) -> *mut u8 {
    if maps(layout.size()) && growing() {
        return map_block(layout.size());
    }
    // SAFETY: the caller's contract, passed through.
    unsafe { BLOCKS.alloc(layout) }
}

#[inline(always)]
unsafe fn alloc_zeroed(layout: Layout) -> *mut u8 {
    // SAFETY: the caller's contract, passed through.
    unsafe { BLOCKS.alloc_zeroed(layout) }
}

#[inline(always)]
unsafe fn dealloc(p: *mut u8, layout: Layout) {
    if is_mapped(p, layout.size()) {
        // SAFETY: a block `alloc` mapped.
        return unsafe { unmap_block(p) };
    }
    // SAFETY: the caller's contract, passed through.
    unsafe { BLOCKS.dealloc(p, layout) }
}

/// [`dealloc`] of each block `next` yields until it yields null, every one
/// of `layout`.
#[inline(always)]
unsafe fn dealloc_each(layout: Layout, next: impl FnMut() -> *mut u8) {
    #[cfg(not(test))]
    {
        use crate::allocator::Allocator;
        // SAFETY: the caller's contract, passed through, and the heap is this
        // thread's.
        unsafe { Allocator::give_each(Allocator::heap(), layout.size(), next) }
    }
    #[cfg(test)]
    {
        let mut next = next;
        loop {
            let p = next();
            if p.is_null() {
                return;
            }
            // SAFETY: the caller's contract, passed through.
            unsafe { dealloc(p, layout) }
        }
    }
}

#[inline(always)]
unsafe fn realloc(p: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
    if !is_mapped(p, layout.size()) {
        // SAFETY: the caller's contract, passed through.
        return unsafe { BLOCKS.realloc(p, layout, new_size) };
    }
    // SAFETY: the caller's contract, passed through.
    unsafe { realloc_mapped(p, layout, new_size) }
}

/// [`realloc`] of a mapped block: a new block, a copy and a free.
///
/// # Safety
/// As [`GlobalAlloc::realloc`].
#[cold]
#[inline(never)]
unsafe fn realloc_mapped(p: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
    // SAFETY: the caller's contract makes this a valid layout.
    let new = unsafe { Layout::from_size_align_unchecked(new_size, layout.align()) };
    // SAFETY: a non-zero size.
    let q = unsafe { alloc(new) };
    if !q.is_null() {
        // SAFETY: both blocks hold the smaller size, and they are distinct.
        unsafe {
            std::ptr::copy_nonoverlapping(p, q, layout.size().min(new_size));
            dealloc(p, layout);
        }
    }
    q
}

// ---------------------------------------------------------------------------
// Mapped blocks
// ---------------------------------------------------------------------------
//
// A list's growth asks for its block through [`alloc_growing`], and a block
// of [`MAPPED_MIN`] bytes or more asked for so is a mapping of its own rather
// than the system allocator's. Two things follow from owning it:
//
// - **It grows in place.** The mapping reserves [`GROWTH_RESERVE`] times the
//   room asked for. The pages past the block are never touched, so they cost
//   address space and nothing else, and [`grow_in_place`] extends the block
//   over them. The old and the grown block are never both live, and nothing
//   is copied.
// - **A freed one leaves the footprint.** macOS's `malloc` keeps a freed
//   large block dirty for reuse, and it counts in the peak: a program that
//   built a list by doubling held every block it had outgrown. A mapped block
//   goes back with `munmap`, unless [`BigCache`] keeps it within
//   [`MAPPED_BUDGET`] for the next large block.
//
// **Only a growing block is mapped.** Every other large block stays
// `malloc`'s, which keeps it dirty and hands its pages to the next large
// block, the runtime's own `Vec`s included. Mapped, a string built by
// doubling faulted in fresh pages at every step: strbuild ran 4% more
// instructions and json 1% more.
//
// In front of the block's header is a [`Mapping`], so the block is at a
// fixed offset from the start of its mapping, and [`MAPPED`] lists every
// mapped block, so a free can tell one from `malloc`'s of the same size.
// Under memcheck and helgrind, which watch the system allocator, nothing is
// mapped here ([`maps`]).

/// The smallest block, header included, that is mapped.
const MAPPED_MIN: usize = 128 << 10;

/// What a mapping's length is rounded to: the page size on macOS arm64, a
/// multiple of it everywhere else.
const MAPPED_ALIGN: usize = 16 << 10;

/// How many times the room a growing block asks for its mapping reserves.
/// A list that outgrows the reserve moves once per four doublings.
#[cfg(not(miri))]
const GROWTH_RESERVE: usize = 16;
#[cfg(miri)]
const GROWTH_RESERVE: usize = 2;

/// The bytes all threads together keep of freed mapped blocks, counted as
/// each block's [`Mapping::clean`].
const MAPPED_BUDGET: u64 = 64 << 20;

/// [`MAPPED_BUDGET`]'s use.
static MAPPED_KEPT: AtomicU64 = AtomicU64::new(0);

/// The words in front of a mapped block.
#[repr(C, align(16))]
struct Mapping {
    /// The mapping's length, from the start of this, with [`OUTGROWN`] in
    /// its low bit: the length is a multiple of [`MAPPED_ALIGN`].
    len: usize,
    /// How far into the block a byte may be non-zero. Past it, the mapping
    /// holds the zeros it was made with.
    clean: usize,
}

/// [`Mapping::len`]'s bit for a block a growing value has moved out of. It
/// is about to die, and is given back rather than kept: the value that
/// outgrew it holds twice its size already.
const OUTGROWN: usize = 1;

/// Whether a block of `cap` payload bytes is large enough to be mapped: the
/// one test a list's growth to a smaller block pays.
#[inline(always)]
pub(crate) fn may_be_mapped(cap: u64) -> bool {
    cap >= (MAPPED_MIN - BURI_RT_HEADER) as u64
}

/// Whether a block of `size` bytes may be mapped.
#[inline(always)]
fn maps(size: usize) -> bool {
    size >= MAPPED_MIN && !valgrind::reroutes()
}

/// Minimal sorted `usize` list backed by `realloc`, avoiding `std::sync::Mutex<Vec<usize>>`.
struct MappedList {
    ptr: *mut usize,
    len: usize,
    cap: usize,
}

// SAFETY: `MappedList` uniquely owns its `realloc` allocation and is guarded by `MAPPED`.
unsafe impl Send for MappedList {}

impl MappedList {
    const fn new() -> Self {
        Self {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
        }
    }

    fn as_slice(&self) -> &[usize] {
        if self.ptr.is_null() || self.len == 0 {
            &[]
        } else {
            // SAFETY: `self.len <= self.cap` initialized `usize` entries.
            unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
        }
    }

    fn binary_search(&self, needle: usize) -> Result<usize, usize> {
        let s = self.as_slice();
        let mut lo = 0usize;
        let mut hi = s.len();
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            // SAFETY: `mid < hi <= s.len()`.
            let v = unsafe { *s.as_ptr().add(mid) };
            if v < needle {
                lo = mid + 1;
            } else if v > needle {
                hi = mid;
            } else {
                return Ok(mid);
            }
        }
        Err(lo)
    }

    fn insert_sorted(&mut self, value: usize) {
        unsafe extern "C" {
            fn realloc(ptr: *mut core::ffi::c_void, size: usize) -> *mut core::ffi::c_void;
        }
        let at = match self.binary_search(value) {
            Ok(i) | Err(i) => i,
        };
        if self.len == self.cap {
            let next_cap = if self.cap == 0 { 16 } else { self.cap * 2 };
            let bytes = next_cap * size_of::<usize>();
            // SAFETY: `self.ptr` is null or came from `realloc`.
            let next = unsafe { realloc(self.ptr.cast(), bytes) }.cast::<usize>();
            if next.is_null() {
                buri_rt_abort_oom(bytes as u64);
            }
            if valgrind::freshening() {
                valgrind::fresh(next.cast(), bytes);
            }
            self.ptr = next;
            self.cap = next_cap;
        }
        // SAFETY: `at <= self.len < self.cap`.
        unsafe {
            if at < self.len {
                std::ptr::copy(self.ptr.add(at), self.ptr.add(at + 1), self.len - at);
            }
            self.ptr.add(at).write(value);
        }
        self.len += 1;
    }

    fn remove_value(&mut self, value: usize) {
        if let Ok(at) = self.binary_search(value) {
            self.len -= 1;
            // SAFETY: `at <= self.len` after decrement.
            unsafe {
                if at < self.len {
                    std::ptr::copy(self.ptr.add(at + 1), self.ptr.add(at), self.len - at);
                }
            }
        }
    }
}

/// Every mapped block's start, sorted. A process has a handful of them, and
/// only a large block's allocation, growth and free look here.
static MAPPED: Mutex<MappedList> = Mutex::new(MappedList::new());

/// [`MAPPED`], locked. Nothing panics while holding it, but a poisoned list
/// is still right.
fn mapped_list() -> MutexGuard<'static, MappedList> {
    MAPPED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Whether the block of `size` bytes at `raw` is mapped.
#[inline(always)]
fn is_mapped(raw: *mut u8, size: usize) -> bool {
    maps(size) && mapped_list().binary_search(raw as usize).is_ok()
}

/// Whether this thread's allocation is [`alloc_growing`]'s.
fn growing() -> bool {
    GROWING.try_with(|g| g.0.get()).unwrap_or(false)
}

thread_local! {
    /// What [`alloc_growing`] asks of the block it is about to be handed:
    /// `GROWING.0` that it reserve room to grow, and `GROWING.1` where it
    /// answers how far it was [clean](Mapping::clean) before.
    static GROWING: (std::cell::Cell<bool>, std::cell::Cell<usize>) =
        const { (std::cell::Cell::new(false), std::cell::Cell::new(usize::MAX)) };
}

/// The [`Mapping`] of the mapped block at `raw`.
///
/// # Safety
/// `raw` is a block [`map_block`] made.
#[inline(always)]
unsafe fn mapping(raw: *mut u8) -> *mut Mapping {
    // SAFETY: the caller's contract; the mapping starts this far in front.
    unsafe { raw.sub(size_of::<Mapping>()).cast::<Mapping>() }
}

/// The most bytes the mapped block at `raw` can hold.
///
/// # Safety
/// As [`mapping`].
#[inline(always)]
unsafe fn map_room(raw: *mut u8) -> usize {
    // SAFETY: forwarded.
    unsafe { ((*mapping(raw)).len & !OUTGROWN) - size_of::<Mapping>() }
}

/// How far into the mapped block at `raw` a byte may be non-zero.
///
/// # Safety
/// As [`mapping`].
#[inline(always)]
unsafe fn map_clean(raw: *mut u8) -> usize {
    // SAFETY: forwarded.
    unsafe { (*mapping(raw)).clean }
}

/// Record that the mapped block at `raw` is handed out holding `size` bytes,
/// any of which may be written from now on. An [`alloc_growing`] waiting on
/// it learns how far it was clean before.
///
/// # Safety
/// As [`mapping`], and `size` is within [`map_room`].
unsafe fn map_handed_out(raw: *mut u8, size: usize) {
    // SAFETY: the caller's contract.
    let m = unsafe { &mut *mapping(raw) };
    let before = m.clean;
    m.clean = before.max(size);
    let _ = GROWING.try_with(|g| {
        if g.0.get() {
            g.1.set(before);
        }
    });
}

/// A fresh mapped block of `size` bytes with room to grow, or null where the
/// system has no room. It reads as zeros.
#[cold]
#[inline(never)]
fn map_block(size: usize) -> *mut u8 {
    let exact = (size + size_of::<Mapping>()).next_multiple_of(MAPPED_ALIGN);
    let wanted = size
        .saturating_mul(GROWTH_RESERVE)
        .saturating_add(size_of::<Mapping>())
        .next_multiple_of(MAPPED_ALIGN);
    // SAFETY: a fresh anonymous mapping at an address of the kernel's choosing.
    let mut at = unsafe {
        mmap(
            std::ptr::null_mut(),
            wanted,
            PROT_READ | PROT_WRITE,
            MAP_PRIVATE | MAP_ANON | MAP_NORESERVE,
            -1,
            0,
        )
    };
    let mut len = wanted;
    if at as usize == MAP_FAILED && wanted > exact {
        // No room for the reserve: the block alone, which grows by a copy.
        len = exact;
        // SAFETY: as above.
        at = unsafe {
            mmap(
                std::ptr::null_mut(),
                exact,
                PROT_READ | PROT_WRITE,
                MAP_PRIVATE | MAP_ANON | MAP_NORESERVE,
                -1,
                0,
            )
        };
    }
    if at as usize == MAP_FAILED {
        return std::ptr::null_mut();
    }
    let at = at.cast::<u8>();
    // SAFETY: the mapping starts with room for its `Mapping`, and the block
    // follows it.
    unsafe {
        at.cast::<Mapping>().write(Mapping { len, clean: 0 });
        let raw = at.add(size_of::<Mapping>());
        let mut list = mapped_list();
        list.insert_sorted(raw as usize);
        drop(list);
        map_handed_out(raw, size);
        raw
    }
}

/// Give the mapped block at `raw` back to the system.
///
/// # Safety
/// `raw` is a block [`map_block`] made, and nothing holds it.
#[cold]
#[inline(never)]
unsafe fn unmap_block(raw: *mut u8) {
    let mut list = mapped_list();
    list.remove_value(raw as usize);
    drop(list);
    // SAFETY: the caller's contract: the whole mapping, from its start.
    unsafe {
        let m = mapping(raw);
        munmap(m.cast(), (*m).len & !OUTGROWN);
    }
}

/// Mark the block at `p`, which a growing value has just moved out of, if it
/// is mapped: it is given back when it dies rather than kept ([`OUTGROWN`]).
///
/// # Safety
/// `p` is a live payload pointer.
pub(crate) unsafe fn outgrown(p: *mut u8) {
    // SAFETY: the caller promises a live payload pointer.
    let (cap, flags) = unsafe {
        let h = header(p);
        (cap_of(h), (*h).cap & BURI_RT_CAP_ARENA)
    };
    let raw = p.wrapping_sub(BURI_RT_HEADER);
    if flags == 0 && is_mapped(raw, slot_bytes(cap) as usize) {
        // SAFETY: a mapped block.
        unsafe { (*mapping(raw)).len |= OUTGROWN };
    }
}

/// Whether the dead mapped block at `raw` was [outgrown](OUTGROWN).
///
/// # Safety
/// As [`mapping`].
unsafe fn was_outgrown(raw: *mut u8) -> bool {
    // SAFETY: forwarded.
    unsafe { (*mapping(raw)).len & OUTGROWN != 0 }
}

/// A block of `payload` bytes for a value that is growing, and the offset
/// in its payload from which it already reads as zeros.
///
/// Where the block is mapped, its mapping reserves room for it to grow in
/// place ([`grow_in_place`]). A fresh mapping is all zeros, so a caller that
/// zeroes headroom zeroes only up to the offset answered.
pub(crate) fn alloc_growing(payload: u64) -> (*mut u8, usize) {
    if !maps(slot_bytes(payload) as usize) {
        return (buri_rt_alloc(payload), payload as usize);
    }
    let _ = GROWING.try_with(|g| {
        g.0.set(true);
        g.1.set(usize::MAX);
    });
    let p = buri_rt_alloc(payload);
    let before = GROWING
        .try_with(|g| {
            g.0.set(false);
            g.1.get()
        })
        .unwrap_or(usize::MAX);
    // `usize::MAX` where no mapped block was handed out: a scope's arena
    // served it.
    let zero_from = before.saturating_sub(BURI_RT_HEADER).min(payload as usize);
    (p, zero_from)
}

/// Grow the uniquely held block at `p` to `payload` usable bytes without
/// moving it, where it is mapped and its mapping has the room. The bytes past
/// its old capacity read as zeros where `zeroed`.
///
/// Neither an allocation nor a free: the counts take the bytes alone, as
/// [`buri_rt_realloc`]'s in-place growth does.
///
/// # Safety
/// `p` is a live payload pointer whose only reference the caller holds (or
/// has claimed), and `payload` is more than its capacity.
pub(crate) unsafe fn grow_in_place(p: *mut u8, payload: u64, zeroed: bool) -> bool {
    // SAFETY: the caller promises a live payload pointer.
    let (old, flags) = unsafe {
        let h = header(p);
        (cap_of(h), (*h).cap & !BURI_RT_CAP_MASK)
    };
    // An arena's block is in a scope's pages, not a mapping of its own.
    let raw = p.wrapping_sub(BURI_RT_HEADER);
    if flags & BURI_RT_CAP_ARENA != 0 || !is_mapped(raw, slot_bytes(old) as usize) {
        return false;
    }
    let size = slot_bytes(payload) as usize;
    // SAFETY: a mapped block.
    if unsafe { map_room(raw) } < size {
        return false;
    }
    // SAFETY: as above; the bytes zeroed are inside the mapping, past the
    // block's old capacity, and only as far as they may have been written.
    unsafe {
        if zeroed {
            let from = slot_bytes(old) as usize;
            let to = map_clean(raw).min(size);
            if to > from {
                std::ptr::write_bytes(raw.add(from), 0, to - from);
            }
        }
        map_handed_out(raw, size);
        (*header(p)).cap = payload | flags;
    }
    count([(ALLOCATED_BYTES, payload - old), (FREED_BYTES, 0)]);
    if !heap_check_off() && heap_check() == HeapCheck::Trace {
        trace_insert(p, payload);
    }
    true
}

/// A reference count that is never decremented and never freed.
///
/// Every string literal, every interned constant aggregate, and every
/// zero-sized value has it. `incref` is a *saturating* add so that `IMMORTAL`
/// stays `IMMORTAL` without a branch on the increment side, where the traffic
/// is.
pub const BURI_RT_IMMORTAL: u64 = u64::MAX;

/// Bytes of header in front of every payload. Sixteen, not eight: the payload
/// stays 16-byte aligned for `core/simd`, and `cap` is what both the free path
/// and the in-place reuse test read.
pub const BURI_RT_HEADER: usize = 16;

/// The alignment every payload is guaranteed.
pub const BURI_RT_ALIGN: usize = 16;

/// How many variants [`FIELDLESS`] holds a block for: tags `0` to `15`.
pub const BURI_RT_FIELDLESS_TAGS: usize = 16;

/// Bytes of payload each [`FIELDLESS`] block has: the widest boxed enum that
/// shares one.
pub const BURI_RT_FIELDLESS_BYTES: usize = 112;

/// Words from one [`FIELDLESS`] block's header to the next one's.
const FIELDLESS_STRIDE: usize = (BURI_RT_HEADER + BURI_RT_FIELDLESS_BYTES) / 8;

/// One `IMMORTAL` block per tag, for a boxed enum value whose variant has no
/// fields.
///
/// A recursive enum's boxed field holds a pointer, so a tree's `.Leaf` child
/// used to be an allocation, a copy and a free of a block that holds only
/// its tag. The development backend's `box/fl` stencils point the field at
/// block `tag` here instead. Each block is a header, `rc` [`BURI_RT_IMMORTAL`]
/// and `cap` [`BURI_RT_FIELDLESS_BYTES`], then the tag in the first word and
/// zeros after it, so a read of the whole value finds the variant's tag and
/// nothing else.
///
/// Atomics because a count stencil's unshared arm stores the saturated count
/// back, which writes `IMMORTAL` over itself. The static has to be writable,
/// and an `AtomicU64` is `Sync` without a lock.
#[unsafe(export_name = "buri_rt_fieldless")]
pub static FIELDLESS: Fieldless = Fieldless(fieldless_blocks());

/// [`FIELDLESS`]'s storage, aligned as a payload is.
#[repr(C, align(16))]
pub struct Fieldless([AtomicU64; BURI_RT_FIELDLESS_TAGS * FIELDLESS_STRIDE]);

/// The blocks [`FIELDLESS`] starts with.
#[expect(
    clippy::indexing_slicing,
    reason = "constant evaluation: every index is below its bound, checked at compile time"
)]
const fn fieldless_blocks() -> [AtomicU64; BURI_RT_FIELDLESS_TAGS * FIELDLESS_STRIDE] {
    let mut words = [const { AtomicU64::new(0) }; BURI_RT_FIELDLESS_TAGS * FIELDLESS_STRIDE];
    let mut tag = 0;
    while tag < BURI_RT_FIELDLESS_TAGS {
        let at = tag * FIELDLESS_STRIDE;
        words[at] = AtomicU64::new(BURI_RT_IMMORTAL);
        words[at + 1] = AtomicU64::new(BURI_RT_FIELDLESS_BYTES as u64);
        words[at + 2] = AtomicU64::new(tag as u64);
        tag += 1;
    }
    words
}

/// Bit 63 of `cap`: the multi-threaded mark. **Set means "this block may be
/// reached from more than one thread"** — the question `incref`/`decref`
/// branch on to choose an atomic count, and the question
/// [`buri_rt_unique_cap`] answers `None` to.
///
/// G1 reserved it and every reader masks; G2 grew the branch; **G3 sets it**,
/// through [`buri_rt_values_may_cross_tasks`] and [`shared_mask`]. A program
/// whose artifact never makes that call is bit-for-bit the program it was
/// before track G, because [`shared_mask`] is zero for the whole of its run.
///
/// **Why `cap` and not `rc`.** A tag bit in the count breaks the two things the
/// count does. [`BURI_RT_IMMORTAL`] is `u64::MAX` and `incref` is a saturating
/// add exactly so the sentinel is a fixed point with no branch on the hot side;
/// a tag bit makes that add wrong. And the licence for in-place reuse is the
/// literal `rc == 1` of [`buri_rt_unique_cap`], which a tagged count fails for
/// a block that is genuinely unique. `cap` has neither problem, and a capacity
/// runs out of address space long before bit 63. It follows the `Str::len`
/// ASCII flag, which spends the same bit position in the word next door;
/// `middle::layout::CAP_SHARED_FLAG` is the compiler's copy of this number.
pub const BURI_RT_CAP_SHARED: u64 = 1 << 63;

/// Bit 62 of `cap`: the block lives in a **scoped arena** and is not the
/// platform allocator's to give back.
///
/// Set by [`finish_with`] for every block served out of a `core/alloc::scoped`
/// arena, and read by exactly two functions: [`buri_rt_free`], which does the
/// accounting and then returns rather than calling `dealloc`, and
/// [`buri_rt_realloc`], which grows such a block by allocating a new one rather
/// than by handing the old one to `realloc`.
///
/// **Bit 62 rather than a second word or a side table**, for
/// [`BURI_RT_CAP_SHARED`]'s reason and one more: the question "whose is this
/// block" has to be answerable on the `free` path, which is the hottest cold
/// path there is, and a header word that is already loaded answers it for
/// nothing. A side table would put a lookup in front of every free in the
/// process to serve the scopes.
///
/// A capacity that reached 2^62 bytes would collide with it, which is four
/// exabytes in one Buri value.
pub const BURI_RT_CAP_ARENA: u64 = 1 << 62;

/// Bit 61 of `cap`: the block is **settled**. It is in no arena, and every
/// block it points to is settled too, for as long as it lives.
///
/// [`buri_rt_copy_block`] sets it on a heap copy in a program with crossings
/// (a marked one, or one that has crossed) and shares a settled
/// source rather than copying it. So `core/alloc`'s `copyAcross` copies only
/// what has not crossed already, and a step that hands back the state it was
/// given costs a few blocks per crossing rather than a copy of the state
/// (buri-lang/buri#223). §"Settled blocks" above that function is the
/// soundness argument.
pub const BURI_RT_CAP_SETTLED: u64 = 1 << 61;

/// The usable payload bytes of a block, once the three flag bits are off.
pub const BURI_RT_CAP_MASK: u64 = !(BURI_RT_CAP_SHARED | BURI_RT_CAP_ARENA | BURI_RT_CAP_SETTLED);

/// The flag bits [`buri_rt_realloc`] carries across.
///
/// Not [`BURI_RT_CAP_SETTLED`]: a grown block is about to be written, and a
/// settled one must not be. [`buri_rt_unique_cap`] refuses a settled block, so
/// one never reaches the growth path in the first place.
pub const BURI_RT_CAP_FLAGS: u64 = BURI_RT_CAP_SHARED | BURI_RT_CAP_ARENA;

// ---------------------------------------------------------------------------
// === G3 begin: the marking latch ==========================================
// ---------------------------------------------------------------------------
//
// # The marking latch
//
// The escape bit asks *which blocks may be reached from more than one thread*.
// This runtime answers it **per process, from the moment sharing begins**: once
// a second thread may run Buri code beside this one, every block counts as
// marked, the ones allocated before that moment included. Before it, none
// does.
//
// **Why the whole program and not the value.** There is a right direction to be
// wrong in — *an over-set bit costs one copy; an under-counted reference is a
// silent aliasing bug* — and a per-value mark is the direction that can be
// under-set. Marking has to be **transitive**: a `[Str]` handed to a step is a
// block whose *elements* the step increfs, and a `Str` inside a closure's
// environment is a block two threads count. So a per-value mark is a
// type-directed recursive walk, and a *shallow* one is exactly the under-count
// the design forbids.
//
// **Why from the first fan-out and not from the first block.** Until a second
// thread runs Buri code, one thread does every count, and a plain count is
// exact. The runtime starts that second thread in two places only, both behind
// [`begin_sharing`]: `rt.rs`'s `Tasks.parallel` fan-out and a scope that runs
// its tasks beside its body. `core/actor` starts none. Marking from the first
// block made a program that only *could* fan out pay atomic counts and lose
// its in-place writes from its first instruction: 1.5× the instructions of
// its twin without `actor.start`, on a path that never started the actor
// (buri-lang/buri#243).
//
// **How a block made before that moment is covered.** It carries no bit, so
// the bit alone can't be the test. [`SHARED_MASK`] is exported as
// `buri_rt_shared_mask`, and every reader of the mark ORs it into the `cap` it
// tests: [`is_shared`] here, the release backend's open-coded fork and
// `Str` concatenation, and the development backend's `/shared` count
// stencils. From the store in [`begin_sharing`] on, every block is
// marked as far as any reader can tell. The store happens on the one thread
// running Buri code, before it hands a step to another thread through a
// synchronising queue, so every thread that runs Buri code beside it reads the
// mask set.
//
// **Where the permission comes from.** The release backend emits
// [`buri_rt_values_may_cross_tasks`] into `main` for a program that can reach
// a fan-out (`backend::runtime_table::shares_counts`). The call says *this
// artifact's counts read `buri_rt_shared_mask`*, so the runtime may begin
// sharing later; it marks nothing itself. **Silence is the safe answer**: an
// entry point that doesn't make it gets a single-threaded program, because
// both places that would begin sharing are gated on it and run their steps in
// order instead. The development backend makes it on the same terms, and its
// `/shared` count stencils read the mask (`stencil/asm.rs`'s `Marking`).

/// [`BURI_RT_CAP_SHARED`] once sharing has begun ([`begin_sharing`]), and `0`
/// before that — the whole of the marking policy, as one word.
///
/// A mask rather than a `bool` so that [`finish`] and [`is_shared`] are an
/// `or` and not a branch. Exported, because the release backend's open-coded
/// reference operations OR it into the `cap` they test, which is how a block
/// allocated before sharing began is counted atomically after it.
#[unsafe(export_name = "buri_rt_shared_mask")]
pub static SHARED_MASK: AtomicU64 = AtomicU64::new(0);

/// The bit [`finish`] stamps into a fresh block's `cap`, and the bit
/// [`is_shared`] adds to every block's.
#[inline]
fn shared_mask() -> u64 {
    MASK.load(Ordering::Relaxed)
}

/// [`SHARED_MASK`]'s value, for this file's own reads. The exported static is
/// reached through the global offset table, three instructions where this
/// one is a load.
static MASK: AtomicU64 = AtomicU64::new(0);

/// Whether the artifact said its counts honour [`SHARED_MASK`]
/// ([`buri_rt_values_may_cross_tasks`]).
static MAY_SHARE: AtomicBool = AtomicBool::new(false);

/// **This artifact's values may cross a task boundary, and its reference
/// operations read `buri_rt_shared_mask`**, so the runtime may begin sharing
/// at its first fan-out.
///
/// Emitted into `main` by both native backends, immediately after
/// `buri_rt_argv_init`, and only for a program that can reach a fan-out.
/// `cli/runtime/lib.rs` §6 is the contract; calling it twice is calling it
/// once. It marks no block: [`begin_sharing`] does, when a second thread is
/// about to run Buri code.
///
/// **Relaxed is enough.** This store publishes nothing but itself, and it is
/// read only by the thread that runs `main`'s Buri code, or by one that thread
/// handed a step to through a synchronising queue.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_values_may_cross_tasks() {
    MAY_SHARE.store(true, Ordering::Relaxed);
}

/// Whether [`buri_rt_values_may_cross_tasks`] has been called.
///
/// The gate in front of [`begin_sharing`]: a thread may run Buri code beside
/// another one only where every reference operation can be told that it does.
#[must_use]
pub fn values_may_cross_tasks() -> bool {
    MAY_SHARE.load(Ordering::Relaxed)
}

/// **A second thread is about to run Buri code beside this one**, so every
/// block is marked from here on, whenever it was allocated.
///
/// Called by `rt.rs`'s two fan-outs, after [`values_may_cross_tasks`] said yes
/// and before the first step goes to another thread. Calling it twice is
/// calling it once, and it is never undone.
///
/// Relaxed, for [`buri_rt_values_may_cross_tasks`]'s reason: the thread that
/// stores it is the one running Buri code, and every other thread that will
/// run Buri code is handed its step through a queue, which is the
/// synchronisation edge that makes the store visible there first. Before this
/// store no other thread runs Buri code, so no count is ever taken plainly on
/// one thread and atomically on another at the same time.
pub fn begin_sharing() {
    // A latch every allocation reads with a plain load.
    valgrind::atomic(&SHARED_MASK);
    valgrind::atomic(&MASK);
    MASK.store(BURI_RT_CAP_SHARED, Ordering::Relaxed);
    SHARED_MASK.store(BURI_RT_CAP_SHARED, Ordering::Relaxed);
}

/// The count and the mark of a live block, for a test that wants to say what
/// a reference operation did rather than what it returned.
///
/// `pub(crate)` and test-only: the count is not part of the C ABI — `rc.rs`
/// and both backends open-code their access to it — and an accessor that
/// shipped would be an invitation to read a number whose only correct use is
/// `buri_rt_unique_cap`'s. `rt.rs`'s thread cases are the callers.
///
/// # Safety
/// `p` is a live payload pointer from [`buri_rt_alloc`].
#[cfg(test)]
pub(crate) unsafe fn count_and_mark(p: *const u8) -> (u64, bool) {
    // SAFETY: the caller promises a live payload pointer.
    unsafe {
        let h = header(p.cast_mut());
        (rc_atomic(h).load(Ordering::Relaxed), is_shared(h))
    }
}

/// Put the latch back, for a test that has just set it.
#[cfg(test)]
pub(crate) fn forget_values_may_cross_tasks() {
    MAY_SHARE.store(false, Ordering::Relaxed);
    MASK.store(0, Ordering::Relaxed);
    SHARED_MASK.store(0, Ordering::Relaxed);
}

/// Both statements at once, for a test that wants every block marked now: the
/// artifact's permission and the fan-out's [`begin_sharing`].
#[cfg(test)]
pub(crate) fn share_now() {
    buri_rt_values_may_cross_tasks();
    begin_sharing();
}

/// **The lock every case that touches the marking latch takes**, whichever
/// module it is in.
///
/// An artifact makes one statement about itself and never takes it back, so a
/// shipping program sets [`SHARED_MASK`] at most once and reads it for the
/// rest of its life. `cargo test` is the one place where both answers exist in
/// one process, and it runs its cases on many threads at once — so a case that
/// *sets* the latch and a case whose answer depends on it must not overlap.
///
/// Two kinds of case take it, and naming both is the point of putting it here
/// rather than in one module's test module:
///
///  * the ones that set it — `rt`'s thread cases and this module's;
///  * the ones that assert an **in-place write happened**, because
///    [`buri_rt_unique_cap`] refuses a marked block and an in-place write is
///    exactly what a marked block does not get: `text`'s
///    `a_unique_concat_appends_in_place`. A list append claims a marked block
///    instead ([`buri_rt_claim_unique`]), so `list`'s cases need no latch.
///
/// Where a case takes both this and `rt`'s `alone()`, `alone()` comes first.
/// There is no other order in the crate, so there is no cycle.
#[cfg(test)]
pub(crate) fn latch() -> crate::sync::MutexGuard<'static, ()> {
    static LATCH: crate::sync::Mutex<()> = crate::sync::Mutex::new(());
    match LATCH.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

// === G3 end ===============================================================

/// `{ rc, cap }`, immediately before the payload. `cap` carries
/// [`BURI_RT_CAP_SHARED`] in its top bit, so it is read through [`cap_of`].
#[repr(C)]
struct Header {
    rc: u64,
    cap: u64,
}

/// The usable payload bytes `h` records, with the reserved bit masked off.
///
/// Every read of the capacity goes through here: the free path's layout, the
/// growth decision, the accounting, and the uniqueness test all want a byte
/// count, and none of them wants a flag.
///
/// # Safety
/// `h` must point at a live block's header.
#[inline]
unsafe fn cap_of(h: *const Header) -> u64 {
    // SAFETY: the caller promises a live header.
    unsafe { (*h).cap & BURI_RT_CAP_MASK }
}

/// Whether `h`'s block was served out of a scoped arena
/// ([`BURI_RT_CAP_ARENA`]) — the G5 fork on the free path.
///
/// # Safety
/// `h` points at a live block header.
#[inline]
unsafe fn is_arena(h: *const Header) -> bool {
    // SAFETY: the caller promises a live header.
    unsafe { (*h).cap & BURI_RT_CAP_ARENA != 0 }
}

/// Whether the block at payload pointer `p` was served out of a scoped arena,
/// for `scalars.rs`, which keeps no index of a block whose pages can go back
/// without a free.
///
/// # Safety
/// `p` is a live payload pointer.
pub(crate) unsafe fn in_arena(p: *mut u8) -> bool {
    // SAFETY: the caller promises a live payload pointer.
    unsafe { is_arena(header(p)) }
}

/// Whether `h`'s block counts as carrying [`BURI_RT_CAP_SHARED`] — the G2
/// fork.
///
/// True for **every** block once sharing has begun, and false for every block
/// before: the block's own bit ORed with [`shared_mask`], so a block allocated
/// before [`begin_sharing`] is marked after it too. §"The marking latch" is
/// the argument for that shape, and the release backend's open-coded fork asks
/// the same question the same way.
///
/// # Safety
/// `h` must point at a live block's header.
#[inline]
unsafe fn is_shared(h: *const Header) -> bool {
    // SAFETY: the caller promises a live header.
    unsafe { ((*h).cap | shared_mask()) & BURI_RT_CAP_SHARED != 0 }
}

/// Whether `h`'s block carries [`BURI_RT_CAP_SETTLED`].
///
/// # Safety
/// `h` must point at a live block's header.
#[inline]
unsafe fn is_settled(h: *const Header) -> bool {
    // SAFETY: the caller promises a live header.
    unsafe { (*h).cap & BURI_RT_CAP_SETTLED != 0 }
}

/// The count word of `h`, as the atomic it is on a shared block.
///
/// [`AtomicU64`] has the size and alignment of `u64` and no other
/// representation, so a header's `rc` field *is* one; naming it through this
/// rather than storing an `AtomicU64` in [`Header`] keeps the struct a plain
/// description of the sixteen bytes both backends open-code against.
///
/// # Safety
/// `h` must point at a live block's header, and the reference must not outlive
/// the block.
#[inline]
unsafe fn rc_atomic<'a>(h: *mut Header) -> &'a AtomicU64 {
    // SAFETY: the caller promises a live header, and `AtomicU64` is
    // layout-compatible with the `u64` at that address.
    unsafe { &*std::ptr::addr_of_mut!((*h).rc).cast::<AtomicU64>() }
}

/// How much an atomic reference operation adds or subtracts: `0` for an
/// `IMMORTAL` block, `1` for a counted one.
///
/// This is the increment's *saturation* carried onto the atomic path. A plain
/// `fetch_add(1)` would take `u64::MAX` to zero and free every string literal
/// in the program; a plain `fetch_sub(1)` would take it to `u64::MAX - 1` and
/// free it on the next 2^64 decrements. Both backends open-code the same
/// expression.
///
/// The load is relaxed. It may read a count another thread is in the middle of
/// changing, and that does not matter, because the only question asked of it
/// is whether the block is `IMMORTAL` — a property established before a block
/// is published to a second thread, and never revoked.
#[inline]
fn atomic_delta(rc: &AtomicU64) -> u64 {
    u64::from(rc.load(Ordering::Relaxed) != BURI_RT_IMMORTAL)
}

// The heap counters, so that `cli/tests/native/memory.rs` can assert "every
// allocation is freed at exit", which defends the acyclicity lemma.
//
// **Each thread counts into its own [`Tally`], and a reader sums them.** They
// were four process-wide atomics, and a relaxed add is cheap only while one
// core owns the line: with a pool allocating on every worker, `buri_rt_alloc`
// and `buri_rt_free` spent most of a fan-out bouncing those lines between
// cores. A thread writes its own tally with a plain load and store, and the
// sum is exact whenever the threads it covers have synchronised with the
// reader, which is what an atomic counter promised too.
//
// Indices into a tally. An allocation and a free each touch two words: the
// totals are what was allocated, and live is that less what was freed
// ([`tallied`]).
const ALLOCATED_BLOCKS: usize = 0;
const ALLOCATED_BYTES: usize = 1;
const FREED_BLOCKS: usize = 2;
const FREED_BYTES: usize = 3;

// G6: two more, and they are about *resident memory* rather than about the
// program's blocks. The four above answer "did this program leak"; these two
// answer "is this runtime still holding what the program gave back", which is
// the question a burst-and-drain asks and which the four above cannot see —
// `live_bytes` reaches zero on a drained heap whether or not a byte of it went
// back to the system.
static RETAINED_BYTES: AtomicU64 = AtomicU64::new(0);
static DECOMMITTED_BYTES: AtomicU64 = AtomicU64::new(0);

/// Of the live blocks the tallies count, how many are a **scoped arena's**.
///
/// The test-mode exit audit is the only reader, and the reason it needs the
/// number is that an arena block is reclaimed by `munmap` whether or not its
/// count ever reached zero: `buri_rt_alloc_arena_release` says so in as many
/// words, and `core/alloc::scoped`'s bulk free is the feature. A value that
/// left a scope left it as a *copy*, so what stays behind is address space the
/// release has already given back — not a block the program still owns and not
/// something a reference-counting bug could be read off. Counting it as a leak
/// would make two conformance files permanently red about nothing.
///
/// It is not in [`BuriHeapStats`]: that struct is an ABI three files declare by
/// hand, and this is a number only the audit below asks for.
const LIVE_ARENA_BLOCKS: usize = 4;

const TALLY_WORDS: usize = 5;

/// One thread's share of the heap counters. Only its own thread writes it, so a
/// change is a load and a store rather than a read-modify-write; readers on
/// other threads sum it under [`OPEN_TALLIES`].
#[repr(C)]
struct Tally {
    words: [AtomicU64; TALLY_WORDS],
    /// What the cache's fast paths counted, one entry per exact payload size.
    ///
    /// **A cache hit and a cached free count here, one word each, instead of
    /// two words of `words`.** A slot's size is its index, so its two counts
    /// give the blocks and the bytes both: [`Tally::read`] multiplies. That is
    /// one load, add and store on each path instead of two, measured at up to
    /// 3% of a list-building program. The entries have the stride of
    /// [`Cache::slots`], so one index reaches both.
    slots: [SlotCount; CACHE_SLOTS],
    state: std::cell::Cell<u8>,
}

/// One payload size's blocks taken from and given to the cache by its fast
/// paths.
struct SlotCount {
    taken: AtomicU64,
    given: AtomicU64,
}

/// Not yet in [`OPEN_TALLIES`]; the thread's first count opens it.
const TALLY_NEW: u8 = 0;
const TALLY_OPEN: u8 = 1;
/// The thread is ending, or its tally could not be opened: counts go straight
/// to [`RETIRED_TALLY`].
const TALLY_CLOSED: u8 = 2;

/// What ended threads counted, plus anything counted with no tally open.
static RETIRED_TALLY: [AtomicU64; TALLY_WORDS] = [const { AtomicU64::new(0) }; TALLY_WORDS];

/// Growable list of open thread-local `*const Tally` pointers backed by
/// `realloc` (avoiding Rust allocator recursion during thread exit) while
/// preserving pointer provenance under strict provenance.
struct TallyList {
    ptr: *mut *const Tally,
    len: usize,
    cap: usize,
}

// SAFETY: `TallyList` owns its `realloc`ed pointer array exclusively under
// `OPEN_TALLIES`, and each `*const Tally` entry lives until its thread removes
// itself under `OPEN_TALLIES`.
unsafe impl Send for TallyList {}

impl TallyList {
    const fn new() -> Self {
        Self {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
        }
    }

    fn as_slice(&self) -> &[*const Tally] {
        if self.len == 0 {
            return &[];
        }
        // SAFETY: `self.ptr` holds `self.len` valid `*const Tally` entries.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }

    fn push(&mut self, value: *const Tally) {
        unsafe extern "C" {
            fn realloc(ptr: *mut core::ffi::c_void, size: usize) -> *mut core::ffi::c_void;
        }
        if self.len == self.cap {
            let next_cap = if self.cap == 0 { 16 } else { self.cap * 2 };
            let bytes = next_cap * size_of::<*const Tally>();
            // SAFETY: `self.ptr` is null or came from `realloc`.
            let next = unsafe { realloc(self.ptr.cast(), bytes) }.cast::<*const Tally>();
            if next.is_null() {
                buri_rt_abort_oom(bytes as u64);
            }
            if valgrind::freshening() {
                valgrind::fresh(next.cast(), bytes);
            }
            self.ptr = next;
            self.cap = next_cap;
        }
        // SAFETY: `self.len < self.cap`.
        unsafe { self.ptr.add(self.len).write(value) };
        self.len += 1;
    }

    fn retain_ne(&mut self, target: *const Tally) {
        let mut dst = 0usize;
        for src in 0..self.len {
            // SAFETY: `src < self.len <= self.cap`.
            let v = unsafe { *self.ptr.add(src) };
            if v != target {
                if dst != src {
                    // SAFETY: `dst < src < self.len`.
                    unsafe { self.ptr.add(dst).write(v) };
                }
                dst += 1;
            }
        }
        self.len = dst;
    }
}

/// The address of every open tally's `words`. A thread leaves under this lock,
/// folding its counts into [`RETIRED_TALLY`], so a sum taken under it counts
/// each thread exactly once.
static OPEN_TALLIES: Mutex<TallyList> = Mutex::new(TallyList::new());

fn open_tallies() -> MutexGuard<'static, TallyList> {
    match OPEN_TALLIES.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Add each `(word, delta)` to this thread's tally.
#[inline(always)]
fn count<const N: usize>(deltas: [(usize, u64); N]) {
    let counted = CACHE.try_with(|t| {
        t.tally.add(&deltas);
        t.tally.seen(&deltas);
    });
    if counted.is_err() {
        retire(&deltas);
    }
}

/// What one allocation of `payload` bytes adds, and one free of `cap` takes away.
#[inline(always)]
fn allocated(payload: u64) -> [(usize, u64); 2] {
    [(ALLOCATED_BLOCKS, 1), (ALLOCATED_BYTES, payload)]
}

#[inline(always)]
fn freed(cap: u64) -> [(usize, u64); 2] {
    [(FREED_BLOCKS, 1), (FREED_BYTES, cap)]
}

/// Add one to a count only this thread writes.
#[inline(always)]
fn bump(w: &AtomicU64) {
    w.store(w.load(Ordering::Relaxed).wrapping_add(1), Ordering::Relaxed);
}

impl Tally {
    /// The words with the slots' counts folded in.
    fn read(&self) -> [u64; TALLY_WORDS] {
        let mut n = self.words.each_ref().map(|w| w.load(Ordering::Relaxed));
        for (size, s) in (0u64..).zip(&self.slots) {
            let taken = s.taken.load(Ordering::Relaxed);
            let given = s.given.load(Ordering::Relaxed);
            for (i, d) in [
                (ALLOCATED_BLOCKS, taken),
                (ALLOCATED_BYTES, taken.wrapping_mul(size)),
                (FREED_BLOCKS, given),
                (FREED_BYTES, given.wrapping_mul(size)),
            ] {
                if let Some(w) = n.get_mut(i) {
                    *w = w.wrapping_add(d);
                }
            }
        }
        n
    }

    /// Add `deltas` to this thread's words, open or not. [`Tally::seen`] makes
    /// sure a reader will see them, and the hot paths skip it where the tally
    /// is certainly open: a cache that holds or takes a block is armed, and
    /// [`Cache::arm`] runs only once the tally is open.
    #[inline(always)]
    fn add(&self, deltas: &[(usize, u64)]) {
        for &(i, d) in deltas {
            if let Some(w) = self.words.get(i) {
                w.store(w.load(Ordering::Relaxed).wrapping_add(d), Ordering::Relaxed);
            }
        }
    }

    /// Make the `deltas` just added count where a reader looks.
    #[inline(always)]
    fn seen(&self, deltas: &[(usize, u64)]) {
        if self.state.get() != TALLY_OPEN {
            self.settle(deltas);
        }
    }

    /// [`Tally::seen`] on a tally that isn't open: open it, or, on a thread
    /// that is ending, count `deltas` in [`RETIRED_TALLY`] instead.
    #[cold]
    #[inline(never)]
    fn settle(&self, deltas: &[(usize, u64)]) {
        if self.state.get() == TALLY_NEW {
            // The drain closes the tally at thread exit, so a thread that can
            // no longer register one never opens it.
            if register_cache_drain() {
                open_tallies().push(std::ptr::from_ref(self));
                self.state.set(TALLY_OPEN);
                return;
            }
            self.state.set(TALLY_CLOSED);
        }
        if self.state.get() == TALLY_CLOSED {
            retire(deltas);
        }
    }
}

/// Count `deltas` where no thread's tally holds them.
#[cold]
#[inline(never)]
fn retire(deltas: &[(usize, u64)]) {
    for &(i, d) in deltas {
        if let Some(w) = RETIRED_TALLY.get(i) {
            w.fetch_add(d, Ordering::Relaxed);
        }
    }
}

/// Fold this thread's tally into [`RETIRED_TALLY`] and stop counting into it.
fn close_tally(t: &Tally) {
    if t.state.get() == TALLY_OPEN {
        let mut open = open_tallies();
        for (retired, w) in RETIRED_TALLY.iter().zip(t.read()) {
            retired.fetch_add(w, Ordering::Relaxed);
        }
        let me = std::ptr::from_ref(t);
        open.retain_ne(me);
    }
    t.state.set(TALLY_CLOSED);
}

/// The heap counters as [`BuriHeapStats`] states them: live blocks, live bytes,
/// total blocks, total bytes, and live arena blocks.
fn tallied() -> [u64; TALLY_WORDS] {
    let n = summed();
    [
        n[ALLOCATED_BLOCKS].wrapping_sub(n[FREED_BLOCKS]),
        n[ALLOCATED_BYTES].wrapping_sub(n[FREED_BYTES]),
        n[ALLOCATED_BLOCKS],
        n[ALLOCATED_BYTES],
        n[LIVE_ARENA_BLOCKS],
    ]
}

/// Every thread's tally, summed.
fn summed() -> [u64; TALLY_WORDS] {
    let open = open_tallies();
    let mut sum: [u64; TALLY_WORDS] = RETIRED_TALLY.each_ref().map(|w| w.load(Ordering::Relaxed));
    for &ptr in open.as_slice() {
        // SAFETY: an entry stays in the list only while its thread is alive,
        // and it leaves under the lock this holds.
        let tally = unsafe { &*ptr };
        for (s, w) in sum.iter_mut().zip(tally.read()) {
            *s = s.wrapping_add(w);
        }
    }
    sum
}

/// What [`buri_rt_heap_stats`] writes. Eight `u64`s, in this order.
///
/// **The order and the count are an ABI.** `cli/tests/native/driver.c` and
/// `cli/tests/native/shared.rs`'s `ALLOC_PROBE` each declare this struct by
/// hand, because the probe has to be linked into a Buri artifact and there is
/// no header to include; a field added here without adding it there would have
/// this function write past the end of their stack slot. Append only, and
/// append in all three places at once.
#[repr(C)]
pub struct BuriHeapStats {
    pub live_blocks: u64,
    pub live_bytes: u64,
    pub total_blocks: u64,
    pub total_bytes: u64,
    /// Bytes of dead block — payload plus header — this runtime is holding in
    /// its per-thread caches right now, allocated from the system and not yet
    /// given back to it. **Not live and not a leak**: the program does not own
    /// these, this file does. `live_bytes + retained_bytes` is what the
    /// runtime is charging the process for.
    ///
    /// **Accurate to within one sweep period per live thread.** A thread
    /// publishes its total at each sweep and when it ends, rather than on
    /// every push and pop, because a process-wide atomic on the allocator's
    /// fast path costs more than the number is worth — `Cache::published` has
    /// the measurement. A thread that has ended has published, always, so an
    /// assertion taken after a `join` is exact.
    pub retained_bytes: u64,
    /// Bytes of thread stack **range** decommitted since the process started,
    /// cumulative: one [`buri_rt_stack_release`] adds
    /// `BURI_RT_STACK_USABLE - BURI_RT_STACK_WARM`, whether or not the kernel
    /// had a resident page for every byte of it. It is a count of what this
    /// runtime gave back, not a measurement of what the process was holding —
    /// the second is the operating system's number and this file has no
    /// portable way to ask for it. Never falls.
    pub decommitted_bytes: u64,
    /// G4: bytes every live scoped arena has mapped and not yet given back.
    ///
    /// **Not part of the heap the four counts above measure**, and it is here
    /// rather than added to them for that reason: an arena's blocks are its
    /// own `mmap`s, no Buri value is inside one, and a `live_bytes` that
    /// included them would stop meaning "what the program's blocks weigh".
    /// This is what `core/alloc`'s `scoped` has reserved on behalf of the
    /// scopes that are currently open.
    pub arena_bytes: u64,
    /// G4: bytes scoped arenas have `munmap`ed since the process started,
    /// cumulative. Never falls.
    ///
    /// The pair is the assertion `scoped` exists to make: `arena_bytes` back
    /// where it started **and** this one risen is a scope that reserved pages
    /// and gave them back, which neither number says on its own.
    pub arena_released_bytes: u64,
}

#[inline]
fn layout_for(payload: u64) -> Layout {
    let bytes = (payload as usize).checked_add(BURI_RT_HEADER);
    match bytes.and_then(|b| Layout::from_size_align(b, BURI_RT_ALIGN).ok()) {
        Some(l) => l,
        // A request that cannot even be described is out of memory by any
        // useful definition, and there is no value to report it with:
        // `allocate` returns `Region`, not `Result` (`effect.buri:19`).
        None => buri_rt_abort_oom(payload),
    }
}

/// The header of the block whose payload starts at `p`.
///
/// # Safety
/// `p` must be a payload pointer returned by [`buri_rt_alloc`] and not yet
/// freed, or the payload pointer of a static the compiler laid out with the
/// same 16-byte header.
#[inline]
unsafe fn header(p: *mut u8) -> *mut Header {
    unsafe { p.sub(BURI_RT_HEADER).cast::<Header>() }
}

/// Reads the freelist next-pointer stored in a dead block's first header word,
/// preserving pointer provenance under strict provenance.
#[inline(always)]
unsafe fn free_next(p: *mut u8) -> *mut u8 {
    // SAFETY: `p` is a dead block on a cache freelist whose first header word
    // was written by `set_free_next`.
    unsafe { header(p).cast::<*mut u8>().read() }
}

/// Writes the freelist next-pointer into a dead block's first header word,
/// preserving pointer provenance under strict provenance.
#[inline(always)]
unsafe fn set_free_next(p: *mut u8, next: *mut u8) {
    // SAFETY: `p` is a dead block whose header is free to hold list linkage.
    unsafe { header(p).cast::<*mut u8>().write(next) }
}

/// A fresh block with `payload` usable bytes, `rc == 1`, `cap == payload`.
///
/// Returns the **payload** pointer, 16-byte aligned; the header is at `p - 16`.
/// Never returns null: exhaustion aborts, because SPEC 10.5 says `Allocator` can
/// fail and SPEC 6.9 says a failure with no value to return is an abort.
///
/// The contents are uninitialized. Use [`buri_rt_alloc_zeroed`] where the
/// caller does not write every byte.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_alloc(payload: u64) -> *mut u8 {
    alloc_cached::<false>(payload)
}

/// [`buri_rt_alloc`] for a copy of `copied` bytes of an existing value: the
/// same block, and counted under `BURI_RT_COUNTS` (`counts.rs`).
///
/// The fast path is [`buri_rt_alloc`]'s, so a shipped program pays nothing on
/// a cache hit. Counting gates every allocation, so each copy misses.
#[inline(always)]
pub(crate) fn alloc_copy(payload: u64, copied: usize) -> *mut u8 {
    match alloc_hit(payload) {
        Some(p) => p,
        None => alloc_copy_missed(payload, copied),
    }
}

/// [`alloc_copy`] of a whole block's `payload` bytes, for LLVM code that
/// copies a list of scalars in line: a lent replace, and a loop's entry
/// taking a shared list over.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_alloc_copy(payload: u64) -> *mut u8 {
    alloc_copy(payload, payload as usize)
}

/// [`alloc_copy`] past the cache.
#[inline(never)]
fn alloc_copy_missed(payload: u64, copied: usize) -> *mut u8 {
    if gated(GATE_COUNTS) {
        crate::counts::copied(copied);
    }
    buri_rt_alloc(payload)
}

/// Heap blocks allocated since the process started, by every thread.
pub(crate) fn allocated_blocks() -> u64 {
    tallied()[2]
}

/// [`buri_rt_alloc`], with the payload zeroed.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_alloc_zeroed(payload: u64) -> *mut u8 {
    alloc_cached::<true>(payload)
}

/// [`alloc_cached`] where the cache's fast path must not run: a scope is open,
/// the heap check is on or undecided, or the cache can't be read without a
/// call.
/// Indirect hook for [`scoped_alloc`], installed by `buri_rt_scope_open`.
/// `no_mangle` prevents LTO from devirtualizing it so binaries that never use
/// `core/alloc::scoped` do not link the arena subsystem.
#[unsafe(no_mangle)]
static BURI_RT_SCOPED_ALLOC: std::sync::atomic::AtomicPtr<()> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

#[inline(never)]
fn alloc_uncached(payload: u64, zeroed: bool) -> *mut u8 {
    // G5: a process that has opened a scope asks which one it is in.
    if scopes_exist() {
        let f = core::hint::black_box(BURI_RT_SCOPED_ALLOC.load(Ordering::Acquire));
        if !f.is_null() {
            // SAFETY: `BURI_RT_SCOPED_ALLOC` only stores `scoped_alloc as fn(u64, bool) -> Option<*mut u8>`.
            let alloc_fn: fn(u64, bool) -> Option<*mut u8> = unsafe { std::mem::transmute(f) };
            if let Some(p) = alloc_fn(payload, zeroed) {
                return p;
            }
        }
    } else {
        // G2: this thread's cache first, and the block counted in the same
        // visit to the thread-local. A hit is a block of exactly `payload`
        // usable bytes, so `finish` writes the same header it would have
        // written over a fresh one.
        let hit = cache_pop_counted(payload).or_else(|| kept_big(payload));
        return finish_uncounted(raw_block(hit, payload, zeroed), payload, 0);
    }
    finish(raw_block(kept_big(payload), payload, zeroed), payload)
}

/// A kept large block of `payload` bytes, if this thread has one. A small
/// block is kept in the cache instead, so there is never one here.
fn kept_big(payload: u64) -> Option<*mut u8> {
    if payload > PAGED_MAX_PAYLOAD {
        big_take(payload)
    } else {
        None
    }
}

/// The raw block for `payload` bytes: `kept`'s, which a payload pointer names,
/// or a fresh one from the platform allocator. `zeroed` zeroes the payload.
#[inline(always)]
fn raw_block(kept: Option<*mut u8>, payload: u64, zeroed: bool) -> *mut u8 {
    match kept {
        // A kept block holds whatever the last value in it held, so a zeroing
        // caller is given what `alloc_zeroed` would have given it.
        //
        // SAFETY: `p` is a payload pointer to a block with `payload` usable
        // bytes, which is exactly the range written.
        Some(p) => unsafe {
            let raw = p.sub(BURI_RT_HEADER);
            let size = slot_bytes(payload) as usize;
            if is_mapped(raw, size) {
                // A kept mapped block may be larger than this one, and reads
                // as zeros past where it was ever written.
                if zeroed {
                    let dirty = map_clean(raw).min(size);
                    std::ptr::write_bytes(p, 0, dirty.saturating_sub(BURI_RT_HEADER));
                }
                map_handed_out(raw, size);
            } else if zeroed {
                std::ptr::write_bytes(p, 0, payload as usize);
            }
            raw
        },
        // SAFETY: the layout has a non-zero size — the header alone is 16 bytes.
        None if zeroed => unsafe { alloc_zeroed(layout_for(payload)) },
        // SAFETY: as above.
        None => unsafe { alloc(layout_for(payload)) },
    }
}

fn finish(raw: *mut u8, payload: u64) -> *mut u8 {
    finish_with(raw, payload, 0)
}

/// [`finish`], with the block's own flag bits — G5's [`BURI_RT_CAP_ARENA`] for
/// a block a scope served, and nothing for one the platform allocator did.
fn finish_with(raw: *mut u8, payload: u64, flags: u64) -> *mut u8 {
    let arena = u64::from(flags & BURI_RT_CAP_ARENA != 0);
    let [a, b] = allocated(payload);
    count([a, b, (LIVE_ARENA_BLOCKS, arena)]);
    finish_uncounted(raw, payload, flags)
}

/// [`finish_with`] for a block [`cache_pop_counted`] has already counted.
#[inline(always)]
fn finish_uncounted(raw: *mut u8, payload: u64, flags: u64) -> *mut u8 {
    if raw.is_null() {
        buri_rt_abort_oom(payload);
    }
    // The test-mode heap check's one appearance on the allocation path, and
    // the reason it is here: this is the earliest moment the runtime is
    // certainly running, so it is where the mode is read and the exit audit is
    // registered. Off — every shipped artifact — is a load of an initialised
    // `OnceLock` beside a `malloc`.
    let off = heap_check_off();
    // SAFETY: `raw` is a fresh allocation of at least `BURI_RT_HEADER` bytes,
    // aligned to 16, so the header is in bounds and aligned.
    unsafe {
        // G3: the mark, out of the process-wide latch rather than out of
        // anything about this block. One relaxed load of a word that is written
        // at most once in a program's life and read on every allocation, so it
        // is in this core's cache from the first block onwards, and an `or`
        // into a store that was happening anyway. A recycled block comes
        // through here too, which is what keeps a cache hit and a fresh
        // `malloc` indistinguishable.
        raw.cast::<Header>().write(Header {
            rc: 1,
            cap: payload | shared_mask() | flags,
        });
    }
    // SAFETY: the block is `BURI_RT_HEADER + payload` bytes, so the payload
    // start is one-past-the-header and in bounds.
    let p = unsafe { raw.add(BURI_RT_HEADER) };
    // `heap_check` decides the mode on the first allocation, which is the
    // one place an undecided mode isn't `off`.
    if !off && heap_check() == HeapCheck::Trace && flags & BURI_RT_CAP_ARENA == 0 {
        trace_insert(p, payload);
    }
    p
}

// ---------------------------------------------------------------------------
// === G2 begin: the per-thread block caches =================================
// ---------------------------------------------------------------------------
//
// Threads cost two things: reference operations become atomic, and the
// allocator grows per-thread caches. The first is the fork above. This is the
// second, and it is the smallest form of it that is correct against the
// allocator this runtime actually has.
//
// **Why exact sizes and not size classes.** A class allocator rounds a request
// up, so `cap` comes back larger than the payload asked for — which in-place
// reuse forbids for one case: the release glue of a `[T]` walks `cap / stride`
// elements, so spare capacity in a block of counted elements is a walk over
// slots nothing wrote. `buri_rt_grown_capacity` is allowed to overshoot only
// because the fast paths that use it zero that headroom for element types
// holding references, and the walk skips an all-zero slot (`list.rs`'s
// `append_dest`). A cache hands out blocks nobody zeroed — every block in the
// program passes through it — so it must not change `cap` at all. Keying on the
// *exact* payload size gives a cache with no semantic footprint whatever: `cap`
// is what it always was, `layout_for` recovers the layout the block was made
// with, and the drop walk counts what it always counted.
//
// **What it costs, and where it is spent.** A hit is a load, a store and a
// subtraction instead of a `malloc`: about five cycles against about twenty.
// The slots reach 256 bytes because that is where this language's allocation
// histogram is — a `Str`'s bytes, a fixed-size aggregate, a list below the
// growth floor's first few doublings — and a block above it is rare enough that
// a `malloc` per block is the right answer.
//
// **What it does not change.** `buri_rt_heap_stats` counts *blocks the program
// asked for*, not calls this file made to `malloc`, so every number a test can
// read is the number it read before this cache existed: a hit still increments
// `LIVE_*` and `TOTAL_*`, and a free still decrements `LIVE_*`. That is what
// keeps `cli/tests/native`'s allocation-count assertions measuring the
// compiler's elision rather than this file's hit rate.

/// The largest payload a cached block holds, in bytes.
///
/// 1 KiB rather than the 256 above: a persistent map's node arrays copied on
/// every insert run to a few hundred bytes, and each one past 256 was a
/// `malloc` and a zeroing `free`. Sizes past [`CACHE_SMALL_SLOTS`] are swept
/// one sweep in [`CACHE_MID_SWEEP_EVERY`], so walking four times the slots
/// doesn't cost every program four times the sweep.
const CACHE_MAX_PAYLOAD: u64 = 1024;

/// The largest payload whose block comes from a page of the installed
/// allocator. Past the cache, such a block goes straight back to its page,
/// which takes it again for a few instructions, so only a larger one is kept
/// in [`BigCache`].
const PAGED_MAX_PAYLOAD: u64 = (crate::allocator::LARGEST_CLASS - BURI_RT_HEADER) as u64;

/// The slots every sweep visits: payloads up to 256 bytes.
const CACHE_SMALL_SLOTS: usize = 257;

/// How many sweeps pass between two visits to the slots above
/// [`CACHE_SMALL_SLOTS`]. Their grace is counted in their own visits.
const CACHE_MID_SWEEP_EVERY: u32 = 4;

/// One free-list head per exact payload size, `0..=CACHE_MAX_PAYLOAD`.
const CACHE_SLOTS: usize = CACHE_MAX_PAYLOAD as usize + 1;

/// The whole process's cache budget in bytes, **before** it is divided between
/// threads. Sixteen mebibytes: large enough that a single-threaded program
/// keeps the blocks of a tree it drops for the next one it builds. A
/// constant-folding round of 131 thousand 48-byte nodes is 6 MB, and with 4 MB
/// half its allocations missed. A slot nothing touches still goes back after
/// [`CACHE_GRACE_SWEEPS`], and a cache that holds the same past
/// [`CACHE_FLAT_BYTES`] for as long gives everything back, so the budget bounds
/// a burst, not what a program keeps once it moves on.
const CACHE_BYTES: u64 = 16 << 20;

/// How much a cache grows between two sweeps for the page pool to count the
/// program as freeing. A program freeing a tree into the cache gives its pages
/// nothing, so without the word the pool would think them unused and give
/// back the pages the next tree needs. A program running small moves its
/// cache by far less than this a sweep.
const CACHE_FREEING_BYTES: u64 = 16 << 10;

/// What a cache may hold without moving for longer than
/// [`CACHE_GRACE_SWEEPS`] before it gives everything back. A cache that
/// neither fills nor drains is serving a loop that frees what it takes, and a
/// sweep period of such a loop needs at most what it frees in one period. The
/// rest is what an earlier burst left, such as a dropped tree whose block size
/// a small loop still uses, and the pages under it belong back in the pool.
const CACHE_FLAT_BYTES: u64 = 1 << 20;

/// The floor a thread's share does not go under, however many threads there
/// are. A cache too small to hold a loop's block is a cache that costs a branch
/// and buys nothing.
#[cfg(not(miri))]
const CACHE_BYTES_FLOOR: u64 = 64 << 10;
#[cfg(miri)]
const CACHE_BYTES_FLOOR: u64 = 4 << 10;

/// The threads whose caches are armed and not yet closed.
static ARMED_CACHES: AtomicU64 = AtomicU64::new(0);

/// One thread's share of [`CACHE_BYTES`].
///
/// **The cache is sized for thread count.** The budget is stated for the
/// process and divided, so that the cache's total footprint is a property of
/// the program rather than of how wide the thread pool happens to be: sixteen
/// threads get a sixteenth each rather than sixteen times the memory.
///
/// **The count is of threads whose caches are armed**, not the cores the
/// pool could use: a program that runs on one thread gets the whole budget.
/// Divided by twelve cores, cfold's thread kept 341 KB and missed on half its
/// allocations. A thread takes its share when it arms and again at each sweep
/// ([`Cache::rebalance`]), so a thread that starts later shrinks the others'
/// within a sweep period.
fn cache_budget() -> u64 {
    // Under memcheck every block goes back to the allocator, where memcheck
    // sees it freed.
    if valgrind::reroutes() {
        return 0;
    }
    let threads = ARMED_CACHES.load(Ordering::Relaxed).max(1);
    (CACHE_BYTES / threads).max(CACHE_BYTES_FLOOR)
}

/// How many cache operations pass between two sweeps of the decay below.
///
/// **G6.** Small enough that a program which stops allocating has given its
/// cache back within a thousand more frees, large enough that the sweep's walk
/// over [`CACHE_SLOTS`] slots amortises to well under a nanosecond of the
/// 7.1 ns an alloc-and-free pair costs. It counts *refused* pushes as well as
/// accepted ones, which is the clause that makes a drain past the budget
/// converge: once the cache is full every push is a refusal, and a clock that
/// only ticked on acceptance would stop exactly when there was most to give
/// back.
///
/// It also sets the residue: after the first sweep of a *pure* drain a slot
/// keeps only what the period since put into it, so a program that allocates a
/// hundred thousand blocks and gives them all back ends holding at most two
/// periods rather than the whole of `cache_budget()`. Measured on 200 000
/// 64-byte blocks: **419 360 bytes retained before this slice, 25 600
/// after.**
#[cfg(not(miri))]
const CACHE_SWEEP_OPS: u64 = 1024;
#[cfg(miri)]
const CACHE_SWEEP_OPS: u64 = 64;

/// One thread's cache: a free-list head per exact payload size, the bytes
/// they hold between them, and (G6) the decay state that gives them back.
///
/// A dead block's own header carries the link — `rc` holds the next block's
/// payload pointer, `cap` is left alone — so the lists cost sixteen bytes of
/// list state per thread and not one byte per block.
struct Cache {
    /// **One array, not two.** A slot's head and its decay flag are written
    /// together on every pop, so two parallel arrays would cost two cache
    /// lines per allocation where one will do.
    slots: [Slot; CACHE_SLOTS],
    /// The bytes the cache may still take: `limit` less what it holds. A
    /// push larger than this is the one test that sends the first free and
    /// every late one off the fast path, and it is a compare against a word
    /// the push then decrements, where a count of bytes held needed an add
    /// and a second load to ask the same thing.
    room: u64,
    /// What the cache may hold: [`cache_budget`] once the cache is armed, and
    /// zero before that and after it closes.
    ///
    /// **Zero rather than a sentinel, so the thread-local starts
    /// all zeros.** An all-zero thread-local is `__thread_bss` and costs the
    /// binary nothing; one non-zero word made the whole 16 KiB of slots
    /// initialised `__thread_data`, in every program.
    limit: u64,
    /// The drain is registered: a refused push with a zero `limit` is a
    /// closed cache, not a new one.
    armed: bool,
    /// This thread is counted in [`ARMED_CACHES`].
    counted: bool,
    /// [`Cache::held`] at the last sweep, for [`Cache::sweep`]'s word to the
    /// page pool that the program is freeing.
    held_then: u64,
    /// Sweeps in a row that found this cache past [`CACHE_FLAT_BYTES`] and
    /// within [`CACHE_FREEING_BYTES`] of the sweep before.
    flat: u8,
    /// What this thread last told [`RETAINED_BYTES`] it was holding.
    ///
    /// **The counter is published at sweep boundaries, not per operation**,
    /// and that is a measured decision rather than a tidy one: an
    /// `AtomicU64::fetch_add` on every push and a `fetch_sub` on every pop
    /// measured **2.3 ns on an alloc-and-free pair that takes 7.4 ns in
    /// total** — a third of the fast path G2 exists to make fast, spent on a
    /// number nothing reads more than a few times in a program's life.
    /// Publishing at each sweep and at thread exit makes it one atomic per
    /// [`CACHE_SWEEP_OPS`] operations, and costs the counter's readers an
    /// accuracy of one sweep period per live thread — which
    /// `BuriHeapStats::retained_bytes` says out loud.
    published: u64,
    /// Cache operations left before the next sweep. Counting down keeps the
    /// fast path's test a compare against a constant, and zero, before the
    /// cache is armed, sends every push to the slow path that arms it.
    until_sweep: u64,
    /// Sweeps so far, for [`CACHE_MID_SWEEP_EVERY`].
    sweeps: u32,
    /// **G5: the `core/alloc::scoped` arena this thread is inside, plus one;
    /// `0` is none.**
    ///
    /// It is *here*, in a struct about free lists, for one reason and it is a
    /// measured one. Both questions — "is this thread inside a scope" and "has
    /// this thread a block of this size" — are asked on every allocation, and
    /// on macOS a `thread_local!` access is a call to `tlv_get_addr`, not a
    /// register-relative load. Two thread-locals therefore cost two of those:
    /// the first draft of this slice put the arena in a `Cell<u64>` of its own
    /// and measured **+12 %** on G2's `allocs` row — 2.4 ns on an
    /// allocate-and-free pair — for a load that answers `0` in every program
    /// that never opens a scope. Folding it into the cache makes it one access
    /// and a branch on a word already in the register.
    ///
    /// The encoding is the handle plus one so that `0` means "no arena" and the
    /// hot test is a compare against zero. `buri_rt_alloc_arena_enter` hands
    /// the previous value back to `scoped`, which gives it to
    /// `buri_rt_alloc_arena_leave` unread — so nesting is the caller's local
    /// and this file keeps no stack.
    arena: u64,
    /// **The bump window this thread is serving the scope's blocks out of**:
    /// the next free byte, and one past the end of the mapping it is in.
    ///
    /// Here rather than in the arena for the same reason [`Cache::arena`] is
    /// here, one step further on. The arena's own table is behind a `Mutex`, so
    /// a block allocated through it would cost a lock acquisition *per
    /// allocation* — twice what the whole allocate-and-free pair costs when it
    /// is uncontended, and a queue when it is not. With the window on the
    /// thread, an allocation inside a scope is an add and a compare on a word
    /// [`take_block`] has already loaded, and the lock is taken once per 64 KiB
    /// to map the next one.
    ///
    /// The window is **abandoned rather than saved** when a scope is entered or
    /// left, which costs at most the tail of one block per nesting event and
    /// keeps what `scoped` carries between the two calls a single `I64`. The
    /// mapping itself is in the arena's `blocks` list either way, so the
    /// abandoned tail is still `munmap`ed with the rest. The one exception is
    /// `copyAcross`'s step out of every arena and back, which keeps it
    /// ([`KEPT`]).
    arena_at: *mut u8,
    arena_end: *mut u8,
}

/// One exact payload size's free list.
#[derive(Clone, Copy)]
struct Slot {
    /// The first dead block, or null. The rest are chained through their own
    /// `rc` words.
    head: *mut u8,
    /// **The whole of the decay state, and it is one byte zeroed by every
    /// pop and push.**
    ///
    /// How many sweeps have passed since the program last took or gave back a
    /// block of this size. A sweep gives back the *whole* of every slot that
    /// has gone [`CACHE_GRACE_SWEEPS`] periods untouched — blocks the workload
    /// demonstrably did not want — and leaves a recently touched slot entirely
    /// alone. So a ping-pong workload, which pops from its slot in every
    /// period, pays nothing at all for this mechanism, and a drained cache
    /// empties itself once the program moves on to other sizes.
    ///
    /// **A push counts as a touch.** A program that drops a tree and builds
    /// the next frees for many periods without taking a block, and when only
    /// pops counted, each sweep in the drop gave the slot's blocks back just
    /// before the build asked for them again: cfold and binarytrees missed on
    /// half their allocations. The store sits beside the `head` the push
    /// writes, in the same cache line.
    ///
    /// **It replaced a length and a low-water mark, and that was worth 4.5% of
    /// an allocation-bound program.** Tracking how *many* blocks a slot could
    /// spare is a finer answer, and it costs a decrement, a saturation, a
    /// compare and a second store on the two hottest paths in this file: end
    /// to end on G2's `allocs` row it measured +4.5 points against this
    /// slice's +2.9 total. What the coarser rule gives up is that a slot
    /// popped once in a period keeps everything it holds rather than only what
    /// it needs — which is bounded by [`cache_budget`] either way, and is the
    /// bound G2 already chose to live with.
    idle: u8,
}

/// How many whole sweep periods a slot may go without a pop before a sweep
/// gives its blocks back.
///
/// One period was too short for a program that allocates a batch and frees
/// it: two thousand strings made in one pass and dropped in the next span two
/// periods of frees, and the sweep in the second handed every block to
/// `free` just before the next pass asked `malloc` for them again. That was
/// most of a list-building bench's allocator time. A drained cache still
/// empties: once a slot is past the grace, every sweep releases it, so it
/// ends holding at most the period since the last sweep.
const CACHE_GRACE_SWEEPS: u8 = 2;

/// The bytes one block of `payload` usable bytes costs the process.
#[inline]
const fn slot_bytes(payload: u64) -> u64 {
    payload + BURI_RT_HEADER as u64
}

impl Cache {
    /// Register [`CACHE_DRAIN`]'s destructor for this thread, and open the
    /// cache for business. Once, ever.
    #[cold]
    #[inline(never)]
    fn arm(&mut self) {
        self.armed = true;
        // A thread too far into its exit to register the drain keeps nothing,
        // because nothing would give it back.
        if register_cache_drain() {
            ARMED_CACHES.fetch_add(1, Ordering::Relaxed);
            self.counted = true;
            self.limit = cache_budget();
            self.room = self.limit;
            self.until_sweep = CACHE_SWEEP_OPS;
            #[cfg(all(target_os = "macos", target_arch = "aarch64", not(miri)))]
            let _ = CACHE.try_with(|t| heap_slot::set(t));
            #[cfg(all(
                target_os = "linux",
                any(target_arch = "aarch64", target_arch = "x86_64"),
                not(miri)
            ))]
            let _ = CACHE.try_with(|t| heap_offset::set(t));
        }
    }

    /// Give every cached block back and refuse to keep another. Runs from
    /// [`CacheDrain::drop`], on the way out of the thread.
    fn close(&mut self) {
        for idx in 0..CACHE_SLOTS {
            self.release_slot(idx);
        }
        big_close();
        self.publish();
        if std::mem::replace(&mut self.counted, false) {
            ARMED_CACHES.fetch_sub(1, Ordering::Relaxed);
        }
        self.armed = true;
        self.limit = 0;
        self.room = 0;
    }

    /// Take this thread's share of the budget again, for the threads armed
    /// now. A cache holding more than its new share keeps what it holds, and
    /// takes no block until a sweep has given some back.
    fn rebalance(&mut self) {
        if self.limit == 0 {
            return;
        }
        let held = self.held();
        self.limit = cache_budget().max(held);
        self.room = self.limit - held;
    }

    /// The bytes the cache holds.
    fn held(&self) -> u64 {
        self.limit.saturating_sub(self.room)
    }

    /// Tell [`RETAINED_BYTES`] what this thread is holding now.
    fn publish(&mut self) {
        let held = self.held();
        if held >= self.published {
            RETAINED_BYTES.fetch_add(held - self.published, Ordering::Relaxed);
        } else {
            RETAINED_BYTES.fetch_sub(self.published - held, Ordering::Relaxed);
        }
        self.published = held;
    }

    /// One cache operation has happened; sweep if enough of them have.
    ///
    /// **`sweep` is `#[cold]` and `#[inline(never)]` deliberately**, and this
    /// is the single largest thing G6 does for the allocator's fast path.
    /// What is left here is an increment and a compare; letting the sweep's
    /// loop inline into `cache_push_counted` grows the free path enough that
    /// `cache_push_counted` stops being inlined into `buri_rt_free`, and that decision
    /// alone measured **0.6 ns on a 7.1 ns alloc-and-free pair** — as much as
    /// the whole of the rest of this slice costs it.
    #[inline(always)]
    fn tick(&mut self) {
        if self.until_sweep <= 1 {
            self.sweep();
        } else {
            self.until_sweep -= 1;
        }
    }

    /// **Give back every slot that went [`CACHE_GRACE_SWEEPS`] periods
    /// untouched.**
    ///
    /// See [`Slot::idle`] for why that is the right set. A slot that survives
    /// this sweep is one period older at the next, so it is asked the same
    /// question every period rather than being kept forever because it was
    /// once popular.
    #[cold]
    #[inline(never)]
    fn sweep(&mut self) {
        self.until_sweep = CACHE_SWEEP_OPS;
        self.rebalance();
        let held = self.held();
        if held > self.held_then + CACHE_FREEING_BYTES {
            #[cfg(not(test))]
            crate::allocator::freeing();
        }
        let flat = held > CACHE_FLAT_BYTES && held.abs_diff(self.held_then) <= CACHE_FREEING_BYTES;
        self.held_then = held;
        self.flat = if flat { self.flat + 1 } else { 0 };
        if self.flat > CACHE_GRACE_SWEEPS {
            self.flat = 0;
            self.release_all();
        }
        let end = if self.sweeps.is_multiple_of(CACHE_MID_SWEEP_EVERY) {
            CACHE_SLOTS
        } else {
            CACHE_SMALL_SLOTS
        };
        self.sweeps = self.sweeps.wrapping_add(1);
        for idx in 0..end {
            let Some(slot) = self.slots.get_mut(idx) else {
                break;
            };
            if slot.idle < CACHE_GRACE_SWEEPS {
                slot.idle += 1;
            } else if !slot.head.is_null() {
                self.release_slot(idx);
            }
        }
        self.publish();
        big_sweep();
        // A tick of the pool's clock: the pages past its 8 MB that have sat
        // unused long enough go back. Not in a test build: there the pool
        // isn't the global allocator's, and its own tests count every page in
        // it.
        #[cfg(not(test))]
        crate::allocator::decay();
    }

    /// Give every slot's blocks back, for [`Cache::sweep`].
    #[cold]
    #[inline(never)]
    fn release_all(&mut self) {
        for idx in 0..CACHE_SLOTS {
            if self.slots.get(idx).is_some_and(|s| !s.head.is_null()) {
                self.release_slot(idx);
            }
        }
        self.held_then = self.held();
    }

    /// Return up to `n` blocks of slot `idx` to the global allocator.
    ///
    /// **`dealloc`, not `madvise`** — and that is the stated rule for a
    /// cached-but-empty chunk. A cached block's pages are not this file's to
    /// decommit: it came out of `std::alloc::alloc`, so the global allocator
    /// (`allocator.rs`) owns the page it was carved from and is the only thing
    /// that can decide whether that page is now empty. Handing the block back is therefore
    /// the whole of what this runtime can honestly do, and it is what puts the
    /// allocator in a position to do the rest. (The pages this file *does* own
    /// are the thread stacks, and those are decommitted for real: see
    /// [`buri_rt_stack_release`].)
    ///
    /// Out of line, so the sweep's walk over slots with nothing to give back
    /// keeps its loop in registers.
    #[inline(never)]
    fn release_slot(&mut self, idx: usize) {
        let payload = idx as u64;
        let bytes = slot_bytes(payload);
        let layout = layout_for(payload);
        let Some(slot) = self.slots.get_mut(idx) else {
            return;
        };
        let mut p = std::mem::replace(&mut slot.head, std::ptr::null_mut());
        let mut given = 0;
        let next = || {
            if p.is_null() {
                return p;
            }
            let raw = p.wrapping_sub(BURI_RT_HEADER);
            // SAFETY: every pointer in a slot is a dead block this file freed,
            // of exactly `payload` usable bytes, whose header holds the next one.
            p = unsafe { free_next(p) };
            given += 1;
            raw
        };
        // SAFETY: each `p - 16` is an allocation and `layout` is the layout
        // it was created with — the slot index *is* the capacity, which is
        // the whole point of keying on exact sizes.
        unsafe { dealloc_each(layout, next) };
        self.room += given * bytes;
    }
}

/// **A thread that ends gives its cache back**, and this is the thing that
/// makes it happen.
///
/// Without it a thread's lists die with its thread-local storage and every
/// block in them is lost to the process for good — not a leak by
/// `buri_rt_heap_stats`'s reckoning, because `buri_rt_free` decremented
/// `live_blocks` before the block entered a list, but memory `malloc` can
/// never hand out again, once per thread that ever ran. Measured: sixteen
/// threads that each allocate and free a thousand 248-byte blocks ended
/// holding 4 224 000 bytes between them, and before this slice every one of
/// those bytes stayed held for the life of the process.
///
/// **Why a separate one-byte thread-local instead of `impl Drop for Cache`.**
/// A `thread_local!` whose type needs dropping is not the same thing as one
/// whose type does not: the second compiles to a bare `#[thread_local]` static
/// and the first to a lazily-registered one with a state byte tested on every
/// access — on `CACHE`, twice per allocation. Hanging the destructor on a
/// zero-sized neighbour that is touched **once per thread** keeps `CACHE`
/// itself in the cheap form. [`Cache::arm`] is that one touch.
#[cfg(test)]
struct CacheDrain;

#[cfg(test)]
impl Drop for CacheDrain {
    fn drop(&mut self) {
        drain_this_thread_cache();
    }
}

fn drain_this_thread_cache() {
    #[cfg(all(target_os = "macos", target_arch = "aarch64", not(miri)))]
    heap_slot::set(std::ptr::null());
    walks_resume_here();
    if !MAIN_RETURNED.load(Ordering::Relaxed) {
        late_resume_here();
    }
    let _ = CACHE.try_with(|c| {
        // SAFETY: this thread's own cell, on the way out; nothing else can
        // hold a reference derived from it.
        let cache = unsafe { &mut *c.cache.get() };
        cache.close();
        close_tally(&c.tally);
    });
}

#[cfg(not(test))]
unsafe extern "C" fn cache_drain_drop(_val: *mut core::ffi::c_void) {
    drain_this_thread_cache();
}

#[cfg(not(test))]
static CACHE_DRAIN_KEY: AtomicUsize = AtomicUsize::new(0);

fn register_cache_drain() -> bool {
    #[cfg(test)]
    {
        CACHE_DRAIN.try_with(|_| ()).is_ok()
    }
    #[cfg(not(test))]
    {
        use core::ffi::c_void;
        #[cfg(target_os = "macos")]
        type PthreadKey = usize;
        #[cfg(not(target_os = "macos"))]
        type PthreadKey = u32;
        unsafe extern "C" {
            fn pthread_key_create(
                key: *mut PthreadKey,
                destructor: Option<unsafe extern "C" fn(*mut c_void)>,
            ) -> i32;
            fn pthread_setspecific(key: PthreadKey, value: *const c_void) -> i32;
        }
        const UNINIT: usize = 0;
        const INIT: usize = 1;
        const NONE: usize = 2;
        let key: PthreadKey = loop {
            match CACHE_DRAIN_KEY.load(Ordering::Acquire) {
                UNINIT => {
                    if CACHE_DRAIN_KEY
                        .compare_exchange(UNINIT, INIT, Ordering::Acquire, Ordering::Relaxed)
                        .is_ok()
                    {
                        let mut k: PthreadKey = 0;
                        // SAFETY: `k` is writable and `cache_drain_drop` is a valid destructor.
                        let next =
                            if unsafe { pthread_key_create(&raw mut k, Some(cache_drain_drop)) }
                                == 0
                            {
                                (k as usize).wrapping_add(3)
                            } else {
                                NONE
                            };
                        CACHE_DRAIN_KEY.store(next, Ordering::Release);
                        if next >= 3 {
                            break next.wrapping_sub(3) as PthreadKey;
                        }
                        return false;
                    }
                }
                INIT => core::hint::spin_loop(),
                NONE => return false,
                v => break v.wrapping_sub(3) as PthreadKey,
            }
        };
        // SAFETY: `key` is a live pthread key.
        unsafe { pthread_setspecific(key, std::ptr::without_provenance::<c_void>(1)) == 0 }
    }
}

/// A thread's cache and its [`Tally`], in one thread-local so the allocation
/// path pays one `tlv_get_addr` for both. The tally sits outside the
/// `UnsafeCell` because other threads read it.
///
/// In this order, so [`Tally::slots`] sits close enough behind
/// [`Cache::slots`] that one address and two offsets reach a slot and its
/// counts.
#[repr(C)]
struct ThreadHeap {
    cache: std::cell::UnsafeCell<Cache>,
    /// The floor of the stack this thread's glue walks are on, and the blocks
    /// they put off ([`walk_block`]). Zero until a walk needs it, like the
    /// rest. Ahead of the tally, so that a walk reads its floor at an offset
    /// a load takes as an immediate, and a whole cache line, so that the
    /// tally keeps its place in its cache lines (see "Large blocks"). The
    /// cache stays first: at any other offset, a free pays two instructions
    /// more to reach its slot.
    walks: std::cell::UnsafeCell<Walks>,
    tally: Tally,
    big: std::cell::UnsafeCell<BigCache>,
    /// The allocator's heap for this thread, kept here by
    /// [`Allocator::mirror`](crate::allocator::Allocator::mirror) so that
    /// [`alloc_missed`] reads it from the address it already has. It starts
    /// as none, so the whole thread-local stays zero until the thread uses
    /// it and a new thread copies none of it in.
    heap: std::cell::Cell<crate::allocator::HeapRef>,
}

thread_local! {
    static CACHE: ThreadHeap = const {
        ThreadHeap {
            cache: std::cell::UnsafeCell::new(Cache {
                slots: [Slot { head: std::ptr::null_mut(), idle: 0 }; CACHE_SLOTS],
                room: 0,
                limit: 0,
                armed: false,
                counted: false,
                held_then: 0,
                flat: 0,
                published: 0,
                until_sweep: 0,
                sweeps: 0,
                arena: 0,
                arena_at: std::ptr::null_mut(),
                arena_end: std::ptr::null_mut(),
            }),
            tally: Tally {
                words: [const { AtomicU64::new(0) }; TALLY_WORDS],
                slots: [const {
                    SlotCount {
                        taken: AtomicU64::new(0),
                        given: AtomicU64::new(0),
                    }
                }; CACHE_SLOTS],
                state: std::cell::Cell::new(TALLY_NEW),
            },
            big: std::cell::UnsafeCell::new(BigCache {
                slots: [Big { p: std::ptr::null_mut(), cap: 0, bytes: 0, mapped: false, idle: 0 }; BIG_SLOTS],
                held: 0,
                published: 0,
            }),
            heap: std::cell::Cell::new(crate::allocator::HeapRef::NONE),
            walks: std::cell::UnsafeCell::new(Walks {
                floor_not: 0,
                pending: std::ptr::null_mut(),
                until_sweep: 0,
                depth: 0,
                held: false,
                running: false,
                floorless: false,
                late: std::ptr::null_mut(),
                late_grown: 0,
            }),
        }
    };

    /// Touched once per thread, by [`Cache::arm`], purely so that its
    /// destructor is registered.
    #[cfg(test)]
    static CACHE_DRAIN: CacheDrain = const { CacheDrain };
}

/// This thread's [`ThreadHeap`] for the fast paths, or null where they must not
/// run: on Linux and macOS arm64 before any cache is armed, and on macOS arm64
/// after this thread's closes.
///
/// **On macOS a `thread_local!` is a call into dyld**, `_tlv_get_addr`, and
/// the call made both `buri_rt_alloc` and `buri_rt_free` keep a stack frame.
/// [`heap_slot`] keeps the address where one load from the thread's own
/// register finds it. On Linux the thread-local is a load already, but one the
/// linker rewrites from a call, so the frame stayed; [`heap_offset`] is the
/// same load without it.
///
/// **Each read of the thread's register is its own `asm!`**, which the
/// compiler never merges or moves. An inline thread-local read is an address
/// the compiler may compute once per function and keep, and `buri_rt_alloc`
/// inlines into frames that switch threads (`rt.rs`, at `running`). Elsewhere
/// the thread-local is read out of line, in [`heap_here`], for that reason.
#[inline(always)]
fn heap_fast() -> *const ThreadHeap {
    #[cfg(all(target_os = "macos", target_arch = "aarch64", not(miri)))]
    return heap_slot::get();
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "aarch64", target_arch = "x86_64"),
        not(miri)
    ))]
    return heap_offset::get();
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64", not(miri)),
        all(
            target_os = "linux",
            any(target_arch = "aarch64", target_arch = "x86_64"),
            not(miri)
        )
    )))]
    heap_here()
}

/// [`heap_fast`] where no register read stands in for the thread-local.
#[cfg(not(any(
    all(target_os = "macos", target_arch = "aarch64", not(miri)),
    all(
        target_os = "linux",
        any(target_arch = "aarch64", target_arch = "x86_64"),
        not(miri)
    )
)))]
#[inline(never)]
fn heap_here() -> *const ThreadHeap {
    CACHE
        .try_with(|t| std::ptr::from_ref(t))
        .unwrap_or(std::ptr::null())
}

/// This thread's [`ThreadHeap`] address, as the thread pointer plus an offset
/// that is the same on every thread.
///
/// **Rust reaches a thread-local through a TLS descriptor**, a call the linker
/// turns into a constant when it links the runtime into an executable. The
/// call is gone from the binary, but it was there when the compiler laid out
/// the function, so `buri_rt_alloc` and `buri_rt_free` still saved the link
/// register around it.
///
/// The constant is the thread-local's offset from the thread pointer
/// (`tpidr_el0` on arm64, `%fs:0` on x86_64). It is the same for every thread,
/// because the runtime is always in the executable's own TLS block. On x86_64
/// that block sits below the thread pointer, so the offset wraps.
/// [`set`](heap_offset::set) learns it on each thread that arms a cache and
/// checks that it agrees, and an offset that ever disagrees leaves every
/// thread on the slow path.
#[cfg(all(
    target_os = "linux",
    any(target_arch = "aarch64", target_arch = "x86_64"),
    not(miri)
))]
mod heap_offset {
    use super::ThreadHeap;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// The offset, or zero while it is unknown and once two threads disagreed.
    /// Zero is never an offset: the thread pointer names the thread control
    /// block, which the TLS block follows.
    static OFFSET: AtomicUsize = AtomicUsize::new(0);

    /// Two threads disagreed, so [`OFFSET`] stays zero.
    static BROKEN: AtomicBool = AtomicBool::new(false);

    /// [`OFFSET`] while [`GATE`](super::GATE) lets an allocation take the
    /// cache, and zero otherwise.
    static ALLOC: AtomicUsize = AtomicUsize::new(0);

    /// [`OFFSET`] while [`GATE`](super::GATE) lets a free take the cache, and
    /// zero otherwise.
    static FREE: AtomicUsize = AtomicUsize::new(0);

    /// This thread's thread pointer.
    #[cfg(target_arch = "aarch64")]
    #[inline(always)]
    fn tp() -> usize {
        let tp: usize;
        // SAFETY: reads a register.
        unsafe {
            core::arch::asm!(
                "mrs {}, tpidr_el0",
                out(reg) tp,
                options(nomem, nostack, preserves_flags)
            );
        }
        tp
    }

    /// This thread's thread pointer, which the thread control block keeps at
    /// its own start, `%fs:0`.
    #[cfg(target_arch = "x86_64")]
    #[inline(always)]
    fn tp() -> usize {
        let tp: usize;
        // SAFETY: reads the thread control block's pointer to itself.
        unsafe {
            core::arch::asm!(
                "mov {}, qword ptr fs:[0]",
                out(reg) tp,
                options(readonly, nostack, preserves_flags)
            );
        }
        tp
    }

    /// This thread's heap, or null.
    #[inline(always)]
    pub(super) fn get() -> *const ThreadHeap {
        at(&OFFSET)
    }

    /// This thread's heap for [`alloc_cached`](super::alloc_cached), or null.
    #[inline(always)]
    pub(super) fn alloc() -> *const ThreadHeap {
        at(&ALLOC)
    }

    /// This thread's heap for [`buri_rt_free`](super::buri_rt_free), or null.
    #[inline(always)]
    pub(super) fn free() -> *const ThreadHeap {
        at(&FREE)
    }

    /// The thread pointer plus `word`, or null while `word` is zero.
    #[inline(always)]
    fn at(word: &AtomicUsize) -> *const ThreadHeap {
        let offset = word.load(Ordering::Relaxed);
        if offset == 0 {
            return std::ptr::null();
        }
        let heap = std::ptr::with_exposed_provenance::<ThreadHeap>(tp().wrapping_add(offset));
        // SAFETY: the address of this thread's heap, which is not null.
        unsafe { std::hint::assert_unchecked(!heap.is_null()) };
        heap
    }

    /// Learn the offset from this thread's `heap`, or check it.
    pub(super) fn set(heap: *const ThreadHeap) {
        let offset = heap.expose_provenance().wrapping_sub(tp());
        if BROKEN.load(Ordering::Relaxed) {
            return;
        }
        super::relatch(|| {
            // A latch every allocation reads with a plain load.
            super::valgrind::atomic(&OFFSET);
            if let Err(known) =
                OFFSET.compare_exchange(0, offset, Ordering::Relaxed, Ordering::Relaxed)
                && known != offset
            {
                BROKEN.store(true, Ordering::Relaxed);
                OFFSET.store(0, Ordering::Relaxed);
            }
        });
    }

    /// Recompute [`ALLOC`] and [`FREE`] from [`OFFSET`] and the gate. Only
    /// [`relatch`](super::relatch) calls it, under its lock.
    pub(super) fn refresh() {
        let offset = OFFSET.load(Ordering::Relaxed);
        for (word, bits) in [(&ALLOC, super::ALLOC_GATE), (&FREE, super::FREE_GATE)] {
            // Latches every allocation and free read with a plain load.
            super::valgrind::atomic(word);
            word.store(
                if super::gated(bits) { 0 } else { offset },
                Ordering::Relaxed,
            );
        }
    }
}

/// This thread's [`ThreadHeap`] address, in a pthread key read straight from
/// the thread's own data (`allocator::slot`).
#[cfg(all(target_os = "macos", target_arch = "aarch64", not(miri)))]
mod heap_slot {
    use super::ThreadHeap;
    use crate::allocator::slot::Slot;

    static SLOT: Slot = Slot::new();

    /// This thread's heap, or null.
    #[inline(always)]
    pub(super) fn get() -> *const ThreadHeap {
        SLOT.get().cast()
    }

    /// Point this thread's key at `heap`, or at nothing.
    pub(super) fn set(heap: *const ThreadHeap) {
        SLOT.set(heap.cast());
    }
}

/// [`buri_rt_alloc`]'s body: a block of exactly `payload` bytes from this
/// thread's cache, finished, and zeroed if `ZEROED`.
///
/// Nothing on the way to a hit calls out, so the function needs no stack frame
/// for it. A block in the cache means the cache is armed, so the tally is open.
/// Anything else goes on in [`alloc_missed`], which asks nothing this has
/// answered.
#[inline(always)]
fn alloc_cached<const ZEROED: bool>(payload: u64) -> *mut u8 {
    let t = alloc_heap();
    // SAFETY: this thread's own heap, and nothing derived from it escapes.
    let Some(t) = (unsafe { t.as_ref() }) else {
        return alloc_missed::<ZEROED>(payload, t);
    };
    let Some(p) = cache_take(t, payload) else {
        return alloc_missed::<ZEROED>(payload, t);
    };
    if ZEROED {
        // SAFETY: `p` has `payload` usable bytes.
        unsafe { crate::list::zero_small(p, payload as usize) };
    }
    // SAFETY: as above.
    unsafe { headed(p, payload) }
}

/// This thread's heap for the allocation fast path, or null where it must not
/// run.
#[inline(always)]
fn alloc_heap() -> *const ThreadHeap {
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "aarch64", target_arch = "x86_64"),
        not(miri)
    ))]
    return heap_offset::alloc();
    #[cfg(not(all(
        target_os = "linux",
        any(target_arch = "aarch64", target_arch = "x86_64"),
        not(miri)
    )))]
    if gated(ALLOC_GATE) {
        std::ptr::null()
    } else {
        heap_fast()
    }
}

/// [`buri_rt_alloc`]'s cache hit alone: a live block of `payload` bytes, or
/// `None` where `buri_rt_alloc` would go on past the cache. A caller that
/// tail-calls its own slow half on `None` needs no stack frame for a hit.
#[inline(always)]
pub(crate) fn alloc_hit(payload: u64) -> Option<*mut u8> {
    // SAFETY: this thread's own heap, and nothing derived from it escapes.
    let t = unsafe { alloc_heap().as_ref() }?;
    let p = cache_take(t, payload)?;
    // SAFETY: `p` is a block of `payload` bytes the cache just gave up.
    Some(unsafe { headed(p, payload) })
}

/// [`alloc_cached`] past the cache: with `t` null, where the cache's paths
/// must not run, and otherwise once `t`'s cache had no block of `payload`
/// bytes. A miss is a kept large block or a fresh one, counted, and with the
/// heap check off there is nothing to trace.
#[inline(never)]
fn alloc_missed<const ZEROED: bool>(payload: u64, t: *const ThreadHeap) -> *mut u8 {
    // SAFETY: as in `alloc_cached`.
    let Some(t) = (unsafe { t.as_ref() }) else {
        return alloc_uncached(payload, ZEROED);
    };
    t.tally.add(&allocated(payload));
    if t.tally.state.get() != TALLY_OPEN {
        return settled_fresh::<ZEROED>(payload, t);
    }
    fresh::<ZEROED>(payload, t)
}

/// [`alloc_missed`] where the tally needs settling, out of line, so the miss
/// calls nothing but in tail position and needs no stack frame.
#[cold]
#[inline(never)]
fn settled_fresh<const ZEROED: bool>(payload: u64, t: &ThreadHeap) -> *mut u8 {
    settle_allocated(&t.tally, payload);
    fresh::<ZEROED>(payload, t)
}

/// Keep the allocator's heap for this thread in `t` from now on.
fn mirror_heap(t: &ThreadHeap) {
    #[cfg(not(test))]
    // SAFETY: `t` is this thread's, and lasts as long as the thread.
    unsafe {
        crate::allocator::Allocator::mirror(&raw const t.heap);
    }
    #[cfg(test)]
    let _ = t;
}

/// A fresh block of `payload` bytes for [`alloc_missed`], with its header.
///
/// A small one comes off the first page of its class with nothing called on
/// the way, so `alloc_missed` needs no stack frame for it. A large one goes
/// on in [`fresh_big`], and anything else in [`fresh_rest`].
#[cfg(not(test))]
#[inline(always)]
fn fresh<const ZEROED: bool>(payload: u64, t: &ThreadHeap) -> *mut u8 {
    use crate::allocator::Allocator;
    if payload > PAGED_MAX_PAYLOAD {
        return fresh_big::<ZEROED>(payload, t);
    }
    // A thread that hasn't kept its heap in `t` yet starts to in `fresh_rest`.
    let heap = t.heap.get();
    if heap.is_none() {
        return fresh_rest::<ZEROED>(payload, t);
    }
    let size = payload as usize + BURI_RT_HEADER;
    // SAFETY: `size` is at least the header, and the heap is this thread's.
    let raw = unsafe { Allocator::take_first(heap, size) };
    if raw.is_null() {
        return fresh_rest::<ZEROED>(payload, t);
    }
    // SAFETY: `raw` is a block of `size` bytes that nothing holds, so its
    // payload starts one past the header.
    unsafe {
        let p = raw.add(BURI_RT_HEADER);
        if ZEROED {
            std::ptr::write_bytes(p, 0, payload as usize);
        }
        headed(p, payload)
    }
}

/// [`fresh`] where the installed allocator is the system's.
#[cfg(test)]
#[inline(always)]
fn fresh<const ZEROED: bool>(payload: u64, t: &ThreadHeap) -> *mut u8 {
    if payload > CACHE_MAX_PAYLOAD {
        return fresh_big::<ZEROED>(payload, t);
    }
    fresh_rest::<ZEROED>(payload, t)
}

/// [`fresh`] past the first page of a small block's class: one from the
/// installed allocator. Until `t` names the thread's started heap, each
/// visit here looks it up again.
#[cold]
#[inline(never)]
fn fresh_rest<const ZEROED: bool>(payload: u64, t: &ThreadHeap) -> *mut u8 {
    if !t.heap.get().started() {
        mirror_heap(t);
    }
    // SAFETY: this thread's heap, and no reference into its cache is live.
    unsafe { late_grew(t) };
    fresh_from(None, payload, ZEROED)
}

/// [`fresh`] for a block past [`PAGED_MAX_PAYLOAD`]: one `t` kept, or one
/// from the platform allocator.
#[inline(never)]
fn fresh_big<const ZEROED: bool>(payload: u64, t: &ThreadHeap) -> *mut u8 {
    // SAFETY: this thread's heap, and no reference into its cache is live.
    unsafe { late_resume(t) };
    // SAFETY: `t` is this thread's, and no other reference to its big blocks
    // is live.
    let kept = unsafe { &mut *t.big.get() }.take(payload);
    fresh_from(kept, payload, ZEROED)
}

/// [`raw_block`] with its header, for [`fresh`].
#[inline(always)]
fn fresh_from(kept: Option<*mut u8>, payload: u64, zeroed: bool) -> *mut u8 {
    let raw = raw_block(kept, payload, zeroed);
    if raw.is_null() {
        buri_rt_abort_oom(payload);
    }
    // SAFETY: `raw` is a block of `BURI_RT_HEADER + payload` bytes, so its
    // payload starts one past the header.
    unsafe { headed(raw.add(BURI_RT_HEADER), payload) }
}

/// [`Tally::seen`] for one allocation of `payload` bytes, out of line, so the
/// miss above doesn't build the deltas it almost never needs.
#[cold]
#[inline(never)]
fn settle_allocated(tally: &Tally, payload: u64) {
    tally.settle(&allocated(payload));
}

/// Write a live header for `payload` bytes over the block whose payload is at
/// `p`, and return `p`.
///
/// # Safety
/// `p` is the payload of a block with `payload` usable bytes that nothing holds.
#[inline(always)]
unsafe fn headed(p: *mut u8, payload: u64) -> *mut u8 {
    // SAFETY: the caller promises the block.
    unsafe {
        header(p).write(Header {
            rc: 1,
            cap: payload | shared_mask(),
        });
    }
    p
}

/// [`buri_rt_free`]'s body with no heap check running: a small block into this
/// thread's cache. Anything else goes on in [`free_missed`], which asks
/// nothing this has answered, or in [`free_uncached`].
///
/// # Safety
/// As [`buri_rt_free`], and `p` is not null.
#[inline(always)]
unsafe fn free_cached(p: *mut u8, t: *const ThreadHeap) {
    if t.is_null() {
        // SAFETY: forwarded.
        return unsafe { free_uncached(p) };
    }
    // SAFETY: the caller promises a live payload pointer.
    let h = unsafe { &*header(p) };
    if h.rc == BURI_RT_IMMORTAL {
        return;
    }
    let cap = h.cap & BURI_RT_CAP_MASK;
    if h.cap & BURI_RT_CAP_ARENA != 0 {
        // SAFETY: forwarded.
        return unsafe { free_uncached(p) };
    }
    // SAFETY: this thread's own heap, and nothing derived from it escapes.
    let t = unsafe { &*t };
    // SAFETY: as above.
    let cache = unsafe { &mut *t.cache.get() };
    let bytes = slot_bytes(cap);
    if cap > CACHE_MAX_PAYLOAD || bytes > cache.room || cache.until_sweep <= 1 {
        // SAFETY: forwarded; the reference into the cache has ended.
        return unsafe { free_missed(t, p, cap) };
    }
    // Before the link is written, which the compiler can't tell apart from
    // these two words.
    cache.room -= bytes;
    cache.until_sweep -= 1;
    #[expect(
        clippy::indexing_slicing,
        reason = "`cap <= CACHE_MAX_PAYLOAD` was checked above, and there are `CACHE_SLOTS` of them"
    )]
    let slot = &mut cache.slots[cap as usize];
    // SAFETY: the block is dead, so its header is this file's to use as list
    // storage.
    unsafe { set_free_next(p, slot.head) };
    slot.head = p;
    slot.idle = 0;
    #[expect(clippy::indexing_slicing, reason = "as above")]
    bump(&t.tally.slots[cap as usize].given);
}

/// [`free_cached`] once the cache's fast push refused a block of `cap` bytes:
/// counted, then kept by the slow push or given back to the platform
/// allocator.
///
/// # Safety
/// As [`cache_push_slow`].
#[inline(never)]
unsafe fn free_missed(t: &ThreadHeap, p: *mut u8, cap: u64) {
    t.tally.add(&freed(cap));
    // SAFETY: forwarded.
    if !unsafe { cache_push_slow(t, p, cap) } {
        // SAFETY: `p - 16` is the allocation, and `layout_for(cap)` is the
        // layout it was created with.
        unsafe { dealloc(p.sub(BURI_RT_HEADER), layout_for(cap)) }
    }
}

/// A dead block of exactly `payload` usable bytes from this thread's cache,
/// with an allocation of `payload` bytes counted either way.
#[inline(always)]
fn cache_pop_counted(payload: u64) -> Option<*mut u8> {
    // `try_with` rather than `with`: a block freed while this thread's
    // destructors run must not panic, and the answer there is simply "no
    // cache".
    let popped = CACHE.try_with(|t| {
        let hit = if payload <= CACHE_MAX_PAYLOAD {
            cache_take(t, payload)
        } else {
            None
        };
        // A hit came from an armed cache, so the tally is open, and the hit
        // counted itself.
        if hit.is_none() {
            t.tally.add(&allocated(payload));
            t.tally.seen(&allocated(payload));
        }
        hit
    });
    popped.unwrap_or_else(|_| {
        retire(&allocated(payload));
        None
    })
}

/// The head of `payload`'s slot in `t`'s cache, if it has one, with the
/// allocation counted.
#[inline(always)]
fn cache_take(t: &ThreadHeap, payload: u64) -> Option<*mut u8> {
    // SAFETY: this thread's own cell, and no reference derived from it
    // escapes this function or crosses a call that could re-enter.
    let cache = unsafe { &mut *t.cache.get() };
    let slot = cache.slots.get_mut(payload as usize)?;
    let p = slot.head;
    if p.is_null() {
        return None;
    }
    // SAFETY: every pointer in a slot is a block this file freed, of
    // exactly `payload` usable bytes, whose header holds the next one.
    slot.head = unsafe { free_next(p) };
    // G6: the program wanted this size in this period, so the sweep
    // leaves the slot alone.
    slot.idle = 0;
    if let Some(n) = t.tally.slots.get(payload as usize) {
        bump(&n.taken);
    }
    cache.room += slot_bytes(payload);
    Some(p)
}

/// The allocation path of a process that has opened a scope at some point:
/// **a finished payload pointer**, or `None` to fall through to the platform
/// allocator.
///
/// Out of line from [`buri_rt_alloc`] on purpose. A program that never calls
/// `core/alloc::scoped` never reaches here, and the cost of the feature to that
/// program is [`scopes_exist`]'s relaxed load and a predictable branch — the
/// same shape as G3's marking latch, and for the same reason.
///
/// Inside, **two questions and one `tlv_get_addr`**. See [`Cache::arena`]: the
/// first draft of this slice put the arena in a thread-local of its own and
/// measured 2.4 ns on an allocate-and-free pair, which is a third of what the
/// pair costs.
///
/// The bump window is checked before the cache and the cache is not consulted
/// at all inside a scope: a cached block is the platform allocator's, and
/// handing one to a scope that will `munmap` around it would be a
/// use-after-free at the *next* allocation of that size on some other thread.
fn scoped_alloc(payload: u64, zeroed: bool) -> Option<*mut u8> {
    enum Take {
        Bumped(*mut u8),
        Arena(i64),
        Cached(*mut u8),
        Neither,
    }
    // `try_with` rather than `with`: an allocation while this thread's
    // destructors run must not panic, and the answer there is "no cache".
    let taken = CACHE
        .try_with(|c| {
            // SAFETY: `c` is this thread's own cell, and no reference derived
            // from it escapes this closure or crosses a call that could
            // re-enter.
            let cache = unsafe { &mut *c.cache.get() };
            if cache.arena != 0 {
                let need = block_bytes(payload);
                let rem = cache.arena_end.addr().saturating_sub(cache.arena_at.addr());
                if need <= rem {
                    let raw = cache.arena_at;
                    // SAFETY: `need <= rem`, so `raw.add(need)` stays inside the arena mapping.
                    cache.arena_at = unsafe { raw.add(need) };
                    return Take::Bumped(raw);
                }
                return Take::Arena(cache.arena.wrapping_sub(1) as i64);
            }
            if payload > CACHE_MAX_PAYLOAD {
                return Take::Neither;
            }
            let idx = payload as usize;
            let Some(slot) = cache.slots.get_mut(idx) else {
                return Take::Neither;
            };
            let p = slot.head;
            if p.is_null() {
                return Take::Neither;
            }
            // SAFETY: every pointer in a slot is a block this file freed, of
            // exactly `payload` usable bytes, whose header holds the next one.
            slot.head = unsafe { free_next(p) };
            // G6: the program wanted this size in this period, so the sweep
            // leaves the slot alone.
            slot.idle = 0;
            cache.room += slot_bytes(payload);
            Take::Cached(p)
        })
        .unwrap_or(Take::Neither);
    match taken {
        Take::Bumped(raw) => {
            // **A pooled block holds the last scope's bytes.** `MAP_ANON` is
            // zero-filled and the window only moves forward, so a mapping
            // fresh from the kernel needs nothing here — but `ARENA_POOL`
            // hands the same pages to the next scope, so the zeroing caller
            // has to be given what it asked for.
            //
            // SAFETY: `raw` names `BURI_RT_HEADER + payload` bytes this
            // thread has just reserved and nothing else holds.
            if zeroed {
                unsafe { std::ptr::write_bytes(raw.add(BURI_RT_HEADER), 0, payload as usize) };
            }
            Some(finish_with(raw, payload, BURI_RT_CAP_ARENA))
        }
        Take::Arena(handle) => {
            let p = arena_block(handle, payload)?;
            // SAFETY: as above; `p` is the payload pointer of a block this
            // call has just reserved.
            if zeroed {
                unsafe { std::ptr::write_bytes(p, 0, payload as usize) };
            }
            Some(p)
        }
        Take::Cached(p) => {
            // SAFETY: `p` is a payload pointer to a block with `payload` usable
            // bytes, which is exactly the range a zeroing caller wants written.
            unsafe {
                if zeroed {
                    std::ptr::write_bytes(p, 0, payload as usize);
                }
                Some(finish(p.sub(BURI_RT_HEADER), payload))
            }
        }
        Take::Neither => None,
    }
}

/// Keep a dead block of `cap` usable bytes in this thread's cache, if there is
/// room for it. `false` means the caller must return it to the allocator.
///
/// # Safety
/// `p` is a payload pointer whose block is dead, has exactly `cap` usable
/// bytes, and is not reachable from anywhere else.
///
/// Counts the free of `cap` bytes in the same visit to the thread-local.
#[inline(always)]
unsafe fn cache_push_counted(p: *mut u8, cap: u64) -> bool {
    let pushed = CACHE.try_with(|t| {
        // SAFETY: `t` is this thread's own cell, as in `cache_pop_counted`.
        let cache = unsafe { &mut *t.cache.get() };
        let bytes = slot_bytes(cap);
        // Everything but an accepted push between two sweeps is out of line,
        // so this closure stays small enough to inline into `buri_rt_free`
        // rather than costing a second frame on every free.
        if cap > CACHE_MAX_PAYLOAD || bytes > cache.room || cache.until_sweep <= 1 {
            t.tally.add(&freed(cap));
            // SAFETY: forwarded.
            return unsafe { cache_push_slow(t, p, cap) };
        }
        cache.room -= bytes;
        cache.until_sweep -= 1;
        #[expect(
            clippy::indexing_slicing,
            reason = "`cap <= CACHE_MAX_PAYLOAD` was checked above, and there are `CACHE_SLOTS` of them"
        )]
        let slot = &mut cache.slots[cap as usize];
        // SAFETY: the caller promises a dead block, so its header is this
        // file's to use as list storage.
        unsafe {
            set_free_next(p, slot.head);
        }
        slot.head = p;
        slot.idle = 0;
        #[expect(clippy::indexing_slicing, reason = "as above")]
        bump(&t.tally.slots[cap as usize].given);
        true
    });
    pushed.unwrap_or_else(|_| {
        retire(&freed(cap));
        false
    })
}

/// [`cache_push_counted`] past its fast path: a block too large to cache, a
/// cache that is unarmed, closed or full, or a push that is due a sweep. The
/// free is already in the tally.
///
/// # Safety
/// As [`cache_push_counted`].
#[cold]
#[inline(never)]
unsafe fn cache_push_slow(t: &ThreadHeap, p: *mut u8, cap: u64) -> bool {
    if cap > CACHE_MAX_PAYLOAD {
        return big_keep(t, p, cap);
    }
    let bytes = slot_bytes(cap);
    // SAFETY: this thread's own cache; read before taking any long-lived `&mut`
    // so `arm_freed` / `tick_freed` cannot alias an active `&mut Cache`.
    if bytes > unsafe { (*t.cache.get()).room } {
        // Unarmed, closed or full: the one place a push asks after the
        // tally, and the arm below needs it open first.
        t.tally.seen(&freed(cap));
        if unsafe { (*t.cache.get()).armed } {
            // G6: a refusal is still an operation. See `CACHE_SWEEP_OPS`.
            // SAFETY: this thread's own heap; no `&mut Cache` is live.
            unsafe { tick_freed(t) };
            return false;
        }
        // The thread's first free. Register the destructor that will drain
        // this cache, open it, and keep the block after all.
        // SAFETY: this thread's own heap; no `&mut Cache` is live.
        unsafe { arm_freed(t) };
        if bytes > unsafe { (*t.cache.get()).room } {
            return false;
        }
    }
    {
        // SAFETY: this thread's own cache; dropped before `tick_freed(t)`.
        let cache = unsafe { &mut *t.cache.get() };
        let Some(slot) = cache.slots.get_mut(cap as usize) else {
            return false;
        };
        // SAFETY: the caller promises a dead block, so its header is this file's
        // to use as list storage.
        unsafe {
            set_free_next(p, slot.head);
        }
        slot.head = p;
        slot.idle = 0;
        cache.room -= bytes;
    }
    // SAFETY: this thread's own heap; `cache` borrow has ended.
    unsafe { tick_freed(t) };
    true
}

/// [`Cache::tick`] from a free's slow path, where a count of zero means a
/// walk holds it there ([`walks_hold`]): an armed cache sweeps at one and
/// starts again from [`CACHE_SWEEP_OPS`], so its count never reaches zero on
/// its own. Telling the two apart is one compare more a sweep, of a count
/// already loaded, and nothing on any other free.
///
/// # Safety
/// `t` is this thread's heap, and no reference into its cache is live.
#[inline(always)]
unsafe fn tick_freed(t: &ThreadHeap) {
    // SAFETY: the caller's promise; read `until_sweep` without holding a
    // `&mut Cache` across calls that take `t`.
    unsafe {
        match (*t.cache.get()).until_sweep {
            0 => walks_resume_freed(t),
            1 => sweep_freed(t),
            n => (*t.cache.get()).until_sweep = n - 1,
        }
    }
}

/// [`tick_freed`] at the end of a period: the cache sweeps, and the late list
/// counts the sweep. Out of line, so the free paths keep no frame for it.
///
/// # Safety
/// As [`tick_freed`].
#[cold]
#[inline(never)]
unsafe fn sweep_freed(t: &ThreadHeap) {
    // SAFETY: the caller's promise; the reference ends before the late list
    // can run.
    unsafe {
        (*t.cache.get()).sweep();
        late_grew(t);
    }
}

/// [`tick_freed`] while a walk holds the count at zero: its list runs and
/// puts the count back, and the tick then counts as it would have.
///
/// # Safety
/// As [`tick_freed`].
#[cold]
#[inline(never)]
unsafe fn walks_resume_freed(t: &ThreadHeap) {
    // SAFETY: the caller's promise; each reference ends within its statement.
    unsafe {
        walks_resume(t);
        (*t.cache.get()).tick();
    }
}

// === G2 end ================================================================

// ---------------------------------------------------------------------------
// Large blocks
// ---------------------------------------------------------------------------
//
// **A block past `CACHE_MAX_PAYLOAD` was the system's, and that made a
// program's work depend on the machine.** macOS's `malloc` keeps a freed large
// block for reuse until the kernel reclaims it, on the kernel's schedule. A loop
// that made and dropped a 288 KB list each turn took it back from `malloc` for
// nothing on one run, and on the next, with memory short elsewhere, paid two
// Mach calls a turn for a new one: `map` over 2,000 records retired 19.6 M
// instructions or 30.7 M, run to run. A thread now keeps a few of them itself,
// so the same program makes the same calls every time.
//
// **After the tally in `ThreadHeap`**, not in `Cache` or a thread-local of its
// own: either of those moved the cache or the tally that every allocation
// reads, and the string programs' cycles moved by up to 9%.

/// How many blocks past [`CACHE_MAX_PAYLOAD`] a thread keeps.
const BIG_SLOTS: usize = 8;

/// The process's budget for kept large blocks, divided between threads as
/// [`CACHE_BYTES`] is, with a floor of [`BIG_BYTES_FLOOR`] a thread.
const BIG_BYTES: u64 = 16 << 20;

/// The least a thread may keep of [`BIG_BYTES`].
const BIG_BYTES_FLOOR: u64 = 1 << 20;

/// How many of `CACHE`'s sweeps a kept large block waits to be taken before it
/// goes back. Longer than [`CACHE_GRACE_SWEEPS`], because sweeps count small
/// blocks, and a loop turn that frees a few thousand of them between taking its
/// large ones spans several.
///
/// **A kept mapped block never ages**: it goes back only when
/// [`MAPPED_BUDGET`] needs its room or its thread ends. A string built again
/// spends its first 128 KiB in small blocks, whose sweeps gave back the last
/// string's block before the new one grew to take it, so every string faulted
/// its pages in again: 7% more faults and 0.3% more instructions in the json
/// benchmark.
const BIG_GRACE_SWEEPS: u8 = 16;

/// One thread's share of [`BIG_BYTES`].
fn big_budget() -> u64 {
    static BUDGET: AtomicU64 = AtomicU64::new(0);
    let cached = BUDGET.load(Ordering::Relaxed);
    if cached != 0 {
        return cached;
    }
    unsafe extern "C" {
        fn sysconf(name: core::ffi::c_int) -> core::ffi::c_long;
    }
    #[cfg(target_os = "macos")]
    const SC_NPROCESSORS_ONLN: core::ffi::c_int = 58;
    #[cfg(target_os = "linux")]
    const SC_NPROCESSORS_ONLN: core::ffi::c_int = 84;
    // SAFETY: POSIX `sysconf(_SC_NPROCESSORS_ONLN)` has no memory preconditions.
    let n = unsafe { sysconf(SC_NPROCESSORS_ONLN) };
    let threads = if n > 0 { n as u64 } else { 1 };
    let value = (BIG_BYTES / threads).max(BIG_BYTES_FLOOR);
    BUDGET.store(value, Ordering::Relaxed);
    value
}

/// One kept large block, or none where `p` is null.
#[derive(Clone, Copy)]
struct Big {
    /// The payload pointer.
    p: *mut u8,
    cap: u64,
    /// What it counts against its budget: its size, or a mapped block's
    /// [`Mapping::clean`], the most of it that can be in the footprint.
    bytes: u64,
    /// It is a mapped block, kept within [`MAPPED_BUDGET`] rather than
    /// [`big_budget`].
    mapped: bool,
    /// Sweeps since it was kept.
    idle: u8,
}

impl Big {
    /// Whether it can be handed out as a block of `size` bytes: one of
    /// exactly its size, or, mapped, one that fits its mapping. A growing
    /// block takes any that fits; any other leaves one that was written much
    /// further than it needs, which would hold those pages for its life.
    fn serves(&self, payload: u64, size: usize, growing: bool) -> bool {
        if self.p.is_null() {
            return false;
        }
        if self.cap == payload {
            return true;
        }
        if !self.mapped || !maps(size) {
            return false;
        }
        let raw = self.p.wrapping_sub(BURI_RT_HEADER);
        // SAFETY: a kept mapped block, which nothing else holds.
        let (room, clean) = unsafe { (map_room(raw), map_clean(raw)) };
        room >= size && (growing || clean <= size.saturating_mul(2))
    }
}

/// A thread's kept large blocks.
struct BigCache {
    slots: [Big; BIG_SLOTS],
    held: u64,
    /// What this thread last told [`RETAINED_BYTES`] these held.
    published: u64,
}

impl BigCache {
    /// A kept block for `payload` usable bytes, if there is one: one of
    /// exactly that size first, or a mapped one with room.
    fn take(&mut self, payload: u64) -> Option<*mut u8> {
        let size = slot_bytes(payload) as usize;
        let i = match self
            .slots
            .iter()
            .position(|b| !b.p.is_null() && b.cap == payload)
        {
            Some(i) => i,
            None if maps(size) => {
                let growing = GROWING.try_with(|g| g.0.get()).unwrap_or(false);
                self.slots
                    .iter()
                    .position(|b| b.serves(payload, size, growing))?
            }
            None => return None,
        };
        let big = self.slots.get_mut(i)?;
        let p = big.p;
        big.p = std::ptr::null_mut();
        let (mapped, bytes) = (big.mapped, big.bytes);
        self.forget(mapped, bytes);
        Some(p)
    }

    /// Take `bytes` of a kept block off the budgets.
    fn forget(&mut self, mapped: bool, bytes: u64) {
        self.held = self.held.saturating_sub(bytes);
        if mapped {
            MAPPED_KEPT.fetch_sub(bytes, Ordering::Relaxed);
        }
    }

    /// Keep dead block `p` of `cap` usable bytes, giving back the longest idle
    /// ones to make room. A block past the whole budget isn't kept.
    fn keep(&mut self, p: *mut u8, cap: u64) -> bool {
        let raw = p.wrapping_sub(BURI_RT_HEADER);
        let mapped = is_mapped(raw, slot_bytes(cap) as usize);
        let (bytes, budget) = if mapped {
            // SAFETY: a dead mapped block, as its size says.
            if unsafe { was_outgrown(raw) } {
                return false;
            }
            // SAFETY: as above.
            let clean = unsafe { map_clean(raw) } as u64;
            (clean, MAPPED_BUDGET)
        } else {
            (slot_bytes(cap), big_budget())
        };
        if bytes > budget {
            return false;
        }
        loop {
            let full = self.slots.iter().all(|b| !b.p.is_null());
            let used = if mapped {
                MAPPED_KEPT.load(Ordering::Relaxed)
            } else {
                self.slots
                    .iter()
                    .filter(|b| !b.p.is_null() && !b.mapped)
                    .map(|b| b.bytes)
                    .sum()
            };
            if !full && used + bytes <= budget {
                break;
            }
            // The first of the longest idle of the kind over budget, so the
            // choice depends on nothing but this thread's own frees.
            let mut oldest: Option<(usize, u8)> = None;
            for (i, b) in self.slots.iter().enumerate() {
                if !b.p.is_null()
                    && (full || b.mapped == mapped)
                    && oldest.is_none_or(|(_, idle)| b.idle > idle)
                {
                    oldest = Some((i, b.idle));
                }
            }
            let Some((i, _)) = oldest else { return false };
            self.release(i);
        }
        let Some(big) = self.slots.iter_mut().find(|b| b.p.is_null()) else {
            return false;
        };
        *big = Big {
            p,
            cap,
            bytes,
            mapped,
            idle: 0,
        };
        self.held += bytes;
        if mapped {
            MAPPED_KEPT.fetch_add(bytes, Ordering::Relaxed);
        }
        true
    }

    /// Give kept block `i` back to the global allocator.
    fn release(&mut self, i: usize) {
        let Some(big) = self.slots.get_mut(i) else {
            return;
        };
        let (p, cap, bytes, mapped) = (big.p, big.cap, big.bytes, big.mapped);
        if p.is_null() {
            return;
        }
        big.p = std::ptr::null_mut();
        self.forget(mapped, bytes);
        // SAFETY: a dead block this file kept, of exactly `cap` usable bytes,
        // so `p - 16` is the allocation and `layout_for(cap)` its layout.
        unsafe { dealloc(p.sub(BURI_RT_HEADER), layout_for(cap)) }
    }

    /// Age every kept block but the mapped ones one sweep, and give back
    /// those past the grace.
    fn sweep(&mut self) {
        for i in 0..BIG_SLOTS {
            let Some(big) = self.slots.get_mut(i) else {
                break;
            };
            if big.p.is_null() || big.mapped {
                continue;
            }
            if big.idle < BIG_GRACE_SWEEPS {
                big.idle += 1;
            } else {
                self.release(i);
            }
        }
        self.publish();
    }

    /// Tell [`RETAINED_BYTES`] what this thread holds here now.
    fn publish(&mut self) {
        if self.held >= self.published {
            RETAINED_BYTES.fetch_add(self.held - self.published, Ordering::Relaxed);
        } else {
            RETAINED_BYTES.fetch_sub(self.published - self.held, Ordering::Relaxed);
        }
        self.published = self.held;
    }
}

/// A kept block of exactly `payload` usable bytes, for an allocation
/// [`cache_pop_counted`] has already counted and missed.
#[cold]
#[inline(never)]
fn big_take(payload: u64) -> Option<*mut u8> {
    // SAFETY: this thread's own cell; no reference to it outlives the closure.
    CACHE
        .try_with(|t| unsafe { &mut *t.big.get() }.take(payload))
        .ok()
        .flatten()
}

/// [`cache_push_slow`] for a block past [`CACHE_MAX_PAYLOAD`]: kept if it is
/// past [`PAGED_MAX_PAYLOAD`] too and this thread's cache is open. The free
/// is already in the tally.
#[cold]
#[inline(never)]
fn big_keep(t: &ThreadHeap, p: *mut u8, cap: u64) -> bool {
    t.tally.seen(&freed(cap));
    // SAFETY: this thread's own cell, and the caller's reference to it has
    // ended.
    if !unsafe { &*t.cache.get() }.armed {
        // SAFETY: this thread's own heap, and no reference into its cache is
        // live.
        unsafe { arm_freed(t) };
    }
    // SAFETY: this thread's own cache, taken again after any arm.
    let cache = unsafe { &mut *t.cache.get() };
    // A closed or unarmable cache keeps nothing, so nothing outlives the
    // drain that would give it back.
    // SAFETY: this thread's own cell, as above.
    let kept =
        cache.limit != 0 && cap > PAGED_MAX_PAYLOAD && unsafe { &mut *t.big.get() }.keep(p, cap);
    // SAFETY: this thread's own heap; `cache` is not used again.
    unsafe { tick_freed(t) };
    kept
}

/// Arm this thread's cache from a free's slow path. A walk on a thread whose
/// cache is not armed yet may have put blocks off: they run first, before
/// arming sets the count [`walks_hold`] holds.
///
/// # Safety
/// `t` is this thread's heap, and no reference into its cache is live.
#[cold]
#[inline(never)]
unsafe fn arm_freed(t: &ThreadHeap) {
    // SAFETY: the caller's promise; the cache is taken after the walks ran.
    unsafe {
        walks_resume(t);
        (*t.cache.get()).arm();
    }
}

/// [`BigCache::sweep`], from `CACHE`'s sweep.
fn big_sweep() {
    // SAFETY: this thread's own cell; no reference to it outlives the closure.
    let _ = CACHE.try_with(|t| unsafe { &mut *t.big.get() }.sweep());
}

/// Give every kept large block back, from `CACHE`'s close at thread exit.
fn big_close() {
    let _ = CACHE.try_with(|t| {
        // SAFETY: this thread's own cell; no reference to it outlives the closure.
        let big = unsafe { &mut *t.big.get() };
        for i in 0..BIG_SLOTS {
            big.release(i);
        }
        big.publish();
    });
}

/// Grow or shrink a block in place where the allocator can, preserving `rc`.
///
/// This is the fallback half of in-place reuse: the *uniquely owned, spare
/// capacity* case never gets here, because the backend's `rc == 1` test writes
/// the element and returns the same pointer. This is what runs when the
/// capacity ran out and the value is still unique.
///
/// # Safety
/// `p` must be a live payload pointer from [`buri_rt_alloc`], and the caller
/// must hold the only reference to it (`rc == 1`). Aliased reallocation would
/// leave every other holder with a dangling pointer, which is why the backend
/// only emits this under the uniqueness test.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_realloc(p: *mut u8, payload: u64) -> *mut u8 {
    if p.is_null() {
        return buri_rt_alloc(payload);
    }
    // SAFETY: the caller promises a live payload pointer, and a quarantined
    // block's header is readable too.
    if unsafe { is_quarantined(p) } {
        heap_use_after_free(b"realloc");
    }
    // The block is about to move or grow, so an index of its bytes would be
    // about a block that is gone (`scalars.rs`).
    crate::scalars::forget(p);
    // SAFETY: the caller promises a live payload pointer.
    let (old_cap, rc, flags) = unsafe {
        let h = header(p);
        (cap_of(h), (*h).rc, (*h).cap & BURI_RT_CAP_FLAGS)
    };
    // Under the quarantine, a growth never happens in place. `realloc` may
    // move the block and hand the old pages straight back to the allocator,
    // which is precisely the recycling this mode exists to stop: a stale
    // pointer into the old block would then read whatever the next value
    // wrote. Allocate, copy, and quarantine the old one instead — the arena
    // arm below already does exactly this for its own reason, so this is that
    // path taken by everybody.
    if heap_check().quarantines() && flags & BURI_RT_CAP_ARENA == 0 {
        let fresh = buri_rt_alloc(payload);
        // SAFETY: `fresh` has `payload` usable bytes and `p` has `old_cap`;
        // the two do not overlap, because nothing else holds `fresh`.
        unsafe {
            std::ptr::copy_nonoverlapping(p.cast_const(), fresh, old_cap.min(payload) as usize);
            // The count travels with the value, as it does on both arms below,
            // and so does the mark: a shared block that grew under this mode
            // must not come out counted non-atomically.
            (*header(fresh)).rc = rc;
            (*header(fresh)).cap |= flags & BURI_RT_CAP_SHARED;
            // `rc` was moved to `fresh`, so this call's own view of the block
            // must be the dead one: `buri_rt_free` reads the header to decide
            // whether the block is immortal, and a live count there would be a
            // second reference to a block that has none.
            (*header(p)).rc = 1;
            buri_rt_free(p);
        }
        // A growth is one block before and one block after, whichever way this
        // function reached it, so the *cumulative* counters are corrected back
        // to what the in-place arm below would have left: this mode may not
        // move a number a program or a probe can read.
        // Taking the same amount off both sides leaves live where it is.
        let bytes = payload.saturating_sub(old_cap).wrapping_sub(payload);
        let one_less = 1u64.wrapping_neg();
        count([
            (ALLOCATED_BLOCKS, one_less),
            (FREED_BLOCKS, one_less),
            (ALLOCATED_BYTES, bytes),
            (FREED_BYTES, bytes),
        ]);
        return fresh;
    }
    // G5: a bump allocator cannot grow the block it handed out last but one, so
    // an arena block is grown the way a bump allocator grows anything —
    // allocate, copy, abandon. The new block comes from whichever allocator is
    // active *now*, which is the same rule `buri_rt_alloc` follows and the same
    // one that makes the copy at the scope's boundary the only way out.
    if flags & BURI_RT_CAP_ARENA != 0 {
        let fresh = buri_rt_alloc(payload);
        // SAFETY: `fresh` has `payload` usable bytes and `p` has `old_cap`;
        // the two blocks do not overlap, because `fresh` is an allocation
        // nothing else holds.
        unsafe {
            std::ptr::copy_nonoverlapping(p.cast_const(), fresh, old_cap.min(payload) as usize);
            // The count travels with the value, exactly as it does below, and
            // so does the mark.
            (*header(fresh)).rc = rc;
            (*header(fresh)).cap |= flags & BURI_RT_CAP_SHARED;
            // Not a `dealloc`: this only takes the old block out of `LIVE_*`,
            // because its pages belong to the scope.
            buri_rt_free(p);
        }
        return fresh;
    }
    let old = layout_for(old_cap);
    let new = layout_for(payload);
    // SAFETY: `p - 16` is the allocation `old` describes, and `new.size()` is
    // non-zero.
    let raw = unsafe { realloc(p.sub(BURI_RT_HEADER), old, new.size()) };
    if raw.is_null() {
        buri_rt_abort_oom(payload);
    }
    // SAFETY: `raw` is a live allocation of at least the header's size.
    unsafe {
        raw.cast::<Header>().write(Header {
            rc,
            cap: payload | flags,
        });
    }
    count([
        (ALLOCATED_BYTES, payload.saturating_sub(old_cap)),
        (FREED_BYTES, old_cap.saturating_sub(payload)),
    ]);
    // SAFETY: in bounds, as in `finish`.
    unsafe { raw.add(BURI_RT_HEADER) }
}

/// Return a block to the allocator. Drop glue has already run.
///
/// This is the tail of `decref`, split out because the backend open-codes
/// everything up to it and calls only the cold path. Freeing an `IMMORTAL`
/// block is a no-op rather than an error: a generic path can reach one, and
/// that is the whole reason the sentinel exists.
///
/// # Safety
/// `p` must be a live payload pointer from [`buri_rt_alloc`] with no remaining
/// references, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_free(p: *mut u8) {
    if p.is_null() {
        return;
    }
    // A shipped program's gate is clear, and it gets a copy of the body with
    // every check folded away: no quarantine test, no trace, no index lookup,
    // and none of their registers saved on the way in. On Linux the gate is
    // folded into the heap's own offset, which reads zero while a bit is set.
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "aarch64", target_arch = "x86_64"),
        not(miri)
    ))]
    let t = heap_offset::free();
    #[cfg(not(all(
        target_os = "linux",
        any(target_arch = "aarch64", target_arch = "x86_64"),
        not(miri)
    )))]
    let t = if gated(FREE_GATE) {
        std::ptr::null()
    } else {
        heap_fast()
    };
    if t.is_null() {
        // SAFETY: forwarded.
        unsafe { free_gated(p) }
    } else {
        // SAFETY: forwarded.
        unsafe { free_cached(p, t) }
    }
}

/// [`buri_rt_free`] with a bit of [`GATE`] set: the heap check is on or
/// undecided, or some block may have a scalar index to forget. Also where a
/// free goes while this thread's heap can't be found without a call.
///
/// # Safety
/// As [`buri_rt_free`], and `p` is not null.
#[inline(never)]
unsafe fn free_gated(p: *mut u8) {
    if !heap_check_off() {
        // SAFETY: forwarded.
        return unsafe { free_checked(p, heap_check()) };
    }
    if crate::scalars::indexed(p) {
        // SAFETY: forwarded.
        return unsafe { free_uncached(p) };
    }
    // SAFETY: forwarded.
    unsafe { free_cached(p, heap_fast()) }
}

/// Run `drop_glue` on a block that has died, then [`buri_rt_free`] it: the
/// dying path of a native decrement whose type has glue. It is one call so
/// that the decrement's surviving path saves no registers for it.
///
/// # Safety
/// `p` is a live payload pointer with no remaining references, and
/// `drop_glue` is the drop glue for the type `p` holds.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_drop(p: *mut u8, drop_glue: extern "C" fn(*mut u8)) {
    // SAFETY: forwarded.
    unsafe { walk_block(p, drop_glue, true) }
}

// ---------------------------------------------------------------------------
// Glue walks in bounded stack
// ---------------------------------------------------------------------------
//
// A release glue releases the blocks its value holds, and a block that dies
// there runs its own glue: the walk recurses once per block it frees, so a
// cons list of a million nodes is a million frames deep at its last use. The
// copy glue recurses the same way, once per block it copies. Either one ran
// out of stack on a long list or a deep tree.
//
// So every block a glue walk reaches goes through [`walk_block`], which
// compares the stack pointer with a floor kept for the stack the thread is
// on. Above it, the walk recurses as it always did, and that compare is all a
// shallow walk pays: no count to keep, and nothing to look at once the glue
// returns. At or under it, the walk puts the block on this thread's list and
// returns. Each block on the list is dead (a release) or fresh (a copy), so
// nothing else reads it in between, and the order the blocks are walked in
// changes no count and no byte.
//
// The list is run by the thread's next free once a block is on it
// ([`walks_hold`]), which for a release is the free of the block whose glue
// put it off; by [`buri_rt_copy_block`] once a copy's glue returns; and at
// the latest when the thread's cache is drained.

/// The bytes a stack keeps under a walk's floor: the frames of a walk at the
/// floor, its glue, a free's slow path and the list's growth, with room to
/// spare.
const WALK_MARGIN: usize = 64 << 10;

/// The most stack, under its top, a glue walk recurses into: 8 MiB, the whole
/// machine stack of a process's main thread. Under the copy-and-patch
/// backend each level also takes a frame of the Buri stack, which is 64 MiB,
/// and a task's machine stack is 64 MiB too, so this keeps the Buri stack's
/// share of a walk where it is on the main thread.
const WALK_STACK: usize = 8 << 20;

/// How deep a walk recurses on a stack with no floor, one no switch named and
/// not the thread's own. A level is a glue frame and a runtime frame, a few
/// hundred bytes, so this stays well inside the smallest machine stack a walk
/// runs on.
const WALK_DEPTH: u32 = 128;

/// One block put off: walk `glue` over `p`, then free `p` for a release.
#[derive(Clone, Copy)]
struct Pending {
    p: *mut u8,
    glue: extern "C" fn(*mut u8),
    free: bool,
}

/// The glue walks on one thread: the floor of the stack it is on, and the
/// blocks they put off.
///
/// All zeros to start, as the rest of [`ThreadHeap`] is, or every program
/// stores its initial value: so the floor is kept complemented, and the list
/// is a pointer, null until a walk goes deep. The list is given back once it
/// is run, and never dropped otherwise, so the thread-local holding it needs
/// no destructor (see [`CacheDrain`]).
/// Raw malloc-backed growable list of [`Pending`] entries, so deferred drop
/// walks never pull `alloc::raw_vec::handle_error` -> `std::backtrace_rs`.
struct PendingList {
    ptr: *mut Pending,
    len: usize,
    cap: usize,
}

impl PendingList {
    unsafe fn alloc_new() -> *mut PendingList {
        unsafe extern "C" {
            fn malloc(size: usize) -> *mut core::ffi::c_void;
        }
        // SAFETY: allocates space for one `PendingList`.
        let raw = unsafe { malloc(size_of::<PendingList>()) }.cast::<PendingList>();
        if raw.is_null() {
            buri_rt_abort_oom(size_of::<PendingList>() as u64);
        }
        // SAFETY: `raw` is non-null and aligned for `PendingList`.
        unsafe {
            raw.write(PendingList {
                ptr: std::ptr::null_mut(),
                len: 0,
                cap: 0,
            });
        }
        raw
    }

    fn push(&mut self, item: Pending) {
        unsafe extern "C" {
            fn realloc(ptr: *mut core::ffi::c_void, size: usize) -> *mut core::ffi::c_void;
        }
        if self.len == self.cap {
            let next_cap = if self.cap == 0 { 16 } else { self.cap * 2 };
            let bytes = next_cap * size_of::<Pending>();
            // SAFETY: `self.ptr` is null or came from `realloc`.
            let next = unsafe { realloc(self.ptr.cast(), bytes) }.cast::<Pending>();
            if next.is_null() {
                buri_rt_abort_oom(bytes as u64);
            }
            if valgrind::freshening() {
                valgrind::fresh(next.cast(), bytes);
            }
            self.ptr = next;
            self.cap = next_cap;
        }
        // SAFETY: `self.len < self.cap`.
        unsafe { self.ptr.add(self.len).write(item) };
        self.len += 1;
    }

    fn pop(&mut self) -> Option<Pending> {
        if self.len == 0 {
            return None;
        }
        self.len -= 1;
        // SAFETY: `self.len` was in bounds.
        Some(unsafe { self.ptr.add(self.len).read() })
    }

    fn as_slice(&self) -> &[Pending] {
        if self.ptr.is_null() || self.len == 0 {
            &[]
        } else {
            // SAFETY: `self.len <= self.cap` initialized `Pending` entries.
            unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
        }
    }

    unsafe fn free_raw(raw: *mut PendingList) {
        unsafe extern "C" {
            fn free(ptr: *mut core::ffi::c_void);
        }
        if raw.is_null() {
            return;
        }
        // SAFETY: `raw` came from `alloc_new` and `(*raw).ptr` came from `realloc` or is null.
        unsafe {
            if !(*raw).ptr.is_null() {
                free((*raw).ptr.cast());
            }
            free(raw.cast());
        }
    }
}

#[repr(C, align(64))]
struct Walks {
    /// `!floor`, where a walk whose stack pointer is at or under `floor` puts
    /// its block off; zero while no floor is known for this stack. In this
    /// form one add of the stack pointer, whose carry is "above the floor",
    /// answers both.
    floor_not: usize,
    pending: *mut PendingList,
    /// The cache's `until_sweep` while [`walks_hold`] holds it at zero.
    until_sweep: u64,
    /// How deep the walks are on a stack with no floor.
    depth: u32,
    /// [`walks_hold`] holds `until_sweep` at zero.
    held: bool,
    /// The list is being run.
    running: bool,
    /// This stack's floor was asked for and there is none: the walks count
    /// their depth instead.
    floorless: bool,
    /// The blocks [`buri_rt_drop_late`] left, null while there are none.
    late: *mut PendingList,
    /// How many sweeps and growths since a block was left there.
    late_grown: u32,
}

/// This thread's stack pointer.
#[inline(always)]
fn stack_pointer() -> usize {
    let sp: usize;
    // SAFETY: reads a register.
    #[cfg(target_arch = "aarch64")]
    unsafe {
        core::arch::asm!("mov {}, sp", out(reg) sp, options(nomem, nostack, preserves_flags));
    }
    // SAFETY: reads a register.
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::asm!("mov {}, rsp", out(reg) sp, options(nomem, nostack, preserves_flags));
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        let here = 0u8;
        sp = std::ptr::from_ref(&here).addr();
    }
    sp
}

/// Whether a walk may recurse here: the stack pointer is above the floor.
/// False while no floor is known.
///
/// # Safety
/// `w` is this thread's [`Walks`].
#[inline(always)]
unsafe fn walk_above(w: *const Walks) -> bool {
    #[cfg(miri)]
    {
        let _ = w;
        return true;
    }
    #[cfg(not(miri))]
    {
        // SAFETY: the caller's promise.
        let floor_not = unsafe { (*w).floor_not };
        // On aarch64 the add reads the stack pointer itself and the branch reads
        // its carry: an instruction fewer on every walk than copying the stack
        // pointer out first.
        #[cfg(target_arch = "aarch64")]
        // SAFETY: compares two registers and branches; touches nothing else.
        unsafe {
            core::arch::asm!(
                "cmn sp, {f}",
                "b.lo {low}",
                f = in(reg) floor_not,
                low = label { return false },
                options(nomem, nostack),
            );
            true
        }
        #[cfg(not(target_arch = "aarch64"))]
        stack_pointer().overflowing_add(floor_not).1
    }
}

/// Walk `glue` over the block `p` and, for a release, free it, putting it off
/// at or under this stack's floor.
///
/// # Safety
/// `p` is a live payload pointer that nothing else reads until the walk's
/// list is run: dead for a release (`free`), fresh for a copy. `glue` is the
/// release or copy glue for the type `p` holds.
#[inline(always)]
unsafe fn walk_block(p: *mut u8, glue: extern "C" fn(*mut u8), free: bool) {
    let t = heap_fast();
    if t.is_null() {
        // SAFETY: forwarded.
        return unsafe { walk_unarmed(p, glue, free) };
    }
    // SAFETY: this thread's own heap, which the free reads from the address
    // the walk already has rather than finding it again.
    unsafe {
        if !walk_above((*t).walks.get()) {
            return walk_low(p, glue, free, t, move |p| free_known(p, t));
        }
        glue(p);
        if free {
            free_known(p, t);
        }
    }
}

/// [`walk_block`] for a copy, which is not done until the blocks its walk put
/// off are copied too.
///
/// # Safety
/// As [`walk_block`].
#[inline(always)]
unsafe fn walk_copy(p: *mut u8, glue: extern "C" fn(*mut u8)) {
    let t = heap_fast();
    if t.is_null() {
        // SAFETY: forwarded.
        return unsafe { walk_unarmed(p, glue, false) };
    }
    // SAFETY: this thread's own heap.
    unsafe {
        let w = (*t).walks.get();
        if walk_above(w) {
            glue(p);
        } else {
            walk_low(p, glue, false, t, |_| {});
        }
        if !(*w).pending.is_null() {
            walks_run(t);
        }
    }
}

/// [`walk_block`] where [`heap_fast`] has no answer: before this thread's
/// cache is armed, or under the heap check. `CACHE` has no destructor, so it
/// is there for as long as the thread is.
///
/// # Safety
/// As [`walk_block`].
#[inline(never)]
unsafe fn walk_unarmed(p: *mut u8, glue: extern "C" fn(*mut u8), free: bool) {
    let t = CACHE.with(std::ptr::from_ref);
    // SAFETY: this thread's own heap.
    unsafe {
        if !walk_above((*t).walks.get()) {
            return walk_low(p, glue, free, t, |p| buri_rt_free(p));
        }
        glue(p);
        if free {
            buri_rt_free(p);
        } else {
            walks_run(t);
        }
    }
}

/// [`walk_block`] at or under the floor, or where none is known: learn the
/// thread's own, put the block off under it, or on a stack with none, count
/// the depth instead.
///
/// # Safety
/// As [`walk_block`], and `t` is this thread's heap.
#[cold]
#[inline(never)]
unsafe fn walk_low(
    p: *mut u8,
    glue: extern "C" fn(*mut u8),
    free: bool,
    t: *const ThreadHeap,
    give_back: impl FnOnce(*mut u8),
) {
    // SAFETY: this thread's own walks; no reference to them outlives a
    // statement, so the glue call below can reach them again.
    unsafe {
        let w = (*t).walks.get();
        if (*w).floor_not == 0 && !(*w).floorless {
            match thread_stack_floor() {
                Some(floor) => (*w).floor_not = !floor,
                None => (*w).floorless = true,
            }
        }
        if (*w).floor_not != 0 {
            if !walk_above(w) {
                return put_off(t, p, glue, free);
            }
            glue(p);
        } else {
            let depth = (*w).depth;
            if depth >= WALK_DEPTH {
                return put_off(t, p, glue, free);
            }
            (*w).depth = depth + 1;
            glue(p);
            (*w).depth = depth;
            if depth == 0 {
                walks_run(t);
            }
        }
    }
    if free {
        give_back(p);
    }
}

/// [`buri_rt_free`] of a block that is not null, on the thread whose heap is
/// `t`. The gate is read here, after the glue, as `buri_rt_free` reads it.
///
/// # Safety
/// As [`buri_rt_free`], `p` is not null, and `t` is this thread's heap.
#[inline(always)]
unsafe fn free_known(p: *mut u8, t: *const ThreadHeap) {
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "aarch64", target_arch = "x86_64"),
        not(miri)
    ))]
    let open = !heap_offset::free().is_null();
    #[cfg(not(all(
        target_os = "linux",
        any(target_arch = "aarch64", target_arch = "x86_64"),
        not(miri)
    )))]
    let open = !gated(FREE_GATE);
    if open {
        // SAFETY: forwarded.
        unsafe { free_cached(p, t) }
    } else {
        // SAFETY: forwarded.
        unsafe { free_gated(p) }
    }
}

/// The floor of the thread's own stack, if the stack pointer is on it.
#[cold]
fn thread_stack_floor() -> Option<usize> {
    let (low, top) = thread_stack()?;
    let sp = stack_pointer();
    (low < sp && sp <= top).then(|| walk_floor(low, top))
}

/// The floor of a stack from `low` to `top`: [`WALK_MARGIN`] above its low
/// end, and no more than [`WALK_STACK`] under its top.
fn walk_floor(low: usize, top: usize) -> usize {
    (low + WALK_MARGIN).max(top.saturating_sub(WALK_STACK))
}

/// The thread's own machine stack, `(low, top)`.
#[cfg(target_os = "macos")]
fn thread_stack() -> Option<(usize, usize)> {
    unsafe extern "C" {
        fn pthread_self() -> usize;
        fn pthread_get_stackaddr_np(thread: usize) -> *mut u8;
        fn pthread_get_stacksize_np(thread: usize) -> usize;
    }
    // SAFETY: asks about the calling thread, which is running.
    let (top, size) = unsafe {
        let me = pthread_self();
        (
            pthread_get_stackaddr_np(me).addr(),
            pthread_get_stacksize_np(me),
        )
    };
    Some((top.checked_sub(size)?, top))
}

/// The thread's own machine stack, `(low, top)`.
#[cfg(target_os = "linux")]
fn thread_stack() -> Option<(usize, usize)> {
    unsafe extern "C" {
        fn pthread_self() -> usize;
        fn pthread_getattr_np(thread: usize, attr: *mut u64) -> i32;
        fn pthread_attr_getstack(attr: *const u64, addr: *mut *mut u8, size: *mut usize) -> i32;
        fn pthread_attr_destroy(attr: *mut u64) -> i32;
    }
    // Larger than any libc's `pthread_attr_t`: 56 or 64 bytes.
    let mut attr = [0u64; 16];
    let (mut low, mut size) = (std::ptr::null_mut(), 0usize);
    // SAFETY: `attr` is room for an attribute, initialised by the first call
    // and destroyed by the last; asks about the calling thread.
    unsafe {
        if pthread_getattr_np(pthread_self(), attr.as_mut_ptr()) != 0 {
            return None;
        }
        let got = pthread_attr_getstack(attr.as_ptr(), &raw mut low, &raw mut size);
        pthread_attr_destroy(attr.as_mut_ptr());
        if got != 0 {
            return None;
        }
    }
    let top = low.addr().checked_add(size)?;
    // musl answers the main thread's stack as far as it has grown so far, so
    // the floor would sit near where the program started and put off nearly
    // every walk. The kernel lets that stack grow to its limit and keeps
    // other mappings out of the way, so the limit is its size.
    if main_thread()
        && let Some(limit) = stack_limit()
    {
        return Some((top.checked_sub(limit.max(size))?, top));
    }
    Some((low.addr(), top))
}

/// Whether this is the process's first thread.
#[cfg(target_os = "linux")]
fn main_thread() -> bool {
    unsafe extern "C" {
        fn getpid() -> i32;
        fn gettid() -> i32;
    }
    // SAFETY: neither reads or writes memory.
    unsafe { getpid() == gettid() }
}

/// The soft limit on the main thread's stack, if it has one.
#[cfg(target_os = "linux")]
fn stack_limit() -> Option<usize> {
    unsafe extern "C" {
        fn getrlimit(resource: i32, limit: *mut [u64; 2]) -> i32;
    }
    const RLIMIT_STACK: i32 = 3;
    let mut limit = [0u64; 2];
    // SAFETY: `limit` is room for a `struct rlimit`, two 64-bit counts.
    if unsafe { getrlimit(RLIMIT_STACK, &raw mut limit) } != 0 || limit[0] == u64::MAX {
        return None;
    }
    usize::try_from(limit[0]).ok()
}

/// The thread's own machine stack, where the platform doesn't say.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn thread_stack() -> Option<(usize, usize)> {
    None
}

/// Move this thread's walks onto the task stack mapped at `base`, which it is
/// about to switch to, and answer what to give [`walks_leave`] once it is
/// back. Never inlined: a thread-local read inlined into `turn` could be
/// reused after its switch, on another thread.
#[inline(never)]
pub(crate) fn walks_enter_task_stack(base: *mut u8) -> usize {
    walks_enter(
        base.wrapping_add(BURI_RT_STACK_GUARD),
        task_stack_start(base),
    )
}

/// [`walks_enter_task_stack`] for the stack from `low` to `top`.
fn walks_enter(low: *mut u8, top: *mut u8) -> usize {
    CACHE.with(|t| {
        // SAFETY: this thread's own walks, and no walk runs across a switch.
        unsafe {
            let w = t.walks.get();
            let was = (*w).floor_not | usize::from((*w).floorless);
            (*w).floor_not = !walk_floor(low.addr(), top.addr());
            (*w).floorless = false;
            was
        }
    })
}

/// Put back what [`walks_enter`] answered, once this thread is done running
/// on the stack it moved to. Never inlined, as [`walks_enter_task_stack`].
#[inline(never)]
pub(crate) fn walks_leave(was: usize) {
    CACHE.with(|t| {
        // SAFETY: as in `walks_enter`.
        unsafe {
            let w = t.walks.get();
            // No floor's complement is 1: `walks_enter` marked a floorless
            // stack with it.
            (*w).floorless = was == 1;
            (*w).floor_not = if was == 1 { 0 } else { was };
        }
    })
}

/// Walk one block.
///
/// # Safety
/// As [`walk_block`].
#[inline(always)]
unsafe fn run_pending(e: Pending) {
    (e.glue)(e.p);
    if e.free {
        // SAFETY: the block died and its glue has run.
        unsafe { buri_rt_free(e.p) }
    }
}

/// Add `p` to this thread's list and, unless the list is running, see that
/// the next free runs it ([`walks_hold`]).
///
/// # Safety
/// `t` is this thread's heap.
#[cold]
#[inline(never)]
unsafe fn put_off(t: *const ThreadHeap, p: *mut u8, glue: extern "C" fn(*mut u8), free: bool) {
    // SAFETY: this thread's own walks.
    unsafe {
        let w = (*t).walks.get();
        if (*w).pending.is_null() {
            (*w).pending = PendingList::alloc_new();
        }
        (*(*w).pending).push(Pending { p, glue, free });
        if !(*w).running && !(*w).held {
            walks_hold(t);
        }
    }
}

/// Send this thread's next free off the fast path, to run the list: hold the
/// cache's count of operations to the next sweep at zero, which only a slow
/// path reads, keeping the count to put back. The free that finds the sweep
/// due runs the list first ([`tick_freed`]).
///
/// # Safety
/// `t` is this thread's heap.
#[cold]
unsafe fn walks_hold(t: *const ThreadHeap) {
    // SAFETY: this thread's own walks and cache; neither reference crosses a call.
    unsafe {
        let w = (*t).walks.get();
        let cache = &mut *(*t).cache.get();
        (*w).until_sweep = cache.until_sweep;
        cache.until_sweep = 0;
        (*w).held = true;
    }
}

/// Run this thread's list if a walk put blocks off: what a free's slow path
/// does first.
///
/// # Safety
/// `t` is this thread's heap, and no reference into its cache is live.
#[inline(always)]
unsafe fn walks_resume(t: *const ThreadHeap) {
    // SAFETY: the caller's promise.
    if unsafe { (*(*t).walks.get()).held } {
        // SAFETY: as above.
        unsafe { walks_run(t) }
    }
}

/// [`walks_resume`] where the heap has to be found.
fn walks_resume_here() {
    let _ = CACHE.try_with(|t| {
        // SAFETY: this thread's own heap, and the caller holds no reference
        // into it.
        unsafe { walks_resume(t) }
    });
}

/// Run this thread's list until it is empty, then give it back, putting back
/// the count [`walks_hold`] held. A walk that goes deep inside puts its block
/// on the same list, which this loop runs too.
///
/// # Safety
/// `t` is this thread's heap, and no reference into its cache is live.
#[cold]
#[inline(never)]
unsafe fn walks_run(t: *const ThreadHeap) {
    // SAFETY: this thread's own walks. No reference to the list lives across
    // a walk, which may put more blocks on it.
    unsafe {
        let w = (*t).walks.get();
        if (*w).running || (*w).pending.is_null() {
            return;
        }
        (*w).running = true;
        if (*w).held {
            (*(*t).cache.get()).until_sweep = (*w).until_sweep;
            (*w).held = false;
        }
        while let Some(e) = (*(*w).pending).pop() {
            run_pending(e);
        }
        PendingList::free_raw((*w).pending);
        (*w).pending = std::ptr::null_mut();
        (*w).running = false;
    }
}

// ---------------------------------------------------------------------------
// Blocks left to the process's end
// ---------------------------------------------------------------------------
//
// A C program leaves what it still holds at exit to the system, and so does a
// release build. A block that dies on the program's way out of `main` (the
// release backend's `late` module says which) goes to [`buri_rt_drop_late`],
// which puts it on this thread's late list rather than walking it. The list
// runs once the program went on for [`LATE_GROWTH`] sweeps of the cache or
// times it took more memory, or took a large block; before it waits; when a
// probe asks what is live; and when a thread other than the program's ends. A
// process that ends first never runs it.
//
// The heap check, a scope, the work counts, a scalar index and Valgrind each
// walk the block at once, so that each sees every block freed.

/// How many sweeps of the cache, and times the program takes more memory,
/// with blocks left on the list before it runs the list: a dead tree stops
/// holding its memory once the program builds or frees much again.
const LATE_GROWTH: u32 = 16;

/// `main` returned on the process's own thread: the blocks still left go with
/// the process.
static MAIN_RETURNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// [`buri_rt_drop`] for a block that died on the program's way out: left on
/// this thread's late list in a shipped program, walked at once otherwise.
///
/// # Safety
/// As [`buri_rt_drop`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_drop_late(p: *mut u8, drop_glue: extern "C" fn(*mut u8)) {
    let t = heap_fast();
    if t.is_null() || GATE.load(Ordering::Relaxed) != 0 || valgrind::reroutes() {
        // SAFETY: forwarded.
        return unsafe { walk_block(p, drop_glue, true) };
    }
    // SAFETY: this thread's own walks.
    unsafe {
        let w = (*t).walks.get();
        if (*w).late.is_null() {
            (*w).late = PendingList::alloc_new();
            (*w).late_grown = 0;
        }
        (*(*w).late).push(Pending {
            p,
            glue: drop_glue,
            free: true,
        });
    }
}

/// Run this thread's late list, if it has one.
///
/// # Safety
/// `t` is this thread's heap, and no reference into its cache is live.
#[inline(always)]
unsafe fn late_resume(t: *const ThreadHeap) {
    // SAFETY: the caller's promise.
    if unsafe { !(*(*t).walks.get()).late.is_null() } {
        // SAFETY: as above.
        unsafe { late_run(t) }
    }
}

/// [`late_resume`] once the program swept or grew [`LATE_GROWTH`] times.
///
/// # Safety
/// As [`late_resume`].
#[inline(always)]
unsafe fn late_grew(t: *const ThreadHeap) {
    // SAFETY: the caller's promise.
    unsafe {
        let w = (*t).walks.get();
        if !(*w).late.is_null() {
            (*w).late_grown = (*w).late_grown.saturating_add(1);
            if (*w).late_grown >= LATE_GROWTH {
                late_run(t);
            }
        }
    }
}

/// Before a wait: this thread's cache gives its blocks back if it holds more
/// than [`CACHE_FLAT_BYTES`], so their pages can leave with the pool's. Not
/// inlined, as [`late_resume_here`].
#[inline(never)]
pub(crate) fn cache_trim_here() {
    let _ = CACHE.try_with(|t| {
        // SAFETY: this thread's own cell, and the caller holds no reference
        // into it.
        let cache = unsafe { &mut *t.cache.get() };
        if cache.held() > CACHE_FLAT_BYTES {
            cache.release_all();
        }
    });
}

/// [`late_resume`] where the heap has to be found. Not inlined: a task may
/// call it and then move to another thread (see `running` in `rt.rs`).
#[inline(never)]
pub(crate) fn late_resume_here() {
    let _ = CACHE.try_with(|t| {
        // SAFETY: this thread's own heap, and the caller holds no reference
        // into it.
        unsafe { late_resume(t) }
    });
}

/// Walk and free every block on this thread's late list, and give the list
/// back. It is taken off first, so a free the walks make finds none.
///
/// # Safety
/// As [`late_resume`].
#[cold]
#[inline(never)]
unsafe fn late_run(t: *const ThreadHeap) {
    // SAFETY: this thread's own walks; no reference to them lives across a
    // walk.
    unsafe {
        let w = (*t).walks.get();
        let list = (*w).late;
        (*w).late = std::ptr::null_mut();
        for e in (*list).as_slice() {
            walk_block(e.p, e.glue, e.free);
        }
        PendingList::free_raw(list);
    }
}

/// [`free_cached`] where the cache's fast path must not run: the block is an
/// arena's or indexed, or the cache can't be read without a call.
///
/// # Safety
/// As [`buri_rt_free`], and `p` is not null.
#[inline(never)]
unsafe fn free_uncached(p: *mut u8) {
    // SAFETY: forwarded.
    unsafe { free_block(p, HeapCheck::Off) }
}

/// [`buri_rt_free`] under a heap check.
///
/// # Safety
/// As [`buri_rt_free`], and `p` is not null.
#[cold]
#[inline(never)]
unsafe fn free_checked(p: *mut u8, mode: HeapCheck) {
    // SAFETY: forwarded.
    unsafe { free_block(p, mode) }
}

/// [`buri_rt_free`]'s body, with the heap check's mode as an argument.
///
/// # Safety
/// As [`buri_rt_free`], and `p` is not null.
#[inline(always)]
unsafe fn free_block(p: *mut u8, mode: HeapCheck) {
    // The quarantine's immediate half: a block that is already dead being
    // freed again is a double free, which is the over-decrement family's
    // loudest member and the one worth naming on the spot.
    //
    // SAFETY: the caller promises a live payload pointer, so the header is
    // readable — and a quarantined block's header is readable too.
    if mode.quarantines() && unsafe { (*header(p)).rc } == QUARANTINE_RC {
        heap_use_after_free(b"free");
    }
    // SAFETY: the caller promises a live payload pointer.
    let (cap, arena) = unsafe {
        let h = header(p);
        if (*h).rc == BURI_RT_IMMORTAL {
            return;
        }
        (cap_of(h), is_arena(h))
    };
    if mode == HeapCheck::Trace {
        trace_remove(p);
    }
    // Before the address can be handed to another block: an index of this
    // block's bytes must not answer for the next one's (`scalars.rs`).
    crate::scalars::forget(p);
    // G5: a block a scope served is not the platform allocator's, and it is not
    // this thread's cache's either. The accounting above has already run — so
    // the block is not live and is not a leak — and the pages under it go back
    // in one `munmap` when the scope ends (`buri_rt_alloc_arena_release`).
    //
    // The *glue* has already run, above this in `buri_rt_decref`, which is what
    // makes this sound rather than a leak with a nicer name: a heap block held
    // by a value in the arena is released by the ordinary count on the ordinary
    // path, and the arena's bulk free reclaims only address space whose last
    // reference has already gone.
    if arena {
        // Neither this nor the quarantine reaches the cache, whose slow path
        // runs the blocks a walk put off.
        walks_resume_here();
        let [a, b] = freed(cap);
        count([a, b, (LIVE_ARENA_BLOCKS, 1u64.wrapping_neg())]);
        return;
    }
    // The test-mode quarantine, which takes the block instead of the cache and
    // instead of the allocator: poisoned, held, and released for real once the
    // ring needs the room. An arena block is not offered — its pages are the
    // scope's and go back in one `munmap`.
    if mode.quarantines() {
        walks_resume_here();
        count(freed(cap));
        // SAFETY: the block is dead, has `cap` usable bytes, is not an arena
        // block, and this is its last reference.
        unsafe { quarantine_push(p, cap) };
        return;
    }
    // G2: this thread's cache keeps a small block rather than returning it.
    // The accounting above has already run, so a cached block is not live and
    // is not a leak — it is memory this runtime holds, exactly as the
    // allocator holds a free list.
    //
    // SAFETY: the block is dead, has `cap` usable bytes, and this is its last
    // reference.
    if unsafe { cache_push_counted(p, cap) } {
        return;
    }
    // SAFETY: `p - 16` is the allocation, and `layout_for(cap)` is the layout
    // it was created with — `cap` is stored precisely so this is recoverable.
    unsafe { dealloc(p.sub(BURI_RT_HEADER), layout_for(cap)) }
}

/// [`buri_rt_incref`] `n` times over, in one update: the references a run of
/// views into one block takes, such as a split's pieces.
///
/// # Safety
/// As [`buri_rt_incref`].
#[inline(always)]
pub(crate) unsafe fn incref_by(p: *mut u8, n: u64) {
    if p.is_null() {
        return;
    }
    // SAFETY: the caller promises a live payload pointer, and a quarantined
    // block's header is readable too.
    unsafe {
        let h = header(p);
        // A shipped program's unshared block, which is what programs count
        // today: one byte compare, the block's flags and the count. The heap
        // check and the atomic count are out of line, so a runtime function
        // this is inlined into carries neither.
        if heap_check_off() && !is_shared(h) {
            (*h).rc = (*h).rc.saturating_add(n);
        } else {
            incref_slow(p, n);
        }
    }
}

/// [`incref_by`] under the heap check or on a shared block.
///
/// # Safety
/// As [`buri_rt_incref`], with `p` not null.
#[cold]
#[inline(never)]
unsafe fn incref_slow(p: *mut u8, n: u64) {
    if n == 0 {
        return;
    }
    // SAFETY: as [`incref_by`].
    if unsafe { is_quarantined(p) } {
        heap_use_after_free(b"incref");
    }
    // SAFETY: as above.
    unsafe {
        let h = header(p);
        if is_shared(h) {
            let rc = rc_atomic(h);
            rc.fetch_add(atomic_delta(rc) * n, Ordering::Relaxed);
        } else {
            (*h).rc = (*h).rc.saturating_add(n);
        }
    }
}

/// The non-inlined `incref`. Saturating, so `IMMORTAL` is a fixed point.
///
/// Forks on [`BURI_RT_CAP_SHARED`] exactly as both backends' open-coded copies
/// do, so a block reached from a generic path is counted the same way as one
/// reached from emitted code. The unshared arm is the one every program takes
/// today, and it is untouched.
///
/// # Safety
/// `p` is null or a live payload pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_incref(p: *mut u8) {
    if p.is_null() {
        return;
    }
    // SAFETY: the caller promises a live payload pointer, and a quarantined
    // block's header is readable too.
    if unsafe { is_quarantined(p) } {
        heap_use_after_free(b"incref");
    }
    // SAFETY: the caller promises a live payload pointer.
    unsafe {
        let h = header(p);
        if is_shared(h) {
            let rc = rc_atomic(h);
            rc.fetch_add(atomic_delta(rc), Ordering::Relaxed);
        } else {
            (*h).rc = (*h).rc.saturating_add(1);
        }
    }
}

/// The non-inlined `decref`, with drop-glue dispatch.
///
/// `drop_glue` is the generated per-type `drop_T` and is null for a type whose
/// payload holds no references — a `Str`'s bytes, an `[Int]`, a struct of
/// scalars — which is most of them. It is called with the payload pointer,
/// before the block goes back, and must not free the block itself.
///
/// # Safety
/// `p` is null or a live payload pointer, and `drop_glue`, where non-null, is
/// the drop glue for the type `p` actually holds.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_decref(p: *mut u8, drop_glue: Option<extern "C" fn(*mut u8)>) {
    if p.is_null() {
        return;
    }
    // SAFETY: forwarded.
    if unsafe { decref_dies(p) } {
        match drop_glue {
            // SAFETY: the count reached zero, so no other reference exists.
            Some(glue) => unsafe { walk_block(p, glue, true) },
            // SAFETY: as above.
            None => unsafe { buri_rt_free(p) },
        }
    }
}

/// [`buri_rt_decref`]'s count alone: gives back one reference to the block
/// at `p`, and answers whether that was the last, so that the block is the
/// caller's to release and free. For a caller in this crate that walks a
/// dying block itself, where a drop glue would take nothing but the block.
///
/// # Safety
/// `p` is a live payload pointer, not null, and the caller owns a reference.
#[inline(always)]
pub(crate) unsafe fn decref_dies(p: *mut u8) -> bool {
    // SAFETY: the caller promises a live payload pointer, and a quarantined
    // block's header is readable too.
    if unsafe { is_quarantined(p) } {
        heap_use_after_free(b"decref");
    }
    // SAFETY: the caller promises a live payload pointer.
    unsafe {
        let h = header(p);
        if is_shared(h) {
            // The atomic arm answers the count *before* the subtraction, so
            // the block is this thread's to free when that was `1`. Two
            // threads each reading `1` from a separate load would each free
            // it, which is why the test is on what the `fetch_sub` returned.
            // `AcqRel` publishes this thread's writes to the value to whoever
            // performs the last decrement, and makes them visible to it before
            // the glue runs. An `IMMORTAL` block subtracts nothing and answers
            // `u64::MAX`, so it is never the one.
            let rc = rc_atomic(h);
            // What `AcqRel` orders, told to helgrind: this thread's use of the
            // value happens before whichever thread frees it.
            valgrind::happens_before(p);
            let last = rc.fetch_sub(atomic_delta(rc), Ordering::AcqRel) == 1;
            if last {
                valgrind::happens_after(p);
                // The other threads' reads and writes of the count came after
                // their annotation, so helgrind can't order them before the
                // free's writes to the header. `AcqRel` does, so it starts
                // fresh here.
                if valgrind::helgrind() {
                    valgrind::fresh(h.cast(), size_of::<Header>());
                }
            }
            last
        } else {
            let rc = (*h).rc;
            if rc == BURI_RT_IMMORTAL {
                return false;
            }
            if rc > 1 {
                (*h).rc = rc - 1;
            }
            rc <= 1
        }
    }
}

/// Mark a block as never counted and never freed.
///
/// The compiler knows about `IMMORTAL` statically for literals and interned
/// aggregates and emits no reference operations for them at all. This is for a
/// value that reached a generic path — and for the runtime's own statics.
///
/// # Safety
/// `p` is null or a live payload pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_make_immortal(p: *mut u8) {
    if p.is_null() {
        return;
    }
    // SAFETY: the caller promises a live payload pointer, and a quarantined
    // block's header is readable too.
    if unsafe { is_quarantined(p) } {
        heap_use_after_free(b"make_immortal");
    }
    // SAFETY: the caller promises a live payload pointer. The block is
    // deliberately taken out of `LIVE_*`: it is not a leak, and a leak check
    // that flagged every string literal would report nothing useful. Marking a
    // block that is already immortal is a no-op rather than a second
    // subtraction, so the operation is idempotent and a generic path may reach
    // it twice.
    unsafe {
        let h = header(p);
        if (*h).rc == BURI_RT_IMMORTAL {
            return;
        }
        count(freed(cap_of(h)));
        trace_free(p);
        (*h).rc = BURI_RT_IMMORTAL;
    }
}

/// The current reference count. For tests and for a defensive build.
///
/// # Safety
/// `p` must be a live payload pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_rc(p: *mut u8) -> u64 {
    // SAFETY: the caller promises a live payload pointer.
    unsafe { (*header(p)).rc }
}

/// The usable payload bytes of a block — the in-place reuse test reads it.
///
/// # Safety
/// `p` must be a live payload pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_cap(p: *mut u8) -> u64 {
    // SAFETY: the caller promises a live payload pointer.
    unsafe { cap_of(header(p)) }
}

/// Heap accounting, for `cli/tests/native/memory.rs` and for `--explain`.
///
/// # Safety
/// `out` must be non-null and aligned for [`BuriHeapStats`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_heap_stats(out: *mut BuriHeapStats) {
    // What a probe asks is what the program still holds.
    late_resume_here();
    let [live_blocks, live_bytes, total_blocks, total_bytes, _] = tallied();
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe {
        out.write(BuriHeapStats {
            live_blocks,
            live_bytes,
            total_blocks,
            total_bytes,
            retained_bytes: RETAINED_BYTES.load(Ordering::Relaxed),
            decommitted_bytes: DECOMMITTED_BYTES.load(Ordering::Relaxed),
            arena_bytes: ARENA_BYTES.load(Ordering::Relaxed),
            arena_released_bytes: ARENA_RELEASED_BYTES.load(Ordering::Relaxed),
        });
    }
}

/// How many pages the allocator has given back to the system so far in this
/// run.
///
/// A probe: `cli/tests/native/page_decay.rs` links a destructor that prints
/// it and [`buri_rt_pages_reused`], so a test can say a program gave its
/// memory back, or kept the pages it builds in again, without measuring the
/// process.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_pages_released() -> u64 {
    crate::allocator::pages_released_and_reused().0
}

/// How many pages the allocator has taken again after giving them back, each
/// one faulted in again, so far in this run. A probe, like
/// [`buri_rt_pages_released`].
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_pages_reused() -> u64 {
    crate::allocator::pages_released_and_reused().1
}

/// Blocks allocated and not yet freed. A test asserts it is zero at exit.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_live_blocks() -> u64 {
    late_resume_here();
    tallied()[0]
}

// ---------------------------------------------------------------------------
// The test-mode heap check: an exit audit, and a quarantine for freed blocks
// ---------------------------------------------------------------------------
//
// **What this section is for.** A test should be able to say "every block this
// program allocated was freed by the time it exited", and the four counters
// above make that question answerable — but only one program at a time, through
// a C probe linked beside it, in the handful of suites that remembered to ask.
// The reference-counting pass in `middle/rc.rs` is a whole-program analysis
// whose failures are *silent*: a missing decrement leaks, an extra one frees a
// block something is still reading, and neither shows up in what the program
// printed until the recycled memory happens to hold something that changes an
// answer. A net made of hand-picked cases catches the bug somebody thought of.
//
// So the invariant moves into the runtime, where **every** program that runs
// under a harness gets it for free:
//
// ```text
// BURI_RT_HEAP_CHECK=leak   the exit audit: `live_blocks` must be zero
// BURI_RT_HEAP_CHECK=1      the audit, and the quarantine below it
// BURI_RT_HEAP_REPORT=1     print one line on the way out even when clean
// ```
//
// Unset — which is every shipped artifact — is [`HeapCheck::Off`], and off is
// one relaxed load of an already-initialised `OnceLock` on the allocation and
// free paths, which are `malloc` and `free`. Nothing else in this file changes
// shape, and no reference operation the backends open-code is touched at all.
//
// **The quarantine is the half that catches an over-decrement.** A leak is an
// under-decrement and the audit sees it; the corruption family that
// `middle/rc.rs` has actually shipped is the other sign — a block released
// while a live value still points into it, recycled by the next allocation,
// and then read as whatever the new owner wrote. The symptom is a wrong answer
// somewhere else entirely, or nothing at all on a run where the recycling
// happened to be harmless. Quarantine removes the luck: a freed block is
// filled with [`QUARANTINE_POISON`], its count is set to [`QUARANTINE_RC`],
// and it is **held rather than recycled** until the quarantine is full. Then
//
//   * a `buri_rt_incref`, `buri_rt_decref` or `buri_rt_free` that reaches it
//     stops the process on the spot with a message naming the operation;
//   * a reference operation the backend *open-coded* moves the count off
//     `QUARANTINE_RC` — up on an increment, down on a decrement, and never to
//     zero, because the sentinel is nowhere near it — and the audit reports it
//     when the block is released or the program exits;
//   * a write through a stale pointer disturbs the poison, and the same audit
//     reports that;
//   * a *read* through a stale pointer gets `0xDF` bytes rather than whatever
//     the next value wrote there, so a pointer read out of a dead block is
//     wild rather than plausible and the program dies loudly instead of
//     printing something almost right.
//
// **Bounded.** [`QUARANTINE_BLOCKS`] slots in a fixed ring — 128 KiB of `.bss`
// — and [`QUARANTINE_BYTES`] of payload. The oldest block is verified and
// really released to make room, so the cost is a bounded delay in reuse rather
// than a heap that grows with the program.
//
// **It does not change what a correct program does.** The poison goes into
// memory the program has given back, the sentinel goes into a header the
// program no longer names, and every branch that reads either is behind a mode
// that is off unless a harness asked for it. The one thing it changes is the
// *allocator*: a quarantined block does not enter the per-thread cache, so a
// program under this mode calls `malloc` where it would have hit the cache.
// That is a timing difference and not an answer.

/// The status a heap-check failure exits with.
///
/// Not 1, which is what an ordinary abort exits with, and not a signal: a
/// harness that sees this number knows the program was stopped by this section
/// rather than by anything the program itself did.
pub const BURI_RT_HEAP_CHECK_STATUS: i32 = 97;

/// What `BURI_RT_HEAP_CHECK` asked for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HeapCheck {
    /// Every shipped artifact. Nothing in this section runs.
    Off,
    /// The exit audit alone: a block allocated and not freed is a failure.
    Leak,
    /// The audit, and the quarantine.
    Full,
    /// [`HeapCheck::Full`], and a register of every live block so that the
    /// audit can say *which* blocks leaked rather than how many.
    ///
    /// For triage and not for a suite: it is a `BTreeMap` update on every
    /// allocation and every free, which is a different order of cost from the
    /// two modes above. `BURI_RT_HEAP_CHECK=trace`.
    Trace,
}

impl HeapCheck {
    /// Whether the quarantine runs — [`HeapCheck::Trace`] is
    /// [`HeapCheck::Full`] with a register on top, so every quarantine branch
    /// asks this rather than comparing against one variant.
    #[inline]
    fn quarantines(self) -> bool {
        matches!(self, HeapCheck::Full | HeapCheck::Trace)
    }
}

/// The `rc` a quarantined block carries.
///
/// Three properties, and all three are load-bearing. It is not
/// [`BURI_RT_IMMORTAL`], so a reference operation does not skip it. It is not
/// 1, so the uniqueness test answers "no" and nothing writes through a stale
/// pointer in place. And it is roughly 6e16 away from zero in both directions,
/// so no amount of open-coded decrementing reaches the cold path: a program
/// that could do 1e16 reference operations on one dead block has been running
/// for a year.
const QUARANTINE_RC: u64 = 0x00DE_AD00_0000_0000;

/// The byte a quarantined payload is filled with.
///
/// `0xDF` repeated is not a small integer, not a valid pointer on either
/// supported platform, and not a plausible UTF-8 sequence, so a value read out
/// of a dead block is wrong in a way that shows.
const QUARANTINE_POISON: u8 = 0xDF;

/// How many freed blocks the quarantine holds. A fixed ring, so the cost is
/// `16 * QUARANTINE_BLOCKS` bytes of `.bss` and no allocation of its own.
const QUARANTINE_BLOCKS: usize = 8192;

/// How many payload bytes it holds, whichever bound is reached first.
const QUARANTINE_BYTES: u64 = 16 << 20;

/// The ring, and what is in it.
struct Quarantine {
    /// `(payload address, usable bytes)`, oldest at `head`.
    slots: [(usize, u64); QUARANTINE_BLOCKS],
    head: usize,
    len: usize,
    bytes: u64,
    /// How many blocks have been held since the process started, for the
    /// report a clean run prints under `BURI_RT_HEAP_REPORT`.
    seen: u64,
}

impl Quarantine {
    /// Take the oldest block out where there is no room for `cap` more bytes,
    /// or where every slot is taken.
    ///
    /// A single block larger than the whole byte budget stays: the `len > 1`
    /// clause is what stops this from evicting the block it is making room
    /// for, and a quarantine holding one block is still a quarantine.
    fn make_room(&mut self, cap: u64) -> Option<(usize, u64)> {
        let over_bytes = self.len > 1 && self.bytes.saturating_add(cap) > QUARANTINE_BYTES;
        if self.len < QUARANTINE_BLOCKS && !over_bytes {
            return None;
        }
        self.drain()
    }

    fn put(&mut self, p: usize, cap: u64) {
        let at = (self.head + self.len) % QUARANTINE_BLOCKS;
        if let Some(slot) = self.slots.get_mut(at) {
            *slot = (p, cap);
        }
        self.len += 1;
        self.bytes = self.bytes.saturating_add(cap);
        self.seen = self.seen.saturating_add(1);
    }

    fn drain(&mut self) -> Option<(usize, u64)> {
        if self.len == 0 {
            return None;
        }
        let taken = *self.slots.get(self.head)?;
        self.head = (self.head + 1) % QUARANTINE_BLOCKS;
        self.len -= 1;
        self.bytes = self.bytes.saturating_sub(taken.1);
        Some(taken)
    }
}

static QUARANTINE: Mutex<Quarantine> = Mutex::new(Quarantine {
    slots: [(0, 0); QUARANTINE_BLOCKS],
    head: 0,
    len: 0,
    bytes: 0,
    seen: 0,
});

/// The ring, with a poisoned lock recovered rather than propagated — the same
/// line `counters` takes, for the same reason.
fn quarantine<T>(f: impl FnOnce(&mut Quarantine) -> T) -> T {
    let mut guard = match QUARANTINE.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    f(&mut guard)
}

/// Set once the program has decided how it is ending — an abort, or
/// `process.exit` — so that the exit audit stays quiet.
///
/// A program that stopped on its own terms has every right to be holding
/// values: an assertion that failed in the middle of a list is not a leak, and
/// a report about its heap on top of the reason it stopped would bury the
/// reason.
static HEAP_AUDIT_QUIET: AtomicBool = AtomicBool::new(false);

/// Called by `abort::die` and by `buri_rt_host_process_exit_with`.
pub(crate) fn quiet_heap_audit() {
    HEAP_AUDIT_QUIET.store(true, Ordering::Relaxed);
    valgrind::no_leak_check();
}

unsafe extern "C" {
    /// The C library's, so the audit runs after `main` has returned whichever
    /// way the entry point spelled its return. `lib.rs` §6 fixes the entry
    /// point's shape and this section is not entitled to change it.
    fn atexit(f: extern "C" fn()) -> i32;
    /// Exit without running the handlers again, which is what a handler has to
    /// use.
    fn _exit(code: i32) -> !;
}

/// Which mode this process is in, decided once and remembered.
///
/// The environment is read on the first allocation rather than at startup
/// because there is no startup hook this file owns: `buri_rt_argv_init` is
/// optional (`lib.rs` §6), and a program that never allocates has nothing for
/// either half of this section to say. `atexit` is registered here for the
/// same reason — the first allocation is the earliest moment this file is
/// certainly running.
///
/// The answer is cached in one byte as well, because this is asked on every
/// allocation and every free: a relaxed byte load and a compare, with the
/// `OnceLock` behind it only until the mode is known.
#[inline]
fn heap_check() -> HeapCheck {
    match HEAP_MODE.load(Ordering::Relaxed) {
        1 => HeapCheck::Off,
        2 => HeapCheck::Leak,
        3 => HeapCheck::Full,
        4 => HeapCheck::Trace,
        _ => heap_check_decided(),
    }
}

/// Whether the mode is decided and [`HeapCheck::Off`]: one byte compare, for
/// the allocation and free paths of every shipped program.
#[inline(always)]
fn heap_check_off() -> bool {
    HEAP_MODE.load(Ordering::Relaxed) == 1
}

/// **Every process-wide question the fast paths ask, in one byte**: a set bit
/// sends [`alloc_cached`] or [`free_cached`] the long way round.
///
/// The heap check's mode, [`SCOPES_EXIST`] and `scalars`' index latch were
/// three loads and three branches on every allocation and free, each of a
/// word written at most a few times in a process's life. One byte and one
/// test answer all three for a shipped program, which has every bit clear.
/// The latches themselves stay, for the slow paths that need the detail.
static GATE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(GATE_HEAP_CHECK);

/// [`GATE`]'s bit for a process counting its memory work (`counts.rs`), so
/// that every copy's allocation reaches [`alloc_copy_missed`].
const GATE_COUNTS: u8 = 1;
/// [`GATE`]'s bit for a process that has opened a scope.
const GATE_SCOPES: u8 = 2;
/// [`GATE`]'s bit for a heap check that is on or not yet decided.
const GATE_HEAP_CHECK: u8 = 4;
/// [`GATE`]'s bit for a process that has built a scalar index.
pub(crate) const GATE_INDEXED: u8 = 8;

// Each mask is one run of set bits, which an arm64 `tst` takes as an
// immediate. A mask such as 0b1011 needs a `mov` first: one more instruction
// on every allocation.
const _: () = assert!(ALLOC_GATE == 0b0111 && FREE_GATE == 0b1100);

/// The bits that send an allocation the long way round.
const ALLOC_GATE: u8 = GATE_HEAP_CHECK | GATE_SCOPES | GATE_COUNTS;
/// The bits that send a free the long way round.
const FREE_GATE: u8 = GATE_HEAP_CHECK | GATE_INDEXED;

/// Whether any of `bits` is set in [`GATE`].
#[inline(always)]
fn gated(bits: u8) -> bool {
    GATE.load(Ordering::Relaxed) & bits != 0
}

/// Set `bit` in [`GATE`], for good.
pub(crate) fn gate(bit: u8) {
    relatch(|| {
        // A latch every allocation reads with a plain load.
        valgrind::atomic(&GATE);
        GATE.fetch_or(bit, Ordering::Relaxed);
    });
}

/// Run `change`, a write to [`GATE`] or to the heap's offset, then bring the
/// fast paths' words up to date.
///
/// **On Linux the gate costs the fast paths nothing.** `heap_offset` keeps a
/// copy of the offset for allocations and one for frees, each zero while a bit
/// that path must not pass is set, so the one load that finds the heap also
/// asks the gate. Every change goes through one lock, so a copy is never
/// worked out from a gate or an offset that another change has already
/// replaced. Elsewhere the gate is still its own load.
fn relatch(change: impl FnOnce()) {
    static LOCK: Mutex<()> = Mutex::new(());
    let _held = match LOCK.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    change();
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "aarch64", target_arch = "x86_64"),
        not(miri)
    ))]
    heap_offset::refresh();
}

/// [`heap_check`]'s cached answer: `0` until it is decided, then one more than
/// the variant's position.
static HEAP_MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Decides the mode, once, and fills [`HEAP_MODE`].
#[cold]
#[inline(never)]
fn heap_check_decided() -> HeapCheck {
    const INIT: u8 = 5;
    loop {
        match HEAP_MODE.compare_exchange(0, INIT, Ordering::Acquire, Ordering::Acquire) {
            Ok(_) => break,
            Err(1) => return HeapCheck::Off,
            Err(2) => return HeapCheck::Leak,
            Err(3) => return HeapCheck::Full,
            Err(4) => return HeapCheck::Trace,
            Err(_) => core::hint::spin_loop(),
        }
    }
    let mode = match env_bytes(c"BURI_RT_HEAP_CHECK") {
        Some(b"leak") => HeapCheck::Leak,
        Some(b"1" | b"full" | b"quarantine") => HeapCheck::Full,
        Some(b"trace") => HeapCheck::Trace,
        _ => HeapCheck::Off,
    };
    // Under memcheck a freed block goes back to the allocator rather than
    // into the quarantine, which would hide a read of it from memcheck.
    let mode = if mode == HeapCheck::Full && valgrind::reroutes() {
        HeapCheck::Leak
    } else {
        mode
    };
    if mode != HeapCheck::Off {
        // SAFETY: `heap_audit` is an `extern "C" fn()` taking no arguments
        // and returning normally, which is the whole of `atexit`'s
        // contract.
        #[cfg(not(miri))]
        unsafe {
            atexit(heap_audit)
        };
    }
    if crate::counts::asked() {
        gate(GATE_COUNTS);
        // SAFETY: as `heap_audit` above.
        #[cfg(not(miri))]
        unsafe {
            atexit(crate::counts::report)
        };
    }
    let byte = match mode {
        HeapCheck::Off => 1,
        HeapCheck::Leak => 2,
        HeapCheck::Full => 3,
        HeapCheck::Trace => 4,
    };
    // A latch every allocation reads with a plain load.
    valgrind::atomic(&HEAP_MODE);
    HEAP_MODE.store(byte, Ordering::Release);
    if mode == HeapCheck::Off {
        relatch(|| {
            valgrind::atomic(&GATE);
            GATE.fetch_and(!GATE_HEAP_CHECK, Ordering::Relaxed);
        });
    }
    mode
}

/// Registers the exit audit, if this process is running one, without
/// allocating.
///
/// `atexit` runs its handlers last-registered-first, so anything that has to
/// tidy up *before* the audit looks has to be registered *after* it. The graph
/// in [`crate::ui`] is the one such thing: it holds a value and a body per node
/// for the life of the program by design, and gives them back at exit. It calls
/// this first so that the order is the one it needs rather than the one the
/// first allocation happened to produce.
pub(crate) fn arm_heap_audit() {
    let _ = heap_check();
}

/// Stop the process because this section found a defect. Never returns.
///
/// `_exit` rather than `std::process::exit`: this is reachable from inside an
/// `atexit` handler, and re-entering the handler list from one is undefined.
/// The buffered streams are flushed first for `abort.rs`'s reason — the last
/// thing the program printed belongs above the reason it stopped.
fn heap_bug(parts: &[&[u8]]) -> ! {
    crate::host::buri_rt_flush();
    crate::overflow::write_all(2, b"buri heap check: ");
    for part in parts {
        crate::overflow::write_all(2, part);
    }
    crate::overflow::write_all(2, b"\n");
    // SAFETY: `_exit` is the C library's, takes a status, and does not return.
    unsafe { _exit(BURI_RT_HEAP_CHECK_STATUS) }
}

/// A `u64` as decimal, in a caller-owned buffer, allocating nothing —
/// `abort.rs::Digits` for this file's messages.
pub(crate) struct HeapDigits {
    buf: [u8; 20],
    at: usize,
}

impl HeapDigits {
    pub(crate) fn of(mut n: u64) -> HeapDigits {
        let mut d = HeapDigits {
            buf: [b'0'; 20],
            at: 20,
        };
        for (at, slot) in d.buf.iter_mut().enumerate().rev() {
            // `b'0'` is 0x30, so or-ing in a digit is adding it.
            *slot = b'0' | (n % 10) as u8;
            n /= 10;
            d.at = at;
            if n == 0 {
                break;
            }
        }
        d
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        self.buf.get(self.at..).unwrap_or(&[])
    }
}

/// Why a quarantined block is not as it was left, or `None`.
///
/// Two questions and they catch different defects: the count answers "did a
/// reference operation reach a dead block", which is the over-decrement family,
/// and the payload answers "did a write reach one", which is the same family
/// one step further along.
///
/// # Safety
/// `addr` must be the payload address of a block this section quarantined and
/// has not released, with `cap` usable bytes.
unsafe fn quarantine_disturbed(addr: usize, cap: u64) -> Option<&'static [u8]> {
    let p = addr as *mut u8;
    // SAFETY: the caller promises a quarantined block, so its header is
    // in bounds and this file wrote it.
    let rc = unsafe { (*header(p)).rc };
    if rc != QUARANTINE_RC {
        return Some(
            b"a reference operation reached a freed block (its count moved off the \
              quarantine sentinel)" as &[u8],
        );
    }
    // SAFETY: the block has `cap` usable payload bytes and nothing else holds
    // it, so this read is in bounds and unaliased.
    let payload = unsafe { std::slice::from_raw_parts(p.cast_const(), cap as usize) };
    if payload.iter().any(|b| *b != QUARANTINE_POISON) {
        return Some(b"a write reached a freed block (its poison was disturbed)");
    }
    None
}

/// Release a quarantined block for real, checking it on the way out.
///
/// # Safety
/// As [`quarantine_disturbed`], and the block must not be reachable again.
unsafe fn quarantine_release(addr: usize, cap: u64) {
    // SAFETY: forwarded.
    if let Some(why) = unsafe { quarantine_disturbed(addr, cap) } {
        heap_bug(&[why]);
    }
    // SAFETY: `addr - 16` is the allocation and `layout_for(cap)` is the
    // layout it was created with, exactly as in `buri_rt_free`.
    unsafe { dealloc((addr as *mut u8).sub(BURI_RT_HEADER), layout_for(cap)) }
}

/// Poison a dead block and hold it, releasing whatever the ring has no room
/// for.
///
/// # Safety
/// `p` is a payload pointer whose block is dead, has exactly `cap` usable
/// bytes, is not an arena block, and is not reachable from anywhere else.
unsafe fn quarantine_push(p: *mut u8, cap: u64) {
    // SAFETY: the caller promises a dead block of `cap` usable bytes, so both
    // the header and the payload are this file's to write.
    unsafe {
        (*header(p)).rc = QUARANTINE_RC;
        std::ptr::write_bytes(p, QUARANTINE_POISON, cap as usize);
    }
    // Making room and taking the slot are **one** critical section. With the
    // lock dropped between them, two threads could each see one free slot and
    // both put into it: the ring then counted one more block than it has
    // slots, the oldest block's slot was written over, and the block written
    // into it was released twice, the second time through a header the
    // allocator had already handed to somebody else.
    quarantine(|q| {
        while let Some((addr, held)) = q.make_room(cap) {
            // SAFETY: the ring only ever holds blocks this function put there.
            unsafe { quarantine_release(addr, held) };
        }
        q.put(p as usize, cap);
    });
}

/// The distinct message a reference operation on a quarantined block stops
/// with, named by the operation.
///
/// This is the *immediate* half of the over-decrement check and the reason the
/// mode is worth having on the out-of-line paths: `buri_rt_decref` reaching a
/// block that is already dead is a use-after-free, and the process stops in
/// the call rather than at exit.
#[cold]
fn heap_use_after_free(what: &[u8]) -> ! {
    heap_bug(&[
        b"use after free: `",
        what,
        b"` was called on a block that was already freed",
    ])
}

/// Whether `p`'s block is one this section has quarantined.
///
/// # Safety
/// `p` must be a non-null payload pointer whose header is readable — which is
/// true of a live block and of a quarantined one, and is the caller's promise
/// on every path that reaches here.
#[inline]
unsafe fn is_quarantined(p: *mut u8) -> bool {
    // A shipped program's answer in one compare.
    if heap_check_off() || !heap_check().quarantines() {
        return false;
    }
    // SAFETY: forwarded.
    unsafe { (*header(p)).rc == QUARANTINE_RC }
}

/// Every block [`HeapCheck::Trace`] has seen allocated and not yet seen freed,
/// by payload address.
///
/// A `BTreeMap` because its `new` is a `const fn` and this is a `static` — and
/// because the order it iterates in is the address order a person reading a
/// leak dump wants. `HashMap::new` is not const, and a lazily-built map behind
/// an `Option` would be a second thing to get wrong for no gain here.
/// Open-addressed `mmap`-backed table for [`HeapCheck::Trace`], avoiding
/// `std::collections::BTreeMap` / `Vec` / `format!` in every binary.
struct TraceTable {
    entries: *mut (usize, u64),
    cap: usize,
    len: usize,
    used: usize,
}

// SAFETY: `TraceTable` uniquely owns its `mmap` backing array and is guarded by `TRACED`.
unsafe impl Send for TraceTable {}

const TRACE_EMPTY: usize = 0;
const TRACE_TOMB: usize = 1;

impl TraceTable {
    const fn new() -> Self {
        Self {
            entries: std::ptr::null_mut(),
            cap: 0,
            len: 0,
            used: 0,
        }
    }

    fn hash(addr: usize) -> usize {
        let mut x = addr as u64;
        x ^= x >> 33;
        x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
        x ^= x >> 33;
        x as usize
    }

    fn grow(&mut self, new_cap: usize) {
        let bytes = new_cap * size_of::<(usize, u64)>();
        // SAFETY: anonymous private zero-filled mapping.
        let mem = unsafe {
            mmap(
                std::ptr::null_mut(),
                bytes,
                PROT_READ | PROT_WRITE,
                MAP_PRIVATE | MAP_ANON,
                -1,
                0,
            )
        };
        if mem.addr() == MAP_FAILED || mem.is_null() {
            buri_rt_abort_oom(bytes as u64);
        }
        let next = mem.cast::<(usize, u64)>();
        let old_entries = self.entries;
        let old_cap = self.cap;
        self.entries = next;
        self.cap = new_cap;
        self.len = 0;
        self.used = 0;
        if !old_entries.is_null() {
            for i in 0..old_cap {
                // SAFETY: `i < old_cap` is within the previous mapping.
                let (addr, cap) = unsafe { *old_entries.add(i) };
                if addr != TRACE_EMPTY && addr != TRACE_TOMB {
                    self.insert_no_grow(addr, cap);
                }
            }
            // SAFETY: `old_entries` came from `mmap` with `old_cap * size_of::<(usize, u64)>()`.
            unsafe { munmap(old_entries.cast(), old_cap * size_of::<(usize, u64)>()) };
        }
    }

    fn insert_no_grow(&mut self, addr: usize, cap: u64) {
        let mask = self.cap - 1;
        let mut idx = Self::hash(addr) & mask;
        let mut first_tomb: Option<usize> = None;
        loop {
            // SAFETY: `idx < self.cap`.
            let slot = unsafe { &mut *self.entries.add(idx) };
            if slot.0 == TRACE_EMPTY {
                let target = first_tomb.unwrap_or(idx);
                if first_tomb.is_none() {
                    self.used += 1;
                }
                // SAFETY: `target < self.cap`.
                unsafe { *self.entries.add(target) = (addr, cap) };
                self.len += 1;
                return;
            }
            if slot.0 == addr {
                slot.1 = cap;
                return;
            }
            if slot.0 == TRACE_TOMB && first_tomb.is_none() {
                first_tomb = Some(idx);
            }
            idx = (idx + 1) & mask;
        }
    }

    fn insert(&mut self, addr: usize, cap: u64) {
        if self.cap == 0 {
            self.grow(256);
        } else if (self.used + 1) * 10 >= self.cap * 7 {
            let next_cap = if self.len * 4 < self.cap {
                self.cap
            } else {
                self.cap * 2
            };
            self.grow(next_cap);
        }
        self.insert_no_grow(addr, cap);
    }

    fn remove(&mut self, addr: usize) {
        if self.cap == 0 {
            return;
        }
        let mask = self.cap - 1;
        let mut idx = Self::hash(addr) & mask;
        loop {
            // SAFETY: `idx < self.cap`.
            let slot = unsafe { &mut *self.entries.add(idx) };
            if slot.0 == TRACE_EMPTY {
                return;
            }
            if slot.0 == addr {
                slot.0 = TRACE_TOMB;
                slot.1 = 0;
                self.len = self.len.saturating_sub(1);
                return;
            }
            idx = (idx + 1) & mask;
        }
    }

    fn compact_sorted(&mut self) -> &[(usize, u64)] {
        if self.cap == 0 || self.len == 0 {
            return &[];
        }
        let mut n = 0usize;
        for i in 0..self.cap {
            // SAFETY: `i < self.cap`.
            let entry = unsafe { *self.entries.add(i) };
            if entry.0 != TRACE_EMPTY && entry.0 != TRACE_TOMB {
                // SAFETY: `n <= i < self.cap`.
                unsafe { *self.entries.add(n) = entry };
                n += 1;
            }
        }
        // SAFETY: first `n <= self.cap` slots now hold all live entries.
        let slice = unsafe { std::slice::from_raw_parts_mut(self.entries, n) };
        // Simple in-place shell sort by payload address (no `core::slice::sort` panic paths).
        let mut gap = n / 2;
        while gap > 0 {
            let mut i = gap;
            while i < n {
                // SAFETY: `i < n`.
                let tmp = unsafe { *slice.as_ptr().add(i) };
                let mut j = i;
                while j >= gap {
                    // SAFETY: `j - gap < n`.
                    let prev = unsafe { *slice.as_ptr().add(j - gap) };
                    if prev.0 <= tmp.0 {
                        break;
                    }
                    // SAFETY: `j < n`.
                    unsafe { *slice.as_mut_ptr().add(j) = prev };
                    j -= gap;
                }
                // SAFETY: `j < n`.
                unsafe { *slice.as_mut_ptr().add(j) = tmp };
                i += 1;
            }
            gap /= 2;
        }
        slice
    }
}

static TRACED: Mutex<TraceTable> = Mutex::new(TraceTable::new());

fn traced<T>(f: impl FnOnce(&mut TraceTable) -> T) -> T {
    let mut guard = match TRACED.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    f(&mut guard)
}

/// Remember a block, under [`HeapCheck::Trace`] and nowhere else.
#[cold]
#[inline(never)]
fn trace_insert(p: *mut u8, cap: u64) {
    traced(|t| t.insert(p as usize, cap));
}

/// Forget one. Called wherever the live count falls, so the register and the
/// counter are the same claim written twice.
#[inline]
fn trace_free(p: *mut u8) {
    if heap_check() == HeapCheck::Trace {
        trace_remove(p);
    }
}

#[cold]
#[inline(never)]
fn trace_remove(p: *mut u8) {
    traced(|t| t.remove(p as usize));
}

/// What a leaked block looks like: its size, its count, and the first bytes of
/// its payload as hex and as text.
fn trace_dump() {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    traced(|t| {
        let leaked = t.compact_sorted();
        if leaked.is_empty() {
            return;
        }
        let count = HeapDigits::of(leaked.len() as u64);
        crate::overflow::write_all(2, b"buri heap check: ");
        crate::overflow::write_all(2, count.as_bytes());
        crate::overflow::write_all(2, b" block(s) still live at exit:\n");
        for &(addr, cap) in leaked {
            let p = addr as *mut u8;
            // SAFETY: the register only holds blocks this runtime allocated and
            // has not freed, so the header and `cap` payload bytes are readable.
            let (rc, bytes) = unsafe {
                (
                    (*header(p)).rc,
                    std::slice::from_raw_parts(p.cast_const(), cap as usize),
                )
            };
            let shown = bytes.get(..32).unwrap_or(bytes);
            let cap_d = HeapDigits::of(cap);
            let rc_d = HeapDigits::of(rc);
            crate::overflow::write_all(2, b"  ");
            let cap_bytes = cap_d.as_bytes();
            for _ in cap_bytes.len()..8 {
                crate::overflow::write_all(2, b" ");
            }
            crate::overflow::write_all(2, cap_bytes);
            crate::overflow::write_all(2, b" byte(s)  rc=");
            let rc_bytes = rc_d.as_bytes();
            crate::overflow::write_all(2, rc_bytes);
            for _ in rc_bytes.len()..6 {
                crate::overflow::write_all(2, b" ");
            }
            crate::overflow::write_all(2, b"  ");
            let mut hex_buf = [0u8; 96];
            let mut hlen = 0usize;
            for (i, &b) in shown.iter().enumerate() {
                if i != 0
                    && let Some(slot) = hex_buf.get_mut(hlen)
                {
                    *slot = b' ';
                    hlen += 1;
                }
                if let Some(slot) = hex_buf.get_mut(hlen) {
                    *slot = HEX.get((b >> 4) as usize).copied().unwrap_or(b'0');
                    hlen += 1;
                }
                if let Some(slot) = hex_buf.get_mut(hlen) {
                    *slot = HEX.get((b & 0x0f) as usize).copied().unwrap_or(b'0');
                    hlen += 1;
                }
            }
            crate::overflow::write_all(2, hex_buf.get(..hlen).unwrap_or(&[]));
            crate::overflow::write_all(2, b"  |");
            let mut text_buf = [0u8; 32];
            for (dst, &b) in text_buf.iter_mut().zip(shown.iter()) {
                *dst = if b.is_ascii_graphic() || b == b' ' {
                    b
                } else {
                    b'.'
                };
            }
            crate::overflow::write_all(2, text_buf.get(..shown.len()).unwrap_or(&[]));
            crate::overflow::write_all(2, b"|\n");
        }
    });
}

/// Everything this section has to say, once, after `main` has returned.
extern "C" fn heap_audit() {
    if HEAP_AUDIT_QUIET.load(Ordering::Relaxed) {
        return;
    }
    let mut held = 0_u64;
    while let Some((addr, cap)) = quarantine(|q| q.drain()) {
        held += 1;
        // SAFETY: the ring only holds blocks `quarantine_push` put there.
        unsafe { quarantine_release(addr, cap) };
    }
    // The arena's residue comes out first: `LIVE_ARENA_BLOCKS` is the part of
    // the count whose memory a `munmap` has already taken back, and a leak
    // report about it would be a report about `core/alloc::scoped` working.
    let [live_blocks, live_bytes, total_blocks, _, live_arena_blocks] = tallied();
    let live = live_blocks.saturating_sub(live_arena_blocks);
    if live != 0 {
        trace_dump();
        let blocks = HeapDigits::of(live);
        let bytes = HeapDigits::of(live_bytes);
        heap_bug(&[
            b"leak: ",
            blocks.as_bytes(),
            b" block(s) and ",
            bytes.as_bytes(),
            b" byte(s) were allocated and never freed",
        ]);
    }
    if env_bytes(c"BURI_RT_HEAP_REPORT").is_some() {
        let seen = quarantine(|q| q.seen);
        let total = HeapDigits::of(total_blocks);
        let quarantined = HeapDigits::of(seen);
        let verified = HeapDigits::of(held);
        crate::overflow::write_all(2, b"buri heap check: ok (allocated=");
        crate::overflow::write_all(2, total.as_bytes());
        crate::overflow::write_all(2, b" live=0 quarantined=");
        crate::overflow::write_all(2, quarantined.as_bytes());
        crate::overflow::write_all(2, b" verified-at-exit=");
        crate::overflow::write_all(2, verified.as_bytes());
        crate::overflow::write_all(2, b")\n");
    }
}

// ---------------------------------------------------------------------------
// Uniqueness, and the growth policy over it
// ---------------------------------------------------------------------------

/// The smallest capacity a growing block is given, in bytes.
///
/// One 16-byte header's worth of payload for eight `i64`s: the point is that a
/// list built one element at a time does not reallocate for the first handful,
/// and a floor smaller than a cache line buys nothing. Named here rather than
/// spelled at each call site because a policy in three places is three
/// policies.
pub const BURI_RT_GROWTH_FLOOR: u64 = 64;

/// The capacity to give a block that needs `needed` bytes and had `old_cap`.
///
/// **Doubling with a floor.** `needed` is the lower bound the caller cannot go
/// under; `old_cap * 2` is what makes a sequence of appends amortized O(1) and
/// therefore O(log n) allocations rather than O(n); the floor keeps the first
/// few appends from reallocating at all.
///
/// Saturating rather than checked: a capacity that overflows a `u64` is a
/// request `layout_for` will refuse, and refusing it there keeps the arithmetic
/// here total.
///
/// `old_cap` is masked with [`BURI_RT_CAP_MASK`] first — a header word is a
/// capacity plus [`BURI_RT_CAP_SHARED`], and doubling the flag would ask for
/// the whole address space.
#[must_use]
pub fn buri_rt_grown_capacity(needed: u64, old_cap: u64) -> u64 {
    let old_cap = old_cap & BURI_RT_CAP_MASK;
    needed
        .max(old_cap.saturating_mul(2))
        .max(BURI_RT_GROWTH_FLOOR)
}

/// `Some(cap)` when `p` is a live block that **nothing else references**.
///
/// The capacity comes back masked ([`BURI_RT_CAP_MASK`]): callers spend it as a
/// byte count, and the reserved bit is not part of one.
///
/// This is the uniqueness test, and it is the whole licence for the in-place
/// writes in `list.rs` and `text.rs`. The reasoning it rests on, stated once
/// here because every caller depends on it:
///
/// * A reference count of one means exactly one live value in the program
///   refers to this block. Static elision never *duplicates* a reference
///   without an `incref` — a borrowed parameter aliases the caller's own
///   reference rather than adding one, and every operation that produces a new
///   view of a block (`str.slice`, `str.trim`, `splitOnce`) increfs the base
///   before answering. So `rc == 1` is not "one binding": it is "one
///   observable value", and the aliases elision leaves behind are copies of
///   *that* value, with the same `ptr` and the same `len`.
/// * Therefore a write **strictly past the length every such alias carries** is
///   unobservable. That is the only kind of write the callers make: an append
///   writes at `len` and beyond, never at an index any live descriptor covers.
///
/// `IMMORTAL` fails the test by construction (`u64::MAX != 1`), which is what
/// keeps a literal or an interned constant aggregate out of it.
///
/// # A marked block is never unique, and this is the G3 half
///
/// G2 left this function unforked and said why: *a thread holding no reference
/// cannot make a second one, so a count of one cannot move under the caller
/// who read it.* That argument has a premise — **the caller holds the
/// reference it is testing** — and it is the premise the baton was keeping
/// true. A borrowed parameter aliases somebody else's reference rather than
/// adding one, so a step of a `Tasks.parallel` that reads `rc == 1` off a list
/// its closure's environment owns is a thread testing a block it does *not*
/// hold, and every other thread is reading the same `1` at the same time.
/// Under the baton those threads were serialised; without it they would each
/// take the licence and write through the same block.
///
/// So [`BURI_RT_CAP_SHARED`] is the second half of the test, and it is a
/// **conservative** half in the safe direction: a marked block answers `None`,
/// the caller allocates and copies, and what an over-set mark costs is that
/// copy. `IMMORTAL` and the mark are the two ways to fail it and neither can be
/// un-failed, which is what makes the answer stable in a way a count read on
/// another thread is not.
///
/// It is one load and one test more than G2's version — of the `cap` word this
/// function was already going to read for its answer.
///
/// # A settled block is never unique either
///
/// [`BURI_RT_CAP_SETTLED`] promises that every pointer in the block is to a
/// settled block. An append in place writes a new pointer into the block, and
/// this function is its licence, so it refuses a settled block whatever its
/// count. **Any other licence for an append in place must refuse it too**, or
/// a step could append an arena block into a state the runtime shares.
/// `a_push_onto_a_settled_list_copies_it` holds every such licence to that.
/// The release backend's open-coded `Str` concatenation needs no such test: it
/// writes bytes, never a pointer.
///
/// # Safety
/// `p` is null or a live payload pointer from [`buri_rt_alloc`].
#[must_use]
pub unsafe fn buri_rt_unique_cap(p: *const u8) -> Option<u64> {
    if p.is_null() {
        return None;
    }
    // SAFETY: the caller promises a live payload pointer, so the header is in
    // bounds and aligned.
    let h = unsafe { header(p.cast_mut()) };
    // SAFETY: as above. The mark is read first, because it is the half that
    // does not depend on the count being stable: a block reachable from a
    // second thread fails here whatever its count says, and a block that is
    // not is this thread's alone, where G2's argument for the relaxed load
    // holds unchanged — `rc == 1` cannot move under the caller who read it.
    unsafe {
        if is_shared(h) || is_settled(h) {
            return None;
        }
        (rc_atomic(h).load(Ordering::Relaxed) == 1).then(|| cap_of(h))
    }
}

/// `Some(cap)` when `p` was uniquely owned, **having taken a second reference
/// on it**: the test and the `incref` an in-place append makes, in one step
/// that no other thread can split.
///
/// [`buri_rt_unique_cap`] refuses a marked block, because several threads can
/// borrow its one counted reference and all read the same `1`. A claim on a
/// marked block is a compare-and-swap from `1` to `2` instead, so at most one
/// of them wins and the rest copy. The winner's new reference is the one its
/// result holds. `Acquire`, so the winner sees any slot a longer, now-dead
/// descriptor wrote on another thread.
///
/// A settled block fails before either test, whatever its count: a claim is a
/// licence to append in place, and [`buri_rt_unique_cap`]'s "A settled block is
/// never unique either" says why no such licence may cover one. Without that
/// check a settled block would reach the compare-and-swap, or the plain test
/// for an unmarked one, and win it at a count of one.
///
/// An unmarked block takes the plain `rc == 1` test and a store. `IMMORTAL`
/// fails by construction. Give a claim back with [`buri_rt_unclaim`] when the
/// caller doesn't write.
///
/// # Safety
/// `p` is null or a live payload pointer from [`buri_rt_alloc`], and the caller
/// holds or borrows a reference to it for the whole call.
#[must_use]
pub unsafe fn buri_rt_claim_unique(p: *const u8) -> Option<u64> {
    if p.is_null() {
        return None;
    }
    // SAFETY: the caller promises a live payload pointer, so the header is in
    // bounds and aligned.
    unsafe {
        let h = header(p.cast_mut());
        if is_settled(h) {
            None
        } else if is_shared(h) {
            rc_atomic(h)
                .compare_exchange(1, 2, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
                .then(|| cap_of(h))
        } else if (*h).rc == 1 {
            (*h).rc = 2;
            Some(cap_of(h))
        } else {
            None
        }
    }
}

/// Give back the reference a [`buri_rt_claim_unique`] took, for a caller that
/// claimed a block and then found it could not write into it.
///
/// Never the last reference: the caller's own reference, or the one it
/// borrows, outlives the call, so the count stays at one or more and nothing
/// is freed here.
///
/// # Safety
/// `p` is a live payload pointer that a [`buri_rt_claim_unique`] on this thread
/// answered `Some` for, and that claim has not been given back.
pub unsafe fn buri_rt_unclaim(p: *const u8) {
    // SAFETY: the caller promises a live, claimed block.
    unsafe {
        let h = header(p.cast_mut());
        if is_shared(h) {
            valgrind::happens_before(p);
            let before = rc_atomic(h).fetch_sub(1, Ordering::Release);
            debug_assert!(before >= 2, "an unclaim took a block's last reference");
        } else {
            (*h).rc -= 1;
        }
    }
}

// ---------------------------------------------------------------------------
// `Allocator`, the effect
// ---------------------------------------------------------------------------

/// `host.alloc.allocate(bytes) -> Region(bytes)`.
///
/// The charge is a function of the *types*, computed by `middle::layout`, so it
/// is the same number on both backends and both platforms. `allocate` is the
/// one row that charges its own argument, and `HostAllocator` is zero-sized and
/// unbounded, so this returns what it was asked for and the accounting is the
/// caller's.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_host_allocator_allocate(bytes: i64) -> i64 {
    bytes
}

// ---------------------------------------------------------------------------
// `core/alloc`'s counters
// ---------------------------------------------------------------------------
//
// `GeneralPurpose`, `Arena` and `FixedBuffer` are one counter with three
// policies over it, and each carries a handle into this table rather than its
// own totals: Buri has no mutation, so a running total cannot live in the
// struct that reports it.
//
// What is counted is what `core/alloc` says is counted — every `allocate`, at
// the bytes it asked for, which is the cost model's last row. This table is not
// the heap accounting above it and does not want to be: the live byte count is
// a measurement of `malloc`, and a charge is a *definition* evaluated from the
// types, so the two disagree by construction and only one of them is the same
// number on the JavaScript backend.
//
// A `Mutex` rather than a bare `static mut` for the same reason `rng.rs` uses
// one: the language has no threads, so it is never contended, and an
// uncontended lock is cheaper than a soundness argument.

/// One allocator's accounting.
struct Counter {
    allocations: i64,
    bytes: i64,
}

static COUNTERS: crate::sync::Mutex<Vec<Counter>> = crate::sync::Mutex::new(Vec::new());

/// The table, with a poisoned lock recovered rather than propagated — the
/// language has no threads, so poisoning means this runtime already panicked
/// once and a second failure on top of the first tells nobody anything
/// (`rng.rs` takes the same line).
fn counters<T>(f: impl FnOnce(&mut Vec<Counter>) -> T) -> T {
    let mut guard = match COUNTERS.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    f(&mut guard)
}

/// `core/alloc`'s `newCounter()` — a fresh counter, and its handle.
///
/// Handles are indices and are never reused, so a copy of an allocator value
/// reaches the same counter as the original, which is what `core/alloc` says
/// about copies.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_alloc_new_counter() -> i64 {
    counters(|c| {
        c.push(Counter {
            allocations: 0,
            bytes: 0,
        });
        // A `usize` index that does not fit an `i64` is a table with 2^63
        // entries, which is not reachable: every entry costs 16 bytes.
        i64::try_from(c.len().saturating_sub(1)).unwrap_or(i64::MAX)
    })
}

/// `core/alloc`'s `charge(handle, bytes)` — add, then answer what was added.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_alloc_charge(handle: i64, bytes: i64) -> i64 {
    counters(|c| {
        if let Some(entry) = index(handle).and_then(|i| c.get_mut(i)) {
            entry.allocations = entry.allocations.saturating_add(1);
            entry.bytes = entry.bytes.saturating_add(bytes);
        }
    });
    bytes
}

/// `core/alloc`'s `count(handle)`.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_alloc_count(handle: i64) -> i64 {
    counters(|c| {
        index(handle)
            .and_then(|i| c.get(i))
            .map_or(0, |e| e.allocations)
    })
}

/// `core/alloc`'s `total(handle)`.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_alloc_total(handle: i64) -> i64 {
    counters(|c| index(handle).and_then(|i| c.get(i)).map_or(0, |e| e.bytes))
}

/// A handle as a table index, or `None` for one this runtime never issued.
///
/// Unreachable from a Buri program — the handle is private to `core/alloc` and
/// only `newCounter` produces one — so the answer for an invalid handle is
/// chosen to be *quiet* rather than fatal: a zero total is a wrong number, and
/// an abort here would be a runtime that crashes on a value the language says
/// cannot exist.
fn index(handle: i64) -> Option<usize> {
    usize::try_from(handle).ok()
}

// ---------------------------------------------------------------------------
// === G4 begin: the scoped arena ==========================================
// ---------------------------------------------------------------------------
//
// # `core/alloc`'s `scoped`, from the runtime's side
//
// `Scoped<C>` is the attenuating wrapper `core/alloc` declares: every effect
// forwards to the `C` it holds except `Allocator`, which is served here. What
// "served" means is the whole of this section, and it is narrower than the
// word usually implies — narrower on purpose, and the narrowness is what makes
// the release at the end of a scope sound today rather than after G5.
//
// **An arena is a bump allocator over its own mappings.** `arena_create` maps
// nothing; each `arena_allocate(handle, n)` reserves `n` bytes from the
// arena's current 64 KiB block, mapping another when the block is full and a
// right-sized one of its own when `n` is bigger than a block; `arena_release`
// unmaps every block the arena ever took. That is a real reservation with a
// real bulk free, and it is the first `Allocator` in this language that maps a
// page rather than only counting one.
//
// **What it does not do is hold Buri values, and that is deliberate.** A
// `[Str]` built inside a scope is a block from [`buri_rt_alloc`], on the
// reference-counted heap, exactly where it was before this slice. It could not
// be otherwise in this tree: the native ABI drops the context argument from
// every runtime call (`backend/runtime_table.rs`), so the function that builds
// a list never learns which allocator asked for it — `core/alloc`'s own module
// comment states that gap and this slice does not close it.
//
// **So the interim soundness rule is a short one: nothing that can escape a
// scope is ever inside the arena.** `allocate` answers `Region`, and a
// `Region` carries the *charge* — the byte count — and not a pointer; that is
// true of `HostAllocator`, of `GeneralPurpose`, of `FixedBuffer`, and it stays
// true here, so the number a scope hands out survives the scope by
// construction. Nothing G3 can mark, and nothing G6 can decommit, is in these
// mappings: they are this arena's own, they never enter the `malloc` heap or
// the thread-stack pool, and the release below is an unconditional `munmap`
// of memory no Buri value has ever pointed into.
//
// **What G5 changes.** When `Helper::Copy` exists, a value that leaves a scope
// can be deep-copied out of it, and *then* it is safe to serve Buri blocks
// from these mappings — the copy at the boundary is what makes the bulk free
// sound for values as well as for reservations. Until that lands, the honest
// statement of what `scoped` buys is: a real, bounded, bulk-released
// reservation, and an allocator whose charges do not reach the caller's. The
// other reading — serve the blocks now, and keep the arena alive forever
// because a marked block might have escaped — was rejected: an arena that is
// never released is not an arena, and it would have made the acceptance
// property of this slice untrue.

/// The block an arena takes when it needs more room: 64 KiB.
///
/// A multiple of 16 KiB, so it is a whole number of pages on arm64 macOS as
/// well as everywhere else, and big enough that an ordinary scope's charges
/// cost one `mmap` between them.
const BURI_RT_ARENA_BLOCK: usize = 64 * 1024;

/// **Whether this process has ever opened a scope.**
///
/// Set by [`buri_rt_alloc_arena_create`] and never cleared, and read by every
/// allocation off the fast path, which [`GATE`]'s scopes bit sends there — one
/// relaxed load of a word written at most once in a process's life, so it is
/// in this core's cache from the first block onwards. A program with no
/// `core/alloc::scoped` in it therefore allocates exactly as it did before G5.
///
/// The same device as G3's marking latch, for the same reason: the question is
/// about the *program* and not about the allocation, so it is asked once and
/// the answer is a word rather than a branch through a thread-local.
static SCOPES_EXIST: AtomicBool = AtomicBool::new(false);

#[inline]
fn scopes_exist() -> bool {
    SCOPES_EXIST.load(Ordering::Relaxed)
}

/// Bytes an arena has mapped and not yet given back, across every live arena.
static ARENA_BYTES: AtomicU64 = AtomicU64::new(0);

/// Whether any live arena holds a page. `false` means no block anywhere is an
/// arena block, which is what lets `core/actor` skip its copy (`rt.rs`).
pub(crate) fn arenas_hold_pages() -> bool {
    ARENA_BYTES.load(Ordering::Relaxed) != 0
}

/// Bytes arenas have given up since the process started, cumulative. Never
/// falls.
///
/// **Given up, not necessarily unmapped.** A standard block goes to
/// [`ARENA_POOL`] rather than to the kernel, up to [`ARENA_POOL_MAX`]; past
/// that bound, and for every mapping that is not a standard block, this is a
/// `munmap`. Either way no live arena holds the bytes any more, which is what
/// the pair with [`ARENA_BYTES`] is asserting — and the pool is bounded and
/// stated, exactly as G2's block caches and B7's stack pool are.
static ARENA_RELEASED_BYTES: AtomicU64 = AtomicU64::new(0);

/// One scope's arena.
///
/// `blocks` are `(base, len)` as `usize` so the whole struct is `Send`: what
/// travels is an address, and every use of it is inside this file.
struct Arena {
    blocks: Vec<(*mut u8, usize)>,
    /// Bytes handed out of the last block.
    cursor: usize,
    allocations: i64,
    bytes: i64,
    /// Bumped every time this slot is released, and carried in the high half
    /// of every handle the slot issues. See [`arena_slot`].
    generation: u32,
    live: bool,
}

// SAFETY: `Arena` owns its `mmap`ed block pointers exclusively under `ARENAS`.
unsafe impl Send for Arena {}

/// A pooled `mmap`ed arena block, preserving pointer provenance across threads.
struct ArenaBlock(*mut u8);
// SAFETY: a pooled block is owned exclusively by `ARENA_POOL` until popped.
unsafe impl Send for ArenaBlock {}

/// Every arena this process has issued a handle for, live or not.
///
/// A `Mutex` like `COUNTERS` next door, and unlike that one this may genuinely
/// be contended: G3's threads run Buri code beside each other, and a scope
/// per task is the shape the note's server example has. It is taken once per
/// `allocate` and the body under it is arithmetic and at most one `mmap`, so
/// the lock is not the cost of a scope.
static ARENAS: Mutex<Vec<Arena>> = Mutex::new(Vec::new());

/// **Blocks a released arena hands to the next one instead of the kernel.**
///
/// A scope per request is the workload this whole feature is for, and a scope
/// that maps and unmaps a block is two system calls per request: measured at
/// **2.4 µs a scope** on macOS, which made a 500,000-scope run 2.2× the same
/// program without scopes — a pessimisation, not a feature. With the pool it
/// is a `Vec::pop`.
///
/// Bounded at [`ARENA_POOL_MAX`], which is the same shape as G2's per-thread
/// block caches and B7's thread-stack pool next door: a small, stated amount
/// of memory this runtime holds so that the common path makes no system call.
/// Anything past the bound, and every mapping that is not a standard block, is
/// `munmap`ed.
static ARENA_POOL: Mutex<Vec<ArenaBlock>> = Mutex::new(Vec::new());

/// How many standard blocks the pool keeps: 8, which is 512 KiB.
///
/// Small on purpose. What it has to cover is *concurrent* scopes plus a little
/// slack, not a working set — a scope gives its block back the moment it ends,
/// so a server answering one request per thread needs one block per thread.
const ARENA_POOL_MAX: usize = 8;

fn arena_pool<T>(f: impl FnOnce(&mut Vec<ArenaBlock>) -> T) -> T {
    let mut guard = match ARENA_POOL.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    f(&mut guard)
}

/// Slots whose arena has been released, for reuse.
///
/// **Reuse is what makes a scope per request affordable.** Without it the
/// table would grow by one entry for every `scoped` call a process ever makes,
/// which is a leak in exactly the workload the feature is for.
static ARENA_FREE: Mutex<Vec<usize>> = Mutex::new(Vec::new());

fn arenas<T>(f: impl FnOnce(&mut Vec<Arena>) -> T) -> T {
    let mut guard = match ARENAS.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    f(&mut guard)
}

fn arena_free<T>(f: impl FnOnce(&mut Vec<usize>) -> T) -> T {
    let mut guard = match ARENA_FREE.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    f(&mut guard)
}

/// A handle's slot index and the generation it was issued at.
///
/// **The generation is the answer to a `Scoped` that outlives its scope.**
/// `scoped(ctx, body)` releases the arena when `body` returns, and `body`'s
/// return type is an unbounded `T` — so a body may hand its `Scoped<C>` back,
/// and a caller may then allocate through a scope that has ended. Reusing the
/// slot without a tag would charge that request to whatever *other* scope took
/// the slot, which is a wrong number in somebody else's arena. With the tag,
/// the stale handle matches no slot, and the request is answered the way
/// [`index`] answers an unknown counter: quietly, charging nothing. Neither
/// reading can touch memory, because a `Region` is a byte count.
fn arena_slot(handle: i64) -> (usize, u32) {
    let bits = handle as u64;
    ((bits & 0xffff_ffff) as usize, (bits >> 32) as u32)
}

/// The handle for a slot at a generation.
fn arena_handle(slot: usize, generation: u32) -> i64 {
    let bits = (u64::from(generation) << 32) | (slot as u64 & 0xffff_ffff);
    bits as i64
}

/// `bytes` rounded up to a whole number of [`BURI_RT_ARENA_BLOCK`]s.
fn arena_block_len(bytes: usize) -> usize {
    let blocks = bytes.div_ceil(BURI_RT_ARENA_BLOCK).max(1);
    match blocks.checked_mul(BURI_RT_ARENA_BLOCK) {
        Some(l) => l,
        // A single request that cannot even be described in bytes is out of
        // memory by any useful definition, and `allocate` has no value to
        // report a failure with (`effect.buri`'s `Region`).
        None => buri_rt_abort_oom(bytes as u64),
    }
}

/// `len` bytes for an arena, counted into [`ARENA_BYTES`]: out of
/// [`ARENA_POOL`] where it is a standard block and the pool has one, and out of
/// the kernel otherwise.
fn arena_map(len: usize) -> *mut u8 {
    if len == BURI_RT_ARENA_BLOCK
        && let Some(ArenaBlock(base)) = arena_pool(Vec::pop)
    {
        ARENA_BYTES.fetch_add(len as u64, Ordering::Relaxed);
        return base;
    }
    // SAFETY: a fresh anonymous private mapping; no fd, no fixed address.
    let p = unsafe {
        mmap(
            core::ptr::null_mut(),
            len,
            PROT_READ | PROT_WRITE,
            MAP_PRIVATE | MAP_ANON,
            -1,
            0,
        )
    };
    if p.is_null() || p as usize == MAP_FAILED {
        buri_rt_abort_oom(len as u64);
    }
    ARENA_BYTES.fetch_add(len as u64, Ordering::Relaxed);
    p.cast::<u8>()
}

/// Reserves `bytes` from `a`, mapping another block when the current one
/// cannot hold them.
///
/// A request larger than a block gets a right-sized mapping of its own and the
/// remainder of the previous block is abandoned, which is what every bump
/// allocator does with the tail and what makes the cursor a single number.
fn arena_reserve(a: &mut Arena, bytes: usize) {
    if bytes == 0 {
        return;
    }
    let room = a
        .blocks
        .last()
        .map_or(0, |&(_, len)| len.saturating_sub(a.cursor));
    if bytes <= room {
        a.cursor = a.cursor.saturating_add(bytes);
        return;
    }
    let len = arena_block_len(bytes);
    a.blocks.push((arena_map(len), len));
    a.cursor = bytes;
}

/// `core/alloc`'s `arenaCreate()` — a fresh scope's arena, and its handle.
///
/// Maps nothing: a scope that charges nothing costs a table slot and no system
/// call, which is what keeps `scoped` cheap enough to wrap a request in.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_alloc_arena_create() -> i64 {
    // From here on this process's allocations ask which scope they are in.
    // A latch every allocation reads with a plain load.
    valgrind::atomic(&BURI_RT_SCOPED_ALLOC);
    BURI_RT_SCOPED_ALLOC.store(scoped_alloc as *const () as *mut (), Ordering::Release);
    valgrind::atomic(&SCOPES_EXIST);
    SCOPES_EXIST.store(true, Ordering::Relaxed);
    gate(GATE_SCOPES);
    let reused = arena_free(Vec::pop).and_then(|slot| {
        arenas(|t| {
            let a = t.get_mut(slot)?;
            a.live = true;
            a.cursor = 0;
            a.allocations = 0;
            a.bytes = 0;
            a.blocks.clear();
            Some(arena_handle(slot, a.generation))
        })
    });
    if let Some(handle) = reused {
        return handle;
    }
    arenas(|t| {
        t.push(Arena {
            blocks: Vec::new(),
            cursor: 0,
            allocations: 0,
            bytes: 0,
            generation: 0,
            live: true,
        });
        let slot = t.len().saturating_sub(1);
        // A slot index that does not fit `u32` is a table with four billion
        // *live* arenas, which is not reachable: a released slot is reused.
        if slot > u32::MAX as usize {
            buri_rt_abort_oom(slot as u64);
        }
        arena_handle(slot, 0)
    })
}

/// `core/alloc`'s `arenaAllocate(handle, bytes)` — reserve, count, and answer
/// what was asked for.
///
/// The answer is the request, exactly as `HostAllocator.allocate` and the three
/// counting allocators answer it, so `Region` means the same number under a
/// scope as outside one and the JavaScript backend agrees with the native one
/// on every charge. A negative request reserves nothing; there is no value to
/// refuse it with, and the counter records what it was told.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_alloc_arena_allocate(handle: i64, bytes: i64) -> i64 {
    let (slot, generation) = arena_slot(handle);
    arenas(|t| {
        let Some(a) = t.get_mut(slot) else { return };
        if !a.live || a.generation != generation {
            return;
        }
        a.allocations = a.allocations.saturating_add(1);
        a.bytes = a.bytes.saturating_add(bytes);
        if let Ok(n) = usize::try_from(bytes) {
            arena_reserve(a, n);
        }
    });
    bytes
}

/// `core/alloc`'s `arenaRelease(handle)` — **unmap every page this arena took**
/// and retire the slot. Answers the bytes given back.
///
/// This is the operation the whole of `scoped` exists for, and it is
/// unconditional: there is nothing in these mappings for a reference count to
/// own, for G3 to mark, or for G6 to decommit — see this section's header.
/// Releasing twice releases nothing the second time, because the slot's
/// generation has already moved past the handle.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_alloc_arena_release(handle: i64) -> i64 {
    let (slot, generation) = arena_slot(handle);
    let Some(blocks) = arenas(|t| match t.get_mut(slot) {
        Some(a) if a.live && a.generation == generation => {
            a.live = false;
            a.cursor = 0;
            a.generation = a.generation.wrapping_add(1);
            Some(std::mem::take(&mut a.blocks))
        }
        _ => None,
    }) else {
        return 0;
    };
    let mut freed: u64 = 0;
    for (base, len) in blocks {
        freed = freed.saturating_add(len as u64);
        // A standard block goes to the pool for the next scope, up to the
        // bound; everything else, and everything past the bound, goes back to
        // the kernel.
        let kept = len == BURI_RT_ARENA_BLOCK
            && arena_pool(|pool| {
                if pool.len() >= ARENA_POOL_MAX {
                    return false;
                }
                pool.push(ArenaBlock(base));
                true
            });
        if kept {
            continue;
        }
        // SAFETY: every pointer here came from `arena_map` with exactly this
        // length, and nothing outside the arena points into it. Two kinds of
        // value could have left it and both are copies rather than pointers:
        // the scope's *answer*, which `core/alloc`'s `scoped` deep-copies after
        // it has left the arena, and anything the **runtime** keeps between two
        // calls of its own — `core/actor`'s mailboxes, states and reply slots —
        // which `core/alloc`'s `copyAcross` deep-copies at each of its four
        // crossings, leaving every arena first for exactly this reason. Both
        // reach a block through `buri_rt_copy_block`. Everything else the
        // arena held is dead: its count reached zero before this.
        unsafe { munmap(base.cast::<core::ffi::c_void>(), len) };
    }
    if freed > 0 {
        ARENA_BYTES.fetch_sub(freed, Ordering::Relaxed);
        ARENA_RELEASED_BYTES.fetch_add(freed, Ordering::Relaxed);
    }
    arena_free(|f| f.push(slot));
    i64::try_from(freed).unwrap_or(i64::MAX)
}

/// `core/alloc`'s `arenaCount(handle)`.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_alloc_arena_count(handle: i64) -> i64 {
    let (slot, generation) = arena_slot(handle);
    arenas(|t| {
        t.get(slot)
            .filter(|a| a.generation == generation)
            .map_or(0, |a| a.allocations)
    })
}

/// `core/alloc`'s `arenaTotal(handle)`.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_alloc_arena_total(handle: i64) -> i64 {
    let (slot, generation) = arena_slot(handle);
    arenas(|t| {
        t.get(slot)
            .filter(|a| a.generation == generation)
            .map_or(0, |a| a.bytes)
    })
}

// ---------------------------------------------------------------------------
// === G5 begin: which arena a thread is inside =============================
// ---------------------------------------------------------------------------
//
// # The context the ABI drops, restored as a property of the thread
//
// `core/alloc`'s module header states the gap this closes: the native ABI drops
// the context argument from every `buri_rt_*` call, so the function that builds
// a `[Str]` never learns which allocator asked for it. G4 lived with it and
// held the arena to *charges*; G5 answers it, and not by putting the context
// back — that would be an argument on every runtime entry in the table, for a
// question all but one of them would ignore.
//
// **The answer is dynamic instead of passed.** `scoped` calls
// [`buri_rt_alloc_arena_enter`] before it calls `body` and
// [`buri_rt_alloc_arena_leave`] after, and for that dynamic extent — on that
// thread — [`buri_rt_alloc`] serves out of the arena. Every allocation in the
// extent is the scope's, whoever asked for it and through whichever runtime
// entry, including the ones this runtime makes for itself.
//
// That is an *over*-approximation of "charged to the `Scoped`", and it is the
// safe end of the asymmetry: a block that should have been on the heap and is
// in the arena is copied out with the answer or dies with the scope, which is
// correct and occasionally costs a copy; a block that should have been in the
// arena and is on the heap is also correct, and merely misses the optimisation.
// Neither direction dangles, because a value's lifetime never exceeds the
// extent it was made in except by being the answer, and the answer is
// deep-copied ([`buri_rt_copy_block`]).
//
// ## Per thread, and what a task inside a scope gets
//
// The active arena is a thread-local, so a task started inside a scope and run
// by another thread allocates on the platform heap. That is the safe
// direction again — a heap block outliving a scope is ordinary — and it is why
// this is a `Cell<u64>` and not a global. `rt.rs`'s thread loop saves and
// restores it around a stack switch, because B9 runs two tasks on one thread
// and the arena belongs to the *task*, not to the thread it is on this turn.
//
// ## The encoding, which is one word and one test
//
// The cell holds **the handle plus one**, so that `0` is "no arena" and the
// hot path is a load and a branch on zero rather than two loads. `scoped` is
// handed the previous value back and gives it to `arenaLeave` unread, so
// nesting is the caller's local and this file keeps no stack. A handle of
// `u64::MAX` would encode as `0` and be read as no arena — a scope that
// allocated on the heap, which is slower and not wrong — and reaching it needs
// four billion live arenas at generation four billion.

/// The active arena's handle, or `None`. Off [`Cache::arena`], which is where
/// the encoding and the reason for its home are written down.
#[cfg(test)]
fn current_arena() -> Option<i64> {
    let biased = arena_slot_of_thread().biased;
    (biased != 0).then(|| biased.wrapping_sub(1) as i64)
}

/// The scope a thread is inside, as the three words that describe it.
///
/// `rt.rs` saves and restores one of these around a stack switch, because since
/// B9 two tasks share a thread and the arena — and the bump window
/// into it — belong to the task whose stack is running.
#[derive(Clone, Copy)]
pub struct ArenaSlot {
    biased: u64,
    at: *mut u8,
    end: *mut u8,
}

// SAFETY: a task runs on one thread at a time and its saved bump window moves
// with the task when scheduled onto another thread.
unsafe impl Send for ArenaSlot {}

impl Default for ArenaSlot {
    fn default() -> Self {
        Self::NONE
    }
}

impl ArenaSlot {
    /// A thread that is inside no scope, which is what one between tasks is.
    pub const NONE: ArenaSlot = ArenaSlot {
        biased: 0,
        at: std::ptr::null_mut(),
        end: std::ptr::null_mut(),
    };
}

/// This thread's scope, for `rt.rs` to put aside.
///
/// Out of line, as every thread-local read is in a frame that can move to
/// another thread: inlined into one, the thread's address would be read once
/// and kept (`rt.rs`, at `running`).
#[inline(never)]
pub fn arena_slot_of_thread() -> ArenaSlot {
    // SAFETY: this thread's own cell, and nothing derived from it escapes.
    CACHE
        .try_with(|c| unsafe {
            let cache = &*c.cache.get();
            ArenaSlot {
                biased: cache.arena,
                at: cache.arena_at,
                end: cache.arena_end,
            }
        })
        .unwrap_or(ArenaSlot::NONE)
}

/// Puts back what [`arena_slot_of_thread`] answered. Out of line for the
/// same reason.
#[inline(never)]
pub fn set_arena_slot_of_thread(slot: ArenaSlot) {
    // SAFETY: as above.
    let _ = CACHE.try_with(|c| unsafe {
        let cache = &mut *c.cache.get();
        cache.arena = slot.biased;
        cache.arena_at = slot.at;
        cache.arena_end = slot.end;
    });
}

/// `core/alloc`'s `arenaEnter(handle)` — serve this thread's blocks out of
/// `handle` until `arenaLeave` puts back what this answers.
///
/// Answers the *encoded* previous value rather than a handle, which is what
/// makes "there was no arena" expressible in the same `I64` the Buri side
/// carries. `scoped` never reads it; it hands it straight back.
///
/// **A negative handle enters no arena**, because the encoding is one more than
/// the handle and `-1` is therefore [`ArenaSlot::NONE`]'s zero. `core/alloc`
/// spells it `NO_SCOPE` and `copyAcross` is its one caller: leaving every arena
/// and coming back is how a value bound for the runtime's own tables is copied
/// somewhere no scope will unmap. Only `-1` does this; a handle a scope was
/// given is never negative, and any other negative number names a slot that
/// [`arenas`] does not have and so allocates from the platform instead.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_alloc_arena_enter(handle: i64) -> i64 {
    let slot = arena_slot_of_thread();
    let previous = slot.biased;
    // Leaving every arena keeps the window for the way back: see [`KEPT`].
    if handle < 0 {
        let _ = KEPT.try_with(|k| k.set(slot));
        CROSSED.store(true, Ordering::Relaxed);
    }
    // The window starts empty, so the first allocation of the new scope takes
    // the mapping path. The window the *outer* scope had is abandoned, which
    // is [`Cache::arena_at`]'s stated cost of nesting.
    set_arena_slot_of_thread(ArenaSlot {
        biased: (handle as u64).wrapping_add(1),
        at: std::ptr::null_mut(),
        end: std::ptr::null_mut(),
    });
    previous as i64
}

/// `core/alloc`'s `arenaLeave(previous)` — the inverse, and the whole of it.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_alloc_arena_leave(previous: i64) -> i64 {
    let kept = KEPT
        .try_with(|k| k.replace(ArenaSlot::NONE))
        .unwrap_or(ArenaSlot::NONE);
    if kept.biased != 0 && kept.biased == previous as u64 {
        set_arena_slot_of_thread(kept);
    } else {
        set_arena_slot_of_thread(ArenaSlot {
            biased: previous as u64,
            at: std::ptr::null_mut(),
            end: std::ptr::null_mut(),
        });
    }
    previous
}

thread_local! {
    /// **The window an `arenaEnter(NO_SCOPE)` stepped out of**, for the
    /// `arenaLeave` that steps back in.
    ///
    /// `core/alloc`'s `copyAcross` is that pair, around every actor crossing.
    /// Abandoning the window there made each crossing map a fresh 64 KiB block
    /// (buri-lang/buri#223). Keeping it is sound: only the copy glue runs
    /// between the two calls, the arena is still live because its scope has
    /// not ended, and only this thread bumps this window. Any other leave finds
    /// nothing kept for its arena and starts an empty window, as before.
    static KEPT: core::cell::Cell<ArenaSlot> = const { core::cell::Cell::new(ArenaSlot::NONE) };
}

/// A block of `payload` usable bytes out of the arena this thread is inside,
/// or `None` where it is inside none.
///
/// The header goes in the arena with the payload — one bump, one range — so
/// the block is bit-for-bit what `buri_rt_alloc` would have produced but for
/// [`BURI_RT_CAP_ARENA`] in its `cap`. Everything downstream of the pointer
/// therefore works unchanged: the walks, the glue, `incref`, `decref`, the
/// uniqueness test and both backends' open-coded copies of all of them.
///
/// A **retired** handle answers `None` and the request goes to the platform
/// allocator, which is the same quiet answer `index` gives an unknown counter
/// and the same one `buri_rt_alloc_arena_allocate` gives a stale scope.
///
/// `handle` is the one [`take_block`] read out of this thread's cache, rather
/// than one read again here: the whole point of that function is that the
/// thread-local is touched once.
fn arena_block(handle: i64, payload: u64) -> Option<*mut u8> {
    let need = block_bytes(payload);
    let (slot, generation) = arena_slot(handle);
    let (base, len) = arenas(|t| {
        let a = t.get_mut(slot)?;
        if !a.live || a.generation != generation {
            return None;
        }
        let len = arena_block_len(need);
        let base = arena_map(len);
        a.blocks.push((base, len));
        // **The charge path's cursor is moved to the end of this mapping**, so
        // that `arena_reserve` maps one of its own rather than handing out
        // bytes this window is about to. One arena, two bump pointers, and no
        // overlap between them.
        a.cursor = len;
        Some((base, len))
    })?;
    // The rest of the mapping becomes this thread's window.
    // SAFETY: `need <= len`, so both endpoints lie within the `len`-byte mapping at `base`.
    set_window(unsafe { base.add(need) }, unsafe { base.add(len) });
    Some(finish_with(base, payload, BURI_RT_CAP_ARENA))
}

/// Points this thread's bump window at `[at, end)`.
fn set_window(at: *mut u8, end: *mut u8) {
    // SAFETY: this thread's own cell, and nothing derived from it escapes.
    let _ = CACHE.try_with(|c| unsafe {
        let cache = &mut *c.cache.get();
        cache.arena_at = at;
        cache.arena_end = end;
    });
}

/// The bytes one block of `payload` usable bytes occupies in an arena: the
/// header, the payload, and the rounding that keeps the next block aligned.
#[inline]
fn block_bytes(payload: u64) -> usize {
    (payload as usize)
        .saturating_add(BURI_RT_HEADER)
        .next_multiple_of(BURI_RT_ALIGN)
}

// === G5 end ===============================================================

// === G4 end ===============================================================

// ---------------------------------------------------------------------------
// === G5 begin: the copy out of a scope =====================================
// ---------------------------------------------------------------------------
//
// # A value that leaves a scope is deep-copied, and this is the block half
//
// `core/alloc`'s `scoped` answers `copyOut(inside)`, and `copyOut` is compiled
// rather than called: each backend generates a per-type **copy glue** the same
// way it generates the per-type release walk (`backend/stencil/glue.rs`'s
// `Helper::Copy`, `backend/llvm/emit.rs`'s `Job::Copy`), and that walk reaches
// a heap block through the two functions below and through nothing else.
//
// The division is deliberate. Everything that depends on a *type* is in the
// generated walk, where the type is known; everything that depends on a
// *block* is here, where the header is. This runtime is compiled once against
// no Buri type at all, so a copy that had to know a layout could not live in
// it — and a walk that had to know a header would be four backends' worth of
// arithmetic instead of one function.
//
// ## The copy is not a share, and that is the whole point
//
// [`buri_rt_copy_block`] does not increment anything. It allocates, memcpys
// the payload, and hands the fresh block to the type's own glue so that every
// pointer *inside* it is replaced in turn. So a value that has been copied out
// shares no block with the value it came from, at any depth — which is what
// makes the scope's bulk release sound, and what `a_copy_is_not_a_share`
// asserts by reading both counts.
//
// ## The mark is asked again rather than carried
//
// The new block goes through [`buri_rt_alloc`] and therefore through
// [`finish`], so its `cap` carries whatever `shared_mask()` says *now* — the
// program-wide answer G3 latched — and not the source block's bit. A source
// that was marked because it had crossed a task boundary does not hand that
// history to its copy: the copy is a new value, reachable so far from one
// place, and if the program can reach a task boundary at all it is marked for
// that reason and not for this one.
//
// ## Settled blocks: the copy shares what already crossed
//
// `core/actor` hands the runtime every state a step leaves behind, and while
// any scope holds pages that crossing goes through `copyAcross`. A step that
// handed its state back untouched used to pay a deep copy of the whole state
// per message (buri-lang/buri#223). [`BURI_RT_CAP_SETTLED`] lets the copy stop
// at the blocks an earlier crossing already copied.
//
// **The invariant**: a settled block is in no arena, and every block it points
// to is settled, for as long as it lives. So nothing reachable from a settled
// block is in an arena, and no scope will unmap any of it.
//
// **Where the bit goes on**: only below, on a copy, after the glue has run on
// it, and only when the copy is marked or the process has crossed ([`CROSSED`]),
// and is not an arena block. After the glue,
// each pointer in the copy is either a share of a settled block or a copy this
// call made on this thread. The thread's arena does not change during the
// walk, so that inner copy came off the heap too, and its own call settled it.
// Nothing else can see the copy yet, so a plain store is enough.
//
// **Why only those copies**: a settled block is never written in place, so
// the first append to one copies it. Only a program that reaches `core/actor`
// or `core/tasks` has crossings to share blocks between. Such a program marks
// every block where its backend can fan out, and sets [`CROSSED`] at its first
// crossing where it cannot. So a copy in any other program, such as `scoped`'s
// answer in a program with no tasks, stays writable in place.
//
// **Why it stays true**: a block's pointers change in two ways only. The glue
// writes into a fresh block nothing else holds. An append in place writes into
// a block under a uniqueness licence, and every such licence refuses a settled
// block ([`buri_rt_unique_cap`]'s doc). [`finish`] rewrites a recycled block's header, so the bit never
// survives a free. And a settled block keeps what it points to alive, so none
// of it is freed and reused underneath.
//
// **Why sharing is sound**: a settled source is answered as itself, with one
// more reference, and by the invariant the runtime then holds nothing in any
// arena. The bit belongs to the block, not to the thread asking, so a
// `Tasks.parallel` step running outside its caller's arena gets the right
// answer too. That step can build a heap block around one in the caller's
// arena, but it never built it here, so the block is not settled and is copied
// in full, arena block and all. The extra reference is counted atomically,
// because a settled block is marked.

/// A block holding the same payload bytes as `p`: usually a fresh one with
/// `rc == 1`, and `p` itself with one more reference where `p` is settled
/// (§"Settled blocks" above).
///
/// `glue` is the type's **copy** glue — the generated walk that replaces every
/// counted pointer *inside* the new block with a copy of its own. It is null
/// for a block that holds only bytes (a `Str`'s allocation, an `[Int]`), which
/// is the same set of types [`buri_rt_decref`]'s `drop_glue` is null for.
///
/// A null `p` copies to a null `p`: a `Str` with no base is a static, and an
/// `Option`'s niche is a null pointer that means `.None`. An `IMMORTAL` block
/// copies to an ordinary counted one, which is right — the copy is a new value
/// and nothing about the original's immortality is a property of it.
///
/// # Safety
/// `p` is null or a live payload pointer, and `glue`, where non-null, is the
/// copy glue for the type `p` actually holds.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_copy_block(
    p: *mut u8,
    glue: Option<extern "C" fn(*mut u8)>,
) -> *mut u8 {
    if p.is_null() {
        return p;
    }
    // SAFETY: the caller promises a live payload pointer.
    if unsafe { is_settled(header(p)) } {
        // SAFETY: as above.
        unsafe { buri_rt_incref(p) };
        return p;
    }
    // SAFETY: the caller promises a live payload pointer.
    let cap = unsafe { cap_of(header(p)) };
    let fresh = alloc_copy(cap, cap as usize);
    // SAFETY: both blocks have `cap` usable bytes and they do not overlap —
    // `fresh` is an allocation nothing else holds.
    unsafe { std::ptr::copy_nonoverlapping(p.cast_const(), fresh, cap as usize) };
    if let Some(g) = glue {
        // SAFETY: `fresh` is live and nothing else holds it yet.
        unsafe { walk_copy(fresh, g) };
    }
    // SAFETY: `fresh` is live and nothing else holds it yet.
    unsafe {
        let h = header(fresh);
        if (is_shared(h) || CROSSED.load(Ordering::Relaxed)) && !is_arena(h) {
            (*h).cap |= BURI_RT_CAP_SETTLED;
        }
    }
    fresh
}

/// Whether this process has stepped out of every arena to copy a value across
/// to the runtime's own tables — `copyAcross`'s `arenaEnter(NO_SCOPE)`, which is
/// an actor crossing inside a scope.
///
/// The other half of §"Settled blocks"'s "only marked copies". Blocks are
/// marked only once a fan-out begins sharing, and a program with actors and
/// no fan-out never does, but its crossings want the same sharing. A process that has made one has crossings to share blocks between,
/// so its copies settle from then on. One that never makes one, such as a
/// program whose only copy is `scoped`'s answer, still gets writable copies.
static CROSSED: AtomicBool = AtomicBool::new(false);

/// Puts [`CROSSED`] back when dropped, for a test that has just crossed —
/// on the way out of a failing assertion too.
#[cfg(test)]
pub(crate) struct Uncrossed;

#[cfg(test)]
impl Drop for Uncrossed {
    fn drop(&mut self) {
        CROSSED.store(false, Ordering::Relaxed);
    }
}

/// The same for a `Str`, whose value is `{ base, ptr, len }` and whose `ptr`
/// points **into** `base` rather than at it.
///
/// One function rather than three instructions in each backend because the
/// rebase is the whole of the difference: a copied `Str` has to keep pointing
/// at the same *offset* of a different block, and a walk that only replaced
/// `base` would leave `ptr` addressing the block the scope is about to unmap.
///
/// A `Str` with no base is a static — a literal, or the empty string — and is
/// copied by leaving it alone: there is no block under it to release, so there
/// is none to duplicate either. A settled base is shared, as
/// [`buri_rt_copy_block`] shares one, and the offset lands on the same block.
///
/// # Safety
/// `s` points at a readable, writable [`BuriStr`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_copy_str(s: *mut u8) {
    if s.is_null() {
        return;
    }
    let v = s.cast::<crate::value::BuriStr>();
    // SAFETY: the caller promises a `BuriStr` here.
    unsafe {
        let base = (*v).base;
        if base.is_null() {
            return;
        }
        let offset = (*v).ptr.addr().wrapping_sub(base.addr());
        let fresh = buri_rt_copy_block(base, None);
        (*v).base = fresh;
        (*v).ptr = fresh.wrapping_add(offset).cast_const();
    }
}

// === G5 end ===============================================================

// ---------------------------------------------------------------------------
// The per-thread Buri data stack
// ---------------------------------------------------------------------------
//
// A stencil artifact runs on **two** stacks. The machine stack is the OS's and
// the kernel guards it. The *Buri* stack is the one `middle::layout` addresses
// every local against, it grows **upward** from a base a caller is handed in
// `x0`/`rdi`, and nothing in the kernel knows it exists.
//
// Until this slice there was exactly one of them: a 64 MiB `__bss` symbol
// (`backend/stencil/asm.rs`'s `buri$stencil$stack`) with a 1 MiB `PROT_NONE`
// guard `main` installs once. One block is right for one thread and wrong for
// two — a second thread entering Buri code would write its frames into the
// first thread's, and the fault a runaway recursion is *supposed* to take at
// the guard would instead be a silent overwrite of somebody else's locals.
//
// So a thread asks for its own. `main` does not: it keeps the static block,
// which is why nothing about a single-threaded program's startup moves — no
// `mmap`, no page faulted in, no bytes in the executable.

/// How much Buri stack one thread may use: 64 MiB.
///
/// **The same number as `backend/stencil/asm.rs`'s `STACK_USABLE`, and it has
/// to be.** A program's frames are the same size whichever stack they land on,
/// so a thread that got less than the process's own would fault at a depth
/// the process's own survives — a concurrency bug that reads as a stack bug.
/// The two constants are in two crates because the compiler cannot link the
/// runtime, and each one's test names the number so a change to either is a
/// failure rather than a divergence.
pub const BURI_RT_STACK_USABLE: usize = 64 * 1024 * 1024;

/// The guard above the usable stack, turned `PROT_NONE`: 1 MiB.
///
/// Above, not below, for `asm.rs`'s reason — this stack grows upward, so the
/// address a runaway recursion reaches first is the top of the block. A
/// megabyte rather than a page for the other of `asm.rs`'s reasons: a guard
/// narrower than the widest frame can be *stepped over*.
pub const BURI_RT_STACK_GUARD: usize = 1024 * 1024;

/// The whole reservation: the usable stack, then the guard.
pub const BURI_RT_STACK_BYTES: usize = BURI_RT_STACK_USABLE + BURI_RT_STACK_GUARD;

/// The alignment a block is mapped at: 16 KiB, `asm.rs`'s `STACK_ALIGN`.
///
/// Two requirements and the second is the larger: every frame offset is
/// computed from a base of zero so the base must satisfy the widest alignment
/// a layout asks for (sixteen), and [`mprotect`] wants a page and arm64 macOS
/// pages are 16 KiB. `mmap` promises only *page* alignment, and a page is
/// 4 KiB on x86-64 Linux, so this is a number [`map_stack`] has to **make**
/// true rather than one it may read off the kernel's answer.
pub const BURI_RT_STACK_ALIGN: usize = 16 * 1024;

/// **The retained set**: how much of an idle thread stack keeps its pages.
/// 256 KiB — sixteen of arm64 macOS's pages, sixty-four of everyone else's.
///
/// This is the whole of G6's hysteresis on the stack side, and it is stated as
/// a *prefix* rather than as a count of blocks because that is the shape the
/// churn has. A thread that enters Buri code, returns, and enters again
/// touches the bottom of its stack and nothing else; if the decommit started
/// at the base, every one of those entries would give back pages the next
/// entry immediately faults in again — the ping-pong the row warns about. With
/// a retained prefix, the range handed back is a range a shallow entry never
/// touched, so **no page this policy releases is ever a page that gets
/// refaulted** on such a workload, and what the release costs is the system
/// call and nothing else.
///
/// The number is a frame-depth judgement: 256 KiB is far more than the frames
/// of an ordinary entry, and a rounding error against the 64 MiB a deep
/// recursion is allowed to reach. A thread that goes deeper than this has by
/// definition done something big enough that one system call afterwards is not
/// the cost worth optimising.
pub const BURI_RT_STACK_WARM: usize = 256 * 1024;

/// The eight bytes written at `base + BURI_RT_STACK_WARM`, and read back on
/// release to ask whether the entry that just finished went past the retained
/// prefix at all.
///
/// **This is the second half of the hysteresis, and it is what keeps a shallow
/// entry free.** The retained prefix means no page a shallow entry touches is
/// ever released; the watermark means no *system call* is made for one either.
/// Measured, one `acquire`/`release` pair around a one-byte entry:
///
/// | | per pair |
/// |---|---|
/// | before this slice | 0.004 µs |
/// | decommit on every release | 0.391 µs |
/// | watermark, [`STACK_DECOMMIT_EVERY`] disabled | 0.005 µs |
/// | **watermark and the floor, this slice** | 0.014 µs |
///
/// **Its failure mode is a missed decommit, never a wrong answer.** A frame
/// that straddles the watermark and happens not to write these particular
/// eight bytes leaves them intact, and the release skips a decommit it could
/// have made; nothing is freed early and nothing is corrupted, because the
/// only thing the word decides is whether to give back pages of a block that
/// is empty either way. [`STACK_DECOMMIT_EVERY`] is the floor under that.
const BURI_RT_STACK_WATERMARK: u64 = 0x6275_7269_5f77_6d6b;

/// How many releases a thread may make before one of them decommits whatever
/// the watermark said.
///
/// The floor under [`BURI_RT_STACK_WATERMARK`]'s failure mode, and the reason
/// the policy has a guarantee rather than a tendency: a thread gives its
/// stack's pages back at least once every 1024 entries into Buri code,
/// whatever the probe thought.
///
/// **The number is the amortisation.** A decommit measured inside this
/// runtime's own multi-threaded test binary is **8.4 µs**, not the 0.4 µs a
/// single-threaded C program sees — a `MAP_FIXED` re-map has to shoot down
/// every other thread's TLB, so the cost is a property of how many threads
/// the process is running rather than of the range. One in 1024 puts that at
/// **8 ns** on an entry that otherwise costs 5, which is a rounding error
/// against anything that crosses this door; one in 256, measured, put it at
/// 52 ns, which is not.
const STACK_DECOMMIT_EVERY: u32 = 1024;

// The three calls this file makes into the C library, declared rather than
// depended on.
//
// `cli/runtime/manifest.toml`'s dependency set is closed by an exact list and
// asserted as an equality, so `libc` is not a thing this crate may add for
// three declarations. Declaring them here is the same thing the *compiler*
// already does from the other side: `backend/stencil/asm.rs` emits a `bl` to
// `mprotect` and to `abort` by name into every artifact, so both symbols are
// already part of what a Buri program links against.
//
// Unix only, which is what this runtime is: the toolchain targets Linux and
// macOS and refuses cross-linking, and `cli/build.rs` builds the archive for
// the host triple alone.
unsafe extern "C" {
    fn mmap(
        addr: *mut core::ffi::c_void,
        len: usize,
        prot: i32,
        flags: i32,
        fd: i32,
        offset: i64,
    ) -> *mut core::ffi::c_void;
    fn mprotect(addr: *mut core::ffi::c_void, len: usize, prot: i32) -> i32;
    fn munmap(addr: *mut core::ffi::c_void, len: usize) -> i32;
}

const PROT_NONE: i32 = 0;
const PROT_READ: i32 = 1;
const PROT_WRITE: i32 = 2;
const MAP_PRIVATE: i32 = 0x2;
/// Replace whatever is mapped over the range rather than picking a free one.
/// `0x10` on both platforms, and it is how [`decommit_stack`] gives an idle
/// thread stack's pages back without giving back its guard.
const MAP_FIXED: i32 = 0x10;
/// `MAP_ANONYMOUS`, whose value is the one thing here that is not the same
/// number on both platforms.
#[cfg(target_os = "macos")]
const MAP_ANON: i32 = 0x1000;
#[cfg(not(target_os = "macos"))]
const MAP_ANON: i32 = 0x20;
/// `MAP_NORESERVE`: a mapped block's reserve is address space, not memory
/// the system must promise. Miri only supports `MAP_PRIVATE | MAP_ANON`.
#[cfg(miri)]
const MAP_NORESERVE: i32 = 0;
#[cfg(all(target_os = "macos", not(miri)))]
const MAP_NORESERVE: i32 = 0x40;
#[cfg(all(not(target_os = "macos"), not(miri)))]
const MAP_NORESERVE: i32 = 0x4000;
const MAP_FAILED: usize = usize::MAX;

thread_local! {
    /// The blocks **this thread** has mapped and is not currently inside.
    ///
    /// A **free list rather than a single pointer**, because entries nest: an
    /// entry thunk that calls Buri code which calls out and comes back in
    /// needs a second block, and handing it the first would put the inner
    /// frames on top of the outer ones' live locals. A list makes the nested
    /// case correct at the price of address space, which is the price this
    /// whole mechanism is already paying.
    ///
    /// **Thread-local was the whole answer until B9, and is now the fallback.**
    /// A block belongs to whoever is *inside* it, and since the thread
    /// became a stack switch that is a **task**, not a thread: a task that
    /// parks holding a Buri stack is resumed on whichever thread picks it up,
    /// and a list keyed by thread would hand its block to somebody else in the
    /// meantime. So a running task uses its own list ([`Blocks`] lives on
    /// `rt::Task`) and this one serves everything that is not a task — `main`'s
    /// own thread, a thread between tasks, and every build without `net`,
    /// which has no tasks at all. [`stack_list`] is the two-line function that
    /// chooses, and B7's handover note is where this was predicted.
    static STACKS: core::cell::RefCell<Blocks> = const { core::cell::RefCell::new(Blocks::new()) };
}

/// A free list of idle Buri data stacks, and the release counter
/// [`STACK_DECOMMIT_EVERY`] is measured against.
///
/// One of these belongs to each running task and one to each thread; which is
/// in play is [`stack_list`]'s answer. Public to the crate because `rt::Task`
/// owns one.
pub(crate) struct Blocks {
    /// The idle blocks. The **last** is the one the next entry is handed, and
    /// the only one that may be the retained block; the ones under it were
    /// decommitted when they came back.
    idle: Vec<*mut u8>,
    since_decommit: u32,
    /// Whether the last idle block is the retained one: true from the release
    /// that put it there until the acquire that takes it.
    ///
    /// **This, and not "the list is not empty", is what makes a block a nested
    /// entry's.** Once a thread has nested it holds two blocks for good, and an
    /// emptiness test then read every later *unnested* entry's block as the
    /// second one, because the other block was idle underneath it. Every entry
    /// paid a decommit: in a batch of UI tests whose graph enters Buri code
    /// once per computation, 1.2 % of the binary's CPU was in `mmap`.
    retained: bool,
}

impl Blocks {
    pub(crate) const fn new() -> Self {
        Blocks {
            idle: Vec::new(),
            since_decommit: 0,
            retained: false,
        }
    }

    /// A block nothing on this list is inside.
    fn acquire(&mut self) -> *mut u8 {
        self.retained = false;
        match self.idle.pop() {
            Some(p) => p,
            None => map_stack(),
        }
    }

    /// Give `base` back, decommitting it where the three clauses
    /// [`buri_rt_stack_release`] states are met.
    ///
    /// # Safety
    /// `base` came from [`Blocks::acquire`] on **this** list and nothing is
    /// inside it.
    unsafe fn release(&mut self, base: *mut u8) {
        // SAFETY: the caller promises a live block nothing is inside.
        let deep = !unsafe { watermark_intact(base) };
        self.since_decommit += 1;
        // Three clauses, and the middle one is the retained set: the block the
        // next entry will be handed is kept warm, and a block that comes back
        // while that one is already idle is a nested entry's, which is rare by
        // construction and not worth keeping warm. It goes *under* the
        // retained block, so the next entry is still handed the warm one.
        let nested = self.retained;
        let go = deep || nested || self.since_decommit >= STACK_DECOMMIT_EVERY;
        if go {
            self.since_decommit = 0;
        }
        if !go || decommit_stack(base) {
            if nested {
                self.idle.insert(0, base);
            } else {
                self.idle.push(base);
                self.retained = true;
            }
        }
    }
}

impl Drop for Blocks {
    /// **A list that ends gives its blocks to the pool, not to the kernel.**
    ///
    /// Before B9 this was a `munmap` per block and that was right, because the
    /// only lists were threads' and a thread never ended. A *task*
    /// ends constantly — one per step of a `Tasks.parallel` — so unmapping
    /// here would put an `mmap` and an `mprotect` in front of every step that
    /// enters Buri code, to give back address space that costs nothing. The
    /// blocks go to [`POOL`] instead, decommitted, and the pool's own cap is
    /// where the kernel eventually gets them back.
    fn drop(&mut self) {
        for p in self.idle.drain(..) {
            // SAFETY: every pointer in this list came from `map_stack`, was
            // trimmed to exactly this length, and is one nothing is inside.
            unsafe { retire_stack(p) };
        }
    }
}

/// Idle Buri data stacks that belong to no list.
///
/// A `usize` rather than a pointer so the vector is `Send`: what travels is an
/// address, and every use of it is inside this file.
///
/// **Why a global pool exists at all**, when B7 was content with a per-thread
/// one: a task's list dies with the task, and the mapping in it is worth more
/// than the two system calls it would cost the next task to make a new one.
/// The pool is what carries a block from a task that has ended to a task that
/// is starting, across whatever thread either ran on.
static POOL: Mutex<Vec<usize>> = Mutex::new(Vec::new());

/// How many idle blocks the pool holds before it starts unmapping them.
///
/// Sixty-four, and it is a **resident**-set number rather than an address-space
/// one: a pooled block has been decommitted, so it holds the retained prefix's
/// pages and no more — sixty-four of them is at most 16 MiB of reservation
/// that is warm and 4 GiB that is not. A cap is needed at all because a burst
/// of ten thousand tasks would otherwise leave ten thousand mappings behind
/// for a process that has gone quiet.
pub(crate) const STACK_POOL_MAX: usize = 64;

fn pool() -> MutexGuard<'static, Vec<usize>> {
    match POOL.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Hand a block nobody is inside to the pool, or to the kernel where the pool
/// is full.
///
/// # Safety
/// `base` came from [`map_stack`] and nothing is inside it.
unsafe fn retire_stack(base: *mut u8) {
    // SAFETY: the caller's promise. A block on its way out is decommitted
    // whatever the watermark says: there is no next entry on this list to keep
    // it warm for.
    if !decommit_stack(base) {
        // Retired by `decommit_stack` itself, which unmapped it.
        return;
    }
    let mut pool = pool();
    if pool.len() < STACK_POOL_MAX {
        pool.push(base as usize);
        return;
    }
    drop(pool);
    crate::overflow::unguarded(base as usize + BURI_RT_STACK_USABLE);
    // SAFETY: `base` came from `map_stack`, was trimmed to exactly this
    // length, and is on no list.
    unsafe {
        munmap(base.cast(), BURI_RT_STACK_BYTES);
    }
}

/// The list a `buri_rt_stack_acquire` on this thread draws on: **the running
/// task's own** where a task is running, and this thread's otherwise.
///
/// `#[inline(never)]` on `rt`'s side of it, and that is the load-bearing part:
/// the address of a thread-local is a value a compiler may cache, and a task
/// that switched threads between the cache and the use would write through
/// the wrong thread's slot. Everything this function reaches for is read
/// through a call the compiler cannot see past.
fn stack_list<T>(f: impl FnOnce(&mut Blocks) -> T) -> T {
    #[cfg(feature = "net")]
    if let Some(mine) = crate::rt::running_task_blocks() {
        // SAFETY: `running_task_blocks` answers the list of the task running
        // on *this* thread, and a task runs on one thread at a time, so this
        // is the only live reference to it.
        return f(unsafe { &mut *mine });
    }
    STACKS.with(|s| f(&mut s.borrow_mut()))
}

/// The over-long reservation [`map_stack`] asks the kernel for: the stack, the
/// guard, and one alignment of slack to be trimmed off the ends.
const BURI_RT_STACK_RESERVE: usize = BURI_RT_STACK_BYTES + BURI_RT_STACK_ALIGN;

/// Where the kept block sits inside a [`BURI_RT_STACK_RESERVE`] mapping that
/// began at `raw`, and how many bytes are left over below and above it.
///
/// Answers `(base, head, tail)`, where `base` is 16 KiB aligned, the
/// `BURI_RT_STACK_BYTES` from `base` are the block, and `head + tail` is the
/// whole alignment of slack — the reservation asks for one and keeps none of
/// it, so what it hands back to the kernel is exactly what it asked extra for.
///
/// Split out of [`map_stack`] because it is the half that can be *checked*.
/// `mmap` answers a page boundary and a page is 16 KiB on arm64 macOS, so on
/// that host every `raw` is already aligned and the interesting branch never
/// runs — a test that only allocated stacks there would agree just as happily
/// with code that did no trimming at all. Odd bases here run it on purpose.
fn stack_trim(raw: usize) -> (usize, usize, usize) {
    let base = raw.next_multiple_of(BURI_RT_STACK_ALIGN);
    let head = base - raw;
    (base, head, BURI_RT_STACK_ALIGN - head)
}

/// Maps one 64 MiB stack with its own 1 MiB `PROT_NONE` guard on top, at a
/// 16 KiB boundary whatever page size the host has.
///
/// Zero-filled by the kernel and never faulted in until a frame lands on a
/// page, so the cost of a thread that enters Buri code once and returns is
/// four system calls and the pages it actually used. Four rather than two
/// because a bare `BURI_RT_STACK_BYTES` request answers only *page* aligned,
/// which is the 16 KiB this block needs on arm64 macOS and a one-in-four coin
/// flip on x86-64 Linux. So the request is [`BURI_RT_STACK_RESERVE`] — one
/// alignment long — and the misaligned head and the remainder above the block
/// go straight back, leaving exactly the reservation on a boundary.
fn map_stack() -> *mut u8 {
    // A block the pool is holding is one that has already been mapped, given
    // its guard, and decommitted, so taking it is a lock and a pop against two
    // system calls.
    if let Some(p) = pool().pop() {
        return p as *mut u8;
    }
    // SAFETY: a fresh anonymous private mapping; no fd, no fixed address.
    let raw = unsafe {
        mmap(
            core::ptr::null_mut(),
            BURI_RT_STACK_RESERVE,
            PROT_READ | PROT_WRITE,
            MAP_PRIVATE | MAP_ANON,
            -1,
            0,
        )
    };
    if raw.is_null() || raw as usize == MAP_FAILED {
        buri_rt_abort_oom(BURI_RT_STACK_RESERVE as u64);
    }
    let (base, head, tail) = stack_trim(raw as usize);
    // SAFETY: both ranges are ends of the mapping just made, which nothing has
    // been handed a pointer into yet. Both start on a page — `raw` does
    // because `mmap` answered it, and `base + BURI_RT_STACK_BYTES` does
    // because both terms are multiples of 16 KiB, which is a whole number of
    // pages on every host this runtime is built for. `munmap` rounds a length
    // up to a page and unmapping what is already unmapped is not an error, so
    // a page the reservation shares with nothing is the worst either call can
    // reach. A zero-length range is skipped rather than passed: `munmap`
    // refuses one, and on a 16 KiB-page host the head is always empty.
    let freed = unsafe {
        let a = if head == 0 { 0 } else { munmap(raw, head) };
        let b = if tail == 0 {
            0
        } else {
            munmap((base + BURI_RT_STACK_BYTES) as *mut core::ffi::c_void, tail)
        };
        a | b
    };
    assert!(
        freed == 0,
        "a thread stack's alignment slack could not be given back"
    );
    let p = base as *mut core::ffi::c_void;
    // Now an invariant rather than a hope. The frame offsets this block is
    // addressed with were computed against `STACK_ALIGN` and the guard below
    // has to start on a page; both are the same question and the trim above is
    // the answer, so this is what says the trim worked.
    assert!(
        (p as usize).is_multiple_of(BURI_RT_STACK_ALIGN),
        "mmap answered a block that is not 16 KiB aligned"
    );
    // SAFETY: `p` names `BURI_RT_STACK_BYTES` of this process's own mapping and
    // the guard is the top `BURI_RT_STACK_GUARD` of it, which is a whole
    // number of pages at a page boundary.
    let rc = unsafe {
        mprotect(
            p.wrapping_add(BURI_RT_STACK_USABLE).cast(),
            BURI_RT_STACK_GUARD,
            PROT_NONE,
        )
    };
    assert!(rc == 0, "a thread stack could not be given its guard");
    crate::overflow::guarded(p as usize + BURI_RT_STACK_USABLE);
    let base: *mut u8 = p.cast();
    // SAFETY: `base + WARM` is inside the usable range and 8-byte aligned.
    unsafe { arm_watermark(base) };
    base
}

/// Writes [`BURI_RT_STACK_WATERMARK`] at `base + BURI_RT_STACK_WARM`, which
/// costs the one page it lands on and is what makes the next release's
/// question answerable without a system call.
///
/// # Safety
/// `base` names a live thread stack block.
unsafe fn arm_watermark(base: *mut u8) {
    // SAFETY: the caller promises a live block, and `BURI_RT_STACK_WARM` is a
    // multiple of the page size and therefore of eight.
    unsafe {
        base.add(BURI_RT_STACK_WARM)
            .cast::<u64>()
            .write(BURI_RT_STACK_WATERMARK)
    }
}

/// Whether the entry that just finished left the watermark alone — that is,
/// whether it stayed inside the retained prefix.
///
/// # Safety
/// `base` names a live thread stack block.
unsafe fn watermark_intact(base: *mut u8) -> bool {
    // SAFETY: as in `arm_watermark`.
    unsafe { base.add(BURI_RT_STACK_WARM).cast::<u64>().read() == BURI_RT_STACK_WATERMARK }
}

/// **The running task's Buri data stack**: the base a generated entry thunk
/// puts in `x0` (`rdi` on x86-64) before it calls into frame-threaded code.
///
/// The block is the caller's alone and carries its own `PROT_NONE` guard, so a
/// runaway recursion on a thread faults at *its* boundary rather than walking
/// into whatever the linker placed after the process's static block.
///
/// **Whose block it is changed in B9** and the entry point did not, which is
/// what "behind the same ABI" means for this pair. B7 answered *this thread's*
/// free list; a parked task now outlives the thread that started it, so the
/// answer is *this task's* list where a task is running and this thread's
/// where none is. [`stack_list`] is the whole of the difference.
///
/// Answers a block that is **not** in use by any other entry on the same list
/// — nested entries get different blocks — and it is the caller's business to
/// hand the same pointer back to [`buri_rt_stack_release`]. A caller that
/// enters Buri code repeatedly pays the mapping once: the block goes back on
/// the list rather than to the kernel.
///
/// `main` never calls this. The process's own thread keeps the `__bss` block
/// `backend/stencil/asm.rs` emits, which is why a program that never starts a
/// second thread makes no system call it did not make before.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_stack_acquire() -> *mut u8 {
    stack_list(Blocks::acquire)
}

/// [`buri_rt_stack_acquire`] for a step's entry thunk: a Buri data stack for
/// the running task, or null when no task is running.
///
/// A task runs beside other tasks and may park, so a step on one can't use
/// the frame its call site set aside. Outside a task the steps run one at a
/// time on the caller's thread, and that frame is still the right one. The
/// thunk hands the answer to [`buri_rt_step_stack_release`].
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_step_stack_acquire() -> *mut u8 {
    #[cfg(feature = "net")]
    if crate::rt::running_task_blocks().is_some() {
        let spare = STEP_SPARE.with(|s| s.replace(core::ptr::null_mut()));
        return if spare.is_null() { map_stack() } else { spare };
    }
    core::ptr::null_mut()
}

/// Give back a stack [`buri_rt_step_stack_acquire`] answered, null included.
///
/// The block becomes this thread's spare, for the next step here, and the
/// spare it replaces goes to the pool. A fan-out of short steps then takes
/// neither the pool's lock nor a mapping per step: through the pool,
/// `f_wlong`'s 1.8 M steps cost five times the cycles of the release build.
/// The block may have come from another thread, if the task parked and moved;
/// it's empty now, so any thread may keep it.
///
/// A block an entry went deep in is decommitted first, and so is every
/// [`STACK_DECOMMIT_EVERY`]th, for an entry that wrote past the retained
/// prefix without touching the watermark.
///
/// # Safety
/// `base` is null or came from [`buri_rt_step_stack_acquire`], and nothing is
/// inside it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_step_stack_release(base: *mut u8) {
    if base.is_null() {
        return;
    }
    let floor = STEP_RELEASES.with(|n| {
        let next = n.get().wrapping_add(1);
        n.set(next);
        next % STACK_DECOMMIT_EVERY == 0
    });
    // SAFETY: the caller's promise: a live block nothing is inside.
    let deep = !unsafe { watermark_intact(base) };
    if (deep || floor) && !decommit_stack(base) {
        // Retired by `decommit_stack` itself, which unmapped it.
        return;
    }
    let old = STEP_SPARE.with(|s| s.replace(base));
    if !old.is_null() {
        // SAFETY: a spare is a block nothing is inside, on no list.
        unsafe { retire_stack(old) };
    }
}

thread_local! {
    /// The Buri data stack the last step on this thread gave back
    /// ([`buri_rt_step_stack_release`]), or null.
    static STEP_SPARE: std::cell::Cell<*mut u8> = const { std::cell::Cell::new(core::ptr::null_mut()) };
    /// Step stacks given back on this thread, for the decommit floor.
    static STEP_RELEASES: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// **Gives an idle thread stack's pages back to the kernel** and the block
/// back to this thread's free list.
///
/// A released block is *fully empty* by construction — no entry thunk is inside
/// it, and nothing above the base is live — so this is the moment the chunk
/// lifecycle has to answer for. Everything above [`BURI_RT_STACK_WARM`] is
/// decommitted; the retained prefix, the mapping and its `PROT_NONE` guard all
/// survive.
///
/// **Three clauses decide whether this release is one that decommits**, and
/// between them they are the hysteresis the row asks for:
///
/// 1. the entry went past [`BURI_RT_STACK_WARM`], which
///    [`BURI_RT_STACK_WATERMARK`] answers with a load rather than a system
///    call — so an entry that stayed shallow costs 6 ns and not 391;
/// 2. this is not the thread's *retained* block. The first idle block is the
///    one the next entry gets handed; anything past it belongs to a nested
///    entry and is not worth keeping warm;
/// 3. [`STACK_DECOMMIT_EVERY`] releases have gone by, which is the floor under
///    clause 1's failure mode.
///
/// The address space is **not** unmapped: the list is reused, so giving back
/// the reservation would cost an `mmap` and an `mprotect` per entry to buy
/// nothing — the reservation is free, and it is the *resident pages* that are
/// not. The mapping goes away when [`POOL`] is full, which since B9 is where a
/// block that outlives its list ends up.
///
/// A null pointer is ignored rather than aborting, for the reason
/// [`buri_rt_decref`]'s null check gives: a released nothing is a caller that
/// never acquired, which is a no-op and not a corruption.
///
/// # Safety
/// `base` is null, or a block from [`buri_rt_stack_acquire`] taken by **this
/// task, or by this thread while no task is running** — whichever
/// [`stack_list`] answered then must be the one it answers now, which is what
/// an entry thunk's acquire/release bracket guarantees — and that no entry
/// thunk is still inside. It became an `unsafe fn` in G6
/// and the reason is the watermark: this function now *reads* the block it is
/// handed, where before it only filed the pointer away, so a pointer that
/// names something else is a read of something else.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_stack_release(base: *mut u8) {
    if base.is_null() {
        return;
    }
    // SAFETY: the caller's promise, forwarded to the list that handed it out.
    stack_list(|blocks| unsafe { blocks.release(base) });
}

/// Hands `[base + WARM, base + USABLE)` back to the kernel, leaving the
/// mapping and the guard in place. `false` means the block was retired instead
/// and must not go back on the free list.
///
/// **Why a fixed anonymous re-map and not `madvise`.** The row says
/// "`madvise(MADV_FREE`/`DONTNEED)` or `munmap` per the allocator's chunk
/// lifecycle", and the honest answer on the two platforms this runtime
/// supports is neither of the first two. Measured on macOS 15, arm64, over a
/// 64 MiB block with 8 MiB dirtied:
///
/// | mechanism | resident afterwards | cost |
/// |---|---|---|
/// | `madvise(MADV_FREE)` | **unchanged**, 9.78 MB | 403 µs |
/// | `madvise(MADV_DONTNEED)` | **unchanged**, 9.78 MB | 111 µs |
/// | `mmap(MAP_FIXED\|MAP_ANON)` | 1.65 MB | 49 µs |
///
/// Darwin's `MADV_FREE` is an *offer*: the pages stay resident and become
/// reclaimable only under memory pressure, so a program that drains and then
/// idles never gets its RSS back — which is precisely the acceptance this
/// slice is measured against — and Darwin's `MADV_DONTNEED` does nothing at
/// all for private anonymous memory. A fixed re-map is the one operation that
/// is a *decommit* rather than a hint, and it means the same thing on Linux,
/// where `MADV_DONTNEED` would also have worked. One mechanism that is exact
/// on both beats two that are exact on one.
///
/// `munmap` is the third option the row offers and it is the wrong one here
/// for [`buri_rt_stack_release`]'s reason: it would take the guard and the
/// reservation with it, and the next entry on this thread would pay for both
/// again.
///
/// On the ping-pong path the range is already unmapped-in-fact, and the same
/// measurement puts a re-map over a clean range at **0.38 µs** — one system
/// call per *entry into Buri code*, which is a boundary a thread crosses once
/// per task and not once per call.
fn decommit_stack(base: *mut u8) -> bool {
    let tail = BURI_RT_STACK_USABLE - BURI_RT_STACK_WARM;
    // SAFETY: `[base + WARM, base + USABLE)` is inside the mapping `map_stack`
    // made, is a whole number of pages at a page boundary (both constants are
    // multiples of `BURI_RT_STACK_ALIGN`), and the block is empty — no frame
    // is live in it, so discarding its contents discards nothing.
    let p = unsafe {
        mmap(
            base.wrapping_add(BURI_RT_STACK_WARM).cast(),
            tail,
            PROT_READ | PROT_WRITE,
            MAP_PRIVATE | MAP_ANON | MAP_FIXED,
            -1,
            0,
        )
    };
    if p.is_null() || p as usize == MAP_FAILED {
        // The re-map failed, which on either platform means the range is now
        // in a state this file cannot describe. Retire the whole block rather
        // than hand a caller a stack that may be missing its middle: the next
        // `acquire` maps a fresh one, and the only cost is the reservation.
        //
        crate::overflow::unguarded(base as usize + BURI_RT_STACK_USABLE);
        // SAFETY: `base` came from `map_stack` and was trimmed to exactly
        // this length; it is on no free list, so no entry thunk is inside it.
        unsafe {
            munmap(base.cast(), BURI_RT_STACK_BYTES);
        }
        return false;
    }
    DECOMMITTED_BYTES.fetch_add(tail as u64, Ordering::Relaxed);
    // SAFETY: the mapping is intact and `base + WARM` is the first byte of the
    // range just replaced, so this both re-arms the probe and is the only page
    // of the tail the block goes back to the free list holding.
    unsafe { arm_watermark(base) };
    true
}

// ---------------------------------------------------------------------------
// The per-task machine stack
// ---------------------------------------------------------------------------
//
// The *other* stack. Everything above this line is the Buri data stack — the
// upward-growing block `middle::layout` addresses frames on. What follows is
// the ordinary downward-growing machine stack a task's own control flow lives
// on: the return-address chain, `cli/runtime`'s Rust frames, and — under the
// LLVM backend, where a Buri frame *is* a machine frame — the Buri frames too.
//
// **This closes `reports/wave6-b7b8.md` §5.2**, which recorded that a thread's
// recursion depth was two different numbers on the two backends: 64 MiB of
// acquired Buri stack under the frame-threaded backend and a 512 KiB thread
// stack under LLVM. A task's machine stack is mapped here, at
// `BURI_RT_STACK_BYTES`, so the two are one number. `THREAD_STACK_BYTES` in
// `rt.rs` still sizes each thread's own stack, and no longer bounds any Buri
// code: that stack now holds a scheduler loop and nothing else.

/// Map one task machine stack: [`BURI_RT_STACK_USABLE`] usable with a
/// [`BURI_RT_STACK_GUARD`] `PROT_NONE` guard **below** it.
///
/// Below, not above, and that is the one thing that differs from
/// [`map_stack`]: a machine stack grows *down*, so the guard goes where the
/// deepest frame would land. A runaway recursion on a task therefore faults on
/// its own guard, at its own boundary, exactly as
/// `a_runaway_recursion_on_a_thread_faults_at_its_own_guard` requires of the
/// other stack.
///
/// The alignment is [`map_stack`]'s, by the same route and for the same
/// reason: `mmap` promises a *page* boundary, which is the 16 KiB this block
/// needs on arm64 macOS and a one-in-four coin flip on x86-64 Linux. So the
/// request is [`BURI_RT_STACK_RESERVE`] and [`stack_trim`] gives the two ends
/// back, leaving exactly `BURI_RT_STACK_BYTES` on a boundary — which is what
/// the guard's `mprotect`, the release path's `munmap`, and
/// `switch::prepare`'s sixteen-byte-aligned top all read as given.
fn map_task_stack() -> *mut u8 {
    if let Some(p) = task_pool().pop() {
        return p as *mut u8;
    }
    // SAFETY: a fresh anonymous private mapping; no fd, no fixed address.
    let raw = unsafe {
        mmap(
            core::ptr::null_mut(),
            BURI_RT_STACK_RESERVE,
            task_stack_access(),
            MAP_PRIVATE | MAP_ANON,
            -1,
            0,
        )
    };
    if raw.is_null() || raw as usize == MAP_FAILED {
        buri_rt_abort_oom(BURI_RT_STACK_RESERVE as u64);
    }
    let (base, head, tail) = stack_trim(raw as usize);
    // SAFETY: `map_stack`'s argument, at the other stack. Both ranges are ends
    // of the mapping just made, which nothing has been handed a pointer into
    // yet; both start on a page; and a zero-length range is skipped rather
    // than passed, because `munmap` refuses one and on a 16 KiB-page host the
    // head is always empty.
    let freed = unsafe {
        let a = if head == 0 { 0 } else { munmap(raw, head) };
        let b = if tail == 0 {
            0
        } else {
            munmap((base + BURI_RT_STACK_BYTES) as *mut core::ffi::c_void, tail)
        };
        a | b
    };
    if freed != 0 {
        crate::abort::die(&[b"a task stack's alignment slack could not be given back"]);
    }
    let p = base as *mut u8;
    // Now an invariant rather than a hope, exactly as at the other stack.
    if !(p as usize).is_multiple_of(BURI_RT_STACK_ALIGN) {
        crate::abort::die(&[b"a task stack was not trimmed to a 16 KiB boundary"]);
    }
    // SAFETY: `p` names `BURI_RT_STACK_BYTES` of this process's own mapping
    // and the guard is the bottom `BURI_RT_STACK_GUARD` of it.
    let rc = unsafe { mprotect(p.cast(), BURI_RT_STACK_GUARD, PROT_NONE) };
    if rc != 0 {
        crate::abort::die(&[b"a task stack could not be given its guard"]);
    }
    task_stack_open(p.wrapping_add(BURI_RT_STACK_GUARD), BURI_RT_STACK_USABLE);
    // SAFETY: the mapping just made, and the word is in its usable range.
    unsafe { task_watermark(p).write(BURI_RT_STACK_WATERMARK) };
    register_task_stack(p);
    p
}

/// The word a task's machine stack is probed at: the top of the range a
/// release decommits, one word below the retained [`BURI_RT_STACK_WARM`].
/// A task whose stack grew past the retained prefix wrote over it on the way.
fn task_watermark(base: *mut u8) -> *mut u64 {
    base.wrapping_add(BURI_RT_STACK_BYTES - BURI_RT_STACK_WARM - 8)
        .cast()
}

/// Task stacks released since one was last decommitted whatever its
/// watermark said: [`STACK_DECOMMIT_EVERY`]'s floor, at this stack.
static TASK_RELEASES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// The shortest time between two of [`TASK_RELEASES`]' floor decommits.
///
/// A decommit is a `MAP_FIXED` re-map that shoots down every running
/// thread's TLB: about 15 µs and 290 K instructions in `a_tiny`, whose
/// 1.3 M tasks made 1,250 of them, 12% of its run. The floor is for a stack
/// whose watermark a frame skipped, which a hundred a second still reach.
const TASK_FLOOR_NS: i64 = 10_000_000;

/// When the last of [`TASK_RELEASES`]' floor decommits was, on
/// `buri_rt_host_clock_monotonic_nanoseconds`' clock.
static TASK_FLOOR_AT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// Whether this release is the floor's: every [`STACK_DECOMMIT_EVERY`]th, and
/// no sooner than [`TASK_FLOOR_NS`] after the last one.
fn task_floor() -> bool {
    if TASK_RELEASES.fetch_add(1, Ordering::Relaxed) % STACK_DECOMMIT_EVERY
        != STACK_DECOMMIT_EVERY - 1
    {
        return false;
    }
    floor_due(
        &TASK_FLOOR_AT,
        crate::host::buri_rt_host_clock_monotonic_nanoseconds(),
    )
}

/// Whether [`TASK_FLOOR_NS`] has passed since the floor `at` last fired,
/// moving it to `now` if so. One caller wins a race for the same moment.
fn floor_due(at: &std::sync::atomic::AtomicI64, now: i64) -> bool {
    let last = at.load(Ordering::Relaxed);
    now.saturating_sub(last) >= TASK_FLOOR_NS
        && at
            .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
}

/// Idle task machine stacks, capped the way [`POOL`] is and for the same
/// reason.
static TASK_POOL: Mutex<Vec<usize>> = Mutex::new(Vec::new());

fn task_pool() -> MutexGuard<'static, Vec<usize>> {
    match TASK_POOL.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Task machine stacks handed out and not yet given back.
static TASK_STACKS_LIVE: AtomicUsize = AtomicUsize::new(0);
/// The most [`TASK_STACKS_LIVE`] has been, over the run.
static TASK_STACKS_PEAK: AtomicUsize = AtomicUsize::new(0);

/// Whether the pool could take back `n` more task stacks, out beside those out
/// now, so mapping them ahead of their first turn unmaps none later.
pub(crate) fn task_pool_takes_back(n: usize) -> bool {
    TASK_STACKS_LIVE.load(Ordering::Relaxed) + n <= STACK_POOL_MAX
}

/// The most task machine stacks this run has had out at once.
///
/// A probe: `cli/tests/native/fan_out.rs` links a destructor that prints it,
/// so a test can say a wide fan-out maps stacks for the steps that run rather
/// than for every step it queues.
#[unsafe(no_mangle)]
pub extern "C" fn buri_rt_task_stacks_peak() -> u64 {
    TASK_STACKS_PEAK.load(Ordering::Relaxed) as u64
}

/// The bytes left unused at the top of a task stack: 512.
///
/// Valgrind's arm64 unwinder reports any frame within 512 bytes of its
/// stack's top on its own, without its callers. A task's first frames would
/// sit there, so a race in one of them would name no caller.
pub(crate) const BURI_RT_STACK_UNWIND_ROOM: usize = 512;

/// Where a task stack mapped at `base` starts: [`BURI_RT_STACK_UNWIND_ROOM`]
/// below its high end, which keeps it sixteen-byte aligned.
fn task_stack_start(base: *mut u8) -> *mut u8 {
    base.wrapping_add(BURI_RT_STACK_BYTES - BURI_RT_STACK_UNWIND_ROOM)
}

/// A machine stack for a task, and the address its frames start at, near the
/// high end, since the stack grows down.
///
/// The pair `(base, top)`: `base` is what [`buri_rt_task_stack_release`] takes
/// back, and `top` is what `switch::prepare` builds a frame at.
pub(crate) fn buri_rt_task_stack_acquire() -> (*mut u8, *mut u8) {
    let live = TASK_STACKS_LIVE.fetch_add(1, Ordering::Relaxed) + 1;
    TASK_STACKS_PEAK.fetch_max(live, Ordering::Relaxed);
    let base = map_task_stack();
    (base, task_stack_start(base))
}

/// Run `program` on a machine stack of its own, [`BURI_RT_STACK_USABLE`] deep,
/// and answer what it answered: the release backend's `main` calls this right
/// after `buri_rt_argv_init` (`cli/runtime/lib.rs` §6).
///
/// **So `main` recurses as deep as everything else.** The development backend
/// runs `main`'s frames on its 64 MiB static block, and a task's frames are on
/// a [`map_task_stack`] mapping under either backend. Under the release
/// backend a Buri frame is a machine frame, and `main`'s were on the process's
/// own stack: 8 MiB on both platforms. A recursion the debug build answered
/// then ran out of stack once built for release, on `main` only.
///
/// The process's stack can't be the fix: macOS sizes it at link time, Linux
/// grows it to a limit the user's shell sets, and under Valgrind it is
/// Valgrind's. So `main` moves, onto a task stack it never gives back, as the
/// process never gives back its own. The stack isn't counted in
/// [`buri_rt_task_stacks_peak`]: it belongs to no task.
///
/// The old stack pointer is the one word under the new stack's top, and the
/// frame pointer is left alone, so a debugger walks from `program`'s frames
/// back onto the process's stack.
///
/// # Safety
/// `program` is safe to call with no arguments.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_main_on_stack(program: extern "C" fn() -> i32) -> i32 {
    let base = map_task_stack();
    let top = task_stack_start(base);
    let answer: u64;
    // SAFETY: `top` is the sixteen-byte-aligned start of a mapping nothing
    // else runs on, with its guard at the low end. The old stack pointer is
    // saved on the new stack and restored from it, so the block leaves `sp` as
    // it found it, and `clobber_abi` names every register the call may change.
    #[cfg(target_arch = "aarch64")]
    unsafe {
        core::arch::asm!(
            "mov x9, sp",
            "sub sp, x10, #16",
            "str x9, [sp]",
            "blr x11",
            "ldr x9, [sp]",
            "mov sp, x9",
            in("x10") top,
            in("x11") main_on_task_stack as extern "C" fn(_, _) -> i32,
            inlateout("x0") program => answer,
            in("x1") base,
            clobber_abi("C"),
        );
    }
    // SAFETY: as above. `rsp` is sixteen-byte aligned at the `call`, as the
    // ABI asks.
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::asm!(
            "mov rax, rsp",
            "lea rsp, [r10 - 16]",
            "mov [rsp], rax",
            "call r11",
            "mov rsp, [rsp]",
            in("r10") top,
            in("r11") main_on_task_stack as extern "C" fn(_, _) -> i32,
            in("rdi") program,
            in("rsi") base,
            lateout("rax") answer,
            clobber_abi("C"),
        );
    }
    // The low half: `int` is answered in `w0`/`eax`.
    answer as u32 as i32
}

/// [`buri_rt_main_on_stack`]'s `program`, run on the task stack at `base`
/// with this thread's walks moved onto it.
///
/// The walks move here, on the task stack, so `buri_rt_main_on_stack` calls
/// nothing once back on the process's stack. Valgrind reads the move back and
/// a call's first push, translated together, as one switch of stacks, and
/// leaves the pushed words unaddressable.
extern "C" fn main_on_task_stack(program: extern "C" fn() -> i32, base: *mut u8) -> i32 {
    let walks = walks_enter_task_stack(base);
    let answer = program();
    MAIN_RETURNED.store(true, Ordering::Relaxed);
    walks_leave(walks);
    answer
}

/// Give a finished task's machine stack back, decommitted.
///
/// Called from the **thread's** stack and never from the task's own, which is
/// the whole of why the thread loop reaps a finished task rather than the task
/// reaping itself: a stack cannot free the ground it is standing on.
///
/// The retained prefix is [`BURI_RT_STACK_WARM`] at the **top** — a task that
/// stays shallow touches the top and nothing else, so what this releases is
/// never what the next task refaults, which is G6's argument at the other
/// stack's other end.
///
/// # Safety
/// `base` came from [`buri_rt_task_stack_acquire`] and no thread is running on
/// it.
pub(crate) unsafe fn buri_rt_task_stack_release(base: *mut u8) {
    if base.is_null() {
        return;
    }
    TASK_STACKS_LIVE.fetch_sub(1, Ordering::Relaxed);
    let low = base.wrapping_add(BURI_RT_STACK_GUARD);
    let len = BURI_RT_STACK_USABLE - BURI_RT_STACK_WARM;
    // The watermark is below where the task's stack pointer was, which
    // memcheck counts as gone.
    if valgrind::memcheck() {
        valgrind::make_defined(task_watermark(base).cast(), 8);
    }
    // A task that stayed inside the retained prefix left nothing below it to
    // give back, and the re-map is a system call per task: most of what a
    // short step cost. The data stack asks its watermark the same question.
    //
    // SAFETY: the word is in the mapping's usable range, and nothing runs on it.
    let shallow = unsafe { task_watermark(base).read() } == BURI_RT_STACK_WATERMARK;
    if shallow && !task_floor() {
        task_pool_keep(base);
        return;
    }
    // SAFETY: `[base + GUARD, base + BYTES - WARM)` is inside the mapping
    // `map_task_stack` made, is a whole number of pages at a page boundary,
    // and nothing is running on it.
    let p = unsafe {
        mmap(
            low.cast(),
            len,
            task_stack_access(),
            MAP_PRIVATE | MAP_ANON | MAP_FIXED,
            -1,
            0,
        )
    };
    if p.is_null() || p as usize == MAP_FAILED {
        // `decommit_stack`'s reasoning, at the other stack: a range this file
        // can no longer describe is retired whole rather than handed on.
        //
        // SAFETY: `base` came from `map_task_stack`, trimmed to exactly this
        // length.
        unsafe {
            unmap_task_stack(base);
        }
        return;
    }
    task_stack_open(low, len);
    DECOMMITTED_BYTES.fetch_add(len as u64, Ordering::Relaxed);
    // SAFETY: the range was just re-mapped, so the word is zero and writable.
    unsafe { task_watermark(base).write(BURI_RT_STACK_WATERMARK) };
    task_pool_keep(base);
}

/// The access a task stack is mapped with: read and write, or none under
/// helgrind until [`task_stack_open`] gives it them.
///
/// Helgrind paints a readable or writable mapping as new memory, byte by byte
/// (`evh__new_mem_w_perms`), and keeps about 7 KB of shadow for each 8 KiB it
/// paints. So each 65 MiB stack cost 53 MB whether a frame touched it or not,
/// and a server's 256 parked workers ran a 14 GiB machine out of memory. An
/// `mprotect` that gives access paints nothing (`evh__set_perms`), and
/// helgrind paints each frame as the stack pointer moves down onto it, so a
/// frame is checked as before. Only the words written from outside the stack,
/// `switch::prepare`'s first frame and the watermark, go unchecked.
///
/// The machine stack only: the data stack grows up, so no frame on it is
/// painted that way, and it keeps a mapping helgrind paints.
fn task_stack_access() -> i32 {
    if valgrind::helgrind() {
        PROT_NONE
    } else {
        PROT_READ | PROT_WRITE
    }
}

/// Gives `[low, low + len)` of a task stack [`task_stack_access`] mapped
/// without access read and write.
fn task_stack_open(low: *mut u8, len: usize) {
    if !valgrind::helgrind() {
        return;
    }
    // SAFETY: the caller names a whole number of pages of a task stack's own
    // mapping, at a page boundary, that nothing runs on yet.
    let rc = unsafe { mprotect(low.cast(), len, PROT_READ | PROT_WRITE) };
    assert!(rc == 0, "a task stack could not be opened");
}

/// Put a released task stack in [`TASK_POOL`], or give it back where the pool
/// is full.
fn task_pool_keep(base: *mut u8) {
    let mut pool = task_pool();
    if pool.len() < STACK_POOL_MAX {
        pool.push(base as usize);
        return;
    }
    drop(pool);
    // SAFETY: `base` came from `map_task_stack`, trimmed to exactly this
    // length; the pool is full and this block is on no list.
    unsafe {
        unmap_task_stack(base);
    }
}

/// The task stacks the tool was told about, as `(base, id)`. Empty elsewhere.
static TASK_STACK_IDS: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

/// Tells the tool the usable range of a task stack just mapped is a stack, so
/// a switch onto it isn't read as a wild move of the stack pointer.
fn register_task_stack(base: *mut u8) {
    if !valgrind::registers_stacks() {
        return;
    }
    let low = base.wrapping_add(BURI_RT_STACK_GUARD);
    let id = valgrind::stack_register(low, base.wrapping_add(BURI_RT_STACK_BYTES));
    match TASK_STACK_IDS.lock() {
        Ok(mut ids) => ids.push((base as usize, id)),
        Err(poisoned) => poisoned.into_inner().push((base as usize, id)),
    }
}

/// Unmaps a task stack, and tells the tool it is no longer one.
///
/// # Safety
/// `base` came from [`map_task_stack`], and nothing runs on it.
unsafe fn unmap_task_stack(base: *mut u8) {
    if valgrind::registers_stacks() {
        let mut ids = match TASK_STACK_IDS.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(at) = ids.iter().position(|&(b, _)| b == base as usize) {
            valgrind::stack_deregister(ids.swap_remove(at).1);
        }
    }
    // SAFETY: the caller's promise; the mapping is exactly this length.
    unsafe { munmap(base.cast(), BURI_RT_STACK_BYTES) };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **A thread keeps the large blocks it frees and hands them back**, so a
    /// loop that makes and drops two big lists a turn asks the system
    /// allocator for none after the first.
    #[test]
    fn a_thread_reuses_the_large_blocks_it_freed() {
        if heap_check().quarantines() {
            return;
        }
        std::thread::spawn(|| {
            const PAYLOAD: u64 = 288_000;
            let first = [buri_rt_alloc(PAYLOAD), buri_rt_alloc(PAYLOAD)];
            for p in first {
                // SAFETY: a live block nothing else holds.
                unsafe { buri_rt_free(p) };
            }
            let second = [buri_rt_alloc(PAYLOAD), buri_rt_alloc(PAYLOAD)];
            for p in second {
                assert!(
                    first.contains(&p),
                    "a large block wasn't reused: {first:?} then {second:?}"
                );
            }
            for p in second {
                // SAFETY: as above.
                unsafe { buri_rt_free(p) };
            }
        })
        .join()
        .unwrap();
    }

    /// **The two stack constants are the ones `backend/stencil/asm.rs` emits
    /// against.**
    ///
    /// They live in two crates because the compiler does not link the runtime,
    /// so nothing but a pair of tests naming the same numbers keeps them equal.
    /// The compiler's half is `asm::tests::the_thread_stack_is_the_size_the_
    /// runtime_maps`.
    #[test]
    fn a_thread_stack_is_the_size_the_static_block_is() {
        assert_eq!(BURI_RT_STACK_USABLE, 64 * 1024 * 1024);
        assert_eq!(BURI_RT_STACK_GUARD, 1024 * 1024);
        assert_eq!(BURI_RT_STACK_BYTES, 65 * 1024 * 1024);
        assert_eq!(BURI_RT_STACK_ALIGN, 16 * 1024);
        // The guard has to start on a page and be a whole number of them, at
        // the widest page any supported target has.
        assert!(BURI_RT_STACK_USABLE.is_multiple_of(BURI_RT_STACK_ALIGN));
        assert!(BURI_RT_STACK_GUARD.is_multiple_of(BURI_RT_STACK_ALIGN));
        // G6: the retained prefix is where a decommit starts, so it has to be
        // a page boundary too, and it has to leave something to give back.
        assert!(BURI_RT_STACK_WARM.is_multiple_of(BURI_RT_STACK_ALIGN));
        const { assert!(BURI_RT_STACK_WARM < BURI_RT_STACK_USABLE) };
    }

    /// **A thread's stack is writable to its last usable byte, aligned, and
    /// reused.**
    ///
    /// The write at `USABLE - 1` is the assertion that matters: it is the
    /// address one below the guard, so a block whose guard had been installed
    /// a page low would fault here instead of answering.
    #[cfg(not(miri))]
    #[test]
    fn a_thread_stack_is_writable_up_to_its_guard_and_comes_back() {
        let a = buri_rt_stack_acquire();
        assert!(!a.is_null());
        assert!(
            (a as usize).is_multiple_of(BURI_RT_STACK_ALIGN),
            "not 16 KiB aligned"
        );
        // SAFETY: `a` names `BURI_RT_STACK_USABLE` writable bytes.
        unsafe {
            a.write(0xab);
            a.add(BURI_RT_STACK_USABLE - 1).write(0xcd);
            assert_eq!(a.read(), 0xab);
            assert_eq!(a.add(BURI_RT_STACK_USABLE - 1).read(), 0xcd);
        }
        // SAFETY: a block this test acquired on this thread and is not inside.
        unsafe { buri_rt_stack_release(a) };
        // The *mapping* is kept — only the pages above the warm prefix go back
        // (G6) — so the next acquire on this thread is the same block at the
        // same address, and it is still writable to its last usable byte.
        let b = buri_rt_stack_acquire();
        assert_eq!(a, b, "a released block was not reused");
        // SAFETY: a block this test acquired on this thread and is not inside.
        unsafe { buri_rt_stack_release(b) };
    }

    /// **Nested entries get different blocks.**
    ///
    /// The case a single per-thread pointer would get wrong: an entry thunk
    /// inside another one would be handed the outer entry's base and would
    /// write its frames over the outer frames' live locals.
    #[cfg(not(miri))]
    #[test]
    fn a_nested_acquire_is_a_different_block() {
        let outer = buri_rt_stack_acquire();
        let inner = buri_rt_stack_acquire();
        assert_ne!(
            outer, inner,
            "a nested entry was handed the outer entry's stack"
        );
        // Neither overlaps the other, which is the property the frames rest on.
        let (lo, hi) = if outer < inner {
            (outer, inner)
        } else {
            (inner, outer)
        };
        assert!(
            (hi as usize) - (lo as usize) >= BURI_RT_STACK_BYTES,
            "two live thread stacks overlap"
        );
        // SAFETY: a block this test acquired on this thread and is not inside.
        unsafe { buri_rt_stack_release(inner) };
        // SAFETY: a block this test acquired on this thread and is not inside.
        unsafe { buri_rt_stack_release(outer) };
    }

    /// **Two threads get two stacks**, which is the whole reason this exists.
    #[cfg(not(miri))]
    #[test]
    fn two_threads_do_not_share_a_stack() {
        let mine = buri_rt_stack_acquire();
        let theirs = std::thread::spawn(|| {
            let p = buri_rt_stack_acquire();
            // SAFETY: a block this test acquired on this thread and is not inside.
            unsafe { buri_rt_stack_release(p) };
            p as usize
        })
        .join()
        .expect("the second thread panicked");
        assert_ne!(mine as usize, theirs, "two threads were handed one stack");
        // SAFETY: a block this test acquired on this thread and is not inside.
        unsafe { buri_rt_stack_release(mine) };
    }

    /// **Releasing nothing is nothing**, for `buri_rt_decref`'s reason.
    #[test]
    fn releasing_a_null_stack_is_a_no_op() {
        // SAFETY: a block this test acquired on this thread and is not inside.
        unsafe { buri_rt_stack_release(core::ptr::null_mut()) };
    }

    /// **The trim aligns any base the kernel could answer and keeps exactly
    /// the reservation.**
    ///
    /// The deterministic half of the alignment guarantee, and the reason
    /// `stack_trim` is a function at all: `map_stack` sees only the host's
    /// page size, so on arm64 macOS every base it is handed is 16 KiB aligned
    /// already and the branch that does the work never runs. These bases are
    /// the ones a 4 KiB-page kernel answers — the case that turned `assert!`
    /// into a failing test on x86-64 Linux — plus a base of one byte, which no
    /// kernel answers and which nothing in the arithmetic may care about.
    #[test]
    fn the_trim_aligns_any_base_and_keeps_the_whole_reservation() {
        const K: usize = 1024;
        for raw in [
            0x1_0000_0000,
            0x1_0000_0000 + 4 * K,
            0x1_0000_0000 + 8 * K,
            0x1_0000_0000 + 12 * K,
            0x1_0000_0000 + BURI_RT_STACK_ALIGN,
            0x7f88_c000_0000 + 4 * K,
            1,
        ] {
            let (base, head, tail) = stack_trim(raw);
            assert!(
                base.is_multiple_of(BURI_RT_STACK_ALIGN),
                "the trim left base {base:#x} unaligned"
            );
            assert_eq!(head, base - raw, "the head is the distance up to the base");
            // Every byte of the slack is given back and none of the block is:
            // the two ends and the block are the whole reservation, and the
            // block sits between them.
            assert_eq!(
                head + BURI_RT_STACK_BYTES + tail,
                BURI_RT_STACK_RESERVE,
                "the trim kept slack or gave away the block"
            );
            assert_eq!(raw + head, base);
            assert_eq!(
                base + BURI_RT_STACK_BYTES + tail,
                raw + BURI_RT_STACK_RESERVE
            );
        }
    }

    /// **Every block a thread is handed is aligned, however many are live.**
    ///
    /// The other half, and the one that reads the real kernel's answer: four
    /// nested acquires are four separate mappings, so on a 4 KiB-page host
    /// this is four independent draws against an alignment that used to be
    /// luck. Each is written at its last usable byte too, because a block
    /// whose guard moved with the base would fault there rather than answer.
    #[cfg(not(miri))]
    #[test]
    fn every_live_thread_stack_is_aligned() {
        let blocks: Vec<*mut u8> = (0..4).map(|_| buri_rt_stack_acquire()).collect();
        for &b in &blocks {
            assert!(
                (b as usize).is_multiple_of(BURI_RT_STACK_ALIGN),
                "a thread was handed a block at {b:p}, which is not 16 KiB aligned"
            );
            // SAFETY: `b` names `BURI_RT_STACK_USABLE` writable bytes, and the
            // guard begins at the byte after this one.
            unsafe {
                b.add(BURI_RT_STACK_USABLE - 1).write(0xcd);
                assert_eq!(b.add(BURI_RT_STACK_USABLE - 1).read(), 0xcd);
            }
        }
        for b in blocks {
            // SAFETY: a live block from `acquire` above, and nothing is inside
            // it. B9 made this arm `unsafe`; the promise is the same one.
            unsafe { buri_rt_stack_release(b) };
        }
    }

    /// **Every machine stack a task is handed is aligned too.**
    ///
    /// B9's `map_task_stack` is a second `mmap` of the same block size, so it
    /// is a second place the kernel's page boundary is not the 16 KiB boundary
    /// this runtime needs. Four live at once, for four independent draws on a
    /// 4 KiB-page host, and each is written at both ends of its usable range —
    /// the byte just above the guard and the last byte below the top — because
    /// a base that moved without its guard moving would fault at one of them
    /// rather than answer.
    #[cfg(not(miri))]
    #[test]
    fn every_live_task_stack_is_aligned() {
        let stacks: Vec<(*mut u8, *mut u8)> =
            (0..4).map(|_| buri_rt_task_stack_acquire()).collect();
        for &(base, top) in &stacks {
            assert!(
                (base as usize).is_multiple_of(BURI_RT_STACK_ALIGN),
                "a task was handed a stack at {base:p}, which is not 16 KiB aligned"
            );
            assert_eq!(
                top as usize - base as usize,
                BURI_RT_STACK_BYTES - BURI_RT_STACK_UNWIND_ROOM
            );
            // SAFETY: `[base + GUARD, top)` is the usable range the mapping
            // left readable and writable; the guard is below it and untouched.
            unsafe {
                let low = base.add(BURI_RT_STACK_GUARD);
                low.write(0x5a);
                top.sub(1).write(0xa5);
                assert_eq!(low.read(), 0x5a);
                assert_eq!(top.sub(1).read(), 0xa5);
            }
        }
        for (base, _) in stacks {
            // SAFETY: nothing is running on it.
            unsafe { buri_rt_task_stack_release(base) };
        }
    }

    /// **A task stack that grew past its retained prefix is decommitted on
    /// release, and a shallow one is on a floor.** The watermark spares the
    /// system call for a step that stayed shallow; these are the two cases it
    /// must not spare. The floor's 10 ms is
    /// `the_task_floor_fires_once_per_ten_milliseconds`.
    #[cfg(not(miri))]
    #[test]
    fn a_task_stack_decommits_when_deep_and_on_a_floor() {
        let decommitted = || heap_stats().decommitted_bytes;
        let tail = (BURI_RT_STACK_USABLE - BURI_RT_STACK_WARM) as u64;

        let before = decommitted();
        let (base, _) = buri_rt_task_stack_acquire();
        // SAFETY: the 64 bytes just below the retained prefix, which is at the
        // mapping's high end, in the usable range, on a stack nothing runs on.
        // A deep task's frames write through them on the way down.
        unsafe {
            base.add(BURI_RT_STACK_BYTES - BURI_RT_STACK_WARM - 64)
                .write_bytes(7, 64)
        };
        // SAFETY: nothing is running on it.
        unsafe { buri_rt_task_stack_release(base) };
        assert!(
            decommitted() >= before + tail,
            "a deep task stack was kept dirty"
        );

        // The floor's last firing put well over 10 ms back, so the next
        // 1,024th release is the floor's, whoever else releases meanwhile.
        let before = decommitted();
        TASK_FLOOR_AT.store(i64::MIN / 2, Ordering::Relaxed);
        for _ in 0..=STACK_DECOMMIT_EVERY {
            let (base, top) = buri_rt_task_stack_acquire();
            // SAFETY: the top byte, inside the retained prefix.
            unsafe { top.sub(1).write(1) };
            // SAFETY: nothing is running on it.
            unsafe { buri_rt_task_stack_release(base) };
        }
        assert!(
            decommitted() >= before + tail,
            "{STACK_DECOMMIT_EVERY} shallow releases decommitted nothing"
        );
    }

    /// **The task floor fires once per 10 ms**, however often its count comes
    /// round: each firing is a re-map that shoots down every thread's TLB.
    #[cfg(not(miri))]
    #[test]
    fn the_task_floor_fires_once_per_ten_milliseconds() {
        let at = std::sync::atomic::AtomicI64::new(0);
        let ms = 1_000_000;
        assert!(
            !floor_due(&at, 5 * ms),
            "the floor fired 5 ms after the last"
        );
        assert!(floor_due(&at, 10 * ms), "the floor waited past 10 ms");
        assert!(
            !floor_due(&at, 19 * ms),
            "the floor fired 9 ms after the last"
        );
        assert!(floor_due(&at, 31 * ms), "the floor waited past 21 ms");
        assert_eq!(at.load(Ordering::Relaxed), 31 * ms);
    }

    /// The reserved bit is bit 63, the mask is its complement, and neither
    /// touches a capacity a block can have.
    #[test]
    fn the_shared_bit_is_the_top_bit_of_the_capacity() {
        assert_eq!(BURI_RT_CAP_SHARED, 1 << 63);
        assert_eq!(BURI_RT_CAP_ARENA, 1 << 62);
        assert_eq!(BURI_RT_CAP_SETTLED, 1 << 61);
        assert_eq!(BURI_RT_CAP_MASK, u64::MAX >> 3);
        assert_eq!(BURI_RT_CAP_SHARED & BURI_RT_CAP_MASK, 0);
        assert_eq!(BURI_RT_CAP_ARENA & BURI_RT_CAP_MASK, 0);
        assert_eq!(BURI_RT_CAP_SETTLED & BURI_RT_CAP_MASK, 0);
        assert_eq!(BURI_RT_CAP_SHARED & BURI_RT_CAP_ARENA, 0);
        assert_eq!(BURI_RT_CAP_FLAGS, BURI_RT_CAP_SHARED | BURI_RT_CAP_ARENA);
    }

    /// A real block's capacity round-trips through the header at the three
    /// boundaries — empty, the largest capacity the low 63 bits can spell, and
    /// that capacity with the reserved bit forced on — and the readers answer
    /// the byte count in every case.
    ///
    /// The largest capacity is written into the header directly rather than
    /// allocated: the point of the test is the *encoding*, and asking `malloc`
    /// for 2^63 - 1 bytes is a different question.
    #[test]
    fn a_masked_capacity_round_trips_at_the_boundaries() {
        for cap in [0u64, 1, BURI_RT_GROWTH_FLOOR, BURI_RT_CAP_MASK] {
            for flag in [
                0u64,
                BURI_RT_CAP_SHARED,
                BURI_RT_CAP_ARENA,
                BURI_RT_CAP_SHARED | BURI_RT_CAP_ARENA,
                BURI_RT_CAP_SHARED | BURI_RT_CAP_SETTLED,
            ] {
                let word = cap | flag;
                assert_eq!(word & BURI_RT_CAP_MASK, cap);
                // The growth policy reads a header word and must not double a
                // flag: `2 * (2^63 - 1)` saturates, `2 * flag` would too.
                assert_eq!(
                    buri_rt_grown_capacity(1, word),
                    buri_rt_grown_capacity(1, cap),
                    "the growth policy read the reserved bit",
                );
            }
        }
    }

    /// The same, through an allocated block: `buri_rt_cap` and
    /// `buri_rt_unique_cap` both answer the byte count with the bit on, and the
    /// free path hands the allocator the layout it was given.
    #[test]
    fn the_readers_mask_a_live_block() {
        // This case allocates a block and says what its mark is, so it must
        // not run beside a case that sets the marking latch. `latch` names
        // both sides of that rule.
        let _latch = latch();
        for payload in [0u64, 1, BURI_RT_GROWTH_FLOOR] {
            let p = buri_rt_alloc(payload);
            // SAFETY: `p` is a fresh live payload pointer from this crate.
            unsafe {
                assert_eq!(buri_rt_cap(p), payload);
                assert_eq!(buri_rt_unique_cap(p), Some(payload));
                // Force the bit on, as G3's latch does for a whole program,
                // and read again.
                (*header(p)).cap |= BURI_RT_CAP_SHARED;
                assert_eq!(buri_rt_cap(p), payload, "buri_rt_cap read the reserved bit");
                // **G3 changed this one line, and it is the only reader whose
                // answer the bit is supposed to change.** `buri_rt_cap` still
                // reports the byte count, `buri_rt_free` still recovers the
                // layout, `buri_rt_grown_capacity` still doubles the capacity —
                // masking, all three. The uniqueness test is not a byte count:
                // it is the in-place-write licence, and a block a second
                // thread may reach does not get one. See `buri_rt_unique_cap`.
                assert_eq!(
                    buri_rt_unique_cap(p),
                    None,
                    "a block a second thread may reach was handed an in-place write",
                );
                // `buri_rt_free` recovers `layout_for(cap)`, so a block freed
                // with the bit on must reach the allocator with the same layout
                // it was created with. Miri and the system allocator both
                // notice if it does not.
                buri_rt_free(p);
            }
        }
    }

    // === G2 begin: the atomic arm, and the per-thread cache ================

    /// The atomic increment saturates, exactly as the unshared one does.
    ///
    /// This is the property `layout::CAP_SHARED_FLAG`'s doc says the bit was
    /// put in `cap` to preserve, checked on the side that could lose it: a
    /// plain `fetch_add(1)` on `u64::MAX` wraps to zero, and the next `decref`
    /// would free a string literal.
    #[test]
    fn the_atomic_increment_keeps_immortal_a_fixed_point() {
        // This case allocates a block and says what its mark is, so it must
        // not run beside a case that sets the marking latch. `latch` names
        // both sides of that rule.
        let _latch = latch();
        let p = buri_rt_alloc(32);
        // SAFETY: `p` is this test's only reference to a live block.
        unsafe {
            (*header(p)).cap |= BURI_RT_CAP_SHARED;
            (*header(p)).rc = BURI_RT_IMMORTAL;
            buri_rt_incref(p);
            assert_eq!(
                buri_rt_rc(p),
                BURI_RT_IMMORTAL,
                "the atomic increment wrapped IMMORTAL"
            );
            // And a decrement of one neither moves it nor frees it.
            buri_rt_decref(p, None);
            assert_eq!(
                buri_rt_rc(p),
                BURI_RT_IMMORTAL,
                "the atomic decrement moved IMMORTAL"
            );
            // Freed by hand: an IMMORTAL block is `buri_rt_free`'s no-op.
            (*header(p)).rc = 1;
            buri_rt_free(p);
        }
    }

    /// **A chain of blocks far deeper than its thread's stack is copied and
    /// released**, each block's glue running once, through the walks that
    /// put blocks off past `WALK_DEPTH`.
    #[test]
    fn a_chain_deeper_than_the_stack_is_copied_and_released() {
        #[repr(C)]
        struct ChainNode {
            next: *mut u8,
            value: u64,
        }
        const LENGTH: u64 = if cfg!(miri) { 64 } else { 200_000 };
        static RELEASED: AtomicU64 = AtomicU64::new(0);
        // A block is `[next, value]`.
        extern "C" fn release(p: *mut u8) {
            RELEASED.fetch_add(1, Ordering::Relaxed);
            // SAFETY: `p` is a dying block of this test's chain.
            unsafe { buri_rt_decref(*p.cast::<*mut u8>(), Some(release)) };
        }
        extern "C" fn copy(p: *mut u8) {
            // SAFETY: `p` is a fresh copy of a block of this test's chain.
            unsafe { *p.cast::<*mut u8>() = buri_rt_copy_block(*p.cast::<*mut u8>(), Some(copy)) };
        }
        let ran = std::thread::Builder::new()
            .stack_size(256 << 10)
            .spawn(|| {
                let mut chain = std::ptr::null_mut::<u8>();
                for value in 0..LENGTH {
                    let p = buri_rt_alloc(16);
                    // SAFETY: a fresh block with 16 usable bytes.
                    unsafe {
                        p.cast::<ChainNode>()
                            .write(ChainNode { next: chain, value })
                    };
                    chain = p;
                }
                // SAFETY: `chain` is the head of a live chain this thread owns.
                let copied = unsafe { buri_rt_copy_block(chain, Some(copy)) };
                let (mut at, mut values) = (copied, LENGTH);
                while !at.is_null() {
                    values -= 1;
                    // SAFETY: every block of the copy is live.
                    let ChainNode { next, value } = unsafe { at.cast::<ChainNode>().read() };
                    assert_eq!(value, values, "the copy holds another value");
                    at = next;
                }
                assert_eq!(values, 0, "the copy is another length");
                RELEASED.store(0, Ordering::Relaxed);
                // SAFETY: the two heads are this thread's only references.
                unsafe {
                    buri_rt_decref(chain, Some(release));
                    buri_rt_decref(copied, Some(release));
                }
                RELEASED.load(Ordering::Relaxed)
            })
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(ran, 2 * LENGTH, "a block's glue ran other than once");
    }

    /// The atomic arm counts: two increments, three decrements, and the block
    /// dies on the one that took the count to zero — not before, not twice.
    #[test]
    fn the_atomic_count_frees_on_the_last_decrement() {
        // This case allocates a block and says what its mark is, so it must
        // not run beside a case that sets the marking latch. `latch` names
        // both sides of that rule.
        let _latch = latch();
        static DROPPED: AtomicU64 = AtomicU64::new(0);
        extern "C" fn glue(_: *mut u8) {
            DROPPED.fetch_add(1, Ordering::Relaxed);
        }
        DROPPED.store(0, Ordering::Relaxed);
        let p = buri_rt_alloc(48);
        // SAFETY: `p` is this test's only reference to a live block.
        unsafe {
            (*header(p)).cap |= BURI_RT_CAP_SHARED;
            buri_rt_incref(p);
            buri_rt_incref(p);
            assert_eq!(buri_rt_rc(p), 3);
            buri_rt_decref(p, Some(glue));
            buri_rt_decref(p, Some(glue));
            assert_eq!(buri_rt_rc(p), 1, "an atomic decrement did not land");
            assert_eq!(
                DROPPED.load(Ordering::Relaxed),
                0,
                "the glue ran while the block lived"
            );
            buri_rt_decref(p, Some(glue));
            assert_eq!(
                DROPPED.load(Ordering::Relaxed),
                1,
                "the glue did not run exactly once"
            );
        }
    }

    /// **A marked block is never unique, at any count.** G2's
    /// `a_shared_block_is_still_unique_at_a_count_of_one`, inverted, which is
    /// the one behavioural invariant of that slice G3 had to change.
    ///
    /// G2 left the test unforked on an argument with a premise — *a thread
    /// holding no reference cannot make a second one, so a count of one cannot
    /// move under the caller who read it* — and the run baton was what kept
    /// that premise true. A borrowed parameter aliases somebody else's
    /// reference rather than adding one, so with the baton gone a step of a
    /// `Tasks.parallel` reading `rc == 1` off its closure's list is one of
    /// several threads reading the same `1`. G2's own handover note said this
    /// function would need a second look on the day the bit was live; this is
    /// that look, taken in the over-set direction.
    ///
    /// The count is still the *other* half of the test, and the case asserts
    /// both: a marked block fails at one and at two, and an unmarked one still
    /// distinguishes them.
    #[test]
    fn a_marked_block_is_never_unique_at_any_count() {
        // This case allocates a block and says what its mark is, so it must
        // not run beside a case that sets the marking latch. `latch` names
        // both sides of that rule.
        let _latch = latch();
        let p = buri_rt_alloc(64);
        // SAFETY: `p` is this test's only reference to a live block.
        unsafe {
            // Unmarked, the count decides, exactly as it always did.
            assert_eq!(buri_rt_unique_cap(p), Some(64));
            buri_rt_incref(p);
            assert_eq!(buri_rt_unique_cap(p), None);
            buri_rt_decref(p, None);
            assert_eq!(buri_rt_unique_cap(p), Some(64));

            // Marked, the count is not consulted.
            (*header(p)).cap |= BURI_RT_CAP_SHARED;
            assert_eq!(
                buri_rt_unique_cap(p),
                None,
                "a marked block at one passed the test"
            );
            buri_rt_incref(p);
            assert_eq!(
                buri_rt_unique_cap(p),
                None,
                "a marked block at two passed the test"
            );
            buri_rt_decref(p, None);
            assert_eq!(buri_rt_unique_cap(p), None);
            (*header(p)).cap &= BURI_RT_CAP_MASK;
            buri_rt_free(p);
        }
    }

    /// A freed small block comes back from this thread's cache, with the
    /// **same capacity** it was asked for.
    ///
    /// The capacity is the assertion that matters: a cache that rounded up to
    /// a size class would hand back a `cap` larger than the payload, and the
    /// release glue of a `[T]` walks `cap / stride` slots.
    #[test]
    fn the_cache_returns_a_block_of_exactly_the_capacity_asked_for() {
        without_the_heap_check(
            "the_cache_returns_a_block_of_exactly_the_capacity_asked_for",
            || {
                for payload in [0u64, 1, 24, 64, CACHE_MAX_PAYLOAD] {
                    let first = buri_rt_alloc(payload);
                    // SAFETY: `first` is this test's only reference to a live block.
                    unsafe {
                        assert_eq!(buri_rt_cap(first), payload);
                        buri_rt_free(first);
                    }
                    let second = buri_rt_alloc(payload);
                    // SAFETY: as above.
                    unsafe {
                        assert_eq!(second, first, "the cache did not hand the block back");
                        assert_eq!(
                            buri_rt_cap(second),
                            payload,
                            "the cache changed the capacity"
                        );
                        assert_eq!(
                            buri_rt_rc(second),
                            1,
                            "a recycled block did not start at one"
                        );
                        buri_rt_free(second);
                    }
                }
            },
        );
    }

    /// A block above the ceiling is returned to the allocator rather than
    /// cached, and a `alloc_zeroed` over a cached block is still zeroed.
    #[test]
    fn the_cache_has_a_ceiling_and_still_zeroes() {
        without_the_heap_check("the_cache_has_a_ceiling_and_still_zeroes", || {
            let big = buri_rt_alloc(CACHE_MAX_PAYLOAD + 1);
            // SAFETY: `big` is this test's only reference to a live block.
            unsafe {
                buri_rt_free(big);
            }

            let dirty = buri_rt_alloc(32);
            // SAFETY: `dirty` is this test's only reference to a live block, with
            // 32 usable bytes.
            unsafe {
                std::ptr::write_bytes(dirty, 0xAB, 32);
                buri_rt_free(dirty);
            }
            let clean = buri_rt_alloc_zeroed(32);
            // SAFETY: as above.
            unsafe {
                assert_eq!(
                    clean, dirty,
                    "the cache did not hand the block back to `alloc_zeroed`"
                );
                for i in 0..32 {
                    assert_eq!(
                        *clean.add(i),
                        0,
                        "byte {i} of a recycled block was not zeroed"
                    );
                }
                buri_rt_free(clean);
            }
        });
    }

    /// A thread's share of the cache is the process budget divided by the
    /// threads, with a floor.
    #[test]
    fn the_cache_budget_is_a_share_of_one_process_wide_number() {
        let b = cache_budget();
        assert!(
            b >= CACHE_BYTES_FLOOR,
            "a thread's share fell below the floor: {b}"
        );
        assert!(
            b <= CACHE_BYTES,
            "a thread's share exceeded the whole budget: {b}"
        );
    }

    // === G2 end ============================================================

    /// `realloc` preserves the reserved bit rather than clearing it, so that
    /// growing a block does not silently un-share it.
    #[test]
    fn realloc_preserves_the_reserved_bit() {
        // This case allocates a block and says what its mark is, so it must
        // not run beside a case that sets the marking latch. `latch` names
        // both sides of that rule.
        let _latch = latch();
        let p = buri_rt_alloc(16);
        // SAFETY: `p` is this test's only reference to a live block.
        let p = unsafe {
            (*header(p)).cap |= BURI_RT_CAP_SHARED;
            buri_rt_realloc(p, 64)
        };
        // SAFETY: `p` is the live block `realloc` answered.
        unsafe {
            assert_eq!((*header(p)).cap & BURI_RT_CAP_SHARED, BURI_RT_CAP_SHARED);
            assert_eq!(buri_rt_cap(p), 64);
            buri_rt_free(p);
        }
    }

    // === G6 begin: decommit ================================================

    /// What this thread's block cache is holding, exactly.
    ///
    /// The process-wide `retained_bytes` cannot answer a question about *one*
    /// thread while the test harness is running other tests on other threads,
    /// and the convergence claim below is a per-thread claim.
    fn cache_held() -> u64 {
        // SAFETY: this thread's own cell, and the reference does not escape.
        CACHE.with(|c| unsafe { (*c.cache.get()).held() })
    }

    /// This thread's own heap counts, which no other test moves.
    fn own_tally() -> [u64; TALLY_WORDS] {
        CACHE.with(|t| t.tally.read())
    }

    /// Run a test of the per-thread cache with the heap check off.
    ///
    /// **The heap check does not apply to these tests.** Under the quarantine
    /// a freed block goes to the quarantine and never to the cache, so the
    /// cache is never armed and a test of it has nothing to measure. The mode
    /// is read once per process, so it cannot be switched off from inside one.
    /// Where it is on, this runs the one test again in a child process with
    /// the variable removed and asserts that the child passed. Where it is
    /// off, it runs the test here.
    fn without_the_heap_check(test: &str, body: impl FnOnce()) {
        if heap_check() == HeapCheck::Off {
            body();
            return;
        }
        // The harness names a test without the crate: `memory::tests::…`.
        let module = module_path!()
            .split_once("::")
            .map_or(module_path!(), |(_, rest)| rest);
        let name = format!("{module}::{test}");
        let out = std::process::Command::new(std::env::current_exe().expect("this test binary"))
            .args(["--exact", &name, "--test-threads=1"])
            .env_remove("BURI_RT_HEAP_CHECK")
            .env_remove("BURI_RT_HEAP_REPORT")
            .output()
            .expect("the test binary runs");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "`{name}` failed with the heap check off:\n{stdout}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        // A name that matched nothing would pass with zero tests run.
        assert!(
            stdout.contains("1 passed"),
            "`{name}` did not run:\n{stdout}"
        );
    }

    /// This process's resident set in kibibytes, or `None` where `ps` is not
    /// there to ask. `ps -o rss=` is POSIX and reports KiB on both platforms
    /// this runtime supports.
    fn rss_kib() -> Option<u64> {
        let out = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &std::process::id().to_string()])
            .output()
            .ok()?;
        String::from_utf8_lossy(&out.stdout).trim().parse().ok()
    }

    /// Run `body` in a child process that runs nothing else, so process-wide
    /// counters move only for it.
    fn alone_in_a_process(test: &str, body: impl FnOnce()) {
        if std::env::var_os("BURI_RT_TEST_ALONE").is_some() {
            body();
            return;
        }
        let module = module_path!()
            .split_once("::")
            .map_or(module_path!(), |(_, rest)| rest);
        let name = format!("{module}::{test}");
        let out = std::process::Command::new(std::env::current_exe().expect("this test binary"))
            .args(["--exact", &name, "--test-threads=1"])
            .env("BURI_RT_TEST_ALONE", "1")
            .output()
            .expect("the test binary runs");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "`{name}` failed alone:\n{stdout}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            stdout.contains("1 passed"),
            "`{name}` did not run:\n{stdout}"
        );
    }

    fn heap_stats() -> BuriHeapStats {
        let mut s = BuriHeapStats {
            live_blocks: 0,
            live_bytes: 0,
            total_blocks: 0,
            total_bytes: 0,
            retained_bytes: 0,
            decommitted_bytes: 0,
            arena_bytes: 0,
            arena_released_bytes: 0,
        };
        // SAFETY: a writable, aligned destination.
        unsafe { buri_rt_heap_stats(&raw mut s) };
        s
    }

    /// **The exit audit sees a block a still-running thread leaked**, and
    /// stays quiet when that thread freed everything. The thread is parked,
    /// not ended, when the process exits, so its tally is still open.
    #[cfg(not(miri))]
    #[test]
    fn the_exit_audit_counts_threads_that_are_still_running() {
        if std::env::var_os("BURI_RT_TEST_ALONE").is_some() {
            let leak = std::env::var_os("BURI_RT_TEST_LEAK").is_some();
            let (ready, readied) = std::sync::mpsc::channel::<()>();
            std::thread::spawn(move || {
                let kept: Vec<usize> = (0..3).map(|i| buri_rt_alloc(16 + i) as usize).collect();
                for (i, p) in kept.into_iter().enumerate() {
                    if !(leak && i == 0) {
                        // SAFETY: a live block this thread holds alone.
                        unsafe { buri_rt_free(p as *mut u8) };
                    }
                }
                ready.send(()).unwrap();
                loop {
                    std::thread::park();
                }
            });
            readied.recv().unwrap();
            return;
        }
        let module = module_path!()
            .split_once("::")
            .map_or(module_path!(), |(_, rest)| rest);
        let name = format!("{module}::the_exit_audit_counts_threads_that_are_still_running");
        let run = |leak: bool| {
            let mut child =
                std::process::Command::new(std::env::current_exe().expect("this test binary"));
            child
                .args(["--exact", &name, "--test-threads=1"])
                .env("BURI_RT_TEST_ALONE", "1")
                .env("BURI_RT_HEAP_CHECK", "leak")
                .env_remove("BURI_RT_HEAP_REPORT");
            if leak {
                child.env("BURI_RT_TEST_LEAK", "1");
            }
            child.output().expect("the test binary runs")
        };
        let clean = run(false);
        assert!(
            clean.status.success(),
            "{}",
            String::from_utf8_lossy(&clean.stderr)
        );
        let leaky = run(true);
        let said = String::from_utf8_lossy(&leaky.stderr);
        assert!(
            !leaky.status.success(),
            "a leak on a running thread passed the audit"
        );
        assert!(said.contains("leak: 1 block(s) and 16 byte(s)"), "{said}");
    }

    /// **The heap counters are exact across threads**: those still running,
    /// those that have ended, and blocks freed on a thread other than the one
    /// that allocated them. Each thread counts into its own tally, so this is
    /// what a lost or doubled tally would break.
    #[cfg(not(miri))]
    #[test]
    fn the_heap_counts_add_up_across_threads_that_come_and_go() {
        alone_in_a_process(
            "the_heap_counts_add_up_across_threads_that_come_and_go",
            || {
                const THREADS: usize = 16;
                const EACH: usize = 1000;
                // Both sides of the cache: a cached size and one past it.
                let size = |i: usize| {
                    if i.is_multiple_of(2) {
                        24
                    } else {
                        CACHE_MAX_PAYLOAD + 40
                    }
                };
                let before = heap_stats();

                let (go, wait) = std::sync::mpsc::channel::<()>();
                let (ready, readied) = std::sync::mpsc::channel::<()>();
                let staying = std::thread::spawn(move || {
                    let held: Vec<usize> =
                        (0..EACH).map(|i| buri_rt_alloc(size(i)) as usize).collect();
                    ready.send(()).unwrap();
                    wait.recv().unwrap();
                    for p in held {
                        // SAFETY: a live block this thread allocated and holds alone.
                        unsafe { buri_rt_free(p as *mut u8) };
                    }
                });
                readied.recv().unwrap();

                let handed: Vec<usize> = (0..THREADS)
                    .map(|_| {
                        std::thread::spawn(move || {
                            let mut kept = Vec::new();
                            for i in 0..EACH {
                                let p = buri_rt_alloc(size(i));
                                if i % 2 == 0 {
                                    // SAFETY: a live block this thread holds alone.
                                    unsafe { buri_rt_free(p) };
                                } else {
                                    kept.push(p as usize);
                                }
                            }
                            kept
                        })
                    })
                    .collect::<Vec<_>>()
                    .into_iter()
                    .flat_map(|t| t.join().unwrap())
                    .collect();

                let bytes = |n: usize, from: usize| (from..from + n).map(size).sum::<u64>();
                let all = THREADS * EACH + EACH;
                let mid = heap_stats();
                assert_eq!(mid.total_blocks - before.total_blocks, all as u64);
                assert_eq!(
                    mid.live_blocks - before.live_blocks,
                    (THREADS * EACH / 2 + EACH) as u64
                );
                assert_eq!(
                    mid.live_bytes - before.live_bytes,
                    THREADS as u64 * (CACHE_MAX_PAYLOAD + 40) * (EACH / 2) as u64 + bytes(EACH, 0)
                );

                for p in handed {
                    // SAFETY: a live block another thread allocated and handed over.
                    unsafe { buri_rt_free(p as *mut u8) };
                }
                assert_eq!(heap_stats().live_blocks - before.live_blocks, EACH as u64);
                go.send(()).unwrap();
                staying.join().unwrap();
                let after = heap_stats();
                assert_eq!(after.live_blocks, before.live_blocks);
                assert_eq!(after.live_bytes, before.live_bytes);
                assert_eq!(after.total_blocks - before.total_blocks, all as u64);
            },
        );
    }

    /// **The stats struct is six words in this order**, which is an ABI two
    /// hand-written C declarations mirror.
    ///
    /// `cli/tests/native/driver.c` and `cli/tests/native/shared.rs`'s
    /// `ALLOC_PROBE` each declare it by hand, and `buri_rt_heap_stats` writes
    /// the whole of it, so a field added here and not there is a write past
    /// the end of their stack slot. This test is the thing that fails when the
    /// three drift.
    #[test]
    fn the_heap_stats_struct_is_eight_words_in_one_order() {
        assert_eq!(std::mem::size_of::<BuriHeapStats>(), 8 * 8);
        assert_eq!(std::mem::align_of::<BuriHeapStats>(), 8);
        let s = BuriHeapStats {
            live_blocks: 1,
            live_bytes: 2,
            total_blocks: 3,
            total_bytes: 4,
            retained_bytes: 5,
            decommitted_bytes: 6,
            arena_bytes: 7,
            arena_released_bytes: 8,
        };
        // SAFETY: `BuriHeapStats` is `repr(C)` and every field is a `u64`, so
        // it is eight `u64`s in declaration order and reading it as such is
        // exactly what the C mirrors do.
        let words = unsafe { std::slice::from_raw_parts(std::ptr::from_ref(&s).cast::<u64>(), 8) };
        assert_eq!(words, &[1, 2, 3, 4, 5, 6, 7, 8]);
    }

    /// **A burst and a drain leave the cache holding a sweep period, not a
    /// budget, once the program moves on.**
    ///
    /// This is the acceptance row's heap half. Before G6 the free lists only
    /// ever grew — a program that allocated a hundred thousand blocks and gave
    /// them all back kept `cache_budget()` bytes of them for the rest of the
    /// process, because nothing in the cache could shrink. The decay sweep
    /// makes the residue a property of the *sweep period* instead: a slot the
    /// program neither takes from nor gives to for [`CACHE_GRACE_SWEEPS`]
    /// periods goes back whole. The drain itself keeps its blocks, since a
    /// program that drops a tree mostly builds another; here the program goes
    /// on with blocks of another size for three periods.
    ///
    /// The leak counters are asserted unmoved on the same reading, because the
    /// point of the retained/live split is that returning cached blocks to the
    /// allocator is invisible to every number `cli/tests/native` reads.
    #[test]
    fn a_drained_cache_gives_its_blocks_back() {
        without_the_heap_check("a_drained_cache_gives_its_blocks_back", || {
            const PAYLOAD: u64 = 64;
            const N: usize = if cfg!(miri) { 200 } else { 20_000 };

            let mut before = BuriHeapStats {
                live_blocks: 0,
                live_bytes: 0,
                total_blocks: 0,
                total_bytes: 0,
                retained_bytes: 0,
                decommitted_bytes: 0,
                arena_bytes: 0,
                arena_released_bytes: 0,
            };
            // SAFETY: a writable, aligned destination.
            unsafe { buri_rt_heap_stats(&raw mut before) };

            let mut held = Vec::with_capacity(N);
            for _ in 0..N {
                held.push(buri_rt_alloc(PAYLOAD));
            }
            for p in held {
                // SAFETY: each pointer is a live block this test holds alone.
                unsafe { buri_rt_free(p) };
            }
            for _ in 0..3 * CACHE_SWEEP_OPS {
                let p = buri_rt_alloc(PAYLOAD / 2);
                // SAFETY: a live block this test holds alone.
                unsafe { buri_rt_free(p) };
            }

            let bound = 2 * CACHE_SWEEP_OPS * slot_bytes(PAYLOAD);
            let residue = cache_held();
            assert!(
                residue <= bound,
                "a drained cache kept {residue} bytes; the sweep bounds it at {bound}"
            );

            let mut after = BuriHeapStats {
                live_blocks: 0,
                live_bytes: 0,
                total_blocks: 0,
                total_bytes: 0,
                retained_bytes: 0,
                decommitted_bytes: 0,
                arena_bytes: 0,
                arena_released_bytes: 0,
            };
            // SAFETY: as above.
            unsafe { buri_rt_heap_stats(&raw mut after) };
            // Every counter here is *process*-wide and the harness is running
            // other tests on other threads, so what can be asserted about them is
            // what is true regardless of what else is allocating: this burst was
            // counted. The equality — that a cache hit is indistinguishable from a
            // `malloc` in these four numbers — is G2's property and is asserted
            // end-to-end by `cli/tests/native`'s allocation counts, where the
            // program under measurement is the only thing running.
            assert!(
                after.total_blocks >= before.total_blocks + N as u64,
                "a cache hit must still count as an allocation the program asked for"
            );
            assert!(after.total_bytes >= before.total_bytes + N as u64 * PAYLOAD);
        });
    }

    /// **A thread that ends gives its whole cache back.**
    ///
    /// Before G6 a thread's free lists died with its thread-local storage and
    /// every block in them was lost to the process for good. Each thread reads
    /// its own cache after the drain has run, so no other test can move the
    /// figure.
    #[test]
    fn a_thread_that_ends_gives_its_cache_back() {
        without_the_heap_check("a_thread_that_ends_gives_its_cache_back", || {
            const THREADS: usize = if cfg!(miri) { 2 } else { 16 };
            // Under one sweep period each, so the *exit* rule is what is being
            // measured rather than the decay rule.
            const PER_THREAD: usize = if cfg!(miri) { 24 } else { 1_000 };
            const PAYLOAD: u64 = 248;

            let (tx, rx) = std::sync::mpsc::channel();
            let threads: Vec<_> = (0..THREADS)
                .map(|_| {
                    let tx = tx.clone();
                    std::thread::spawn(move || {
                        // Before the first allocation arms the drain, so this
                        // destructor runs after it: they run last in, first out.
                        AFTER_THE_DRAIN.with(|a| a.0.set(Some(tx)));
                        let mut blocks = Vec::with_capacity(PER_THREAD);
                        for _ in 0..PER_THREAD {
                            blocks.push(buri_rt_alloc(PAYLOAD));
                        }
                        for p in blocks {
                            // SAFETY: a live block this thread holds alone.
                            unsafe { buri_rt_free(p) };
                        }
                        cache_held()
                    })
                })
                .collect();
            drop(tx);
            for t in threads {
                let filled = t.join().expect("a thread panicked");
                // If the threads cached nothing, the assertion below proves nothing.
                assert!(
                    filled >= CACHE_BYTES_FLOOR,
                    "a thread only cached {filled} bytes"
                );
            }
            let left: Vec<(u64, u64)> = rx.iter().collect();
            assert_eq!(
                left.len(),
                THREADS,
                "a thread did not report on its way out"
            );
            for (held, published) in left {
                assert_eq!(
                    (held, published),
                    (0, 0),
                    "an ended thread kept {held} bytes cached and {published} in retained_bytes"
                );
            }
        });
    }

    /// Sends its thread's cache `held` and `published` once [`CacheDrain`] has
    /// run.
    struct AfterTheDrain(std::cell::Cell<Option<std::sync::mpsc::Sender<(u64, u64)>>>);

    impl Drop for AfterTheDrain {
        fn drop(&mut self) {
            if let Some(tx) = self.0.take() {
                // SAFETY: this thread's own cell, and the reference does not escape.
                let left = CACHE
                    .with(|c| unsafe { ((*c.cache.get()).held(), (*c.cache.get()).published) });
                let _ = tx.send(left);
            }
        }
    }

    thread_local! {
        static AFTER_THE_DRAIN: AfterTheDrain = const { AfterTheDrain(std::cell::Cell::new(None)) };
    }

    /// **A ping-pong workload pays nothing for the decay.**
    ///
    /// The one property the row asks for by name. A slot that is popped as
    /// often as it is pushed has its watermark driven to zero on the first pop
    /// of every period, so a sweep returns nothing and the same block comes
    /// back every time — no `dealloc`, no `malloc`, no churn, however many
    /// sweep periods the loop runs through.
    #[test]
    fn a_ping_pong_workload_keeps_its_block_through_every_sweep() {
        without_the_heap_check(
            "a_ping_pong_workload_keeps_its_block_through_every_sweep",
            || {
                const PAYLOAD: u64 = 32;
                let first = buri_rt_alloc(PAYLOAD);
                // SAFETY: a live block this test holds alone.
                unsafe { buri_rt_free(first) };
                for i in 0..(4 * CACHE_SWEEP_OPS) {
                    let p = buri_rt_alloc(PAYLOAD);
                    assert_eq!(p, first, "the cache gave up its block on iteration {i}");
                    // SAFETY: as above.
                    unsafe { buri_rt_free(p) };
                }
                assert_eq!(
                    cache_held(),
                    slot_bytes(PAYLOAD),
                    "the cache is not holding exactly the one block"
                );
                // SAFETY: drain it so the block does not outlive the test's thread on
                // a list nothing else will look at.
                unsafe { buri_rt_free(buri_rt_alloc(PAYLOAD)) };
            },
        );
    }

    /// **An idle thread stack gives its pages back, and the resident set says
    /// so.**
    ///
    /// This is the acceptance row's stack half, and it is the one measured
    /// against the operating system rather than against a counter of this
    /// file's own: a deep excursion dirties 48 MiB, and after the release the
    /// process is holding tens of megabytes less. Both halves are asserted —
    /// the counter, which is exact, and the resident set. That one runs in a
    /// process of its own: beside the crate's other tests it once saw a 48 MiB
    /// release come out as 20 MiB.
    #[cfg(not(miri))]
    #[test]
    fn an_idle_thread_stack_gives_its_pages_back() {
        alone_in_a_process("an_idle_thread_stack_gives_its_pages_back", || {
            const DIRTY: usize = 48 * 1024 * 1024;

            let mut before = BuriHeapStats {
                live_blocks: 0,
                live_bytes: 0,
                total_blocks: 0,
                total_bytes: 0,
                retained_bytes: 0,
                decommitted_bytes: 0,
                arena_bytes: 0,
                arena_released_bytes: 0,
            };
            // SAFETY: a writable, aligned destination.
            unsafe { buri_rt_heap_stats(&raw mut before) };

            let base = buri_rt_stack_acquire();
            // SAFETY: `base` names `BURI_RT_STACK_USABLE` writable bytes, and the
            // range written is inside it.
            unsafe {
                let mut off = BURI_RT_STACK_WARM;
                while off < BURI_RT_STACK_WARM + DIRTY {
                    base.add(off).write(0x5a);
                    off += 4096;
                }
                base.write(0xa5);
                base.add(BURI_RT_STACK_WARM - 1).write(0xa5);
            }
            let peak = rss_kib();
            // SAFETY: a block this test acquired on this thread and is not inside.
            unsafe { buri_rt_stack_release(base) };
            let idle = rss_kib();

            let mut after = BuriHeapStats {
                live_blocks: 0,
                live_bytes: 0,
                total_blocks: 0,
                total_bytes: 0,
                retained_bytes: 0,
                decommitted_bytes: 0,
                arena_bytes: 0,
                arena_released_bytes: 0,
            };
            // SAFETY: as above.
            unsafe { buri_rt_heap_stats(&raw mut after) };
            let tail = (BURI_RT_STACK_USABLE - BURI_RT_STACK_WARM) as u64;
            let decommitted = after.decommitted_bytes - before.decommitted_bytes;
            assert!(
                decommitted >= tail,
                "a released stack did not report the range it gave back"
            );
            // Process-wide, so another test's release may be in the delta; what is
            // exact is that every contribution to it is one whole tail.
            assert_eq!(decommitted % tail, 0, "a release reported a partial range");

            if let (Some(peak), Some(idle)) = (peak, idle) {
                assert!(
                    peak >= idle + 24 * 1024,
                    "the resident set went {peak} KiB -> {idle} KiB across a release of 48 MiB of \
                     dirty stack; the pages were not given back"
                );
            }

            // The block is still usable, and the two halves of it read the way the
            // policy says they should: the retained prefix kept what was written
            // in it, and the decommitted tail came back zero-filled.
            let again = buri_rt_stack_acquire();
            assert_eq!(
                again, base,
                "a decommitted block was not the one handed back"
            );
            // SAFETY: `again` is the live block just acquired.
            unsafe {
                assert_eq!(
                    again.read(),
                    0xa5,
                    "the retained prefix lost its first byte"
                );
                assert_eq!(
                    again.add(BURI_RT_STACK_WARM - 1).read(),
                    0xa5,
                    "the retained prefix lost its last byte"
                );
                assert!(
                    watermark_intact(again),
                    "a decommitted block came back with its watermark unarmed"
                );
                assert_eq!(
                    again.add(BURI_RT_STACK_WARM + 4096).read(),
                    0,
                    "the decommitted tail kept its contents"
                );
                assert_eq!(
                    again.add(BURI_RT_STACK_USABLE - 1).read(),
                    0,
                    "the byte below the guard kept its contents"
                );
                again.add(BURI_RT_STACK_USABLE - 1).write(0xcd);
                assert_eq!(
                    again.add(BURI_RT_STACK_USABLE - 1).read(),
                    0xcd,
                    "a decommitted block is no longer writable to its last usable byte"
                );
            }
            // SAFETY: a block this test acquired on this thread and is not inside.
            unsafe { buri_rt_stack_release(again) };
        });
    }

    /// **A shallow entry costs a load and nothing else.**
    ///
    /// The stack half of "no churn on a ping-pong workload": an entry that
    /// stays inside the retained prefix leaves the watermark armed, and a
    /// release that sees it armed makes no system call at all — so the pages
    /// the entry touched are still there when the next one arrives, which is
    /// the observable form of "nothing was refaulted".
    #[cfg(not(miri))]
    #[test]
    fn a_shallow_entry_keeps_its_pages_and_makes_no_call() {
        let base = buri_rt_stack_acquire();
        // SAFETY: `base` names `BURI_RT_STACK_USABLE` writable bytes.
        unsafe {
            base.write(0x11);
            base.add(BURI_RT_STACK_WARM - 1).write(0x22);
            assert!(watermark_intact(base), "a fresh block came back unarmed");
        }
        for _ in 0..8 {
            // SAFETY: a block this test acquired on this thread and is not inside.
            unsafe { buri_rt_stack_release(base) };
            let again = buri_rt_stack_acquire();
            assert_eq!(again, base, "a shallow release gave up the block");
            // SAFETY: as above.
            unsafe {
                assert_eq!(again.read(), 0x11, "the retained prefix was decommitted");
                assert_eq!(
                    again.add(BURI_RT_STACK_WARM - 1).read(),
                    0x22,
                    "the last byte of the retained prefix was decommitted"
                );
            }
        }
        // SAFETY: a block this test acquired on this thread and is not inside.
        unsafe { buri_rt_stack_release(base) };
    }

    /// **A thread gives its stack's pages back at least once every
    /// [`STACK_DECOMMIT_EVERY`] entries**, whatever the watermark thought.
    ///
    /// The floor under the probe's one failure mode — a frame that straddles
    /// the watermark without writing it — and the reason the policy has a
    /// guarantee rather than a tendency. The assertion is a `>=` because
    /// `decommitted_bytes` is process-wide and other tests release stacks too;
    /// what is exact is that nothing else can make it *smaller*.
    #[cfg(not(miri))]
    #[test]
    fn a_thread_decommits_on_a_floor_even_when_nothing_looks_deep() {
        let mut before = BuriHeapStats {
            live_blocks: 0,
            live_bytes: 0,
            total_blocks: 0,
            total_bytes: 0,
            retained_bytes: 0,
            decommitted_bytes: 0,
            arena_bytes: 0,
            arena_released_bytes: 0,
        };
        // SAFETY: a writable, aligned destination.
        unsafe { buri_rt_heap_stats(&raw mut before) };
        for _ in 0..=STACK_DECOMMIT_EVERY {
            let p = buri_rt_stack_acquire();
            // SAFETY: `p` names writable bytes and this write is shallow — it
            // leaves the watermark armed, which is the point.
            unsafe { p.write(1) };
            // SAFETY: a block this test acquired on this thread and is not inside.
            unsafe { buri_rt_stack_release(p) };
        }
        let mut after = BuriHeapStats {
            live_blocks: 0,
            live_bytes: 0,
            total_blocks: 0,
            total_bytes: 0,
            retained_bytes: 0,
            decommitted_bytes: 0,
            arena_bytes: 0,
            arena_released_bytes: 0,
        };
        // SAFETY: as above.
        unsafe { buri_rt_heap_stats(&raw mut after) };
        assert!(
            after.decommitted_bytes
                >= before.decommitted_bytes + (BURI_RT_STACK_USABLE - BURI_RT_STACK_WARM) as u64,
            "{} shallow releases in a row decommitted nothing",
            STACK_DECOMMIT_EVERY
        );
    }

    /// **A nested entry's block is not kept warm.** The retained set is one
    /// block per thread; the second one a thread is holding is a nested
    /// entry's and is decommitted the moment it comes back.
    #[cfg(not(miri))]
    #[test]
    fn only_the_first_idle_block_is_retained() {
        let outer = buri_rt_stack_acquire();
        let inner = buri_rt_stack_acquire();
        // SAFETY: both name `BURI_RT_STACK_USABLE` writable bytes, and both
        // writes are above the retained prefix but below the guard.
        unsafe {
            outer.add(BURI_RT_STACK_WARM + 4096).write(0x33);
            inner.add(BURI_RT_STACK_WARM + 4096).write(0x44);
        }
        // `outer` is released first, onto an empty list: retained, untouched.
        // SAFETY: a block this test acquired on this thread and is not inside.
        unsafe { buri_rt_stack_release(outer) };
        // `inner` lands on a list that already has one: decommitted at once.
        // SAFETY: a block this test acquired on this thread and is not inside.
        unsafe { buri_rt_stack_release(inner) };
        let a = buri_rt_stack_acquire();
        let b = buri_rt_stack_acquire();
        let (kept, dropped) = if a == outer { (a, b) } else { (b, a) };
        assert_eq!(kept, outer);
        assert_eq!(dropped, inner);
        // SAFETY: both are live blocks just acquired.
        unsafe {
            assert_eq!(
                kept.add(BURI_RT_STACK_WARM + 4096).read(),
                0x33,
                "the retained block was decommitted"
            );
            assert_eq!(
                dropped.add(BURI_RT_STACK_WARM + 4096).read(),
                0,
                "a nested entry's block was kept warm"
            );
        }
        // SAFETY: a block this test acquired on this thread and is not inside.
        unsafe { buri_rt_stack_release(b) };
        // SAFETY: a block this test acquired on this thread and is not inside.
        unsafe { buri_rt_stack_release(a) };
    }

    /// **A thread that nested once keeps its next entries warm.** After the
    /// nested pair comes back the list holds two blocks, and an unnested entry
    /// is then handed the retained one and gives it back without a decommit:
    /// what it wrote above the retained prefix is still there when the next
    /// entry is handed the same block.
    #[cfg(not(miri))]
    #[test]
    fn an_entry_after_a_nested_one_is_not_decommitted() {
        let outer = buri_rt_stack_acquire();
        let inner = buri_rt_stack_acquire();
        // SAFETY: blocks this test acquired on this thread and is not inside.
        unsafe {
            buri_rt_stack_release(inner);
            buri_rt_stack_release(outer);
        }
        for round in 0..3 {
            let p = buri_rt_stack_acquire();
            // SAFETY: `p` names `BURI_RT_STACK_USABLE` writable bytes; the
            // write is above the retained prefix and leaves the watermark.
            unsafe {
                if round > 0 {
                    assert_eq!(
                        p.add(BURI_RT_STACK_WARM + 4096).read(),
                        0x55,
                        "an unnested entry's block was decommitted"
                    );
                }
                p.add(BURI_RT_STACK_WARM + 4096).write(0x55);
                buri_rt_stack_release(p);
            }
        }
    }

    // === G6 end ============================================================

    // === G4 begin: the scoped arena ========================================

    /// **The lock every case that opens a scope takes.**
    ///
    /// `arena_bytes` is process-wide and `cargo test` runs its cases on many
    /// threads at once, so "the number came back to where it started" is only
    /// an assertion while no other case has a scope open. That makes the rule
    /// wider than "cases that read the global": *opening* an arena moves the
    /// number too, so a case that only asserts about its own handle still has
    /// to hold this while it does — otherwise the block it maps is the block
    /// somebody else's delta is off by. Every case below that calls
    /// `buri_rt_alloc_arena_create` takes it; the ones that only do arithmetic
    /// on a handle do not.
    ///
    /// `memory::latch`'s shape, and independent of it: a scope has nothing to
    /// do with the marking latch, and a case that took both would be claiming
    /// they interact.
    fn arena_alone() -> crate::sync::MutexGuard<'static, ()> {
        static ALONE: crate::sync::Mutex<()> = crate::sync::Mutex::new(());
        match ALONE.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// A snapshot of the two arena numbers, which is the only thing these
    /// cases assert about — `cargo test` runs on many threads and another
    /// case's scope may be open, so every claim here is a *difference*.
    fn arena_stats() -> (u64, u64) {
        let mut s = BuriHeapStats {
            live_blocks: 0,
            live_bytes: 0,
            total_blocks: 0,
            total_bytes: 0,
            retained_bytes: 0,
            decommitted_bytes: 0,
            arena_bytes: 0,
            arena_released_bytes: 0,
        };
        // SAFETY: `s` is a live, aligned `BuriHeapStats`.
        unsafe { buri_rt_heap_stats(&raw mut s) };
        (s.arena_bytes, s.arena_released_bytes)
    }

    /// **The acceptance property: a scope reserves pages and gives them back.**
    ///
    /// Both halves are needed and neither says it alone. `arena_bytes` back
    /// where it started is also what "never mapped anything" looks like, and
    /// `arena_released_bytes` rising is also what "released something it is
    /// still holding elsewhere" looks like. Together they are a reservation
    /// that was made and unmade.
    #[test]
    fn a_scope_maps_what_it_is_charged_and_unmaps_it_on_release() {
        let _alone = arena_alone();
        let (live_before, released_before) = arena_stats();
        let a = buri_rt_alloc_arena_create();
        // A create maps nothing: a scope that charges nothing costs no system
        // call at all.
        assert_eq!(arena_stats().0, live_before);

        assert_eq!(buri_rt_alloc_arena_allocate(a, 1024), 1024);
        let (live_open, _) = arena_stats();
        assert_eq!(
            live_open - live_before,
            BURI_RT_ARENA_BLOCK as u64,
            "a kilobyte inside a scope takes one block"
        );

        // The rest of the block is served without another mapping.
        assert_eq!(buri_rt_alloc_arena_allocate(a, 4096), 4096);
        assert_eq!(arena_stats().0, live_open);

        let freed = buri_rt_alloc_arena_release(a);
        assert_eq!(freed, BURI_RT_ARENA_BLOCK as i64);
        let (live_after, released_after) = arena_stats();
        assert_eq!(live_after, live_before, "the scope's pages went back");
        assert_eq!(released_after - released_before, BURI_RT_ARENA_BLOCK as u64);
    }

    /// A charge bigger than a block gets a mapping of its own, rounded up to a
    /// whole number of blocks — which is what keeps the cursor one number.
    #[test]
    fn a_charge_bigger_than_a_block_gets_its_own_mapping() {
        let _alone = arena_alone();
        let (live_before, _) = arena_stats();
        let a = buri_rt_alloc_arena_create();
        let big = (BURI_RT_ARENA_BLOCK * 3 + 1) as i64;
        assert_eq!(buri_rt_alloc_arena_allocate(a, big), big);
        assert_eq!(
            arena_stats().0 - live_before,
            (BURI_RT_ARENA_BLOCK * 4) as u64
        );
        assert_eq!(
            buri_rt_alloc_arena_release(a),
            (BURI_RT_ARENA_BLOCK * 4) as i64
        );
        assert_eq!(arena_stats().0, live_before);
    }

    /// A request for nothing is still a request. It maps nothing and counts
    /// one, which is `core/alloc`'s rule for every allocator it has.
    #[test]
    fn a_charge_for_nothing_maps_nothing_and_counts_once() {
        let _alone = arena_alone();
        let (live_before, _) = arena_stats();
        let a = buri_rt_alloc_arena_create();
        assert_eq!(buri_rt_alloc_arena_allocate(a, 0), 0);
        assert_eq!(arena_stats().0, live_before);
        assert_eq!(buri_rt_alloc_arena_count(a), 1);
        assert_eq!(buri_rt_alloc_arena_total(a), 0);
        assert_eq!(buri_rt_alloc_arena_release(a), 0);
    }

    /// **A `Scoped` that outlives its scope charges nothing**, and this is the
    /// generation tag doing it.
    ///
    /// `scoped`'s body returns an unbounded `T`, so a body may hand its
    /// wrapper back. The slot is reused — it has to be, or a scope per request
    /// leaks a table entry per request — so the tag is what keeps the stale
    /// handle from charging somebody else's arena.
    #[test]
    fn a_handle_does_not_survive_its_release() {
        let _alone = arena_alone();
        let a = buri_rt_alloc_arena_create();
        assert_eq!(buri_rt_alloc_arena_allocate(a, 32), 32);
        assert_eq!(buri_rt_alloc_arena_release(a), BURI_RT_ARENA_BLOCK as i64);

        // Charging a released arena moves nothing and maps nothing.
        let (live, _) = arena_stats();
        assert_eq!(buri_rt_alloc_arena_allocate(a, 64), 64);
        assert_eq!(arena_stats().0, live);
        assert_eq!(buri_rt_alloc_arena_count(a), 0);
        assert_eq!(buri_rt_alloc_arena_total(a), 0);
        // And releasing it twice releases nothing the second time.
        assert_eq!(buri_rt_alloc_arena_release(a), 0);
    }

    /// A reused slot is a *different* arena: its handle differs and its totals
    /// start at zero.
    #[test]
    fn a_reused_slot_issues_a_different_handle() {
        let _alone = arena_alone();
        let first = buri_rt_alloc_arena_create();
        assert_eq!(buri_rt_alloc_arena_allocate(first, 8), 8);
        assert_eq!(buri_rt_alloc_arena_count(first), 1);
        let _ = buri_rt_alloc_arena_release(first);
        let second = buri_rt_alloc_arena_create();
        assert_ne!(first, second, "a handle is never issued twice");
        assert_eq!(buri_rt_alloc_arena_count(second), 0);
        assert_eq!(buri_rt_alloc_arena_total(second), 0);
        let _ = buri_rt_alloc_arena_release(second);
    }

    /// Two scopes open at once are two arenas: neither sees the other's
    /// charges, which is what makes a scope per task expressible.
    #[test]
    fn two_open_scopes_count_separately() {
        let _alone = arena_alone();
        let a = buri_rt_alloc_arena_create();
        let b = buri_rt_alloc_arena_create();
        assert_eq!(buri_rt_alloc_arena_allocate(a, 10), 10);
        assert_eq!(buri_rt_alloc_arena_allocate(b, 20), 20);
        assert_eq!(buri_rt_alloc_arena_allocate(b, 2), 2);
        assert_eq!(
            (buri_rt_alloc_arena_count(a), buri_rt_alloc_arena_total(a)),
            (1, 10)
        );
        assert_eq!(
            (buri_rt_alloc_arena_count(b), buri_rt_alloc_arena_total(b)),
            (2, 22)
        );
        let _ = buri_rt_alloc_arena_release(a);
        let _ = buri_rt_alloc_arena_release(b);
    }

    /// **A burst of scopes leaves nothing mapped and nothing in the table.**
    ///
    /// The workload `scoped` is for is one scope per request, so the slot
    /// table has to be bounded rather than growing by an entry per call. A
    /// thousand scopes here take at most as many slots as are open at once,
    /// which is one.
    #[test]
    fn a_thousand_scopes_leave_no_pages_and_no_slots_behind() {
        let _alone = arena_alone();
        let (live_before, _) = arena_stats();
        let table_before = arenas(|t| t.len());
        for _ in 0..1000 {
            let a = buri_rt_alloc_arena_create();
            assert_eq!(buri_rt_alloc_arena_allocate(a, 4096), 4096);
            assert_eq!(buri_rt_alloc_arena_release(a), BURI_RT_ARENA_BLOCK as i64);
        }
        assert_eq!(
            arena_stats().0,
            live_before,
            "every scope gave its pages back"
        );
        // Other cases on other threads may have grown the table meanwhile, so
        // the claim is that *this* loop did not grow it by a thousand.
        assert!(
            arenas(|t| t.len()) < table_before + 1000,
            "the slot table grew with the number of scopes"
        );
    }

    /// A handle this runtime never issued is answered quietly, the way
    /// [`index`] answers an unknown counter: a wrong number is a wrong number,
    /// and an abort here would be a runtime that crashes on a value the
    /// language says cannot exist.
    #[test]
    fn an_unknown_handle_is_quiet() {
        assert_eq!(buri_rt_alloc_arena_allocate(i64::MAX, 16), 16);
        assert_eq!(buri_rt_alloc_arena_count(i64::MAX), 0);
        assert_eq!(buri_rt_alloc_arena_total(i64::MAX), 0);
        assert_eq!(buri_rt_alloc_arena_release(i64::MAX), 0);
    }

    /// The packing is `crates/js/src/compiler/backend/js/runtime.js`'s too, so it is
    /// pinned rather than left to two readers of one comment.
    #[test]
    fn a_handle_packs_the_generation_above_the_slot() {
        assert_eq!(arena_slot(arena_handle(0, 0)), (0, 0));
        assert_eq!(arena_slot(arena_handle(7, 3)), (7, 3));
        assert_eq!(
            arena_slot(arena_handle(u32::MAX as usize, u32::MAX)),
            (u32::MAX as usize, u32::MAX)
        );
    }

    /// The block length is a whole number of blocks and never zero: a mapping
    /// of no bytes is a failed `mmap` on every platform this runtime admits.
    #[test]
    fn a_block_length_is_a_whole_number_of_blocks() {
        assert_eq!(arena_block_len(0), BURI_RT_ARENA_BLOCK);
        assert_eq!(arena_block_len(1), BURI_RT_ARENA_BLOCK);
        assert_eq!(arena_block_len(BURI_RT_ARENA_BLOCK), BURI_RT_ARENA_BLOCK);
        assert_eq!(
            arena_block_len(BURI_RT_ARENA_BLOCK + 1),
            BURI_RT_ARENA_BLOCK * 2
        );
        // Sixteen kibibytes is arm64 macOS's page, so every block is a whole
        // number of pages on both platforms.
        assert_eq!(BURI_RT_ARENA_BLOCK % (16 * 1024), 0);
    }

    /// **Nothing an arena maps is a block the heap accounting knows about.**
    ///
    /// This is the interim soundness rule, as an assertion: an arena's pages
    /// are its own mapping, no `buri_rt_alloc` block is inside one, and the
    /// four counts above `arena_bytes` do not move when a scope reserves a
    /// megabyte. It is what makes the release unconditional — there is nothing
    /// in there for a reference count to own.
    #[test]
    fn an_arena_maps_nothing_the_heap_counts() {
        let _alone = arena_alone();
        let before = own_tally();
        let (arena_before, _) = arena_stats();
        let reserved: u64 = 64 * 1024 * 1024;
        let a = buri_rt_alloc_arena_create();
        let _ = buri_rt_alloc_arena_allocate(a, reserved as i64);
        assert_eq!(
            own_tally(),
            before,
            "an arena's reservation reached the heap"
        );
        assert!(arena_stats().0 >= arena_before + reserved);
        let _ = buri_rt_alloc_arena_release(a);
    }

    // === G4 end ============================================================

    // === G5 begin: the copy out of a scope =================================

    /// The blocks [`a_returning_scope_gives_its_pages_back_and_leaks_nothing`]
    /// puts inside a scope: 64 of a quarter-megabyte each, sixteen megabytes in
    /// all.
    const SCOPE_BLOCKS: usize = 64;
    const SCOPE_BLOCK_BYTES: u64 = 256 * 1024;
    const SCOPE_TOTAL: i128 = (SCOPE_BLOCKS as i128) * (SCOPE_BLOCK_BYTES as i128);

    /// Counts the calls a copy glue makes, so that a case can say *whether*
    /// the type's own walk ran and not only that the bytes moved.
    static GLUE_CALLS: AtomicU64 = AtomicU64::new(0);

    /// A copy glue that records that it was called and copies nothing: a block
    /// of bytes has nothing inside it, and what is under test here is the
    /// dispatch.
    extern "C" fn counting_glue(_p: *mut u8) {
        GLUE_CALLS.fetch_add(1, Ordering::Relaxed);
    }

    /// Writes `n` bytes of a recognisable pattern into a payload.
    ///
    /// # Safety
    /// `p` names at least `n` writable bytes.
    unsafe fn fill(p: *mut u8, n: u64) {
        for i in 0..n {
            // SAFETY: the caller promises `n` writable bytes.
            unsafe { p.add(i as usize).write((i % 251) as u8) };
        }
    }

    /// **A copy is not a share**, which is the property the whole slice exists
    /// to have.
    ///
    /// Three assertions and each is one of the ways the alternative would show
    /// up: the two pointers differ, the *source's* count did not move — a
    /// `buri_rt_incref` in the copy path would be the obvious wrong
    /// implementation, and it would leave the source at three — and the copy's
    /// count is one, which is what makes it uniquely owned and therefore
    /// eligible for an in-place write.
    #[test]
    fn a_copy_is_not_a_share() {
        let p = buri_rt_alloc(64);
        // SAFETY: live, just allocated.
        unsafe {
            fill(p, 64);
            buri_rt_incref(p);
            buri_rt_incref(p);
            assert_eq!(buri_rt_rc(p), 3);

            let q = buri_rt_copy_block(p, None);
            assert_ne!(p, q, "a copy answered the block it was given");
            assert_eq!(buri_rt_rc(p), 3, "the copy took a reference on the source");
            assert_eq!(buri_rt_rc(q), 1, "a copy is not uniquely owned");
            assert_eq!(
                buri_rt_cap(q),
                64,
                "a copy did not keep the source's capacity"
            );
            for i in 0..64u64 {
                assert_eq!(
                    q.add(i as usize).read(),
                    (i % 251) as u8,
                    "a copy did not hold the source's bytes"
                );
            }

            buri_rt_free(q);
            buri_rt_decref(p, None);
            buri_rt_decref(p, None);
            buri_rt_decref(p, None);
        }
    }

    /// The copy glue is what makes the copy *deep*, and it is called on the
    /// **fresh** block: the walk's job is to replace the pointers the memcpy
    /// duplicated, which are in the new block and not in the old one.
    #[test]
    fn the_copy_glue_runs_on_the_new_block() {
        let p = buri_rt_alloc(32);
        let before = GLUE_CALLS.load(Ordering::Relaxed);
        // SAFETY: live, just allocated.
        unsafe {
            let q = buri_rt_copy_block(p, Some(counting_glue));
            assert_eq!(
                GLUE_CALLS.load(Ordering::Relaxed) - before,
                1,
                "the copy glue was not called"
            );
            buri_rt_free(q);
            buri_rt_free(p);
        }
    }

    /// A null block copies to a null block, which is what lets an `Option`'s
    /// niche and a static `Str`'s absent base need no test in the emitted walk.
    #[test]
    fn a_null_block_copies_to_null() {
        // SAFETY: null is an accepted argument.
        let q = unsafe { buri_rt_copy_block(std::ptr::null_mut(), None) };
        assert!(q.is_null());
    }

    /// An `IMMORTAL` block copies to an ordinary counted one.
    ///
    /// Right, and worth a case: the copy is a *new value*, and nothing about
    /// the original's immortality is a property of it. A copy that inherited
    /// the sentinel would be a block that could never be freed, once per
    /// literal that ever left a scope.
    #[test]
    fn an_immortal_block_copies_to_a_counted_one() {
        let p = buri_rt_alloc(16);
        // SAFETY: live, just allocated.
        unsafe {
            buri_rt_make_immortal(p);
            assert_eq!(buri_rt_rc(p), BURI_RT_IMMORTAL);
            let q = buri_rt_copy_block(p, None);
            assert_eq!(buri_rt_rc(q), 1);
            buri_rt_free(q);
            // Under Miri, restore `p`'s count and free it so Miri's leak check
            // stays clean. Under normal execution `buri_rt_make_immortal`
            // already removed `p` from `LIVE_*`, so freeing it again would
            // double-subtract under `BURI_HEAP_CHECK=1`.
            #[cfg(miri)]
            {
                (*header(p)).rc = 1;
                buri_rt_free(p);
            }
        }
    }

    /// **A `Str`'s `ptr` is rebased onto the copy.**
    ///
    /// `Str` is `{ base, ptr, len }` and `ptr` points *into* `base`, so a copy
    /// that replaced only the block would leave the value addressing the block
    /// the scope is about to unmap — a use-after-free that reads correctly
    /// until the pages go back, which is the worst kind.
    #[test]
    fn copying_a_str_rebases_the_pointer_into_the_copy() {
        let base = buri_rt_alloc(16);
        // SAFETY: live, just allocated, and sixteen bytes wide.
        unsafe { fill(base, 16) };
        let mut v = crate::value::BuriStr {
            base,
            // A view four bytes into its own block, which is what `slice` and
            // `splitOnce` hand back.
            ptr: base.wrapping_add(4).cast_const(),
            len: 8,
        };
        // SAFETY: `v` is a live, writable `BuriStr`.
        unsafe { buri_rt_copy_str((&raw mut v).cast::<u8>()) };
        assert_ne!(v.base, base, "the copy kept the source's block");
        assert_eq!(v.len, 8, "the copy changed the length");
        assert_eq!(
            v.ptr.addr() - v.base.addr(),
            4,
            "the copy did not keep the view's offset"
        );
        // SAFETY: the copy is live and this test holds the only reference.
        unsafe {
            for i in 0..8u64 {
                assert_eq!(v.ptr.add(i as usize).read(), (i + 4) as u8);
            }
            buri_rt_free(v.base);
            buri_rt_free(base);
        }
    }

    /// A `Str` with no base is a static — a literal, or the empty string — and
    /// is copied by being left alone.
    #[test]
    fn copying_a_static_str_leaves_it_alone() {
        static BYTES: [u8; 4] = [1, 2, 3, 4];
        let mut v = crate::value::BuriStr {
            base: std::ptr::null_mut(),
            ptr: BYTES.as_ptr(),
            len: 4,
        };
        // SAFETY: `v` is a live, writable `BuriStr`.
        unsafe { buri_rt_copy_str((&raw mut v).cast::<u8>()) };
        assert!(v.base.is_null());
        assert_eq!(v.ptr, BYTES.as_ptr(), "a static's bytes moved");
    }

    // -- the arena a thread is inside --------------------------------------

    /// **A scope serves the blocks its body allocates**, which is the half of
    /// G4's interim rule this slice lifts.
    ///
    /// Three claims: the block carries [`BURI_RT_CAP_ARENA`], the arena mapped
    /// pages for it, and the platform allocator was not involved — which the
    /// last assertion says by releasing the arena and finding the block's bytes
    /// gone with it rather than returned to `malloc`.
    #[test]
    fn a_scope_serves_the_blocks_its_body_allocates() {
        let _alone = arena_alone();
        let (live_before, released_before) = arena_stats();
        let a = buri_rt_alloc_arena_create();
        let outer = buri_rt_alloc_arena_enter(a);

        let p = buri_rt_alloc(128);
        // SAFETY: live, just allocated.
        unsafe {
            assert!(
                is_arena(header(p)),
                "a block inside a scope is not the scope's"
            );
            assert_eq!(
                buri_rt_cap(p),
                128,
                "the arena bit cost the block its capacity"
            );
            assert_eq!(buri_rt_rc(p), 1);
            fill(p, 128);
        }
        let (live_open, _) = arena_stats();
        assert_eq!(
            live_open - live_before,
            BURI_RT_ARENA_BLOCK as u64,
            "a block inside a scope mapped no pages"
        );

        // A block made *outside* the scope again is the platform's.
        let _ = buri_rt_alloc_arena_leave(outer);
        let q = buri_rt_alloc(128);
        // SAFETY: live, just allocated.
        unsafe {
            assert!(
                !is_arena(header(q)),
                "a block outside a scope was charged to one"
            );
            buri_rt_free(q);
        }

        // SAFETY: the only reference, and its pages are still mapped.
        unsafe { buri_rt_free(p) };
        let freed = buri_rt_alloc_arena_release(a);
        assert_eq!(freed, BURI_RT_ARENA_BLOCK as i64);
        let (live_after, released_after) = arena_stats();
        assert_eq!(live_after, live_before);
        assert_eq!(released_after - released_before, BURI_RT_ARENA_BLOCK as u64);
    }

    /// **Stepping out of every arena and back keeps the scope's window.**
    ///
    /// `core/alloc`'s `copyAcross` does exactly this around each actor
    /// crossing. Abandoning the window there made every crossing map a fresh
    /// 64 KiB block, which put a few microseconds and a quarter of a megabyte
    /// on each `sendMessage` inside a scope (buri-lang/buri#223).
    #[test]
    fn leaving_every_arena_and_coming_back_keeps_the_window() {
        // Stepping out of every arena is a crossing, which settles every copy
        // the process makes after it ([`CROSSED`]); the cases that assert a
        // copy is writable hold the marking latch, so this one does too and
        // puts the latch back. The latch first, as every case taking both does.
        let _latch = latch();
        let _alone = arena_alone();
        let _back = Uncrossed;
        let a = buri_rt_alloc_arena_create();
        let outer = buri_rt_alloc_arena_enter(a);
        let first = buri_rt_alloc(64);
        let (mapped, _) = arena_stats();

        let previous = buri_rt_alloc_arena_enter(-1);
        let heap = buri_rt_alloc(64);
        let _ = buri_rt_alloc_arena_leave(previous);
        let second = buri_rt_alloc(64);
        // SAFETY: all three are live, just allocated.
        unsafe {
            assert!(
                !is_arena(header(heap)),
                "a block outside every arena was the scope's"
            );
            assert!(
                is_arena(header(second)),
                "the scope stopped serving its blocks"
            );
            buri_rt_free(heap);
            buri_rt_free(second);
            buri_rt_free(first);
        }
        let (after, _) = arena_stats();
        assert_eq!(
            after, mapped,
            "coming back into the scope mapped another block"
        );

        let _ = buri_rt_alloc_arena_leave(outer);
        let _ = buri_rt_alloc_arena_release(a);
    }

    /// **The acceptance property, for a scope that answers a value**: the pages
    /// go back, and the platform heap is where it started.
    ///
    /// A megabyte of blocks inside the scope, one of them copied out, and then
    /// the release. `arena_bytes` back where it started is the pages; the live
    /// heap back where it started is the accounting — a block a scope served is
    /// not a leak, and `buri_rt_free`'s early return has to take it out of
    /// `live_blocks` on the way past or every scope in the process would look
    /// like one.
    #[test]
    fn a_returning_scope_gives_its_pages_back_and_leaks_nothing() {
        let _alone = arena_alone();
        let (live_before, released_before) = arena_stats();
        let before = own_tally();
        let live = |t: [u64; TALLY_WORDS]| {
            (
                t[ALLOCATED_BLOCKS] - t[FREED_BLOCKS],
                t[ALLOCATED_BYTES] - t[FREED_BYTES],
            )
        };

        let a = buri_rt_alloc_arena_create();
        let outer = buri_rt_alloc_arena_enter(a);
        let mut inside = Vec::new();
        for _ in 0..SCOPE_BLOCKS {
            let p = buri_rt_alloc(SCOPE_BLOCK_BYTES);
            // SAFETY: live, just allocated.
            unsafe { fill(p, 64) };
            inside.push(p);
        }
        // A block a scope served is **counted like any other while it is
        // alive**: a scope is not a way for sixteen megabytes to hide from the
        // leak checks.
        let with = own_tally();
        let counted = |i: usize| i128::from(with[i] - before[i]);
        assert_eq!(
            (counted(ALLOCATED_BLOCKS), counted(ALLOCATED_BYTES)),
            (SCOPE_BLOCKS as i128, SCOPE_TOTAL),
            "the blocks a scope served were not counted"
        );
        let (live_open, _) = arena_stats();
        assert!(
            live_open - live_before >= SCOPE_TOTAL as u64,
            "sixteen megabytes of blocks inside a scope mapped {} bytes",
            live_open - live_before
        );

        // The answer leaves the scope, and it leaves it as a copy.
        let _ = buri_rt_alloc_arena_leave(outer);
        // SAFETY: `inside[0]` is live and this test holds the only reference.
        let answer = unsafe { buri_rt_copy_block(inside[0], None) };
        // SAFETY: live, just allocated outside the scope.
        unsafe { assert!(!is_arena(header(answer)), "the copy landed in the arena") };

        for p in inside {
            // SAFETY: each is live and this is its last reference.
            unsafe { buri_rt_free(p) };
        }
        let freed = buri_rt_alloc_arena_release(a);
        assert!(freed >= SCOPE_TOTAL as i64);
        let (live_after, released_after) = arena_stats();
        assert_eq!(live_after, live_before, "the scope's pages did not go back");
        assert!(released_after - released_before >= SCOPE_TOTAL as u64);

        // And it is **uncounted on the way out**, even though nothing was
        // handed back to `malloc`: `buri_rt_free`'s early return does the
        // accounting before it sees the arena bit, or every scope in the
        // process would read as a leak.
        // SAFETY: the only reference to the copy.
        unsafe { buri_rt_free(answer) };
        assert_eq!(
            live(own_tally()),
            live(before),
            "a scope's blocks stayed live after it released them"
        );
    }

    /// **A scope's block never enters the platform allocator's free list.**
    ///
    /// The thread cache is what would have taken it — `buri_rt_free` files a
    /// small block on a thread-local list rather than calling `dealloc` — and
    /// handing it a block whose pages are about to be unmapped would be a
    /// use-after-free at the *next* allocation of that size, on a thread that
    /// had nothing to do with the scope. The test is that a block of exactly
    /// the size the arena served comes back from `malloc` and not from the
    /// arena's mappings after the release.
    #[test]
    fn a_scope_block_does_not_reach_the_thread_cache() {
        let _alone = arena_alone();
        let a = buri_rt_alloc_arena_create();
        let outer = buri_rt_alloc_arena_enter(a);
        let p = buri_rt_alloc(200);
        let inside = p.addr();
        // SAFETY: the only reference.
        unsafe { buri_rt_free(p) };
        let _ = buri_rt_alloc_arena_leave(outer);
        let _ = buri_rt_alloc_arena_release(a);

        let q = buri_rt_alloc(200);
        assert_ne!(
            q.addr(),
            inside,
            "a released arena's block came back from the cache"
        );
        // SAFETY: live, and the only reference.
        unsafe {
            assert!(!is_arena(header(q)));
            buri_rt_free(q);
        }
    }

    /// A bump allocator cannot grow what it handed out, so an arena block is
    /// grown by allocating, copying and abandoning — and the abandoned one is
    /// taken out of the live accounting rather than handed to `realloc`.
    #[test]
    fn growing_a_scope_block_allocates_a_new_one() {
        let _alone = arena_alone();
        let a = buri_rt_alloc_arena_create();
        let outer = buri_rt_alloc_arena_enter(a);
        let p = buri_rt_alloc(64);
        // SAFETY: live, just allocated, and the only reference.
        let grown = unsafe {
            fill(p, 64);
            buri_rt_incref(p);
            buri_rt_realloc(p, 256)
        };
        assert_ne!(grown, p, "an arena block was grown in place");
        // SAFETY: live.
        unsafe {
            assert!(
                is_arena(header(grown)),
                "a grown arena block left the arena"
            );
            assert_eq!(buri_rt_cap(grown), 256);
            assert_eq!(
                buri_rt_rc(grown),
                2,
                "the count did not travel with the value"
            );
            for i in 0..64u64 {
                assert_eq!(grown.add(i as usize).read(), (i % 251) as u8);
            }
            buri_rt_decref(grown, None);
            buri_rt_decref(grown, None);
        }
        let _ = buri_rt_alloc_arena_leave(outer);
        let _ = buri_rt_alloc_arena_release(a);
    }

    /// A shared arena block that grows stays shared, as a heap block does
    /// (`realloc_preserves_the_reserved_bit`). The grow allocates and copies,
    /// and that path once carried the count across and dropped the mark.
    #[test]
    fn growing_a_shared_scope_block_keeps_it_shared() {
        // Both locks, and that is a real interaction: with the marking latch
        // set, every new block is marked, and this case would pass whether or
        // not the grow carried the mark across. The latch first, as in
        // `the_arena_bit_and_the_mark_are_independent`: the other order
        // deadlocks against it when the tests share a process.
        let _latch = latch();
        let _alone = arena_alone();
        let a = buri_rt_alloc_arena_create();
        let outer = buri_rt_alloc_arena_enter(a);
        let p = buri_rt_alloc(16);
        // SAFETY: live, just allocated, and the only reference.
        let grown = unsafe {
            (*header(p)).cap |= BURI_RT_CAP_SHARED;
            buri_rt_realloc(p, 64)
        };
        // SAFETY: live.
        unsafe {
            assert!(
                is_arena(header(grown)),
                "a grown arena block left the arena"
            );
            assert_eq!(
                (*header(grown)).cap & BURI_RT_CAP_SHARED,
                BURI_RT_CAP_SHARED
            );
            assert_eq!(buri_rt_cap(grown), 64);
            buri_rt_decref(grown, None);
        }
        let _ = buri_rt_alloc_arena_leave(outer);
        let _ = buri_rt_alloc_arena_release(a);
    }

    /// Scopes nest, and `arenaLeave` puts back exactly what `arenaEnter`
    /// answered — including "there was no scope", which is what makes the
    /// encoding a biased handle rather than a handle.
    #[test]
    fn scopes_nest_and_leave_puts_back_what_enter_answered() {
        let _alone = arena_alone();
        assert!(current_arena().is_none(), "a test began inside a scope");
        let outer_arena = buri_rt_alloc_arena_create();
        let inner_arena = buri_rt_alloc_arena_create();

        let none = buri_rt_alloc_arena_enter(outer_arena);
        assert_eq!(none, 0, "the encoding of `no arena` is not zero");
        assert_eq!(current_arena(), Some(outer_arena));

        let was_outer = buri_rt_alloc_arena_enter(inner_arena);
        assert_eq!(current_arena(), Some(inner_arena));

        let _ = buri_rt_alloc_arena_leave(was_outer);
        assert_eq!(
            current_arena(),
            Some(outer_arena),
            "leaving the inner scope lost the outer"
        );

        let _ = buri_rt_alloc_arena_leave(none);
        assert!(
            current_arena().is_none(),
            "leaving the outer scope left one behind"
        );

        let _ = buri_rt_alloc_arena_release(inner_arena);
        let _ = buri_rt_alloc_arena_release(outer_arena);
    }

    /// A **retired** scope serves nothing: the request goes to the platform
    /// allocator, which is the same quiet answer a stale handle gets from
    /// `buri_rt_alloc_arena_allocate`. A body that handed its `Scoped` back out
    /// and allocated through it afterwards is the shape.
    #[test]
    fn a_retired_scope_serves_no_blocks() {
        let _alone = arena_alone();
        let a = buri_rt_alloc_arena_create();
        let _ = buri_rt_alloc_arena_release(a);
        let outer = buri_rt_alloc_arena_enter(a);
        let p = buri_rt_alloc(48);
        // SAFETY: live, just allocated.
        unsafe {
            assert!(!is_arena(header(p)), "a retired scope served a block");
            buri_rt_free(p);
        }
        let _ = buri_rt_alloc_arena_leave(outer);
    }

    /// **The arena is a property of the thread, not of the process.** A second
    /// thread inside no scope allocates from the platform heap while this one
    /// is inside one — which is what makes a scope per request safe, and what
    /// makes a task started inside a scope allocate on the heap.
    #[test]
    fn a_scope_belongs_to_this_thread_and_no_other() {
        let _alone = arena_alone();
        let a = buri_rt_alloc_arena_create();
        let outer = buri_rt_alloc_arena_enter(a);
        let mine = buri_rt_alloc(80);
        // SAFETY: live, just allocated.
        unsafe { assert!(is_arena(header(mine))) };

        let elsewhere = std::thread::spawn(|| {
            assert!(
                current_arena().is_none(),
                "a fresh thread began inside a scope"
            );
            let p = buri_rt_alloc(80);
            // SAFETY: live, just allocated on this thread.
            let charged = unsafe { is_arena(header(p)) };
            // SAFETY: the only reference.
            unsafe { buri_rt_free(p) };
            charged
        })
        .join();
        assert_eq!(
            elsewhere.ok(),
            Some(false),
            "another thread was inside this scope"
        );

        // SAFETY: the only reference.
        unsafe { buri_rt_free(mine) };
        let _ = buri_rt_alloc_arena_leave(outer);
        let _ = buri_rt_alloc_arena_release(a);
    }

    // -- G3's mark, and what a copy inherits of it --------------------------

    /// **A copied-out value's mark is its own, not its source's.**
    ///
    /// The acceptance asks that a copy's mark reflect its *post*-copy
    /// reachability, and this is what that means given G3: the mark is answered
    /// per program by the latch, and the copy is a fresh allocation that goes
    /// through `finish` like any other — so it asks the latch again rather than
    /// inheriting a bit. A source marked because it had crossed a task boundary
    /// does not hand that history to a copy that stays where it was made.
    ///
    /// Both directions, because either alone would pass for the wrong reason:
    /// with the latch cold a copy of a marked block is **unmarked**, and with
    /// the latch set a copy is marked whatever the source was.
    #[test]
    fn a_copy_asks_the_latch_again_rather_than_inheriting_a_mark() {
        let _latch = latch();
        assert!(
            !values_may_cross_tasks(),
            "the silent answer is the safe one"
        );

        // A source with the mark set by hand, as a value that had crossed a
        // task boundary would carry it.
        let source = buri_rt_alloc(64);
        // SAFETY: live, just allocated.
        unsafe {
            (*header(source)).cap |= BURI_RT_CAP_SHARED;
            assert_eq!(count_and_mark(source), (1, true));

            let cold = buri_rt_copy_block(source, None);
            assert_eq!(
                count_and_mark(cold),
                (1, false),
                "a copy that stays task-local inherited its source's mark"
            );
            assert_eq!(buri_rt_cap(cold), 64, "the mark cost the copy its capacity");
            // And it is therefore eligible for the in-place write its source is
            // not, which is the whole practical consequence of the bit.
            assert_eq!(buri_rt_unique_cap(cold), Some(64));
            assert_eq!(buri_rt_unique_cap(source), None);
            buri_rt_free(cold);
        }

        share_now();
        // SAFETY: live.
        unsafe {
            let warm = buri_rt_copy_block(source, None);
            assert_eq!(
                count_and_mark(warm),
                (1, true),
                "a copy in a program whose values cross tasks came back cold"
            );
            buri_rt_free(warm);

            // An *unmarked* source in the same program copies to a marked
            // block too: the question is the program's, not the block's.
            (*header(source)).cap &= BURI_RT_CAP_MASK;
            let second = buri_rt_copy_block(source, None);
            assert_eq!(count_and_mark(second), (1, true));
            buri_rt_free(second);
        }

        forget_values_may_cross_tasks();
        // SAFETY: the only reference.
        unsafe { buri_rt_free(source) };
    }

    /// **A marked heap copy is settled, and copying it again shares it**
    /// (buri-lang/buri#223). An unmarked copy is neither, and a settled block
    /// is never unique.
    #[test]
    fn a_marked_copy_settles_and_its_next_copy_shares_it() {
        let _latch = latch();
        let source = buri_rt_alloc(64);
        // SAFETY: live, just allocated.
        unsafe {
            let cold = buri_rt_copy_block(source, None);
            assert!(!is_settled(header(cold)), "an unmarked copy settled");
            assert_eq!(buri_rt_unique_cap(cold), Some(64));
            buri_rt_free(cold);
        }

        share_now();
        // SAFETY: live.
        unsafe {
            let first = buri_rt_copy_block(source, None);
            assert_ne!(first, source);
            assert!(
                is_settled(header(first)),
                "a marked heap copy did not settle"
            );
            assert_eq!(buri_rt_cap(first), 64, "the bit cost the copy its capacity");
            (*header(first)).cap &= !BURI_RT_CAP_SHARED;
            assert_eq!(
                buri_rt_unique_cap(first),
                None,
                "a settled block was unique"
            );
            (*header(first)).cap |= BURI_RT_CAP_SHARED;

            let second = buri_rt_copy_block(first, None);
            assert_eq!(
                second, first,
                "a settled block was copied rather than shared"
            );
            assert_eq!(buri_rt_rc(first), 2);
            buri_rt_decref(second, None);
            buri_rt_decref(first, None);
        }
        forget_values_may_cross_tasks();
        // SAFETY: the only reference.
        unsafe { buri_rt_free(source) };
    }

    /// **A push onto a settled list copies it**, even when the caller holds its
    /// only reference.
    ///
    /// The push would otherwise write a pointer into a block the runtime may
    /// share, and the pointer may be to a block in an arena. This holds every
    /// licence `append_dest` uses to refusing a settled block, including one
    /// that lets a marked block be written in place.
    #[test]
    fn a_push_onto_a_settled_list_copies_it() {
        let _latch = latch();
        share_now();
        let source = buri_rt_alloc(64);
        // SAFETY: live, just allocated, and nothing else holds `settled`.
        unsafe {
            let settled = buri_rt_copy_block(source, None);
            assert!(is_settled(header(settled)));
            assert_eq!(buri_rt_rc(settled), 1);
            let item = 7i64;
            let mut out = crate::value::BuriList {
                ptr: std::ptr::null_mut(),
                len: 0,
            };
            crate::list::buri_rt_list_push(
                settled,
                1,
                (&raw const item).cast(),
                8,
                None,
                &raw mut out,
            );
            assert_ne!(out.ptr, settled, "a push wrote into a settled block");
            assert_eq!(
                buri_rt_rc(settled),
                1,
                "the push kept a count on the settled block"
            );
            buri_rt_decref(out.ptr, None);
            buri_rt_decref(settled, None);
        }
        forget_values_may_cross_tasks();
        // SAFETY: the only reference.
        unsafe { buri_rt_free(source) };
    }

    /// **A copy into an arena does not settle**, even in a marked program: it
    /// is in the arena the bit promises it is not.
    #[test]
    fn a_copy_into_an_arena_does_not_settle() {
        // Both locks, in `the_arena_bit_and_the_mark_are_independent`'s order.
        let _latch = latch();
        let _alone = arena_alone();
        share_now();
        let source = buri_rt_alloc(64);
        let a = buri_rt_alloc_arena_create();
        let outer = buri_rt_alloc_arena_enter(a);
        // SAFETY: live, just allocated.
        unsafe {
            let inside = buri_rt_copy_block(source, None);
            assert!(is_arena(header(inside)));
            assert!(!is_settled(header(inside)), "an arena copy settled");
            buri_rt_free(inside);
        }
        let _ = buri_rt_alloc_arena_leave(outer);
        let _ = buri_rt_alloc_arena_release(a);
        forget_values_may_cross_tasks();
        // SAFETY: the only reference.
        unsafe { buri_rt_free(source) };
    }

    /// **The two flag bits are independent, and neither costs the other its
    /// meaning.**
    ///
    /// This case holds *both* locks, and it holds them because it claims the
    /// two mechanisms interact — which G4's
    /// note about `arena_alone` says is the only reason to. The claim is that
    /// they interact in exactly one place and no other: `buri_rt_unique_cap`
    /// answers on `CAP_SHARED` and is blind to `CAP_ARENA`, so a scope's block
    /// in an ordinary program is uniquely owned and eligible for the in-place
    /// write, and the same block in a program whose values may cross tasks is
    /// not. The capacity reads back under either.
    #[test]
    fn the_arena_bit_and_the_mark_are_independent() {
        let _latch = latch();
        let _alone = arena_alone();
        assert!(
            !values_may_cross_tasks(),
            "the silent answer is the safe one"
        );
        let a = buri_rt_alloc_arena_create();
        let outer = buri_rt_alloc_arena_enter(a);

        // Cold: the scope's block is the scope's, and is unique.
        let cold = buri_rt_alloc(72);
        // SAFETY: live, just allocated.
        unsafe {
            assert!(
                is_arena(header(cold)),
                "a block inside a scope is not the scope's"
            );
            assert!(
                !is_shared(header(cold)),
                "an unmarked program marked a block"
            );
            assert_eq!(
                buri_rt_cap(cold),
                72,
                "the arena bit cost the block its capacity"
            );
            assert_eq!(
                buri_rt_unique_cap(cold),
                Some(72),
                "the arena bit was read as the multi-threaded mark"
            );
            buri_rt_free(cold);
        }

        // Latched: both bits, and the uniqueness test refuses.
        share_now();
        let warm = buri_rt_alloc(72);
        // SAFETY: live, just allocated.
        unsafe {
            assert!(
                is_arena(header(warm)),
                "a block inside a scope is not the scope's"
            );
            assert!(
                is_shared(header(warm)),
                "a block inside a scope escaped the mark"
            );
            assert_eq!(
                buri_rt_cap(warm),
                72,
                "two flags cost the block its capacity"
            );
            assert_eq!(
                buri_rt_unique_cap(warm),
                None,
                "a marked block passed the unique test"
            );
            buri_rt_free(warm);
        }

        let _ = buri_rt_alloc_arena_leave(outer);
        let _ = buri_rt_alloc_arena_release(a);
        forget_values_may_cross_tasks();
    }

    /// **A scope reuses the block the last scope gave back**, which is the
    /// difference between the feature and a pessimisation.
    ///
    /// Without the pool, a scope is an `mmap` and a `munmap` — 2.4 µs a scope
    /// measured, and 2.2× the run time of the same program without scopes over
    /// 500,000 of them. With it, the common path makes no system call at all.
    ///
    /// The assertion is the address: a second scope that mapped its own block
    /// would get one the kernel chose, and this one gets the block the first
    /// scope was using.
    #[test]
    fn a_scope_takes_the_block_the_last_one_gave_back() {
        let _alone = arena_alone();
        // Drain whatever other cases left, so the first scope below maps
        // rather than pops and the addresses are this case's own.
        arena_pool(Vec::clear);

        let first = buri_rt_alloc_arena_create();
        let outer = buri_rt_alloc_arena_enter(first);
        let p = buri_rt_alloc(64);
        let was = p.addr();
        // SAFETY: the only reference.
        unsafe { buri_rt_free(p) };
        let _ = buri_rt_alloc_arena_leave(outer);
        let _ = buri_rt_alloc_arena_release(first);

        let second = buri_rt_alloc_arena_create();
        let outer = buri_rt_alloc_arena_enter(second);
        let q = buri_rt_alloc(64);
        assert_eq!(q.addr(), was, "a scope mapped a block the pool was holding");
        // SAFETY: the only reference.
        unsafe { buri_rt_free(q) };
        let _ = buri_rt_alloc_arena_leave(outer);
        let _ = buri_rt_alloc_arena_release(second);
    }

    /// The pool is **bounded**, and past the bound a release is a `munmap`.
    ///
    /// Nine standard blocks in one arena: eight go to the pool and the ninth
    /// goes back to the kernel, so the pool holds what it says it holds and a
    /// scope that took a megabyte does not leave a megabyte behind.
    #[test]
    fn the_arena_pool_is_bounded() {
        let _alone = arena_alone();
        arena_pool(Vec::clear);
        let a = buri_rt_alloc_arena_create();
        let outer = buri_rt_alloc_arena_enter(a);
        // One allocation just under a block each time, so each takes a block
        // of its own and none of them shares a window.
        let mut held = Vec::new();
        for _ in 0..(ARENA_POOL_MAX + 1) {
            held.push(buri_rt_alloc((BURI_RT_ARENA_BLOCK - 64) as u64));
        }
        for p in held {
            // SAFETY: each is live and this is its last reference.
            unsafe { buri_rt_free(p) };
        }
        let _ = buri_rt_alloc_arena_leave(outer);
        let _ = buri_rt_alloc_arena_release(a);
        assert_eq!(
            arena_pool(|pool| pool.len()),
            ARENA_POOL_MAX,
            "the pool kept more or fewer blocks than it says it does"
        );
        arena_pool(Vec::clear);
    }

    /// **A pooled block holds the last scope's bytes**, so the zeroing
    /// allocator has to zero it.
    ///
    /// The un-pooled case is why this is easy to get wrong: a mapping fresh
    /// from the kernel is zero-filled and an arena's window only moves forward,
    /// so before the pool existed `alloc_zeroed` in a scope could be a bump and
    /// nothing else — and it was.
    #[test]
    fn a_zeroed_block_in_a_scope_is_zero_even_out_of_the_pool() {
        let _alone = arena_alone();
        arena_pool(Vec::clear);

        let first = buri_rt_alloc_arena_create();
        let outer = buri_rt_alloc_arena_enter(first);
        let p = buri_rt_alloc(64);
        // SAFETY: live, sixty-four writable bytes, and the only reference.
        unsafe {
            fill(p, 64);
            buri_rt_free(p);
        }
        let _ = buri_rt_alloc_arena_leave(outer);
        let _ = buri_rt_alloc_arena_release(first);

        let second = buri_rt_alloc_arena_create();
        let outer = buri_rt_alloc_arena_enter(second);
        let q = buri_rt_alloc_zeroed(64);
        // SAFETY: live, just allocated.
        unsafe {
            for i in 0..64usize {
                assert_eq!(
                    q.add(i).read(),
                    0,
                    "a zeroed block came back with byte {i} set"
                );
            }
            buri_rt_free(q);
        }
        let _ = buri_rt_alloc_arena_leave(outer);
        let _ = buri_rt_alloc_arena_release(second);
        arena_pool(Vec::clear);
    }

    // === G5 end ============================================================

    // === G3 begin: the marking latch =======================================

    /// **The latch is the whole of the marking policy**, and it is tested here
    /// rather than only in `rt.rs` because it is a property of this file and
    /// `rt.rs` is not compiled without `net`.
    ///
    /// Four claims: the artifact's statement alone marks nothing, nothing is
    /// marked before sharing begins, everything is after it — a block made
    /// before it included, which is what lets sharing begin at the first
    /// fan-out rather than at startup (buri-lang/buri#243) — and the capacity
    /// a marked block reports is still the byte count it was asked for, which
    /// is what keeps the release glue's `cap / stride` walk and
    /// `buri_rt_free`'s layout recovery honest on a marked block.
    #[test]
    fn sharing_marks_every_block_including_the_ones_before_it() {
        let _latch = latch();
        assert!(
            !values_may_cross_tasks(),
            "the silent answer is the safe one"
        );
        let before = buri_rt_alloc(96);
        // SAFETY: live, just allocated.
        assert_eq!(unsafe { count_and_mark(before) }, (1, false));

        buri_rt_values_may_cross_tasks();
        assert!(values_may_cross_tasks());
        // SAFETY: live.
        unsafe {
            assert_eq!(
                count_and_mark(before),
                (1, false),
                "the statement alone marked a block"
            );
            assert_eq!(buri_rt_unique_cap(before), Some(96));
        }

        begin_sharing();
        // Idempotent: sharing begins once, and never ends.
        share_now();
        // SAFETY: live.
        unsafe {
            assert_eq!(
                count_and_mark(before),
                (1, true),
                "a block made before sharing began was still counted plainly"
            );
            assert_eq!(
                buri_rt_unique_cap(before),
                None,
                "a marked block passed the unique test"
            );
            // Its count is the atomic arm's now, and still exact.
            buri_rt_incref(before);
            assert_eq!(count_and_mark(before), (2, true));
            buri_rt_decref(before, None);
        }

        for payload in [0u64, 1, 8, BURI_RT_GROWTH_FLOOR, 4096] {
            let p = buri_rt_alloc(payload);
            // SAFETY: live, just allocated under the latch.
            unsafe {
                assert_eq!(
                    count_and_mark(p),
                    (1, true),
                    "a {payload}-byte block was not marked"
                );
                assert_eq!(
                    buri_rt_cap(p),
                    payload,
                    "the mark cost the block its capacity"
                );
                assert_eq!(
                    buri_rt_unique_cap(p),
                    None,
                    "a marked block passed the unique test"
                );
                buri_rt_free(p);
            }
            let z = buri_rt_alloc_zeroed(payload);
            // SAFETY: live, just allocated under the latch.
            unsafe {
                assert_eq!(
                    count_and_mark(z),
                    (1, true),
                    "a zeroed block was not marked"
                );
                buri_rt_free(z);
            }
        }

        // SAFETY: the only reference.
        unsafe { buri_rt_free(before) };
        forget_values_may_cross_tasks();
        assert!(!values_may_cross_tasks());
    }

    /// The count of a marked block is exact under many threads, with no
    /// scheduler in the way.
    ///
    /// `rt.rs`'s `the_count_of_a_marked_block_is_exact_under_every_thread` is
    /// the same claim through the thread pool; this one is the same claim
    /// through `std::thread`, so that it is asserted in the build that has no
    /// `net` and therefore no pool at all.
    #[test]
    fn a_marked_count_is_exact_under_many_threads() {
        #[derive(Clone, Copy)]
        struct SendPtr(*mut u8);
        // SAFETY: shared block outlives the thread scope and uses atomic refcounts.
        unsafe impl Send for SendPtr {}
        unsafe impl Sync for SendPtr {}

        let _latch = latch();
        const THREADS: usize = if cfg!(miri) { 3 } else { 8 };
        const ROUNDS: usize = if cfg!(miri) { 20 } else { 2000 };
        share_now();
        let p = buri_rt_alloc(32);
        // SAFETY: live, just allocated under the latch.
        assert_eq!(unsafe { count_and_mark(p) }, (1, true));
        let shared = SendPtr(p);
        std::thread::scope(|scope| {
            for _ in 0..THREADS {
                scope.spawn(move || {
                    let shared = shared;
                    for _ in 0..ROUNDS {
                        // SAFETY: the block outlives this scope, and every
                        // increment is matched by the decrement below it.
                        unsafe {
                            buri_rt_incref(shared.0);
                            buri_rt_decref(shared.0, None);
                        }
                    }
                });
            }
        });
        // SAFETY: still live at whatever the counts left it.
        assert_eq!(
            unsafe { count_and_mark(p) },
            (1, true),
            "a reference operation was lost: the marked arm is not atomic",
        );
        // SAFETY: the only reference.
        unsafe { buri_rt_free(p) };
        forget_values_may_cross_tasks();
    }

    // === G3 end ============================================================
}
