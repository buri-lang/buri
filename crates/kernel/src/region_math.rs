//! Pure stencil region tagged-handle, power-of-two alignment, and section
//! rebase arithmetic extracted to Lean 4 via Hax and called directly by
//! `crates/stencil/src/compiler/backend/stencil/region.rs`.

/// Tag bit identifying a constant-pool handle (`1 << 40`).
pub const POOL_TAG: u64 = 1u64 << 40;

/// Tag bit identifying a zero-filled block handle (`1 << 41`).
pub const ZERO_TAG: u64 = 1u64 << 41;

/// Exclusive upper bound on raw offsets that may be tagged into a pool or
/// zero-filled block handle (`1 << 40`).
pub const RAW_OFFSET_LIMIT: u64 = 1u64 << 40;

/// Encodes a raw constant-pool byte offset `< RAW_OFFSET_LIMIT` into a tagged
/// pool handle. Returns `None` if `raw >= RAW_OFFSET_LIMIT`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "avoid short-circuit/if branch coverage gaps"
)]
pub fn encode_pool_handle(raw: u64) -> Option<u64> {
    match raw < RAW_OFFSET_LIMIT {
        true => Some(POOL_TAG | raw),
        false => None,
    }
}

/// Encodes a raw zero-filled block byte offset `< RAW_OFFSET_LIMIT` into a
/// tagged zero handle. Returns `None` if `raw >= RAW_OFFSET_LIMIT`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "avoid short-circuit/if branch coverage gaps"
)]
pub fn encode_zero_handle(raw: u64) -> Option<u64> {
    match raw < RAW_OFFSET_LIMIT {
        true => Some(ZERO_TAG | raw),
        false => None,
    }
}

/// Returns `true` iff `h` carries [`POOL_TAG`].
#[inline]
pub fn is_pool_handle(h: u64) -> bool {
    (h & POOL_TAG) != 0
}

/// Returns `true` iff `h` carries [`ZERO_TAG`].
#[inline]
pub fn is_zero_handle(h: u64) -> bool {
    (h & ZERO_TAG) != 0
}

/// Strips both [`POOL_TAG`] and [`ZERO_TAG`] from `h`, recovering the raw
/// offset for any handle produced by [`encode_pool_handle`] or
/// [`encode_zero_handle`], or leaving any raw offset `< RAW_OFFSET_LIMIT`
/// unchanged.
#[inline]
pub fn decode_handle_offset(h: u64) -> u64 {
    h & !(POOL_TAG | ZERO_TAG)
}

/// Rounds `offset` up to the next multiple of `align`.
///
/// Returns `None` if `align == 0`, `align` is not a power of two, or rounding
/// would overflow `usize`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "avoid short-circuit/if branch coverage gaps"
)]
pub fn align_up_pow2(offset: usize, align: usize) -> Option<usize> {
    match (align == 0) | ((align & align.wrapping_sub(1)) != 0) {
        true => None,
        false => {
            let mask = align.wrapping_sub(1);
            match offset > usize::MAX.wrapping_sub(mask) {
                true => None,
                false => Some(offset.wrapping_add(mask) & !mask),
            }
        }
    }
}

/// Rebases a section-relative `offset` by `base`, checking that the sum does
/// not overflow `usize` and stays within `total_len` (`base + offset <=
/// total_len`).
#[inline]
#[expect(
    clippy::match_bool,
    reason = "avoid short-circuit/if branch coverage gaps"
)]
pub fn rebase_offset(offset: usize, base: usize, total_len: usize) -> Option<usize> {
    match offset > usize::MAX.wrapping_sub(base) {
        true => None,
        false => {
            let rebased = base.wrapping_add(offset);
            match rebased <= total_len {
                true => Some(rebased),
                false => None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tagged_handles_roundtrip_and_disjoint() {
        for raw in [0u64, 1, 8, 16, 4096, RAW_OFFSET_LIMIT - 1] {
            assert!(!is_pool_handle(raw));
            assert!(!is_zero_handle(raw));
            assert_eq!(decode_handle_offset(raw), raw);

            let p = encode_pool_handle(raw).unwrap_or(0);
            assert!(is_pool_handle(p));
            assert!(!is_zero_handle(p));
            assert_eq!(decode_handle_offset(p), raw);

            let z = encode_zero_handle(raw).unwrap_or(0);
            assert!(!is_pool_handle(z));
            assert!(is_zero_handle(z));
            assert_eq!(decode_handle_offset(z), raw);

            assert_ne!(raw, p);
            assert_ne!(raw, z);
            assert_ne!(p, z);
        }

        assert_eq!(encode_pool_handle(RAW_OFFSET_LIMIT), None);
        assert_eq!(encode_pool_handle(u64::MAX), None);
        assert_eq!(encode_zero_handle(RAW_OFFSET_LIMIT), None);
        assert_eq!(encode_zero_handle(u64::MAX), None);
    }

    #[test]
    fn align_up_pow2_checks_pow2_and_overflow() {
        assert_eq!(align_up_pow2(0, 0), None);
        assert_eq!(align_up_pow2(10, 3), None);
        assert_eq!(align_up_pow2(10, 6), None);
        assert_eq!(align_up_pow2(0, 1), Some(0));
        assert_eq!(align_up_pow2(0, 16), Some(0));
        assert_eq!(align_up_pow2(1, 16), Some(16));
        assert_eq!(align_up_pow2(16, 16), Some(16));
        assert_eq!(align_up_pow2(17, 16), Some(32));
        assert_eq!(align_up_pow2(usize::MAX, 1), Some(usize::MAX));
        assert_eq!(align_up_pow2(usize::MAX, 2), None);
        assert_eq!(align_up_pow2(usize::MAX - 4, 8), None);
    }

    #[test]
    fn rebase_offset_checks_overflow_and_bounds() {
        assert_eq!(rebase_offset(0, 0, 0), Some(0));
        assert_eq!(rebase_offset(4, 16, 20), Some(20));
        assert_eq!(rebase_offset(4, 16, 32), Some(20));
        assert_eq!(rebase_offset(5, 16, 20), None);
        assert_eq!(rebase_offset(usize::MAX, 1, usize::MAX), None);
        assert_eq!(rebase_offset(1, usize::MAX, usize::MAX), None);
    }
}
