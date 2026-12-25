//! Always-on post-monomorphization & Layer-A concrete type-certificate checker.
//!
//! Runs unconditionally after `monomorphize::Unfinished::finish`, after shared
//! Layer-A passes (`middle::run`), and after closure conversion in
//! `middle::native_except`.
//!
//! Enforces concrete-mode invariants on every live `Func`:
//! - Zero `Ty::Var`, `Ty::Error`, `Ty::SelfTy`, or `Ty::Param` anywhere (O(1) bitflags).
//! - Zero unresolved polymorphic nodes (`CallFn`, `FnRef`, `CallTrait`, `Error`).
//! - After closure conversion (`allow_lambdas == false`), zero `ExprKind::Lambda`.
//! - Every `CallFunc`, `FuncRef`, and `Closure` targets a valid, non-dropped `FuncIdx`
//!   with matching arity, parameter types, and return type.
//! - Every `Loop` / `Continue` obeys `tail_calls` invariants: non-empty entries matching
//!   the return type, in-bounds `entry`, and rebound arguments matching target parameters.
//! - Every integer literal fits its width (`buri_kernel::cert::int_fits_kind`), and every
//!   `Prim` / `Unary` operation obeys `buri_kernel::cert::{prim_binop_result, prim_unop_result}`.

use crate::diagnostics::invariant_with;
use buri_kernel::cert as kernel;
use buri_semantics::compiler::semantics::cert::{
    scalar_to_kernel_prim, to_kernel_binop, to_kernel_int_kind, to_kernel_prim, to_kernel_unop,
};
use buri_semantics::compiler::semantics::typed::{
    ArrayRest, Expr, ExprKind, NumberLit, PatKind, Pattern, Stmt, TemplatePart,
};
use buri_semantics::compiler::semantics::types::{FuncIdx, Prim, Ty, TyKind};

use crate::compiler::middle::monomorphize::{ConShape, Desc, Func, FuncKind, Program};

/// Validates every live function body in `program` after `stage`.
///
/// When `allow_lambdas` is `false` (after `closures::run`), any remaining
/// `ExprKind::Lambda` is rejected as a compiler invariant violation.
pub fn verify_program(program: &Program, stage: &str, allow_lambdas: bool) {
    let mut violation: Option<String> = None;

    for (slot, func) in program.funcs.entries() {
        let FuncKind::Body(body) = &func.kind else {
            continue;
        };
        if let Err(msg) = check_func(program, func, body, allow_lambdas) {
            violation = Some(format!(
                "post-monomorphization certificate failed after {stage} in `{}` ({:?}): {msg}",
                func.debug_name, slot
            ));
            break;
        }
    }

    invariant_with(violation.is_none(), || violation.unwrap_or_default());
}

#[inline]
fn ty_is_concrete(ty: Ty) -> bool {
    !ty.has_vars() && !ty.has_error() && !ty.has_params()
}

fn check_func(
    program: &Program,
    func: &Func,
    body: &Expr,
    allow_lambdas: bool,
) -> Result<(), String> {
    if !ty_is_concrete(func.ret) {
        return Err(format!("non-concrete return type {:?}", func.ret));
    }
    for (i, &param_id) in func.params.iter().enumerate() {
        if param_id.index() >= func.locals.len() {
            return Err(format!("param {i} local {:?} out of bounds", param_id));
        }
    }
    for local in func.locals.as_slice() {
        if !ty_is_concrete(local.ty) {
            return Err(format!("non-concrete local type {:?}", local.ty));
        }
    }
    if body.ty != func.ret {
        return Err(format!(
            "body type {:?} != function return type {:?}",
            body.ty, func.ret
        ));
    }
    let checker = MiddleChecker {
        program,
        func,
        allow_lambdas,
    };
    checker.check_expr(body, None)
}

struct MiddleChecker<'a> {
    program: &'a Program,
    func: &'a Func,
    allow_lambdas: bool,
}

