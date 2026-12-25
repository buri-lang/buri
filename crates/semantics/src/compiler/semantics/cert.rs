//! Always-on front-end type-certificate, purity, and annotation checker.
//!
//! Runs unconditionally at the end of [`Checker::run`] whenever type checking
//! reports zero errors. Every core arithmetic range and primitive-operator rule
//! delegates directly to `buri_kernel::cert` (whose soundness is proved in Lean 4
//! via Hax extraction).
//!
//! Designed for minimal compile-time overhead: a single read-only walk over the
//! modules checked by this analysis with zero heap allocations on the happy path
//! and O(1) bitflag checks for `Ty::Var` / `Ty::Error` / `Ty::SelfTy`.

use buri_kernel::cert::{self as kernel, IntKind, PrimBinOp, PrimType, PrimUnOp};

use crate::compiler::semantics::resolve::{BodyMap, ConstMap};
use crate::compiler::semantics::typed::{
    self, ArrayRest, Body, Expr, ExprKind, PatKind, Pattern, PrimOp, Stmt, TemplatePart, UnaryOp,
};
use crate::compiler::semantics::types::{
    substitute, GenericInfo, IntPrim, Prim, Scalar, Tables, Ty, TyKind,
};
use crate::diagnostics::invariant_with;

/// Converts a semantic [`IntPrim`] to its verified kernel [`IntKind`].
#[inline]
pub fn to_kernel_int_kind(prim: IntPrim) -> IntKind {
    match prim {
        IntPrim::I8 => IntKind::I8,
        IntPrim::I16 => IntKind::I16,
        IntPrim::I32 => IntKind::I32,
        IntPrim::I64 => IntKind::I64,
        IntPrim::I128 => IntKind::I128,
        IntPrim::U8 => IntKind::U8,
        IntPrim::U16 => IntKind::U16,
        IntPrim::U32 => IntKind::U32,
        IntPrim::U64 => IntKind::U64,
        IntPrim::U128 => IntKind::U128,
    }
}

/// Converts a semantic [`Prim`] to its verified kernel [`PrimType`].
#[inline]
pub fn to_kernel_prim(prim: Prim) -> PrimType {
    match prim {
        Prim::Bool => PrimType::Boolean,
        Prim::I8 => PrimType::Int(IntKind::I8),
        Prim::I16 => PrimType::Int(IntKind::I16),
        Prim::I32 => PrimType::Int(IntKind::I32),
        Prim::I64 => PrimType::Int(IntKind::I64),
        Prim::I128 => PrimType::Int(IntKind::I128),
        Prim::U8 => PrimType::Int(IntKind::U8),
        Prim::U16 => PrimType::Int(IntKind::U16),
        Prim::U32 => PrimType::Int(IntKind::U32),
        Prim::U64 => PrimType::Int(IntKind::U64),
        Prim::U128 => PrimType::Int(IntKind::U128),
        Prim::F32 => PrimType::F32,
        Prim::F64 => PrimType::F64,
        Prim::Char => PrimType::Char,
        Prim::Str => PrimType::Str,
        Prim::Template => PrimType::Template,
    }
}

/// Converts a semantic [`PrimOp`] to its verified kernel [`PrimBinOp`].
#[inline]
pub fn to_kernel_binop(op: PrimOp) -> PrimBinOp {
    match op {
        PrimOp::Add => PrimBinOp::Add,
        PrimOp::Sub => PrimBinOp::Sub,
        PrimOp::Mul => PrimBinOp::Mul,
        PrimOp::Div => PrimBinOp::Div,
        PrimOp::Rem => PrimBinOp::Rem,
        PrimOp::BitAnd => PrimBinOp::BitAnd,
        PrimOp::BitOr => PrimBinOp::BitOr,
        PrimOp::BitXor => PrimBinOp::BitXor,
        PrimOp::Eq => PrimBinOp::Eq,
        PrimOp::Ne => PrimBinOp::Ne,
        PrimOp::Lt => PrimBinOp::Lt,
        PrimOp::Le => PrimBinOp::Le,
        PrimOp::Gt => PrimBinOp::Gt,
        PrimOp::Ge => PrimBinOp::Ge,
    }
}

/// Converts a semantic [`UnaryOp`] to its verified kernel [`PrimUnOp`].
#[inline]
pub fn to_kernel_unop(op: UnaryOp) -> PrimUnOp {
    match op {
        UnaryOp::Neg => PrimUnOp::Neg,
        UnaryOp::BitNot => PrimUnOp::BitNot,
        UnaryOp::Not => PrimUnOp::Not,
    }
}

