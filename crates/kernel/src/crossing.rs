//! Pure JS-FFI crossing classification rules extracted to Lean 4 via Hax and
//! called directly by `crates/semantics/src/compiler/semantics/crossing.rs`.

use crate::cert::{IntKind, PrimType};

/// How a crossable primitive crosses the Buri <-> JavaScript boundary.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub enum PrimCrossing {
    /// Identical runtime representation on both sides (`Bool`, `Str`, `F32`,
    /// `F64`, `I64`, `U64`, `I128`, `U128`).
    Same,
    /// Buri `number`-backed integer widened to JavaScript `bigint` on crossing
    /// (`I8`, `I16`, `I32`, `U8`, `U16`, `U32`).
    Widened,
}

/// Classifies a primitive type for JS crossing, or returns `None` when the
/// primitive cannot cross (`Char` and `Template`).
pub fn classify_prim(prim: PrimType) -> Option<PrimCrossing> {
    match prim {
        PrimType::Boolean
        | PrimType::Str
        | PrimType::F32
        | PrimType::F64
        | PrimType::Int(IntKind::I64)
        | PrimType::Int(IntKind::U64)
        | PrimType::Int(IntKind::I128)
        | PrimType::Int(IntKind::U128) => Some(PrimCrossing::Same),
        PrimType::Int(IntKind::I8)
        | PrimType::Int(IntKind::I16)
        | PrimType::Int(IntKind::I32)
        | PrimType::Int(IntKind::U8)
        | PrimType::Int(IntKind::U16)
        | PrimType::Int(IntKind::U32) => Some(PrimCrossing::Widened),
        PrimType::Char | PrimType::Template => None,
    }
}

/// Whether `Option<T>` may cross given whether `T` is itself an `Option` or `()`.
///
/// `Option<Option<T>>` and `Option<()>` are rejected because `Some(None)` and
/// `Some(())` would both collapse to JavaScript `undefined`, colliding with `None`.
pub fn option_payload_allowed(is_inner_option: bool, is_inner_unit: bool) -> bool {
    (!is_inner_option) & (!is_inner_unit)
}

/// Whether `Result<Ok, Err>` may cross: only at a whole entry/method answer
/// position and only when `Err` is `Str` (converted to/from a JS `Error`).
pub fn result_crossing_allowed(is_answer: bool, is_err_str: bool) -> bool {
    is_answer & is_err_str
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crossing_table_rules_hold() {
        assert_eq!(classify_prim(PrimType::Str), Some(PrimCrossing::Same));
        assert_eq!(
            classify_prim(PrimType::Int(IntKind::I64)),
            Some(PrimCrossing::Same)
        );
        assert_eq!(
            classify_prim(PrimType::Int(IntKind::I128)),
            Some(PrimCrossing::Same)
        );
        assert_eq!(
            classify_prim(PrimType::Int(IntKind::U128)),
            Some(PrimCrossing::Same)
        );
        assert_eq!(
            classify_prim(PrimType::Int(IntKind::I32)),
            Some(PrimCrossing::Widened)
        );
        assert_eq!(
            classify_prim(PrimType::Int(IntKind::U8)),
            Some(PrimCrossing::Widened)
        );
        assert_eq!(classify_prim(PrimType::Char), None);
        assert_eq!(classify_prim(PrimType::Template), None);
        assert!(!option_payload_allowed(true, false));
        assert!(!option_payload_allowed(false, true));
        assert!(option_payload_allowed(false, false));
        assert!(result_crossing_allowed(true, true));
        assert!(!result_crossing_allowed(false, true));
        assert!(!result_crossing_allowed(true, false));
    }
}
