//! Pure ARM64 Mach-O linker encoders and chained-fixup helpers extracted to
//! Lean 4 via Hax and called directly by `cli/src/build/splice.rs` and
//! `cli/src/build/direct.rs`.

/// Base encoding of `ADRP X16, #0`.
pub const ADRP_X16_BASE: u32 = 0x9000_0010;
/// Base encoding of `LDR X16, [X16, #0]` (64-bit unsigned offset).
pub const LDR_X16_X16_BASE: u32 = 0xf940_0210;
/// Encoding of `BR X16`.
pub const BR_X16: u32 = 0xd61f_0200;

/// Encodes the three-instruction ARM64 PLT-style stub at `stub_addr` jumping
/// through the 8-byte GOT/import slot at `slot_addr`:
///
/// ```text
/// adrp x16, slot_page
/// ldr  x16, [x16, #(slot_addr & 0xfff)]
/// br   x16
/// ```
///
/// Returns `None` if:
/// - `slot_addr` is not 8-byte aligned (`slot_addr & 7 != 0`), or
/// - the signed 4 KiB page delta `(slot_addr >> 12) - (stub_addr >> 12)`
///   falls outside the signed 21-bit `ADRP` range `[-2^20, 2^20 - 1]` (`±4 GiB`).
#[inline]
#[expect(clippy::match_bool)]
pub fn encode_adrp_ldr_br_stub(stub_addr: u64, slot_addr: u64) -> Option<[u32; 3]> {
    match (slot_addr & 7) != 0 {
        true => None,
        false => {
            let pages = (slot_addr >> 12).wrapping_sub(stub_addr >> 12) as i64;
            match crate::elf64::fits_signed(pages, 21) {
                false => None,
                true => {
                    let p = pages as u32;
                    let w0 = ADRP_X16_BASE | ((p & 3) << 29) | (((p >> 2) & 0x7_ffff) << 5);
                    let imm12 = ((slot_addr & 0xfff) >> 3) as u32;
                    let w1 = LDR_X16_X16_BASE | (imm12 << 10);
                    Some([w0, w1, BR_X16])
                }
            }
        }
    }
}

/// Patches an ARM64 `ADD` or unsigned-offset `LDR`/`STR` instruction with the
/// 12-bit page offset `target_addr & 0xfff`, scaled by the instruction's access
/// width.
///
/// Returns `None` if `target_addr & 0xfff` is not aligned to the instruction's
/// access size (`1 << scale`).
#[inline]
#[expect(clippy::match_bool)]
pub fn encode_pageoff12(insn: u32, target_addr: u64) -> Option<u32> {
    let low = (target_addr & 0xfff) as u32;
    let load = (insn & 0x3b00_0000) == 0x3900_0000;
    let wide = (insn & 0x0480_0000) == 0x0480_0000;
    let scale: u32 = match load {
        false => 0,
        true => match wide {
            true => 4,
            false => insn >> 30,
        },
    };
    let align_mask = (1u32 << scale).wrapping_sub(1);
    match (low & align_mask) != 0 {
        true => None,
        false => {
            let scaled = low >> scale;
            Some((insn & !(0xfffu32 << 10)) | (scaled << 10))
        }
    }
}

/// Encodes a `DYLD_CHAINED_PTR_64_OFFSET` bind word for a 24-bit import
/// `ordinal` and an 8-bit unsigned `addend` (`0..=255`).
///
/// Returns `None` if `addend < 0`, `addend > 255`, or `ordinal >= 2^24`.
#[inline]
#[expect(clippy::match_bool, clippy::manual_range_contains)]
pub fn encode_chained_bind_64(ordinal: u32, addend: i64) -> Option<u64> {
    match (addend < 0) | (addend > 255) | (ordinal >= (1u32 << 24)) {
        true => None,
        false => Some((1u64 << 63) | ((addend as u64) << 24) | (ordinal as u64)),
    }
}

