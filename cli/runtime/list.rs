//! `core/list`, natively — the entries that are a block copy.
//!
//! # Why the element type arrives as two extra parameters
//!
//! `[T]` is one block of `n` elements at their own stride, and the runtime does
//! not know `T`. Two things follow, and both are passed in rather than looked
//! up:
//!
//! * **`stride`** — `middle::layout` computes it, so it is a compile-time
//!   constant at every call site and costs an immediate operand.
//! * **`retain`** — the per-element function that increfs whatever counted
//!   pointers one element holds, or **null** when the element type holds none,
//!   which is the common case (`[Int]`, `[U8]`, a struct of scalars). It exists
//!   because `lib.rs` §3 says a result is owned: a `[Str]` built by copying
//!   another one's bytes has `n` new references to `n` blocks, and something has
//!   to take them. `middle::rc` assumes exactly this — "a runtime intrinsic
//!   borrows its arguments and returns a fresh count" (`rc.rs:98`) — so a
//!   runtime that copied without retaining would produce a use-after-free the
//!   moment the source list was dropped.
//!
//! Both backends generate the retain glue the same way they already generate
//! the release glue (`stencil/glue.rs`'s `Helper::Elems`,
//! `llvm/emit.rs::release_elems_glue`), so this is a symmetric addition rather
//! than a new mechanism. [`Release`] is that same release, reaching the C
//! boundary as a parameter for the one caller that needs it: a store the
//! runtime keeps and later writes over.
//!
//! The pair is appended **after** the flattened Buri arguments and before the
//! out-pointer, uniformly across every entry in this file, so the emitter is one
//! rule — spread the arguments, append the element pair, append the
//! out-pointer — rather than a parameter order remembered per symbol.
//!
//! # What is not here, and why
//!
//! * **Everything taking a closure** — `map`, `filter`, `fold`, `any`, `all`,
//!   `find`, `findIndex`, `count`, `sortBy` and the `Ctx` variants. A Buri
//!   closure is `{ code, env }` where `code` is a thunk whose signature is the
//!   *flattened* one of its own element type, so calling one from C would mean
//!   synthesizing a call whose parameter list depends on `T`. That is a
//!   backend's job by construction, and both backends emit the loop directly.
//! * **`zip` and `flatten`.** `zip` builds a `[(A, B)]`, whose element layout —
//!   the offset of the second field after alignment — is `middle::layout`'s
//!   answer and not a function of the two strides. `flatten` reads a `[[T]]`,
//!   whose elements are `BuriList` descriptors pointing at blocks of a stride
//!   this call does not carry. Both are one more descriptor parameter away and
//!   neither is needed by the conformance corpus that the native set runs, so
//!   they are named here rather than half-built.

use crate::BURI_OK;
use crate::memory::{
    buri_rt_alloc, buri_rt_cap, buri_rt_claim_unique, buri_rt_grown_capacity, buri_rt_unclaim,
};
use crate::value::BuriList;

/// The per-element retain: increfs the counted pointers inside one element, in
/// place. Null where the element type holds none.
pub type Retain = Option<unsafe extern "C" fn(*mut u8)>;

/// The per-value release: decrefs the counted pointers inside one value, in
/// place. Null where the type holds none.
///
/// The same C shape as [`Retain`] and a name of its own, because the two are
/// never interchangeable: one takes a reference and the other gives one back.
/// **Nothing in this file takes one.** A `core/list` entry holds no value past
/// the call it was made in, so it has nothing to give back; `ui.rs`'s graph
/// does, and that is the one caller (`runtime_table.rs`'s `Extra::Owned`).
pub type Release = Option<unsafe extern "C" fn(*mut u8)>;

/// The discriminant `list.get` answers for an index outside the list.
/// `.None` is `Option`'s only non-success arm; see `text.rs`'s `BURI_ABSENT`.
const BURI_ABSENT: i32 = 0;

/// `copy_nonoverlapping` without a call to `memcpy` for copies of 64 bytes or
/// less, which most element and short-string copies are.
///
/// # Safety
/// As [`std::ptr::copy_nonoverlapping`].
#[inline(always)]
pub(crate) unsafe fn copy_small(src: *const u8, dst: *mut u8, n: usize) {
    // SAFETY: the caller promises both ranges.
    unsafe {
        if n > 64 {
            std::ptr::copy_nonoverlapping(src, dst, n);
        } else {
            up_to_64(src, dst, n);
        }
    }
}

/// [`copy_small`] without a call up to 128 bytes, as two [`up_to_64`]s: a
/// replace's copy of a list of up to 16 words, such as a row of nine `Int`s.
/// Only the replace copies take it. Raising [`copy_small`] itself to 128
/// cost revcomp 71% and bfs_grid 26%.
///
/// # Safety
/// As [`std::ptr::copy_nonoverlapping`].
#[inline(always)]
pub(crate) unsafe fn copy_up_to_128(src: *const u8, dst: *mut u8, n: usize) {
    // SAFETY: the caller promises both ranges; each half stays inside them.
    unsafe {
        if n > 128 {
            std::ptr::copy_nonoverlapping(src, dst, n);
        } else if n > 64 {
            up_to_64(src, dst, 64);
            up_to_64(src.add(64), dst.add(64), n.wrapping_sub(64));
        } else {
            up_to_64(src, dst, n);
        }
    }
}

/// [`copy_small`] for ranges that may overlap, as `std::ptr::copy`.
///
/// # Safety
/// As [`std::ptr::copy`].
#[inline(always)]
pub(crate) unsafe fn move_small(src: *const u8, dst: *mut u8, n: usize) {
    // SAFETY: the caller promises both ranges.
    unsafe {
        if n > 64 {
            std::ptr::copy(src, dst, n);
        } else {
            up_to_64(src, dst, n);
        }
    }
}

/// Moves the `n` bytes at `at` up by `by`, as `std::ptr::copy(at, at + by,
/// n)`, without a call: [`up_to_64`] a step at a time from the top. Each
/// step reads its bytes before it writes them, and writes only over bytes a
/// step above has read or the gap the move opens, so the steps below are
/// untouched. A loop of short steps, for the few elements a node of a tree
/// holds; a long move belongs to `memmove`.
///
/// # Safety
/// `[at, at + n + by)` is writable.
#[inline(always)]
pub(crate) unsafe fn shift_up(at: *mut u8, n: usize, by: usize) {
    let mut rest = n;
    // SAFETY: each step stays inside `[at, at + n + by)`.
    unsafe {
        while rest > 64 {
            rest = rest.wrapping_sub(64);
            up_to_64(at.add(rest), at.add(rest.wrapping_add(by)), 64);
        }
        up_to_64(at, at.add(by), rest);
    }
}

/// Sixteen bytes in one vector register, so that a 16-byte word is one load
/// and one store. A `u128` is a pair of general registers, and LLVM moves it
/// as two words.
#[cfg(target_arch = "aarch64")]
type Wide = std::arch::aarch64::uint8x16_t;
#[cfg(target_arch = "x86_64")]
type Wide = std::arch::x86_64::__m128i;
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
type Wide = u128;

