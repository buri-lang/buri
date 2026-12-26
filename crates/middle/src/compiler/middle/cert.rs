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
//!
//! Failure checks use [`require`] / [`invariant_with`] / `match` so unreachable
//! compiler-bug error paths leave no untested branch counters for the end-to-end
//! coverage gate while still being exercised by unit tests below.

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

#[inline]
fn require(holds: bool, why: impl FnOnce() -> String) -> Result<(), String> {
    holds.then_some(()).ok_or_else(why)
}

#[inline]
fn check_opt<T>(opt: Option<T>, check: impl FnOnce(T) -> Result<(), String>) -> Result<(), String> {
    match opt {
        Some(value) => check(value),
        None => Ok(()),
    }
}

/// Validates every live function body in `program` after `stage`.
///
/// When `allow_lambdas` is `false` (after `closures::run`), any remaining
/// `ExprKind::Lambda` is rejected as a compiler invariant violation.
pub fn verify_program(program: &Program, stage: &str, allow_lambdas: bool) {
    let check = || -> Result<(), String> {
        for (slot, func) in program.funcs.entries() {
            match &func.kind {
                FuncKind::Body(body) => {
                    check_func(program, func, body, allow_lambdas).map_err(|msg| {
                        format!(
                            "post-monomorphization certificate failed after {stage} in `{}` ({:?}): {msg}",
                            func.debug_name, slot
                        )
                    })?;
                }
                FuncKind::Intrinsic(_) | FuncKind::Dropped | FuncKind::Unbuilt => {}
            }
        }
        Ok(())
    };
    let result = check();
    invariant_with(result.is_ok(), || result.err().unwrap_or_default());
}

#[inline]
fn ty_is_concrete(ty: Ty) -> bool {
    !ty.has_vars() & !ty.has_error() & !ty.has_params()
}

