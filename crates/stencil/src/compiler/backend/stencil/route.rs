//! What this backend emits for each intrinsic key, decided once per program.
//!
//! `middle::lower` gives every key it writes an id ([`ir::IntrinsicId`] for an
//! `Inst::CallIntrinsic`, [`ir::RuntimeId`] for a `Body::Runtime`). This file
//! reads each key once and answers the sequence `emit.rs` writes for it, so a
//! key with no sequence is refused before emission starts, and emission reads
//! its route by id and never meets a key it has no answer for.

use super::emit::bound_pattern;
use super::runtime::{self, Entry};
use crate::compiler::backend::intrinsic_keys::{
    bits_op, char_of, conversion_target, derive_key, number_key, Leaf, Num,
};
use crate::compiler::middle::ir;
use crate::compiler::semantics::layered::Dense;
use crate::compiler::semantics::types::{IntPrim, Prim, Scalar};

/// Every key a lowered program names, resolved.
pub struct Routes<'p> {
    pub(crate) calls: Dense<ir::IntrinsicId, Call>,
    pub(crate) bodies: Dense<ir::RuntimeId, Body<'p>>,
}

impl<'p> Routes<'p> {
    /// Every key `lowered` names, resolved, or every key this backend has no
    /// sequence for.
    pub fn of(lowered: &'p ir::Program) -> Result<Routes<'p>, Vec<String>> {
        let (calls, bodies) = crate::compiler::backend::resolve_program(lowered, call, body)?;
        Ok(Routes { calls, bodies })
    }
}

/// What an `Inst::CallIntrinsic` is emitted as. `middle` writes these keys
/// itself: a template's `str.concat`, a derived leaf, a failed assertion's
/// shown report, and keys with a runtime row.
#[derive(Clone, Copy)]
pub(crate) enum Call {
    FailExpectedShown,
    ReportShown,
    /// `str.concat`, or `str.concatRoom` where the flag is set: a template's
    /// first join, whose arguments past the two `Str`s are the parts still to
    /// come.
    Concat(bool),
    Derive(Leaf, Prim),
    Row(&'static Entry),
}

/// What a `Body::Runtime` function's generated body is.
#[derive(Clone, Copy)]
pub(crate) enum Body<'p> {
    CopyOut,
    FailExpected,
    FailWith,
    /// `number.<T>.<op>`, open-coded.
    Number(Num, Number),
    /// One call to the runtime archive.
    Row(&'static Entry),
    StrLength,
    Alloc,
    Allocate,
    ListLength,
    StrFormat,
    ListEmpty,
    /// `math.squareRoot` and `math.absoluteFloat`, open-coded with hardware FP instructions.
    MathUnary(MathUnary),
    /// The `Equal`/`Ordered`/`Hash`/`Show` leaves at `Bool` and `Char`,
    /// `Char::toU32` and `Str`'s `show`.
    PrimTrait(Prim, PrimOp),
    /// `core/bits`: the stencil's stem, the operand's width, and whether it
    /// takes a shift count.
    Bits {
        stem: &'p str,
        width: u32,
        counted: bool,
    },
    /// As [`Call::Concat`].
    Concat(bool),
}

/// One hardware-backed `core/math` unary `Float -> Float` intrinsic.
#[derive(Clone, Copy)]
pub(crate) enum MathUnary {
    Sqrt,
    Abs,
}

impl MathUnary {
    /// The stencil family stem (`sqrt/f64/...` or `abs/f64/...`).
    pub(crate) fn stem(self) -> &'static str {
        match self {
            MathUnary::Sqrt => "sqrt",
            MathUnary::Abs => "abs",
        }
    }
}

/// One `number.<T>.<op>` operation.
#[derive(Clone, Copy)]
pub(crate) enum Number {
    Show,
    /// `minValue` or `maxValue`: the bound's bit pattern.
    Bound(u128),
    Convert(Scalar),
    Hash,
    Checked(Overflow),
    Saturating(IntPrim, Overflow),
    /// `wrapping<Op>`, by the binary operator's stencil.
    Wrapping(&'static str),
    /// `abs` when true, `signum` when false.
    AbsSignum(bool),
    Compare,
    /// A binary operator, by its stencil's name.
    Bin(&'static str),
    Negate,
}

/// The operation a `checked<Op>` or `saturating<Op>` guards.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Overflow {
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
    Negate,
    Power,
}

impl Overflow {
    fn of(op: &str) -> Option<Overflow> {
        Some(match op {
            "Add" => Overflow::Add,
            "Subtract" => Overflow::Subtract,
            "Multiply" => Overflow::Multiply,
            "Divide" => Overflow::Divide,
            "Remainder" => Overflow::Remainder,
            "Negate" => Overflow::Negate,
            "Power" => Overflow::Power,
            _ => return None,
        })
    }