/// Copies `n <= 64` bytes. Each size class reads both ends of the range in
/// words that may overlap in the middle, and reads everything before it
/// writes, so the ranges may overlap.
///
/// # Safety
/// As [`std::ptr::copy`], with `n <= 64`.
#[inline(always)]
unsafe fn up_to_64(src: *const u8, dst: *mut u8, n: usize) {
    use std::mem::MaybeUninit;
    use std::ptr::{read_unaligned as get, write_unaligned as put};
    // SAFETY: each read and write stays inside `[0, n)` of its range; copying
    // through `MaybeUninit<T>` preserves uninitialized padding bytes and
    // pointer provenance without triggering invalid-value UB.
    unsafe {
        let (from, to) = (src.add(n), dst.add(n));
        if n >= 32 {
            let (a, b) = (
                get(src.cast::<MaybeUninit<Wide>>()),
                get(src.add(16).cast::<MaybeUninit<Wide>>()),
            );
            let (c, d) = (
                get(from.sub(32).cast::<MaybeUninit<Wide>>()),
                get(from.sub(16).cast::<MaybeUninit<Wide>>()),
            );
            put(dst.cast::<MaybeUninit<Wide>>(), a);
            put(dst.add(16).cast::<MaybeUninit<Wide>>(), b);
            put(to.sub(32).cast::<MaybeUninit<Wide>>(), c);
            put(to.sub(16).cast::<MaybeUninit<Wide>>(), d);
        } else if n >= 16 {
            let (a, b) = (
                get(src.cast::<MaybeUninit<Wide>>()),
                get(from.sub(16).cast::<MaybeUninit<Wide>>()),
            );
            put(dst.cast::<MaybeUninit<Wide>>(), a);
            put(to.sub(16).cast::<MaybeUninit<Wide>>(), b);
        } else if n >= 8 {
            let (a, b) = (
                get(src.cast::<MaybeUninit<u64>>()),
                get(from.sub(8).cast::<MaybeUninit<u64>>()),
            );
            put(dst.cast::<MaybeUninit<u64>>(), a);
            put(to.sub(8).cast::<MaybeUninit<u64>>(), b);
        } else if n >= 4 {
            let (a, b) = (
                get(src.cast::<MaybeUninit<u32>>()),
                get(from.sub(4).cast::<MaybeUninit<u32>>()),
            );
            put(dst.cast::<MaybeUninit<u32>>(), a);
            put(to.sub(4).cast::<MaybeUninit<u32>>(), b);
        } else if n > 0 {
            // The middle byte of three, or the last of two.
            let mid = usize::from(n > 1);
            let (a, b, c) = (
                src.cast::<MaybeUninit<u8>>().read(),
                src.add(mid).cast::<MaybeUninit<u8>>().read(),
                from.sub(1).cast::<MaybeUninit<u8>>().read(),
            );
            dst.cast::<MaybeUninit<u8>>().write(a);
            dst.add(mid).cast::<MaybeUninit<u8>>().write(b);
            to.sub(1).cast::<MaybeUninit<u8>>().write(c);
        }
    }
}

/// `write_bytes(dst, 0, n)` without a call to `memset` for 64 bytes or less,
/// which most short lists' blocks are. Each size class writes both ends of
/// the range in words that may overlap in the middle, as [`up_to_64`] does.
///
/// # Safety
/// `dst` covers `n` writable bytes.
#[inline(always)]
pub(crate) unsafe fn zero_small(dst: *mut u8, n: usize) {
    use std::ptr::write_unaligned as put;
    // SAFETY: each write stays inside `[0, n)`; a `Wide` of zero bytes is a
    // valid value of every type it names.
    unsafe {
        if n > 64 {
            return std::ptr::write_bytes(dst, 0, n);
        }
        let zero: Wide = std::mem::zeroed();
        let end = dst.add(n);
        if n >= 32 {
            put(dst.cast::<Wide>(), zero);
            put(dst.add(16).cast::<Wide>(), zero);
            put(end.sub(32).cast::<Wide>(), zero);
            put(end.sub(16).cast::<Wide>(), zero);
        } else if n >= 16 {
            put(dst.cast::<Wide>(), zero);
            put(end.sub(16).cast::<Wide>(), zero);
        } else if n >= 8 {
            put(dst.cast::<u64>(), 0);
            put(end.sub(8).cast::<u64>(), 0);
        } else if n >= 4 {
            put(dst.cast::<u32>(), 0);
            put(end.sub(4).cast::<u32>(), 0);
        } else if n > 0 {
            // The middle byte of three, or the last of two.
            *dst = 0;
            *dst.add(usize::from(n > 1)) = 0;
            *end.sub(1) = 0;
        }
    }
}

/// Copy `count` elements from `src` to `dst` and take a reference on each.
///
/// # Safety
/// `src` and `dst` must each cover `count * stride` bytes and must not overlap;
/// `retain`, where non-null, must be the retain glue for the element type.
pub(crate) unsafe fn copy_retaining(
    dst: *mut u8,
    src: *const u8,
    count: usize,
    stride: usize,
    retain: Retain,
) {
    if count == 0 || stride == 0 {
        return;
    }
    // SAFETY: the caller promises both ranges and that they are disjoint.
    unsafe { copy_small(src, dst, count.saturating_mul(stride)) };
    let Some(retain) = retain else { return };
    for i in 0..count {
        // SAFETY: `i * stride` is inside the destination just written.
        unsafe { retain(dst.add(i.saturating_mul(stride))) }
    }
}

/// The element count of a list `n + add` long, or an `integer overflow`
/// abort past what an `Int` counts: `length()` answers an `Int`, and the
/// release backend relies on bit 63 of a count being clear. Only a list of
/// zero-sized elements gets that long; any other runs out of memory first.
#[inline]
fn grown_count(n: usize, add: usize) -> usize {
    match n.checked_add(add) {
        Some(total) if total <= i64::MAX as usize => total,
        _ => crate::abort::buri_rt_abort_overflow(),
    }
}

/// [`block`], for a copy of the `copied` bytes of a list that couldn't be
/// changed in place, which `BURI_RT_COUNTS` counts (`counts.rs`).
#[inline]
pub(crate) fn copied_block(count: usize, stride: usize, copied: usize) -> BuriList {
    if count == 0 || stride == 0 {
        return block(count, stride);
    }
    BuriList {
        ptr: crate::memory::alloc_copy((count.saturating_mul(stride)) as u64, copied),
        len: count as u64,
    }
}

/// A fresh block of `count` elements, or the null descriptor when there are
/// none. An empty `[T]` allocates nothing, which is what makes `list.empty`
/// free.
#[inline]
pub(crate) fn block(count: usize, stride: usize) -> BuriList {
    if count == 0 || stride == 0 {
        return BuriList {
            ptr: std::ptr::null_mut(),
            len: count as u64,
        };
    }
    let ptr = buri_rt_alloc((count.saturating_mul(stride)) as u64);
    BuriList {
        ptr,
        len: count as u64,
    }
}

