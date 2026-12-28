//! Pure integer `±1` overflow-trap elision, `U64 < ArrayLen => I64 < ArrayLen`
//! narrowing, and checked range-length guards extracted to Lean 4 via Hax and
//! called directly by `crates/middle/src/compiler/middle/{narrow.rs,lower/lists.rs}`.

/// The longest `list.range` a loop that builds a list from it counts:
/// `2^47` elements. Its own block would take `2^50` bytes, which no allocator
/// gives, and a list of `2^47` elements of up to `2^16` bytes each still has a
/// size an `Int` (`i64`) holds.
pub const LONGEST_RANGE: i64 = 1_i64 << 47;

/// Returns whether a checked `+ 1` on an `i64` value `x` can be lowered to a
/// plain `add` without overflow checking, given whether an upper bound
/// `upper_bound` is known (`x < upper_bound` when `is_strict`, or
/// `x <= upper_bound` when `!is_strict`).
///
/// Sound because:
/// - if `x < upper_bound` for any `upper_bound: i64`, then `x <= i64::MAX - 1`,
///   so `x + 1 <= i64::MAX`;
/// - if `x <= upper_bound` and `upper_bound < i64::MAX`, then
///   `x + 1 <= upper_bound + 1 <= i64::MAX`.
#[inline]
pub fn can_elide_inc_overflow(has_upper_bound: bool, upper_bound: i64, is_strict: bool) -> bool {
    has_upper_bound & (is_strict | (upper_bound < i64::MAX))
}

/// Returns whether a checked `- 1` on an `i64` value `x` can be lowered to a
/// plain `sub` without underflow checking, given whether a lower bound
/// `lower_bound` is known (`x > lower_bound` when `is_strict`, or
/// `x >= lower_bound` when `!is_strict`).
///
/// Sound because:
/// - if `x > lower_bound` for any `lower_bound: i64`, then `x >= i64::MIN + 1`,
///   so `x - 1 >= i64::MIN`;
/// - if `x >= lower_bound` and `lower_bound > i64::MIN`, then
///   `x - 1 >= lower_bound - 1 >= i64::MIN`.
#[inline]
pub fn can_elide_dec_overflow(has_lower_bound: bool, lower_bound: i64, is_strict: bool) -> bool {
    has_lower_bound & (is_strict | (lower_bound > i64::MIN))
}

/// Returns whether an unsigned `idx < len` (`U64`) comparison can be narrowed
/// to a signed `idx < len` (`I64`) fact.
///
/// Sound whenever `len` is known to lie in `[0, i64::MAX]` (e.g.
/// `Inst::ArrayLen`).
#[inline]
pub fn can_narrow_u64_lt_len(max_len_fits_i64: bool) -> bool {
    max_len_fits_i64
}

/// Returns whether `len >= 0` and `idx < (len as u64)`, which guarantees that
/// `idx` fits exactly in `[0, i64::MAX]` and `(idx as i64) < len`.
#[inline]
pub fn u64_lt_i64_len_fits_i64(idx: u64, len: i64) -> bool {
    (len >= 0) & (idx < (len as u64))
}

