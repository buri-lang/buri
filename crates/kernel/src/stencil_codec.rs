//! Pure stencil-library cursor, `imm12` fit predicate, and linear-probe
//! helpers extracted to Lean 4 via Hax and called directly by
//! `crates/stencil/src/compiler/backend/stencil/library.rs`.

/// Advances a byte-slice cursor at `pos` by `n` bytes within a buffer of length
/// `len`, returning `Some((pos, pos + n))` iff `pos + n` does not overflow and
/// `pos + n <= len`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids uncovered branch-coverage counter on cursor bounds"
)]
pub fn cursor_take_span(pos: usize, n: usize, len: usize) -> Option<(usize, usize)> {
    let next = pos.checked_add(n)?;
    match next <= len {
        true => Some((pos, next)),
        false => None,
    }
}

/// Returns `true` iff `value` fits a stencil `imm12` hole with alignment mask
/// `align` (largest scale minus 1), scaled upper bound `below` (`4096 * smallest
/// scale`), and optional unscaled `ldur`/`stur` upper bound `unscaled` (`256`
/// or `0`).
#[inline]
pub fn fit_takes(align: u64, below: u64, unscaled: u64, value: u64) -> bool {
    (value < unscaled) | (((value & align) == 0) & (value < below))
}

/// Advances an open-addressed linear-probe slot index by one, wrapping within a
/// power-of-two table whose bitmask is `mask = capacity - 1`.
#[inline]
pub fn probe_next(slot: usize, mask: usize) -> usize {
    slot.wrapping_add(1) & mask
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_take_span_checks_overflow_and_bounds() {
        assert_eq!(cursor_take_span(0, 4, 8), Some((0, 4)));
        assert_eq!(cursor_take_span(4, 4, 8), Some((4, 8)));
        assert_eq!(cursor_take_span(8, 0, 8), Some((8, 8)));
        assert_eq!(cursor_take_span(5, 4, 8), None);
        assert_eq!(cursor_take_span(usize::MAX, 1, usize::MAX), None);
    }

    #[test]
    fn fit_takes_matches_scaled_and_unscaled_bounds() {
        // 8-byte aligned scaled imm12 (align=7, below=32768), no unscaled fallback
        assert!(fit_takes(7, 8 * 4096, 0, 0));
        assert!(fit_takes(7, 8 * 4096, 0, 8 * 4095));
        assert!(!fit_takes(7, 8 * 4096, 0, 4));
        assert!(!fit_takes(7, 8 * 4096, 0, 8 * 4096));

        // 16-byte aligned scaled imm12 with unscaled ldur/stur fallback (< 256)
        assert!(fit_takes(15, 16 * 4096, 256, 8));
        assert!(fit_takes(15, 16 * 4096, 256, 255));
        assert!(!fit_takes(15, 16 * 4096, 256, 260));
        assert!(fit_takes(15, 16 * 4096, 256, 256));
    }

    #[test]
    fn probe_next_wraps_within_power_of_two_mask() {
        assert_eq!(probe_next(0, 7), 1);
        assert_eq!(probe_next(6, 7), 7);
        assert_eq!(probe_next(7, 7), 0);
        assert_eq!(probe_next(usize::MAX, 15), 0);
    }
}
