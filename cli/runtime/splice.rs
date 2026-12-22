//! `core/map`'s three splices of a node's children: insert, replace and remove
//! one element of a `[T]`, in place where nothing else holds the list.
//!
//! Unlike every entry in `list.rs`, these **own** their receiver: `middle::rc`
//! hands each one a count of the list (`rc.rs`'s `TAKEN_NATIVELY`), and a
//! caller that still needs the list after the call takes a second count first.
//! So a count of one here means the caller gave up its only reference, and a
//! write into the block is invisible to anyone. A borrowed receiver couldn't
//! promise that: an append writes past every alias's end, and a splice writes
//! inside it.
//!
//! The result takes the receiver's count when the block is reused. When it
//! isn't, the splice copies and gives the count back ([`give_back`]).
//!
//! `insertAt` and `replaceAt` own their item too: it moves into the result
//! with the count the caller handed over, so the item needs no retain here
//! and no release after the call.
//!
//! The rows carry the element's **release** glue as well as its retain, for
//! the element a splice writes over or removes, and the equality glue every
//! row of that shape carries, which nothing here reads.
#![expect(
    clippy::arithmetic_side_effects,
    reason = "the arithmetic here is element offsets, an index times a stride, inside a list block \
              allocated for `len * stride` bytes"
)]

use crate::list::{
    Release, Retain, copied_block, copy_retaining, copy_small, copy_up_to_128, move_small,
    regrown_capacity, roomy_copy, shift_up, spare, zero_small,
};
use crate::memory::{buri_rt_alloc, buri_rt_cap, buri_rt_free, buri_rt_unique_cap, decref_dies};
use crate::value::BuriList;

/// Releases each element of the block at `p` from index `from` to the end of
/// its capacity, skipping those that hold nothing.
///
/// # Safety
/// `p` is a live payload pointer of a `[T]` block whose elements from `from`
/// on are the caller's to release; `release` is `T`'s release glue.
unsafe fn release_from(p: *mut u8, from: usize, stride: usize, release: Release) {
    let Some(release) = release else { return };
    // SAFETY: the caller promises a live payload pointer.
    let cap = unsafe { buri_rt_cap(p) } as usize;
    for i in from..cap / stride.max(1) {
        // SAFETY: `i * stride` is inside the block's capacity.
        unsafe {
            let at = p.add(i.saturating_mul(stride));
            if holds(at, stride) {
                release(at);
            }
        }
    }
}

/// Frees a block the caller holds the only count of, once its first `moved`
/// elements have moved out. The rest of its capacity is released first,
/// because a slot past the moved ones can still hold what a longer, dead
/// descriptor put there. The moved slots are neither zeroed nor read.
///
/// # Safety
/// `p` is a live payload pointer of a `[T]` block whose only count the
/// caller holds, or gave back as the last; `release` is `T`'s release glue.
unsafe fn free_held(p: *mut u8, moved: usize, stride: usize, release: Release) {
    // SAFETY: the caller promises the block and its only count.
    unsafe {
        release_from(p, moved, stride, release);
        buri_rt_free(p);
    }
}

/// Gives back the receiver's count, releasing its elements if it was the last.
///
/// The walk over a dying block's elements is this call's own, so the count
/// alone goes through the runtime's `decref`.
///
/// # Safety
/// `ptr` is null or a live payload pointer of a `[T]` block this call owns a
/// count of; `release` is `T`'s release glue.
unsafe fn give_back(ptr: *const u8, stride: usize, release: Release) {
    // SAFETY: the caller promises a live block, and owns the count given back.
    if !ptr.is_null() && unsafe { decref_dies(ptr.cast_mut()) } {
        // SAFETY: that was the last count, so the block is this call's.
        unsafe { free_held(ptr.cast_mut(), 0, stride, release) }
    }
}

/// Releases the element at `at`, unless it holds nothing.
///
/// # Safety
/// `at` covers one element of `stride` bytes that the block owns.
unsafe fn release_one(at: *mut u8, stride: usize, release: Release) {
    if let Some(release) = release {
        // SAFETY: the caller promises the element.
        unsafe {
            if holds(at, stride) {
                release(at);
            }
        }
    }
}

/// Whether the element at `at` is not [`spare`]. A live element's first word
/// is rarely zero, so it answers before the scan.
///
/// # Safety
/// `at` covers `stride` readable bytes.
unsafe fn holds(at: *const u8, stride: usize) -> bool {
    // SAFETY: the caller promises the range, and the word is inside it.
    unsafe { (stride >= 8 && at.cast::<u64>().read_unaligned() != 0) || !spare(at, stride) }
}

/// `core/map`'s `insertAt(ctx, xs, at, x) -> [T]`: `x` before index `at`, which
/// is clamped to the list.
///
/// # Safety
/// `ptr` covers `len * stride` bytes and the call owns a count of it; `item`
/// covers `stride` readable bytes and the call owns its counts; `out` is
/// writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
#[allow(
    clippy::too_many_arguments,
    reason = "the flattened row: list, index, item, element glue, out"
)]
pub unsafe extern "C" fn buri_rt_map_insert_at(
    ptr: *const u8,
    len: u64,
    at: i64,
    item: *const u8,
    stride: u64,
    retain: Retain,
    release: Release,
    _equal: *const u8,
    out: *mut BuriList,
) {
    // The insert in place that calls nothing: room in a block held once, for
    // an element and a tail short enough to shift inline. Everything else is
    // `insert_slow`, out of line, so that this path saves no registers for
    // the calls the others make.
    let (n, s) = (len as usize, stride as usize);
    let from = (at.max(0) as usize).min(n);
    let tail = (n - from).saturating_mul(s);
    if s != 0 && s <= 64 && tail <= SHIFTED_INLINE {
        // SAFETY: the caller promises a live block or null.
        if let Some(cap) = unsafe { buri_rt_unique_cap(ptr) } {
            let used = n.saturating_mul(s);
            // SAFETY: slot `n` is inside the capacity when it covers
            // `used + s` bytes.
            let fits = cap >= used.saturating_add(s) as u64
                && (retain.is_none() || unsafe { spare(ptr.add(used), s) });
            if fits {
                let p = ptr.cast_mut();
                // SAFETY: as in `insert_slow`'s in-place path.
                unsafe {
                    shift_up(p.add(from * s), tail, s);
                    copy_small(item, p.add(from * s), s);
                    out.write(BuriList {
                        ptr: p,
                        len: n as u64 + 1,
                    });
                }
                return;
            }
        }
    }
    // SAFETY: forwarded.
    unsafe { insert_slow(ptr, len, at, item, stride, retain, release, out) }
}

/// The longest tail [`buri_rt_map_insert_at`] shifts without a call: four
/// of [`shift_up`]'s steps.
const SHIFTED_INLINE: usize = 256;

/// [`buri_rt_map_insert_at`]'s whole answer: an empty element, the insert in
/// place, or a copy, grown where the list was held once.
///
/// # Safety
/// As [`buri_rt_map_insert_at`].
#[inline(never)]
#[allow(
    clippy::too_many_arguments,
    reason = "the entry's row, less the equality glue"
)]
unsafe fn insert_slow(
    ptr: *const u8,
    len: u64,
    at: i64,
    item: *const u8,
    stride: u64,
    retain: Retain,
    release: Release,
    out: *mut BuriList,
) {
    // SAFETY: forwarded; the caller promises `out`.
    unsafe { out.write(inserted(ptr, len, at, item, stride, retain, release)) }
}

/// [`buri_rt_map_insert_at`] past its insert in place, answering the list in
/// registers rather than through an out-pointer: for a backend that has made
/// that test itself, as LLVM's open-coded insert does, and calls this only
/// where it failed.
///
/// # Safety
/// As [`buri_rt_map_insert_at`], less `out`.
#[unsafe(no_mangle)]
#[allow(
    clippy::too_many_arguments,
    reason = "the flattened row: list, index, item, element glue"
)]
pub unsafe extern "C" fn buri_rt_map_insert_at_slow(
    ptr: *const u8,
    len: u64,
    at: i64,
    item: *const u8,
    stride: u64,
    retain: Retain,
    release: Release,
    _equal: *const u8,
) -> BuriList {
    // SAFETY: forwarded.
    unsafe { inserted(ptr, len, at, item, stride, retain, release) }
}

