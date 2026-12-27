//! Pure ELF64 linker arithmetic and relocation bitfield helpers extracted to
//! Lean 4 via Hax and called directly by `cli/src/build/direct_elf.rs`.

/// Rounds `value` up to the next multiple of `align`.
///
/// Returns `None` if `align == 0`, `align` is not a power of two, or rounding
/// would overflow `u64`.
#[inline]
#[expect(clippy::match_bool)]
pub fn align_up(value: u64, align: u64) -> Option<u64> {
    match (align == 0) | ((align & align.wrapping_sub(1)) != 0) {
        true => None,
        false => {
            let mask = align.wrapping_sub(1);
            match value > u64::MAX.wrapping_sub(mask) {
                true => None,
                false => Some(value.wrapping_add(mask) & !mask),
            }
        }
    }
}

/// Returns `true` iff `v` fits in a signed two's-complement field of `bits`
/// bits, i.e. `-2^(bits - 1) <= v < 2^(bits - 1)`.
///
/// Safely guards `bits == 0` (returns `false`) and `bits >= 64` (returns
/// `true`, since every `i64` fits in 64 or more signed bits), avoiding
/// shift-underflow and shift-overflow.
#[inline]
#[expect(clippy::match_bool)]
pub fn fits_signed(v: i64, bits: u32) -> bool {
    match bits == 0 {
        true => false,
        false => match bits >= 64 {
            true => true,
            false => {
                let shift = bits.wrapping_sub(1);
                let top = v >> shift;
                (top == 0) | (top == -1)
            }
        },
    }
}

/// Returns `true` iff `v` fits in an unsigned field of `bits` bits, i.e.
/// `v < 2^bits`.
///
/// Returns `false` when `bits == 0` and `true` when `bits >= 64`.
#[inline]
#[expect(clippy::match_bool)]
pub fn fits_unsigned(v: u64, bits: u32) -> bool {
    match bits == 0 {
        true => false,
        false => match bits >= 64 {
            true => true,
            false => (v >> bits) == 0,
        },
    }
}

/// Replaces the bits selected by `mask` in `insn` with the corresponding bits
/// of `bits`, leaving all other bits of `insn` untouched.
#[inline]
pub fn patch_bits(insn: u32, mask: u32, bits: u32) -> u32 {
    (insn & !mask) | (bits & mask)
}

/// Patches a signed 21-bit immediate (`immlo` in bits 29..30, `immhi` in bits
/// 5..23) into an ARM64 `ADR`/`ADRP` instruction word.
///
/// Returns `None` if `imm21` does not fit in signed 21-bit two's complement
/// `[-2^20, 2^20 - 1]`.
#[inline]
#[expect(clippy::match_bool)]
pub fn patch_adr_imm21(insn: u32, imm21: i64) -> Option<u32> {
    match fits_signed(imm21, 21) {
        false => None,
        true => {
            let imm = imm21 as u32;
            let mask: u32 = 0x60ff_ffe0;
            let bits = ((imm & 3) << 29) | (((imm >> 2) & 0x7_ffff) << 5);
            Some((insn & !mask) | bits)
        }
    }
}

/// Patches an ARM64 `LO12_NC` immediate (`(value & 0xfff) >> shift`) into bits
/// 10..21 of `insn`. Returns `None` if `shift > 4`.
#[inline]
#[expect(clippy::match_bool)]
pub fn patch_lo12_nc(insn: u32, value: u64, shift: u32) -> Option<u32> {
    match shift > 4 {
        true => None,
        false => {
            let imm12 = (((value & 0xfff) >> shift) as u32) & 0xfff;
            Some((insn & !(0xfffu32 << 10)) | (imm12 << 10))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_signed_guards_zero_and_wide_bitwidths() {
        assert!(!fits_signed(0, 0));
        assert!(!fits_signed(-1, 0));
        assert!(!fits_signed(1, 0));

        assert!(fits_signed(0, 1));
        assert!(fits_signed(-1, 1));
        assert!(!fits_signed(1, 1));
        assert!(!fits_signed(-2, 1));

        assert!(fits_signed((1i64 << 20) - 1, 21));
        assert!(fits_signed(-(1i64 << 20), 21));
        assert!(!fits_signed(1i64 << 20, 21));
        assert!(!fits_signed(-(1i64 << 20) - 1, 21));

        assert!(fits_signed(i64::from(i32::MAX), 32));
        assert!(fits_signed(i64::from(i32::MIN), 32));
        assert!(!fits_signed(i64::from(i32::MAX) + 1, 32));
        assert!(!fits_signed(i64::from(i32::MIN) - 1, 32));

        assert!(fits_signed(i64::MIN, 64));
        assert!(fits_signed(i64::MAX, 64));
        assert!(fits_signed(i64::MIN, 65));
        assert!(fits_signed(i64::MAX, 128));
        assert!(fits_signed(0, u32::MAX));
    }

    #[test]
    fn fits_unsigned_bounds() {
        assert!(!fits_unsigned(0, 0));
        assert!(fits_unsigned(0, 1));
        assert!(fits_unsigned(1, 1));
        assert!(!fits_unsigned(2, 1));
        assert!(fits_unsigned((1u64 << 24) - 1, 24));
        assert!(!fits_unsigned(1u64 << 24, 24));
        assert!(fits_unsigned(u64::MAX, 64));
        assert!(fits_unsigned(u64::MAX, 65));
    }

    #[test]
    fn align_up_checks_pow2_and_overflow() {
        assert_eq!(align_up(0, 0), None);
        assert_eq!(align_up(10, 3), None);
        assert_eq!(align_up(10, 6), None);
        assert_eq!(align_up(0, 1), Some(0));
        assert_eq!(align_up(0, 4096), Some(0));
        assert_eq!(align_up(1, 4096), Some(4096));
        assert_eq!(align_up(4096, 4096), Some(4096));
        assert_eq!(align_up(4097, 4096), Some(8192));
        assert_eq!(align_up(u64::MAX, 1), Some(u64::MAX));
        assert_eq!(align_up(u64::MAX, 2), None);
        assert_eq!(align_up(u64::MAX - 4, 8), None);
    }

    #[test]
    fn patch_adr_imm21_roundtrip_and_bounds() {
        let base = 0x9000_0010u32; // ADRP X16, #0
        assert!(patch_adr_imm21(base, 1i64 << 20).is_none());
        assert!(patch_adr_imm21(base, -(1i64 << 20) - 1).is_none());
        let w = patch_adr_imm21(base, -1).unwrap_or(0);
        assert_eq!(w & 0x9f00_001f, base);
        let immlo = (w >> 29) & 3;
        let immhi = (w >> 5) & 0x7_ffff;
        let raw = (immhi << 2) | immlo;
        assert_eq!(raw, 0x1f_ffff);
    }
}
