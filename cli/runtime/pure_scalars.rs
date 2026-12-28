#![forbid(unsafe_code)]

//! Pure, zero-dependency UTF-8 scalar-index arithmetic, interval containment,
//! and checkpoint search helpers shared directly between `cli/runtime/scalars.rs`
//! and `crates/kernel` (extracted to Lean 4 via Hax).

/// The shortest view worth indexing, in bytes.
pub const KEPT_FROM: usize = 256;

/// Bytes per checkpoint entry in a scalar index.
pub const STRIDE: usize = 64;

/// Number of kept scalar indices in the ring buffer.
pub const SLOTS: usize = 4;

/// Whether `b` is a UTF-8 scalar leading byte (not a `10xxxxxx` continuation byte).
#[inline(always)]
pub const fn is_utf8_scalar_start(b: u8) -> bool {
    (b & 0xC0) != 0x80
}

/// Number of checkpoint entries needed for a slice of `byte_len` bytes.
///
/// Always `>= 1` and never overflows `usize` because `byte_len / STRIDE < usize::MAX`.
#[inline]
pub const fn marks_count(byte_len: usize) -> usize {
    (byte_len / STRIDE).wrapping_add(1)
}

/// Checkpoint bucket index for byte offset `at`.
#[inline(always)]
pub const fn stride_bucket(at: usize) -> usize {
    at / STRIDE
}

/// Starting byte offset of checkpoint bucket `bucket`.
#[inline(always)]
pub const fn stride_start(bucket: usize) -> usize {
    bucket.saturating_mul(STRIDE)
}

/// Exclusive end byte offset of the checkpoint run starting at `from`, clamped to `byte_len`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on range clamp"
)]
pub const fn stride_end(from: usize, byte_len: usize) -> usize {
    let end = from.saturating_add(STRIDE);
    match end < byte_len {
        true => end,
        false => byte_len,
    }
}

/// Next slot index in the `SLOTS`-entry ring buffer.
#[inline(always)]
pub const fn next_slot(slot: usize) -> usize {
    slot.wrapping_add(1) % SLOTS
}

/// Overflow-free check that an indexed view `(ix_base, [ix_start, ix_start + ix_len))`
/// covers the requested sub-view `(base, [start, start + len))`.
#[inline]
pub const fn index_covers(
    ix_base: usize,
    ix_start: usize,
    ix_len: usize,
    base: usize,
    start: usize,
    len: usize,
) -> bool {
    let same_base = ix_base == base;
    let after_start = ix_start <= start;
    let rel = start.wrapping_sub(ix_start);
    let rel_in = rel <= ix_len;
    let rem = ix_len.wrapping_sub(rel);
    let fits = len <= rem;
    same_base & after_start & rel_in & fits
}

/// Counts UTF-8 scalar start bytes in `bytes`.
#[inline]
pub fn count_starts(bytes: &[u8]) -> usize {
    let mut count: usize = 0;
    let mut i: usize = 0;
    loop {
        match bytes.get(i) {
            Some(&b) => {
                count = count.wrapping_add(is_utf8_scalar_start(b) as usize);
                i = i.wrapping_add(1);
            }
            None => return count,
        }
    }
}

/// Helper reading a `u32` from a slice without returning a borrow.
#[inline(always)]
#[expect(
    clippy::manual_map,
    reason = "explicit match avoids closures for Hax extraction"
)]
fn slice_get_u32(slice: &[u32], idx: usize) -> Option<u32> {
    match slice.get(idx) {
        Some(&v) => Some(v),
        None => None,
    }
}

/// Binary search for the last checkpoint index `k` with `marks[k] <= g`,
/// matching `marks.partition_point(|m| *m as usize <= g).saturating_sub(1)`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids short-circuit branches under LLVM branch coverage"
)]
pub fn partition_bucket(marks: &[u32], g: usize) -> usize {
    let mut lo: usize = 0;
    let mut hi: usize = marks.len();
    loop {
        match lo < hi {
            false => return lo.saturating_sub(1),
            true => {
                let mid = lo.wrapping_add(hi.wrapping_sub(lo) / 2);
                match slice_get_u32(marks, mid) {
                    Some(v) => match (v as usize) <= g {
                        true => lo = mid.wrapping_add(1),
                        false => hi = mid,
                    },
                    None => return lo.saturating_sub(1),
                }
            }
        }
    }
}