impl<'a> MiddleChecker<'a> {
    fn func_at(&self, idx: FuncIdx) -> Result<&'a Func, String> {
        if idx.index() >= self.program.funcs.len() {
            return Err(format!("FuncIdx {:?} out of bounds", idx));
        }
        let target = self.program.funcs.get(idx);
        if matches!(target.kind, FuncKind::Dropped) {
            return Err(format!(
                "reference to dropped function `{}` ({:?})",
                target.debug_name, idx
            ));
        }
        Ok(target)
    }

    fn check_expr(&self, expr: &Expr, loop_entries: Option<usize>) -> Result<(), String> {
        if !ty_is_concrete(expr.ty) {
            return Err(format!("non-concrete expression type {:?}", expr.ty));
        }
        match &expr.kind {
            ExprKind::Int(mag, neg) => {
                if let Some(int_prim) = effective_prim(self.program, expr.ty).and_then(Prim::as_int)
                {
                    let raw = mag.get();
                    if !kernel::int_fits_kind(
                        raw as u64,
                        (raw >> 64) as u64,
                        *neg,
                        to_kernel_int_kind(int_prim),
                    ) {
                        return Err(format!("Int literal overflows {:?}", int_prim));
                    }
                }
            }
            ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Char(_) | ExprKind::Bool(_) => {}
            ExprKind::Unit => {
                if expr.ty != Ty::UNIT {
                    return Err(format!("Unit literal has type {:?}", expr.ty));
                }
            }
            ExprKind::Local(id) => {
                if id.index() >= self.func.locals.len() {
                    return Err(format!("Local {:?} out of bounds", id));
                }
                let local_ty = self.func.locals.get(*id).ty;
                if local_ty != expr.ty {
                    return Err(format!(
                        "Local {:?} type {:?} != {:?}",
                        id, local_ty, expr.ty
                    ));
                }
            }
            ExprKind::Const(_) => {}
            ExprKind::FnRef(_) | ExprKind::CallFn { .. } | ExprKind::CallTrait { .. } => {
                return Err(
                    "unresolved polymorphic FnRef/CallFn/CallTrait after monomorphization".into(),
                );
            }
            ExprKind::FuncRef(idx) => {
                let target = self.func_at(*idx)?;
                let TyKind::Fn(ptys, ret) = expr.ty.kind() else {
                    return Err(format!("FuncRef has non-function type {:?}", expr.ty));
                };
                // A zero-capture lambda lifted by `closures::run` keeps `env: true`
                // with an empty-tuple `params[0]` and becomes `FuncRef`.
                let skip = usize::from(target.env);
                if target.env {
                    let Some(&env_param) = target.params.first() else {
                        return Err(format!(
                            "FuncRef `{}` has env == true with zero params",
                            target.debug_name
                        ));
                    };
                    if target.locals.get(env_param).ty != Ty::tuple(std::iter::empty()) {
                        return Err(format!(
                            "FuncRef `{}` targets closure with non-empty env {:?}",
                            target.debug_name,
                            target.locals.get(env_param).ty
                        ));
                    }
                }
                let visible_params = target.params.get(skip..).unwrap_or(&[]);
                if ptys.len() != visible_params.len() || *ret != target.ret {
                    return Err(format!(
                        "FuncRef `{}` signature mismatch: expected ({} params) -> {:?}, got ({} params) -> {:?}",
                        target.debug_name,
                        visible_params.len(),
                        target.ret,
                        ptys.len(),
                        ret
                    ));
                }
                for (&expected, &param_id) in ptys.iter().zip(visible_params) {
                    let actual = target.locals.get(param_id).ty;
                    if actual != expected {
                        return Err(format!(
                            "FuncRef `{}` param type mismatch: {:?} != {:?}",
                            target.debug_name, actual, expected
                        ));
                    }
                }
            }
            ExprKind::CallFunc { func: idx, args } => {
                let target = self.func_at(*idx)?;
                if args.len() != target.params.len() {
                    return Err(format!(
                        "CallFunc `{}` arity mismatch: expected {}, got {}",
                        target.debug_name,
                        target.params.len(),
                        args.len()
                    ));
                }
                for (arg, &param_id) in args.iter().zip(&target.params) {
                    self.check_expr(arg, loop_entries)?;
                    let expected = target.locals.get(param_id).ty;
                    if arg.ty != expected
                        && !(is_shape_shared_derive(target)
                            && same_derive_shape(self.program, arg.ty, expected))
                    {
                        return Err(format!(
                            "CallFunc `{}` argument type {:?} != {:?}",
                            target.debug_name, arg.ty, expected
                        ));
                    }
                }
                if expr.ty != target.ret {
                    return Err(format!(
                        "CallFunc `{}` return type {:?} != {:?}",
                        target.debug_name, expr.ty, target.ret
                    ));
                }
            }
            ExprKind::CallValue { callee, args } => {
                self.check_expr(callee, loop_entries)?;
                let TyKind::Fn(ptys, ret) = callee.ty.kind() else {
                    return Err(format!(
                        "CallValue callee has non-function type {:?}",
                        callee.ty
                    ));
                };
                if ptys.len() != args.len() {
                    return Err("CallValue arity mismatch".into());
                }
                for (arg, &expected) in args.iter().zip(ptys.iter()) {
                    self.check_expr(arg, loop_entries)?;
                    if arg.ty != expected {
                        return Err(format!("CallValue arg type {:?} != {:?}", arg.ty, expected));
                    }
                }
                if *ret != expr.ty {
                    return Err(format!("CallValue return type {:?} != {:?}", ret, expr.ty));
                }
            }
            ExprKind::StructLit { fields, .. } | ExprKind::EnumLit { args: fields, .. } => {
                for field in fields {
                    self.check_expr(field, loop_entries)?;
                }
            }
            ExprKind::StructUpdate { base, updates, .. } => {
                self.check_expr(base, loop_entries)?;
                if base.ty != expr.ty {
                    return Err("StructUpdate base type mismatch".into());
                }
                for (_, val) in updates {
                    self.check_expr(val, loop_entries)?;
                }
            }
            ExprKind::Tuple(elems) => {
                let TyKind::Tuple(tys) = expr.ty.kind() else {
                    return Err(format!("Tuple has non-tuple type {:?}", expr.ty));
                };
                if elems.len() != tys.len() {
                    return Err("Tuple arity mismatch".into());
                }
                for (elem, &expected) in elems.iter().zip(tys.iter()) {
                    self.check_expr(elem, loop_entries)?;
                    if elem.ty != expected {
                        return Err(format!("Tuple elem type {:?} != {:?}", elem.ty, expected));
                    }
                }
            }
            ExprKind::Array { elem, elems } => {
                if !ty_is_concrete(*elem) || expr.ty != Ty::array(*elem) {
                    return Err("Array type mismatch".into());
                }
                for item in elems {
                    self.check_expr(item, loop_entries)?;
                    if item.ty != *elem {
                        return Err(format!("Array item type {:?} != {:?}", item.ty, elem));
                    }
                }
            }
            ExprKind::Field { base, .. } => {
                self.check_expr(base, loop_entries)?;
            }
            ExprKind::TupleIndex { base, index } => {
                self.check_expr(base, loop_entries)?;
                let TyKind::Tuple(tys) = base.ty.kind() else {
                    return Err("TupleIndex base is not a tuple".into());
                };
                let Some(&expected) = tys.get(index.index()) else {
                    return Err("TupleIndex out of bounds".into());
                };
                if expr.ty != expected {
                    return Err("TupleIndex result type mismatch".into());
                }
            }
            ExprKind::Index { base, index, elem } => {
                self.check_expr(base, loop_entries)?;
                self.check_expr(index, loop_entries)?;
                if !ty_is_concrete(*elem) || base.ty != Ty::array(*elem) {
                    return Err("Index base type mismatch".into());
                }
            }
            ExprKind::Block { stmts, tail } => {
                for stmt in stmts {
                    match stmt {
                        Stmt::Let { pattern, value, .. } => {
                            self.check_expr(value, loop_entries)?;
                            self.check_pattern(pattern, value.ty)?;
                        }
                        Stmt::Expr(e) => {
                            self.check_expr(e, loop_entries)?;
                            if e.ty != Ty::UNIT {
                                return Err("Stmt::Expr has non-unit type".into());
                            }
                        }
                    }
                }
                match tail {
                    Some(t) => {
                        self.check_expr(t, loop_entries)?;
                        if t.ty != expr.ty {
                            return Err("Block tail type mismatch".into());
                        }
                    }
                    None => {
                        if expr.ty != Ty::UNIT {
                            return Err("Block without tail has non-unit type".into());
                        }
                    }
                }
            }
            ExprKind::If { cond, then, else_ } => {
                self.check_expr(cond, loop_entries)?;
                self.check_expr(then, loop_entries)?;
                self.check_expr(else_, loop_entries)?;
                if as_prim(cond.ty) != Some(Prim::Bool) {
                    return Err("If condition is not Bool".into());
                }
                if then.ty != expr.ty || else_.ty != expr.ty {
                    return Err("If branch type mismatch".into());
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                self.check_expr(scrutinee, loop_entries)?;
                for arm in arms {
                    self.check_pattern(&arm.pattern, scrutinee.ty)?;
                    if let Some(guard) = &arm.guard {
                        self.check_expr(guard, loop_entries)?;
                        if as_prim(guard.ty) != Some(Prim::Bool) {
                            return Err("Match guard is not Bool".into());
                        }
                    }
                    self.check_expr(&arm.body, loop_entries)?;
                    if arm.body.ty != expr.ty {
                        return Err("Match arm type mismatch".into());
                    }
                }
            }
            ExprKind::Lambda {
                params,
                body,
                captures,
            } => {
                if !self.allow_lambdas {
                    return Err("ExprKind::Lambda survived closure conversion".into());
                }
                let TyKind::Fn(ptys, ret) = expr.ty.kind() else {
                    return Err("Lambda has non-function type".into());
                };
                if params.len() != ptys.len() {
                    return Err("Lambda param arity mismatch".into());
                }
                for (&p, &pty) in params.iter().zip(ptys.iter()) {
                    if p.index() >= self.func.locals.len() || self.func.locals.get(p).ty != pty {
                        return Err("Lambda param local mismatch".into());
                    }
                }
                for &c in captures {
                    if c.index() >= self.func.locals.len() {
                        return Err("Lambda capture local out of bounds".into());
                    }
                }
                // A lambda body starts its own control-flow boundary (no enclosing loop).
                self.check_expr(body, None)?;
                if body.ty != *ret {
                    return Err("Lambda body type mismatch".into());
                }
            }
            ExprKind::Closure { func: idx, env } => {
                let target = self.func_at(*idx)?;
                let TyKind::Fn(ptys, ret) = expr.ty.kind() else {
                    return Err("Closure has non-function type".into());
                };
                if *ret != target.ret {
                    return Err(format!(
                        "Closure `{}` return type mismatch: {:?} != {:?}",
                        target.debug_name, ret, target.ret
                    ));
                }
                if target.env {
                    // Packed closure: `params[0]` is a tuple of the captured types,
                    // followed by the visible function parameters.
                    if target.params.len() != ptys.len().saturating_add(1) {
                        return Err(format!(
                            "Closure `{}` signature mismatch: expected {} params, got {}",
                            target.debug_name,
                            ptys.len().saturating_add(1),
                            target.params.len()
                        ));
                    }
                    let Some(&env_param) = target.params.first() else {
                        return Err(format!(
                            "Closure `{}` has env == true with zero params",
                            target.debug_name
                        ));
                    };
                    let env_param_ty = target.locals.get(env_param).ty;
                    let TyKind::Tuple(env_tys) = env_param_ty.kind() else {
                        return Err(format!(
                            "Closure `{}` env param has non-tuple type {:?}",
                            target.debug_name, env_param_ty
                        ));
                    };
                    if env.len() != env_tys.len() {
                        return Err(format!(
                            "Closure `{}` env arity mismatch: expected {}, got {}",
                            target.debug_name,
                            env_tys.len(),
                            env.len()
                        ));
                    }
                    for (cap, &expected_cap_ty) in env.iter().zip(env_tys.iter()) {
                        self.check_expr(cap, loop_entries)?;
                        if cap.ty != expected_cap_ty {
                            return Err(format!(
                                "Closure `{}` capture type {:?} != {:?}",
                                target.debug_name, cap.ty, expected_cap_ty
                            ));
                        }
                    }
                    for (&expected, &param_id) in ptys.iter().zip(target.params.iter().skip(1)) {
                        if target.locals.get(param_id).ty != expected {
                            return Err(format!(
                                "Closure `{}` parameter type mismatch",
                                target.debug_name
                            ));
                        }
                    }
                } else {
                    // Unpacked `core/list` step closure (`known_calls::unpack`):
                    // `params[..env.len()]` are the individual captures and
                    // `params[env.len()..]` are the visible function parameters.
                    if target.params.len() != env.len().saturating_add(ptys.len()) {
                        return Err(format!(
                            "unpacked Closure `{}` signature mismatch: expected {} params, got {}",
                            target.debug_name,
                            env.len().saturating_add(ptys.len()),
                            target.params.len()
                        ));
                    }
                    for (cap, &param_id) in env.iter().zip(&target.params) {
                        self.check_expr(cap, loop_entries)?;
                        let expected_cap_ty = target.locals.get(param_id).ty;
                        if cap.ty != expected_cap_ty {
                            return Err(format!(
                                "unpacked Closure `{}` capture type {:?} != {:?}",
                                target.debug_name, cap.ty, expected_cap_ty
                            ));
                        }
                    }
                    for (&expected, &param_id) in
                        ptys.iter().zip(target.params.iter().skip(env.len()))
                    {
                        if target.locals.get(param_id).ty != expected {
                            return Err(format!(
                                "unpacked Closure `{}` parameter type mismatch",
                                target.debug_name
                            ));
                        }
                    }
                }
            }
            ExprKind::Loop { entries } => {
                if entries.is_empty() {
                    return Err("ExprKind::Loop has zero entries".into());
                }
                let count = entries.len();
                for entry in entries {
                    self.check_expr(entry, Some(count))?;
                    if entry.ty != expr.ty {
                        return Err("Loop entry type mismatch".into());
                    }
                }
            }
            ExprKind::Continue { func, entry, args } => match func {
                None => {
                    let Some(count) = loop_entries else {
                        return Err("self-Continue outside an enclosing Loop".into());
                    };
                    if *entry >= count {
                        return Err(format!(
                            "self-Continue entry {entry} out of bounds ({count})"
                        ));
                    }
                    // A single-entry self-loop rebinds every parameter; a merged
                    // mutual-tail-call group (`count > 1`) packs each member's
                    // parameters into a prefix `0..args.len()` of the shared slots.
                    let arity_ok = if count == 1 {
                        args.len() == self.func.params.len()
                    } else {
                        args.len() <= self.func.params.len()
                    };
                    if !arity_ok {
                        return Err(format!(
                            "self-Continue arity mismatch: expected {} {}, got {}",
                            if count == 1 { "==" } else { "<=" },
                            self.func.params.len(),
                            args.len()
                        ));
                    }
                    for (arg, &param_id) in args.iter().zip(&self.func.params) {
                        self.check_expr(arg, loop_entries)?;
                        let expected = self.func.locals.get(param_id).ty;
                        if arg.ty != expected {
                            return Err(format!(
                                "self-Continue argument type {:?} != {:?}",
                                arg.ty, expected
                            ));
                        }
                    }
                }
                Some(target_idx) => {
                    let target = self.func_at(*target_idx)?;
                    let Some(Expr {
                        kind: ExprKind::Loop { entries },
                        ..
                    }) = target.body()
                    else {
                        return Err(format!(
                            "cross-Continue target `{}` is not a Loop",
                            target.debug_name
                        ));
                    };
                    if *entry >= entries.len() {
                        return Err(format!(
                            "cross-Continue entry {entry} out of bounds ({}) on `{}`",
                            entries.len(),
                            target.debug_name
                        ));
                    }
                    // Each member of a merged group owns a prefix `0..args.len()`
                    // of the merged function's parameter slots (`tail_calls::shared_slots`).
                    if args.len() > target.params.len() {
                        return Err(format!(
                            "cross-Continue arity {} exceeds target params {} on `{}`",
                            args.len(),
                            target.params.len(),
                            target.debug_name
                        ));
                    }
                    for (arg, &param_id) in args.iter().zip(&target.params) {
                        self.check_expr(arg, loop_entries)?;
                        let expected = target.locals.get(param_id).ty;
                        if arg.ty != expected {
                            return Err(format!(
                                "cross-Continue argument type {:?} != {:?} on `{}`",
                                arg.ty, expected, target.debug_name
                            ));
                        }
                    }
                    if expr.ty != target.ret {
                        return Err(format!(
                            "cross-Continue return type {:?} != {:?} on `{}`",
                            expr.ty, target.ret, target.debug_name
                        ));
                    }
                }
            },
            ExprKind::And { lhs, rhs } | ExprKind::Or { lhs, rhs } => {
                self.check_expr(lhs, loop_entries)?;
                self.check_expr(rhs, loop_entries)?;
                if as_prim(lhs.ty) != Some(Prim::Bool)
                    || as_prim(rhs.ty) != Some(Prim::Bool)
                    || as_prim(expr.ty) != Some(Prim::Bool)
                {
                    return Err("And/Or requires Bool".into());
                }
            }
            ExprKind::Try { base, .. } => {
                self.check_expr(base, loop_entries)?;
            }
            ExprKind::Forall(q) => {
                if let Some(cond) = &q.cond {
                    self.check_expr(cond, loop_entries)?;
                }
                self.check_expr(&q.body, loop_entries)?;
            }
            ExprKind::Prim { op, prim, args } => {
                let [lhs, rhs] = args.as_ref();
                self.check_expr(lhs, loop_entries)?;
                self.check_expr(rhs, loop_entries)?;
                let lhs_prim = effective_prim(self.program, lhs.ty);
                let rhs_prim = effective_prim(self.program, rhs.ty);
                if lhs.ty != rhs.ty || lhs_prim != Some(*prim) || rhs_prim != Some(*prim) {
                    return Err(format!("Prim {:?} operand type mismatch at {:?}", op, prim));
                }
                let Some(expected) =
                    kernel::prim_binop_result(to_kernel_binop(*op), to_kernel_prim(*prim))
                else {
                    return Err(format!("invalid Prim {:?} at {:?}", op, prim));
                };
                if expected == kernel::PrimType::Boolean {
                    if as_prim(expr.ty) != Some(Prim::Bool) {
                        return Err("Prim comparison result is not Bool".into());
                    }
                } else {
                    if expr.ty != lhs.ty {
                        return Err("Prim result type mismatch".into());
                    }
                    let Some(actual) = effective_prim(self.program, expr.ty) else {
                        return Err("Prim result is not primitive".into());
                    };
                    if to_kernel_prim(actual) != expected {
                        return Err("Prim result type mismatch".into());
                    }
                }
            }
            ExprKind::Unary { op, prim, arg } => {
                self.check_expr(arg, loop_entries)?;
                if effective_prim(self.program, arg.ty) != Some(prim.prim()) {
                    return Err(format!("Unary {:?} operand type mismatch", op));
                }
                let Some(expected) =
                    kernel::prim_unop_result(to_kernel_unop(*op), scalar_to_kernel_prim(*prim))
                else {
                    return Err(format!("invalid Unary {:?} at {:?}", op, prim));
                };
                if expr.ty != arg.ty {
                    return Err("Unary result type mismatch".into());
                }
                let Some(actual) = effective_prim(self.program, expr.ty) else {
                    return Err("Unary result is not primitive".into());
                };
                if to_kernel_prim(actual) != expected {
                    return Err("Unary result type mismatch".into());
                }
            }
            ExprKind::Template { parts } => {
                for part in parts {
                    if let TemplatePart::Hole(h) | TemplatePart::Shown { value: h, .. } = part {
                        self.check_expr(h, loop_entries)?;
                    }
                }
            }
            ExprKind::CtxLit { bindings, .. } => {
                for (_, val) in bindings {
                    self.check_expr(val, loop_entries)?;
                }
            }
            ExprKind::CtxGet { base, .. } => {
                self.check_expr(base, loop_entries)?;
            }
            ExprKind::CtxCall { .. } => {}
            ExprKind::Intrinsic { targs, args, .. } => {
                for &ta in targs.iter() {
                    if !ty_is_concrete(ta) {
                        return Err("Intrinsic has non-concrete type arg".into());
                    }
                }
                for arg in args {
                    self.check_expr(arg, loop_entries)?;
                }
            }
            ExprKind::Error => {
                return Err("ExprKind::Error survived into monomorphized program".into());
            }
        }
        Ok(())
    }

    fn check_pattern(&self, pattern: &Pattern, expected_ty: Ty) -> Result<(), String> {
        if !ty_is_concrete(pattern.ty) {
            return Err(format!("non-concrete pattern type {:?}", pattern.ty));
        }
        if pattern.ty != expected_ty {
            return Err(format!(
                "pattern type {:?} != expected {:?}",
                pattern.ty, expected_ty
            ));
        }
        match &pattern.kind {
            PatKind::Wild
            | PatKind::Int(..)
            | PatKind::Float(_)
            | PatKind::Str(_)
            | PatKind::Char(_)
            | PatKind::Bool(_)
            | PatKind::Unit => Ok(()),
            PatKind::Number { prim, value } => {
                if let (Some(int_prim), NumberLit::Int(mag, neg)) = (prim.as_int(), value) {
                    let raw = mag.get();
                    if !kernel::int_fits_kind(
                        raw as u64,
                        (raw >> 64) as u64,
                        *neg,
                        to_kernel_int_kind(int_prim),
                    ) {
                        return Err("Number pattern overflows width".into());
                    }
                }
                Ok(())
            }
            PatKind::Bind { local, sub } => {
                if local.index() >= self.func.locals.len()
                    || self.func.locals.get(*local).ty != pattern.ty
                {
                    return Err("pattern binder local mismatch".into());
                }
                if let Some(inner) = sub {
                    self.check_pattern(inner, pattern.ty)?;
                }
                Ok(())
            }
            PatKind::Tuple(elems) => {
                let TyKind::Tuple(tys) = pattern.ty.kind() else {
                    return Err("Tuple pattern has non-tuple type".into());
                };
                if elems.len() != tys.len() {
                    return Err("Tuple pattern arity mismatch".into());
                }
                for (p, &t) in elems.iter().zip(tys.iter()) {
                    self.check_pattern(p, t)?;
                }
                Ok(())
            }
            PatKind::Struct { fields, .. } | PatKind::Variant { fields, .. } => {
                for fp in fields {
                    self.check_pattern(&fp.pattern, fp.pattern.ty)?;
                }
                Ok(())
            }
            PatKind::Array { elem, elems, rest } => {
                if !ty_is_concrete(*elem) || pattern.ty != Ty::array(*elem) {
                    return Err("Array pattern type mismatch".into());
                }
                for p in elems {
                    self.check_pattern(p, *elem)?;
                }
                if let ArrayRest::Bound(local) = rest {
                    if local.index() >= self.func.locals.len()
                        || self.func.locals.get(*local).ty != pattern.ty
                    {
                        return Err("ArrayRest::Bound local mismatch".into());
                    }
                }
                Ok(())
            }
            PatKind::Or(alts) => {
                for alt in alts {
                    self.check_pattern(alt, expected_ty)?;
                }
                Ok(())
            }
            PatKind::Error => Err("PatKind::Error survived into monomorphized program".into()),
        }
    }
}