/// [`insert_slow`]'s answer, for it and [`buri_rt_map_insert_at_slow`] to
/// hand back each its own way.
///
/// # Safety
/// As [`buri_rt_map_insert_at`], less `out`.
#[inline(always)]
unsafe fn inserted(
    ptr: *const u8,
    len: u64,
    at: i64,
    item: *const u8,
    stride: u64,
    retain: Retain,
    release: Release,
) -> BuriList {
    let (n, s) = (len as usize, stride as usize);
    let at = (at.max(0) as usize).min(n);
    let total = n.saturating_add(1);
    if s == 0 {
        return BuriList {
            ptr: std::ptr::null_mut(),
            len: total as u64,
        };
    }
    let needed = total.saturating_mul(s) as u64;
    // SAFETY: the caller promises a live block or null.
    let unique = unsafe { buri_rt_unique_cap(ptr) };
    if let Some(cap) = unique {
        // SAFETY: the block is the caller's alone, so nothing else reads the
        // slots this moves; slot `n` is inside the capacity and spare.
        let fits = cap >= needed
            && (retain.is_none() || unsafe { spare(ptr.add(n.saturating_mul(s)), s) });
        if fits {
            let p = ptr.cast_mut();
            // SAFETY: `[at, n)` moves up by one inside `[0, n + 1)`, which the
            // capacity covers, and the item is a stack slot outside the block.
            unsafe {
                move_small(p.add(at * s), p.add((at + 1) * s), (n - at) * s);
                copy_small(item, p.add(at * s), s);
            }
            return BuriList {
                ptr: p,
                len: total as u64,
            };
        }
    }
    // A copy: grown where the list was the caller's alone, so the next insert
    // fits, and exact where it was shared.
    let fresh = match unique {
        Some(cap) => {
            let p = buri_rt_alloc(regrown_capacity(needed, cap));
            BuriList {
                ptr: p,
                len: total as u64,
            }
        }
        None => copied_block(total, s, n * s),
    };
    // SAFETY: the fresh block covers `total` elements and is disjoint from the
    // source and the item; the headroom past them is zeroed to the capacity
    // its glue walks.
    unsafe {
        let f = fresh.ptr;
        if unique.is_some() {
            // The list was the caller's alone, so its elements move rather
            // than copy: no retain here, and the old block goes with only
            // its slots past `n` released, which still hold what a longer,
            // dead descriptor put there.
            let p = ptr.cast_mut();
            std::ptr::copy_nonoverlapping(p, f, at * s);
            std::ptr::copy_nonoverlapping(p.add(at * s), f.add((at + 1) * s), (n - at) * s);
            copy_small(item, f.add(at * s), s);
            if retain.is_some() {
                let used = total * s;
                let headroom = (buri_rt_cap(f) as usize).saturating_sub(used);
                std::ptr::write_bytes(f.add(used), 0, headroom);
            }
            free_held(p, n, s, release);
        } else {
            copy_retaining(f, ptr, at, s, retain);
            copy_retaining(f.add((at + 1) * s), ptr.add(at * s), n - at, s, retain);
            copy_small(item, f.add(at * s), s);
            give_back(ptr, s, release);
        }
    }
    fresh
}

/// `core/map`'s `replaceAt(ctx, xs, at, x) -> [T]`: the element at `at`
/// exchanged for `x`. An index outside the list changes nothing.
///
/// # Safety
/// As [`buri_rt_map_insert_at`].
#[unsafe(no_mangle)]
#[allow(
    clippy::too_many_arguments,
    reason = "the flattened row: list, index, item, element glue, out"
)]
pub unsafe extern "C" fn buri_rt_map_replace_at(
    ptr: *const u8,
    len: u64,
    at: i64,
    item: *const u8,
    stride: u64,
    retain: Retain,
    release: Release,
    _equal: *const u8,
    out: *mut BuriList,
) {
    // The write in place: a slot of a block held once. Over a slot that holds
    // nothing to release, such as the empty node a descent left in its place,
    // it calls nothing, and a long item's `memcpy` is the tail call. The
    // other paths are out of line, so that this one saves no registers.
    let s = stride as usize;
    // SAFETY: the caller promises a live block or null.
    if at >= 0 && (at as u64) < len && s != 0 && unsafe { buri_rt_unique_cap(ptr) }.is_some() {
        // SAFETY: `at` is inside the caller's live block.
        let slot = unsafe { ptr.cast_mut().add(at as usize * s) };
        if let Some(release) = release {
            // SAFETY: the slot covers `s` bytes.
            if unsafe { holds(slot, s) } {
                // SAFETY: forwarded.
                return unsafe { replace_held(slot, item, s, release, ptr, len, out) };
            }
        }
        // SAFETY: the item moves in with the count the caller handed over,
        // over a slot with nothing to give back.
        unsafe {
            out.write(BuriList {
                ptr: ptr.cast_mut(),
                len,
            });
            copy_small(item, slot, s);
        }
        return;
    }
    // SAFETY: forwarded.
    unsafe { replace_slow(ptr, len, at, item, stride, retain, release, out) }
}

/// [`buri_rt_map_replace_at`] in place over a slot that holds something: the
/// item already holds the count the caller handed over, so the element it
/// replaces lets go first, and then the bytes move in.
///
/// # Safety
/// `slot` is element `at` of the live block at `ptr`, which the call holds
/// the only count of; `item` covers `s` bytes and the call owns its counts;
/// `release` is the element's release glue; `out` is writable.
#[inline(never)]
unsafe fn replace_held(
    slot: *mut u8,
    item: *const u8,
    s: usize,
    release: unsafe extern "C" fn(*mut u8),
    ptr: *const u8,
    len: u64,
    out: *mut BuriList,
) {
    // SAFETY: the caller promises the slot, the item and `out`.
    unsafe {
        release(slot);
        copy_small(item, slot, s);
        out.write(BuriList {
            ptr: ptr.cast_mut(),
            len,
        });
    }
}

/// [`buri_rt_map_replace_at`] past its write in place: an index outside the
/// list, which hands the item back, or a shared list, which is copied with
/// the item at `at` and its count given back.
///
/// # Safety
/// As [`buri_rt_map_replace_at`], with the block not held once where `at` is
/// inside it.
#[inline(never)]
#[allow(
    clippy::too_many_arguments,
    reason = "the entry's row, less the equality glue"
)]
unsafe fn replace_slow(
    ptr: *const u8,
    len: u64,
    at: i64,
    item: *const u8,
    stride: u64,
    retain: Retain,
    release: Release,
    out: *mut BuriList,
) {
    // SAFETY: forwarded; the caller promises `out`.
    unsafe { out.write(replaced(ptr, len, at, item, stride, retain, release)) }
}

/// [`buri_rt_map_replace_at`] past its write in place, answering the list in
/// registers rather than through an out-pointer: for a backend that has made
/// that test itself, as LLVM's open-coded replace does, and calls this only
/// where it failed.
///
/// # Safety
/// As [`replace_slow`], less `out`.
#[unsafe(no_mangle)]
#[allow(
    clippy::too_many_arguments,
    reason = "the flattened row: list, index, item, element glue"
)]
pub unsafe extern "C" fn buri_rt_map_replace_at_slow(
    ptr: *const u8,
    len: u64,
    at: i64,
    item: *const u8,
    stride: u64,
    retain: Retain,
    release: Release,
    _equal: *const u8,
) -> BuriList {
    // SAFETY: forwarded.
    unsafe { replaced(ptr, len, at, item, stride, retain, release) }
}

