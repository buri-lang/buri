//! Pure, width-exact constant integer evaluation extracted to Lean 4 via Hax
//! and called directly by `crates/semantics/src/compiler/semantics/consteval.rs`.
//!
//! Every operation validates both inputs and the result against the exact
//! signed/unsigned bounds of the target `IntKind`, returning `None` whenever a
//! runtime evaluation would overflow or divide by zero (leaving the runtime
//! abort per SPEC 6.2) and masking unsigned bitwise negation to the target width.

use crate::cert::IntKind;

/// Binary integer operations modeled by the constant folder.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub enum IntBinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    BitAnd,
    BitOr,
    BitXor,
}

/// Unary integer operations modeled by the constant folder.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub enum IntUnOp {
    Neg,
    BitNot,
}

/// Integer comparison operations modeled by the constant folder.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub enum IntCmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// Whether `kind` is a signed integer type.
pub fn int_kind_is_signed(kind: IntKind) -> bool {
    match kind {
        IntKind::I8 | IntKind::I16 | IntKind::I32 | IntKind::I64 | IntKind::I128 => true,
        IntKind::U8 | IntKind::U16 | IntKind::U32 | IntKind::U64 | IntKind::U128 => false,
    }
}

/// Minimum representable value of `kind` as an `i128`.
pub fn int_kind_min(kind: IntKind) -> i128 {
    match kind {
        IntKind::I8 => -128,
        IntKind::I16 => -32_768,
        IntKind::I32 => -2_147_483_648,
        IntKind::I64 => -9_223_372_036_854_775_808,
        IntKind::I128 => i128::MIN,
        IntKind::U8 | IntKind::U16 | IntKind::U32 | IntKind::U64 | IntKind::U128 => 0,
    }
}

/// Maximum representable value of `kind` that fits inside `i128` (`i128::MAX`
/// for `U128`, since `consteval::Value::Int` stores an `i128`).
pub fn int_kind_max_i128(kind: IntKind) -> i128 {
    match kind {
        IntKind::I8 => 127,
        IntKind::I16 => 32_767,
        IntKind::I32 => 2_147_483_647,
        IntKind::I64 => 9_223_372_036_854_775_807,
        IntKind::I128 => i128::MAX,
        IntKind::U8 => 255,
        IntKind::U16 => 65_535,
        IntKind::U32 => 4_294_967_295,
        IntKind::U64 => 18_446_744_073_709_551_615,
        IntKind::U128 => i128::MAX,
    }
}

/// Whether `value` lies within the representable `i128`-backed range of `kind`.
pub fn int_fits_i128(kind: IntKind, value: i128) -> bool {
    (value >= int_kind_min(kind)) & (value <= int_kind_max_i128(kind))
}

/// Evaluates an integer binary operation at exact width `kind`.
///
/// Returns `None` if either operand is outside `kind`'s `i128`-backed range,
/// if division/remainder is by zero, if signed `MIN / -1` or `MIN % -1` would
/// overflow, or if the result overflows `kind`.
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on width-overflow guards"
)]
pub fn eval_int_binop(op: IntBinOp, kind: IntKind, lhs: i128, rhs: i128) -> Option<i128> {
    match int_fits_i128(kind, lhs) & int_fits_i128(kind, rhs) {
        false => return None,
        true => {}
    }
    let raw = match op {
        IntBinOp::Add => lhs.checked_add(rhs)?,
        IntBinOp::Sub => lhs.checked_sub(rhs)?,
        IntBinOp::Mul => lhs.checked_mul(rhs)?,
        IntBinOp::Div => {
            match (rhs == 0)
                | (int_kind_is_signed(kind) & (lhs == int_kind_min(kind)) & (rhs == -1))
            {
                true => return None,
                false => lhs.checked_div(rhs)?,
            }
        }
        IntBinOp::Rem => {
            match (rhs == 0)
                | (int_kind_is_signed(kind) & (lhs == int_kind_min(kind)) & (rhs == -1))
            {
                true => return None,
                false => lhs.checked_rem(rhs)?,
            }
        }
        IntBinOp::BitAnd => lhs & rhs,
        IntBinOp::BitOr => lhs | rhs,
        IntBinOp::BitXor => lhs ^ rhs,
    };
    match int_fits_i128(kind, raw) {
        true => Some(raw),
        false => None,
    }
}

