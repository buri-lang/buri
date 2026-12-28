//! Pure stencil ABI constants, hole-slot code bijection, register/stack
//! argument partitioning, and runtime-call scratch-slot arithmetic extracted
//! to Lean 4 via Hax and called directly by
//! `crates/stencil/src/compiler/backend/stencil/{abi.rs, rtcall.rs}`.

/// Sentinel [`encode_slot_code`] value for an external symbol (never produced
/// by [`encode_slot_code`] for any [`HoleSlot`]).
pub const NO_SLOT: u64 = u64::MAX;

/// Widest CPS integer argument register file AAPCS64 allows (`x1`–`x7`).
pub const AAPCS64_REGISTER_CAPACITY: usize = 7;

/// Widest CPS integer argument register file SysV x86-64 allows
/// (`rsi`, `rdx`, `rcx`, `r8`, `r9`).
pub const SYSV_REGISTER_CAPACITY: usize = 5;

/// Number of CPS registers the stencil library is built for.
pub const CPS_REGISTER_COUNT: usize = 3;

/// Maximum integer arguments a `crt`/`crts` runtime-call stencil accepts.
pub const MAX_INT_ARGS: usize = 10;

/// Maximum float arguments a `crt`/`crts` runtime-call stencil accepts.
pub const MAX_FLOAT_ARGS: usize = 2;

/// First scratch word reserved for C runtime-call arguments.
pub const CARG_WORD: u32 = 16;

/// Scratch word holding a fallible runtime entry's returned discriminant.
pub const DISC_WORD: u32 = CARG_WORD + MAX_INT_ARGS as u32 + MAX_FLOAT_ARGS as u32;

/// Spare scratch word for sequences needing a second live operand.
pub const SPARE_WORD: u32 = DISC_WORD + 1;

/// First of four scratch words reserved for three-way comparisons and walks.
pub const RAW_WORD: u32 = SPARE_WORD + 1;

/// Total scratch words reserved by the emitter before user temporaries.
pub const RESERVED_WORDS: u32 = RAW_WORD + 4;

/// C return-type shape of a `crt`/`crts` runtime-call stencil, matching
/// `abi::RETURN_SHAPES`.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug, Hash))]
pub enum ReturnShape {
    /// `"v"` — `void`
    Void,
    /// `"i"` — `uint64_t` / `int64_t`
    I64,
    /// `"w"` — `int32_t` (fallible `BURI_*` discriminant)
    I32,
    /// `"d"` — `double`
    F64,
    /// `"b"` — `uint8_t` / `bool`
    U8,
    /// `"h"` — `uint16_t`
    U16,
    /// `"u"` — `uint32_t`
    U32,
}

impl ReturnShape {
    /// Returns the single ASCII tag byte spelling this return shape.
    #[inline]
    pub const fn as_byte(self) -> u8 {
        match self {
            ReturnShape::Void => b'v',
            ReturnShape::I64 => b'i',
            ReturnShape::I32 => b'w',
            ReturnShape::F64 => b'd',
            ReturnShape::U8 => b'b',
            ReturnShape::U16 => b'h',
            ReturnShape::U32 => b'u',
        }
    }

    /// Parses a single ASCII tag byte into its [`ReturnShape`], returning
    /// `None` for any unknown byte.
    #[inline]
    pub const fn from_byte(b: u8) -> Option<ReturnShape> {
        match b {
            b'v' => Some(ReturnShape::Void),
            b'i' => Some(ReturnShape::I64),
            b'w' => Some(ReturnShape::I32),
            b'd' => Some(ReturnShape::F64),
            b'b' => Some(ReturnShape::U8),
            b'h' => Some(ReturnShape::U16),
            b'u' => Some(ReturnShape::U32),
            _ => None,
        }
    }
}

/// Compact `Copy` representation of every bindable stencil hole slot in
/// `abi::Slot`.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug, Hash))]
pub enum HoleSlot {
    LitA,
    LitB,
    LitC,
    LitD,
    LitE,
    LitN,
    LitP,
    LitQ,
    RtIntSlot(u16),
    RtFloatSlot(u16),
    WordK,
    WordM,
    WordR,
    JumpCont,
    JumpCont0,
    JumpT,
    JumpF,
    JumpCallee,
    JumpRt {
        ints: u16,
        floats: u16,
        ret: ReturnShape,
    },
}