/// Validates every checked function body and module constant owned by `walked`.
///
/// Called only when type checking produced zero diagnostics. Any failure here
/// reports a compiler bug via [`invariant_with`].
pub fn verify_checked(
    tables: &Tables,
    bodies: &BodyMap,
    consts: &ConstMap,
    fns_from: usize,
    consts_from: usize,
) {
    let mut violation: Option<String> = None;

    for fid in tables.fns.ids().skip(fns_from) {
        let Some(body) = bodies.get(&fid) else {
            continue;
        };
        let info = tables.fn_info(fid);
        if let Err(msg) = check_fn_body(tables, info, body) {
            violation = Some(format!(
                "front-end type certificate failed in `{}`: {msg}",
                info.name
            ));
            break;
        }
    }

    if violation.is_none() {
        for cid in tables.consts.ids().skip(consts_from) {
            let Some(expr) = consts.get(&cid) else {
                continue;
            };
            let info = tables.const_(cid);
            if let Err(msg) = check_const_init(tables, info.ty, expr) {
                violation = Some(format!(
                    "front-end type certificate failed in const `{}`: {msg}",
                    info.name
                ));
                break;
            }
        }
    }

    if violation.is_none() {
        for (cid, ctx) in tables.ctx_types.entries() {
            for (_, ty) in ctx.bindings.iter() {
                if !ty_is_settled(*ty) {
                    violation = Some(format!(
                        "front-end type certificate failed in {:?}: unsettled context binding type {:?}",
                        cid, ty
                    ));
                    break;
                }
            }
            if violation.is_some() {
                break;
            }
        }
    }

    invariant_with(violation.is_none(), || violation.unwrap_or_default());
}

#[inline]
fn ty_is_settled(ty: Ty) -> bool {
    !ty.has_vars() && !ty.has_error() && !ty.has_self()
}

/// Structural type equality matching `Subst::unify`: O(1) pointer equality on
/// interned `Ty` values in the common case, falling back to structural
/// comparison of `TyKind::Ctx` bindings when two anonymous context literals
/// were allocated separately before their bindings settled.
#[inline]
fn tys_eq(tables: &Tables, left: Ty, right: Ty) -> bool {
    if left == right {
        return true;
    }
    tys_eq_slow(tables, left, right)
}

#[cold]
fn tys_eq_slow(tables: &Tables, left: Ty, right: Ty) -> bool {
    match (left.kind(), right.kind()) {
        (TyKind::Con(c1, a1), TyKind::Con(c2, a2)) => {
            c1 == c2
                && a1.len() == a2.len()
                && a1
                    .iter()
                    .zip(a2.iter())
                    .all(|(&x, &y)| tys_eq(tables, x, y))
        }
        (TyKind::Array(e1), TyKind::Array(e2)) => tys_eq(tables, *e1, *e2),
        (TyKind::Tuple(t1), TyKind::Tuple(t2)) => {
            t1.len() == t2.len()
                && t1
                    .iter()
                    .zip(t2.iter())
                    .all(|(&x, &y)| tys_eq(tables, x, y))
        }
        (TyKind::Fn(p1, r1), TyKind::Fn(p2, r2)) => {
            p1.len() == p2.len()
                && p1
                    .iter()
                    .zip(p2.iter())
                    .all(|(&x, &y)| tys_eq(tables, x, y))
                && tys_eq(tables, *r1, *r2)
        }
        (TyKind::Ctx(x, xs), TyKind::Ctx(y, ys)) if xs.is_empty() && ys.is_empty() => {
            let xb = &tables.ctx_type(*x).bindings;
            let yb = &tables.ctx_type(*y).bindings;
            xb.len() == yb.len()
                && xb
                    .iter()
                    .zip(yb.iter())
                    .all(|((t1, ty1), (t2, ty2))| t1 == t2 && tys_eq(tables, *ty1, *ty2))
        }
        _ => false,
    }
}

fn check_fn_body(
    tables: &Tables,
    info: &crate::compiler::semantics::types::FnInfo,
    body: &Body,
) -> Result<(), String> {
    if !ty_is_settled(info.ret) {
        return Err(format!("unsettled return type {:?}", info.ret));
    }
    if body.params.len() != info.params.len() {
        return Err(format!(
            "parameter count mismatch: signature has {}, body has {}",
            info.params.len(),
            body.params.len()
        ));
    }
    for (i, (&local_id, param_info)) in body.params.iter().zip(&info.params).enumerate() {
        if !ty_is_settled(param_info.ty) {
            return Err(format!("unsettled parameter {i} type {:?}", param_info.ty));
        }
        if local_id.index() >= body.locals.len() {
            return Err(format!("parameter {i} local {:?} out of bounds", local_id));
        }
        let local_ty = body.locals.get(local_id).ty;
        if !tys_eq(tables, local_ty, param_info.ty) {
            return Err(format!(
                "parameter {i} annotation mismatch: signature {:?} vs body local {:?}",
                param_info.ty, local_ty
            ));
        }
    }
    for local in body.locals.as_slice() {
        if !ty_is_settled(local.ty) {
            return Err(format!("unsettled local type {:?}", local.ty));
        }
    }
    if !tys_eq(tables, body.expr.ty, info.ret) {
        return Err(format!(
            "body expression type {:?} does not match declared return type {:?}",
            body.expr.ty, info.ret
        ));
    }
    let ctx = CheckCtx {
        tables,
        locals: Some(&body.locals),
        generics: &info.generics,
    };
    ctx.check_expr(&body.expr)
}

fn check_const_init(tables: &Tables, expected_ty: Ty, expr: &Expr) -> Result<(), String> {
    if !ty_is_settled(expected_ty) {
        return Err(format!("unsettled const type {:?}", expected_ty));
    }
    if !tys_eq(tables, expr.ty, expected_ty) {
        return Err(format!(
            "const initializer type {:?} does not match declared type {:?}",
            expr.ty, expected_ty
        ));
    }
    let ctx = CheckCtx {
        tables,
        locals: None,
        generics: &[],
    };
    ctx.check_expr(expr)
}

