#![forbid(unsafe_code)]

//! Pure, zero-dependency allocator size-class, page-layout, capacity-word
//! bit-packing, growth, and arena-block arithmetic shared directly between
//! `cli/runtime/{allocator,memory}.rs` and `crates/kernel` (extracted to Lean 4 via Hax).

/// Small-block allocation quantum and maximum alignment served by the slab allocator.
pub const ALLOC_STEP: usize = 16;

/// Upper bound of the linear 16-byte size-class range.
pub const ALLOC_LINEAR: usize = 128;

/// `log2(ALLOC_LINEAR)`.
pub const ALLOC_LINEAR_SHIFT: usize = 7;

/// Number of linear size classes (`16, 32, ..., 128`).
pub const ALLOC_LINEAR_CLASSES: usize = ALLOC_LINEAR / ALLOC_STEP;

/// `log2(ALLOC_MAX_SMALL)`.
pub const ALLOC_MAX_SMALL_SHIFT: u32 = 12;

/// Largest block size served by a slab page (4 KiB).
pub const ALLOC_MAX_SMALL: usize = 1 << ALLOC_MAX_SMALL_SHIFT;

/// Total number of small size classes (8 linear + 20 logarithmic = 28).
pub const ALLOC_CLASSES: usize =
    ALLOC_LINEAR_CLASSES + 4 * (ALLOC_MAX_SMALL_SHIFT as usize - ALLOC_LINEAR_SHIFT);

/// Slab page size (32 KiB).
pub const ALLOC_PAGE: usize = 32 << 10;

/// Reserved page-header prefix at the start of every slab page (two 128-byte cache lines).
pub const ALLOC_HEADER: usize = 256;

/// Runtime heap-block header size in bytes (rc + cap).
pub const BURI_RT_HEADER: usize = 16;

/// Runtime heap-block alignment in bytes.
pub const BURI_RT_ALIGN: usize = 16;

/// Minimum capacity floor when growing a dynamic heap block.
pub const BURI_RT_GROWTH_FLOOR: u64 = 64;

/// Standard scoped-arena mapping block size (64 KiB).
pub const BURI_RT_ARENA_BLOCK: usize = 64 * 1024;

/// Bit 63 of `Header::cap`: block may be shared across threads.
pub const BURI_RT_CAP_SHARED: u64 = 1 << 63;

/// Bit 62 of `Header::cap`: block lives in a scoped arena.
pub const BURI_RT_CAP_ARENA: u64 = 1 << 62;

/// Bit 61 of `Header::cap`: block is transitively settled.
pub const BURI_RT_CAP_SETTLED: u64 = 1 << 61;

/// Mask extracting the usable payload capacity from `Header::cap` (low 61 bits).
pub const BURI_RT_CAP_MASK: u64 = !(BURI_RT_CAP_SHARED | BURI_RT_CAP_ARENA | BURI_RT_CAP_SETTLED);

/// Flag bits preserved across `buri_rt_realloc`.
pub const BURI_RT_CAP_FLAGS: u64 = BURI_RT_CAP_SHARED | BURI_RT_CAP_ARENA;

/// Smallest total block size (header included) eligible for direct `mmap`.
pub const MAPPED_MIN: usize = 128 << 10;

/// Alignment granularity for direct `mmap` block lengths (16 KiB).
pub const MAPPED_ALIGN: usize = 16 << 10;

/// Block size in bytes for slab size class `c` (`0 <= c < ALLOC_CLASSES`),
/// or `ALLOC_STEP` if `c` is out of range.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on size-class formula"
)]
pub const fn alloc_class_size(c: usize) -> usize {
    match c < ALLOC_CLASSES {
        false => ALLOC_STEP,
        true => match c < ALLOC_LINEAR_CLASSES {
            true => c.wrapping_add(1).wrapping_mul(ALLOC_STEP),
            false => {
                let k = c.wrapping_sub(ALLOC_LINEAR_CLASSES);
                let e = ALLOC_LINEAR_SHIFT.wrapping_add(k / 4);
                let base = 1usize << (e as u32);
                let step_mul = (k % 4).wrapping_add(1);
                let step_shift = e.wrapping_sub(2) as u32;
                base.wrapping_add(step_mul << step_shift)
            }
        },
    }
}