/// Fast `Ty` → `Prim` lookup using the fixed primitive `TyConId(0..16)` table
/// (`Prim::con`), needing no `&Tables` borrow.
#[inline]
fn as_prim(ty: Ty) -> Option<Prim> {
    let TyKind::Con(con, args) = ty.kind() else {
        return None;
    };
    if !args.is_empty() {
        return None;
    }
    Prim::all().get(con.index()).copied()
}

/// Returns the primitive representation of `ty`: either `as_prim(ty)` directly,
/// or the backing unsigned word of a `derive Flags` struct (`middle::flags`).
#[inline]
fn effective_prim(program: &Program, ty: Ty) -> Option<Prim> {
    if let Some(p) = as_prim(ty) {
        return Some(p);
    }
    if let Some(&desc_idx) = program.desc_index.get(&ty) {
        if let Some(Desc::Flags { prim, .. }) = program.descriptors.get(desc_idx) {
            return Some(*prim);
        }
    }
    let TyKind::Con(con, args) = ty.kind() else {
        return None;
    };
    if !args.is_empty() {
        return None;
    }
    let Some(ConShape::Struct(fields)) = program.shapes.cons.get(con.index()) else {
        return None;
    };
    if fields.is_empty()
        || fields.len() > 64
        || !fields.iter().all(|f| as_prim(*f) == Some(Prim::Bool))
    {
        return None;
    }
    Some(match fields.len() {
        0..=8 => Prim::U8,
        9..=16 => Prim::U16,
        17..=32 => Prim::U32,
        _ => Prim::U64,
    })
}

