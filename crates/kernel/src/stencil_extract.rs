//! Pure ARM64 and x86-64 instruction bitfield classifiers, rewriters, and
//! relocation bounds checks extracted to Lean 4 via Hax and called directly by
//! `crates/stencil/src/compiler/backend/stencil/{extract.rs, x86.rs}`.

/// Returns `true` iff `w` is an AArch64 register-offset load or store
/// (`LDR`/`STR` `[Xn, Xm]`, scalar or SIMD).
#[inline]
pub fn is_ls_reg_offset(w: u32) -> bool {
    (w & 0x3b20_0c00) == 0x3820_0800
}

/// Returns the access size in bytes (`1`, `2`, `4`, `8`, or `16`) of an
/// AArch64 load/store instruction word `w`.
///
/// For scalar forms (`V = 0`, bit 26 clear), the log2 size is `size` (bits 31:30).
/// For SIMD forms (`V = 1`, bit 26 set), bit 23 (`opc[1]`) extends `size` to
/// bit 2, giving scale `16` for 128-bit `Q` accesses (`size = 00, opc[1] = 1`).
#[inline]
pub fn ls_scale(w: u32) -> u32 {
    let size = (w >> 30) & 3;
    let v = (w >> 26) & 1;
    let opc_hi = (w >> 23) & 1;
    let log = size | ((v & opc_hi) << 2);
    1u32 << log
}

/// Rewrites an AArch64 load/store instruction word `w` into its unsigned-offset
/// addressing form (`LDR`/`STR Xt, [Xn, #(imm12 * scale)]`), preserving
/// `size` (`bits 31:30`), SIMD/opcode bits (`bits 29:22`), base register `Rn`
/// (`bits 9:5`), and target register `Rt` (`bits 4:0`), while setting bit 24
/// (unsigned-offset mode) and writing `imm12 & 0xfff` into bits `21:10`.
#[inline]
pub fn to_unsigned_offset(w: u32, imm12: u32) -> u32 {
    (w & 0xffc0_0000) | (1u32 << 24) | ((imm12 & 0xfff) << 10) | (w & 0x3ff)
}

/// Inverts the branch condition of an AArch64 `b.cond` (toggling bit 0) or
/// `cbz`/`cbnz` (toggling bit 24), returning `None` for any other instruction.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids LLVM branch-coverage edge on short-circuit bool"
)]
pub fn cond_invert(w: u32) -> Option<u32> {
    match (w & 0xff00_0010) == 0x5400_0000 {
        true => Some(w ^ 1),
        false => match (w & 0x7e00_0000) == 0x3400_0000 {
            true => Some(w ^ (1u32 << 24)),
            false => None,
        },
    }
}

/// Conservative predicate: returns `true` if AArch64 instruction `w` may read
/// general-purpose register `r`.
///
/// - Unconditional `b`, `b.cond`, `nop`/hint, and `brk` read no GPRs (`false`).
/// - `bl` may read argument registers `x0..=x7` (`r <= 7`).
/// - Any other instruction is checked conservatively across all four 5-bit
///   AArch64 register operand positions (`bits 4:0`, `9:5`, `14:10`, `20:16`).
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids LLVM branch-coverage edge on short-circuit bool"
)]
pub fn may_read(w: u32, r: u32) -> bool {
    let no_read = ((w & 0xfc00_0000) == 0x1400_0000)
        | ((w & 0xff00_0010) == 0x5400_0000)
        | ((w & 0xffff_f01f) == 0xd503_201f)
        | ((w & 0xffe0_001f) == 0xd420_0000);
    match no_read {
        true => false,
        false => match (w & 0xfc00_0000) == 0x9400_0000 {
            true => r <= 7,
            false => {
                let f0 = (w & 0x1f) == r;
                let f1 = ((w >> 5) & 0x1f) == r;
                let f2 = ((w >> 10) & 0x1f) == r;
                let f3 = ((w >> 16) & 0x1f) == r;
                f0 | f1 | f2 | f3
            }
        },
    }
}