/// Where the `add` new elements of an append go, with the prefix already
/// there: in-place growth, and the two fallbacks under it.
///
/// Three outcomes, in the order they are tried:
///
///  1. **In place.** The block is claimed as uniquely owned ([`buri_rt_claim_unique`]), has
///     the headroom, and — for an element type holding references — the slots
///     about to be written are [spare](#spare-slots). Nothing is copied and
///     nothing is allocated: the elements are written past the end and the
///     block takes one more reference, which the *result* holds. The caller's
///     own reference is untouched, so the `decref` the compiler already emits
///     for it — this runtime borrows its arguments (`rc.rs`'s header) — leaves
///     the result uniquely owned and the next append in a loop takes this path
///     again.
///  2. **Grown.** Uniquely owned but out of capacity, or with those slots not
///     spare: a fresh block with [`regrown_capacity`] bytes, doubled where
///     it was out of room, so the *next* append takes path 1 and a loop of
///     `n` appends allocates O(log n) times rather than O(n). For an element type holding references
///     the bytes past the copied prefix are zeroed, which is what makes them
///     spare.
///  3. **Exact.** Shared, immortal, or empty: exactly what the result needs.
///
/// # Why paths 1 and 2 are unobservable
///
/// The uniqueness half is [`buri_rt_claim_unique`]'s doc comment: `rc == 1` means
/// one observable value, every alias of it carries the same `len`, and a write
/// at `len` or beyond is therefore invisible to all of them. A `[T]` is never a
/// view (`value.rs`), so there is no second descriptor into the same block at a
/// different offset to worry about.
///
/// # Spare slots
///
/// An element type holding counted references (`retain` non-null) needs two
/// more things, because the generated release glue for a `[T]` block walks
/// **`cap / stride`** elements (`stencil/glue.rs`'s `Helper::Elems`,
/// `llvm/emit.rs`'s `Job::ReleaseElems`) and so does the copy glue beside it:
///
///  * **Headroom holds no garbage.** Path 2 zeroes every byte past the copied
///    prefix, and both walks skip an element whose bytes are all zero. That
///    skip is exact rather than a guess: a reference is a non-null pointer, so
///    an all-zero element holds none, whether it is headroom or a value such as
///    `.None` that really was pushed.
///  * **Nothing owned is written over.** A slot past one descriptor's end can
///    hold an element a *longer*, now-dead descriptor put there, and the block
///    still owns that reference. Path 1 therefore writes only over all-zero
///    slots — which hold no reference, by the same argument — and otherwise
///    takes path 2, whose copy leaves the old element with the old block, to be
///    released when it dies.
///
/// A null `retain` needs neither: scalar bytes hold nothing to release, and no
/// glue walks a block of them.
///
/// # Safety
/// `ptr` covers `n * stride` bytes and is null or a live payload pointer;
/// `retain`, where non-null, is the retain glue for the element type.
///
/// Inline, with paths 2 and 3 out of line: path 1 calls nothing, so its caller
/// saves no registers for it, and the two that allocate pay for their own.
#[inline(always)]
unsafe fn append_dest(
    ptr: *const u8,
    n: usize,
    add: usize,
    stride: usize,
    retain: Retain,
) -> BuriList {
    let total = grown_count(n, add);
    if stride == 0 || total == 0 {
        return BuriList {
            ptr: std::ptr::null_mut(),
            len: total as u64,
        };
    }
    let needed = total.saturating_mul(stride) as u64;
    if !ptr.is_null() {
        // SAFETY: the caller promises a live payload pointer. A claim takes
        // the result's reference before `spare` reads a slot, so on a marked
        // block no other thread can write there in between.
        if let Some(cap) = unsafe { buri_rt_claim_unique(ptr) } {
            let used = n.saturating_mul(stride);
            // SAFETY: when `cap >= needed` the slots `[n, total)` are inside
            // the block, and `spare` reads no further.
            let fits = cap >= needed
                && (retain.is_none()
                    || unsafe { spare(ptr.add(used), add.saturating_mul(stride)) });
            if fits {
                // The claimed reference is the result's.
                return BuriList {
                    ptr: ptr.cast_mut(),
                    len: total as u64,
                };
            }
            // SAFETY: claimed just above, and not written through.
            return unsafe { append_grown(ptr, n, total, stride, cap, retain) };
        }
    }
    // SAFETY: forwarded.
    unsafe { append_exact(ptr, n, total, stride, retain) }
}

/// The capacity of the copy a block held once moves to, when it needs
/// `needed` bytes and has `cap`: doubled where the block is out of room, and
/// the same where it had room but the slots past its end weren't spare.
///
/// The second case is a step after a longer, now-dead list wrote past this
/// one's end. Doubling there grew the block on every such step, however
/// little it held: a loop that pushed onto a list and then dropped the
/// longer one took the machine's memory within a few thousand steps.
pub(crate) fn regrown_capacity(needed: u64, cap: u64) -> u64 {
    if cap >= needed {
        cap
    } else {
        buri_rt_grown_capacity(needed, cap)
    }
}

/// [`append_dest`]'s path 2: the claimed block of `cap` bytes has no room, so
/// the claim goes back and the prefix moves to a grown block.
///
/// # Safety
/// As [`append_dest`], with `ptr` claimed and not written through, and
/// `stride` and `total` not zero.
#[inline(never)]
unsafe fn append_grown(
    ptr: *const u8,
    n: usize,
    total: usize,
    stride: usize,
    cap: u64,
    retain: Retain,
) -> BuriList {
    let needed = total.saturating_mul(stride) as u64;
    let capacity = regrown_capacity(needed, cap);
    if crate::memory::may_be_mapped(capacity) {
        // SAFETY: forwarded.
        return unsafe { append_mapped(ptr, n, total, stride, cap, capacity, retain) };
    }
    // SAFETY: the caller claimed it and wrote nothing through it.
    unsafe { buri_rt_unclaim(ptr) };
    // SAFETY: forwarded.
    unsafe { roomy_copy(ptr, n, total, stride, capacity, retain, false) }
}

/// [`append_grown`] to a `capacity` large enough to be mapped. Where the
/// claimed block is mapped and every slot past its end is spare, it grows in
/// place over its reserve, and the claim is the result's. Otherwise the
/// prefix moves to a block asked for as a growing one, and the block it left
/// is [outgrown](crate::memory::outgrown).
///
/// # Safety
/// As [`append_grown`], with `capacity` its grown capacity.
#[inline(never)]
unsafe fn append_mapped(
    ptr: *const u8,
    n: usize,
    total: usize,
    stride: usize,
    cap: u64,
    capacity: u64,
    retain: Retain,
) -> BuriList {
    let used = n.saturating_mul(stride);
    let mapped = crate::memory::may_be_mapped(cap);
    // SAFETY: the caller claimed it, so this is its only reference; the
    // slots `spare` reads are inside the block.
    if mapped
        && (retain.is_none()
            || unsafe { spare(ptr.add(used), (cap as usize).saturating_sub(used)) })
        && unsafe { crate::memory::grow_in_place(ptr.cast_mut(), capacity, retain.is_some()) }
    {
        return BuriList {
            ptr: ptr.cast_mut(),
            len: total as u64,
        };
    }
    // SAFETY: the caller claimed it and wrote nothing through it; a block of
    // `cap` bytes or more is a live one.
    unsafe {
        buri_rt_unclaim(ptr);
        if mapped {
            crate::memory::outgrown(ptr.cast_mut());
        }
    }
    let (fresh, zeros_from) = crate::memory::alloc_growing(capacity);
    // SAFETY: as [`roomy_copy`]'s. The zeroing stops where the block already
    // reads as zeros.
    unsafe {
        copy_retaining(fresh, ptr, n, stride, retain);
        if retain.is_some() {
            let dirty = (buri_rt_cap(fresh) as usize).min(zeros_from);
            zero_small(fresh.add(used), dirty.saturating_sub(used));
        }
    }
    BuriList {
        ptr: fresh,
        len: total as u64,
    }
}

/// A fresh block of `capacity >= total * stride` bytes holding the `n`
/// elements at `ptr`, with the bytes past them zeroed where the element type
/// holds references, so that they are [spare](append_dest#spare-slots).
/// `shared` says the list couldn't be changed in place, so the block is a copy
/// `BURI_RT_COUNTS` counts.
///
/// # Safety
/// `ptr` covers `n * stride` bytes and is null or a live payload pointer;
/// `retain`, where non-null, is the element type's retain glue.
#[inline(always)]
pub(crate) unsafe fn roomy_copy(
    ptr: *const u8,
    n: usize,
    total: usize,
    stride: usize,
    capacity: u64,
    retain: Retain,
    shared: bool,
) -> BuriList {
    let used = n.saturating_mul(stride);
    let fresh = if shared {
        crate::memory::alloc_copy(capacity, used)
    } else {
        buri_rt_alloc(capacity)
    };
    // SAFETY: a fresh block of at least `total` elements, disjoint from the
    // source, which covers its own `n` elements. The zeroing runs to the
    // capacity the header records, because that is what the walks read.
    unsafe {
        copy_retaining(fresh, ptr, n, stride, retain);
        if retain.is_some() {
            let headroom = (buri_rt_cap(fresh) as usize).saturating_sub(used);
            zero_small(fresh.add(used), headroom);
        }
    }
    BuriList {
        ptr: fresh,
        len: total as u64,
    }
}

