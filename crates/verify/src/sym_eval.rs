//! Shared symbolic evaluation and predicate reasoning primitives.
//!
//! Single source of truth for soundness-critical symbolic semantics shared
//! between [`crate::extract`] (contract/function verifier) and
//! [`crate::refinement`] (concrete-to-abstract refinement verifier):
//! - primitive comparison normalization and `Prim::Bool` `Eq`/`Ne` propagation,
//! - structural equality classification (`has_structural_equality`),
//! - pure integer arithmetic/unary/literal term translation,
//! - list `.at` bounds (`0 <= idx < len`) and `isEmpty` predicate helpers,
//! - purity and type classification helpers.

use std::collections::HashSet;

use buri_kernel::verify_core::{
    equal_allows_field_congruence, normalize_cmp_fact, struct_has_structural_eq, VerifyCmpOp,
    VerifyFactShape, VerifyPrimClass,
};
use buri_semantics::compiler::semantics::resolve::Checked;
use buri_semantics::compiler::semantics::typed::{self, PrimOp};
use buri_semantics::compiler::semantics::types::{
    FnId, Prim, Tables, TraitId, Ty, TyConId, TyDef, TyKind,
};

use crate::cert::{Fact, Term};
use crate::domain::State;

/// Map a Buri binary [`PrimOp`] to a kernel comparison operator when it is a
/// comparison (`==`, `!=`, `<`, `<=`, `>`, `>=`).
pub(crate) fn cmp_op_of_prim(op: PrimOp) -> Option<VerifyCmpOp> {
    match op {
        PrimOp::Eq => Some(VerifyCmpOp::Eq),
        PrimOp::Ne => Some(VerifyCmpOp::Ne),
        PrimOp::Lt => Some(VerifyCmpOp::Lt),
        PrimOp::Le => Some(VerifyCmpOp::Le),
        PrimOp::Gt => Some(VerifyCmpOp::Gt),
        PrimOp::Ge => Some(VerifyCmpOp::Ge),
        PrimOp::Add
        | PrimOp::Sub
        | PrimOp::Mul
        | PrimOp::Div
        | PrimOp::Rem
        | PrimOp::BitAnd
        | PrimOp::BitOr
        | PrimOp::BitXor => None,
    }
}

/// Classify a primitive type for comparison-fact soundness.
pub(crate) fn prim_class_of_prim(prim: Prim) -> VerifyPrimClass {
    match (prim.is_integer(), prim.is_float()) {
        (true, _) => VerifyPrimClass::Integer,
        (false, true) => VerifyPrimClass::Float,
        (false, false) => VerifyPrimClass::Other,
    }
}

/// Normalize a primitive comparison `(op, prim, lt, rt) == truth` into a sound
/// verifier [`Fact`], rejecting floating-point comparisons and non-integer orderings.
pub(crate) fn cmp_fact(op: PrimOp, prim: Prim, lt: Term, rt: Term, truth: bool) -> Option<Fact> {
    let cmp_op = cmp_op_of_prim(op)?;
    let prim_class = prim_class_of_prim(prim);
    let shape = normalize_cmp_fact(cmp_op, prim_class, truth)?;
    Some(match shape {
        VerifyFactShape::Eq => Fact::Eq(lt, rt),
        VerifyFactShape::Ne => Fact::Ne(lt, rt),
        VerifyFactShape::Lt => Fact::Lt(lt, rt),
        VerifyFactShape::Le => Fact::Le(lt, rt),
        VerifyFactShape::GtSwapped => Fact::Lt(rt, lt),
        VerifyFactShape::GeSwapped => Fact::Le(rt, lt),
    })
}

fn term_bool_const(t: &Term) -> Option<bool> {
    match t {
        Term::Const(0) => Some(false),
        Term::Const(1) => Some(true),
        Term::Const(_)
        | Term::Var(_)
        | Term::Add(..)
        | Term::Sub(..)
        | Term::Mul(..)
        | Term::TDiv(..)
        | Term::App(..) => None,
    }
}

/// If `fact` is a `Prim::Bool` equality or disequality against a boolean
/// constant (`0` or `1`), return the implied `(term, truth)` pair.
pub(crate) fn bool_fact_value(prim: Prim, fact: &Fact) -> Option<(Term, bool)> {
    if prim != Prim::Bool {
        return None;
    }
    let (a, b, is_eq) = match fact {
        Fact::Eq(a, b) => (a, b, true),
        Fact::Ne(a, b) => (a, b, false),
        Fact::Le(..) | Fact::Lt(..) | Fact::BoolTrue(_) | Fact::BoolFalse(_) => return None,
    };
    term_bool_const(b)
        .map(|bv| (a.clone(), bv == is_eq))
        .or_else(|| term_bool_const(a).map(|bv| (b.clone(), bv == is_eq)))
}