/// Computes the exact element count of `[start, end)` (`inclusive == false`) or
/// `[start, end]` (`inclusive == true`) without signed `i64` overflow,
/// returning `None` when the count exceeds [`LONGEST_RANGE`].
#[inline]
#[expect(
    clippy::match_bool,
    reason = "avoid short-circuit/if branch coverage gaps"
)]
pub fn checked_range_len(start: i64, end: i64, inclusive: bool) -> Option<i64> {
    let diff = (end as u64).wrapping_sub(start as u64);
    let max_len = LONGEST_RANGE as u64;
    match inclusive {
        true => match start > end {
            true => Some(0),
            false => match diff < max_len {
                true => Some(diff.wrapping_add(1) as i64),
                false => None,
            },
        },
        false => match start >= end {
            true => Some(0),
            false => match diff <= max_len {
                true => Some(diff as i64),
                false => None,
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elide_inc_overflow_boundaries() {
        assert!(!can_elide_inc_overflow(false, 0, true));
        assert!(!can_elide_inc_overflow(false, i64::MAX, false));
        assert!(can_elide_inc_overflow(true, i64::MAX, true));
        assert!(can_elide_inc_overflow(true, i64::MIN, true));
        assert!(can_elide_inc_overflow(true, i64::MAX - 1, false));
        assert!(!can_elide_inc_overflow(true, i64::MAX, false));
        assert!(can_elide_inc_overflow(true, i64::MIN, false));
    }

    #[test]
    fn elide_dec_overflow_boundaries() {
        assert!(!can_elide_dec_overflow(false, 0, true));
        assert!(!can_elide_dec_overflow(false, i64::MIN, false));
        assert!(can_elide_dec_overflow(true, i64::MIN, true));
        assert!(can_elide_dec_overflow(true, i64::MAX, true));
        assert!(can_elide_dec_overflow(true, i64::MIN + 1, false));
        assert!(!can_elide_dec_overflow(true, i64::MIN, false));
        assert!(can_elide_dec_overflow(true, i64::MAX, false));
    }

    #[test]
    fn u64_lt_i64_len_boundaries() {
        assert!(can_narrow_u64_lt_len(true));
        assert!(!can_narrow_u64_lt_len(false));

        assert!(!u64_lt_i64_len_fits_i64(0, -1));
        assert!(!u64_lt_i64_len_fits_i64(0, i64::MIN));
        assert!(!u64_lt_i64_len_fits_i64(0, 0));
        assert!(u64_lt_i64_len_fits_i64(0, 1));
        assert!(u64_lt_i64_len_fits_i64((i64::MAX as u64) - 1, i64::MAX));
        assert!(!u64_lt_i64_len_fits_i64(i64::MAX as u64, i64::MAX));
        assert!(!u64_lt_i64_len_fits_i64(u64::MAX, i64::MAX));
    }

    #[test]
    fn checked_range_len_exclusive_and_inclusive_boundaries() {
        // Exclusive empty & small ranges
        assert_eq!(checked_range_len(0, 0, false), Some(0));
        assert_eq!(checked_range_len(5, 3, false), Some(0));
        assert_eq!(checked_range_len(i64::MAX, i64::MIN, false), Some(0));
        assert_eq!(checked_range_len(0, 10, false), Some(10));
        assert_eq!(checked_range_len(-5, 5, false), Some(10));
        assert_eq!(checked_range_len(i64::MIN, i64::MIN + 1, false), Some(1));
        assert_eq!(checked_range_len(i64::MAX - 1, i64::MAX, false), Some(1));

        // Exclusive LONGEST_RANGE boundary and overflow
        assert_eq!(
            checked_range_len(0, LONGEST_RANGE, false),
            Some(LONGEST_RANGE)
        );
        assert_eq!(checked_range_len(0, LONGEST_RANGE + 1, false), None);
        assert_eq!(checked_range_len(i64::MIN, i64::MAX, false), None);
        assert_eq!(
            checked_range_len(-LONGEST_RANGE / 2, LONGEST_RANGE / 2, false),
            Some(LONGEST_RANGE)
        );
        assert_eq!(
            checked_range_len(-LONGEST_RANGE / 2, LONGEST_RANGE / 2 + 1, false),
            None
        );

        // Inclusive empty & small ranges
        assert_eq!(checked_range_len(5, 4, true), Some(0));
        assert_eq!(checked_range_len(i64::MAX, i64::MIN, true), Some(0));
        assert_eq!(checked_range_len(0, 0, true), Some(1));
        assert_eq!(checked_range_len(i64::MIN, i64::MIN, true), Some(1));
        assert_eq!(checked_range_len(i64::MAX, i64::MAX, true), Some(1));
        assert_eq!(checked_range_len(-5, 5, true), Some(11));

        // Inclusive LONGEST_RANGE boundary and overflow
        assert_eq!(
            checked_range_len(0, LONGEST_RANGE - 1, true),
            Some(LONGEST_RANGE)
        );
        assert_eq!(checked_range_len(0, LONGEST_RANGE, true), None);
        assert_eq!(checked_range_len(i64::MIN, i64::MAX, true), None);
    }
}