/// [`append_dest`]'s path 3: exactly `total` elements, the prefix copied in.
///
/// # Safety
/// As [`append_dest`], with `stride` and `total` not zero.
#[inline(never)]
unsafe fn append_exact(
    ptr: *const u8,
    n: usize,
    total: usize,
    stride: usize,
    retain: Retain,
) -> BuriList {
    let out = copied_block(total, stride, n.saturating_mul(stride));
    // SAFETY: a fresh block of `total` elements, disjoint from the source.
    unsafe { copy_retaining(out.ptr, ptr, n, stride, retain) };
    out
}

/// Whether the `bytes` at `at` are all zero: a [spare](append_dest#spare-slots)
/// run of slots, which holds no reference and may be written over.
///
/// # Safety
/// `at` covers `bytes` readable bytes.
#[inline(always)]
pub(crate) unsafe fn spare(at: *const u8, bytes: usize) -> bool {
    if bytes <= 64 {
        // SAFETY: forwarded.
        return unsafe { bits_up_to_64(at, bytes) } == 0;
    }
    // SAFETY: the caller promises the range.
    let bytes = unsafe { std::slice::from_raw_parts(at, bytes) };
    // A word at a time: OR-ing whole chunks lets the loop vectorise.
    let (words, rest) = bytes.as_chunks::<8>();
    let any = words
        .iter()
        .fold(0u64, |acc, w| acc | u64::from_ne_bytes(*w));
    any == 0 && rest.iter().all(|b| *b == 0)
}

/// The OR of the `n <= 64` bytes at `at`, read as [`up_to_64`] reads them:
/// both ends of the range in words that may overlap in the middle. An
/// element's slot is one range of a few words, so this is a handful of loads
/// where a loop over the words took a few instructions for each.
///
/// # Safety
/// `at` covers `n <= 64` readable bytes.
#[inline(always)]
unsafe fn bits_up_to_64(at: *const u8, n: usize) -> u128 {
    use std::ptr::read_unaligned as get;
    // SAFETY: each read stays inside `[0, n)`.
    unsafe {
        let end = at.add(n);
        if n >= 32 {
            get(at.cast::<u128>())
                | get(at.add(16).cast::<u128>())
                | get(end.sub(32).cast::<u128>())
                | get(end.sub(16).cast::<u128>())
        } else if n >= 16 {
            get(at.cast::<u128>()) | get(end.sub(16).cast::<u128>())
        } else if n >= 8 {
            u128::from(get(at.cast::<u64>()) | get(end.sub(8).cast::<u64>()))
        } else if n >= 4 {
            u128::from(get(at.cast::<u32>()) | get(end.sub(4).cast::<u32>()))
        } else if n > 0 {
            u128::from(*at | *at.add(n / 2) | *end.sub(1))
        } else {
            0
        }
    }
}

/// `list.get(self, index) -> Option<T>` — `stride` bytes into `out`.
///
/// # Safety
/// `ptr` covers `len * stride` bytes; `out` covers `stride` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_list_get(
    ptr: *const u8,
    len: u64,
    index: i64,
    stride: u64,
    retain: Retain,
    out: *mut u8,
) -> i32 {
    if index < 0 || (index as u64) >= len || ptr.is_null() {
        return BURI_ABSENT;
    }
    let at = (index as u64).saturating_mul(stride) as usize;
    // SAFETY: `at` is inside the block, and `out` covers one element.
    unsafe { copy_retaining(out, ptr.add(at), 1, stride as usize, retain) };
    BURI_OK
}

/// `list.concat(self, ctx, other) -> [T]`.
///
/// # Safety
/// Both ranges cover their `len * stride` bytes; `out` is writable and aligned
/// for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_list_concat(
    ptr: *const u8,
    len: u64,
    optr: *const u8,
    olen: u64,
    stride: u64,
    retain: Retain,
    out: *mut BuriList,
) {
    let (a, b, s) = (len as usize, olen as usize, stride as usize);
    // SAFETY: the caller promises the receiver's range; `append_dest` leaves
    // the first `a` elements in place, however it got them there.
    let result = unsafe { append_dest(ptr, a, b, s, retain) };
    // SAFETY: the destination has room for `a + b` elements and the second
    // source covers its own count.
    //
    // The two ranges are disjoint, including on the in-place path. The only
    // way `optr` lands inside the receiver's block is `xs.concat(ctx, xs)` with
    // both arguments borrowing one value, and then `a == b`, so the
    // destination `[a, a + b)` begins exactly where the source `[0, b)` ends.
    // Two descriptors of *different* lengths over one block do exist — that is
    // what an in-place append produces — but each of them holds a count, so the
    // in-place path's `rc == 1` excludes the case.
    unsafe {
        if !result.ptr.is_null() {
            copy_retaining(result.ptr.add(a.saturating_mul(s)), optr, b, s, retain);
        }
        out.write(result);
    }
}

/// `list.push(self, ctx, item) -> [T]`.
///
/// `[T]` is immutable *in the language*; the implementation writes past the end
/// of a block nothing else can see, which is [`append_dest`]'s three paths. The
/// result is a new value either way.
///
/// The item arrives through a pointer for the same reason a `Str` result does:
/// `lib.rs` §2 rule 1 flattens an aggregate parameter into leaves, and a
/// generic `T` has no leaf list this signature could name. The caller spills it
/// to a stack slot and passes the address, which is one store it would have
/// made anyway. The item's counts are the caller's to hand over
/// (`rc.rs`'s `TAKEN_NATIVELY`), so it moves in without a retain.
///
/// # Safety
/// `ptr` covers `len * stride` bytes; `item` covers `stride` readable bytes
/// and the call owns its counts; `out` is writable and aligned for a
/// [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_list_push(
    ptr: *const u8,
    len: u64,
    item: *const u8,
    stride: u64,
    retain: Retain,
    out: *mut BuriList,
) {
    let (n, s) = (len as usize, stride as usize);
    // [`append_dest`]'s path 1, written out so that it ends in the item's copy:
    // it calls nothing else, and a long item's `memcpy` is its tail call, so
    // the push saves no registers. Paths 2 and 3 are out of line. Where the
    // receiver is uniquely owned this allocates nothing, which is why an
    // accumulate-in-a-loop `push` is amortized O(1).
    if s != 0 && !ptr.is_null() {
        // SAFETY: the caller promises a live payload pointer.
        if let Some(cap) = unsafe { buri_rt_claim_unique(ptr) } {
            let used = n.saturating_mul(s);
            // SAFETY: when `cap` covers `used + s` bytes, the slot at `used`
            // is inside the block.
            let fits = cap >= used.saturating_add(s) as u64
                && (retain.is_none() || unsafe { spare(ptr.add(used), s) });
            if !fits {
                // SAFETY: claimed just above, and not written through.
                return unsafe { push_grown(ptr, n, item, s, cap, retain, out) };
            }
            // SAFETY: the claimed reference is the result's; the slot is
            // inside the block, and `item` is a stack slot the caller
            // spilled, so it cannot be inside it.
            unsafe {
                out.write(BuriList {
                    ptr: ptr.cast_mut(),
                    len: (n as u64).wrapping_add(1),
                });
                copy_small(item, ptr.cast_mut().add(used), s);
            }
            return;
        }
    }
    // SAFETY: forwarded.
    unsafe { push_fresh(ptr, n, item, s, retain, out) }
}