/// Assume that boolean term `t` has truth value `truth`, recording both the
/// boolean predicate fact (`BoolTrue`/`BoolFalse`) and its `0`/`1` equality.
pub(crate) fn assume_bool_val(state: &mut State, t: Term, truth: bool) {
    if truth {
        state.assume(Fact::BoolTrue(t.clone()));
        state.assume(Fact::Eq(t, Term::Const(1)));
    } else {
        state.assume(Fact::BoolFalse(t.clone()));
        state.assume(Fact::Eq(t, Term::Const(0)));
    }
}

/// Assume a primitive comparison `(op, prim, lt, rt) == truth` into `state`,
/// including `Prim::Bool` `Eq`/`Ne` propagation against `0`/`1`.
///
/// Returns the normalized [`Fact`] if one was produced so callers can run
/// additional domain-specific propagation on `Fact::Eq`.
pub(crate) fn assume_cmp_fact(
    state: &mut State,
    op: PrimOp,
    prim: Prim,
    lt: Term,
    rt: Term,
    truth: bool,
) -> Option<Fact> {
    let fact = cmp_fact(op, prim, lt, rt, truth)?;
    state.assume(fact.clone());
    if let Some((t, val)) = bool_fact_value(prim, &fact) {
        assume_bool_val(state, t, val);
    }
    Some(fact)
}

/// Translate a pure integer binary primitive operation into a symbolic [`Term`],
/// invoking `make_mod(lt, rt)` for `PrimOp::Rem` and returning `None` for
/// non-integer or non-arithmetic operations.
pub(crate) fn int_binop_term(
    op: PrimOp,
    prim: Prim,
    lt: Term,
    rt: Term,
    make_mod: impl FnOnce(Term, Term) -> Term,
) -> Option<Term> {
    if !prim.is_integer() {
        return None;
    }
    match op {
        PrimOp::Add => Some(Term::add(lt, rt)),
        PrimOp::Sub => Some(Term::sub(lt, rt)),
        PrimOp::Mul => Some(Term::mul(lt, rt)),
        PrimOp::Div => Some(Term::tdiv(lt, rt)),
        PrimOp::Rem => Some(make_mod(lt, rt)),
        PrimOp::Eq
        | PrimOp::Ne
        | PrimOp::Lt
        | PrimOp::Le
        | PrimOp::Gt
        | PrimOp::Ge
        | PrimOp::BitAnd
        | PrimOp::BitOr
        | PrimOp::BitXor => None,
    }
}

/// Translate a unary primitive operation into a symbolic [`Term`], returning
/// `Some(0 - at)` for integer negation and `None` otherwise.
pub(crate) fn int_unop_term(op: typed::UnaryOp, prim: Prim, at: Term) -> Option<Term> {
    if op == typed::UnaryOp::Neg && prim.is_integer() {
        Some(Term::sub(Term::Const(0), at))
    } else {
        None
    }
}

/// Convert an integer literal `(magnitude, negative)` to `i128` when it fits.
pub(crate) fn int_lit_i128(mag: u128, neg: bool) -> Option<i128> {
    if neg {
        (mag <= i128::MIN.unsigned_abs()).then_some(0i128.wrapping_sub(mag as i128))
    } else {
        i128::try_from(mag).ok()
    }
}

/// Convert an integer literal `(magnitude, negative)` into `Term::Const`, or
/// invoke `fallback` when the literal overflows `i128`.
pub(crate) fn int_lit_term(mag: u128, neg: bool, fallback: impl FnOnce() -> Term) -> Term {
    int_lit_i128(mag, neg).map_or_else(fallback, Term::Const)
}

/// Assume `val == int_lit(mag, neg)` in `state` when the literal fits in `i128`.
pub(crate) fn assume_int_lit_eq(state: &mut State, val: &Term, mag: u128, neg: bool) {
    if let Some(v) = int_lit_i128(mag, neg) {
        state.assume(Fact::Eq(val.clone(), Term::Const(v)));
    }
}

/// Assume `0 <= len` and check whether `0 <= idx < len` is provable in `state`.
pub(crate) fn prove_list_at_bounds(state: &mut State, len: Term, idx: &Term) -> bool {
    state.assume(Fact::Le(Term::Const(0), len.clone()));
    state
        .prove(&Fact::Le(Term::Const(0), idx.clone()))
        .is_some()
        && state.prove(&Fact::Lt(idx.clone(), len)).is_some()
}

/// Assume `0 <= len` and either `len == 0` (`truth`) or `0 < len` (`!truth`).
pub(crate) fn assume_is_empty(state: &mut State, len: Term, truth: bool) {
    state.assume(Fact::Le(Term::Const(0), len.clone()));
    let fact = if truth {
        Fact::Eq(len, Term::Const(0))
    } else {
        Fact::Lt(Term::Const(0), len)
    };
    state.assume(fact);
}

