#![forbid(unsafe_code)]

//! Pure, zero-dependency W^X JIT memory layout, `Reader` cursor bounds, and
//! ARM64 `b <imm26>` branch-stub encoding helpers shared between
//! `cli/runtime/loader.rs` and `crates/kernel` (extracted to Lean 4 via Hax).

/// Base opcode for ARM64 unconditional branch `b <imm26>`.
pub const ARM64_B: u32 = 0x1400_0000;

/// Minimum signed 26-bit word displacement (`-2^25`), corresponding to `-128 MiB`.
pub const ARM64_B26_MIN_WORDS: i64 = -33_554_432;

/// Maximum signed 26-bit word displacement (`2^25 - 1`), corresponding to `+128 MiB - 4`.
pub const ARM64_B26_MAX_WORDS: i64 = 33_554_431;

/// Page-aligned W^X memory layout offsets computed from section lengths.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub struct WxLayout {
    pub const_at: usize,
    pub data_at: usize,
    pub total: usize,
}

/// Rounds `size` up to the next multiple of a non-zero power-of-two `page`.
///
/// Returns `None` if `page == 0`, `page` is not a power of two, or rounding
/// would overflow `usize`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "bitwise condition + match avoids short-circuit branches under LLVM branch coverage"
)]
pub fn page_align_up(size: usize, page: usize) -> Option<usize> {
    match (page == 0) | ((page & page.wrapping_sub(1)) != 0) {
        true => None,
        false => {
            let mask = page.wrapping_sub(1);
            match size > usize::MAX.wrapping_sub(mask) {
                true => None,
                false => Some(size.wrapping_add(mask) & !mask),
            }
        }
    }
}

/// Computes a pairwise non-overlapping, page-aligned W^X memory layout from
/// section lengths:
/// - `[0, text_len)` (code, `MAP_JIT`)
/// - `[const_at, const_at + consts_len)` (constants, sealed read-only)
/// - `[data_at, data_at + data_len)` (data, read-write, up to `total`)
///
/// Returns `None` if `page` is not a non-zero power of two or any intermediate
/// offset or page alignment overflows `usize`.
#[inline]
#[expect(
    clippy::manual_map,
    reason = "explicit match avoids closures for Hax extraction"
)]
pub fn compute_wx_layout(
    text_len: usize,
    consts_len: usize,
    data_len: usize,
    page: usize,
) -> Option<WxLayout> {
    match page_align_up(text_len, page) {
        None => None,
        Some(const_at) => match const_at.checked_add(consts_len) {
            None => None,
            Some(const_end) => match page_align_up(const_end, page) {
                None => None,
                Some(data_at) => match data_at.checked_add(data_len) {
                    None => None,
                    Some(data_end) => match page_align_up(data_end, page) {
                        None => None,
                        Some(total) => Some(WxLayout {
                            const_at,
                            data_at,
                            total,
                        }),
                    },
                },
            },
        },
    }
}

/// Bounds-checked cursor advance for `Reader::take`: returns `Some((pos, pos + n))`
/// if and only if `pos + n` does not overflow `usize` and `pos + n <= len`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match on bool avoids short-circuit branches under LLVM branch coverage"
)]
pub fn reader_take_span(pos: usize, n: usize, len: usize) -> Option<(usize, usize)> {
    match pos.checked_add(n) {
        Some(end) => match end <= len {
            true => Some((pos, end)),
            false => None,
        },
        None => None,
    }
}