/// Rewrites an unshifted AArch64 `ADD`/`ADDS`/`SUB`/`SUBS` (shifted-register)
/// instruction whose second source (or first source when commutative) is `r`
/// into its immediate form with `imm12 = 0`, returning `None` if no sound
/// immediate encoding exists (including when `Rn == 31` or non-flag-setting
/// `Rd == 31`, where register 31 means `SP` instead of `XZR`).
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids LLVM branch-coverage edge on short-circuit bool"
)]
pub fn to_add_sub_imm(w: u32, r: u32) -> Option<u32> {
    let valid_op = ((w & 0x1f20_0000) == 0x0b00_0000) & ((w & 0x00c0_fc00) == 0);
    match valid_op {
        false => None,
        true => {
            let rd = w & 0x1f;
            let rn_orig = (w >> 5) & 0x1f;
            let rm = (w >> 16) & 0x1f;
            let sf_op_s = w & 0xe000_0000;
            let commutes = (w & 0x4000_0000) == 0;
            let rn_opt = match rm == r {
                true => Some(rn_orig),
                false => match (rn_orig == r) & commutes {
                    true => Some(rm),
                    false => None,
                },
            };
            match rn_opt {
                None => None,
                Some(rn) => {
                    let bad_reg = (rn == r) | (rn == 31) | ((rd == 31) & ((w & 0x2000_0000) == 0));
                    match bad_reg {
                        true => None,
                        false => Some(sf_op_s | 0x1100_0000 | (rn << 5) | rd),
                    }
                }
            }
        }
    }
}

/// Returns `true` iff `b` is an x86-64 `REX` prefix with `REX.W = 1`
/// (`0x48..=0x4f`, 64-bit operand size).
#[inline]
pub fn is_rex_w(b: u8) -> bool {
    (b & 0xf8) == 0x48
}

/// Returns `true` iff `b` is an x86-64 `ModRM` byte encoding RIP-relative
/// addressing (`mod = 00`, `r/m = 101`, i.e. `(b & 0xc7) == 0x05`).
#[inline]
pub fn is_rip_modrm(b: u8) -> bool {
    (b & 0xc7) == 0x05
}

