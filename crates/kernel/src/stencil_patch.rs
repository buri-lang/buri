//! Pure stencil instruction bitfield patchers for ARM64 and x86-64, extracted
//! to Lean 4 via Hax and called directly by
//! `crates/stencil/src/compiler/backend/stencil/jit.rs`.

/// Base opcode for ARM64 `movz xd, #imm16` (lsl #0).
pub const ARM64_MOVZ_X: u32 = 0xd280_0000;
/// Base opcode for ARM64 `movk xd, #imm16, lsl #16`.
pub const ARM64_MOVK_X_LSL16: u32 = 0xf2a0_0000;

/// Minimum signed 32-bit displacement (`i32::MIN` as `i64`).
pub const REL32_MIN: i64 = -2_147_483_648;
/// Maximum signed 32-bit displacement (`i32::MAX` as `i64`).
pub const REL32_MAX: i64 = 2_147_483_647;

/// Patches `word` with `offset` in the `imm12` field left by a stencil fold
/// (scaled by `scale`), or converts a scaled load/store into its unscaled
/// `ldur`/`stur` `imm9` form when `offset` is not a multiple of `scale`.
///
/// Returns `word` unchanged when `scale == 0`.
#[inline]
#[expect(
    clippy::match_bool,
    clippy::arithmetic_side_effects,
    reason = "match avoids short-circuit branches under LLVM branch coverage; scale == 0 is guarded before % and /"
)]
#[allow(
    clippy::manual_is_multiple_of,
    reason = "explicit % keeps Hax Lean extraction free of is_multiple_of"
)]
pub fn lo12_word(word: u32, offset: u32, scale: u32) -> u32 {
    match scale == 0 {
        true => word,
        false => match (offset % scale) == 0 {
            true => {
                let scaled = (offset / scale) & 0xfff;
                (word & !(0xfffu32 << 10)) | (scaled << 10)
            }
            false => {
                let unscaled = offset & 0x1ff;
                (word & !((1u32 << 24) | (0xfffu32 << 10))) | (unscaled << 12)
            }
        },
    }
}

/// Rewrites an ARM64 instruction word into `movz xd, #imm16`, preserving the
/// 5-bit destination register `xd` from bits `0..4` of `word`.
#[inline]
pub fn patch_arm64_movz_imm16(word: u32, imm16: u32) -> u32 {
    ARM64_MOVZ_X | ((imm16 & 0xffff) << 5) | (word & 0x1f)
}

/// Rewrites an ARM64 instruction word into `movk xd, #imm16, lsl #16`,
/// preserving the 5-bit destination register `xd` from bits `0..4` of `word`.
#[inline]
pub fn patch_arm64_movk_hi16(word: u32, imm16: u32) -> u32 {
    ARM64_MOVK_X_LSL16 | ((imm16 & 0xffff) << 5) | (word & 0x1f)
}

/// Patches an ARM64 `add xd, xn, #imm12` instruction word with the low 12 bits
/// of `offset`, preserving opcode bits `22..31` and register bits `0..9`.
#[inline]
pub fn patch_arm64_add_lo12(word: u32, offset: u32) -> u32 {
    (word & !(0xfffu32 << 10)) | ((offset & 0xfff) << 10)
}

/// Patches an ARM64 load/store `imm12` (or unscaled `imm9`) instruction word
/// with `offset` at access width `scale`.
#[inline]
pub fn patch_arm64_ldr_str_lo12(word: u32, offset: u32, scale: u32) -> u32 {
    lo12_word(word, offset, scale)
}

/// Computes the 32-bit PC-relative displacement word for an x86-64 `rel32`
/// field at `at` targeting `target` (measured from `at + 4`).
///
/// Returns `None` if the signed byte displacement falls outside
/// `[i32::MIN, i32::MAX]`.
#[inline]
#[expect(
    clippy::match_bool,
    clippy::manual_range_contains,
    reason = "bitwise condition + match avoids short-circuit branches under LLVM branch coverage"
)]
pub fn patch_x86_rel32_at(at: u64, target: u64) -> Option<u32> {
    let end = at.wrapping_add(4);
    let delta = target.wrapping_sub(end) as i64;
    match (delta < REL32_MIN) | (delta > REL32_MAX) {
        true => None,
        false => Some((delta as i32) as u32),
    }
}