/// [`buri_rt_map_replace_at`] for a backend that counts on its answer being
/// held once, answering the list in registers. LLVM's open-coded replace
/// calls it where its own test failed, in a program that never runs Buri code
/// on a second thread, and skips the count test on every later splice of the
/// answer.
///
/// So it never answers a shared block. An index outside the list changes
/// nothing, as in [`buri_rt_map_replace_at`], but a block held twice is copied
/// anyway. That case is rare, and the copy is what lets the backend skip the
/// test.
///
/// # Safety
/// As [`replace_slow`], less `out`.
#[unsafe(no_mangle)]
#[allow(
    clippy::too_many_arguments,
    reason = "the flattened row: list, index, item, element glue"
)]
pub unsafe extern "C" fn buri_rt_map_replace_at_owned(
    ptr: *const u8,
    len: u64,
    at: i64,
    item: *const u8,
    stride: u64,
    retain: Retain,
    release: Release,
    equal: *const u8,
) -> BuriList {
    let (n, s) = (len as usize, stride as usize);
    let inside = at >= 0 && (at as u64) < len && s != 0;
    // SAFETY: the caller promises a live block or null.
    let unique = unsafe { buri_rt_unique_cap(ptr) }.is_some();
    if inside && unique {
        let mut out = BuriList {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
        // SAFETY: forwarded; `out` is a local.
        unsafe {
            buri_rt_map_replace_at(
                ptr,
                len,
                at,
                item,
                stride,
                retain,
                release,
                equal,
                &raw mut out,
            );
        }
        return out;
    }
    if inside || unique || ptr.is_null() || s == 0 {
        // SAFETY: forwarded.
        return unsafe { replaced(ptr, len, at, item, stride, retain, release) };
    }
    // SAFETY: the caller hands over the item, which goes nowhere. The block
    // is held twice and covers `n` elements: the copy takes a count on each,
    // and the count the call owns goes back.
    unsafe {
        release_one(item.cast_mut(), s, release);
        let fresh = copied_block(n, s, n * s);
        copy_retaining(fresh.ptr, ptr, n, s, retain);
        give_back(ptr, s, release);
        fresh
    }
}

/// The list `ptr` of `len` elements, held once: the block itself where it
/// already is, and otherwise a copy, with the count the call owns given back.
/// LLVM calls it on the way into a loop that replaces elements of the list,
/// in a program that never runs Buri code on a second thread, so that the
/// loop's splices skip their count test.
///
/// # Safety
/// `ptr` is a live block of `len` elements of `stride` bytes, or null, and the
/// caller hands over one count of it. `retain` and `release` are the
/// element's glue.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_list_owned(
    ptr: *const u8,
    len: u64,
    stride: u64,
    retain: Retain,
    release: Release,
) -> *mut u8 {
    let (n, s) = (len as usize, stride as usize);
    // SAFETY: the caller promises a live block or null.
    if ptr.is_null() || s == 0 || unsafe { buri_rt_unique_cap(ptr) }.is_some() {
        return ptr.cast_mut();
    }
    // SAFETY: the block covers `n` elements: the copy takes a count on each,
    // and the count the call owns goes back.
    unsafe {
        let fresh = copied_block(n, s, n * s);
        copy_retaining(fresh.ptr, ptr, n, s, retain);
        give_back(ptr, s, release);
        fresh.ptr
    }
}

/// The most bytes [`buri_rt_list_reserve`] sets aside ahead of a loop. A loop
/// may stop early by aborting, and a larger count would then ask for memory
/// the program never needed. Past it the list grows by doubling as usual.
/// The compiler's copy, `layout::RESERVED_AT_MOST`, must not be larger: a
/// loop entered with a count under it pushes without testing for room.
const RESERVED_AT_MOST: u64 = 1 << 26;

/// The list `ptr` of `len` elements, held once, with room for `count` more
/// pushes: the block itself where it already has that room, and otherwise a
/// copy, with the count the call owns given back. LLVM calls it on the way
/// into a loop that pushes once a trip and runs `count` trips, so the loop's
/// pushes don't grow the block step by step. A `count` that isn't positive
/// asks for nothing.
///
/// The room is what pushes would grow the block to: at least the growth
/// floor, so a line of 60 bytes with a newline pushed after its loop still
/// fits one block; at least twice a block held once, so a list that loop after
/// loop appends to, as a decompressor's output does, doesn't move to a new
/// block on almost every loop; and a power of two past that, the sizes
/// doubling makes, so that a big block freed later is one the next list
/// growing by doubling takes again rather than one more kept beside it.
///
/// # Safety
/// As [`buri_rt_list_owned`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_list_reserve(
    ptr: *const u8,
    len: u64,
    count: i64,
    stride: u64,
    retain: Retain,
    release: Release,
) -> *mut u8 {
    if count <= 0 || stride == 0 {
        return ptr.cast_mut();
    }
    let more = (count as u64).min(RESERVED_AT_MOST / stride);
    // An empty list of scalars, as a loop building a list from `[]` starts
    // with, has no block to test or copy: a null block of sized elements is
    // empty, and a fresh block of scalars needs no zeroing.
    if ptr.is_null() && retain.is_none() {
        let needed = more.saturating_mul(stride);
        let room = regrown_capacity(needed.checked_next_power_of_two().unwrap_or(needed), 0);
        return if crate::memory::may_be_mapped(room) {
            crate::memory::alloc_growing(room).0
        } else {
            buri_rt_alloc(room)
        };
    }
    // SAFETY: forwarded.
    unsafe { reserve_copy(ptr, len, more, stride, retain, release) }
}

/// [`buri_rt_list_reserve`] past its empty list of scalars, kept out of line
/// so that path saves no registers.
///
/// # Safety
/// As [`buri_rt_list_owned`], with `more` and `stride` positive.
#[inline(never)]
unsafe fn reserve_copy(
    ptr: *const u8,
    len: u64,
    more: u64,
    stride: u64,
    retain: Retain,
    release: Release,
) -> *mut u8 {
    let needed = len.saturating_add(more).saturating_mul(stride);
    // SAFETY: the caller promises a live block or null.
    let unique = unsafe { buri_rt_unique_cap(ptr) };
    if unique.is_some_and(|cap| cap >= needed) {
        return ptr.cast_mut();
    }
    let n = len as usize;
    let s = stride as usize;
    // SAFETY: the block covers `n` elements, and the fresh one has room for
    // them: the copy takes a count on each, and the count the call owns goes
    // back.
    unsafe {
        let shared = !ptr.is_null() && unique.is_none();
        let doubled = needed.checked_next_power_of_two().unwrap_or(needed);
        let room = regrown_capacity(doubled, unique.unwrap_or(0));
        if crate::memory::may_be_mapped(room) && !shared {
            let used = n.saturating_mul(s);
            if let Some(cap) = unique
                && crate::memory::may_be_mapped(cap)
            {
                if (retain.is_none() || spare(ptr.add(used), (cap as usize).saturating_sub(used)))
                    && crate::memory::grow_in_place(ptr.cast_mut(), room, retain.is_some())
                {
                    return ptr.cast_mut();
                }
                crate::memory::outgrown(ptr.cast_mut());
            }
            let (fresh, zeros_from) = crate::memory::alloc_growing(room);
            copy_retaining(fresh, ptr, n, s, retain);
            if retain.is_some() {
                let dirty = (buri_rt_cap(fresh) as usize).min(zeros_from);
                zero_small(fresh.add(used), dirty.saturating_sub(used));
            }
            give_back(ptr, s, release);
            return fresh;
        }
        let fresh = roomy_copy(ptr, n, n, s, room, retain, shared);
        give_back(ptr, s, release);
        fresh.ptr
    }
}

/// [`replace_slow`]'s answer, for it and [`buri_rt_map_replace_at_slow`] to
/// hand back each its own way.
///
/// # Safety
/// As [`replace_slow`], less `out`.
#[inline(always)]
unsafe fn replaced(
    ptr: *const u8,
    len: u64,
    at: i64,
    item: *const u8,
    stride: u64,
    retain: Retain,
    release: Release,
) -> BuriList {
    let (n, s) = (len as usize, stride as usize);
    if at < 0 || at as usize >= n || s == 0 {
        // SAFETY: the caller hands over the item, which goes nowhere; the
        // result takes the count.
        unsafe { release_one(item.cast_mut(), s, release) };
        return BuriList {
            ptr: ptr.cast_mut(),
            len,
        };
    }
    // SAFETY: `at` is inside the list; the count the call owns goes back.
    unsafe {
        let fresh = copied_with(ptr, n, at as usize, item, s, retain);
        give_back(ptr, s, release);
        fresh
    }
}

/// A copy of the list `ptr` of `n` elements with `item` at `at`: every other
/// element takes a count, and the item moves in with its own.
///
/// # Safety
/// `ptr` is a live block of `n` elements of `s` bytes, `s` not zero, and `at`
/// is below `n`; `item` covers `s` bytes whose counts the call owns.
#[inline(always)]
unsafe fn copied_with(
    ptr: *const u8,
    n: usize,
    at: usize,
    item: *const u8,
    s: usize,
    retain: Retain,
) -> BuriList {
    let fresh = copied_block(n, s, n * s);
    // SAFETY: the fresh block covers `n` elements, disjoint from the source.
    // The whole list is one copy, and every element but the one at `at`
    // takes a count; the item moves in over that one.
    unsafe {
        let f = fresh.ptr;
        copy_up_to_128(ptr, f, n * s);
        if let Some(retain) = retain {
            for i in 0..at {
                retain(f.add(i * s));
            }
            for i in at + 1..n {
                retain(f.add(i * s));
            }
        }
        copy_small(item, f.add(at * s), s);
    }
    fresh
}