/// Smallest size class `c < ALLOC_CLASSES` whose block size is at least `step * ALLOC_STEP`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on size-class lookup construction"
)]
pub const fn alloc_class_for_step(step: usize) -> usize {
    let target = step.saturating_mul(ALLOC_STEP);
    let mut c: usize = 0;
    loop {
        match c.wrapping_add(1) < ALLOC_CLASSES {
            false => return c,
            true => match alloc_class_size(c) >= target {
                true => return c,
                false => c = c.wrapping_add(1),
            },
        }
    }
}

/// Computes the 16-byte step index `ceil(size / ALLOC_STEP)` for a small allocation
/// request `(size, align)`, or `None` if it must go to the system allocator.
#[inline(always)]
#[expect(
    clippy::match_bool,
    reason = "bitwise condition + match avoids short-circuit branches under LLVM branch coverage"
)]
pub const fn alloc_small_step_index(size: usize, align: usize) -> Option<usize> {
    match (size > ALLOC_MAX_SMALL) | (align > ALLOC_STEP) {
        true => None,
        false => Some(size.div_ceil(ALLOC_STEP)),
    }
}

/// Whether address `addr` lies in the half-open reserved range `[base, base + range)`
/// (in modular `usize` arithmetic, matching `allocator.rs::page_of`).
#[inline(always)]
pub const fn page_in_range(addr: usize, base: usize, range: usize) -> bool {
    addr.wrapping_sub(base) < range
}

/// Rounds `addr` down to the enclosing `ALLOC_PAGE`-aligned page base.
#[inline(always)]
pub const fn page_align_down(addr: usize) -> usize {
    addr & !ALLOC_PAGE.wrapping_sub(1)
}

/// Byte offset to add to `addr` to reach the next `ALLOC_PAGE` boundary (`0 <= delta < ALLOC_PAGE`).
#[inline(always)]
pub const fn page_align_up_delta(addr: usize) -> usize {
    addr.wrapping_neg() % ALLOC_PAGE
}

/// Number of blocks of `slot_size` bytes that fit in one slab page after `ALLOC_HEADER`.
#[inline]
pub const fn page_block_count(slot_size: usize) -> usize {
    match ALLOC_PAGE.wrapping_sub(ALLOC_HEADER).checked_div(slot_size) {
        Some(n) => n,
        None => 0,
    }
}

/// Exclusive end byte offset of the last block carved from a slab page of `slot_size` bytes.
#[inline]
pub const fn page_end_offset(slot_size: usize) -> usize {
    ALLOC_HEADER.wrapping_add(page_block_count(slot_size).wrapping_mul(slot_size))
}

/// Packs a payload capacity (low 61 bits) and header flags (top 3 bits) into `Header::cap`.
#[inline(always)]
pub const fn pack_cap_word(cap: u64, flags: u64) -> u64 {
    (cap & BURI_RT_CAP_MASK) | (flags & !BURI_RT_CAP_MASK)
}

/// Extracts the usable payload capacity (low 61 bits) from `Header::cap`.
#[inline(always)]
pub const fn unpack_cap(word: u64) -> u64 {
    word & BURI_RT_CAP_MASK
}

/// Extracts the top 3 flag bits from `Header::cap`.
#[inline(always)]
pub const fn unpack_cap_flags(word: u64) -> u64 {
    word & !BURI_RT_CAP_MASK
}

/// Computes the grown payload capacity for a block needing `needed` bytes with header word `old_cap`.
///
/// Masks off the top flag bits of `old_cap` before doubling, takes the maximum with
/// `needed` and `BURI_RT_GROWTH_FLOOR`, and saturates on `u64` overflow.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on growth max"
)]
pub const fn grown_capacity(needed: u64, old_cap: u64) -> u64 {
    let old = old_cap & BURI_RT_CAP_MASK;
    let doubled = old.saturating_mul(2);
    let best = match needed >= doubled {
        true => needed,
        false => doubled,
    };
    match best >= BURI_RT_GROWTH_FLOOR {
        true => best,
        false => BURI_RT_GROWTH_FLOOR,
    }
}