/// Substitute type parameters `TyKind::Param(idx)` in `ty` with `targs[idx]`.
pub(crate) fn subst_ty_params(ty: Ty, targs: &[Ty]) -> Ty {
    match ty.kind() {
        TyKind::Param(idx) => targs.get(*idx as usize).copied().unwrap_or(ty),
        TyKind::Array(elem) => Ty::array(subst_ty_params(*elem, targs)),
        TyKind::Tuple(elems) => Ty::tuple(elems.iter().map(|e| subst_ty_params(*e, targs))),
        TyKind::Con(con, args) => Ty::con(*con, args.iter().map(|a| subst_ty_params(*a, targs))),
        TyKind::Var(_)
        | TyKind::Fn(..)
        | TyKind::Unit
        | TyKind::Ctx(..)
        | TyKind::SelfTy
        | TyKind::Error => ty,
    }
}

/// Returns `true` iff `==` on `ty` is guaranteed to coincide with structural
/// identity (enabling EUF field congruence). Types with a custom (non-derived)
/// `impl Equal`, floating-point types, or unresolved generic parameters return
/// `false`.
pub(crate) fn has_structural_equality(checked: &Checked, ty: Ty) -> bool {
    fn go(checked: &Checked, ty: Ty, seen: &mut HashSet<Ty>) -> bool {
        match ty.kind() {
            TyKind::Unit => true,
            TyKind::Array(elem) => go(checked, *elem, seen),
            TyKind::Tuple(elems) => elems.iter().all(|e| go(checked, *e, seen)),
            TyKind::Con(con, args) => match &checked.tables.tycon(*con).def {
                TyDef::Prim(p) => {
                    equal_allows_field_congruence(matches!(p, Prim::F32 | Prim::F64), false, true)
                }
                TyDef::Struct { fields, .. } => {
                    let is_derived = checked
                        .tables
                        .impls
                        .get(&(TraitId::EQUAL, *con))
                        .is_some_and(|i| i.is_derived());
                    if !is_derived {
                        return struct_has_structural_eq(false, false, false);
                    }
                    if !seen.insert(ty) {
                        return true;
                    }
                    let any_ghost = fields.iter().any(|f| f.ghost);
                    let all_fields_structural = fields
                        .iter()
                        .all(|f| go(checked, subst_ty_params(f.ty, args), seen));
                    struct_has_structural_eq(is_derived, any_ghost, all_fields_structural)
                }
                TyDef::Enum { variants } => {
                    let is_derived = checked
                        .tables
                        .impls
                        .get(&(TraitId::EQUAL, *con))
                        .is_some_and(|i| i.is_derived());
                    if !is_derived {
                        return equal_allows_field_congruence(false, true, false);
                    }
                    if !seen.insert(ty) {
                        return true;
                    }
                    let all_fields_structural = variants.as_slice().iter().all(|v| {
                        v.fields
                            .iter()
                            .all(|f| go(checked, subst_ty_params(f.ty, args), seen))
                    });
                    equal_allows_field_congruence(false, false, all_fields_structural)
                }
            },
            TyKind::Var(_)
            | TyKind::Param(_)
            | TyKind::Fn(..)
            | TyKind::Ctx(..)
            | TyKind::SelfTy
            | TyKind::Error => false,
        }
    }
    go(checked, ty, &mut HashSet::new())
}

/// Return the [`TyConId`] when `ty` is a struct type.
pub(crate) fn struct_con_of(checked: &Checked, ty: &Ty) -> Option<TyConId> {
    match ty.kind() {
        TyKind::Con(con, _) if matches!(checked.tables.tycon(*con).def, TyDef::Struct { .. }) => {
            Some(*con)
        }
        TyKind::Var(_)
        | TyKind::Param(_)
        | TyKind::Con(..)
        | TyKind::Array(_)
        | TyKind::Tuple(_)
        | TyKind::Fn(..)
        | TyKind::Unit
        | TyKind::Ctx(..)
        | TyKind::SelfTy
        | TyKind::Error => None,
    }
}

/// True when `ty` is a list (`[T]`) or string (`Str`), whose length is non-negative.
pub(crate) fn is_list_or_str(checked: &Checked, ty: &Ty) -> bool {
    matches!(ty.kind(), TyKind::Array(_))
        || matches!(ty.kind(), TyKind::Con(c, _) if matches!(checked.tables.tycon(*c).def, TyDef::Prim(Prim::Str)))
}