/// Evaluates an integer unary operation (`Neg` or `BitNot`) at exact width `kind`.
///
/// - `Neg` is rejected on unsigned types and on signed `MIN` (`-MIN` overflows).
/// - `BitNot` on signed types returns exact two's-complement `!arg`.
/// - `BitNot` on unsigned types `U8..U64` masks `!arg` to the exact width;
///   for `U128` returns `None` because `!0u128` exceeds `i128::MAX`.
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on width-overflow guards"
)]
pub fn eval_int_unop(op: IntUnOp, kind: IntKind, arg: i128) -> Option<i128> {
    match int_fits_i128(kind, arg) {
        false => return None,
        true => {}
    }
    match op {
        IntUnOp::Neg => match (!int_kind_is_signed(kind)) | (arg == int_kind_min(kind)) {
            true => None,
            false => {
                let negated = 0i128.checked_sub(arg)?;
                match int_fits_i128(kind, negated) {
                    true => Some(negated),
                    false => None,
                }
            }
        },
        IntUnOp::BitNot => match kind {
            IntKind::I8 | IntKind::I16 | IntKind::I32 | IntKind::I64 | IntKind::I128 => Some(!arg),
            IntKind::U8 => Some((!arg) & 0xff),
            IntKind::U16 => Some((!arg) & 0xffff),
            IntKind::U32 => Some((!arg) & 0xffff_ffff),
            IntKind::U64 => Some((!arg) & 0xffff_ffff_ffff_ffff),
            IntKind::U128 => None,
        },
    }
}

/// Evaluates an integer comparison operation.
pub fn eval_int_cmp(op: IntCmpOp, lhs: i128, rhs: i128) -> bool {
    match op {
        IntCmpOp::Eq => lhs == rhs,
        IntCmpOp::Ne => lhs != rhs,
        IntCmpOp::Lt => lhs < rhs,
        IntCmpOp::Le => lhs <= rhs,
        IntCmpOp::Gt => lhs > rhs,
        IntCmpOp::Ge => lhs >= rhs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_width_overflows_are_rejected_not_folded() {
        assert_eq!(eval_int_binop(IntBinOp::Add, IntKind::U8, 200, 100), None);
        assert_eq!(eval_int_binop(IntBinOp::Sub, IntKind::U8, 10, 20), None);
        assert_eq!(eval_int_binop(IntBinOp::Div, IntKind::I8, -128, -1), None);
        assert_eq!(eval_int_binop(IntBinOp::Rem, IntKind::I8, -128, -1), None);
        assert_eq!(eval_int_unop(IntUnOp::Neg, IntKind::I8, -128), None);
        assert_eq!(eval_int_unop(IntUnOp::Neg, IntKind::U8, 1), None);
    }

    #[test]
    fn unsigned_bitnot_masks_to_width() {
        assert_eq!(eval_int_unop(IntUnOp::BitNot, IntKind::U8, 0), Some(255));
        assert_eq!(
            eval_int_unop(IntUnOp::BitNot, IntKind::U8, 0x0f),
            Some(0xf0)
        );
        assert_eq!(
            eval_int_unop(IntUnOp::BitNot, IntKind::U16, 0),
            Some(65_535)
        );
        assert_eq!(eval_int_unop(IntUnOp::BitNot, IntKind::I8, 0), Some(-1));
        assert_eq!(eval_int_unop(IntUnOp::BitNot, IntKind::I8, -128), Some(127));
    }
}