    /// The `chk/<op>` stencil that answers it: the result and whether it
    /// overflowed.
    pub(crate) fn stencil(self) -> &'static str {
        match self {
            Overflow::Add => "add",
            Overflow::Subtract => "sub",
            Overflow::Multiply => "mul",
            Overflow::Divide => "div",
            Overflow::Remainder => "rem",
            Overflow::Negate => "neg",
            Overflow::Power => "pow",
        }
    }
}

/// One [`Body::PrimTrait`] operation.
#[derive(Clone, Copy)]
pub(crate) enum PrimOp {
    Show,
    Equal,
    Compare,
    Hash,
    /// `Char::toU32` and a `charOf`: the value as it is, because a `Char`
    /// **is** a `U32`.
    Same,
}

fn call(key: &str) -> Option<Call> {
    Some(match key {
        "testing_assert.failExpectedShown" => Call::FailExpectedShown,
        "testing_assert.reportShown" => Call::ReportShown,
        "str.concat" => Call::Concat(false),
        "str.concatRoom" => Call::Concat(true),
        _ => match derive_key(key) {
            Some((leaf, prim)) => Call::Derive(leaf, prim),
            None => Call::Row(runtime::entry(key)?),
        },
    })
}

fn body(key: &str) -> Option<Body<'_>> {
    let fixed = match key {
        "alloc.copyOut" => Some(Body::CopyOut),
        "testing_assert.failExpected" => Some(Body::FailExpected),
        "testing_assert.failWith" => Some(Body::FailWith),
        "math.squareRoot" => Some(Body::MathUnary(MathUnary::Sqrt)),
        "math.absoluteFloat" => Some(Body::MathUnary(MathUnary::Abs)),
        _ => None,
    };
    let numeric = || {
        let (num, op) = number_key(key)?;
        Some(Body::Number(num, number(num, op)?))
    };
    fixed
        .or_else(numeric)
        .or_else(|| runtime::entry(key).map(Body::Row))
        .or_else(|| open_coded(key))
}

/// A `number.<T>.<op>` operation.
///
/// A binary operator is named by its stencil, which is named after the **C
/// operator** it wraps — `bin/sub/i64/ff/f` is `a - b` — where `core/number`
/// names its methods after the word.
fn number(num: Num, op: &str) -> Option<Number> {
    Some(match op {
        "show" => Number::Show,
        "minValue" => Number::Bound(bound_pattern(num, true)),
        "maxValue" => Number::Bound(bound_pattern(num, false)),
        "toChar" => Number::Convert(Scalar::Char),
        "hash" => Number::Hash,
        "abs" => Number::AbsSignum(true),
        "signum" => Number::AbsSignum(false),
        "compare" => Number::Compare,
        // At an integer, the checked `addv`, `subv` and `mulv`, as for `+`.
        "add" if num.prim().is_integer() => Number::Bin("addv"),
        "subtract" if num.prim().is_integer() => Number::Bin("subv"),
        "multiply" if num.prim().is_integer() => Number::Bin("mulv"),
        "add" => Number::Bin("add"),
        "subtract" => Number::Bin("sub"),
        "multiply" => Number::Bin("mul"),
        "divide" => Number::Bin("div"),
        "remainder" => Number::Bin("rem"),
        "equal" => Number::Bin("eq"),
        "negate" => Number::Negate,
        _ => return prefixed(num.prim(), op),
    })
}