/// Rewrites a 7-byte x86-64 RIP-relative `lea`/`mov rD, [rip+disp32]`
/// (whose `REX` byte is `rex` and `ModRM` byte is `modrm`) into an immediate
/// move of `imm32` occupying the exact same 7 bytes, with zero heap allocation:
///
/// - `imm32 < 2^31`: `REX.W(+B) C7 C0+rd imm32` (7-byte sign-extending `mov r64, imm32`)
/// - `imm32 >= 2^31` and `rd >= 8`: `41 B8+rd imm32 90` (`mov r32d, imm32; nop`)
/// - `imm32 >= 2^31` and `rd < 8`: `B8+rd imm32 66 90` (`mov r32d, imm32; 2-byte nop`)
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids short-circuit branches under LLVM branch coverage"
)]
pub fn patch_x86_imm64_at(rex: u8, modrm: u8, imm32: u32) -> [u8; 7] {
    let rd = ((rex & 4) << 1) | ((modrm >> 3) & 7);
    let b0 = (imm32 & 0xff) as u8;
    let b1 = ((imm32 >> 8) & 0xff) as u8;
    let b2 = ((imm32 >> 16) & 0xff) as u8;
    let b3 = ((imm32 >> 24) & 0xff) as u8;
    match imm32 < 0x8000_0000 {
        true => [
            0x48 | ((rd >> 3) & 1),
            0xc7,
            0xc0 | (rd & 7),
            b0,
            b1,
            b2,
            b3,
        ],
        false => match rd >= 8 {
            true => [0x41, 0xb8 | (rd & 7), b0, b1, b2, b3, 0x90],
            false => [0xb8 | (rd & 7), b0, b1, b2, b3, 0x66, 0x90],
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lo12_word_handles_zero_scaled_and_unscaled() {
        let ldr_x = 0xf940_0020u32; // ldr x0, [x1, #0]
        assert_eq!(lo12_word(ldr_x, 16, 0), ldr_x);

        let scaled = patch_arm64_ldr_str_lo12(ldr_x, 64, 8);
        assert_eq!(scaled & 0xffc0_03ff, ldr_x & 0xffc0_03ff);
        assert_eq!((scaled >> 10) & 0xfff, 8);

        let unscaled = patch_arm64_ldr_str_lo12(ldr_x, 13, 8);
        assert_eq!((unscaled >> 24) & 1, 0);
        assert_eq!((unscaled >> 12) & 0x1ff, 13);
        assert_eq!(unscaled & 0x3ff, ldr_x & 0x3ff);

        let add = patch_arm64_add_lo12(0x9100_0043, 0x3ab);
        assert_eq!(add & 0xffc0_03ff, 0x9100_0043);
        assert_eq!((add >> 10) & 0xfff, 0x3ab);
    }

    #[test]
    fn movz_and_movk_preserve_rd_and_write_imm16() {
        let orig = 0x9000_0015u32; // adrp x21, #0
        let lo = patch_arm64_movz_imm16(orig, 0xbeef);
        assert_eq!(lo & 0xffe0_0000, ARM64_MOVZ_X);
        assert_eq!((lo >> 5) & 0xffff, 0xbeef);
        assert_eq!(lo & 0x1f, 21);

        let hi = patch_arm64_movk_hi16(orig, 0xdead);
        assert_eq!(hi & 0xffe0_0000, ARM64_MOVK_X_LSL16);
        assert_eq!((hi >> 5) & 0xffff, 0xdead);
        assert_eq!(hi & 0x1f, 21);
    }

    #[test]
    fn x86_rel32_and_imm64_patchers_match_encodings() {
        assert_eq!(patch_x86_rel32_at(100, 120), Some(16));
        assert_eq!(patch_x86_rel32_at(120, 100), Some((-24i32) as u32));
        assert_eq!(patch_x86_rel32_at(0, 0x1_0000_0000), None);

        // Low imm32 (< 2^31), RAX (rd = 0)
        let lo_rax = patch_x86_imm64_at(0x48, 0x05, 0x1234_5678);
        assert_eq!(lo_rax, [0x48, 0xc7, 0xc0, 0x78, 0x56, 0x34, 0x12]);

        // Low imm32 (< 2^31), R10 (rd = 10 -> rex.R=1, modrm.reg=2)
        let lo_r10 = patch_x86_imm64_at(0x4c, 0x15, 42);
        assert_eq!(lo_r10, [0x49, 0xc7, 0xc2, 42, 0, 0, 0]);

        // High imm32 (>= 2^31), RDI (rd = 7 -> rex.R=0, modrm.reg=7)
        let hi_rdi = patch_x86_imm64_at(0x48, 0x3d, 0x8000_0001);
        assert_eq!(hi_rdi, [0xbf, 0x01, 0x00, 0x00, 0x80, 0x66, 0x90]);

        // High imm32 (>= 2^31), R15 (rd = 15 -> rex.R=1, modrm.reg=7)
        let hi_r15 = patch_x86_imm64_at(0x4c, 0x3d, 0xffff_ffff);
        assert_eq!(hi_r15, [0x41, 0xbf, 0xff, 0xff, 0xff, 0xff, 0x90]);
    }
}