struct CheckCtx<'a> {
    tables: &'a Tables,
    locals: Option<&'a typed::Locals>,
    generics: &'a [GenericInfo],
}

impl<'a> CheckCtx<'a> {
    fn check_expr(&self, expr: &Expr) -> Result<(), String> {
        if !ty_is_settled(expr.ty) {
            return Err(format!("unsettled expression type {:?}", expr.ty));
        }
        match &expr.kind {
            ExprKind::Int(mag, neg) => {
                let Some(prim) = self.tables.as_prim(&expr.ty) else {
                    return Err(format!("Int literal has non-primitive type {:?}", expr.ty));
                };
                let Some(int_prim) = prim.as_int() else {
                    return Err(format!("Int literal has non-integer type {:?}", prim));
                };
                let raw = mag.get();
                let low = raw as u64;
                let high = (raw >> 64) as u64;
                if !kernel::int_fits_kind(low, high, *neg, to_kernel_int_kind(int_prim)) {
                    return Err(format!(
                        "Int literal ({mag:?}, neg={neg}) overflows {:?}",
                        int_prim
                    ));
                }
            }
            ExprKind::Float(_) => {
                if !matches!(self.tables.as_prim(&expr.ty), Some(Prim::F32 | Prim::F64)) {
                    return Err(format!("Float literal has non-float type {:?}", expr.ty));
                }
            }
            ExprKind::Str(_) => {
                if self.tables.as_prim(&expr.ty) != Some(Prim::Str) {
                    return Err(format!("Str literal has type {:?}", expr.ty));
                }
            }
            ExprKind::Char(_) => {
                if self.tables.as_prim(&expr.ty) != Some(Prim::Char) {
                    return Err(format!("Char literal has type {:?}", expr.ty));
                }
            }
            ExprKind::Bool(_) => {
                if self.tables.as_prim(&expr.ty) != Some(Prim::Bool) {
                    return Err(format!("Bool literal has type {:?}", expr.ty));
                }
            }
            ExprKind::Unit => {
                if expr.ty != Ty::UNIT {
                    return Err(format!("Unit literal has type {:?}", expr.ty));
                }
            }
            ExprKind::Local(id) => {
                let Some(locals) = self.locals else {
                    return Err(format!("Local {:?} outside function body", id));
                };
                if id.index() >= locals.len() {
                    return Err(format!("Local {:?} out of bounds ({})", id, locals.len()));
                }
                let local_ty = locals.get(*id).ty;
                if !tys_eq(self.tables, local_ty, expr.ty) {
                    return Err(format!(
                        "Local {:?} type {:?} disagrees with expression type {:?}",
                        id, local_ty, expr.ty
                    ));
                }
            }
            ExprKind::Const(cid) => {
                let const_ty = self.tables.const_(*cid).ty;
                if !tys_eq(self.tables, const_ty, expr.ty) {
                    return Err(format!(
                        "Const {:?} type {:?} disagrees with expression type {:?}",
                        cid, const_ty, expr.ty
                    ));
                }
            }
            ExprKind::FnRef(callee) => {
                let info = self.tables.fn_info(callee.id);
                if callee.targs.len() != info.generics.len() {
                    return Err(format!(
                        "FnRef to `{}` has {} type args, expected {}",
                        info.name,
                        callee.targs.len(),
                        info.generics.len()
                    ));
                }
                for &ta in &callee.targs {
                    if !ty_is_settled(ta) {
                        return Err(format!(
                            "FnRef to `{}` has unsettled type arg {:?}",
                            info.name, ta
                        ));
                    }
                }
                let TyKind::Fn(ptys, ret) = expr.ty.kind() else {
                    return Err(format!("FnRef has non-function type {:?}", expr.ty));
                };
                if ptys.len() != info.params.len() {
                    return Err(format!(
                        "FnRef arity mismatch for `{}`: {} vs {}",
                        info.name,
                        ptys.len(),
                        info.params.len()
                    ));
                }
                for (param_ty, pinfo) in ptys.iter().zip(&info.params) {
                    let expected = substitute(&pinfo.ty, &callee.targs, None);
                    if !tys_eq(self.tables, *param_ty, expected) {
                        return Err(format!(
                            "FnRef param type mismatch for `{}`: {:?} vs {:?}",
                            info.name, param_ty, expected
                        ));
                    }
                }
                let expected_ret = substitute(&info.ret, &callee.targs, None);
                if !tys_eq(self.tables, *ret, expected_ret) {
                    return Err(format!(
                        "FnRef return type mismatch for `{}`: {:?} vs {:?}",
                        info.name, ret, expected_ret
                    ));
                }
            }
            ExprKind::FuncRef(_) | ExprKind::CallFunc { .. } => {
                return Err(
                    "monomorphized FuncRef/CallFunc in pre-monomorphization Checked AST".into(),
                );
            }
            ExprKind::CallValue { callee, args } => {
                self.check_expr(callee)?;
                let TyKind::Fn(ptys, ret) = callee.ty.kind() else {
                    return Err(format!(
                        "CallValue callee has non-function type {:?}",
                        callee.ty
                    ));
                };
                if ptys.len() != args.len() {
                    return Err(format!(
                        "CallValue arity mismatch: expected {}, got {}",
                        ptys.len(),
                        args.len()
                    ));
                }
                for (arg, expected) in args.iter().zip(ptys.iter()) {
                    self.check_expr(arg)?;
                    if !tys_eq(self.tables, arg.ty, *expected) {
                        return Err(format!(
                            "CallValue argument type {:?} != {:?}",
                            arg.ty, expected
                        ));
                    }
                }
                if !tys_eq(self.tables, *ret, expr.ty) {
                    return Err(format!("CallValue return type {:?} != {:?}", ret, expr.ty));
                }
            }
            ExprKind::CallFn { func, args } => {
                let info = self.tables.fn_info(func.id);
                if func.targs.len() != info.generics.len() {
                    return Err(format!(
                        "CallFn to `{}` has {} type args, expected {}",
                        info.name,
                        func.targs.len(),
                        info.generics.len()
                    ));
                }
                for &ta in &func.targs {
                    if !ty_is_settled(ta) {
                        return Err(format!(
                            "CallFn to `{}` has unsettled type arg {:?}",
                            info.name, ta
                        ));
                    }
                }
                if args.len() != info.params.len() {
                    return Err(format!(
                        "CallFn to `{}` arity mismatch: expected {}, got {}",
                        info.name,
                        info.params.len(),
                        args.len()
                    ));
                }
                for (arg, pinfo) in args.iter().zip(&info.params) {
                    self.check_expr(arg)?;
                    let expected = substitute(&pinfo.ty, &func.targs, None);
                    if !tys_eq(self.tables, arg.ty, expected) {
                        return Err(format!(
                            "CallFn to `{}` argument type {:?} != {:?}",
                            info.name, arg.ty, expected
                        ));
                    }
                }
                let expected_ret = substitute(&info.ret, &func.targs, None);
                if !tys_eq(self.tables, expr.ty, expected_ret) {
                    return Err(format!(
                        "CallFn to `{}` return type {:?} != {:?}",
                        info.name, expr.ty, expected_ret
                    ));
                }
            }
            ExprKind::CallTrait {
                recv, targs, args, ..
            } => {
                if !ty_is_settled(*recv) {
                    return Err(format!("CallTrait has unsettled receiver {:?}", recv));
                }
                for &ta in targs.iter() {
                    if !ty_is_settled(ta) {
                        return Err(format!("CallTrait has unsettled type arg {:?}", ta));
                    }
                }
                for arg in args {
                    self.check_expr(arg)?;
                }
            }
            ExprKind::StructLit { con, targs, fields } => {
                let tc = self.tables.tycon(*con);
                if targs.len() != tc.generics.len() {
                    return Err(format!(
                        "StructLit `{}` has {} type args, expected {}",
                        tc.name,
                        targs.len(),
                        tc.generics.len()
                    ));
                }
                let TyKind::Con(res_con, res_args) = expr.ty.kind() else {
                    return Err(format!("StructLit has non-nominal type {:?}", expr.ty));
                };
                if *res_con != *con || *res_args != targs.as_slice() {
                    return Err(format!(
                        "StructLit `{}` type mismatch: {:?}",
                        tc.name, expr.ty
                    ));
                }
                let def_fields = tc.fields();
                if fields.len() != def_fields.len() {
                    return Err(format!(
                        "StructLit `{}` has {} fields, expected {}",
                        tc.name,
                        fields.len(),
                        def_fields.len()
                    ));
                }
                for (field_expr, field_info) in fields.iter().zip(def_fields.as_slice()) {
                    self.check_expr(field_expr)?;
                    let expected = substitute(&field_info.ty, targs, None);
                    if !tys_eq(self.tables, field_expr.ty, expected) {
                        return Err(format!(
                            "StructLit `{}` field `{}` type {:?} != {:?}",
                            tc.name, field_info.name, field_expr.ty, expected
                        ));
                    }
                }
            }
            ExprKind::StructUpdate { con, base, updates } => {
                self.check_expr(base)?;
                if !tys_eq(self.tables, base.ty, expr.ty) {
                    return Err(format!(
                        "StructUpdate base type {:?} != result type {:?}",
                        base.ty, expr.ty
                    ));
                }
                let TyKind::Con(res_con, targs) = expr.ty.kind() else {
                    return Err(format!("StructUpdate has non-nominal type {:?}", expr.ty));
                };
                if *res_con != *con {
                    return Err("StructUpdate TyConId mismatch".into());
                }
                let tc = self.tables.tycon(*con);
                let def_fields = tc.fields();
                for (field_id, val) in updates {
                    self.check_expr(val)?;
                    if field_id.index() >= def_fields.len() {
                        return Err(format!("StructUpdate field {:?} out of bounds", field_id));
                    }
                    let expected = substitute(&def_fields.get(*field_id).ty, targs, None);
                    if !tys_eq(self.tables, val.ty, expected) {
                        return Err(format!(
                            "StructUpdate field {:?} type {:?} != {:?}",
                            field_id, val.ty, expected
                        ));
                    }
                }
            }
            ExprKind::EnumLit {
                con,
                targs,
                variant,
                args,
            } => {
                let tc = self.tables.tycon(*con);
                if targs.len() != tc.generics.len() {
                    return Err(format!("EnumLit `{}` type arg count mismatch", tc.name));
                }
                let TyKind::Con(res_con, res_args) = expr.ty.kind() else {
                    return Err(format!("EnumLit has non-nominal type {:?}", expr.ty));
                };
                if *res_con != *con || *res_args != targs.as_slice() {
                    return Err(format!("EnumLit `{}` type mismatch", tc.name));
                }
                let variants = tc.variants();
                if variant.index() >= variants.len() {
                    return Err(format!("EnumLit variant {:?} out of bounds", variant));
                }
                let vinfo = variants.get(*variant);
                if args.len() != vinfo.fields.len() {
                    return Err(format!(
                        "EnumLit `{}::{}` arity mismatch",
                        tc.name, vinfo.name
                    ));
                }
                for (arg, finfo) in args.iter().zip(vinfo.fields.as_slice()) {
                    self.check_expr(arg)?;
                    let expected = substitute(&finfo.ty, targs, None);
                    if !tys_eq(self.tables, arg.ty, expected) {
                        return Err(format!(
                            "EnumLit `{}::{}` arg type {:?} != {:?}",
                            tc.name, vinfo.name, arg.ty, expected
                        ));
                    }
                }
            }
            ExprKind::Tuple(elems) => {
                let TyKind::Tuple(elem_tys) = expr.ty.kind() else {
                    return Err(format!("Tuple expr has non-tuple type {:?}", expr.ty));
                };
                if elems.len() != elem_tys.len() {
                    return Err("Tuple arity mismatch".into());
                }
                for (elem, &expected) in elems.iter().zip(elem_tys.iter()) {
                    self.check_expr(elem)?;
                    if !tys_eq(self.tables, elem.ty, expected) {
                        return Err(format!("Tuple elem type {:?} != {:?}", elem.ty, expected));
                    }
                }
            }
            ExprKind::Array { elem, elems } => {
                if !ty_is_settled(*elem) {
                    return Err(format!("Array has unsettled elem type {:?}", elem));
                }
                if !tys_eq(self.tables, expr.ty, Ty::array(*elem)) {
                    return Err(format!(
                        "Array expr type {:?} != Array({:?})",
                        expr.ty, elem
                    ));
                }
                for item in elems {
                    self.check_expr(item)?;
                    if !tys_eq(self.tables, item.ty, *elem) {
                        return Err(format!("Array item type {:?} != {:?}", item.ty, elem));
                    }
                }
            }
            ExprKind::Field { base, index } => {
                self.check_expr(base)?;
                let TyKind::Con(con, targs) = base.ty.kind() else {
                    return Err(format!("Field base has non-struct type {:?}", base.ty));
                };
                let tc = self.tables.tycon(*con);
                let fields = tc.fields();
                if index.index() >= fields.len() {
                    return Err(format!(
                        "Field index {:?} out of bounds on `{}`",
                        index, tc.name
                    ));
                }
                let expected = substitute(&fields.get(*index).ty, targs, None);
                if !tys_eq(self.tables, expr.ty, expected) {
                    return Err(format!("Field type {:?} != {:?}", expr.ty, expected));
                }
            }
            ExprKind::TupleIndex { base, index } => {
                self.check_expr(base)?;
                let TyKind::Tuple(tys) = base.ty.kind() else {
                    return Err(format!("TupleIndex base has non-tuple type {:?}", base.ty));
                };
                let Some(&expected) = tys.get(index.index()) else {
                    return Err(format!("TupleIndex {:?} out of bounds", index));
                };
                if !tys_eq(self.tables, expr.ty, expected) {
                    return Err(format!("TupleIndex type {:?} != {:?}", expr.ty, expected));
                }
            }
            ExprKind::Index { base, index, elem } => {
                self.check_expr(base)?;
                self.check_expr(index)?;
                if base.ty != Ty::array(*elem) {
                    return Err(format!(
                        "Index base type {:?} != Array({:?})",
                        base.ty, elem
                    ));
                }
                if !self.tables.as_prim(&index.ty).is_some_and(Prim::is_integer) {
                    return Err(format!(
                        "Index subscript has non-integer type {:?}",
                        index.ty
                    ));
                }
                if self.tables.option_payload(&expr.ty) != Some(elem) {
                    return Err(format!(
                        "Index result type {:?} != Option({:?})",
                        expr.ty, elem
                    ));
                }
            }
            ExprKind::Block { stmts, tail } => {
                for stmt in stmts {
                    match stmt {
                        Stmt::Let { pattern, value, .. } => {
                            self.check_expr(value)?;
                            self.check_pattern(pattern, value.ty)?;
                            if !pattern.is_irrefutable(self.tables) {
                                return Err("refutable pattern in Stmt::Let".into());
                            }
                        }
                        Stmt::Expr(e) => {
                            self.check_expr(e)?;
                            if e.ty != Ty::UNIT {
                                return Err(format!("Stmt::Expr has non-unit type {:?}", e.ty));
                            }
                        }
                    }
                }
                match tail {
                    Some(t) => {
                        self.check_expr(t)?;
                        if !tys_eq(self.tables, t.ty, expr.ty) {
                            return Err(format!("Block tail type {:?} != {:?}", t.ty, expr.ty));
                        }
                    }
                    None => {
                        if expr.ty != Ty::UNIT {
                            return Err(format!(
                                "Block without tail has non-unit type {:?}",
                                expr.ty
                            ));
                        }
                    }
                }
            }
            ExprKind::If { cond, then, else_ } => {
                self.check_expr(cond)?;
                self.check_expr(then)?;
                self.check_expr(else_)?;
                if self.tables.as_prim(&cond.ty) != Some(Prim::Bool) {
                    return Err(format!("If condition has non-Bool type {:?}", cond.ty));
                }
                if !tys_eq(self.tables, then.ty, expr.ty) || !tys_eq(self.tables, else_.ty, expr.ty)
                {
                    return Err(format!(
                        "If branch types ({:?}, {:?}) != {:?}",
                        then.ty, else_.ty, expr.ty
                    ));
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                self.check_expr(scrutinee)?;
                for arm in arms {
                    self.check_pattern(&arm.pattern, scrutinee.ty)?;
                    if let Some(guard) = &arm.guard {
                        self.check_expr(guard)?;
                        if self.tables.as_prim(&guard.ty) != Some(Prim::Bool) {
                            return Err(format!("Match guard has non-Bool type {:?}", guard.ty));
                        }
                    }
                    self.check_expr(&arm.body)?;
                    if !tys_eq(self.tables, arm.body.ty, expr.ty) {
                        return Err(format!("Match arm type {:?} != {:?}", arm.body.ty, expr.ty));
                    }
                }
            }
            ExprKind::Lambda {
                params,
                body,
                captures,
            } => {
                let TyKind::Fn(ptys, ret) = expr.ty.kind() else {
                    return Err(format!("Lambda has non-function type {:?}", expr.ty));
                };
                if params.len() != ptys.len() {
                    return Err("Lambda parameter count mismatch".into());
                }
                let Some(locals) = self.locals else {
                    return Err("Lambda outside function body".into());
                };
                for (&local_id, &expected_ty) in params.iter().zip(ptys.iter()) {
                    if local_id.index() >= locals.len() {
                        return Err(format!("Lambda param {:?} out of bounds", local_id));
                    }
                    if !tys_eq(self.tables, locals.get(local_id).ty, expected_ty) {
                        return Err(format!("Lambda param {:?} type mismatch", local_id));
                    }
                }
                // Purity / effect-capture isolation: a lambda may never capture an
                // effect-carrying value or an unbounded generic parameter.
                for &cap in captures {
                    if cap.index() >= locals.len() {
                        return Err(format!("Lambda capture {:?} out of bounds", cap));
                    }
                    let cap_ty = locals.get(cap).ty;
                    if self.tables.may_carry_effect(&cap_ty, self.generics) {
                        return Err(format!(
                            "Lambda captures effect-carrying or opaque type {:?}",
                            cap_ty
                        ));
                    }
                }
                self.check_expr(body)?;
                if !tys_eq(self.tables, body.ty, *ret) {
                    return Err(format!(
                        "Lambda body type {:?} != declared return {:?}",
                        body.ty, ret
                    ));
                }
            }
            ExprKind::And { lhs, rhs } | ExprKind::Or { lhs, rhs } => {
                self.check_expr(lhs)?;
                self.check_expr(rhs)?;
                if self.tables.as_prim(&lhs.ty) != Some(Prim::Bool)
                    || self.tables.as_prim(&rhs.ty) != Some(Prim::Bool)
                    || self.tables.as_prim(&expr.ty) != Some(Prim::Bool)
                {
                    return Err("And/Or operands and result must be Bool".into());
                }
            }
            ExprKind::Try { base, .. } => {
                self.check_expr(base)?;
            }
            ExprKind::Forall(q) => {
                if let Some(cond) = &q.cond {
                    self.check_expr(cond)?;
                }
                self.check_expr(&q.body)?;
            }
            ExprKind::Loop { .. } | ExprKind::Continue { .. } | ExprKind::Closure { .. } => {
                return Err("middle-end Loop/Continue/Closure in front-end Checked AST".into());
            }
            ExprKind::Prim { op, prim, args } => {
                let [lhs, rhs] = args.as_ref();
                self.check_expr(lhs)?;
                self.check_expr(rhs)?;
                let operand_ty = self.tables.prim(*prim);
                if lhs.ty != operand_ty || rhs.ty != operand_ty {
                    return Err(format!(
                        "Prim {:?} operand types ({:?}, {:?}) != {:?}",
                        op, lhs.ty, rhs.ty, operand_ty
                    ));
                }
                let Some(expected_prim) =
                    kernel::prim_binop_result(to_kernel_binop(*op), to_kernel_prim(*prim))
                else {
                    return Err(format!("invalid Prim {:?} at {:?}", op, prim));
                };
                let Some(actual_prim) = self.tables.as_prim(&expr.ty) else {
                    return Err(format!(
                        "Prim {:?} result has non-prim type {:?}",
                        op, expr.ty
                    ));
                };
                if to_kernel_prim(actual_prim) != expected_prim {
                    return Err(format!(
                        "Prim {:?} result {:?} != {:?}",
                        op, actual_prim, expected_prim
                    ));
                }
            }
            ExprKind::Unary { op, prim, arg } => {
                self.check_expr(arg)?;
                let operand_ty = self.tables.prim(prim.prim());
                if arg.ty != operand_ty {
                    return Err(format!(
                        "Unary {:?} operand type {:?} != {:?}",
                        op, arg.ty, operand_ty
                    ));
                }
                let Some(expected_prim) =
                    kernel::prim_unop_result(to_kernel_unop(*op), to_kernel_prim(prim.prim()))
                else {
                    return Err(format!("invalid Unary {:?} at {:?}", op, prim));
                };
                let Some(actual_prim) = self.tables.as_prim(&expr.ty) else {
                    return Err(format!(
                        "Unary {:?} result has non-prim type {:?}",
                        op, expr.ty
                    ));
                };
                if to_kernel_prim(actual_prim) != expected_prim {
                    return Err(format!(
                        "Unary {:?} result {:?} != {:?}",
                        op, actual_prim, expected_prim
                    ));
                }
            }
            ExprKind::Template { parts } => {
                for part in parts {
                    match part {
                        TemplatePart::Text(_) => {}
                        TemplatePart::Hole(h) | TemplatePart::Shown { value: h, .. } => {
                            self.check_expr(h)?;
                        }
                    }
                }
            }
            ExprKind::CtxLit { bindings, ctx } => {
                let TyKind::Ctx(res_ctx, _) = expr.ty.kind() else {
                    return Err(format!("CtxLit has non-Ctx type {:?}", expr.ty));
                };
                if *res_ctx != *ctx {
                    return Err("CtxLit CtxTypeId mismatch".into());
                }
                for (_, val) in bindings {
                    self.check_expr(val)?;
                }
            }
            ExprKind::CtxGet { base, .. } => {
                self.check_expr(base)?;
                if !matches!(base.ty.kind(), TyKind::Ctx(..)) {
                    return Err(format!("CtxGet base has non-Ctx type {:?}", base.ty));
                }
            }
            ExprKind::CtxCall { .. } => {}
            ExprKind::Intrinsic { targs, args, .. } => {
                for &ta in targs.iter() {
                    if !ty_is_settled(ta) {
                        return Err(format!("Intrinsic has unsettled type arg {:?}", ta));
                    }
                }
                for arg in args {
                    self.check_expr(arg)?;
                }
            }
            ExprKind::Error => {
                return Err("ExprKind::Error present in error-free Checked AST".into());
            }
        }
        Ok(())
    }

    fn check_pattern(&self, pattern: &Pattern, expected_ty: Ty) -> Result<(), String> {
        if !ty_is_settled(pattern.ty) {
            return Err(format!("unsettled pattern type {:?}", pattern.ty));
        }
        if !tys_eq(self.tables, pattern.ty, expected_ty) {
            return Err(format!(
                "pattern type {:?} != expected {:?}",
                pattern.ty, expected_ty
            ));
        }
        match &pattern.kind {
            PatKind::Wild
            | PatKind::Str(_)
            | PatKind::Char(_)
            | PatKind::Bool(_)
            | PatKind::Unit => Ok(()),
            PatKind::Float(_) => Ok(()),
            PatKind::Int(mag, neg) => {
                if let Some(int_prim) = self.tables.as_prim(&pattern.ty).and_then(Prim::as_int) {
                    let raw = mag.get();
                    if !kernel::int_fits_kind(
                        raw as u64,
                        (raw >> 64) as u64,
                        *neg,
                        to_kernel_int_kind(int_prim),
                    ) {
                        return Err(format!("Int pattern overflows {:?}", int_prim));
                    }
                }
                Ok(())
            }
            PatKind::Number { .. } => {
                Err("monomorphized PatKind::Number in front-end Checked AST".into())
            }
            PatKind::Bind { local, sub } => {
                let Some(locals) = self.locals else {
                    return Err("PatKind::Bind outside function body".into());
                };
                if local.index() >= locals.len() {
                    return Err(format!("pattern binder {:?} out of bounds", local));
                }
                if !tys_eq(self.tables, locals.get(*local).ty, pattern.ty) {
                    return Err(format!(
                        "pattern binder {:?} type {:?} != {:?}",
                        local,
                        locals.get(*local).ty,
                        pattern.ty
                    ));
                }
                if let Some(inner) = sub {
                    self.check_pattern(inner, pattern.ty)?;
                }
                Ok(())
            }
            PatKind::Tuple(elems) => {
                let TyKind::Tuple(tys) = pattern.ty.kind() else {
                    return Err(format!("Tuple pattern has non-tuple type {:?}", pattern.ty));
                };
                if elems.len() != tys.len() {
                    return Err("Tuple pattern arity mismatch".into());
                }
                for (p, &t) in elems.iter().zip(tys.iter()) {
                    self.check_pattern(p, t)?;
                }
                Ok(())
            }
            PatKind::Struct { con, fields } => {
                let TyKind::Con(res_con, targs) = pattern.ty.kind() else {
                    return Err(format!(
                        "Struct pattern has non-nominal type {:?}",
                        pattern.ty
                    ));
                };
                if *res_con != *con {
                    return Err("Struct pattern TyConId mismatch".into());
                }
                let def_fields = self.tables.tycon(*con).fields();
                for fp in fields {
                    if fp.index.index() >= def_fields.len() {
                        return Err("Struct pattern field out of bounds".into());
                    }
                    let expected = substitute(&def_fields.get(fp.index).ty, targs, None);
                    self.check_pattern(&fp.pattern, expected)?;
                }
                Ok(())
            }
            PatKind::Variant {
                con,
                variant,
                fields,
            } => {
                let TyKind::Con(res_con, targs) = pattern.ty.kind() else {
                    return Err(format!(
                        "Variant pattern has non-nominal type {:?}",
                        pattern.ty
                    ));
                };
                if *res_con != *con {
                    return Err("Variant pattern TyConId mismatch".into());
                }
                let variants = self.tables.tycon(*con).variants();
                if variant.index() >= variants.len() {
                    return Err("Variant pattern index out of bounds".into());
                }
                let def_fields = &variants.get(*variant).fields;
                for fp in fields {
                    if fp.index.index() >= def_fields.len() {
                        return Err("Variant pattern field out of bounds".into());
                    }
                    let expected = substitute(&def_fields.get(fp.index).ty, targs, None);
                    self.check_pattern(&fp.pattern, expected)?;
                }
                Ok(())
            }
            PatKind::Array { elem, elems, rest } => {
                if pattern.ty != Ty::array(*elem) {
                    return Err("Array pattern type mismatch".into());
                }
                for p in elems {
                    self.check_pattern(p, *elem)?;
                }
                if let ArrayRest::Bound(local) = rest {
                    let Some(locals) = self.locals else {
                        return Err("ArrayRest::Bound outside function body".into());
                    };
                    if local.index() >= locals.len() || locals.get(*local).ty != pattern.ty {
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
            PatKind::Error => Err("PatKind::Error present in error-free Checked AST".into()),
        }
    }
}

/// Validates a unary scalar type conversion helper (used by both semantics and middle certs).
#[inline]
pub fn scalar_to_kernel_prim(scalar: Scalar) -> PrimType {
    to_kernel_prim(scalar.prim())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compiler::semantics::name::Name;
    use crate::compiler::semantics::typed::{Locals, Magnitude};
    use crate::compiler::semantics::types::{AstRef, FnInfo, ParamInfo, ParamRole, Subst};
    use crate::diagnostics::Span;

    fn dummy_fn_info(tables: &Tables, params: Vec<Ty>, ret: Ty) -> FnInfo {
        FnInfo {
            name: "test_fn".into(),
            module: tables.tycon(Prim::I8.con()).module,
            generics: std::sync::Arc::from([]),
            params: params
                .into_iter()
                .enumerate()
                .map(|(i, ty)| ParamInfo {
                    name: format!("p{i}"),
                    ty,
                    role: ParamRole::Normal,
                    span: Span::NONE,
                })
                .collect(),
            ret,
            exported: false,
            span: Span::NONE,
            self_ty: None,
            head: None,
            impl_of: None,
            ast: AstRef::Builtin,
            intrinsic: false,
            has_contracts: false,
            has_requires: false,
        }
    }

    #[test]
    fn cert_accepts_well_typed_body_and_rejects_corrupted_asts() {
        let tables = Tables::default();
        let i8_ty = tables.prim(Prim::I8);
        let bool_ty = tables.prim(Prim::Bool);
        let mut locals = Locals::new();
        let p0 = locals.push(typed::Local {
            name: Name::new("x"),
            ty: i8_ty,
            span: Span::NONE,
        });

        let ok_body = Body {
            locals: locals.clone(),
            params: vec![p0],
            expr: Expr::new(
                ExprKind::Prim {
                    op: PrimOp::Add,
                    prim: Prim::I8,
                    args: Box::new([
                        Expr::new(ExprKind::Local(p0), i8_ty, Span::NONE),
                        Expr::new(ExprKind::Int(Magnitude::new(127), false), i8_ty, Span::NONE),
                    ]),
                },
                i8_ty,
                Span::NONE,
            ),
            bounds_used: Vec::new(),
            bounds_written: Vec::new(),
            needs_verify: false,
        };
        let info = dummy_fn_info(&tables, vec![i8_ty], i8_ty);
        assert!(check_fn_body(&tables, &info, &ok_body).is_ok());

        // Reject overflowing I8 literal (128 > 127).
        let overflow_body = Body {
            expr: Expr::new(ExprKind::Int(Magnitude::new(128), false), i8_ty, Span::NONE),
            ..ok_body.clone()
        };
        assert!(check_fn_body(&tables, &info, &overflow_body).is_err());

        // Reject Ty::ERROR surviving into checked AST.
        let err_info = dummy_fn_info(&tables, vec![i8_ty], Ty::ERROR);
        assert!(check_fn_body(&tables, &err_info, &ok_body).is_err());

        // Reject unsettled Ty::Var surviving into checked AST.
        let mut subst = Subst::<()>::default();
        let var_ty = subst.fresh(Span::NONE);
        let var_info = dummy_fn_info(&tables, vec![i8_ty], var_ty);
        assert!(check_fn_body(&tables, &var_info, &ok_body).is_err());

        // Reject return type mismatch (Bool body for I8 return).
        let bad_ret = Body {
            expr: Expr::new(ExprKind::Bool(true), bool_ty, Span::NONE),
            ..ok_body.clone()
        };
        assert!(check_fn_body(&tables, &info, &bad_ret).is_err());

        // Reject refutable literal pattern in `let`.
        let refutable_let = Body {
            expr: Expr::new(
                ExprKind::Block {
                    stmts: vec![Stmt::Let {
                        pattern: Pattern {
                            kind: PatKind::Bool(true),
                            ty: bool_ty,
                            span: Span::NONE,
                        },
                        value: Expr::new(ExprKind::Bool(true), bool_ty, Span::NONE),
                        span: Span::NONE,
                    }],
                    tail: Some(Box::new(Expr::new(ExprKind::Local(p0), i8_ty, Span::NONE))),
                },
                i8_ty,
                Span::NONE,
            ),
            ..ok_body
        };
        assert!(check_fn_body(&tables, &info, &refutable_let).is_err());
    }
}
