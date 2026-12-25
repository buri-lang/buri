//! Pure ARM64 instruction bitfield encoders, branch patchers, and runtime
//! allocator size-class math extracted to Lean 4 via Hax and called directly
//! by `crates/stencil/src/compiler/backend/stencil/asm.rs`.

pub const MOVZ_X: u32 = 0xd280_0000;
pub const MOVK_X: u32 = 0xf280_0000;
pub const ADD_X_IMM: u32 = 0x9100_0000;
pub const SUB_X_IMM: u32 = 0xd100_0000;
pub const AND_X_IMM: u32 = 0x9240_0000;
pub const LDUR_X: u32 = 0xf840_0000;
pub const STR_X_UIMM: u32 = 0xf900_0000;
pub const LDR_X_UIMM: u32 = 0xf940_0000;

/// Encodes `movz xd, #part, lsl #(hw*16)` or `movk xd, #part, lsl #(hw*16)`.
#[inline]
pub fn encode_mov_halfword(is_movk: bool, rd: u32, hw: u32, part: u32) -> u32 {
    let op = if is_movk { MOVK_X } else { MOVZ_X };
    op | ((hw & 3) << 21) | ((part & 0xffff) << 5) | (rd & 31)
}

/// Encodes `add xd, xn, #imm12` (unshifted 12-bit immediate).
#[inline]
pub fn encode_add_imm(rd: u32, rn: u32, imm: u32) -> u32 {
    ADD_X_IMM | ((imm & 0xfff) << 10) | ((rn & 31) << 5) | (rd & 31)
}

/// Encodes `sub xd, xn, #imm12` (unshifted 12-bit immediate).
#[inline]
pub fn encode_sub_imm(rd: u32, rn: u32, imm: u32) -> u32 {
    SUB_X_IMM | ((imm & 0xfff) << 10) | ((rn & 31) << 5) | (rd & 31)
}

/// Encodes `and xd, xn, #mask` for a contiguous run of `ones` ones starting at
/// bit `lo` (`1 <= ones <= 63`, `lo + ones <= 64`).
#[inline]
pub fn encode_and_ones(rd: u32, rn: u32, lo: u32, ones: u32) -> u32 {
    let immr = 64u32.wrapping_sub(lo) & 63;
    let imms = ones.wrapping_sub(1) & 63;
    AND_X_IMM | (immr << 16) | (imms << 10) | ((rn & 31) << 5) | (rd & 31)
}

/// Encodes `ldur xt, [xn, #-off]` for `off < 256`.
#[inline]
pub fn encode_ldur_below(rt: u32, rn: u32, off: u32) -> u32 {
    let imm9 = 0u32.wrapping_sub(off) & 0x1ff;
    LDUR_X | (imm9 << 12) | ((rn & 31) << 5) | (rt & 31)
}

/// Encodes `str xt, [xn, #off]` (unsigned offset scaled by 8).
#[inline]
pub fn encode_str_uimm8(rt: u32, rn: u32, off: u32) -> u32 {
    STR_X_UIMM | (((off >> 3) & 0xfff) << 10) | ((rn & 31) << 5) | (rt & 31)
}

/// Encodes `ldr xt, [xn, #off]` (unsigned offset scaled by 8).
#[inline]
pub fn encode_ldr_uimm8(rt: u32, rn: u32, off: u32) -> u32 {
    LDR_X_UIMM | (((off >> 3) & 0xfff) << 10) | ((rn & 31) << 5) | (rt & 31)
}

/// Patches a 19-bit signed PC-relative word displacement into a `cbz`/`cbnz`/`b.cond` word.
#[inline]
pub fn patch_cond19(word: u32, delta_words: i64) -> u32 {
    (word & !(0x7_ffffu32 << 5)) | (((delta_words as u32) & 0x7_ffff) << 5)
}

/// Patches a 26-bit signed PC-relative word displacement into an unconditional `b`/`bl` word.
#[inline]
pub fn patch_uncond26(word: u32, delta_words: i64) -> u32 {
    (word & !0x03ff_ffffu32) | ((delta_words as u32) & 0x03ff_ffff)
}

/// Number of allocator small size classes (matches `cli/runtime/allocator.rs`).
pub const ALLOC_STEP: u32 = 16;
pub const ALLOC_LINEAR: u32 = 128;
pub const ALLOC_MAX_SMALL: u32 = 4096;
pub const ALLOC_CLASSES: u32 = 28;

/// Computes the block size in bytes for size class `c` (`0 <= c < 28`),
/// matching `cli/runtime/allocator.rs::SIZES[c]`.
pub fn allocator_class_size(c: u32) -> u32 {
    match c < 8 {
        true => c.wrapping_add(1).wrapping_mul(ALLOC_STEP),
        false => {
            let k = c.wrapping_sub(8);
            let e = 7u32.wrapping_add(k >> 2);
            (1u32 << e).wrapping_add(((k & 3).wrapping_add(1)) << e.wrapping_sub(2))
        }
    }
}

/// Maps a requested allocation size `n` (`1 <= n <= 4096`) to its smallest
/// fitting allocator size class index `c < 28`, or `None` if `n == 0 || n > 4096`.
pub fn allocator_size_class(size: u32) -> Option<u32> {
    match (size == 0) | (size > ALLOC_MAX_SMALL) {
        true => None,
        false => match size <= ALLOC_LINEAR {
            true => Some(size.wrapping_sub(1) >> 4),
            false => {
                let n = size.wrapping_sub(1);
                let e = 31u32.wrapping_sub(n.leading_zeros());
                let sub = (n >> e.wrapping_sub(2)) & 3;
                Some(8u32.wrapping_add(e.wrapping_sub(7) << 2).wrapping_add(sub))
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arm64_encoders_preserve_fields() {
        let w = encode_add_imm(3, 5, 42);
        assert_eq!(w & 31, 3);
        assert_eq!((w >> 5) & 31, 5);
        assert_eq!((w >> 10) & 0xfff, 42);
        assert_eq!(w & 0xffc0_0000, ADD_X_IMM);

        let p = patch_cond19(0xb400_0007, -3);
        assert_eq!(p & 31, 7);
        assert_eq!(p & 0xff00_0000, 0xb400_0000);
        assert_eq!((p >> 5) & 0x7_ffff, (-3i32 as u32) & 0x7_ffff);
    }

    #[test]
    fn allocator_size_classes_match_runtime_bounds() {
        for n in 1..=ALLOC_MAX_SMALL {
            let c = allocator_size_class(n).unwrap();
            assert!(c < ALLOC_CLASSES);
            let sz = allocator_class_size(c);
            assert!(sz >= n && sz.is_multiple_of(ALLOC_STEP));
            assert!(c == 0 || allocator_class_size(c - 1) < n);
        }
        assert_eq!(allocator_size_class(0), None);
        assert_eq!(allocator_size_class(ALLOC_MAX_SMALL + 1), None);
    }
}
