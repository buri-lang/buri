//! Pure JSON nesting-depth guard and SWAR string-escape byte predicates
//! extracted to Lean 4 via Hax and called directly by
//! `crates/diagnostics/src/{json,diagnostics}.rs`.

/// Maximum allowed JSON container nesting depth.
pub const MAX_DEPTH: usize = 128;

const ONES: u64 = 0x0101_0101_0101_0101;
const HIGHS: u64 = 0x8080_8080_8080_8080;

/// Advances container nesting depth by one if `depth < max_depth`, returning
/// `None` once `max_depth` has been reached.
#[inline]
pub fn enter_container(depth: usize, max_depth: usize) -> Option<usize> {
    if depth < max_depth {
        depth.checked_add(1)
    } else {
        None
    }
}

/// SWAR lane mask: sets bit 7 of the lowest matching byte lane when any byte
/// in the little-endian 8-byte word `v` is strictly less than `n` (`n <= 0x80`).
#[inline]
pub fn swar_below(v: u64, n: u8) -> u64 {
    v.wrapping_sub(ONES.wrapping_mul(n as u64)) & !v & HIGHS
}

/// SWAR mask for `"` (`0x22`) or `\` (`0x5c`) in a little-endian 8-byte word.
#[inline]
pub fn quote_or_escape_mask(v: u64) -> u64 {
    swar_below(v ^ ONES.wrapping_mul(b'"' as u64), 1)
        | swar_below(v ^ ONES.wrapping_mul(b'\\' as u64), 1)
}

/// SWAR mask for `"` (`0x22`), `\` (`0x5c`), or ASCII control bytes (`< 0x20`)
/// in a little-endian 8-byte word.
#[inline]
pub fn json_escape_mask(v: u64) -> u64 {
    swar_below(v ^ ONES.wrapping_mul(b'"' as u64), 1)
        | swar_below(v ^ ONES.wrapping_mul(b'\\' as u64), 1)
        | swar_below(v, 0x20)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enter_container_enforces_depth_limit() {
        assert_eq!(enter_container(0, MAX_DEPTH), Some(1));
        assert_eq!(enter_container(127, MAX_DEPTH), Some(128));
        assert_eq!(enter_container(128, MAX_DEPTH), None);
        assert_eq!(enter_container(200, MAX_DEPTH), None);
        assert_eq!(enter_container(usize::MAX, usize::MAX), None);
    }

    #[test]
    fn swar_masks_locate_first_matching_byte() {
        let plain = u64::from_le_bytes(*b"abcdefgh");
        assert_eq!(quote_or_escape_mask(plain), 0);
        assert_eq!(json_escape_mask(plain), 0);

        let with_quote = u64::from_le_bytes(*b"abc\"efgh");
        let qm = quote_or_escape_mask(with_quote);
        assert_ne!(qm, 0);
        assert_eq!(qm.trailing_zeros() / 8, 3);

        let with_ctrl = u64::from_le_bytes(*b"ab\nc\"efg");
        assert_eq!(quote_or_escape_mask(with_ctrl).trailing_zeros() / 8, 4);
        assert_eq!(json_escape_mask(with_ctrl).trailing_zeros() / 8, 2);
    }
}