/// Walks `bytes` to find the byte offset of the `index`-th UTF-8 scalar start,
/// or `bytes.len()` if fewer than `index + 1` scalars exist.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters in scalar walk"
)]
pub fn walk_scalar_offset(bytes: &[u8], index: usize) -> usize {
    let mut seen: usize = 0;
    let mut at: usize = 0;
    loop {
        match bytes.get(at) {
            Some(&b) => match is_utf8_scalar_start(b) {
                true => match seen == index {
                    true => return at,
                    false => {
                        seen = seen.wrapping_add(1);
                        at = at.wrapping_add(1);
                    }
                },
                false => {
                    at = at.wrapping_add(1);
                }
            },
            None => return bytes.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_scalar_start_classifies_all_bytes() {
        for b in 0u8..=255 {
            let expected = !(0x80..=0xBF).contains(&b);
            assert_eq!(is_utf8_scalar_start(b), expected, "byte {b:#x}");
        }
    }

    #[test]
    fn marks_and_stride_boundaries() {
        assert_eq!(marks_count(0), 1);
        assert_eq!(marks_count(63), 1);
        assert_eq!(marks_count(64), 2);
        assert_eq!(marks_count(usize::MAX), usize::MAX / STRIDE + 1);

        assert_eq!(stride_bucket(0), 0);
        assert_eq!(stride_bucket(63), 0);
        assert_eq!(stride_bucket(64), 1);
        assert_eq!(stride_start(0), 0);
        assert_eq!(stride_start(2), 128);
        assert_eq!(stride_start(usize::MAX), usize::MAX);

        assert_eq!(stride_end(0, 100), 64);
        assert_eq!(stride_end(64, 100), 100);
        assert_eq!(stride_end(usize::MAX, usize::MAX), usize::MAX);

        assert_eq!(next_slot(0), 1);
        assert_eq!(next_slot(3), 0);
        assert_eq!(next_slot(usize::MAX), 0);
    }

    #[test]
    fn index_covers_handles_overflow_and_containment() {
        assert!(index_covers(1, 100, 50, 1, 100, 50));
        assert!(index_covers(1, 100, 50, 1, 110, 40));
        assert!(index_covers(1, 100, 50, 1, 150, 0));
        assert!(!index_covers(1, 100, 50, 2, 100, 50));
        assert!(!index_covers(1, 100, 50, 1, 99, 1));
        assert!(!index_covers(1, 100, 50, 1, 110, 41));
        assert!(!index_covers(1, 100, 50, 1, 100, usize::MAX));
        assert!(!index_covers(1, usize::MAX - 10, 10, 1, usize::MAX - 5, 6));
        assert!(index_covers(1, usize::MAX - 10, 10, 1, usize::MAX - 5, 5));
    }

    #[test]
    fn count_starts_and_walk_scalar_offset() {
        let s = "aé語😀";
        let bytes = s.as_bytes();
        assert_eq!(count_starts(&[]), 0);
        assert_eq!(count_starts(bytes), 4);
        assert_eq!(walk_scalar_offset(&[], 0), 0);
        assert_eq!(walk_scalar_offset(bytes, 0), 0);
        assert_eq!(walk_scalar_offset(bytes, 1), 1);
        assert_eq!(walk_scalar_offset(bytes, 2), 3);
        assert_eq!(walk_scalar_offset(bytes, 3), 6);
        assert_eq!(walk_scalar_offset(bytes, 4), bytes.len());
        assert_eq!(walk_scalar_offset(bytes, usize::MAX), bytes.len());
    }

    #[test]
    fn partition_bucket_matches_partition_point() {
        assert_eq!(partition_bucket(&[], 0), 0);
        let marks = [0u32, 32, 64, 64, 100];
        for g in 0..=110 {
            let expected = marks
                .partition_point(|m| *m as usize <= g)
                .saturating_sub(1);
            assert_eq!(partition_bucket(&marks, g), expected, "g={g}");
        }
    }
}