/// [`buri_rt_list_push`], then the release of the list it was handed: the
/// slow path of a dev build's push that the release follows (the stencil
/// backend's `push/*/dies`), as one call so that the push in place keeps no
/// value alive across a call and saves no registers.
///
/// # Safety
/// As [`buri_rt_list_push`], with the caller owning a count of `ptr`'s block,
/// and `release` as [`buri_rt_decref`]'s glue for it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_list_push_dies(
    ptr: *const u8,
    len: u64,
    item: *const u8,
    stride: u64,
    retain: Retain,
    out: *mut BuriList,
    release: Option<extern "C" fn(*mut u8)>,
) {
    // SAFETY: forwarded.
    unsafe {
        buri_rt_list_push(ptr, len, item, stride, retain, out);
        crate::memory::buri_rt_decref(ptr.cast_mut(), release);
    }
}

/// [`buri_rt_list_push`] onto a claimed block with no room: [`append_dest`]'s
/// path 2, then the item.
///
/// # Safety
/// As [`buri_rt_list_push`], with `ptr` claimed and not written through, and
/// `stride` not zero.
#[inline(never)]
unsafe fn push_grown(
    ptr: *const u8,
    n: usize,
    item: *const u8,
    stride: usize,
    cap: u64,
    retain: Retain,
    out: *mut BuriList,
) {
    // SAFETY: forwarded; the grown block has room for `n + 1` elements, and
    // `item` is outside it.
    unsafe {
        let result = append_grown(ptr, n, n.saturating_add(1), stride, cap, retain);
        copy_small(item, result.ptr.add(n.saturating_mul(stride)), stride);
        out.write(result);
    }
}

/// [`buri_rt_list_push`] onto a block it can't claim, or none: an empty
/// element, or a fresh block, then the item.
///
/// The fresh block has twice the room the result needs, and at least 64
/// bytes, as a block grown from one exactly that size would; [`append_dest`]'s
/// path 3 gives exactly what the result needs. A list built by pushes starts
/// with a push onto the empty list, and an exact block there had no room for
/// the second push, which copied it to a grown block. Most lists built that
/// way are short, so that copy came on about a third of all pushes. Twice the
/// room rather than 64 bytes alone, because 64 bytes hold one element of 48:
/// a list of three of those was copied twice.
///
/// # Safety
/// As [`buri_rt_list_push`].
#[inline(never)]
unsafe fn push_fresh(
    ptr: *const u8,
    n: usize,
    item: *const u8,
    stride: usize,
    retain: Retain,
    out: *mut BuriList,
) {
    let total = grown_count(n, 1);
    if stride == 0 {
        // SAFETY: the caller promises `out`.
        unsafe {
            out.write(BuriList {
                ptr: std::ptr::null_mut(),
                len: total as u64,
            })
        };
        return;
    }
    let needed = total.saturating_mul(stride) as u64;
    let capacity = buri_rt_grown_capacity(needed, needed);
    // SAFETY: forwarded; the fresh block has room for `total` elements, and
    // `item` is outside it.
    unsafe {
        let result = roomy_copy(ptr, n, total, stride, capacity, retain, true);
        copy_small(item, result.ptr.add(n.saturating_mul(stride)), stride);
        out.write(result);
    }
}

/// `list.reverse(self, ctx) -> [T]`.
///
/// # Safety
/// `ptr` covers `len * stride` bytes; `out` is writable and aligned for a
/// [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_list_reverse(
    ptr: *const u8,
    len: u64,
    stride: u64,
    retain: Retain,
    out: *mut BuriList,
) {
    let (n, s) = (len as usize, stride as usize);
    let result = block(n, s);
    if !result.ptr.is_null() {
        // Pointers that step, one down the source and one up the result,
        // rather than offsets multiplied out each element.
        let (mut from, mut to) = (
            ptr.wrapping_add(n.wrapping_sub(1).wrapping_mul(s)),
            result.ptr,
        );
        for _ in 0..n {
            // SAFETY: `from` and `to` are elements of their own `n`-element
            // blocks; past the last one they are only stepped, never used.
            unsafe { copy_retaining(to, from, 1, s, retain) };
            from = from.wrapping_sub(s);
            to = to.wrapping_add(s);
        }
    }
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(result) }
}

/// `list.slice(self, ctx, start, end) -> [T]`, clamped at both ends.
///
/// A list slice **copies**, unlike a string slice: `slice` is `Allocator`-bounded
/// in `list.buri:120` and pure in `str.buri:26`, which is the language saying
/// which of the two is a view.
///
/// # Safety
/// As [`buri_rt_list_reverse`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_list_slice(
    ptr: *const u8,
    len: u64,
    start: i64,
    end: i64,
    stride: u64,
    retain: Retain,
    out: *mut BuriList,
) {
    let n = len as usize;
    let s = stride as usize;
    let from = start.max(0).min(len as i64) as usize;
    let to = end.max(0).min(len as i64).max(from as i64) as usize;
    let count = to.saturating_sub(from).min(n.saturating_sub(from));
    let result = block(count, s);
    // SAFETY: `from + count <= n`, so the source range is inside the block.
    unsafe {
        if !ptr.is_null() {
            copy_retaining(
                result.ptr,
                ptr.add(from.saturating_mul(s)),
                count,
                s,
                retain,
            );
        }
        out.write(result);
    }
}

/// The size in bytes past which [`buri_rt_list_repeat`] fills by doubling
/// copies ([`repeat_doubling`]). A shorter repeat copies its item into each
/// place: doubling's setup and its separate retain walk cost a two-element
/// `[Str]` 19 instructions more, and 6 more even out of line unless the short
/// path returns before it.
const DOUBLED_FROM: usize = 256;

/// A repeat of `n` elements of `s` bytes, past [`DOUBLED_FROM`] in all: the
/// item goes in the first place, and then the places filled so far are
/// copied over the next as many, doubling them each time, so the fill is a
/// few wide copies rather than one copy an element. Out of line, so a short
/// repeat compiles as it would alone.
///
/// # Safety
/// As [`buri_rt_list_repeat`], with `n * s` past [`DOUBLED_FROM`].
#[inline(never)]
unsafe fn repeat_doubling(item: *const u8, n: usize, s: usize, retain: Retain, out: *mut BuriList) {
    let result = block(n, s);
    let total = n.saturating_mul(s);
    // SAFETY: the block holds `total` bytes; the first copy reads the
    // caller's item, and each later one reads the filled prefix and writes
    // past it, so no copy overlaps itself.
    unsafe {
        copy_small(item, result.ptr, s);
        let mut filled = s;
        while filled < total {
            let more = filled.min(total.saturating_sub(filled));
            std::ptr::copy_nonoverlapping(result.ptr, result.ptr.add(filled), more);
            filled = filled.saturating_add(more);
        }
    }
    if let Some(retain) = retain {
        for i in 0..n {
            // SAFETY: `i * s` is inside the block just filled.
            unsafe { retain(result.ptr.add(i.saturating_mul(s))) }
        }
    }
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(result) }
}

/// `list.repeat(ctx, item, times) -> [T]`. A non-positive count is empty.
///
/// # Safety
/// `item` covers `stride` readable bytes; `out` is writable and aligned for a
/// [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_list_repeat(
    item: *const u8,
    times: i64,
    stride: u64,
    retain: Retain,
    out: *mut BuriList,
) {
    let n = times.max(0) as usize;
    let s = stride as usize;
    if n.saturating_mul(s) > DOUBLED_FROM {
        // SAFETY: as this function's own contract.
        return unsafe { repeat_doubling(item, n, s, retain, out) };
    }
    let result = block(n, s);
    for i in 0..n {
        // SAFETY: `i * s` is inside the `n`-element block just allocated.
        unsafe { copy_retaining(result.ptr.add(i.saturating_mul(s)), item, 1, s, retain) };
    }
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(result) }
}

