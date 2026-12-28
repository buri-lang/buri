//! Pure counted-loop bounds-check elimination and checked-integer overflow
//! verification kernels extracted to Lean 4 via Hax and called directly by
//! `crates/llvm/src/compiler/backend/llvm/{deferred.rs, versioned.rs}`.

/// Exact minimum representable `i64` value (`-2^63`).
pub const I64_MIN: i128 = -9_223_372_036_854_775_808;
/// Exact maximum representable `i64` value (`2^63 - 1`).
pub const I64_MAX: i128 = 9_223_372_036_854_775_807;

/// Deferred-overflow guard: every sum term stays in `[-TERM, TERM)`.
pub const DEFERRED_TERM_LIMIT: i128 = 1 << 32;
/// Deferred-overflow guard: every sum start stays in `[-START, START)`.
pub const DEFERRED_START_LIMIT: i128 = 1 << 62;
/// Deferred-overflow guard: every product operand stays in `[-PRODUCT, PRODUCT)`.
pub const DEFERRED_PRODUCT_LIMIT: i128 = 1 << 31;
/// Deferred-overflow guard: total sum operations stay strictly below `SUMS`.
pub const DEFERRED_SUMS_LIMIT: i128 = 1 << 30;
/// Loop-versioning guard: maximum counted-loop trip limit (`2^31`), below
/// which `i * i` fits in `i64`.
pub const VERSION_COUNT_LIMIT: u64 = 1 << 31;

/// Whether the non-empty closed interval `[lo, hi]` lies completely within
/// `[i64::MIN, i64::MAX]`.
#[inline]
pub fn fits_i64_range(lo: i128, hi: i128) -> bool {
    (lo <= hi) & (lo >= I64_MIN) & (hi <= I64_MAX)
}

/// Whether dividing or taking remainder by `c` can never trap for any `i64`
/// dividend (neither division by zero nor `i64::MIN / -1` overflow).
#[inline]
pub fn is_safe_i64_divisor(c: i128) -> bool {
    (c != 0) & (c != -1)
}

/// Exact `(low, high)` bounds such that for every `x` in `[i64::MIN, i64::MAX]`,
/// `low <= x <= high` iff `x * c` fits in `[i64::MIN, i64::MAX]`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on sign dispatch"
)]
pub fn fits_mul_i64_bounds(c: i128) -> (i128, i128) {
    match (I64_MIN.checked_div(c), I64_MAX.checked_div(c)) {
        (Some(q_min), Some(q_max)) => match c < 0 {
            true => {
                let high = match q_min > I64_MAX {
                    true => I64_MAX,
                    false => q_min,
                };
                (q_max, high)
            }
            false => (q_min, q_max),
        },
        _ => (I64_MIN, I64_MAX),
    }
}

/// Verifies that for a counted loop running `count` iterations (`0 <= i < count`),
/// the linear induction expression `init + step * i` stays within
/// `[i64::MIN, i64::MAX]` on every iteration (allowing checked-overflow trap
/// elimination).
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on count dispatch"
)]
pub fn verify_step_no_overflow(init: i128, step: i128, count: i128) -> bool {
    match count.checked_sub(1) {
        None => false,
        Some(last_i) => match last_i < 0 {
            true => count == 0,
            false => match step.checked_mul(last_i) {
                Some(delta) => match init.checked_add(delta) {
                    Some(last_val) => {
                        fits_i64_range(init, init) & fits_i64_range(last_val, last_val)
                    }
                    None => false,
                },
                None => false,
            },
        },
    }
}

/// Verifies that for a counted loop running `count` iterations (`0 <= i < count`),
/// every array access `base + step * i` stays strictly within `0 <= idx < len`
/// (allowing bounds-check elimination).
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on count dispatch"
)]
pub fn verify_bounds_guarded(base: i128, step: i128, count: i128, len: i128) -> bool {
    match count.checked_sub(1) {
        None => false,
        Some(last_i) => match last_i < 0 {
            true => (count == 0) & (len >= 0),
            false => match step.checked_mul(last_i) {
                Some(delta) => match base.checked_add(delta) {
                    Some(last_idx) => {
                        (len >= 0) & (base >= 0) & (base < len) & (last_idx >= 0) & (last_idx < len)
                    }
                    None => false,
                },
                None => false,
            },
        },
    }
}