/// Encodes a `DYLD_CHAINED_PTR_64_OFFSET` rebase word for a 36-bit offset
/// `target_offset` from the Mach header (`target_offset < 2^36`).
#[inline]
#[expect(clippy::match_bool)]
pub fn encode_chained_rebase_64(target_offset: u64) -> Option<u64> {
    match target_offset >= (1u64 << 36) {
        true => None,
        false => Some(target_offset),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stub_accepts_bounds_and_rejects_out_of_range_and_unaligned() {
        // Zero page delta, 8-byte aligned slot
        let words = encode_adrp_ldr_br_stub(0x1_0000_1000, 0x1_0000_1018).unwrap_or([0; 3]);
        assert_eq!(words[0], ADRP_X16_BASE);
        assert_eq!(words[1], LDR_X16_X16_BASE | ((0x18 >> 3) << 10));
        assert_eq!(words[2], BR_X16);

        // Max positive page delta: +(2^20 - 1) pages
        let max_pos = ((1u64 << 20) - 1) << 12;
        assert!(encode_adrp_ldr_br_stub(0, max_pos).is_some());
        // +2^20 pages (+4 GiB): out of range!
        let over_pos = 1u64 << 32;
        assert!(encode_adrp_ldr_br_stub(0, over_pos).is_none());

        // Max negative page delta: -2^20 pages (-4 GiB)
        let base = 1u64 << 33;
        let max_neg = base - (1u64 << 32);
        assert!(encode_adrp_ldr_br_stub(base, max_neg).is_some());
        // -(2^20 + 1) pages: out of range!
        let under_neg = base - ((1u64 << 20) + 1) * 4096;
        assert!(encode_adrp_ldr_br_stub(base, under_neg).is_none());

        // Unaligned slot (not multiple of 8)
        assert!(encode_adrp_ldr_br_stub(0x1000, 0x1004).is_none());
        assert!(encode_adrp_ldr_br_stub(0x1000, 0x1001).is_none());
    }

    #[test]
    fn pageoff12_checks_alignment_and_preserves_opcode() {
        // 64-bit LDR X0, [X1, #0] -> scale = 3 (8-byte aligned)
        let ldr_x = 0xf940_0020u32;
        assert!(encode_pageoff12(ldr_x, 0x1234).is_none());
        let patched = encode_pageoff12(ldr_x, 0x1238).unwrap_or(0);
        assert_eq!(patched & !(0xfff << 10), ldr_x);
        assert_eq!((patched >> 10) & 0xfff, 0x238 >> 3);

        // ADD X0, X1, #0 -> scale = 0 (1-byte aligned)
        let add_x = 0x9100_0020u32;
        let patched_add = encode_pageoff12(add_x, 0x1237).unwrap_or(0);
        assert_eq!(patched_add & !(0xfff << 10), add_x);
        assert_eq!((patched_add >> 10) & 0xfff, 0x237);

        // 128-bit vector LDR Q0, [X1, #0] -> scale = 4 (16-byte aligned)
        let ldr_q = 0x3dc0_0020u32;
        assert!(encode_pageoff12(ldr_q, 0x1008).is_none());
        let patched_q = encode_pageoff12(ldr_q, 0x1020).unwrap_or(0);
        assert_eq!((patched_q >> 10) & 0xfff, 0x20 >> 4);
    }

    #[test]
    fn chained_fixup_helpers_bounds() {
        assert_eq!(
            encode_chained_bind_64(42, 7),
            Some((1u64 << 63) | (7u64 << 24) | 42)
        );
        assert!(encode_chained_bind_64(0, -1).is_none());
        assert!(encode_chained_bind_64(0, 256).is_none());
        assert!(encode_chained_bind_64(1 << 24, 0).is_none());

        assert_eq!(
            encode_chained_rebase_64((1u64 << 36) - 1),
            Some((1u64 << 36) - 1)
        );
        assert!(encode_chained_rebase_64(1u64 << 36).is_none());
    }
}