/// Encodes an ARM64 unconditional branch `b <to_pc - from_pc>` instruction word.
///
/// Returns `Some(word)` if and only if the signed wrapping displacement
/// `delta = to_pc.wrapping_sub(from_pc) as i64` is 4-byte aligned and its word
/// displacement `delta >> 2` lies in `[-2^25, 2^25 - 1]` (`[-128 MiB, +128 MiB - 4]`).
#[inline]
#[expect(
    clippy::match_bool,
    clippy::manual_range_contains,
    reason = "bitwise condition + match avoids short-circuit branches under LLVM branch coverage"
)]
pub fn encode_arm64_branch26_rel(from_pc: u64, to_pc: u64) -> Option<u32> {
    let delta = to_pc.wrapping_sub(from_pc) as i64;
    let words = delta >> 2;
    let invalid =
        ((delta & 3) != 0) | (words < ARM64_B26_MIN_WORDS) | (words > ARM64_B26_MAX_WORDS);
    match invalid {
        true => None,
        false => Some(ARM64_B | ((words as u32) & 0x03ff_ffff)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_align_up_checks_pow2_and_overflow() {
        assert_eq!(page_align_up(0, 0), None);
        assert_eq!(page_align_up(10, 3), None);
        assert_eq!(page_align_up(10, 6), None);
        assert_eq!(page_align_up(0, 1), Some(0));
        assert_eq!(page_align_up(usize::MAX, 1), Some(usize::MAX));
        assert_eq!(page_align_up(0, 16_384), Some(0));
        assert_eq!(page_align_up(1, 16_384), Some(16_384));
        assert_eq!(page_align_up(16_384, 16_384), Some(16_384));
        assert_eq!(page_align_up(16_385, 16_384), Some(32_768));
        assert_eq!(page_align_up(usize::MAX, 16_384), None);
        assert_eq!(page_align_up(usize::MAX - 4, 16), None);
    }

    #[test]
    fn compute_wx_layout_is_page_aligned_and_checked() {
        assert_eq!(compute_wx_layout(0, 0, 0, 0), None);
        assert_eq!(compute_wx_layout(1, 1, 1, 3), None);
        assert_eq!(compute_wx_layout(usize::MAX, 0, 0, 16_384), None);
        assert_eq!(compute_wx_layout(1, usize::MAX, 0, 16_384), None);
        assert_eq!(compute_wx_layout(0, usize::MAX, 0, 16_384), None);
        assert_eq!(compute_wx_layout(0, 1, usize::MAX, 16_384), None);
        assert_eq!(compute_wx_layout(0, 0, usize::MAX, 16_384), None);

        let zero = compute_wx_layout(0, 0, 0, 16_384);
        assert_eq!(
            zero,
            Some(WxLayout {
                const_at: 0,
                data_at: 0,
                total: 0,
            })
        );

        let layout = compute_wx_layout(100, 200, 300, 16_384);
        assert_eq!(
            layout,
            Some(WxLayout {
                const_at: 16_384,
                data_at: 32_768,
                total: 49_152,
            })
        );

        let exact = compute_wx_layout(16_384, 32_768, 16_384, 16_384);
        assert_eq!(
            exact,
            Some(WxLayout {
                const_at: 16_384,
                data_at: 49_152,
                total: 65_536,
            })
        );
    }

    #[test]
    fn reader_take_span_checks_overflow_and_bounds() {
        assert_eq!(reader_take_span(0, 0, 0), Some((0, 0)));
        assert_eq!(reader_take_span(4, 4, 8), Some((4, 8)));
        assert_eq!(reader_take_span(0, 8, 16), Some((0, 8)));
        assert_eq!(reader_take_span(5, 4, 8), None);
        assert_eq!(reader_take_span(usize::MAX, 1, usize::MAX), None);
        assert_eq!(reader_take_span(1, usize::MAX, usize::MAX), None);
    }

    #[test]
    fn encode_arm64_branch26_rel_checks_alignment_range_and_roundtrips() {
        let base = 0x1_0000_0000u64;
        let max_fwd = (ARM64_B26_MAX_WORDS as u64) << 2;
        let min_bwd = (ARM64_B26_MIN_WORDS as u64) << 2;

        for &delta in &[0i64, 4, -4, 0x1000, -0x1000, max_fwd as i64, min_bwd as i64] {
            let to_pc = base.wrapping_add(delta as u64);
            let word = encode_arm64_branch26_rel(base, to_pc).unwrap_or(0);
            assert_eq!(word & 0xfc00_0000, ARM64_B);
            let imm26 = (((word & 0x03ff_ffff) as i32) << 6) >> 6;
            assert_eq!(i64::from(imm26) * 4, delta);
        }

        // Exact match with loader.rs test case
        assert_eq!(
            encode_arm64_branch26_rel(0x1_0000_00e0, 0x1_0000_10e0),
            Some(0x1400_0400)
        );

        // Wraparound across u64::MAX
        assert_eq!(
            encode_arm64_branch26_rel(u64::MAX - 3, 0),
            Some(0x1400_0001)
        );

        // Unaligned targets rejected
        assert_eq!(encode_arm64_branch26_rel(base, base + 2), None);
        assert_eq!(encode_arm64_branch26_rel(base + 2, base), None);

        // Out-of-range targets rejected
        assert_eq!(encode_arm64_branch26_rel(base, base + (1u64 << 27)), None);
        assert_eq!(
            encode_arm64_branch26_rel(base, base.wrapping_sub((1u64 << 27) + 4)),
            None
        );
    }
}