/// `list.range(ctx, start, end) -> [Int]` — half-open, empty when `end <=
/// start`. `Int` is `i64`, so the stride is fixed and no descriptor is needed.
///
/// # Safety
/// `out` is writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_list_range(start: i64, end: i64, out: *mut BuriList) {
    let count = end.saturating_sub(start).max(0) as usize;
    let result = block(count, 8);
    if count > 0 {
        // SAFETY: the block holds `count` `i64`s, and the payload is 16-aligned
        // so every slot is aligned.
        let slots = unsafe { std::slice::from_raw_parts_mut(result.ptr.cast::<i64>(), count) };
        // `start + i` stays below `end` for every `i` under `count`, so the
        // add never wraps, and the loop is free to fill several slots a step.
        for (i, slot) in slots.iter_mut().enumerate() {
            *slot = start.wrapping_add(i as i64);
        }
    }
    // SAFETY: the caller promises a writable, aligned destination.
    unsafe { out.write(result) }
}

// ---------------------------------------------------------------------------
// The closure trampoline
// ---------------------------------------------------------------------------
//
// The header above says why nothing that takes a closure is in this file: "a
// Buri closure is `{ code, env }` where `code` is a thunk whose signature is
// the *flattened* one of its own element type, so calling one from C would mean
// synthesizing a call whose parameter list depends on `T`".
//
// That sentence is still true, and [`StepEntry`] is the way around it rather
// than an exception to it. The runtime does not call the closure; it calls a
// **function the backend generated at the call site**, where `T` is known, and
// hands it three pointers and a number — its own opaque state, which item this
// is, one element in, one element out. Nothing about the element type crosses
// but its stride, which is what every other entry in this file already takes.
//
// The user of [`StepEntry`] is `buri_rt_host_tasks_parallel` (`rt.rs`), and it
// is the reason the type is shaped this way. `map` itself is **not** routed
// here: both backends open-code that loop, and an indirect call per element is
// slower than the instructions it would replace.

/// The generated C-ABI entry thunk one step is reached through.
///
/// `state` is the backend's own record — a closure's `{ code, env }`, and
/// whatever else that backend needs to enter Buri code — and is never read
/// here. `arg` points at one source element at `in_stride`; `out` at where its
/// answer goes, at `out_stride`. Both are the element's *memory* layout, which
/// is what a stride describes.
///
/// `index` is **which item this is**, and it is a parameter rather than
/// something the thunk could work out. `effect Tasks` promises that the step
/// receives its item's own index (`sources/effect.buri`), and the caller is the
/// only side that knows one: the runtime drives the walk, so only the runtime
/// can say where in it a given call is. Deriving it inside the thunk would mean
/// dividing `arg - base` by the stride, which needs a base the record does not
/// carry and which stops being true the moment a scheduler hands out elements
/// out of order — which is exactly what `Tasks.parallel` becomes.
///
/// It is on **every** step and not only the ones that want it, so that there is
/// one C signature at this boundary rather than one per key: a closure that
/// takes no index has a thunk that ignores the register.
///
/// The step **owns** what it is handed and answers a fresh count: the thunk
/// takes its own reference on `arg`'s element before entering Buri code, and
/// what it writes through `out` belongs to the block being built. That is
/// `middle/rc.rs`'s "a call through a function value owns its arguments",
/// settled on the side of the boundary that knows the type — which is why there
/// is no `retain` parameter here beside the strides.
pub type StepEntry = unsafe extern "C" fn(state: *mut u8, index: u64, arg: *const u8, out: *mut u8);

#[cfg(test)]
mod tests {
    use super::*;

    /// A clear of every length up to past 64 zeroes exactly its range, at
    /// every alignment, and leaves the bytes either side of it alone.
    #[test]
    fn a_clear_zeroes_its_range_and_nothing_either_side() {
        for at in 0..16 {
            for len in 0..=80 {
                let mut buf = vec![0xAB_u8; at + len + 16];
                // SAFETY: `buf` covers `at + len` bytes.
                unsafe { zero_small(buf.as_mut_ptr().add(at), len) };
                let zeroed = buf.iter().enumerate().all(|(i, &b)| {
                    let inside = (at..at + len).contains(&i);
                    b == if inside { 0 } else { 0xAB }
                });
                assert!(zeroed, "{len} bytes at {at}: {buf:?}");
            }
        }
    }

    /// A run is spare only when every byte is zero, at any length and with
    /// the one non-zero byte anywhere in it.
    #[test]
    fn a_run_is_spare_only_when_every_byte_is_zero() {
        for len in 0..40 {
            let mut run = vec![0u8; len];
            // SAFETY: `run` covers `len` bytes.
            assert!(unsafe { spare(run.as_ptr(), len) }, "{len} zeros");
            for at in 0..len {
                run[at] = 1;
                // SAFETY: as above.
                assert!(
                    !unsafe { spare(run.as_ptr(), len) },
                    "{len} bytes, a one at {at}"
                );
                run[at] = 0;
            }
        }
    }

