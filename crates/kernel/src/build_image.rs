//! Pure ARM64 Mach-O image-linker relocation encoders and dead-strip hole
//! validators extracted to Lean 4 via Hax and called directly by
//! `cli/src/build/image.rs`.

/// Encodes an ARM64 26-bit PC-relative branch (`B`/`BL`) instruction by
/// patching the low 26-bit signed word displacement while preserving the top 6
/// opcode bits of `opcode`.
///
/// Returns `None` if `delta_bytes` is not 4-byte aligned or falls outside the
/// signed 26-bit word range `[-2^27, 2^27 - 4]` (`±128 MiB`).
#[inline]
#[expect(
    clippy::match_bool,
    reason = "explicit bool match for clean LLVM branch coverage"
)]
pub fn encode_arm64_branch26(opcode: u32, delta_bytes: i64) -> Option<u32> {
    let unaligned = (delta_bytes & 3) != 0;
    let words = delta_bytes >> 2;
    let in_range = crate::elf64::fits_signed(words, 26);
    match unaligned | !in_range {
        true => None,
        false => Some((opcode & 0xfc00_0000) | ((words as u32) & 0x03ff_ffff)),
    }
}

/// Patches an ARM64 `ADRP` instruction `word` at `pc` to reference the 4 KiB
/// page of `target`, preserving the `ADRP` opcode and destination register
/// (`word & 0x9f00_001f`).
///
/// Returns `None` if the signed 4 KiB page delta `(target >> 12) - (pc >> 12)`
/// falls outside the signed 21-bit `ADRP` range `[-2^20, 2^20 - 1]` (`±4 GiB`).
#[inline]
#[expect(
    clippy::match_bool,
    reason = "explicit bool match for clean LLVM branch coverage"
)]
pub fn encode_arm64_page21(word: u32, pc: u64, target: u64) -> Option<u32> {
    let pages = (target >> 12).wrapping_sub(pc >> 12) as i64;
    match crate::elf64::fits_signed(pages, 21) {
        false => None,
        true => {
            let p = pages as u32;
            Some((word & 0x9f00_001f) | ((p & 3) << 29) | (((p >> 2) & 0x7_ffff) << 5))
        }
    }
}

/// Verifies that `holes` is a sequence of sorted, disjoint, non-empty
/// half-open intervals `[start, end)` all lying within `0..section_len`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "explicit bool match for clean LLVM branch coverage"
)]
pub fn verify_strip_holes(holes: &[(u64, u64)], section_len: u64) -> bool {
    let mut ok = true;
    let mut prev_end: u64 = 0;
    let mut idx: usize = 0;
    while let Some(&(start, end)) = holes.get(idx) {
        let valid = (prev_end <= start) & (start < end) & (end <= section_len);
        ok &= valid;
        prev_end = match valid {
            true => end,
            false => prev_end,
        };
        idx = idx.saturating_add(1);
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch26_encodes_bounds_and_rejects_unaligned_or_out_of_range() {
        let bl = 0x9400_0000u32;
        assert_eq!(encode_arm64_branch26(bl, 0), Some(bl));
        assert_eq!(encode_arm64_branch26(bl, 16), Some(bl | 4));
        assert_eq!(encode_arm64_branch26(bl, -4), Some(bl | 0x03ff_ffff));

        // Exact positive and negative limits: +(2^27 - 4) and -2^27
        let max_pos = (1i64 << 27) - 4;
        let min_neg = -(1i64 << 27);
        assert_eq!(encode_arm64_branch26(bl, max_pos), Some(bl | 0x01ff_ffff));
        assert_eq!(encode_arm64_branch26(bl, min_neg), Some(bl | 0x0200_0000));

        // Out of range
        assert_eq!(encode_arm64_branch26(bl, 1i64 << 27), None);
        assert_eq!(encode_arm64_branch26(bl, -(1i64 << 27) - 4), None);

        // Unaligned
        assert_eq!(encode_arm64_branch26(bl, 1), None);
        assert_eq!(encode_arm64_branch26(bl, 2), None);
        assert_eq!(encode_arm64_branch26(bl, -3), None);
    }

    #[test]
    fn page21_encodes_bounds_and_preserves_opcode_and_rd() {
        let adrp_x3 = 0x9000_0003u32;
        assert_eq!(encode_arm64_page21(adrp_x3, 0x1000, 0x1fff), Some(adrp_x3));

        // +1 page -> immlo = 1 (bits 30..29), immhi = 0
        assert_eq!(
            encode_arm64_page21(adrp_x3, 0x1000, 0x2000),
            Some(adrp_x3 | (1 << 29))
        );

        // Max positive page delta: +(2^20 - 1) pages
        let max_pos = ((1u64 << 20) - 1) << 12;
        assert!(encode_arm64_page21(adrp_x3, 0, max_pos).is_some());
        // +2^20 pages: out of range
        assert_eq!(encode_arm64_page21(adrp_x3, 0, 1u64 << 32), None);

        // Max negative page delta: -2^20 pages
        let base = 1u64 << 33;
        assert!(encode_arm64_page21(adrp_x3, base, base - (1u64 << 32)).is_some());
        // -(2^20 + 1) pages: out of range
        assert_eq!(
            encode_arm64_page21(adrp_x3, base, base - ((1u64 << 20) + 1) * 4096),
            None
        );
    }

    #[test]
    fn verify_strip_holes_accepts_valid_and_rejects_invalid() {
        assert!(verify_strip_holes(&[], 0));
        assert!(verify_strip_holes(&[(0, 4), (4, 12), (20, 32)], 32));
        // Empty hole
        assert!(!verify_strip_holes(&[(4, 4)], 16));
        // Reversed hole
        assert!(!verify_strip_holes(&[(8, 4)], 16));
        // Overlapping holes
        assert!(!verify_strip_holes(&[(0, 8), (6, 12)], 16));
        // Out of section bounds
        assert!(!verify_strip_holes(&[(0, 4), (8, 20)], 16));
    }
}