/// Name-free structural derive functions (`Eq`, `Compare`, `Hash` and their
/// list-iteration helpers) intentionally share one body across layout-identical
/// nominal types (`derives.rs`: "Sharing").
#[inline]
fn is_shape_shared_derive(func: &Func) -> bool {
    func.symbol.starts_with("$derive$eq$")
        || func.symbol.starts_with("$derive$cmp$")
        || func.symbol.starts_with("$derive$hash$")
        || func.symbol.starts_with("$derive$eqi$")
        || func.symbol.starts_with("$derive$cmpi$")
        || func.symbol.starts_with("$derive$hashi$")
}

/// Verifies that two concrete types have identical name-free structural layout
/// according to `program.descriptors`, justifying a call to a shared derive
/// function.
fn same_derive_shape(program: &Program, left: Ty, right: Ty) -> bool {
    if left == right {
        return true;
    }
    if let (Some(&d1), Some(&d2)) = (
        program.desc_index.get(&left),
        program.desc_index.get(&right),
    ) {
        let mut seen = Vec::new();
        return same_desc_shape(&program.descriptors, d1, d2, &mut seen);
    }
    match (left.kind(), right.kind()) {
        (TyKind::Array(e1), TyKind::Array(e2)) => same_derive_shape(program, *e1, *e2),
        (TyKind::Tuple(t1), TyKind::Tuple(t2)) => {
            t1.len() == t2.len()
                && t1
                    .iter()
                    .zip(t2.iter())
                    .all(|(&a, &b)| same_derive_shape(program, a, b))
        }
        _ => false,
    }
}