/// Checked total allocation size (`payload + BURI_RT_HEADER`) guaranteed to satisfy
/// `core::alloc::Layout::from_size_align(bytes, BURI_RT_ALIGN)`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on layout-size bound"
)]
pub const fn checked_block_size(payload: u64) -> Option<usize> {
    let max_layout_size = (isize::MAX as usize).wrapping_sub(BURI_RT_ALIGN.wrapping_sub(1));
    let max_payload = max_layout_size.wrapping_sub(BURI_RT_HEADER) as u64;
    match payload <= max_payload {
        true => Some((payload as usize).wrapping_add(BURI_RT_HEADER)),
        false => None,
    }
}

/// Total bytes occupied by a block of `payload` usable bytes inside a scoped arena:
/// `payload + BURI_RT_HEADER` rounded up to `BURI_RT_ALIGN`, saturating cleanly to
/// the largest `BURI_RT_ALIGN`-aligned `usize` on overflow.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on arena alignment saturation"
)]
pub const fn arena_block_bytes(payload: u64) -> usize {
    let mask = BURI_RT_ALIGN.wrapping_sub(1);
    let max_aligned = usize::MAX & !mask;
    match payload > (max_aligned.wrapping_sub(BURI_RT_HEADER) as u64) {
        true => max_aligned,
        false => {
            (payload as usize)
                .wrapping_add(BURI_RT_HEADER)
                .wrapping_add(mask)
                & !mask
        }
    }
}

/// Rounds `bytes` up to a positive multiple of `BURI_RT_ARENA_BLOCK` (64 KiB),
/// returning `None` if rounding would overflow `usize`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on arena block length rounding"
)]
pub const fn arena_block_len_checked(bytes: usize) -> Option<usize> {
    let mask = BURI_RT_ARENA_BLOCK.wrapping_sub(1);
    match bytes == 0 {
        true => Some(BURI_RT_ARENA_BLOCK),
        false => match bytes > usize::MAX.wrapping_sub(mask) {
            true => None,
            false => Some(bytes.wrapping_add(mask) & !mask),
        },
    }
}

/// Packs an arena table `(slot, generation)` pair into an opaque `i64` handle.
#[inline(always)]
pub const fn pack_arena_handle(slot: usize, generation: u32) -> i64 {
    let bits = ((generation as u64) << 32) | ((slot as u64) & 0xffff_ffff);
    bits as i64
}