/// [`buri_rt_map_replace_at`] on a list the caller only lends: LLVM calls it
/// in a function's lent copy, whose caller keeps the list and hands over no
/// count of it. So the list is copied, with the item at `at`, and keeps
/// every count it had. An index outside the list copies it too and releases
/// the item, so the answer is held once, as
/// [`buri_rt_map_replace_at_owned`]'s is.
///
/// # Safety
/// As [`buri_rt_map_replace_at_owned`], except that the caller keeps its
/// count of the list.
#[unsafe(no_mangle)]
#[allow(
    clippy::too_many_arguments,
    reason = "the flattened row: list, index, item, element glue"
)]
pub unsafe extern "C" fn buri_rt_map_replace_at_lent(
    ptr: *const u8,
    len: u64,
    at: i64,
    item: *const u8,
    stride: u64,
    retain: Retain,
    release: Release,
    _equal: *const u8,
) -> BuriList {
    let (n, s) = (len as usize, stride as usize);
    if at >= 0 && (at as u64) < len && s != 0 {
        // SAFETY: `at` is inside the caller's live block.
        return unsafe { copied_with(ptr, n, at as usize, item, s, retain) };
    }
    // SAFETY: the item goes nowhere; the copy takes a count on each element.
    unsafe {
        release_one(item.cast_mut(), s, release);
        let fresh = copied_block(n, s, n * s);
        copy_retaining(fresh.ptr, ptr, n, s, retain);
        fresh
    }
}

/// Where an `exchangeAt` answer's element sits: after the list's two words,
/// which is the `([T], T)` tuple's second field for any `T` aligned to 16
/// bytes or less (`middle::layout`'s tuples are C records).
const EXCHANGED_AT: usize = std::mem::size_of::<BuriList>();

/// `core/map`'s and `core/orderedmap`'s `exchangeAt(ctx, xs, at, x) ->
/// ([T], T)`: `xs` with `x` at `at`, and the element that was there. An index
/// outside the list changes nothing, and `x` comes back.
///
/// The old element moves out with the count its slot held, so a descent that
/// swaps a child out for a placeholder neither retains nor releases it. A
/// shared list is copied as [`buri_rt_map_replace_at`] copies it, and the
/// element answered takes a count of its own.
///
/// # Safety
/// As [`buri_rt_map_insert_at`], with `out` covering the `([T], T)` answer.
#[unsafe(no_mangle)]
#[allow(
    clippy::too_many_arguments,
    reason = "the flattened row: list, index, item, element glue, out"
)]
pub unsafe extern "C" fn buri_rt_map_exchange_at(
    ptr: *const u8,
    len: u64,
    at: i64,
    item: *const u8,
    stride: u64,
    retain: Retain,
    release: Release,
    equal: *const u8,
    out: *mut u8,
) {
    // The swap in place where it calls nothing: an element short enough to
    // copy inline. Everything else is `exchange_slow`, out of line, so that
    // this path saves no registers for the calls the others make.
    let s = stride as usize;
    // SAFETY: the caller promises a live block or null.
    if at >= 0
        && (at as u64) < len
        && s != 0
        && s <= 64
        && unsafe { buri_rt_unique_cap(ptr) }.is_some()
    {
        // SAFETY: as in `exchange_slow`'s in-place path.
        unsafe {
            let slot = ptr.cast_mut().add(at as usize * s);
            copy_small(slot, out.add(EXCHANGED_AT), s);
            copy_small(item, slot, s);
            out.cast::<BuriList>().write(BuriList {
                ptr: ptr.cast_mut(),
                len,
            });
        }
        return;
    }
    // SAFETY: forwarded.
    unsafe { exchange_slow(ptr, len, at, item, stride, retain, release, equal, out) }
}

/// [`buri_rt_map_exchange_at`]'s whole answer: an index outside the list, the
/// swap in place, or a copy of a shared list.
///
/// # Safety
/// As [`buri_rt_map_exchange_at`].
#[inline(never)]
#[allow(
    clippy::too_many_arguments,
    reason = "the flattened row: list, index, item, element glue, out"
)]
unsafe extern "C" fn exchange_slow(
    ptr: *const u8,
    len: u64,
    at: i64,
    item: *const u8,
    stride: u64,
    retain: Retain,
    release: Release,
    equal: *const u8,
    out: *mut u8,
) {
    let (n, s) = (len as usize, stride as usize);
    // SAFETY: the caller promises `out` covers the answer.
    let old = unsafe { out.add(EXCHANGED_AT) };
    if at < 0 || at as usize >= n || s == 0 {
        // SAFETY: the item goes back as it came, with its count; the list
        // takes the receiver's.
        unsafe {
            copy_small(item, old, s);
            out.cast::<BuriList>().write(BuriList {
                ptr: ptr.cast_mut(),
                len,
            });
        }
        return;
    }
    // SAFETY: `at` is inside the caller's live block.
    let slot = unsafe { ptr.cast_mut().add(at as usize * s) };
    // SAFETY: as above; `old` is disjoint from the block.
    unsafe { copy_small(slot, old, s) };
    // SAFETY: the caller promises a live block.
    if unsafe { buri_rt_unique_cap(ptr) }.is_some() {
        // SAFETY: the slot's count went out with its bytes, and the item's
        // moves in with the count the caller handed over.
        unsafe {
            copy_small(item, slot, s);
            out.cast::<BuriList>().write(BuriList {
                ptr: ptr.cast_mut(),
                len,
            });
        }
        return;
    }
    // SAFETY: the shared list keeps its count of the element, so the answer
    // takes one of its own; then the copy is `replaceAt`'s, which writes the
    // list's words and leaves the element's alone.
    unsafe {
        if let Some(retain) = retain {
            retain(old);
        }
        buri_rt_map_replace_at(
            ptr,
            len,
            at,
            item,
            stride,
            retain,
            release,
            equal,
            out.cast(),
        );
    }
}

/// `core/map`'s `removeAt(ctx, xs, at) -> [T]`: everything but the element at
/// `at`. An index outside the list removes nothing.
///
/// # Safety
/// `ptr` covers `len * stride` bytes and the call owns a count of it; `out` is
/// writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_map_remove_at(
    ptr: *const u8,
    len: u64,
    at: i64,
    stride: u64,
    retain: Retain,
    release: Release,
    _equal: *const u8,
    out: *mut BuriList,
) {
    let (n, s) = (len as usize, stride as usize);
    if at < 0 || at as usize >= n {
        // SAFETY: the caller promises `out`; the result takes the count.
        unsafe {
            out.write(BuriList {
                ptr: ptr.cast_mut(),
                len,
            })
        };
        return;
    }
    let at = at as usize;
    let total = n - 1;
    if s == 0 {
        // SAFETY: the caller promises `out`.
        unsafe {
            out.write(BuriList {
                ptr: std::ptr::null_mut(),
                len: total as u64,
            })
        };
        return;
    }
    // SAFETY: the caller promises a live block.
    if unsafe { buri_rt_unique_cap(ptr) }.is_some() {
        let p = ptr.cast_mut();
        // SAFETY: the block is the caller's alone. The element at `at` goes,
        // `(at, n)` moves down by one, and the slot that frees up is zeroed,
        // because the block's glue walks its whole capacity and would release
        // the copy left there a second time.
        //
        // A list this empties keeps its block, so a stack that empties and
        // fills again, such as a call stack back at the top, pushes into it
        // rather than allocating a new one each time.
        unsafe {
            release_one(p.add(at * s), s, release);
            move_small(p.add((at + 1) * s), p.add(at * s), (total - at) * s);
            std::ptr::write_bytes(p.add(total * s), 0, s);
            out.write(BuriList {
                ptr: p,
                len: total as u64,
            });
        }
        return;
    }
    let fresh = copied_block(total, s, total * s);
    // SAFETY: the fresh block covers `total` elements, disjoint from the
    // source; an empty one is null and takes nothing.
    unsafe {
        if !fresh.ptr.is_null() {
            let f = fresh.ptr;
            copy_retaining(f, ptr, at, s, retain);
            copy_retaining(f.add(at * s), ptr.add((at + 1) * s), total - at, s, retain);
        }
        give_back(ptr, s, release);
        out.write(fresh);
    }
}