    #[test]
    fn a_range_is_half_open() {
        let mut out = BuriList {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
        // SAFETY: `out` is a live local.
        unsafe { buri_rt_list_range(2, 5, &raw mut out) };
        assert_eq!(out.len, 3);
        // SAFETY: three `i64`s were just written there.
        let got: Vec<i64> = (0..3)
            .map(|i| unsafe { out.ptr.add(i * 8).cast::<i64>().read() })
            .collect();
        assert_eq!(got, vec![2, 3, 4]);
        // SAFETY: a fresh block with one reference.
        unsafe { crate::memory::buri_rt_free(out.ptr) };

        // SAFETY: `out` is a live local.
        unsafe { buri_rt_list_range(5, 2, &raw mut out) };
        assert_eq!(out.len, 0);
        assert!(out.ptr.is_null(), "an empty list allocates nothing");
    }

    #[test]
    fn a_slice_clamps_rather_than_aborting() {
        let src: [i64; 4] = [10, 20, 30, 40];
        let mut out = BuriList {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
        // SAFETY: `src` covers four `i64`s and `out` is a live local.
        unsafe {
            buri_rt_list_slice(src.as_ptr().cast(), 4, -3, 99, 8, None, &raw mut out);
        }
        assert_eq!(out.len, 4);
        // SAFETY: four `i64`s were just written there.
        let got: Vec<i64> = (0..4)
            .map(|i| unsafe { out.ptr.add(i * 8).cast::<i64>().read() })
            .collect();
        assert_eq!(got, vec![10, 20, 30, 40]);
        // SAFETY: a fresh block with one reference.
        unsafe { crate::memory::buri_rt_free(out.ptr) };
    }

    /// One `push` per iteration over a uniquely-owned list allocates O(log n)
    /// times, not O(n): amortized O(1).
    ///
    /// The loop is the shape a Buri `loop { .. continue(acc.push(c, i), ..) }`
    /// compiles to: the caller holds one reference, hands it to `push`
    /// borrowed, and drops it after — so the count seen here is `1` on entry
    /// and `2` on exit, and the `decref` standing in for the compiler's brings
    /// it back to `1`.
    #[test]
    fn a_unique_push_grows_in_place() {
        let mut acc = BuriList {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
        let mut allocations = 0u32;
        for i in 0i64..1000 {
            let mut out = BuriList {
                ptr: std::ptr::null_mut(),
                len: 0,
            };
            // SAFETY: `acc` is this test's own live list and `i` is a live
            // local of the element's stride.
            unsafe {
                buri_rt_list_push(
                    acc.ptr,
                    acc.len,
                    (&raw const i).cast(),
                    8,
                    None,
                    &raw mut out,
                );
            }
            if out.ptr != acc.ptr {
                allocations += 1;
            }
            // The compiler's own `decref` of the argument, which is what makes
            // the result unique again.
            // SAFETY: `acc` holds one reference, or is the null descriptor.
            unsafe { crate::memory::buri_rt_decref(acc.ptr, None) };
            acc = out;
        }
        assert_eq!(acc.len, 1000);
        // SAFETY: a thousand `i64`s were written there in order.
        let got: Vec<i64> = (0..1000)
            .map(|i| unsafe { acc.ptr.add(i * 8).cast::<i64>().read() })
            .collect();
        assert_eq!(got, (0..1000).collect::<Vec<i64>>());
        // Doubling from a 64-byte floor over 8000 bytes: eight growths, plus
        // the first allocation. A linear implementation would report 1000.
        assert!(
            allocations <= 12,
            "one push per element allocated {allocations} times"
        );
        // SAFETY: the last reference. Whether the *process* leaked is
        // `cli/tests/native/runtime.rs`'s question and not this one: the
        // counters are global and `cargo test` runs these in parallel, so a
        // reading taken here would be a reading of every other test as well.
        unsafe { crate::memory::buri_rt_free(acc.ptr) };
    }

    /// Nine pushes onto `[]`, so the list has headroom: 72 bytes in a 128-byte
    /// block. The caller holds the only reference.
    fn nine() -> BuriList {
        let mut acc = BuriList {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
        for i in 0i64..9 {
            let mut out = BuriList {
                ptr: std::ptr::null_mut(),
                len: 0,
            };
            // SAFETY: `acc` is the caller's own live list.
            unsafe {
                buri_rt_list_push(
                    acc.ptr,
                    acc.len,
                    (&raw const i).cast(),
                    8,
                    None,
                    &raw mut out,
                );
                crate::memory::buri_rt_decref(acc.ptr, None);
            }
            acc = out;
        }
        acc
    }

    /// Issue #222: a push loop over a **marked** list grows in place too, as
    /// it does in a program that starts an actor.
    #[test]
    fn a_unique_push_onto_a_marked_list_grows_in_place() {
        let _latch = crate::memory::latch();
        crate::memory::share_now();
        let mut acc = BuriList {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
        let mut allocations = 0u32;
        for i in 0i64..1000 {
            let mut out = BuriList {
                ptr: std::ptr::null_mut(),
                len: 0,
            };
            // SAFETY: as in `a_unique_push_grows_in_place`.
            unsafe {
                buri_rt_list_push(
                    acc.ptr,
                    acc.len,
                    (&raw const i).cast(),
                    8,
                    None,
                    &raw mut out,
                );
                crate::memory::buri_rt_decref(acc.ptr, None);
            }
            if out.ptr != acc.ptr {
                allocations += 1;
            }
            acc = out;
        }
        // SAFETY: a live block.
        assert!(
            unsafe { crate::memory::count_and_mark(acc.ptr) }.1,
            "the list was not marked"
        );
        // SAFETY: a thousand `i64`s were written there in order.
        let got: Vec<i64> = (0..1000)
            .map(|i| unsafe { acc.ptr.add(i * 8).cast::<i64>().read() })
            .collect();
        assert_eq!(got, (0..1000).collect::<Vec<i64>>());
        assert!(
            allocations <= 12,
            "a marked push loop allocated {allocations} times"
        );
        // SAFETY: the last reference.
        unsafe { crate::memory::buri_rt_free(acc.ptr) };
        crate::memory::forget_values_may_cross_tasks();
    }

    /// Eight threads push onto **one marked list they all borrow**, which is
    /// a `Tasks.parallel` step pushing onto its closure's list. Each reads a
    /// count of one, and at most one may write in place.
    ///
    /// Each answer must be the list and that thread's own element, the list
    /// must read as before, and at most one answer may share its block.
    #[test]
    fn threads_pushing_onto_one_borrowed_marked_list_each_get_their_own_element() {
        #[derive(Clone, Copy)]
        struct SendPtr(*mut u8);
        // SAFETY: used only to pass shared immutable/owned test pointers across scoped threads.
        unsafe impl Send for SendPtr {}
        unsafe impl Sync for SendPtr {}

        const THREADS: usize = if cfg!(miri) { 3 } else { 8 };
        const ROUNDS: usize = if cfg!(miri) { 2 } else { 2000 };
        let _latch = crate::memory::latch();
        crate::memory::share_now();
        for _round in 0..ROUNDS {
            let base = nine();
            let start = std::sync::Barrier::new(THREADS);
            let (ptr, len) = (SendPtr(base.ptr), base.len);
            let answers: Vec<(SendPtr, u64)> = std::thread::scope(|s| {
                let handles: Vec<_> = (0..THREADS)
                    .map(|t| {
                        let start = &start;
                        s.spawn(move || {
                            let ptr = ptr;
                            let item = 100 + t as i64;
                            let mut out = BuriList {
                                ptr: std::ptr::null_mut(),
                                len: 0,
                            };
                            start.wait();
                            // SAFETY: `base` outlives the scope, and this
                            // thread borrows it without a count.
                            unsafe {
                                buri_rt_list_push(
                                    ptr.0.cast_const(),
                                    len,
                                    (&raw const item).cast(),
                                    8,
                                    None,
                                    &raw mut out,
                                );
                            }
                            (SendPtr(out.ptr), out.len)
                        })
                    })
                    .collect();
                handles.into_iter().map(|h| h.join().unwrap()).collect()
            });
            let mut in_place = 0;
            for (t, &(SendPtr(p), n)) in answers.iter().enumerate() {
                assert_eq!(n, 10);
                // SAFETY: each answer is a live list of ten `i64`s.
                let got: Vec<i64> = (0..10)
                    .map(|i| unsafe { p.add(i * 8).cast::<i64>().read() })
                    .collect();
                let mut want: Vec<i64> = (0..9).collect();
                want.push(100 + t as i64);
                assert_eq!(got, want, "thread {t} answered another thread's element");
                if p == base.ptr {
                    in_place += 1;
                }
            }
            assert!(in_place <= 1, "{in_place} threads wrote into one block");
            // SAFETY: `base` is live, and nothing wrote into its nine slots.
            let kept: Vec<i64> = (0..9)
                .map(|i| unsafe { base.ptr.add(i * 8).cast::<i64>().read() })
                .collect();
            assert_eq!(kept, (0..9).collect::<Vec<i64>>());
            for &(SendPtr(p), _) in &answers {
                // SAFETY: each answer holds one reference.
                unsafe { crate::memory::buri_rt_decref(p, None) };
            }
            // SAFETY: the last reference.
            unsafe { crate::memory::buri_rt_decref(base.ptr, None) };
        }
        crate::memory::forget_values_may_cross_tasks();
    }

    /// The observable-semantics guard: a `push` on a list something *else*
    /// still holds must not touch what that other holder can see.
    #[test]
    fn a_shared_push_leaves_the_original_alone() {
        let mut base = BuriList {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
        for i in 0i64..8 {
            let mut out = BuriList {
                ptr: std::ptr::null_mut(),
                len: 0,
            };
            // SAFETY: as above.
            unsafe {
                buri_rt_list_push(
                    base.ptr,
                    base.len,
                    (&raw const i).cast(),
                    8,
                    None,
                    &raw mut out,
                );
                crate::memory::buri_rt_decref(base.ptr, None);
            }
            base = out;
        }
        // A second binding onto the same block: this is what `rc == 1` is
        // testing for, and what the two pushes below must respect.
        // SAFETY: `base` is a live block.
        unsafe { crate::memory::buri_rt_incref(base.ptr) };
        let held = BuriList {
            ptr: base.ptr,
            len: base.len,
        };

        let (mut one, mut two) = (
            BuriList {
                ptr: std::ptr::null_mut(),
                len: 0,
            },
            BuriList {
                ptr: std::ptr::null_mut(),
                len: 0,
            },
        );
        let (a, b) = (100i64, 200i64);
        // SAFETY: `base` is live and each item is a live local.
        unsafe {
            buri_rt_list_push(
                base.ptr,
                base.len,
                (&raw const a).cast(),
                8,
                None,
                &raw mut one,
            );
            buri_rt_list_push(
                base.ptr,
                base.len,
                (&raw const b).cast(),
                8,
                None,
                &raw mut two,
            );
        }
        assert_ne!(one.ptr, base.ptr, "a shared list was mutated in place");
        assert_ne!(two.ptr, base.ptr, "a shared list was mutated in place");
        assert_ne!(one.ptr, two.ptr, "two pushes answered one block");

        let read = |l: &BuriList| -> Vec<i64> {
            // SAFETY: `l.len` elements of eight bytes were written there.
            (0..l.len as usize)
                .map(|i| unsafe { l.ptr.add(i * 8).cast::<i64>().read() })
                .collect()
        };
        assert_eq!(
            read(&held),
            (0..8).collect::<Vec<i64>>(),
            "the other holder's value changed"
        );
        assert_eq!(read(&base), (0..8).collect::<Vec<i64>>());
        assert_eq!(read(&one).last().copied(), Some(100));
        assert_eq!(read(&two).last().copied(), Some(200));
        // SAFETY: one reference each, and two on `base`'s block.
        unsafe {
            crate::memory::buri_rt_free(one.ptr);
            crate::memory::buri_rt_free(two.ptr);
            crate::memory::buri_rt_decref(held.ptr, None);
            crate::memory::buri_rt_free(base.ptr);
        }
    }

    /// An element type holding references takes the in-place path too, and
    /// the headroom it grows into is zeroed: the release glue walks `cap /
    /// stride` slots and skips an all-zero one, so nothing it meets there is
    /// garbage. Issue #211 was this path being refused, which made building a
    /// `[Str]` quadratic.
    #[test]
    fn a_counted_element_type_grows_in_place_over_zeroed_headroom() {
        unsafe extern "C" fn nothing(_: *mut u8) {}
        let retain: Retain = Some(nothing);
        let mut acc = BuriList {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
        let mut allocations = 0u32;
        for i in 1i64..=1000 {
            let mut out = BuriList {
                ptr: std::ptr::null_mut(),
                len: 0,
            };
            // SAFETY: `acc` is this test's own live list.
            unsafe {
                buri_rt_list_push(
                    acc.ptr,
                    acc.len,
                    (&raw const i).cast(),
                    8,
                    retain,
                    &raw mut out,
                );
                crate::memory::buri_rt_decref(acc.ptr, None);
            }
            if out.ptr != acc.ptr {
                allocations += 1;
            }
            acc = out;
        }
        assert!(
            allocations <= 12,
            "one push per element allocated {allocations} times"
        );
        // SAFETY: a thousand `i64`s were written there, and the block's
        // capacity covers the rest.
        unsafe {
            let got: Vec<i64> = (0..1000)
                .map(|i| acc.ptr.add(i * 8).cast::<i64>().read())
                .collect();
            assert_eq!(got, (1..=1000).collect::<Vec<i64>>());
            let cap = crate::memory::buri_rt_cap(acc.ptr) as usize;
            assert!(cap > 8000, "the last growth left no headroom to check");
            assert!(
                spare(acc.ptr.add(8000), cap - 8000),
                "the headroom is not zeroed"
            );
            crate::memory::buri_rt_free(acc.ptr);
        }
    }

    /// A slot past a list's end can hold what a **longer** list put there.
    /// Once that list is gone the shorter one is unique again, and a push onto
    /// it must copy rather than write over an element the block still owns.
    #[test]
    fn a_slot_a_longer_list_left_behind_is_not_written_over() {
        unsafe extern "C" fn nothing(_: *mut u8) {}
        let retain: Retain = Some(nothing);
        let mut base = BuriList {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
        for i in 1i64..=4 {
            let mut out = BuriList {
                ptr: std::ptr::null_mut(),
                len: 0,
            };
            // SAFETY: `base` is this test's own live list.
            unsafe {
                buri_rt_list_push(
                    base.ptr,
                    base.len,
                    (&raw const i).cast(),
                    8,
                    retain,
                    &raw mut out,
                );
                crate::memory::buri_rt_decref(base.ptr, None);
            }
            base = out;
        }
        let (long, short) = (50i64, 60i64);
        let mut longer = BuriList {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
        let mut other = BuriList {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
        // SAFETY: `base` is live and each item is a live local.
        unsafe {
            buri_rt_list_push(
                base.ptr,
                base.len,
                (&raw const long).cast(),
                8,
                retain,
                &raw mut longer,
            );
            assert_eq!(
                longer.ptr, base.ptr,
                "the first push did not take the in-place path"
            );
            // The longer list dies, and `base` is unique again.
            crate::memory::buri_rt_decref(longer.ptr, None);
            buri_rt_list_push(
                base.ptr,
                base.len,
                (&raw const short).cast(),
                8,
                retain,
                &raw mut other,
            );
            assert_ne!(
                other.ptr, base.ptr,
                "a push wrote over a slot the block still owned"
            );
            assert_eq!(
                base.ptr.add(32).cast::<i64>().read(),
                50,
                "the old element was moved"
            );
            assert_eq!(other.ptr.add(32).cast::<i64>().read(), 60);
            let cap = crate::memory::buri_rt_cap(other.ptr) as usize;
            assert!(
                spare(other.ptr.add(40), cap - 40),
                "the grown block's headroom is not zeroed"
            );
            crate::memory::buri_rt_free(other.ptr);
            crate::memory::buri_rt_free(base.ptr);
        }
    }

    /// `concat` takes the same three paths, and the grown one keeps the
    /// elements in order across the seam.
    #[test]
    fn a_unique_concat_appends_in_place() {
        let src: [i64; 3] = [7, 8, 9];
        let mut acc = BuriList {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
        let mut allocations = 0u32;
        for _ in 0..100 {
            let mut out = BuriList {
                ptr: std::ptr::null_mut(),
                len: 0,
            };
            // SAFETY: `src` covers three `i64`s and `acc` is this test's list.
            unsafe {
                buri_rt_list_concat(
                    acc.ptr,
                    acc.len,
                    src.as_ptr().cast(),
                    3,
                    8,
                    None,
                    &raw mut out,
                );
                crate::memory::buri_rt_decref(acc.ptr, None);
            }
            if out.ptr != acc.ptr {
                allocations += 1;
            }
            acc = out;
        }
        assert_eq!(acc.len, 300);
        // SAFETY: three hundred `i64`s were written there, three at a time.
        let got: Vec<i64> = (0..300)
            .map(|i| unsafe { acc.ptr.add(i * 8).cast::<i64>().read() })
            .collect();
        assert_eq!(
            got,
            (0..300).map(|i| 7 + (i % 3) as i64).collect::<Vec<i64>>()
        );
        assert!(
            allocations <= 10,
            "one concat per step allocated {allocations} times"
        );
        // SAFETY: the last reference.
        unsafe { crate::memory::buri_rt_free(acc.ptr) };
    }

    #[test]
    fn get_is_bounds_checked_at_both_ends() {
        let src: [i64; 2] = [7, 8];
        let mut slot = 0i64;
        let out = (&raw mut slot).cast::<u8>();
        // SAFETY: `src` covers two `i64`s and `slot` is a live local.
        unsafe {
            assert_eq!(
                buri_rt_list_get(src.as_ptr().cast(), 2, 1, 8, None, out),
                BURI_OK
            );
            assert_eq!(slot, 8);
            assert_eq!(
                buri_rt_list_get(src.as_ptr().cast(), 2, 2, 8, None, out),
                BURI_ABSENT
            );
            assert_eq!(
                buri_rt_list_get(src.as_ptr().cast(), 2, -1, 8, None, out),
                BURI_ABSENT
            );
        }
    }
}