/// Verifies `deferred.rs`'s running-sum overflow guard:
/// `-START <= start < START`, `-TERM <= term_lo <= term_hi < TERM`, and
/// `0 <= count < SUMS`. When this returns `true`, adding or subtracting
/// `count` terms in `[term_lo, term_hi]` to `start` can never leave
/// `[i64::MIN, i64::MAX]`.
#[inline]
#[expect(
    clippy::manual_range_contains,
    reason = "bitwise conjunction avoids branch-coverage counters and keeps Hax extraction direct"
)]
pub fn verify_linear_sum_no_overflow(
    start: i128,
    term_lo: i128,
    term_hi: i128,
    count: i128,
) -> bool {
    (start >= -DEFERRED_START_LIMIT)
        & (start < DEFERRED_START_LIMIT)
        & (term_lo <= term_hi)
        & (term_lo >= -DEFERRED_TERM_LIMIT)
        & (term_hi < DEFERRED_TERM_LIMIT)
        & (count >= 0)
        & (count < DEFERRED_SUMS_LIMIT)
}

/// Maximum trip count allowed by `deferred.rs` when a loop contains `num_sums`
/// running-sum operations: `DEFERRED_SUMS_LIMIT / num_sums`, or `None` when
/// `num_sums == 0`.
#[inline]
pub fn deferred_max_trips_for_sums(num_sums: u64) -> Option<i128> {
    DEFERRED_SUMS_LIMIT.checked_div(i128::from(num_sums))
}

/// Verifies `deferred.rs`'s `Range::Product` guard: all four interval ends
/// stay within `[-PRODUCT, PRODUCT)`. When this returns `true`, every product
/// `x * y` with `x` in `[a, b]` and `y` in `[c, d]` fits in `[i64::MIN, i64::MAX]`.
#[inline]
pub fn verify_deferred_product_bounds(a: i128, b: i128, c: i128, d: i128) -> bool {
    (a <= b)
        & (c <= d)
        & (a >= -DEFERRED_PRODUCT_LIMIT)
        & (b < DEFERRED_PRODUCT_LIMIT)
        & (c >= -DEFERRED_PRODUCT_LIMIT)
        & (d < DEFERRED_PRODUCT_LIMIT)
}

/// Verifies `versioned.rs`'s counted-loop entry guard:
/// `0 <= start <= limit`, `1 <= limit <= VERSION_COUNT_LIMIT`.
/// When this returns `true`, every iteration `i` with `start <= i < limit`
/// satisfies `0 <= i < limit`, and both `i + 1` and `i * i` fit in `i64`.
#[inline]
pub fn verify_version_entry_guard(start: i128, limit: i128) -> bool {
    (start >= 0) & (start <= limit) & (limit >= 1) & (limit <= (VERSION_COUNT_LIMIT as i128))
}

#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on min selection"
)]
fn min_i128(x: i128, y: i128) -> i128 {
    match x < y {
        true => x,
        false => y,
    }
}

#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on max selection"
)]
fn max_i128(x: i128, y: i128) -> i128 {
    match x > y {
        true => x,
        false => y,
    }
}

/// Checked interval addition `[a, b] + [c, d]`, returning `Some((lo, hi))`
/// only when `a <= b`, `c <= d`, and `[a + c, b + d]` fits completely in `i64`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on range check"
)]
pub fn interval_add_i64(a: i128, b: i128, c: i128, d: i128) -> Option<(i128, i128)> {
    match (a.checked_add(c), b.checked_add(d)) {
        (Some(lo), Some(hi)) => match (a <= b) & (c <= d) & fits_i64_range(lo, hi) {
            true => Some((lo, hi)),
            false => None,
        },
        _ => None,
    }
}

/// Checked interval subtraction `[a, b] - [c, d]`, returning `Some((lo, hi))`
/// only when `a <= b`, `c <= d`, and `[a - d, b - c]` fits completely in `i64`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on range check"
)]
pub fn interval_sub_i64(a: i128, b: i128, c: i128, d: i128) -> Option<(i128, i128)> {
    match (a.checked_sub(d), b.checked_sub(c)) {
        (Some(lo), Some(hi)) => match (a <= b) & (c <= d) & fits_i64_range(lo, hi) {
            true => Some((lo, hi)),
            false => None,
        },
        _ => None,
    }
}