/// `xs[from..]` for the `..rest` of an array pattern, where the pattern's
/// list dies with the match: the middle end hands this the list's count in
/// place of the `decref` it would have run after the copy (`middle::slices`).
///
/// A list held once loses its first `from` elements in place: they are
/// released, the rest moves down, and the slots that frees up are zeroed for
/// the block's glue, as in [`buri_rt_map_remove_at`]. A shared one is copied
/// and the count given back.
///
/// # Safety
/// `ptr` covers `len * stride` bytes and the call owns a count of it; `out` is
/// writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_list_slice_owned(
    ptr: *const u8,
    len: u64,
    from: i64,
    stride: u64,
    retain: Retain,
    release: Release,
    out: *mut BuriList,
) {
    let (n, s) = (len as usize, stride as usize);
    let from = (from.max(0) as usize).min(n);
    let total = n - from;
    if ptr.is_null() || s == 0 {
        // SAFETY: the caller promises `out`; a null block holds nothing.
        unsafe {
            out.write(BuriList {
                ptr: std::ptr::null_mut(),
                len: total as u64,
            })
        };
        return;
    }
    if from == 0 {
        // The whole list: its count is the answer's, held or shared.
        // SAFETY: the caller promises `out`.
        unsafe {
            out.write(BuriList {
                ptr: ptr.cast_mut(),
                len,
            })
        };
        return;
    }
    // SAFETY: the caller promises a live block.
    if unsafe { buri_rt_unique_cap(ptr) }.is_some() {
        let p = ptr.cast_mut();
        // SAFETY: the block is the caller's alone, and `from <= n`.
        unsafe {
            for i in 0..from {
                release_one(p.add(i * s), s, release);
            }
            move_small(p.add(from * s), p, total * s);
            std::ptr::write_bytes(p.add(total * s), 0, from * s);
            // An emptied list keeps its block, as in `buri_rt_map_remove_at`.
            out.write(BuriList {
                ptr: p,
                len: total as u64,
            });
        }
        return;
    }
    let fresh = copied_block(total, s, total * s);
    // SAFETY: the fresh block covers `total` elements, disjoint from the
    // source; an empty one is null and takes nothing.
    unsafe {
        if !fresh.ptr.is_null() {
            copy_retaining(fresh.ptr, ptr.add(from * s), total, s, retain);
        }
        give_back(ptr, s, release);
        out.write(fresh);
    }
}

/// `list.take(self, ctx, n) -> [T]`: the first `n`, clamped. It owns the
/// list, as the splices do, so a list nothing else holds loses its tail in
/// place: the elements past `n` are released and their slots zeroed for the
/// block's glue. A shared one is copied and the count given back.
///
/// # Safety
/// As [`buri_rt_list_slice_owned`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_list_take(
    ptr: *const u8,
    len: u64,
    n: i64,
    stride: u64,
    retain: Retain,
    release: Release,
    _equal: *const u8,
    out: *mut BuriList,
) {
    let (len_, s) = (len as usize, stride as usize);
    let total = (n.max(0) as usize).min(len_);
    if ptr.is_null() || s == 0 || total == len_ {
        // The whole list, or nothing to free: its count is the answer's.
        // SAFETY: the caller promises `out`.
        unsafe {
            out.write(BuriList {
                ptr: ptr.cast_mut(),
                len: total as u64,
            })
        };
        return;
    }
    // SAFETY: the caller promises a live block.
    if unsafe { buri_rt_unique_cap(ptr) }.is_some() {
        let p = ptr.cast_mut();
        // SAFETY: the block is the caller's alone, and `total < len_`.
        unsafe {
            for i in total..len_ {
                release_one(p.add(i * s), s, release);
            }
            std::ptr::write_bytes(p.add(total * s), 0, (len_ - total) * s);
            // An emptied list keeps its block, as in `buri_rt_map_remove_at`.
            out.write(BuriList {
                ptr: p,
                len: total as u64,
            });
        }
        return;
    }
    let fresh = copied_block(total, s, total * s);
    // SAFETY: the fresh block covers `total` elements, disjoint from the
    // source; an empty one is null and takes nothing.
    unsafe {
        if !fresh.ptr.is_null() {
            copy_retaining(fresh.ptr, ptr, total, s, retain);
        }
        give_back(ptr, s, release);
        out.write(fresh);
    }
}

/// The block a map writes into: `ptr` itself when the call holds its only
/// count, and otherwise a copy of its `n` elements, with the call's count of
/// `ptr` given back. `BURI_RT_COUNTS` counts the copy as a map copy, so a write
/// to a shared map shows as one copy of its table.
///
/// # Safety
/// `ptr` is a live, non-null block of `n` elements of `s > 0` bytes, and the
/// call owns a count of it.
unsafe fn claimed(ptr: *const u8, n: usize, s: usize, retain: Retain, release: Release) -> *mut u8 {
    // SAFETY: the caller promises a live block.
    if unsafe { buri_rt_unique_cap(ptr) }.is_some() {
        return ptr.cast_mut();
    }
    crate::counts::map_copied();
    let fresh = copied_block(n, s, n * s);
    // SAFETY: the fresh block covers `n` elements, disjoint from the source.
    unsafe {
        copy_retaining(fresh.ptr, ptr, n, s, retain);
        give_back(ptr, s, release);
    }
    fresh.ptr
}

/// The block `sortBy` sorts in: the list itself where the call holds its only
/// count, and otherwise a copy, with the count given back. `shape` is the
/// sort's scan, and `2` says the list is strictly descending, so the block
/// answers it reversed, in place or after the copy.
///
/// `middle::lower`'s sort calls this (`lower/lists.rs`), and no source names
/// it. A sort of a list nothing else holds then allocates only its scratch.
///
/// # Safety
/// `ptr` covers `len * stride` bytes and the call owns a count of it; `out`
/// is writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_sort_claim(
    ptr: *const u8,
    len: u64,
    shape: i64,
    stride: u64,
    retain: Retain,
    release: Release,
    _equal: *const u8,
    out: *mut BuriList,
) {
    let (n, s) = (len as usize, stride as usize);
    let mut p = ptr.cast_mut();
    if p.is_null() || s == 0 || n == 0 {
        // SAFETY: the caller promises `out`.
        return unsafe { out.write(BuriList { ptr: p, len }) };
    }
    // SAFETY: a block with elements is live and the call owns a count of it.
    if unsafe { buri_rt_unique_cap(ptr) }.is_none() {
        let fresh = copied_block(n, s, n * s);
        // SAFETY: the fresh block covers `n` elements, disjoint from the
        // source.
        unsafe {
            copy_retaining(fresh.ptr, ptr, n, s, retain);
            give_back(ptr, s, release);
        }
        p = fresh.ptr;
    }
    if shape == 2 {
        // SAFETY: `p` is a block of `n` elements of `s` bytes that nothing
        // else holds.
        unsafe { reverse_in_place(p, n, s) };
    }
    // SAFETY: the caller promises `out`.
    unsafe { out.write(BuriList { ptr: p, len }) };
}

/// The `n` elements of `s` bytes at `p` in the opposite order. An 8-byte
/// element (`Int`, a pointer) is reversed as a `[u64]`, which the standard
/// library reverses several at a time, rather than swapped a byte count at a
/// time.
///
/// # Safety
/// `p` covers `n * s` bytes, is a payload (16-byte aligned), and nothing else
/// reads it meanwhile.
unsafe fn reverse_in_place(p: *mut u8, n: usize, s: usize) {
    if s == 8 {
        // SAFETY: a payload is 16-byte aligned and covers `n` words.
        unsafe { std::slice::from_raw_parts_mut(p.cast::<u64>(), n) }.reverse();
        return;
    }
    for i in 0..n / 2 {
        // SAFETY: `i < n - 1 - i < n`, so the two elements are inside the
        // block and disjoint.
        unsafe { std::ptr::swap_nonoverlapping(p.add(i * s), p.add((n - 1 - i) * s), s) };
    }
}