/// Map an arithmetic trait (`Add`, `Subtract`, `Multiply`, `Divide`, `Remainder`)
/// to its corresponding [`PrimOp`].
pub(crate) fn trait_arith_op(trait_id: TraitId) -> Option<PrimOp> {
    match trait_id {
        TraitId::ADD => Some(PrimOp::Add),
        TraitId::SUBTRACT => Some(PrimOp::Sub),
        TraitId::MULTIPLY => Some(PrimOp::Mul),
        TraitId::DIVIDE => Some(PrimOp::Div),
        TraitId::REMAINDER => Some(PrimOp::Rem),
        _ => None,
    }
}

/// Return the integer [`Prim`] when `ty` is a primitive integer type.
pub(crate) fn int_prim_of(checked: &Checked, ty: &Ty) -> Option<Prim> {
    match ty.kind() {
        TyKind::Con(con, _) => match checked.tables.tycon(*con).def {
            TyDef::Prim(p) if p.is_integer() => Some(p),
            TyDef::Prim(_) | TyDef::Struct { .. } | TyDef::Enum { .. } => None,
        },
        TyKind::Var(_)
        | TyKind::Param(_)
        | TyKind::Array(_)
        | TyKind::Tuple(_)
        | TyKind::Fn(..)
        | TyKind::Unit
        | TyKind::Ctx(..)
        | TyKind::SelfTy
        | TyKind::Error => None,
    }
}

/// Return the inclusive `(min, max)` representable `i128` range for an integer
/// primitive type, or `None` for non-integer primitives and `U128` (whose
/// upper bound exceeds `i128::MAX`).
pub(crate) fn int_prim_range(p: Prim) -> Option<(i128, i128)> {
    use buri_kernel::verify_core::{self, VerifyIntKind};
    let kind = match p {
        Prim::I8 => VerifyIntKind::I8,
        Prim::I16 => VerifyIntKind::I16,
        Prim::I32 => VerifyIntKind::I32,
        Prim::I64 => VerifyIntKind::I64,
        Prim::I128 => VerifyIntKind::I128,
        Prim::U8 => VerifyIntKind::U8,
        Prim::U16 => VerifyIntKind::U16,
        Prim::U32 => VerifyIntKind::U32,
        Prim::U64 => VerifyIntKind::U64,
        Prim::Bool
        | Prim::U128
        | Prim::F32
        | Prim::F64
        | Prim::Char
        | Prim::Str
        | Prim::Template => return None,
    };
    Some(verify_core::int_prim_range(kind))
}

/// True when `ty` (or any transitively referenced struct/enum field) contains
/// any first-class function / closure type `TyKind::Fn`.
pub(crate) fn ty_contains_fn(tables: &Tables, ty: Ty) -> bool {
    let mut seen = HashSet::new();
    ty_contains_fn_inner(tables, ty, &mut seen)
}

fn ty_contains_fn_inner(tables: &Tables, ty: Ty, seen: &mut HashSet<TyConId>) -> bool {
    match ty.kind() {
        TyKind::Fn(..) => true,
        TyKind::Array(elem) => ty_contains_fn_inner(tables, *elem, seen),
        TyKind::Tuple(elems) => elems.iter().any(|e| ty_contains_fn_inner(tables, *e, seen)),
        TyKind::Con(con, args) => {
            if args.iter().any(|a| ty_contains_fn_inner(tables, *a, seen)) {
                return true;
            }
            if !seen.insert(*con) {
                return false;
            }
            match &tables.tycon(*con).def {
                TyDef::Prim(_) => false,
                TyDef::Struct { fields, .. } => fields
                    .iter()
                    .any(|f| ty_contains_fn_inner(tables, f.ty, seen)),
                TyDef::Enum { variants } => variants.iter().any(|v| {
                    v.fields
                        .iter()
                        .any(|f| ty_contains_fn_inner(tables, f.ty, seen))
                }),
            }
        }
        TyKind::Var(_)
        | TyKind::Param(_)
        | TyKind::Unit
        | TyKind::Ctx(..)
        | TyKind::SelfTy
        | TyKind::Error => false,
    }
}
/// True when calling `fid` is observationally pure (no non-`Allocator`
/// effect bounds, no concrete effect-carrying parameters, and no closure
/// parameters), so two calls with identical pure arguments produce identical values.
pub(crate) fn is_pure_or_alloc_only(checked: &Checked, fid: FnId) -> bool {
    let info = checked.tables.fn_info(fid);
    let tables = &checked.tables;
    !info.generics.iter().any(|g| {
        g.bounds
            .iter()
            .any(|t| *t != TraitId::ALLOCATOR && tables.trait_(*t).is_effect)
    }) && !info
        .params
        .iter()
        .any(|p| tables.is_effect_carrying(&p.ty, &[]) | ty_contains_fn(tables, p.ty))
}