/// Checked interval multiplication `[a, b] * [c, d]`, returning `Some((lo, hi))`
/// only when `a <= b`, `c <= d`, and all four corner products fit in `i64`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on range check"
)]
pub fn interval_mul_i64(a: i128, b: i128, c: i128, d: i128) -> Option<(i128, i128)> {
    match (
        a.checked_mul(c),
        a.checked_mul(d),
        b.checked_mul(c),
        b.checked_mul(d),
    ) {
        (Some(p0), Some(p1), Some(p2), Some(p3)) => {
            let lo = min_i128(min_i128(p0, p1), min_i128(p2, p3));
            let hi = max_i128(max_i128(p0, p1), max_i128(p2, p3));
            match (a <= b) & (c <= d) & fits_i64_range(lo, hi) {
                true => Some((lo, hi)),
                false => None,
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_i64_range_boundaries() {
        assert!(fits_i64_range(I64_MIN, I64_MAX));
        assert!(fits_i64_range(0, 0));
        assert!(!fits_i64_range(1, 0));
        assert!(!fits_i64_range(I64_MIN - 1, I64_MAX));
        assert!(!fits_i64_range(I64_MIN, I64_MAX + 1));
    }

    #[test]
    fn safe_i64_divisor_rejects_zero_and_neg_one() {
        assert!(!is_safe_i64_divisor(0));
        assert!(!is_safe_i64_divisor(-1));
        assert!(is_safe_i64_divisor(1));
        assert!(is_safe_i64_divisor(-2));
        assert!(is_safe_i64_divisor(I64_MIN));
        assert!(is_safe_i64_divisor(I64_MAX));
    }

    #[test]
    fn fits_mul_i64_bounds_exact_for_positive_negative_and_zero() {
        assert_eq!(fits_mul_i64_bounds(0), (I64_MIN, I64_MAX));
        assert_eq!(fits_mul_i64_bounds(-1), (-I64_MAX, I64_MAX));
        assert_eq!(fits_mul_i64_bounds(1), (I64_MIN, I64_MAX));
        for c in [-7i128, -3, -2, -1, 1, 2, 3, 7, 1 << 40] {
            let (low, high) = fits_mul_i64_bounds(c);
            assert!(low >= I64_MIN);
            assert!(high <= I64_MAX);
            for (x, expected) in [
                (low, true),
                (high, true),
                (low - 1, false),
                (high + 1, false),
            ]
            .into_iter()
            .filter(|(x, _)| (I64_MIN..=I64_MAX).contains(x))
            {
                assert_eq!((I64_MIN..=I64_MAX).contains(&(x * c)), expected);
            }
        }
    }

    #[test]
    fn verify_step_no_overflow_positive_negative_and_boundaries() {
        assert!(verify_step_no_overflow(0, 1, 0));
        assert!(!verify_step_no_overflow(0, 1, -1));
        assert!(!verify_step_no_overflow(0, 1, i128::MIN));
        assert!(verify_step_no_overflow(0, 1, 10));
        assert!(verify_step_no_overflow(I64_MAX - 9, 1, 10));
        assert!(!verify_step_no_overflow(I64_MAX - 8, 1, 10));
        assert!(verify_step_no_overflow(I64_MIN + 9, -1, 10));
        assert!(!verify_step_no_overflow(I64_MIN + 8, -1, 10));
        assert!(!verify_step_no_overflow(0, i128::MAX, 3));
        assert!(!verify_step_no_overflow(i128::MAX, 1, 2));
        assert!(!verify_step_no_overflow(I64_MIN - 1, 0, 1));
    }

    #[test]
    fn verify_bounds_guarded_positive_negative_and_off_by_one() {
        assert!(verify_bounds_guarded(0, 1, 0, 0));
        assert!(!verify_bounds_guarded(0, 1, 0, -1));
        assert!(!verify_bounds_guarded(0, 1, -1, 10));
        assert!(!verify_bounds_guarded(0, 1, i128::MIN, 10));
        assert!(verify_bounds_guarded(0, 1, 10, 10));
        assert!(!verify_bounds_guarded(0, 1, 11, 10));
        assert!(verify_bounds_guarded(9, -1, 10, 10));
        assert!(!verify_bounds_guarded(9, -1, 11, 10));
        assert!(!verify_bounds_guarded(10, -1, 10, 10));
        assert!(!verify_bounds_guarded(-1, 1, 5, 10));
        assert!(!verify_bounds_guarded(0, i128::MAX, 3, 10));
        assert!(!verify_bounds_guarded(i128::MAX, 1, 2, 10));
    }

    #[test]
    fn linear_sum_and_product_and_version_guards() {
        assert!(verify_linear_sum_no_overflow(
            DEFERRED_START_LIMIT - 1,
            -DEFERRED_TERM_LIMIT,
            DEFERRED_TERM_LIMIT - 1,
            DEFERRED_SUMS_LIMIT - 1,
        ));
        assert!(!verify_linear_sum_no_overflow(
            DEFERRED_START_LIMIT,
            0,
            0,
            1,
        ));
        assert!(!verify_linear_sum_no_overflow(0, 0, DEFERRED_TERM_LIMIT, 1,));
        assert!(!verify_linear_sum_no_overflow(0, 0, 0, DEFERRED_SUMS_LIMIT,));

        assert_eq!(deferred_max_trips_for_sums(0), None);
        assert_eq!(deferred_max_trips_for_sums(1), Some(DEFERRED_SUMS_LIMIT));
        assert_eq!(
            deferred_max_trips_for_sums(4),
            Some(DEFERRED_SUMS_LIMIT / 4)
        );

        assert!(verify_deferred_product_bounds(
            -DEFERRED_PRODUCT_LIMIT,
            DEFERRED_PRODUCT_LIMIT - 1,
            -DEFERRED_PRODUCT_LIMIT,
            DEFERRED_PRODUCT_LIMIT - 1,
        ));
        assert!(!verify_deferred_product_bounds(
            -DEFERRED_PRODUCT_LIMIT - 1,
            0,
            0,
            0,
        ));
        assert!(!verify_deferred_product_bounds(
            0,
            DEFERRED_PRODUCT_LIMIT,
            0,
            0,
        ));

        assert!(verify_version_entry_guard(0, 1));
        assert!(verify_version_entry_guard(
            0,
            i128::from(VERSION_COUNT_LIMIT)
        ));
        assert!(!verify_version_entry_guard(0, 0));
        assert!(!verify_version_entry_guard(-1, 10));
        assert!(!verify_version_entry_guard(11, 10));
        assert!(!verify_version_entry_guard(
            0,
            i128::from(VERSION_COUNT_LIMIT) + 1
        ));
    }

    #[test]
    fn interval_arithmetic_i64_sound_and_rejects_overflow() {
        assert_eq!(interval_add_i64(1, 5, -2, 3), Some((-1, 8)));
        assert_eq!(interval_add_i64(5, 1, 0, 0), None);
        assert_eq!(interval_add_i64(I64_MAX, I64_MAX, 1, 1), None);
        assert_eq!(interval_add_i64(i128::MAX, i128::MAX, 1, 1), None);

        assert_eq!(interval_sub_i64(1, 5, -2, 3), Some((-2, 7)));
        assert_eq!(interval_sub_i64(5, 1, 0, 0), None);
        assert_eq!(interval_sub_i64(I64_MIN, I64_MIN, 1, 1), None);
        assert_eq!(interval_sub_i64(i128::MIN, i128::MIN, 1, 1), None);

        assert_eq!(interval_mul_i64(-2, 3, -4, 5), Some((-12, 15)));
        assert_eq!(interval_mul_i64(2, 3, 4, 5), Some((8, 15)));
        assert_eq!(interval_mul_i64(3, 2, 4, 5), None);
        assert_eq!(interval_mul_i64(I64_MAX, I64_MAX, 2, 2), None);
        assert_eq!(interval_mul_i64(i128::MAX, i128::MAX, 2, 2), None);
    }
}