/// `core/map`'s `putAt(ctx, xs, at, x) -> [T]`: `x` written over the element
/// at `at`, or pushed at the end for an `at` outside the list. A shared list is
/// copied first, as `claim` copies it.
///
/// # Safety
/// As [`buri_rt_map_replace_at`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_map_put_at(
    ptr: *const u8,
    len: u64,
    at: i64,
    item: *const u8,
    stride: u64,
    retain: Retain,
    release: Release,
    equal: *const u8,
    out: *mut BuriList,
) {
    let (n, s) = (len as usize, stride as usize);
    // SAFETY: a non-null block with elements is live and the call owns a
    // count of it; what `claimed` answers carries that count on.
    let p = if ptr.is_null() || s == 0 {
        ptr
    } else {
        unsafe { claimed(ptr, n, s, retain, release) }.cast_const()
    };
    // SAFETY: forwarded; `p` is held once unless it is null or holds no bytes.
    unsafe {
        if at >= 0 && (at as u64) < len {
            buri_rt_map_replace_at(p, len, at, item, stride, retain, release, equal, out)
        } else {
            buri_rt_map_insert_at(
                p, len, len as i64, item, stride, retain, release, equal, out,
            )
        }
    }
}

/// `core/map`'s `swapRemove(ctx, xs, at) -> [T]`: the element at `at`
/// released, and the last element moved into its place. An index outside the
/// list changes nothing. A shared list is copied first, as `claim` copies it.
///
/// # Safety
/// `ptr` covers `len * stride` bytes and the call owns a count of it; `out` is
/// writable and aligned for a [`BuriList`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_map_swap_remove(
    ptr: *const u8,
    len: u64,
    at: i64,
    stride: u64,
    retain: Retain,
    release: Release,
    _equal: *const u8,
    out: *mut BuriList,
) {
    let (n, s) = (len as usize, stride as usize);
    if at < 0 || at as usize >= n || s == 0 {
        let len = if at < 0 || at as usize >= n {
            len
        } else {
            len - 1
        };
        // SAFETY: the caller promises `out`; the answer takes the call's count.
        unsafe {
            out.write(BuriList {
                ptr: ptr.cast_mut(),
                len,
            });
        }
        return;
    }
    let (at, last) = (at as usize, n - 1);
    // SAFETY: a list with elements is a live block the call owns a count of;
    // the element at `at` goes, the last moves over it, and the slot that
    // frees up is zeroed for the block's glue, as in `buri_rt_map_remove_at`.
    unsafe {
        let p = claimed(ptr, n, s, retain, release);
        release_one(p.add(at * s), s, release);
        if at != last {
            copy_small(p.add(last * s), p.add(at * s), s);
        }
        std::ptr::write_bytes(p.add(last * s), 0, s);
        // An emptied list keeps its block, as in `buri_rt_map_remove_at`.
        out.write(BuriList {
            ptr: p,
            len: last as u64,
        });
    }
}

/// `core/map`'s `takeAt(ctx, xs, at) -> ([T], T)`: the element at `at`, moved
/// out with its count, and the list with zeroes in its place, which the
/// block's glue skips. The caller writes the place again before anything reads
/// it. A shared list is copied first, as `claim` copies it.
///
/// # Safety
/// `ptr` covers `len * stride` bytes and the call owns a count of it; `out`
/// covers the `([T], T)` answer; `at` is inside the list.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_map_take_at(
    ptr: *const u8,
    len: u64,
    at: i64,
    stride: u64,
    retain: Retain,
    release: Release,
    _equal: *const u8,
    out: *mut u8,
) {
    let (n, s) = (len as usize, stride as usize);
    if at < 0 || at as usize >= n {
        crate::buri_rt_abort_unreachable();
    }
    // SAFETY: as the caller promises; the element's bytes and count move to
    // the answer and its place is zeroed.
    unsafe {
        let p = if s == 0 {
            ptr.cast_mut()
        } else {
            claimed(ptr, n, s, retain, release)
        };
        let slot = p.add(at as usize * s);
        copy_small(slot, out.add(EXCHANGED_AT), s);
        std::ptr::write_bytes(slot, 0, s);
        out.cast::<BuriList>().write(BuriList { ptr: p, len });
    }
}

