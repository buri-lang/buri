//! Pure x86-64 REX/ModRM/rel32 encoders and checked ARM64 branch encoders
//! extracted to Lean 4 via Hax and called directly by
//! `crates/stencil/src/compiler/backend/stencil/asm.rs`.

/// Base opcode for ARM64 `bl <imm26>`.
pub const ARM64_BL: u32 = 0x9400_0000;
/// Base opcode for ARM64 64-bit `cbz xt, <imm19>`.
pub const ARM64_CBZ_X: u32 = 0xb400_0000;
/// Base opcode for ARM64 64-bit `cbnz xt, <imm19>`.
pub const ARM64_CBNZ_X: u32 = 0xb500_0000;

/// Minimum signed 32-bit displacement (`i32::MIN` as `i64`).
pub const REL32_MIN: i64 = -2_147_483_648;
/// Maximum signed 32-bit displacement (`i32::MAX` as `i64`).
pub const REL32_MAX: i64 = 2_147_483_647;

/// Minimum signed 26-bit word displacement (`-2^25`).
pub const ARM64_IMM26_MIN: i64 = -33_554_432;
/// Maximum signed 26-bit word displacement (`2^25 - 1`).
pub const ARM64_IMM26_MAX: i64 = 33_554_431;

/// Minimum signed 19-bit word displacement (`-2^18`).
pub const ARM64_IMM19_MIN: i64 = -262_144;
/// Maximum signed 19-bit word displacement (`2^18 - 1`).
pub const ARM64_IMM19_MAX: i64 = 262_143;

/// Encodes an x86-64 `REX` prefix byte (`0x40 | W<<3 | R<<2 | X<<1 | B`).
///
/// Extracts bit 3 of `r`, `x`, and `b` so registers `R8–R15` (encodings `8..15`)
/// set `REX.R`, `REX.X`, and `REX.B` respectively while `RAX–RDI` (`0..7`)
/// leave them clear.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids short-circuit branches under LLVM branch coverage"
)]
pub fn encode_rex(w: bool, r: u8, x: u8, b: u8) -> u8 {
    let w_bit: u8 = match w {
        true => 0x08,
        false => 0x00,
    };
    let r_bit = ((r >> 3) & 1) << 2;
    let x_bit = ((x >> 3) & 1) << 1;
    let b_bit = (b >> 3) & 1;
    0x40 | w_bit | r_bit | x_bit | b_bit
}

/// Encodes a register-direct x86-64 `ModRM` byte (`mod = 11`):
/// `0xC0 | ((reg & 7) << 3) | (rm & 7)`.
#[inline]
pub fn encode_modrm_rr(reg: u8, rm: u8) -> u8 {
    0xc0 | ((reg & 7) << 3) | (rm & 7)
}

/// Encodes a signed 32-bit PC-relative displacement `delta` in little-endian
/// byte order, returning `None` if `delta` falls outside `[i32::MIN, i32::MAX]`.
#[inline]
#[expect(
    clippy::match_bool,
    clippy::manual_range_contains,
    reason = "bitwise condition + match avoids short-circuit branches under LLVM branch coverage"
)]
pub fn encode_rel32(delta: i64) -> Option<[u8; 4]> {
    match (delta < REL32_MIN) | (delta > REL32_MAX) {
        true => None,
        false => {
            let bits = (delta as i32) as u32;
            Some([
                (bits & 0xff) as u8,
                ((bits >> 8) & 0xff) as u8,
                ((bits >> 16) & 0xff) as u8,
                ((bits >> 24) & 0xff) as u8,
            ])
        }
    }
}

/// Encodes an ARM64 `bl <delta_bytes>` instruction word.
///
/// Returns `None` if `delta_bytes` is not 4-byte aligned or if the word
/// displacement `delta_bytes >> 2` falls outside signed 26-bit range
/// `[-2^25, 2^25 - 1]`.
#[inline]
#[expect(
    clippy::match_bool,
    clippy::manual_range_contains,
    reason = "bitwise condition + match avoids short-circuit branches under LLVM branch coverage"
)]
pub fn encode_arm64_bl(delta_bytes: i64) -> Option<u32> {
    let words = delta_bytes >> 2;
    let invalid = ((delta_bytes & 3) != 0) | (words < ARM64_IMM26_MIN) | (words > ARM64_IMM26_MAX);
    match invalid {
        true => None,
        false => Some(ARM64_BL | ((words as u32) & 0x03ff_ffff)),
    }
}