/// Encodes `slot` into a unique 64-bit integer code matching `abi::Slot::code`.
///
/// The top byte (`bits 56..63`) identifies the slot class (`1..=6`, never
/// `0xff` so the result is never [`NO_SLOT`]); the lower 56 bits carry the
/// variant index or packed runtime-call signature.
#[inline]
pub fn encode_slot_code(slot: HoleSlot) -> u64 {
    let (class, payload): (u64, u64) = match slot {
        HoleSlot::LitA => (1, 0),
        HoleSlot::LitB => (1, 1),
        HoleSlot::LitC => (1, 2),
        HoleSlot::LitD => (1, 3),
        HoleSlot::LitE => (1, 4),
        HoleSlot::LitN => (1, 5),
        HoleSlot::LitP => (1, 6),
        HoleSlot::LitQ => (1, 7),
        HoleSlot::RtIntSlot(i) => (2, u64::from(i)),
        HoleSlot::RtFloatSlot(i) => (3, u64::from(i)),
        HoleSlot::WordK => (4, 0),
        HoleSlot::WordM => (4, 1),
        HoleSlot::WordR => (4, 2),
        HoleSlot::JumpCont => (5, 0),
        HoleSlot::JumpCont0 => (5, 1),
        HoleSlot::JumpT => (5, 2),
        HoleSlot::JumpF => (5, 3),
        HoleSlot::JumpCallee => (5, 4),
        HoleSlot::JumpRt { ints, floats, ret } => (
            6,
            (u64::from(ints) << 32) | (u64::from(floats) << 16) | u64::from(ret.as_byte()),
        ),
    };
    (class << 56) | payload
}

/// Inverse of [`encode_slot_code`]: decodes `code` back into its unique
/// [`HoleSlot`], or returns `None` if `code` does not encode any valid slot
/// (including [`NO_SLOT`]).
#[inline]
#[expect(
    clippy::match_bool,
    reason = "avoid short-circuit/if branch coverage gaps"
)]
pub fn decode_slot_code(code: u64) -> Option<HoleSlot> {
    let class = code >> 56;
    let payload = code & 0x00ff_ffff_ffff_ffffu64;
    match class {
        1 => match payload {
            0 => Some(HoleSlot::LitA),
            1 => Some(HoleSlot::LitB),
            2 => Some(HoleSlot::LitC),
            3 => Some(HoleSlot::LitD),
            4 => Some(HoleSlot::LitE),
            5 => Some(HoleSlot::LitN),
            6 => Some(HoleSlot::LitP),
            7 => Some(HoleSlot::LitQ),
            _ => None,
        },
        2 => match payload <= 0xffffu64 {
            true => Some(HoleSlot::RtIntSlot(payload as u16)),
            false => None,
        },
        3 => match payload <= 0xffffu64 {
            true => Some(HoleSlot::RtFloatSlot(payload as u16)),
            false => None,
        },
        4 => match payload {
            0 => Some(HoleSlot::WordK),
            1 => Some(HoleSlot::WordM),
            2 => Some(HoleSlot::WordR),
            _ => None,
        },
        5 => match payload {
            0 => Some(HoleSlot::JumpCont),
            1 => Some(HoleSlot::JumpCont0),
            2 => Some(HoleSlot::JumpT),
            3 => Some(HoleSlot::JumpF),
            4 => Some(HoleSlot::JumpCallee),
            _ => None,
        },
        6 => {
            let hi_unused = payload >> 48;
            let mid_unused = (payload >> 8) & 0xffu64;
            match (hi_unused != 0) | (mid_unused != 0) {
                true => None,
                false => {
                    let ints = ((payload >> 32) & 0xffffu64) as u16;
                    let floats = ((payload >> 16) & 0xffffu64) as u16;
                    let ret_byte = (payload & 0xffu64) as u8;
                    #[expect(clippy::manual_map, reason = "avoid closure for Hax extraction")]
                    match ReturnShape::from_byte(ret_byte) {
                        Some(ret) => Some(HoleSlot::JumpRt { ints, floats, ret }),
                        None => None,
                    }
                }
            }
        }
        _ => None,
    }
}

/// Maximum number of integer CPS argument registers for the target ISA:
/// 5 on SysV x86-64 (`rsi`, `rdx`, `rcx`, `r8`, `r9`) and 7 on AAPCS64
/// (`x1`–`x7`).
#[inline]
#[expect(
    clippy::match_bool,
    reason = "avoid short-circuit/if branch coverage gaps"
)]
pub fn max_int_args(is_x86_64: bool) -> usize {
    match is_x86_64 {
        true => SYSV_REGISTER_CAPACITY,
        false => AAPCS64_REGISTER_CAPACITY,
    }
}

/// Partitioning of an integer argument index into either a register slot or a
/// machine-stack spill slot.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug, Hash))]
pub enum ArgSlot {
    Reg(usize),
    Stack(usize),
}

/// Classifies integer argument index `arg_idx` into `ArgSlot::Reg(arg_idx)`
/// when `arg_idx < max_int_args(is_x86_64)`, or
/// `ArgSlot::Stack(arg_idx - max_int_args(is_x86_64))` otherwise.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "avoid short-circuit/if branch coverage gaps"
)]
pub fn classify_arg_slot(arg_idx: usize, is_x86_64: bool) -> ArgSlot {
    let limit = max_int_args(is_x86_64);
    match arg_idx < limit {
        true => ArgSlot::Reg(arg_idx),
        false => ArgSlot::Stack(arg_idx.wrapping_sub(limit)),
    }
}

/// Returns whether a failure/none arm requires zeroing the spare/niche word.
#[inline]
pub fn needs_spare_word_zero(is_error_or_none: bool) -> bool {
    is_error_or_none
}