fn same_desc_shape(descs: &[Desc], a: usize, b: usize, seen: &mut Vec<(usize, usize)>) -> bool {
    if a == b || seen.contains(&(a, b)) {
        return true;
    }
    seen.push((a, b));
    match (descs.get(a), descs.get(b)) {
        (Some(Desc::Prim(p1)), Some(Desc::Prim(p2))) => p1 == p2,
        (Some(Desc::Unit), Some(Desc::Unit)) => true,
        (Some(Desc::Flags { prim: p1, .. }), Some(Desc::Flags { prim: p2, .. })) => p1 == p2,
        (Some(Desc::Struct { fields: f1, .. }), Some(Desc::Struct { fields: f2, .. })) => {
            f1.len() == f2.len()
                && f1
                    .iter()
                    .zip(f2.iter())
                    .all(|(x, y)| same_desc_shape(descs, x.ty, y.ty, seen))
        }
        (Some(Desc::Enum { variants: v1, .. }), Some(Desc::Enum { variants: v2, .. })) => {
            v1.len() == v2.len()
                && v1.iter().zip(v2.iter()).all(|(x, y)| {
                    x.fields.len() == y.fields.len()
                        && x.fields
                            .iter()
                            .zip(y.fields.iter())
                            .all(|(fx, fy)| same_desc_shape(descs, fx.ty, fy.ty, seen))
                })
        }
        (Some(Desc::Array(e1)), Some(Desc::Array(e2))) => same_desc_shape(descs, *e1, *e2, seen),
        (Some(Desc::Tuple(e1)), Some(Desc::Tuple(e2))) => {
            e1.len() == e2.len()
                && e1
                    .iter()
                    .zip(e2.iter())
                    .all(|(&x, &y)| same_desc_shape(descs, x, y, seen))
        }
        (Some(Desc::Option(e1)), Some(Desc::Option(e2))) => same_desc_shape(descs, *e1, *e2, seen),
        (Some(Desc::Members { list: l1, .. }), Some(Desc::Members { list: l2, .. })) => {
            same_desc_shape(descs, *l1, *l2, seen)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compiler::middle::monomorphize::{ProgramRoots, Shapes};
    use crate::compiler::semantics::layered::Dense;
    use crate::compiler::semantics::name::Name;
    use crate::compiler::semantics::typed::{Locals, Magnitude};
    use crate::diagnostics::Span;

    fn empty_program() -> Program {
        Program {
            funcs: Dense::new(),
            roots: ProgramRoots::Tests(Vec::new()),
            descriptors: Vec::new(),
            desc_modules: Vec::new(),
            desc_index: Default::default(),
            cell_equal: Default::default(),
            shapes: std::sync::Arc::new(Shapes {
                cons: Vec::new(),
                ctxs: Vec::new(),
                effects: Default::default(),
                option: None,
                node: None,
                pointer_niche_candidates: Vec::new(),
            }),
            stylesheet: Default::default(),
            sites: Default::default(),
            inline_styles: false,
            inline_animations: false,
            themes: false,
            icons: false,
            tooltips: false,
            drawings: false,
            chunks: Vec::new(),
            hosted: Default::default(),
            instances: Default::default(),
            engine: Vec::new(),
            runtime_seeks: Vec::new(),
            verified: Default::default(),
        }
    }

    #[test]
    fn middle_cert_accepts_valid_loop_and_rejects_corrupted_programs() {
        let i64_ty = Ty::con(Prim::I64.con(), []);
        let mut locals = Locals::new();
        let p0 = locals.push(buri_semantics::compiler::semantics::typed::Local {
            name: Name::new("n"),
            ty: i64_ty,
            span: Span::NONE,
        });
        let valid_body = Expr::new(
            ExprKind::Loop {
                entries: vec![Expr::new(
                    ExprKind::Continue {
                        func: None,
                        entry: 0,
                        args: vec![Expr::new(ExprKind::Local(p0), i64_ty, Span::NONE)],
                    },
                    i64_ty,
                    Span::NONE,
                )],
            },
            i64_ty,
            Span::NONE,
        );
        let mut program = empty_program();
        let func = Func {
            symbol: "f".into(),
            debug_name: "f".into(),
            params: vec![p0],
            locals: locals.clone(),
            kind: FuncKind::Body(valid_body.clone()),
            ret: i64_ty,
            desc: None,
            env: false,
            span: Span::NONE,
        };
        let f0_idx = program.funcs.push(func);
        let f0 = program.funcs.get(f0_idx);
        assert!(check_func(&program, f0, &valid_body, false).is_ok());

        // Reject out-of-bounds Continue entry index.
        let bad_entry = Expr::new(
            ExprKind::Loop {
                entries: vec![Expr::new(
                    ExprKind::Continue {
                        func: None,
                        entry: 1,
                        args: vec![Expr::new(ExprKind::Local(p0), i64_ty, Span::NONE)],
                    },
                    i64_ty,
                    Span::NONE,
                )],
            },
            i64_ty,
            Span::NONE,
        );
        assert!(check_func(&program, f0, &bad_entry, false).is_err());

        // Reject surviving Lambda when allow_lambdas == false.
        let lambda_ty = Ty::func([i64_ty], i64_ty);
        let lambda_expr = Expr::new(
            ExprKind::Lambda {
                params: vec![p0],
                body: Box::new(Expr::new(ExprKind::Local(p0), i64_ty, Span::NONE)),
                captures: Vec::new(),
            },
            lambda_ty,
            Span::NONE,
        );
        let lambda_func = Func {
            ret: lambda_ty,
            ..f0.clone()
        };
        assert!(check_func(&program, &lambda_func, &lambda_expr, true).is_ok());
        assert!(check_func(&program, &lambda_func, &lambda_expr, false).is_err());

        // Reject Ty::ERROR surviving into monomorphized AST.
        let err_expr = Expr::new(
            ExprKind::Int(Magnitude::new(0), false),
            Ty::ERROR,
            Span::NONE,
        );
        assert!(check_func(&program, f0, &err_expr, false).is_err());
    }
}