/// Encodes an ARM64 64-bit `cbz xt, <delta_bytes>` (`is_cbnz = false`) or
/// `cbnz xt, <delta_bytes>` (`is_cbnz = true`) instruction word.
///
/// Returns `None` if `reg >= 32`, `delta_bytes` is not 4-byte aligned, or the
/// word displacement `delta_bytes >> 2` falls outside signed 19-bit range
/// `[-2^18, 2^18 - 1]`.
#[inline]
#[expect(
    clippy::match_bool,
    clippy::manual_range_contains,
    reason = "bitwise condition + match avoids short-circuit branches under LLVM branch coverage"
)]
pub fn encode_arm64_cbz_cbnz(is_cbnz: bool, reg: u8, delta_bytes: i64) -> Option<u32> {
    let words = delta_bytes >> 2;
    let invalid = (reg >= 32)
        | ((delta_bytes & 3) != 0)
        | (words < ARM64_IMM19_MIN)
        | (words > ARM64_IMM19_MAX);
    match invalid {
        true => None,
        false => {
            let op = match is_cbnz {
                true => ARM64_CBNZ_X,
                false => ARM64_CBZ_X,
            };
            Some(op | (((words as u32) & 0x7_ffff) << 5) | (reg as u32))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rex_and_modrm_recover_all_16_gprs() {
        for w in [false, true] {
            for reg in 0u8..16 {
                for rm in 0u8..16 {
                    let rex = encode_rex(w, reg, 0, rm);
                    let modrm = encode_modrm_rr(reg, rm);
                    assert_eq!(rex & 0xf0, 0x40);
                    assert_eq!((rex & 0x08) != 0, w);
                    assert_eq!(modrm & 0xc0, 0xc0);
                    let dec_reg = (((rex >> 2) & 1) << 3) | ((modrm >> 3) & 7);
                    let dec_rm = ((rex & 1) << 3) | (modrm & 7);
                    assert_eq!(dec_reg, reg);
                    assert_eq!(dec_rm, rm);
                }
            }
        }
        // Check REX.X bit for R8-R15 vs R0-R7
        assert_eq!(encode_rex(false, 0, 8, 0), 0x42);
        assert_eq!(encode_rex(true, 0, 0, 0), 0x48);
    }

    #[test]
    fn rel32_roundtrips_bounds_and_rejects_overflow() {
        for &d in &[0i64, 1, -1, 12345, -12345, REL32_MIN, REL32_MAX] {
            let bytes = encode_rel32(d).unwrap_or([0; 4]);
            assert_eq!(i64::from(i32::from_le_bytes(bytes)), d);
        }
        assert_eq!(encode_rel32(REL32_MIN - 1), None);
        assert_eq!(encode_rel32(REL32_MAX + 1), None);
    }

    #[test]
    fn arm64_bl_checks_alignment_and_26bit_range() {
        let pos_max = ARM64_IMM26_MAX * 4;
        let neg_min = ARM64_IMM26_MIN * 4;
        for &d in &[0i64, 4, -4, 16, -24, pos_max, neg_min] {
            let w = encode_arm64_bl(d).unwrap_or(0);
            assert_eq!(w & 0xfc00_0000, ARM64_BL);
            let imm26 = (((w & 0x03ff_ffff) as i32) << 6) >> 6;
            assert_eq!(i64::from(imm26) * 4, d);
        }
        assert_eq!(encode_arm64_bl(2), None);
        assert_eq!(encode_arm64_bl(-2), None);
        assert_eq!(encode_arm64_bl(pos_max + 4), None);
        assert_eq!(encode_arm64_bl(neg_min - 4), None);
    }

    #[test]
    fn arm64_cbz_cbnz_checks_reg_alignment_and_19bit_range() {
        let pos_max = ARM64_IMM19_MAX * 4;
        let neg_min = ARM64_IMM19_MIN * 4;
        for is_cbnz in [false, true] {
            for reg in [0u8, 11, 31] {
                for &d in &[0i64, 4, -4, -12, pos_max, neg_min] {
                    let w = encode_arm64_cbz_cbnz(is_cbnz, reg, d).unwrap_or(0);
                    let expected_op = if is_cbnz { ARM64_CBNZ_X } else { ARM64_CBZ_X };
                    assert_eq!(w & 0xff00_0000, expected_op);
                    assert_eq!((w & 31) as u8, reg);
                    let imm19 = ((((w >> 5) & 0x7_ffff) as i32) << 13) >> 13;
                    assert_eq!(i64::from(imm19) * 4, d);
                }
            }
        }
        assert_eq!(encode_arm64_cbz_cbnz(false, 32, 0), None);
        assert_eq!(encode_arm64_cbz_cbnz(true, 0, 2), None);
        assert_eq!(encode_arm64_cbz_cbnz(false, 0, pos_max + 4), None);
        assert_eq!(encode_arm64_cbz_cbnz(true, 0, neg_min - 4), None);
    }
}