/// Validates that a 4-byte x86-64 RIP-relative displacement field starting at
/// `disp_off`, preceded by `prefix_bytes` opcode/ModRM/REX bytes, fits within
/// a stencil body of length `code_len`.
///
/// Returns `Some((disp_off, disp_off + 4))` when `prefix_bytes <= disp_off`
/// and `disp_off + 4 <= code_len` (without arithmetic overflow), else `None`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids LLVM branch-coverage edge on short-circuit bool"
)]
pub fn rip_disp_span(
    disp_off: usize,
    prefix_bytes: usize,
    code_len: usize,
) -> Option<(usize, usize)> {
    match disp_off.checked_add(4) {
        Some(disp_end) => match (disp_end <= code_len) & (disp_off >= prefix_bytes) {
            true => Some((disp_off, disp_end)),
            false => None,
        },
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arm64_ls_reg_offset_and_unsigned_offset() {
        // `ldr x1, [x0, x8]` -> size=11, V=0, opc=01, Rm=8, Rn=0, Rt=1
        let ldr_reg = 0xf868_6801;
        assert!(is_ls_reg_offset(ldr_reg));
        assert_eq!(ls_scale(ldr_reg), 8);

        let uimm = to_unsigned_offset(ldr_reg, 5);
        assert_eq!(uimm & 0x3b00_0000, 0x3900_0000);
        assert_eq!((uimm >> 10) & 0xfff, 5);
        assert_eq!((uimm >> 5) & 0x1f, 0);
        assert_eq!(uimm & 0x1f, 1);
        assert_eq!(ls_scale(uimm), 8);

        // 128-bit SIMD `ldr q0, [x0, x8]` -> size=00, V=1, opc=11
        let ldr_q = 0x3ce8_6800;
        assert!(is_ls_reg_offset(ldr_q));
        assert_eq!(ls_scale(ldr_q), 16);
        assert_eq!(ls_scale(to_unsigned_offset(ldr_q, 3)), 16);

        // Non-register-offset (unsigned offset)
        assert!(!is_ls_reg_offset(uimm));
    }

    #[test]
    fn arm64_cond_invert_is_involution() {
        let beq = 0x5400_0040; // b.eq +8
        let bne = cond_invert(beq);
        assert_eq!(bne, Some(0x5400_0041));
        assert_eq!(cond_invert(0x5400_0041), Some(beq));

        let cbz = 0xb400_0041; // cbz x1, +8
        let cbnz = cond_invert(cbz);
        assert_eq!(cbnz, Some(0xb500_0041));
        assert_eq!(cond_invert(0xb500_0041), Some(cbz));

        // Non-conditional instruction returns None
        assert_eq!(cond_invert(0xd503_201f), None);
    }

    #[test]
    fn arm64_may_read_cases() {
        assert!(!may_read(0x1400_0005, 0)); // b
        assert!(!may_read(0x5400_0040, 0)); // b.eq
        assert!(!may_read(0xd503_201f, 31)); // nop
        assert!(!may_read(0xd420_0000, 0)); // brk #0
        assert!(may_read(0x9400_0001, 0)); // bl reads x0..x7
        assert!(may_read(0x9400_0001, 7));
        assert!(!may_read(0x9400_0001, 8));
        // `add x1, x2, x3` = 0x8b03_0041
        let add = 0x8b03_0041;
        assert!(may_read(add, 1));
        assert!(may_read(add, 2));
        assert!(may_read(add, 3));
        assert!(!may_read(add, 4));
    }

    #[test]
    fn arm64_to_add_sub_imm_cases() {
        // `add x1, x2, x9` (rm = 9)
        let add_rm = 0x8b09_0041;
        assert_eq!(to_add_sub_imm(add_rm, 9), Some(0x9100_0041));
        // `add x1, x9, x2` (rn = 9, commutes)
        let add_rn = 0x8b02_0121;
        assert_eq!(to_add_sub_imm(add_rn, 9), Some(0x9100_0041));
        // `sub x1, x9, x2` (rn = 9, does not commute)
        let sub_rn = 0xcb02_0121;
        assert_eq!(to_add_sub_imm(sub_rn, 9), None);
        // `sub x1, x2, x9` (rm = 9)
        let sub_rm = 0xcb09_0041;
        assert_eq!(to_add_sub_imm(sub_rm, 9), Some(0xd100_0041));
        // Both operands are hole
        assert_eq!(to_add_sub_imm(0x8b09_0121, 9), None);
        // Rn == 31 rejected
        assert_eq!(to_add_sub_imm(0x8b09_03e1, 9), None);
        // Rd == 31 with S == 0 rejected
        assert_eq!(to_add_sub_imm(0x8b09_005f, 9), None);
        // Rd == 31 with S == 1 (`cmp x2, x9` = `subs xzr, x2, x9`) accepted
        assert_eq!(to_add_sub_imm(0xeb09_005f, 9), Some(0xf100_005f));
        // Non-zero shift rejected
        assert_eq!(to_add_sub_imm(0x8b09_0441, 9), None);
        // Wrong opcode rejected
        assert_eq!(to_add_sub_imm(0xd503_201f, 9), None);
    }

    #[test]
    fn x86_predicates_and_rip_disp_span() {
        assert!(is_rex_w(0x48));
        assert!(is_rex_w(0x4c));
        assert!(is_rex_w(0x4f));
        assert!(!is_rex_w(0x40));
        assert!(!is_rex_w(0x44));
        assert!(!is_rex_w(0x66));

        assert!(is_rip_modrm(0x05));
        assert!(is_rip_modrm(0x0d));
        assert!(is_rip_modrm(0x3d));
        assert!(!is_rip_modrm(0x45));
        assert!(!is_rip_modrm(0x04));

        assert_eq!(rip_disp_span(3, 3, 7), Some((3, 7)));
        assert_eq!(rip_disp_span(1, 1, 5), Some((1, 5)));
        assert_eq!(rip_disp_span(2, 3, 7), None);
        assert_eq!(rip_disp_span(4, 3, 7), None);
        assert_eq!(rip_disp_span(usize::MAX, 1, usize::MAX), None);
    }
}