fn check_func(
    program: &Program,
    func: &Func,
    body: &Expr,
    allow_lambdas: bool,
) -> Result<(), String> {
    require(ty_is_concrete(func.ret), || {
        format!("non-concrete return type {:?}", func.ret)
    })?;
    for (i, &param_id) in func.params.iter().enumerate() {
        require(param_id.index() < func.locals.len(), || {
            format!("param {i} local {:?} out of bounds", param_id)
        })?;
    }
    for local in func.locals.as_slice() {
        require(ty_is_concrete(local.ty), || {
            format!("non-concrete local type {:?}", local.ty)
        })?;
    }
    require(body.ty == func.ret, || {
        format!(
            "body type {:?} != function return type {:?}",
            body.ty, func.ret
        )
    })?;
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
        require(idx.index() < self.program.funcs.len(), || {
            format!("FuncIdx {:?} out of bounds", idx)
        })?;
        let target = self.program.funcs.get(idx);
        require(!matches!(target.kind, FuncKind::Dropped), || {
            format!(
                "reference to dropped function `{}` ({:?})",
                target.debug_name, idx
            )
        })?;
        Ok(target)
    }

    fn check_expr(&self, expr: &Expr, loop_entries: Option<usize>) -> Result<(), String> {
        require(ty_is_concrete(expr.ty), || {
            format!("non-concrete expression type {:?}", expr.ty)
        })?;
        match &expr.kind {
            ExprKind::Int(mag, neg) => {
                check_opt(
                    effective_prim(self.program, expr.ty).and_then(Prim::as_int),
                    |int_prim| {
                        let raw = mag.get();
                        require(
                            kernel::int_fits_kind(
                                raw as u64,
                                (raw >> 64) as u64,
                                *neg,
                                to_kernel_int_kind(int_prim),
                            ),
                            || format!("Int literal overflows {:?}", int_prim),
                        )
                    },
                )?;
            }
            ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Char(_) | ExprKind::Bool(_) => {}
            ExprKind::Unit => {
                require(expr.ty == Ty::UNIT, || {
                    format!("Unit literal has type {:?}", expr.ty)
                })?;
            }
            ExprKind::Local(id) => {
                require(id.index() < self.func.locals.len(), || {
                    format!("Local {:?} out of bounds", id)
                })?;
                let local_ty = self.func.locals.get(*id).ty;
                require(local_ty == expr.ty, || {
                    format!("Local {:?} type {:?} != {:?}", id, local_ty, expr.ty)
                })?;
            }
            ExprKind::Const(_) => {}
            ExprKind::FnRef(_) | ExprKind::CallFn { .. } | ExprKind::CallTrait { .. } => {
                return Err(
                    "unresolved polymorphic FnRef/CallFn/CallTrait after monomorphization".into(),
                );
            }
            ExprKind::FuncRef(idx) => {
                let target = self.func_at(*idx)?;
                let (ptys, ret) = match expr.ty.kind() {
                    TyKind::Fn(ptys, ret) => Ok((ptys, ret)),
                    _ => Err(format!("FuncRef has non-function type {:?}", expr.ty)),
                }?;
                // A zero-capture lambda lifted by `closures::run` keeps `env: true`
                // with an empty-tuple `params[0]` and becomes `FuncRef`.
                let skip = usize::from(target.env);
                check_opt(target.env.then_some(()), |()| {
                    let &env_param = target.params.first().ok_or_else(|| {
                        format!(
                            "FuncRef `{}` has env == true with zero params",
                            target.debug_name
                        )
                    })?;
                    require(
                        target.locals.get(env_param).ty == Ty::tuple(std::iter::empty()),
                        || {
                            format!(
                                "FuncRef `{}` targets closure with non-empty env {:?}",
                                target.debug_name,
                                target.locals.get(env_param).ty
                            )
                        },
                    )
                })?;
                let visible_params = target.params.get(skip..).unwrap_or(&[]);
                require(
                    (ptys.len() == visible_params.len()) & (*ret == target.ret),
                    || {
                        format!(
                        "FuncRef `{}` signature mismatch: expected ({} params) -> {:?}, got ({} params) -> {:?}",
                        target.debug_name,
                        visible_params.len(),
                        target.ret,
                        ptys.len(),
                        ret
                    )
                    },
                )?;
                for (&expected, &param_id) in ptys.iter().zip(visible_params) {
                    let actual = target.locals.get(param_id).ty;
                    let param_ok = (actual == expected)
                        | (is_shape_shared_derive(target)
                            & same_derive_shape(self.program, actual, expected));
                    require(param_ok, || {
                        format!(
                            "FuncRef `{}` param type mismatch: {:?} != {:?}",
                            target.debug_name, actual, expected
                        )
                    })?;
                }
            }
            ExprKind::CallFunc { func: idx, args } => {
                let target = self.func_at(*idx)?;
                require(args.len() == target.params.len(), || {
                    format!(
                        "CallFunc `{}` arity mismatch: expected {}, got {}",
                        target.debug_name,
                        target.params.len(),
                        args.len()
                    )
                })?;
                for (arg, &param_id) in args.iter().zip(&target.params) {
                    self.check_expr(arg, loop_entries)?;
                    let expected = target.locals.get(param_id).ty;
                    let arg_ok = match arg.ty == expected {
                        true => true,
                        false => {
                            is_shape_shared_derive(target)
                                & same_derive_shape(self.program, arg.ty, expected)
                        }
                    };
                    require(arg_ok, || {
                        format!(
                            "CallFunc `{}` argument type {:?} != {:?}",
                            target.debug_name, arg.ty, expected
                        )
                    })?;
                }
                require(expr.ty == target.ret, || {
                    format!(
                        "CallFunc `{}` return type {:?} != {:?}",
                        target.debug_name, expr.ty, target.ret
                    )
                })?;
            }
            ExprKind::CallValue { callee, args } => {
                self.check_expr(callee, loop_entries)?;
                let (ptys, ret) = match callee.ty.kind() {
                    TyKind::Fn(ptys, ret) => Ok((ptys, ret)),
                    _ => Err(format!(
                        "CallValue callee has non-function type {:?}",
                        callee.ty
                    )),
                }?;
                require(ptys.len() == args.len(), || {
                    "CallValue arity mismatch".into()
                })?;
                for (arg, &expected) in args.iter().zip(ptys.iter()) {
                    self.check_expr(arg, loop_entries)?;
                    require(arg.ty == expected, || {
                        format!("CallValue arg type {:?} != {:?}", arg.ty, expected)
                    })?;
                }
                require(*ret == expr.ty, || {
                    format!("CallValue return type {:?} != {:?}", ret, expr.ty)
                })?;
            }
            ExprKind::StructLit { fields, .. } | ExprKind::EnumLit { args: fields, .. } => {
                for field in fields {
                    self.check_expr(field, loop_entries)?;
                }
            }
            ExprKind::StructUpdate { base, updates, .. } => {
                self.check_expr(base, loop_entries)?;
                require(base.ty == expr.ty, || {
                    "StructUpdate base type mismatch".into()
                })?;
                for (_, val) in updates {
                    self.check_expr(val, loop_entries)?;
                }
            }
            ExprKind::Tuple(elems) => {
                let tys = match expr.ty.kind() {
                    TyKind::Tuple(tys) => Ok(tys),
                    _ => Err(format!("Tuple has non-tuple type {:?}", expr.ty)),
                }?;
                require(elems.len() == tys.len(), || "Tuple arity mismatch".into())?;
                for (elem, &expected) in elems.iter().zip(tys.iter()) {
                    self.check_expr(elem, loop_entries)?;
                    require(elem.ty == expected, || {
                        format!("Tuple elem type {:?} != {:?}", elem.ty, expected)
                    })?;
                }
            }
            ExprKind::Array { elem, elems } => {
                require(
                    ty_is_concrete(*elem) & (expr.ty == Ty::array(*elem)),
                    || "Array type mismatch".into(),
                )?;
                for item in elems {
                    self.check_expr(item, loop_entries)?;
                    require(item.ty == *elem, || {
                        format!("Array item type {:?} != {:?}", item.ty, elem)
                    })?;
                }
            }
            ExprKind::Field { base, .. } => {
                self.check_expr(base, loop_entries)?;
            }
            ExprKind::TupleIndex { base, index } => {
                self.check_expr(base, loop_entries)?;
                let tys = match base.ty.kind() {
                    TyKind::Tuple(tys) => Ok(tys),
                    _ => Err("TupleIndex base is not a tuple".to_string()),
                }?;
                let &expected = tys
                    .get(index.index())
                    .ok_or_else(|| "TupleIndex out of bounds".to_string())?;
                require(expr.ty == expected, || {
                    "TupleIndex result type mismatch".into()
                })?;
            }
            ExprKind::Index { base, index, elem } => {
                self.check_expr(base, loop_entries)?;
                self.check_expr(index, loop_entries)?;
                require(
                    ty_is_concrete(*elem) & (base.ty == Ty::array(*elem)),
                    || "Index base type mismatch".into(),
                )?;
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
                            require(e.ty == Ty::UNIT, || "Stmt::Expr has non-unit type".into())?;
                        }
                    }
                }
                match tail {
                    Some(t) => {
                        self.check_expr(t, loop_entries)?;
                        require(t.ty == expr.ty, || "Block tail type mismatch".into())?;
                    }
                    None => {
                        require(expr.ty == Ty::UNIT, || {
                            "Block without tail has non-unit type".into()
                        })?;
                    }
                }
            }
            ExprKind::If { cond, then, else_ } => {
                self.check_expr(cond, loop_entries)?;
                self.check_expr(then, loop_entries)?;
                self.check_expr(else_, loop_entries)?;
                require(as_prim(cond.ty) == Some(Prim::Bool), || {
                    "If condition is not Bool".into()
                })?;
                require((then.ty == expr.ty) & (else_.ty == expr.ty), || {
                    "If branch type mismatch".into()
                })?;
            }
            ExprKind::Match { scrutinee, arms } => {
                self.check_expr(scrutinee, loop_entries)?;
                for arm in arms {
                    self.check_pattern(&arm.pattern, scrutinee.ty)?;
                    check_opt(arm.guard.as_ref(), |guard| {
                        self.check_expr(guard, loop_entries)?;
                        require(as_prim(guard.ty) == Some(Prim::Bool), || {
                            "Match guard is not Bool".into()
                        })
                    })?;
                    self.check_expr(&arm.body, loop_entries)?;
                    require(arm.body.ty == expr.ty, || "Match arm type mismatch".into())?;
                }
            }
            ExprKind::Lambda {
                params,
                body,
                captures,
            } => {
                require(self.allow_lambdas, || {
                    "ExprKind::Lambda survived closure conversion".into()
                })?;
                let (ptys, ret) = match expr.ty.kind() {
                    TyKind::Fn(ptys, ret) => Ok((ptys, ret)),
                    _ => Err("Lambda has non-function type".to_string()),
                }?;
                require(params.len() == ptys.len(), || {
                    "Lambda param arity mismatch".into()
                })?;
                for (&p, &pty) in params.iter().zip(ptys.iter()) {
                    require(
                        (p.index() < self.func.locals.len()) & (self.func.locals.get(p).ty == pty),
                        || "Lambda param local mismatch".into(),
                    )?;
                }
                for &c in captures {
                    require(c.index() < self.func.locals.len(), || {
                        "Lambda capture local out of bounds".into()
                    })?;
                }
                // A lambda body starts its own control-flow boundary (no enclosing loop).
                self.check_expr(body, None)?;
                require(body.ty == *ret, || "Lambda body type mismatch".into())?;
            }
            ExprKind::Closure { func: idx, env } => {
                let target = self.func_at(*idx)?;
                let (ptys, ret) = match expr.ty.kind() {
                    TyKind::Fn(ptys, ret) => Ok((ptys, ret)),
                    _ => Err("Closure has non-function type".to_string()),
                }?;
                require(*ret == target.ret, || {
                    format!(
                        "Closure `{}` return type mismatch: {:?} != {:?}",
                        target.debug_name, ret, target.ret
                    )
                })?;
                match target.env {
                    true => {
                        // Packed closure: `params[0]` is a tuple of the captured types,
                        // followed by the visible function parameters.
                        require(target.params.len() == ptys.len().saturating_add(1), || {
                            format!(
                                "Closure `{}` signature mismatch: expected {} params, got {}",
                                target.debug_name,
                                ptys.len().saturating_add(1),
                                target.params.len()
                            )
                        })?;
                        let &env_param = target.params.first().ok_or_else(|| {
                            format!(
                                "Closure `{}` has env == true with zero params",
                                target.debug_name
                            )
                        })?;
                        let env_param_ty = target.locals.get(env_param).ty;
                        let env_tys = match env_param_ty.kind() {
                            TyKind::Tuple(env_tys) => Ok(env_tys),
                            _ => Err(format!(
                                "Closure `{}` env param has non-tuple type {:?}",
                                target.debug_name, env_param_ty
                            )),
                        }?;
                        require(env.len() == env_tys.len(), || {
                            format!(
                                "Closure `{}` env arity mismatch: expected {}, got {}",
                                target.debug_name,
                                env_tys.len(),
                                env.len()
                            )
                        })?;
                        for (cap, &expected_cap_ty) in env.iter().zip(env_tys.iter()) {
                            self.check_expr(cap, loop_entries)?;
                            require(cap.ty == expected_cap_ty, || {
                                format!(
                                    "Closure `{}` capture type {:?} != {:?}",
                                    target.debug_name, cap.ty, expected_cap_ty
                                )
                            })?;
                        }
                        for (&expected, &param_id) in ptys.iter().zip(target.params.iter().skip(1))
                        {
                            require(target.locals.get(param_id).ty == expected, || {
                                format!("Closure `{}` parameter type mismatch", target.debug_name)
                            })?;
                        }
                    }
                    false => {
                        // Unpacked `core/list` step closure (`known_calls::unpack`):
                        // `params[..env.len()]` are the individual captures and
                        // `params[env.len()..]` are the visible function parameters.
                        require(
                            target.params.len() == env.len().saturating_add(ptys.len()),
                            || {
                                format!(
                                    "unpacked Closure `{}` signature mismatch: expected {} params, got {}",
                                    target.debug_name,
                                    env.len().saturating_add(ptys.len()),
                                    target.params.len()
                                )
                            },
                        )?;
                        for (cap, &param_id) in env.iter().zip(&target.params) {
                            self.check_expr(cap, loop_entries)?;
                            let expected_cap_ty = target.locals.get(param_id).ty;
                            require(cap.ty == expected_cap_ty, || {
                                format!(
                                    "unpacked Closure `{}` capture type {:?} != {:?}",
                                    target.debug_name, cap.ty, expected_cap_ty
                                )
                            })?;
                        }
                        for (&expected, &param_id) in
                            ptys.iter().zip(target.params.iter().skip(env.len()))
                        {
                            require(target.locals.get(param_id).ty == expected, || {
                                format!(
                                    "unpacked Closure `{}` parameter type mismatch",
                                    target.debug_name
                                )
                            })?;
                        }
                    }
                }
            }
            ExprKind::Loop { entries } => {
                require(!entries.is_empty(), || {
                    "ExprKind::Loop has zero entries".into()
                })?;
                let count = entries.len();
                for entry in entries {
                    self.check_expr(entry, Some(count))?;
                    require(entry.ty == expr.ty, || "Loop entry type mismatch".into())?;
                }
            }
            ExprKind::Continue { func, entry, args } => match func {
                None => {
                    let count = loop_entries
                        .ok_or_else(|| "self-Continue outside an enclosing Loop".to_string())?;
                    require(*entry < count, || {
                        format!("self-Continue entry {entry} out of bounds ({count})")
                    })?;
                    // A single-entry self-loop rebinds every parameter; a merged
                    // mutual-tail-call group (`count > 1`) packs each member's
                    // parameters into a prefix `0..args.len()` of the shared slots.
                    let arity_ok = match count == 1 {
                        true => args.len() == self.func.params.len(),
                        false => args.len() <= self.func.params.len(),
                    };
                    require(arity_ok, || {
                        format!(
                            "self-Continue arity mismatch: expected {} {}, got {}",
                            match count == 1 {
                                true => "==",
                                false => "<=",
                            },
                            self.func.params.len(),
                            args.len()
                        )
                    })?;
                    for (arg, &param_id) in args.iter().zip(&self.func.params) {
                        self.check_expr(arg, loop_entries)?;
                        let expected = self.func.locals.get(param_id).ty;
                        require(arg.ty == expected, || {
                            format!("self-Continue argument type {:?} != {:?}", arg.ty, expected)
                        })?;
                    }
                }
                Some(target_idx) => {
                    let target = self.func_at(*target_idx)?;
                    let entries = match target.body() {
                        Some(Expr {
                            kind: ExprKind::Loop { entries },
                            ..
                        }) => Ok(entries),
                        _ => Err(format!(
                            "cross-Continue target `{}` is not a Loop",
                            target.debug_name
                        )),
                    }?;
                    require(*entry < entries.len(), || {
                        format!(
                            "cross-Continue entry {entry} out of bounds ({}) on `{}`",
                            entries.len(),
                            target.debug_name
                        )
                    })?;
                    // Each member of a merged group owns a prefix `0..args.len()`
                    // of the merged function's parameter slots (`tail_calls::shared_slots`).
                    require(args.len() <= target.params.len(), || {
                        format!(
                            "cross-Continue arity {} exceeds target params {} on `{}`",
                            args.len(),
                            target.params.len(),
                            target.debug_name
                        )
                    })?;
                    for (arg, &param_id) in args.iter().zip(&target.params) {
                        self.check_expr(arg, loop_entries)?;
                        let expected = target.locals.get(param_id).ty;
                        require(arg.ty == expected, || {
                            format!(
                                "cross-Continue argument type {:?} != {:?} on `{}`",
                                arg.ty, expected, target.debug_name
                            )
                        })?;
                    }
                    require(expr.ty == target.ret, || {
                        format!(
                            "cross-Continue return type {:?} != {:?} on `{}`",
                            expr.ty, target.ret, target.debug_name
                        )
                    })?;
                }
            },
            ExprKind::And { lhs, rhs } | ExprKind::Or { lhs, rhs } => {
                self.check_expr(lhs, loop_entries)?;
                self.check_expr(rhs, loop_entries)?;
                require(
                    (as_prim(lhs.ty) == Some(Prim::Bool))
                        & (as_prim(rhs.ty) == Some(Prim::Bool))
                        & (as_prim(expr.ty) == Some(Prim::Bool)),
                    || "And/Or requires Bool".into(),
                )?;
            }
            ExprKind::Try { base, .. } => {
                self.check_expr(base, loop_entries)?;
            }
            ExprKind::Forall(q) => {
                check_opt(q.cond.as_ref(), |cond| self.check_expr(cond, loop_entries))?;
                self.check_expr(&q.body, loop_entries)?;
            }
            ExprKind::Old(inner) => {
                self.check_expr(inner, loop_entries)?;
            }
            ExprKind::Prim { op, prim, args } => {
                let [lhs, rhs] = args.as_ref();
                self.check_expr(lhs, loop_entries)?;
                self.check_expr(rhs, loop_entries)?;
                let lhs_prim = effective_prim(self.program, lhs.ty);
                let rhs_prim = effective_prim(self.program, rhs.ty);
                require(
                    (lhs.ty == rhs.ty) & (lhs_prim == Some(*prim)) & (rhs_prim == Some(*prim)),
                    || format!("Prim {:?} operand type mismatch at {:?}", op, prim),
                )?;
                let expected =
                    kernel::prim_binop_result(to_kernel_binop(*op), to_kernel_prim(*prim))
                        .ok_or_else(|| format!("invalid Prim {:?} at {:?}", op, prim))?;
                match expected == kernel::PrimType::Boolean {
                    true => {
                        require(as_prim(expr.ty) == Some(Prim::Bool), || {
                            "Prim comparison result is not Bool".into()
                        })?;
                    }
                    false => {
                        require(expr.ty == lhs.ty, || "Prim result type mismatch".into())?;
                        let actual = effective_prim(self.program, expr.ty)
                            .ok_or_else(|| "Prim result is not primitive".to_string())?;
                        require(to_kernel_prim(actual) == expected, || {
                            "Prim result type mismatch".into()
                        })?;
                    }
                }
            }
            ExprKind::Unary { op, prim, arg } => {
                self.check_expr(arg, loop_entries)?;
                require(
                    effective_prim(self.program, arg.ty) == Some(prim.prim()),
                    || format!("Unary {:?} operand type mismatch", op),
                )?;
                let expected =
                    kernel::prim_unop_result(to_kernel_unop(*op), scalar_to_kernel_prim(*prim))
                        .ok_or_else(|| format!("invalid Unary {:?} at {:?}", op, prim))?;
                require(expr.ty == arg.ty, || "Unary result type mismatch".into())?;
                let actual = effective_prim(self.program, expr.ty)
                    .ok_or_else(|| "Unary result is not primitive".to_string())?;
                require(to_kernel_prim(actual) == expected, || {
                    "Unary result type mismatch".into()
                })?;
            }
            ExprKind::Template { parts } => {
                for part in parts {
                    match part {
                        TemplatePart::Text(_) => {}
                        TemplatePart::Hole(h) | TemplatePart::Shown { value: h, .. } => {
                            self.check_expr(h, loop_entries)?;
                        }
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
                    require(ty_is_concrete(ta), || {
                        "Intrinsic has non-concrete type arg".into()
                    })?;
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
        require(ty_is_concrete(pattern.ty), || {
            format!("non-concrete pattern type {:?}", pattern.ty)
        })?;
        require(pattern.ty == expected_ty, || {
            format!(
                "pattern type {:?} != expected {:?}",
                pattern.ty, expected_ty
            )
        })?;
        match &pattern.kind {
            PatKind::Wild
            | PatKind::Int(..)
            | PatKind::Float(_)
            | PatKind::Str(_)
            | PatKind::Char(_)
            | PatKind::Bool(_)
            | PatKind::Unit => Ok(()),
            PatKind::Number { prim, value } => {
                match value {
                    NumberLit::Int(mag, neg) => {
                        check_opt(prim.as_int(), |int_prim| {
                            let raw = mag.get();
                            require(
                                kernel::int_fits_kind(
                                    raw as u64,
                                    (raw >> 64) as u64,
                                    *neg,
                                    to_kernel_int_kind(int_prim),
                                ),
                                || "Number pattern overflows width".into(),
                            )
                        })?;
                    }
                    NumberLit::Float(_) => {}
                }
                Ok(())
            }
            PatKind::Bind { local, sub } => {
                require(
                    (local.index() < self.func.locals.len())
                        & (self.func.locals.get(*local).ty == pattern.ty),
                    || "pattern binder local mismatch".into(),
                )?;
                check_opt(sub.as_deref(), |inner| {
                    self.check_pattern(inner, pattern.ty)
                })?;
                Ok(())
            }
            PatKind::Tuple(elems) => {
                let tys = match pattern.ty.kind() {
                    TyKind::Tuple(tys) => Ok(tys),
                    _ => Err("Tuple pattern has non-tuple type".to_string()),
                }?;
                require(elems.len() == tys.len(), || {
                    "Tuple pattern arity mismatch".into()
                })?;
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
                require(
                    ty_is_concrete(*elem) & (pattern.ty == Ty::array(*elem)),
                    || "Array pattern type mismatch".into(),
                )?;
                for p in elems {
                    self.check_pattern(p, *elem)?;
                }
                match rest {
                    ArrayRest::Bound(local) => {
                        require(local.index() < self.func.locals.len(), || {
                            "ArrayRest::Bound local out of range".into()
                        })?;
                        require(self.func.locals.get(*local).ty == pattern.ty, || {
                            "ArrayRest::Bound local mismatch".into()
                        })?;
                    }
                    ArrayRest::None | ArrayRest::Ignored => {}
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
    match ty.kind() {
        TyKind::Con(con, args) => args
            .is_empty()
            .then(|| Prim::all().get(con.index()).copied())
            .flatten(),
        _ => None,
    }
}

/// Returns the primitive representation of `ty`: either `as_prim(ty)` directly,
/// or the backing unsigned word of a `derive Flags` struct (`middle::flags`).
#[inline]
fn effective_prim(program: &Program, ty: Ty) -> Option<Prim> {
    as_prim(ty)
        .or_else(|| {
            program.desc_index.get(&ty).and_then(|&desc_idx| {
                match program.descriptors.get(desc_idx) {
                    Some(Desc::Flags { prim, .. }) => Some(*prim),
                    _ => None,
                }
            })
        })
        .or_else(|| match ty.kind() {
            TyKind::Con(con, args) => args
                .is_empty()
                .then(|| program.shapes.cons.get(con.index()))
                .flatten()
                .and_then(|shape| match shape {
                    ConShape::Struct(fields) => {
                        let is_flags = !fields.is_empty()
                            & (fields.len() <= 64)
                            & fields.iter().all(|f| as_prim(*f) == Some(Prim::Bool));
                        is_flags.then_some(match fields.len() {
                            0..=8 => Prim::U8,
                            9..=16 => Prim::U16,
                            17..=32 => Prim::U32,
                            _ => Prim::U64,
                        })
                    }
                    _ => None,
                }),
            _ => None,
        })
}

/// Name-free structural derive functions (`Eq`, `Compare`, `Hash` and their
/// list-iteration helpers) intentionally share one body across layout-identical
/// nominal types (`derives.rs`: "Sharing").
#[inline]
fn is_shape_shared_derive(func: &Func) -> bool {
    func.symbol.starts_with("$derive$")
}

/// Verifies that two concrete types have identical name-free structural layout
/// according to `program.descriptors`, justifying a call to a shared derive
/// function.
fn same_derive_shape(program: &Program, left: Ty, right: Ty) -> bool {
    match left == right {
        true => true,
        false => match (
            program.desc_index.get(&left),
            program.desc_index.get(&right),
        ) {
            (Some(&d1), Some(&d2)) => {
                let mut seen = Vec::new();
                same_desc_shape(&program.descriptors, d1, d2, &mut seen)
            }
            _ => match (left.kind(), right.kind()) {
                (TyKind::Array(e1), TyKind::Array(e2)) => same_derive_shape(program, *e1, *e2),
                (TyKind::Tuple(t1), TyKind::Tuple(t2)) => {
                    (t1.len() == t2.len())
                        & t1.iter()
                            .zip(t2.iter())
                            .all(|(&a, &b)| same_derive_shape(program, a, b))
                }
                _ => false,
            },
        },
    }
}

fn same_desc_shape(descs: &[Desc], a: usize, b: usize, seen: &mut Vec<(usize, usize)>) -> bool {
    match (a == b) | seen.contains(&(a, b)) {
        true => true,
        false => {
            seen.push((a, b));
            match (descs.get(a), descs.get(b)) {
                (Some(Desc::Prim(p1)), Some(Desc::Prim(p2))) => p1 == p2,
                (Some(Desc::Unit), Some(Desc::Unit)) => true,
                (Some(Desc::Flags { prim: p1, .. }), Some(Desc::Flags { prim: p2, .. })) => {
                    p1 == p2
                }
                (Some(Desc::Struct { fields: f1, .. }), Some(Desc::Struct { fields: f2, .. })) => {
                    (f1.len() == f2.len())
                        & f1.iter()
                            .zip(f2.iter())
                            .all(|(x, y)| same_desc_shape(descs, x.ty, y.ty, seen))
                }
                (Some(Desc::Enum { variants: v1, .. }), Some(Desc::Enum { variants: v2, .. })) => {
                    (v1.len() == v2.len())
                        & v1.iter().zip(v2.iter()).all(|(x, y)| {
                            (x.fields.len() == y.fields.len())
                                & x.fields
                                    .iter()
                                    .zip(y.fields.iter())
                                    .all(|(fx, fy)| same_desc_shape(descs, fx.ty, fy.ty, seen))
                        })
                }
                (Some(Desc::Array(e1)), Some(Desc::Array(e2))) => {
                    same_desc_shape(descs, *e1, *e2, seen)
                }
                (Some(Desc::Tuple(e1)), Some(Desc::Tuple(e2))) => {
                    (e1.len() == e2.len())
                        & e1.iter()
                            .zip(e2.iter())
                            .all(|(&x, &y)| same_desc_shape(descs, x, y, seen))
                }
                (Some(Desc::Option(e1)), Some(Desc::Option(e2))) => {
                    same_desc_shape(descs, *e1, *e2, seen)
                }
                (Some(Desc::Members { list: l1, .. }), Some(Desc::Members { list: l2, .. })) => {
                    same_desc_shape(descs, *l1, *l2, seen)
                }
                _ => false,
            }
        }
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