/// The `number.<T>.<op>` operations named by a prefix: a conversion by its
/// target (`toU8`, `wrapToI32`), and `checked`, `saturating` and `wrapping` by
/// the operation they guard. `Saturating` is declared on the integers only.
fn prefixed(prim: Prim, op: &str) -> Option<Number> {
    conversion_target(op)
        .map(|n| Number::Convert(n.scalar()))
        .or_else(|| {
            op.strip_prefix("checked")
                .and_then(Overflow::of)
                .map(Number::Checked)
        })
        .or_else(|| {
            Some(Number::Saturating(
                prim.as_int()?,
                Overflow::of(op.strip_prefix("saturating")?)?,
            ))
        })
        .or_else(|| {
            op.strip_prefix("wrapping")
                .and_then(wrapping)
                .map(Number::Wrapping)
        })
}

/// The `bin/<op>` stencil that answers `wrapping<Op>`: the machine operation
/// at the operand's own width.
fn wrapping(op: &str) -> Option<&'static str> {
    Some(match op {
        "Add" => "add",
        "Subtract" => "sub",
        "Multiply" => "mul",
        _ => return None,
    })
}

/// The keys this backend writes as instructions rather than as a call.
fn open_coded(key: &str) -> Option<Body<'_>> {
    Some(match key {
        "str.length" => Body::StrLength,
        "host_testing.alloc" => Body::Alloc,
        "host_testing.TestAllocator.allocate" => Body::Allocate,
        "list.length" => Body::ListLength,
        "str.format" => Body::StrFormat,
        "list.empty" => Body::ListEmpty,
        "str.concat" => Body::Concat(false),
        "str.concatRoom" => Body::Concat(true),
        _ if char_of(key) => Body::PrimTrait(Prim::Char, PrimOp::Same),
        _ => return prim_trait(key).or_else(|| bits(key)),
    })
}

fn prim_trait(key: &str) -> Option<Body<'static>> {
    let (prim, op) = match key.split_once('.')? {
        ("bool", op) => (Prim::Bool, op),
        ("character", op) => (Prim::Char, op),
        ("str", op) => (Prim::Str, op),
        _ => return None,
    };
    let op = match op {
        "show" => PrimOp::Show,
        "equal" => PrimOp::Equal,
        "compare" => PrimOp::Compare,
        "hash" => PrimOp::Hash,
        "toU32" => PrimOp::Same,
        _ => return None,
    };
    Some(Body::PrimTrait(prim, op))
}

/// `core/bits`. The operand's width comes from the key's suffix; the bare
/// names are `Int`, which is sixty-four bits. The stencil is named after the
/// machine's shift, `core/bits` after the word.
fn bits(key: &str) -> Option<Body<'_>> {
    let op = key.strip_prefix("bits.").filter(|_| bits_op(key))?;
    let width = match op {
        _ if op.ends_with("U8") => 8,
        _ if op.ends_with("U32") => 32,
        _ => 64,
    };
    let stem = op
        .trim_end_matches(|c: char| c.is_ascii_digit())
        .trim_end_matches('U');
    let (stem, counted) = match stem {
        "shiftLeft" => ("shl", true),
        "shiftRightArithmetic" => ("sar", true),
        "shiftRight" => ("shr", true),
        // Three counts and the byte reversal, none of which takes a shift
        // count and so none of which needs the range check.
        "popCount" | "leadingZeros" | "trailingZeros" | "byteSwap" => (stem, false),
        other => (other, true),
    };
    Some(Body::Bits {
        stem,
        width,
        counted,
    })
}