/// Unpacks an opaque `i64` arena handle into `(slot, generation)`.
#[inline(always)]
pub const fn unpack_arena_handle(handle: i64) -> (usize, u32) {
    let bits = handle as u64;
    ((bits & 0xffff_ffff) as usize, (bits >> 32) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_classes_are_strictly_increasing_aligned_and_cover_max_small() {
        let mut prev = 0usize;
        for c in 0..ALLOC_CLASSES {
            let sz = alloc_class_size(c);
            assert!((ALLOC_STEP..=ALLOC_MAX_SMALL).contains(&sz));
            assert_eq!(sz % ALLOC_STEP, 0);
            assert!(sz > prev, "class {c} size {sz} <= prev {prev}");
            prev = sz;
        }
        assert_eq!(alloc_class_size(0), ALLOC_STEP);
        assert_eq!(alloc_class_size(ALLOC_CLASSES - 1), ALLOC_MAX_SMALL);
        assert_eq!(alloc_class_size(ALLOC_CLASSES), ALLOC_STEP);

        for step in 0..=(ALLOC_MAX_SMALL / ALLOC_STEP) {
            let c = alloc_class_for_step(step);
            assert!(c < ALLOC_CLASSES);
            let sz = alloc_class_size(c);
            assert!(sz >= step * ALLOC_STEP);
            if c > 0 {
                assert!(alloc_class_size(c - 1) < step * ALLOC_STEP);
            }
        }
    }

    #[test]
    fn small_step_index_and_page_math_boundaries() {
        assert_eq!(alloc_small_step_index(0, 1), Some(0));
        assert_eq!(alloc_small_step_index(1, 16), Some(1));
        assert_eq!(alloc_small_step_index(4096, 16), Some(256));
        assert_eq!(alloc_small_step_index(4097, 16), None);
        assert_eq!(alloc_small_step_index(16, 32), None);

        assert!(page_in_range(0x1000, 0x1000, 0x2000));
        assert!(!page_in_range(0x3000, 0x1000, 0x2000));
        assert_eq!(page_align_down(0), 0);
        assert_eq!(page_align_down(ALLOC_PAGE + 123), ALLOC_PAGE);
        assert_eq!(page_align_up_delta(0), 0);
        assert_eq!(page_align_up_delta(1), ALLOC_PAGE - 1);
        assert_eq!(
            (1usize.wrapping_add(page_align_up_delta(1))) % ALLOC_PAGE,
            0
        );

        assert_eq!(page_block_count(0), 0);
        assert_eq!(page_end_offset(0), ALLOC_HEADER);
        for c in 0..ALLOC_CLASSES {
            let sz = alloc_class_size(c);
            let blocks = page_block_count(sz);
            let end = page_end_offset(sz);
            assert!(blocks >= 7);
            assert!((ALLOC_HEADER..=ALLOC_PAGE).contains(&end));
            assert_eq!(end - ALLOC_HEADER, blocks * sz);
        }
    }

    #[test]
    fn cap_packing_growth_and_checked_layout_sizes() {
        let all_flags = BURI_RT_CAP_SHARED | BURI_RT_CAP_ARENA | BURI_RT_CAP_SETTLED;
        for cap in [0u64, 1, 64, BURI_RT_CAP_MASK] {
            for flags in [0u64, BURI_RT_CAP_SHARED, BURI_RT_CAP_ARENA, all_flags] {
                let word = pack_cap_word(cap, flags);
                assert_eq!(unpack_cap(word), cap);
                assert_eq!(unpack_cap_flags(word), flags);
            }
        }

        assert_eq!(grown_capacity(0, 0), BURI_RT_GROWTH_FLOOR);
        assert_eq!(grown_capacity(100, 10), 100);
        assert_eq!(grown_capacity(10, 100 | BURI_RT_CAP_SHARED), 200);
        assert_eq!(grown_capacity(u64::MAX, BURI_RT_CAP_MASK), u64::MAX);

        assert_eq!(checked_block_size(0), Some(BURI_RT_HEADER));
        assert_eq!(checked_block_size(u64::MAX), None);

        assert_eq!(arena_block_bytes(0), 16);
        assert_eq!(arena_block_bytes(1), 32);
        assert_eq!(arena_block_bytes(16), 32);
        assert_eq!(arena_block_bytes(u64::MAX), usize::MAX & !15);

        assert_eq!(arena_block_len_checked(0), Some(BURI_RT_ARENA_BLOCK));
        assert_eq!(arena_block_len_checked(1), Some(BURI_RT_ARENA_BLOCK));
        assert_eq!(
            arena_block_len_checked(BURI_RT_ARENA_BLOCK),
            Some(BURI_RT_ARENA_BLOCK)
        );
        assert_eq!(
            arena_block_len_checked(BURI_RT_ARENA_BLOCK + 1),
            Some(2 * BURI_RT_ARENA_BLOCK)
        );
        assert_eq!(arena_block_len_checked(usize::MAX), None);

        for (slot, generation) in [(0usize, 0u32), (42, 7), (u32::MAX as usize, u32::MAX)] {
            let h = pack_arena_handle(slot, generation);
            assert_eq!(unpack_arena_handle(h), (slot, generation));
        }
    }
}