/// `list.drop(self, ctx, n) -> [T]`: everything after the first `n`. It owns
/// the list, so a list nothing else holds loses its head in place, as a
/// `..rest` does ([`buri_rt_list_slice_owned`]).
///
/// # Safety
/// As [`buri_rt_list_slice_owned`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_list_drop(
    ptr: *const u8,
    len: u64,
    n: i64,
    stride: u64,
    retain: Retain,
    release: Release,
    _equal: *const u8,
    out: *mut BuriList,
) {
    // SAFETY: forwarded.
    unsafe { buri_rt_list_slice_owned(ptr, len, n, stride, retain, release, out) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{BURI_RT_GROWTH_FLOOR, buri_rt_free, buri_rt_incref, buri_rt_rc};
    use std::cell::Cell;

    /// A block of `xs` as `i64`s, with room for `cap` of them.
    fn ints(xs: &[i64], cap: usize) -> BuriList {
        let p = buri_rt_alloc((cap * 8) as u64);
        for (i, x) in xs.iter().enumerate() {
            // SAFETY: `i < cap`.
            unsafe { p.add(i * 8).cast::<i64>().write(*x) };
        }
        BuriList {
            ptr: p,
            len: xs.len() as u64,
        }
    }

    fn read(l: &BuriList) -> Vec<i64> {
        // SAFETY: `len` `i64`s live there.
        (0..l.len as usize)
            .map(|i| unsafe { l.ptr.add(i * 8).cast::<i64>().read() })
            .collect()
    }

    fn empty() -> BuriList {
        BuriList {
            ptr: std::ptr::null_mut(),
            len: 0,
        }
    }

    /// Takes `memory::latch`, because an in-place write is what a marked block
    /// does not get, and a case beside this one may mark every block.
    #[test]
    fn a_list_held_once_is_spliced_in_place() {
        let _latch = crate::memory::latch();
        let xs = ints(&[1, 2, 3], 4);
        let (mut a, mut b, mut c) = (empty(), empty(), empty());
        let nine: i64 = 9;
        // SAFETY: each call owns the one count, and hands it to its result.
        unsafe {
            buri_rt_map_insert_at(
                xs.ptr,
                xs.len,
                1,
                (&raw const nine).cast(),
                8,
                None,
                None,
                std::ptr::null(),
                &raw mut a,
            );
            assert_eq!(a.ptr, xs.ptr);
            assert_eq!(read(&a), [1, 9, 2, 3]);
            buri_rt_map_replace_at(
                a.ptr,
                a.len,
                3,
                (&raw const nine).cast(),
                8,
                None,
                None,
                std::ptr::null(),
                &raw mut b,
            );
            assert_eq!(b.ptr, xs.ptr);
            assert_eq!(read(&b), [1, 9, 2, 9]);
            buri_rt_map_remove_at(b.ptr, b.len, 0, 8, None, None, std::ptr::null(), &raw mut c);
            assert_eq!(c.ptr, xs.ptr);
            assert_eq!(read(&c), [9, 2, 9]);
            // The slot the removal freed is spare again.
            assert_eq!(c.ptr.add(24).cast::<i64>().read(), 0);
            assert_eq!(buri_rt_rc(c.ptr), 1);
            buri_rt_free(c.ptr);
        }
    }

    #[test]
    fn a_list_held_twice_is_copied_and_left_as_it_was() {
        let xs = ints(&[1, 2, 3], 4);
        let mut out = empty();
        let nine: i64 = 9;
        // SAFETY: a second count stands for a second holder; the splice owns
        // one of the two and gives it back.
        unsafe {
            buri_rt_incref(xs.ptr);
            buri_rt_map_replace_at(
                xs.ptr,
                xs.len,
                1,
                (&raw const nine).cast(),
                8,
                None,
                None,
                std::ptr::null(),
                &raw mut out,
            );
            assert_ne!(out.ptr, xs.ptr);
            assert_eq!(read(&out), [1, 9, 3]);
            assert_eq!(read(&xs), [1, 2, 3]);
            assert_eq!(buri_rt_rc(xs.ptr), 1);
            buri_rt_free(out.ptr);
            buri_rt_free(xs.ptr);
        }
    }

    #[test]
    fn the_paths_past_the_write_in_place_copy_a_list_held_twice() {
        let xs = ints(&[1, 2, 3], 4);
        let nine: i64 = 9;
        let item = (&raw const nine).cast();
        // SAFETY: a second count stands for a second holder; each splice owns
        // one count and gives it back, so the test takes one per splice.
        unsafe {
            buri_rt_incref(xs.ptr);
            buri_rt_incref(xs.ptr);
            let null = std::ptr::null();
            let replaced =
                buri_rt_map_replace_at_slow(xs.ptr, xs.len, 1, item, 8, None, None, null);
            let inserted = buri_rt_map_insert_at_slow(xs.ptr, xs.len, 1, item, 8, None, None, null);
            assert_eq!(read(&replaced), [1, 9, 3]);
            assert_eq!(read(&inserted), [1, 9, 2, 3]);
            assert_eq!(read(&xs), [1, 2, 3]);
            assert_eq!(buri_rt_rc(xs.ptr), 1);
            buri_rt_free(replaced.ptr);
            buri_rt_free(inserted.ptr);
            buri_rt_free(xs.ptr);
        }
    }

    #[test]
    fn the_owning_replace_never_answers_a_shared_block() {
        let _latch = crate::memory::latch();
        let xs = ints(&[1, 2, 3], 4);
        let nine: i64 = 9;
        let item = (&raw const nine).cast();
        // SAFETY: a second count stands for a second holder; each splice owns
        // one count and gives it back.
        unsafe {
            buri_rt_incref(xs.ptr);
            buri_rt_incref(xs.ptr);
            let null = std::ptr::null();
            let outside =
                buri_rt_map_replace_at_owned(xs.ptr, xs.len, 7, item, 8, None, None, null);
            let inside = buri_rt_map_replace_at_owned(xs.ptr, xs.len, 0, item, 8, None, None, null);
            assert_ne!(outside.ptr, xs.ptr);
            assert_eq!(read(&outside), [1, 2, 3]);
            assert_eq!(read(&inside), [9, 2, 3]);
            assert_eq!(buri_rt_rc(xs.ptr), 1);
            // Held once now: both write in place, or change nothing.
            let same = buri_rt_map_replace_at_owned(xs.ptr, xs.len, 9, item, 8, None, None, null);
            assert_eq!(same.ptr, xs.ptr);
            let written =
                buri_rt_map_replace_at_owned(xs.ptr, xs.len, 2, item, 8, None, None, null);
            assert_eq!(written.ptr, xs.ptr);
            assert_eq!(read(&written), [1, 2, 9]);
            buri_rt_free(outside.ptr);
            buri_rt_free(inside.ptr);
            buri_rt_free(xs.ptr);
        }
    }

    #[test]
    fn a_lent_replace_copies_and_leaves_the_count_alone() {
        let _latch = crate::memory::latch();
        let xs = ints(&[1, 2, 3], 4);
        let nine: i64 = 9;
        let item = (&raw const nine).cast();
        // SAFETY: the test holds the only count and lends the list to both
        // splices, which take none.
        unsafe {
            let null = std::ptr::null();
            let outside = buri_rt_map_replace_at_lent(xs.ptr, xs.len, 7, item, 8, None, None, null);
            let inside = buri_rt_map_replace_at_lent(xs.ptr, xs.len, 1, item, 8, None, None, null);
            assert_ne!(outside.ptr, xs.ptr);
            assert_ne!(inside.ptr, xs.ptr);
            assert_eq!(read(&outside), [1, 2, 3]);
            assert_eq!(read(&inside), [1, 9, 3]);
            assert_eq!(read(&xs), [1, 2, 3]);
            assert_eq!(buri_rt_rc(xs.ptr), 1);
            assert_eq!(buri_rt_rc(inside.ptr), 1);
            buri_rt_free(outside.ptr);
            buri_rt_free(inside.ptr);
            buri_rt_free(xs.ptr);
        }
    }

    #[test]
    fn an_owned_list_is_a_copy_only_where_it_is_shared() {
        let _latch = crate::memory::latch();
        let xs = ints(&[1, 2, 3], 4);
        // SAFETY: a second count stands for a second holder; each call owns
        // one count.
        unsafe {
            let same = buri_rt_list_owned(xs.ptr, xs.len, 8, None, None);
            assert_eq!(same, xs.ptr);
            buri_rt_incref(xs.ptr);
            let copy = buri_rt_list_owned(xs.ptr, xs.len, 8, None, None);
            assert_ne!(copy, xs.ptr);
            assert_eq!(buri_rt_rc(xs.ptr), 1);
            let copied = BuriList {
                ptr: copy,
                len: xs.len,
            };
            assert_eq!(read(&copied), [1, 2, 3]);
            buri_rt_free(copy);
            buri_rt_free(xs.ptr);
        }
    }

    #[test]
    fn a_reserved_list_has_room_for_its_pushes() {
        let _latch = crate::memory::latch();
        // SAFETY: each call owns the count it is handed; a second count
        // stands for a second holder.
        unsafe {
            let none = buri_rt_list_reserve(std::ptr::null(), 0, 0, 8, None, None);
            assert!(none.is_null());
            let fresh = buri_rt_list_reserve(std::ptr::null(), 0, 5, 8, None, None);
            assert_eq!(buri_rt_cap(fresh), BURI_RT_GROWTH_FLOOR);
            buri_rt_free(fresh);
            let fresh = buri_rt_list_reserve(std::ptr::null(), 0, 10, 8, None, None);
            assert_eq!(buri_rt_cap(fresh), 128);
            buri_rt_free(fresh);
            let huge = buri_rt_list_reserve(std::ptr::null(), 0, i64::MAX, 8, None, None);
            assert_eq!(buri_rt_cap(huge), RESERVED_AT_MOST);
            buri_rt_free(huge);
            let xs = ints(&[1, 2, 3], 4);
            let roomy = buri_rt_list_reserve(xs.ptr, xs.len, 1, 8, None, None);
            assert_eq!(roomy, xs.ptr);
            let grown = buri_rt_list_reserve(xs.ptr, xs.len, 3, 8, None, None);
            assert_ne!(grown, xs.ptr);
            assert_eq!(buri_rt_cap(grown), 64);
            let grown = BuriList {
                ptr: grown,
                len: xs.len,
            };
            assert_eq!(read(&grown), [1, 2, 3]);
            buri_rt_incref(grown.ptr);
            let copy = buri_rt_list_reserve(grown.ptr, grown.len, 1, 8, None, None);
            assert_ne!(copy, grown.ptr);
            assert_eq!(buri_rt_cap(copy), BURI_RT_GROWTH_FLOOR);
            assert_eq!(buri_rt_rc(grown.ptr), 1);
            buri_rt_free(copy);
            buri_rt_free(grown.ptr);
        }
    }

    /// An `exchangeAt` answer: the list, then the element.
    #[repr(C)]
    struct Exchanged {
        list: BuriList,
        old: i64,
    }

    fn exchanged() -> Exchanged {
        Exchanged {
            list: empty(),
            old: 0,
        }
    }

    thread_local! {
        /// The elements [`count_retain`] was handed, on this test's thread.
        static RETAINED: Cell<Vec<i64>> = const { Cell::new(Vec::new()) };
    }

    extern "C" fn count_retain(p: *mut u8) {
        // SAFETY: the splice hands its retain glue one live `i64` element.
        let x = unsafe { p.cast::<i64>().read() };
        let mut seen = RETAINED.take();
        seen.push(x);
        RETAINED.set(seen);
    }

    /// Takes `memory::latch`, as [`a_list_held_once_is_spliced_in_place`]
    /// does.
    #[test]
    fn an_exchange_in_a_list_held_once_moves_the_element_out() {
        let _latch = crate::memory::latch();
        let xs = ints(&[1, 2, 3], 4);
        let mut out = exchanged();
        let nine: i64 = 9;
        // SAFETY: the call owns the one count, and hands it to its result.
        unsafe {
            buri_rt_map_exchange_at(
                xs.ptr,
                xs.len,
                1,
                (&raw const nine).cast(),
                8,
                Some(count_retain),
                Some(count_release),
                std::ptr::null(),
                (&raw mut out).cast(),
            );
            assert_eq!(out.list.ptr, xs.ptr);
            assert_eq!(read(&out.list), [1, 9, 3]);
            assert_eq!(out.old, 2);
            assert_eq!(RETAINED.take(), Vec::<i64>::new());
            assert_eq!(RELEASED.take(), Vec::<i64>::new());
            buri_rt_free(out.list.ptr);
        }
    }

    #[test]
    fn an_exchange_in_a_list_held_twice_copies_and_retains_the_element() {
        let xs = ints(&[1, 2, 3], 4);
        let mut out = exchanged();
        let nine: i64 = 9;
        // SAFETY: a second count stands for a second holder; the splice owns
        // one of the two and gives it back.
        unsafe {
            buri_rt_incref(xs.ptr);
            buri_rt_map_exchange_at(
                xs.ptr,
                xs.len,
                2,
                (&raw const nine).cast(),
                8,
                Some(count_retain),
                Some(count_release),
                std::ptr::null(),
                (&raw mut out).cast(),
            );
            assert_ne!(out.list.ptr, xs.ptr);
            assert_eq!(read(&out.list), [1, 2, 9]);
            assert_eq!(read(&xs), [1, 2, 3]);
            assert_eq!(out.old, 3);
            assert_eq!(RETAINED.take(), [3, 1, 2]);
            assert_eq!(RELEASED.take(), Vec::<i64>::new());
            assert_eq!(buri_rt_rc(xs.ptr), 1);
            buri_rt_free(out.list.ptr);
            buri_rt_free(xs.ptr);
        }
    }

    #[test]
    fn an_exchange_outside_the_list_hands_the_item_back() {
        let xs = ints(&[1, 2], 2);
        let nine: i64 = 9;
        for at in [-1, 2] {
            let mut out = exchanged();
            // SAFETY: the call owns the one count, and hands it to its result.
            unsafe {
                buri_rt_map_exchange_at(
                    xs.ptr,
                    xs.len,
                    at,
                    (&raw const nine).cast(),
                    8,
                    Some(count_retain),
                    Some(count_release),
                    std::ptr::null(),
                    (&raw mut out).cast(),
                );
                assert_eq!(out.list.ptr, xs.ptr);
                assert_eq!(read(&out.list), [1, 2]);
                assert_eq!(out.old, 9);
            }
        }
        assert_eq!(RETAINED.take(), Vec::<i64>::new());
        assert_eq!(RELEASED.take(), Vec::<i64>::new());
        // SAFETY: the one count is the test's again.
        unsafe { buri_rt_free(xs.ptr) };
    }

    #[test]
    fn an_insert_past_the_capacity_grows_and_frees_the_old_block() {
        let _latch = crate::memory::latch();
        let xs = ints(&[1, 2], 2);
        let mut out = empty();
        let nine: i64 = 9;
        // SAFETY: the call owns the one count.
        unsafe {
            buri_rt_map_insert_at(
                xs.ptr,
                xs.len,
                5,
                (&raw const nine).cast(),
                8,
                None,
                None,
                std::ptr::null(),
                &raw mut out,
            );
            assert_eq!(read(&out), [1, 2, 9]);
            assert!(buri_rt_cap(out.ptr) >= 24);
            buri_rt_free(out.ptr);
        }
    }

    /// A **marked** list held once is copied rather than written into: a
    /// marked block's count of one may be borrowed by several threads
    /// (`buri_rt_unique_cap`), so it is no licence for a write inside it.
    #[test]
    fn a_marked_list_held_once_is_copied_and_given_back() {
        let _latch = crate::memory::latch();
        crate::memory::share_now();
        let xs = ints(&[1, 2, 3], 4);
        let mut out = empty();
        let nine: i64 = 9;
        // SAFETY: the call owns the one count, and gives it back on the copy.
        unsafe {
            buri_rt_map_replace_at(
                xs.ptr,
                xs.len,
                1,
                (&raw const nine).cast(),
                8,
                None,
                None,
                std::ptr::null(),
                &raw mut out,
            );
            assert_ne!(out.ptr, xs.ptr);
            assert_eq!(read(&out), [1, 9, 3]);
            crate::memory::buri_rt_decref(out.ptr, None);
        }
        crate::memory::forget_values_may_cross_tasks();
    }

    #[test]
    fn removing_the_last_element_keeps_the_block() {
        let _latch = crate::memory::latch();
        let xs = ints(&[7], 1);
        let mut out = ints(&[], 1);
        let spare_block = out.ptr;
        // SAFETY: the call owns the one count, and hands it back with the
        // emptied list.
        unsafe {
            buri_rt_map_remove_at(
                xs.ptr,
                xs.len,
                0,
                8,
                None,
                None,
                std::ptr::null(),
                &raw mut out,
            );
            assert_eq!(out.ptr, xs.ptr);
            assert_eq!(out.len, 0);
            crate::memory::buri_rt_decref(out.ptr, None);
            buri_rt_free(spare_block);
        }
    }

    thread_local! {
        /// The elements [`count_release`] was handed, on this test's thread.
        static RELEASED: Cell<Vec<i64>> = const { Cell::new(Vec::new()) };
    }

    extern "C" fn count_release(p: *mut u8) {
        // SAFETY: the slice hands its release glue one live `i64` element.
        let x = unsafe { p.cast::<i64>().read() };
        let mut seen = RELEASED.take();
        seen.push(x);
        RELEASED.set(seen);
    }

    /// Takes `memory::latch`, as [`a_list_held_once_is_spliced_in_place`]
    /// does.
    #[test]
    fn a_rest_slice_of_a_list_held_once_drops_its_head_in_place() {
        let _latch = crate::memory::latch();
        let xs = ints(&[1, 2, 3, 4], 4);
        let mut out = empty();
        // SAFETY: the call owns the one count, and hands it to its result.
        unsafe {
            buri_rt_list_slice_owned(
                xs.ptr,
                xs.len,
                2,
                8,
                None,
                Some(count_release),
                &raw mut out,
            );
            assert_eq!(out.ptr, xs.ptr);
            assert_eq!(read(&out), [3, 4]);
            assert_eq!(RELEASED.take(), [1, 2]);
            // The slots the head freed are spare again.
            assert_eq!(out.ptr.add(16).cast::<i64>().read(), 0);
            assert_eq!(out.ptr.add(24).cast::<i64>().read(), 0);
            assert_eq!(buri_rt_rc(out.ptr), 1);
            buri_rt_free(out.ptr);
        }
    }

    #[test]
    fn a_rest_slice_of_a_list_held_twice_is_a_copy() {
        let xs = ints(&[1, 2, 3], 4);
        let mut out = empty();
        // SAFETY: a second count stands for a second holder; the slice owns
        // one of the two and gives it back.
        unsafe {
            buri_rt_incref(xs.ptr);
            buri_rt_list_slice_owned(
                xs.ptr,
                xs.len,
                1,
                8,
                None,
                Some(count_release),
                &raw mut out,
            );
            assert_ne!(out.ptr, xs.ptr);
            assert_eq!(read(&out), [2, 3]);
            assert_eq!(read(&xs), [1, 2, 3]);
            assert_eq!(RELEASED.take(), Vec::<i64>::new());
            assert_eq!(buri_rt_rc(xs.ptr), 1);
            buri_rt_free(out.ptr);
            buri_rt_free(xs.ptr);
        }
    }

    #[test]
    fn a_rest_slice_that_keeps_nothing_keeps_the_block() {
        let _latch = crate::memory::latch();
        let xs = ints(&[7], 1);
        let mut out = ints(&[], 1);
        let spare_block = out.ptr;
        // SAFETY: the call owns the one count.
        unsafe {
            buri_rt_list_slice_owned(
                xs.ptr,
                xs.len,
                1,
                8,
                None,
                Some(count_release),
                &raw mut out,
            );
            assert_eq!(out.ptr, xs.ptr);
            assert_eq!(out.len, 0);
            assert_eq!(RELEASED.take(), [7]);
            crate::memory::buri_rt_decref(out.ptr, None);
            buri_rt_free(spare_block);
        }
    }

    /// A list of zero-sized elements has no block, only a length.
    #[test]
    fn a_rest_slice_of_zero_sized_elements_is_a_length() {
        let mut out = ints(&[], 1);
        let spare_block = out.ptr;
        // SAFETY: a null block owns nothing.
        unsafe {
            buri_rt_list_slice_owned(std::ptr::null(), 5, 1, 0, None, None, &raw mut out);
            assert!(out.ptr.is_null());
            assert_eq!(out.len, 4);
            buri_rt_free(spare_block);
        }
    }
}