/// Computes the byte offset `scratch_base + word_idx * 8` of a runtime-call
/// scratch slot, returning `None` if either multiplication or addition would
/// overflow `u32`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "avoid short-circuit/if branch coverage gaps"
)]
pub fn rt_slot_offset(scratch_base: u32, word_idx: u32) -> Option<u32> {
    match word_idx > (u32::MAX / 8) {
        true => None,
        false => {
            let bytes = word_idx.wrapping_mul(8);
            match scratch_base > u32::MAX.wrapping_sub(bytes) {
                true => None,
                false => Some(scratch_base.wrapping_add(bytes)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn return_shape_byte_roundtrip() {
        let all = [
            ReturnShape::Void,
            ReturnShape::I64,
            ReturnShape::I32,
            ReturnShape::F64,
            ReturnShape::U8,
            ReturnShape::U16,
            ReturnShape::U32,
        ];
        for shape in all {
            assert_eq!(ReturnShape::from_byte(shape.as_byte()), Some(shape));
        }
        assert_eq!(ReturnShape::from_byte(b'x'), None);
        assert_eq!(ReturnShape::from_byte(0), None);
    }

    #[test]
    fn hole_slot_code_roundtrip_and_invalid_codes() {
        let samples = [
            HoleSlot::LitA,
            HoleSlot::LitB,
            HoleSlot::LitC,
            HoleSlot::LitD,
            HoleSlot::LitE,
            HoleSlot::LitN,
            HoleSlot::LitP,
            HoleSlot::LitQ,
            HoleSlot::RtIntSlot(0),
            HoleSlot::RtIntSlot(9),
            HoleSlot::RtIntSlot(u16::MAX),
            HoleSlot::RtFloatSlot(0),
            HoleSlot::RtFloatSlot(1),
            HoleSlot::RtFloatSlot(u16::MAX),
            HoleSlot::WordK,
            HoleSlot::WordM,
            HoleSlot::WordR,
            HoleSlot::JumpCont,
            HoleSlot::JumpCont0,
            HoleSlot::JumpT,
            HoleSlot::JumpF,
            HoleSlot::JumpCallee,
            HoleSlot::JumpRt {
                ints: 10,
                floats: 2,
                ret: ReturnShape::Void,
            },
            HoleSlot::JumpRt {
                ints: 3,
                floats: 1,
                ret: ReturnShape::I32,
            },
            HoleSlot::JumpRt {
                ints: u16::MAX,
                floats: u16::MAX,
                ret: ReturnShape::U32,
            },
        ];
        for slot in samples {
            let code = encode_slot_code(slot);
            assert_ne!(code, NO_SLOT);
            assert_eq!(decode_slot_code(code), Some(slot));
        }

        // Invalid class and out-of-range payloads.
        assert_eq!(decode_slot_code(NO_SLOT), None);
        assert_eq!(decode_slot_code(0), None);
        assert_eq!(decode_slot_code(7u64 << 56), None);
        assert_eq!(decode_slot_code((1u64 << 56) | 8), None);
        assert_eq!(decode_slot_code((2u64 << 56) | 0x1_0000), None);
        assert_eq!(decode_slot_code((3u64 << 56) | 0x1_0000), None);
        assert_eq!(decode_slot_code((4u64 << 56) | 3), None);
        assert_eq!(decode_slot_code((5u64 << 56) | 5), None);
        // Class 6 with non-zero reserved bits or unknown return shape byte.
        assert_eq!(
            decode_slot_code((6u64 << 56) | (1u64 << 48) | u64::from(b'v')),
            None
        );
        assert_eq!(
            decode_slot_code((6u64 << 56) | (1u64 << 8) | u64::from(b'v')),
            None
        );
        assert_eq!(decode_slot_code((6u64 << 56) | u64::from(b'?')), None);
    }

    #[test]
    fn arg_slot_classification_matches_isa_limits() {
        assert_eq!(max_int_args(true), 5);
        assert_eq!(max_int_args(false), 7);

        for i in 0..5 {
            assert_eq!(classify_arg_slot(i, true), ArgSlot::Reg(i));
        }
        assert_eq!(classify_arg_slot(5, true), ArgSlot::Stack(0));
        assert_eq!(classify_arg_slot(9, true), ArgSlot::Stack(4));

        for i in 0..7 {
            assert_eq!(classify_arg_slot(i, false), ArgSlot::Reg(i));
        }
        assert_eq!(classify_arg_slot(7, false), ArgSlot::Stack(0));
        assert_eq!(classify_arg_slot(9, false), ArgSlot::Stack(2));
    }

    #[test]
    fn spare_word_zero_and_rt_slot_offset_checks() {
        assert!(needs_spare_word_zero(true));
        assert!(!needs_spare_word_zero(false));

        assert_eq!(rt_slot_offset(0, CARG_WORD), Some(128));
        assert_eq!(rt_slot_offset(64, DISC_WORD), Some(64 + DISC_WORD * 8));
        assert_eq!(rt_slot_offset(0, (u32::MAX / 8) + 1), None);
        assert_eq!(rt_slot_offset(u32::MAX, 1), None);
        assert_eq!(rt_slot_offset(u32::MAX - 8, 1), Some(u32::MAX));
    }
}
