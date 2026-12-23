//! Polymorphic SSA fact extractor and obligation checker over `Checked`.
//!
//! Walks each function body whose `needs_verify` bit is set, once per
//! declaration (before monomorphization). Every discharged obligation passes
//! through [`cert::check`], recording only certificate-validated spans in
//! [`VerifiedFn`] for `--release` elision.

use std::collections::HashMap;

use buri_diagnostics::diagnostics::{Diagnostic, Span};
use buri_semantics::compiler::semantics::resolve::Checked;
use buri_semantics::compiler::semantics::typed::{self, Expr, ExprKind, PatKind, PrimOp, Stmt};
use buri_semantics::compiler::semantics::types::{
    FieldId, FnId, LocalId, Prim, Ty, TyConId, TyDef, TyKind,
};
use buri_syntax::parsing::tree::RecurseDir;

use crate::cert::{self, Fact, Term};
use crate::domain::State;
use crate::VerifiedFn;

/// Synthetic pure function symbol tags for `Term::App(sym, args)`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum AppKey {
    Fn(FnId),
    Field(TyConId, FieldId),
    TupleIndex(u32),
    ArrayLen,
    ArrayAt,
    ArrayGet,
    EnumVariant(TyConId, u32),
    StructCtor(TyConId),
    Mod,
}

/// Active quantified fact `forall (var: T) (cond => body)` with bindings
/// captured from the scope where it was introduced.
#[derive(Clone)]
struct QuantFact {
    var: LocalId,
    cond: Option<Expr>,
    body: Expr,
    bindings: HashMap<LocalId, Term>,
}

/// Per-function verifier context.
struct FnVerifier<'a> {
    checked: &'a Checked,
    fid: FnId,
    /// Map from `AppKey` to dense `u32` symbol id for `Term::App`.
    app_ids: HashMap<AppKey, u32>,
    next_app: u32,
    next_var: u32,
    /// Active quantified facts (from `requires` or callee `ensures`).
    quants: Vec<QuantFact>,
    /// Verified optimization spans validated by `cert::check`.
    out: VerifiedFn,
    /// Diagnostics emitted for this function.
    diags: Vec<Diagnostic>,
}

impl<'a> FnVerifier<'a> {
    fn new(checked: &'a Checked, fid: FnId, locals_len: usize) -> Self {
        FnVerifier {
            checked,
            fid,
            app_ids: HashMap::new(),
            next_app: 1,
            next_var: (locals_len as u32).saturating_add(16),
            quants: Vec::new(),
            out: VerifiedFn::default(),
            diags: Vec::new(),
        }
    }

    fn fresh_var(&mut self) -> Term {
        let id = self.next_var;
        self.next_var = self.next_var.saturating_add(1);
        Term::Var(id)
    }

    fn app_id(&mut self, key: AppKey) -> u32 {
        if let Some(&id) = self.app_ids.get(&key) {
            return id;
        }
        let id = self.next_app;
        self.next_app = self.next_app.saturating_add(1);
        self.app_ids.insert(key, id);
        id
    }

    fn app(&mut self, key: AppKey, args: Vec<Term>) -> Term {
        let id = self.app_id(key);
        Term::App(id, args)
    }

    fn is_array_fn(&self, fid: FnId, name: &str) -> bool {
        let info = self.checked.tables.fn_info(fid);
        if info.name != name {
            return false;
        }
        info.head
            .is_some_and(|h| matches!(h.kind(), TyKind::Array(_)))
            || info
                .params
                .first()
                .is_some_and(|p| matches!(p.ty.kind(), TyKind::Array(_)))
    }

    fn is_str_fn(&self, fid: FnId, name: &str) -> bool {
        let info = self.checked.tables.fn_info(fid);
        if info.name != name {
            return false;
        }
        info.self_ty
            .is_some_and(|c| matches!(self.checked.tables.tycon(c).def, TyDef::Prim(Prim::Str)))
    }

    fn struct_con_of(&self, ty: &Ty) -> Option<TyConId> {
        match ty.kind() {
            TyKind::Con(con, _)
                if matches!(self.checked.tables.tycon(*con).def, TyDef::Struct { .. }) =>
            {
                Some(*con)
            }
            _ => None,
        }
    }

    /// Translate a pure expression into a [`Term`] under `subst` (mapping
    /// `LocalId` to `Term`), returning `None` for non-representable expressions.
    fn expr_to_term(
        &mut self,
        expr: &Expr,
        subst: &HashMap<LocalId, Term>,
        state: &mut State,
    ) -> Option<Term> {
        match &expr.kind {
            ExprKind::Int(m, neg) => {
                let raw = i128::try_from(m.get()).ok()?;
                let val = if *neg { raw.checked_neg()? } else { raw };
                Some(Term::Const(val))
            }
            ExprKind::Bool(b) => Some(Term::Const(if *b { 1 } else { 0 })),
            ExprKind::Local(l) => subst
                .get(l)
                .cloned()
                .or_else(|| Some(Term::Var(l.index() as u32))),
            ExprKind::Prim { op, prim, args } => {
                let [lhs, rhs] = &**args;
                let lt = self.expr_to_term(lhs, subst, state)?;
                let rt = self.expr_to_term(rhs, subst, state)?;
                if !prim.is_integer() {
                    return None;
                }
                match op {
                    PrimOp::Add => Some(Term::add(lt, rt)),
                    PrimOp::Sub => Some(Term::sub(lt, rt)),
                    PrimOp::Mul => Some(Term::mul(lt, rt)),
                    PrimOp::Div => Some(Term::tdiv(lt, rt)),
                    PrimOp::Rem => Some(self.app(AppKey::Mod, vec![lt, rt])),
                    _ => None,
                }
            }
            ExprKind::Unary {
                op: typed::UnaryOp::Neg,
                prim,
                arg,
            } if prim.prim().is_integer() => {
                let at = self.expr_to_term(arg, subst, state)?;
                Some(Term::sub(Term::Const(0), at))
            }
            ExprKind::Field { base, index } => {
                let con = self.struct_con_of(&base.ty)?;
                let bt = self.expr_to_term(base, subst, state)?;
                Some(self.app(AppKey::Field(con, *index), vec![bt]))
            }
            ExprKind::TupleIndex { base, index } => {
                let bt = self.expr_to_term(base, subst, state)?;
                Some(self.app(AppKey::TupleIndex(index.index() as u32), vec![bt]))
            }
            ExprKind::CallFn { func, args } => {
                let mut targs = Vec::with_capacity(args.len());
                for a in args {
                    targs.push(self.expr_to_term(a, subst, state)?);
                }
                if self.is_array_fn(func.id, "length") || self.is_str_fn(func.id, "length") {
                    if let Some(recv) = targs.first().cloned() {
                        let len = self.app(AppKey::ArrayLen, vec![recv]);
                        state.assume(Fact::Le(Term::Const(0), len.clone()));
                        return Some(len);
                    }
                }
                if self.is_array_fn(func.id, "at") {
                    if let (Some(arr), Some(idx)) = (targs.first().cloned(), targs.get(1).cloned())
                    {
                        let res = self.app(AppKey::ArrayAt, vec![arr, idx.clone()]);
                        self.trigger_quants_for(&idx, state);
                        return Some(res);
                    }
                }
                if self.is_array_fn(func.id, "get") {
                    if let (Some(arr), Some(idx)) = (targs.first().cloned(), targs.get(1).cloned())
                    {
                        return Some(self.app(AppKey::ArrayGet, vec![arr, idx]));
                    }
                }
                if self.is_array_fn(func.id, "isEmpty") || self.is_str_fn(func.id, "isEmpty") {
                    // Handled at boolean level; fallback to opaque app.
                    return Some(self.app(AppKey::Fn(func.id), targs));
                }
                // Pure function application (skip `ctx` argument if `Allocator`-only).
                let info = self.checked.tables.fn_info(func.id);
                let pure_args: Vec<Term> = targs
                    .into_iter()
                    .zip(info.params.iter())
                    .filter(|(_, p)| {
                        p.role != buri_semantics::compiler::semantics::types::ParamRole::Ctx
                    })
                    .map(|(t, _)| t)
                    .collect();
                Some(self.app(AppKey::Fn(func.id), pure_args))
            }
            ExprKind::Index { base, index, .. } => {
                let arr = self.expr_to_term(base, subst, state)?;
                let idx = self.expr_to_term(index, subst, state)?;
                Some(self.app(AppKey::ArrayGet, vec![arr, idx]))
            }
            ExprKind::EnumLit {
                con, variant, args, ..
            } => {
                let mut targs = Vec::with_capacity(args.len());
                for a in args {
                    targs.push(self.expr_to_term(a, subst, state)?);
                }
                Some(self.app(AppKey::EnumVariant(*con, variant.index() as u32), targs))
            }
            ExprKind::Array { elems, .. } => {
                let arr = self.fresh_var();
                let len = self.app(AppKey::ArrayLen, vec![arr.clone()]);
                state.assume(Fact::Eq(len, Term::Const(elems.len() as i128)));
                for (i, e) in elems.iter().enumerate() {
                    if let Some(et) = self.expr_to_term(e, subst, state) {
                        let at_i =
                            self.app(AppKey::ArrayAt, vec![arr.clone(), Term::Const(i as i128)]);
                        state.assume(Fact::Eq(at_i, et));
                    }
                }
                Some(arr)
            }
            _ => None,
        }
    }

    /// Assume a boolean expression holds (`truth = true`) or is false
    /// (`truth = false`) in `state`.
    fn assume_bool(
        &mut self,
        expr: &Expr,
        truth: bool,
        subst: &HashMap<LocalId, Term>,
        state: &mut State,
    ) {
        match &expr.kind {
            ExprKind::Bool(b) => {
                if *b != truth {
                    // Contradiction: `0 < 0`
                    state.assume(Fact::Lt(Term::Const(0), Term::Const(0)));
                }
            }
            ExprKind::Unary {
                op: typed::UnaryOp::Not,
                arg,
                ..
            } => {
                self.assume_bool(arg, !truth, subst, state);
            }
            ExprKind::And { lhs, rhs } => {
                if truth {
                    self.assume_bool(lhs, true, subst, state);
                    self.assume_bool(rhs, true, subst, state);
                }
            }
            ExprKind::Or { lhs, rhs } => {
                if !truth {
                    self.assume_bool(lhs, false, subst, state);
                    self.assume_bool(rhs, false, subst, state);
                }
            }
            ExprKind::Forall(q) if truth => {
                self.quants.push(QuantFact {
                    var: q.var,
                    cond: q.cond.clone(),
                    body: q.body.clone(),
                    bindings: subst.clone(),
                });
            }
            ExprKind::Prim { op, args, .. } => {
                let [lhs, rhs] = &**args;
                let (Some(lt), Some(rt)) = (
                    self.expr_to_term(lhs, subst, state),
                    self.expr_to_term(rhs, subst, state),
                ) else {
                    return;
                };
                let fact = match (op, truth) {
                    (PrimOp::Eq, true) | (PrimOp::Ne, false) => Fact::Eq(lt, rt),
                    (PrimOp::Ne, true) | (PrimOp::Eq, false) => Fact::Ne(lt, rt),
                    (PrimOp::Lt, true) | (PrimOp::Ge, false) => Fact::Lt(lt, rt),
                    (PrimOp::Le, true) | (PrimOp::Gt, false) => Fact::Le(lt, rt),
                    (PrimOp::Gt, true) | (PrimOp::Le, false) => Fact::Lt(rt, lt),
                    (PrimOp::Ge, true) | (PrimOp::Lt, false) => Fact::Le(rt, lt),
                    _ => return,
                };
                state.assume(fact);
            }
            ExprKind::CallFn { func, args }
                if (self.is_array_fn(func.id, "isEmpty") || self.is_str_fn(func.id, "isEmpty")) =>
            {
                if let Some(a0) = args.first() {
                    if let Some(recv) = self.expr_to_term(a0, subst, state) {
                        let len = self.app(AppKey::ArrayLen, vec![recv]);
                        state.assume(Fact::Le(Term::Const(0), len.clone()));
                        if truth {
                            state.assume(Fact::Eq(len, Term::Const(0)));
                        } else {
                            state.assume(Fact::Lt(Term::Const(0), len));
                        }
                    }
                }
            }
            _ => {
                if let Some(t) = self.expr_to_term(expr, subst, state) {
                    if truth {
                        state.assume(Fact::BoolTrue(t));
                    } else {
                        state.assume(Fact::BoolFalse(t));
                    }
                }
            }
        }
    }

    /// Instantiate any active `forall (var)` facts whose condition holds for `idx`.
    fn trigger_quants_for(&mut self, idx: &Term, state: &mut State) {
        let quants = self.quants.clone();
        for q in quants {
            let mut sub = q.bindings;
            sub.insert(q.var, idx.clone());
            let cond_ok = match &q.cond {
                None => true,
                Some(c) => self.prove_bool_expr(c, &sub, state),
            };
            if cond_ok {
                self.assume_bool(&q.body, true, &sub, state);
            }
        }
    }

    /// Try to prove a boolean contract expression `expr` under `subst` in `state`.
    /// Returns `true` iff every atomic obligation inside `expr` passes `cert::check`.
    fn prove_bool_expr(
        &mut self,
        expr: &Expr,
        subst: &HashMap<LocalId, Term>,
        state: &mut State,
    ) -> bool {
        if state.is_unreachable() {
            return true;
        }
        match &expr.kind {
            ExprKind::Bool(true) => true,
            ExprKind::Bool(false) => false,
            ExprKind::And { lhs, rhs } => {
                self.prove_bool_expr(lhs, subst, state) && self.prove_bool_expr(rhs, subst, state)
            }
            ExprKind::Or { lhs, rhs } => {
                self.prove_bool_expr(lhs, subst, state) || self.prove_bool_expr(rhs, subst, state)
            }
            ExprKind::Unary {
                op: typed::UnaryOp::Not,
                arg,
                ..
            } => self.prove_negated_bool_expr(arg, subst, state),
            ExprKind::Forall(q) => {
                // Skolemize: introduce a fresh arbitrary index variable, assume `cond`,
                // trigger existing `forall` facts on it, and prove `body`.
                let fresh = self.fresh_var();
                let mut sub = subst.clone();
                sub.insert(q.var, fresh.clone());
                let mut branch = state.clone();
                if let Some(c) = &q.cond {
                    self.assume_bool(c, true, &sub, &mut branch);
                }
                self.trigger_quants_for(&fresh, &mut branch);
                self.prove_bool_expr(&q.body, &sub, &mut branch)
            }
            ExprKind::If { cond, then, else_ } => {
                let mut s_then = state.clone();
                self.assume_bool(cond, true, subst, &mut s_then);
                let ok_then = self.prove_bool_expr(then, subst, &mut s_then);
                let mut s_else = state.clone();
                self.assume_bool(cond, false, subst, &mut s_else);
                let ok_else = self.prove_bool_expr(else_, subst, &mut s_else);
                ok_then && ok_else
            }
            ExprKind::Match { scrutinee, arms } => {
                let Some(scrut_t) = self.expr_to_term(scrutinee, subst, state) else {
                    return false;
                };
                for arm in arms {
                    let mut arm_state = state.clone();
                    let mut arm_sub = subst.clone();
                    self.assume_pattern(&arm.pattern, &scrut_t, &mut arm_sub, &mut arm_state);
                    if let Some(g) = &arm.guard {
                        self.assume_bool(g, true, &arm_sub, &mut arm_state);
                    }
                    if !self.prove_bool_expr(&arm.body, &arm_sub, &mut arm_state) {
                        return false;
                    }
                }
                true
            }
            ExprKind::Prim { op, args, .. } => {
                let [lhs, rhs] = &**args;
                let (Some(lt), Some(rt)) = (
                    self.expr_to_term(lhs, subst, state),
                    self.expr_to_term(rhs, subst, state),
                ) else {
                    return false;
                };
                let goal = match op {
                    PrimOp::Eq => Fact::Eq(lt, rt),
                    PrimOp::Ne => Fact::Ne(lt, rt),
                    PrimOp::Lt => Fact::Lt(lt, rt),
                    PrimOp::Le => Fact::Le(lt, rt),
                    PrimOp::Gt => Fact::Lt(rt, lt),
                    PrimOp::Ge => Fact::Le(rt, lt),
                    _ => return false,
                };
                state.prove(&goal).is_some()
            }
            ExprKind::CallFn { func, args }
                if (self.is_array_fn(func.id, "isEmpty") || self.is_str_fn(func.id, "isEmpty")) =>
            {
                if let Some(a0) = args.first() {
                    if let Some(recv) = self.expr_to_term(a0, subst, state) {
                        let len = self.app(AppKey::ArrayLen, vec![recv]);
                        return state.prove(&Fact::Eq(len, Term::Const(0))).is_some();
                    }
                }
                false
            }
            _ => {
                let Some(t) = self.expr_to_term(expr, subst, state) else {
                    return false;
                };
                state.prove(&Fact::BoolTrue(t)).is_some()
            }
        }
    }

    fn prove_negated_bool_expr(
        &mut self,
        expr: &Expr,
        subst: &HashMap<LocalId, Term>,
        state: &mut State,
    ) -> bool {
        if state.is_unreachable() {
            return true;
        }
        match &expr.kind {
            ExprKind::Bool(false) => true,
            ExprKind::Bool(true) => false,
            ExprKind::Unary {
                op: typed::UnaryOp::Not,
                arg,
                ..
            } => self.prove_bool_expr(arg, subst, state),
            ExprKind::Prim { op, args, .. } => {
                let [lhs, rhs] = &**args;
                let (Some(lt), Some(rt)) = (
                    self.expr_to_term(lhs, subst, state),
                    self.expr_to_term(rhs, subst, state),
                ) else {
                    return false;
                };
                let goal = match op {
                    PrimOp::Eq => Fact::Ne(lt, rt),
                    PrimOp::Ne => Fact::Eq(lt, rt),
                    PrimOp::Lt => Fact::Le(rt, lt),
                    PrimOp::Le => Fact::Lt(rt, lt),
                    PrimOp::Gt => Fact::Le(lt, rt),
                    PrimOp::Ge => Fact::Lt(lt, rt),
                    _ => return false,
                };
                state.prove(&goal).is_some()
            }
            _ => {
                let Some(t) = self.expr_to_term(expr, subst, state) else {
                    return false;
                };
                state.prove(&Fact::BoolFalse(t)).is_some()
            }
        }
    }

    /// Assume a struct value's declared invariants in `state`.
    fn assume_struct_invariants(&mut self, ty: &Ty, val: &Term, state: &mut State) {
        let Some(con) = self.struct_con_of(ty) else {
            return;
        };
        let Some(invs) = self.checked.struct_invariants.get(&con) else {
            return;
        };
        let Some(self_local) = invs.self_local else {
            return;
        };
        let mut sub = HashMap::new();
        sub.insert(self_local, val.clone());
        let clauses: Vec<Expr> = invs.clauses.iter().map(|c| c.expr.clone()).collect();
        for c in &clauses {
            self.assume_bool(c, true, &sub, state);
        }
    }

    fn assume_pattern(
        &mut self,
        pat: &typed::Pattern,
        val: &Term,
        subst: &mut HashMap<LocalId, Term>,
        state: &mut State,
    ) {
        match &pat.kind {
            PatKind::Wild => {}
            PatKind::Bind { local, sub } => {
                // Keep direct SSA aliases for simple variables/constants so
                // `App` terms like `xs.length()` share the exact same term
                // identity without needing extra congruence indirection.
                let lt = match val {
                    Term::Var(_) | Term::Const(_) => {
                        subst.insert(*local, val.clone());
                        val.clone()
                    }
                    _ => {
                        let v = Term::Var(local.index() as u32);
                        subst.insert(*local, v.clone());
                        state.assume(Fact::Eq(v.clone(), val.clone()));
                        v
                    }
                };
                self.assume_struct_invariants(&pat.ty, &lt, state);
                if let Some(inner) = sub {
                    self.assume_pattern(inner, &lt, subst, state);
                }
            }
            PatKind::Int(m, neg) => {
                if let Ok(raw) = i128::try_from(m.get()) {
                    if let Some(v) = if *neg { raw.checked_neg() } else { Some(raw) } {
                        state.assume(Fact::Eq(val.clone(), Term::Const(v)));
                    }
                }
            }
            PatKind::Bool(b) => {
                state.assume(Fact::Eq(val.clone(), Term::Const(if *b { 1 } else { 0 })));
            }
            PatKind::Struct { con, fields } => {
                for f in fields {
                    let ft = self.app(AppKey::Field(*con, f.index), vec![val.clone()]);
                    self.assume_pattern(&f.pattern, &ft, subst, state);
                }
            }
            PatKind::Variant {
                con,
                variant,
                fields,
            } => {
                let mut payload_terms = Vec::with_capacity(fields.len());
                for f in fields {
                    let ft = self.fresh_var();
                    self.assume_pattern(&f.pattern, &ft, subst, state);
                    payload_terms.push(ft);
                }
                let ctor = self.app(
                    AppKey::EnumVariant(*con, variant.index() as u32),
                    payload_terms,
                );
                state.assume(Fact::Eq(val.clone(), ctor));
                // Special case: matching `.Some(_)` on `xs.get(i)` proves `0 <= i < xs.length()`.
                if *con == buri_semantics::compiler::semantics::types::TyConId::OPTION
                    && *variant == buri_semantics::compiler::semantics::types::VariantId::SOME
                {
                    if let Term::App(id, args) = val {
                        let get_id = self.app_id(AppKey::ArrayGet);
                        if *id == get_id {
                            if let (Some(arr), Some(idx)) = (args.first(), args.get(1)) {
                                let len = self.app(AppKey::ArrayLen, vec![arr.clone()]);
                                state.assume(Fact::Le(Term::Const(0), idx.clone()));
                                state.assume(Fact::Lt(idx.clone(), len));
                            }
                        }
                    }
                }
            }
            PatKind::Array { elems, rest, .. } => {
                let len = self.app(AppKey::ArrayLen, vec![val.clone()]);
                let n = elems.len() as i128;
                if rest.is_open() {
                    state.assume(Fact::Le(Term::Const(n), len));
                } else {
                    state.assume(Fact::Eq(len, Term::Const(n)));
                }
                for (i, ep) in elems.iter().enumerate() {
                    let elem_t =
                        self.app(AppKey::ArrayAt, vec![val.clone(), Term::Const(i as i128)]);
                    self.assume_pattern(ep, &elem_t, subst, state);
                }
            }
            PatKind::Tuple(elems) => {
                for (i, ep) in elems.iter().enumerate() {
                    let elem_t = self.app(AppKey::TupleIndex(i as u32), vec![val.clone()]);
                    self.assume_pattern(ep, &elem_t, subst, state);
                }
            }
            _ => {}
        }
    }

    fn fail(&mut self, span: Span, obligation: String, state: &State, hint_term: Option<&Term>) {
        let mut d = Diagnostic::templated("verification-failed", span);
        d.bind("obligation", obligation);
        if let Some(t) = hint_term {
            if let Some(desc) = state.describe_term(t) {
                d.notes.push(format!("known bounds at this site: {desc}"));
            }
        }
        self.diags.push(d);
    }

    fn verify_stmt(&mut self, s: &Stmt, subst: &mut HashMap<LocalId, Term>, state: &mut State) {
        match s {
            Stmt::Let { pattern, value, .. } => {
                let val_t = self.verify_expr(value, subst, state);
                self.assume_pattern(pattern, &val_t, subst, state);
            }
            Stmt::Expr(e) => {
                let _ = self.verify_expr(e, subst, state);
            }
        }
    }

    /// Walk and verify an executable expression, returning the symbolic [`Term`]
    /// representing its result value.
    fn verify_expr(
        &mut self,
        expr: &Expr,
        subst: &mut HashMap<LocalId, Term>,
        state: &mut State,
    ) -> Term {
        if state.is_unreachable() {
            return self.fresh_var();
        }
        match &expr.kind {
            ExprKind::Int(m, neg) => {
                if let Ok(raw) = i128::try_from(m.get()) {
                    if let Some(v) = if *neg { raw.checked_neg() } else { Some(raw) } {
                        return Term::Const(v);
                    }
                }
                self.fresh_var()
            }
            ExprKind::Bool(b) => Term::Const(if *b { 1 } else { 0 }),
            ExprKind::Local(l) => subst
                .get(l)
                .cloned()
                .unwrap_or_else(|| Term::Var(l.index() as u32)),
            ExprKind::Block { stmts, tail } => {
                for s in stmts {
                    self.verify_stmt(s, subst, state);
                }
                match tail {
                    Some(t) => self.verify_expr(t, subst, state),
                    None => self.fresh_var(),
                }
            }
            ExprKind::If { cond, then, else_ } => {
                let _ = self.verify_expr(cond, subst, state);
                let res = self.fresh_var();

                let mut s_then = state.clone();
                let mut sub_then = subst.clone();
                self.assume_bool(cond, true, &sub_then, &mut s_then);
                let t_then = self.verify_expr(then, &mut sub_then, &mut s_then);

                let mut s_else = state.clone();
                let mut sub_else = subst.clone();
                self.assume_bool(cond, false, &sub_else, &mut s_else);
                let t_else = self.verify_expr(else_, &mut sub_else, &mut s_else);

                // Join interval bounds of `t_then` and `t_else` onto `res` (keeps
                // sequential `if` chains linear rather than 2^k).
                match (s_then.is_unreachable(), s_else.is_unreachable()) {
                    (true, false) => {
                        state.assume(Fact::Eq(res.clone(), t_else));
                    }
                    (false, true) => {
                        state.assume(Fact::Eq(res.clone(), t_then));
                    }
                    (false, false) => {
                        if let (Some((lo1, _)), Some((lo2, _))) =
                            (s_then.eval_lo(&t_then), s_else.eval_lo(&t_else))
                        {
                            state.assume(Fact::Le(Term::Const(lo1.min(lo2)), res.clone()));
                        }
                        if let (Some((hi1, _)), Some((hi2, _))) =
                            (s_then.eval_hi(&t_then), s_else.eval_hi(&t_else))
                        {
                            state.assume(Fact::Le(res.clone(), Term::Const(hi1.max(hi2))));
                        }
                        if t_then == t_else {
                            state.assume(Fact::Eq(res.clone(), t_then));
                        }
                    }
                    (true, true) => {}
                }
                self.assume_struct_invariants(&expr.ty, &res, state);
                res
            }
            ExprKind::Match { scrutinee, arms } => {
                let scrut_t = self.verify_expr(scrutinee, subst, state);
                let res = self.fresh_var();
                let mut joined_lo: Option<i128> = None;
                let mut joined_hi: Option<i128> = None;
                let mut any_live = false;
                let mut all_have_lo = true;
                let mut all_have_hi = true;

                for arm in arms {
                    let mut arm_state = state.clone();
                    let mut arm_sub = subst.clone();
                    self.assume_pattern(&arm.pattern, &scrut_t, &mut arm_sub, &mut arm_state);
                    if let Some(g) = &arm.guard {
                        let _ = self.verify_expr(g, &mut arm_sub, &mut arm_state);
                        self.assume_bool(g, true, &arm_sub, &mut arm_state);
                    }
                    if arm_state.is_unreachable() {
                        self.out.dead_arms.insert(arm.span);
                        continue;
                    }
                    any_live = true;
                    let t_arm = self.verify_expr(&arm.body, &mut arm_sub, &mut arm_state);
                    match arm_state.eval_lo(&t_arm) {
                        Some((v, _)) => {
                            joined_lo = Some(joined_lo.map_or(v, |prev| prev.min(v)));
                        }
                        None => all_have_lo = false,
                    }
                    match arm_state.eval_hi(&t_arm) {
                        Some((v, _)) => {
                            joined_hi = Some(joined_hi.map_or(v, |prev| prev.max(v)));
                        }
                        None => all_have_hi = false,
                    }
                }
                if any_live {
                    if all_have_lo {
                        if let Some(lo) = joined_lo {
                            state.assume(Fact::Le(Term::Const(lo), res.clone()));
                        }
                    }
                    if all_have_hi {
                        if let Some(hi) = joined_hi {
                            state.assume(Fact::Le(res.clone(), Term::Const(hi)));
                        }
                    }
                }
                self.assume_struct_invariants(&expr.ty, &res, state);
                res
            }
            ExprKind::Prim { op, prim, args } => {
                let [lhs, rhs] = &**args;
                let lt = self.verify_expr(lhs, subst, state);
                let rt = self.verify_expr(rhs, subst, state);
                if !prim.is_integer() {
                    return self.fresh_var();
                }
                match op {
                    PrimOp::Div | PrimOp::Rem => {
                        let non_zero = state.prove(&Fact::Ne(rt.clone(), Term::Const(0))).is_some();
                        let no_min_neg1 = !prim.is_signed()
                            || state
                                .prove(&Fact::Ne(rt.clone(), Term::Const(-1)))
                                .is_some()
                            || state.prove_le(&Term::Const(0), &lt).is_some();
                        if non_zero && no_min_neg1 {
                            self.out.safe_divs.insert(expr.span);
                        }
                        if *op == PrimOp::Div {
                            let res = Term::tdiv(lt.clone(), rt.clone());
                            // Record non-negativity / shrinking if provable.
                            if let (Some(p_nn), Some(p_pos)) = (
                                state.prove_le(&Term::Const(0), &lt),
                                state.prove_le(&Term::Const(1), &rt),
                            ) {
                                state.record(
                                    Fact::Le(Term::Const(0), res.clone()),
                                    cert::Proof::TDivNonNeg {
                                        a_nn: Box::new(p_nn),
                                        b_pos: Box::new(p_pos),
                                    },
                                );
                            }
                            if let (Some(p_pos), Some(p_ge2)) = (
                                state.prove_le(&Term::Const(1), &lt),
                                state.prove_le(&Term::Const(2), &rt),
                            ) {
                                state.record(
                                    Fact::Lt(res.clone(), lt),
                                    cert::Proof::TDivShrink {
                                        a_pos: Box::new(p_pos),
                                        b_ge2: Box::new(p_ge2),
                                    },
                                );
                            }
                            res
                        } else {
                            // `a % b` with `0 <= a` and `0 < b` satisfies `0 <= a % b < b`.
                            let res = self.app(AppKey::Mod, vec![lt.clone(), rt.clone()]);
                            if state.prove_le(&Term::Const(0), &lt).is_some()
                                && state.prove_lt(&Term::Const(0), &rt).is_some()
                            {
                                state.assume(Fact::Le(Term::Const(0), res.clone()));
                                state.assume(Fact::Lt(res.clone(), rt));
                            }
                            res
                        }
                    }
                    PrimOp::Add => {
                        let res = Term::add(lt, rt);
                        self.record_opportunistic_no_overflow(expr.span, *prim, &res, state);
                        res
                    }
                    PrimOp::Sub => {
                        let res = Term::sub(lt, rt);
                        self.record_opportunistic_no_overflow(expr.span, *prim, &res, state);
                        res
                    }
                    PrimOp::Mul => {
                        let res = Term::mul(lt, rt);
                        self.record_opportunistic_no_overflow(expr.span, *prim, &res, state);
                        res
                    }
                    _ => self.fresh_var(),
                }
            }
            ExprKind::Unary { op, prim, arg } => {
                let at = self.verify_expr(arg, subst, state);
                if *op == typed::UnaryOp::Neg && prim.prim().is_integer() {
                    Term::sub(Term::Const(0), at)
                } else {
                    self.fresh_var()
                }
            }
            ExprKind::And { lhs, rhs } => {
                let _ = self.verify_expr(lhs, subst, state);
                let mut s_rhs = state.clone();
                let mut sub_rhs = subst.clone();
                self.assume_bool(lhs, true, &sub_rhs, &mut s_rhs);
                let _ = self.verify_expr(rhs, &mut sub_rhs, &mut s_rhs);
                self.fresh_var()
            }
            ExprKind::Or { lhs, rhs } => {
                let _ = self.verify_expr(lhs, subst, state);
                let mut s_rhs = state.clone();
                let mut sub_rhs = subst.clone();
                self.assume_bool(lhs, false, &sub_rhs, &mut s_rhs);
                let _ = self.verify_expr(rhs, &mut sub_rhs, &mut s_rhs);
                self.fresh_var()
            }
            ExprKind::StructLit { con, fields, .. } => {
                let mut fterms = Vec::with_capacity(fields.len());
                for f in fields {
                    fterms.push(self.verify_expr(f, subst, state));
                }
                let val = self.app(AppKey::StructCtor(*con), fterms.clone());
                for (i, ft) in fterms.iter().enumerate() {
                    let proj =
                        self.app(AppKey::Field(*con, FieldId::declared(i)), vec![val.clone()]);
                    state.assume(Fact::Eq(proj, ft.clone()));
                }
                self.check_struct_invariants(*con, &val, expr.span, state);
                val
            }
            ExprKind::StructUpdate { con, base, updates } => {
                let base_t = self.verify_expr(base, subst, state);
                let mut updated: HashMap<FieldId, Term> = HashMap::new();
                for (fid, val_e) in updates {
                    let vt = self.verify_expr(val_e, subst, state);
                    updated.insert(*fid, vt);
                }
                let val = self.fresh_var();
                let field_count = self.checked.tables.tycon(*con).fields().len();
                for i in 0..field_count {
                    let fid = FieldId::declared(i);
                    let new_proj = self.app(AppKey::Field(*con, fid), vec![val.clone()]);
                    let rhs = match updated.get(&fid) {
                        Some(vt) => vt.clone(),
                        None => self.app(AppKey::Field(*con, fid), vec![base_t.clone()]),
                    };
                    state.assume(Fact::Eq(new_proj, rhs));
                }
                self.check_struct_invariants(*con, &val, expr.span, state);
                val
            }
            ExprKind::Field { base, index } => {
                let bt = self.verify_expr(base, subst, state);
                if let Some(con) = self.struct_con_of(&base.ty) {
                    self.app(AppKey::Field(con, *index), vec![bt])
                } else {
                    self.fresh_var()
                }
            }
            ExprKind::TupleIndex { base, index } => {
                let bt = self.verify_expr(base, subst, state);
                self.app(AppKey::TupleIndex(index.index() as u32), vec![bt])
            }
            ExprKind::CallFn { func, args } => {
                let mut arg_terms = Vec::with_capacity(args.len());
                for a in args {
                    arg_terms.push(self.verify_expr(a, subst, state));
                }
                let callee = func.id;

                // 1. Check callee's `requires` clauses.
                let mut all_req_ok = true;
                if let Some(fc) = self.checked.fn_contracts.get(&callee).cloned() {
                    let mut csub = HashMap::new();
                    for (pl, at) in fc.params.iter().zip(arg_terms.iter()) {
                        csub.insert(*pl, at.clone());
                    }
                    for req in &fc.requires {
                        if !self.prove_bool_expr(&req.expr, &csub, state) {
                            all_req_ok = false;
                            let cname = &self.checked.tables.fn_info(callee).name;
                            self.fail(
                                expr.span,
                                format!("precondition of `{cname}`"),
                                state,
                                arg_terms.get(1).or_else(|| arg_terms.first()),
                            );
                        }
                    }
                }

                // 2. If calling `core/list.at`, check bounds directly and mark unchecked load!
                if self.is_array_fn(callee, "at") {
                    if let (Some(arr), Some(idx)) =
                        (arg_terms.first().cloned(), arg_terms.get(1).cloned())
                    {
                        let len = self.app(AppKey::ArrayLen, vec![arr.clone()]);
                        state.assume(Fact::Le(Term::Const(0), len.clone()));
                        let ok_lo = state
                            .prove(&Fact::Le(Term::Const(0), idx.clone()))
                            .is_some();
                        let ok_hi = state.prove(&Fact::Lt(idx.clone(), len)).is_some();
                        if ok_lo && ok_hi && all_req_ok {
                            self.out.unchecked_at.insert(expr.span);
                        } else if all_req_ok {
                            // `list.at` without explicit contract in base still requires bounds!
                            self.fail(
                                expr.span,
                                "array index in bounds (`0 <= index && index < length`)"
                                    .to_string(),
                                state,
                                Some(&idx),
                            );
                        }
                        let res = self.app(AppKey::ArrayAt, vec![arr, idx.clone()]);
                        self.trigger_quants_for(&idx, state);
                        self.assume_struct_invariants(&expr.ty, &res, state);
                        return res;
                    }
                }

                // 3. Recursive call termination check (`recurses` + `terminates`).
                if callee == self.fid {
                    self.check_recursive_call(&arg_terms, expr.span, subst, state);
                }

                // 4. Produce result term and assume callee's `ensures` + struct invariants.
                let res = if self.is_array_fn(callee, "length") || self.is_str_fn(callee, "length")
                {
                    if let Some(recv) = arg_terms.first().cloned() {
                        let len = self.app(AppKey::ArrayLen, vec![recv]);
                        state.assume(Fact::Le(Term::Const(0), len.clone()));
                        len
                    } else {
                        self.fresh_var()
                    }
                } else if self.is_array_fn(callee, "get") {
                    if let (Some(arr), Some(idx)) =
                        (arg_terms.first().cloned(), arg_terms.get(1).cloned())
                    {
                        self.app(AppKey::ArrayGet, vec![arr, idx])
                    } else {
                        self.fresh_var()
                    }
                } else {
                    let info = self.checked.tables.fn_info(callee);
                    let pure_args: Vec<Term> = arg_terms
                        .iter()
                        .zip(info.params.iter())
                        .filter(|(_, p)| {
                            p.role != buri_semantics::compiler::semantics::types::ParamRole::Ctx
                        })
                        .map(|(t, _)| t.clone())
                        .collect();
                    self.app(AppKey::Fn(callee), pure_args)
                };

                if let Some(fc) = self.checked.fn_contracts.get(&callee).cloned() {
                    let mut csub = HashMap::new();
                    for (pl, at) in fc.params.iter().zip(arg_terms.iter()) {
                        csub.insert(*pl, at.clone());
                    }
                    if let Some(rl) = fc.ret_local {
                        csub.insert(rl, res.clone());
                    }
                    for ens in &fc.ensures {
                        self.assume_bool(&ens.expr, true, &csub, state);
                    }
                }
                self.assume_struct_invariants(&expr.ty, &res, state);
                res
            }
            ExprKind::Index { base, index, .. } => {
                let arr = self.verify_expr(base, subst, state);
                let idx = self.verify_expr(index, subst, state);
                self.app(AppKey::ArrayGet, vec![arr, idx])
            }
            ExprKind::Array { elems, .. } => {
                let arr = self.fresh_var();
                let len = self.app(AppKey::ArrayLen, vec![arr.clone()]);
                state.assume(Fact::Eq(len, Term::Const(elems.len() as i128)));
                for (i, e) in elems.iter().enumerate() {
                    let et = self.verify_expr(e, subst, state);
                    let at_i = self.app(AppKey::ArrayAt, vec![arr.clone(), Term::Const(i as i128)]);
                    state.assume(Fact::Eq(at_i, et));
                }
                arr
            }
            ExprKind::Tuple(elems) => {
                let tup = self.fresh_var();
                for (i, e) in elems.iter().enumerate() {
                    let et = self.verify_expr(e, subst, state);
                    let proj = self.app(AppKey::TupleIndex(i as u32), vec![tup.clone()]);
                    state.assume(Fact::Eq(proj, et));
                }
                tup
            }
            ExprKind::EnumLit {
                con, variant, args, ..
            } => {
                let mut targs = Vec::with_capacity(args.len());
                for a in args {
                    targs.push(self.verify_expr(a, subst, state));
                }
                self.app(AppKey::EnumVariant(*con, variant.index() as u32), targs)
            }
            ExprKind::Lambda { params, body, .. } => {
                // Verify the lambda body assuming struct invariants on its params.
                let mut l_state = state.clone();
                let mut l_sub = subst.clone();
                let fn_body = self.checked.bodies.get(&self.fid);
                for &p in params {
                    let pt = Term::Var(p.index() as u32);
                    l_sub.insert(p, pt.clone());
                    if let Some(fb) = fn_body {
                        let pty = fb.locals.get(p).ty;
                        self.assume_struct_invariants(&pty, &pt, &mut l_state);
                    }
                }
                let _ = self.verify_expr(body, &mut l_sub, &mut l_state);
                self.fresh_var()
            }
            ExprKind::CallValue { callee, args } => {
                let _ = self.verify_expr(callee, subst, state);
                for a in args {
                    let _ = self.verify_expr(a, subst, state);
                }
                self.fresh_var()
            }
            ExprKind::CallTrait { args, .. } | ExprKind::Intrinsic { args, .. } => {
                for a in args {
                    let _ = self.verify_expr(a, subst, state);
                }
                self.fresh_var()
            }
            ExprKind::Try { base, .. } => {
                let _ = self.verify_expr(base, subst, state);
                let res = self.fresh_var();
                self.assume_struct_invariants(&expr.ty, &res, state);
                res
            }
            ExprKind::Template { parts } => {
                for p in parts {
                    if let typed::TemplatePart::Hole(h)
                    | typed::TemplatePart::Shown { value: h, .. } = p
                    {
                        let _ = self.verify_expr(h, subst, state);
                    }
                }
                self.fresh_var()
            }
            ExprKind::CtxLit { bindings, .. } => {
                for (_, e) in bindings {
                    let _ = self.verify_expr(e, subst, state);
                }
                self.fresh_var()
            }
            _ => self.fresh_var(),
        }
    }

    fn check_struct_invariants(&mut self, con: TyConId, val: &Term, span: Span, state: &mut State) {
        let Some(invs) = self.checked.struct_invariants.get(&con).cloned() else {
            return;
        };
        let Some(self_local) = invs.self_local else {
            return;
        };
        let mut isub = HashMap::new();
        isub.insert(self_local, val.clone());
        let sname = self.checked.tables.tycon(con).name.clone();
        for clause in &invs.clauses {
            if !self.prove_bool_expr(&clause.expr, &isub, state) {
                self.fail(span, format!("invariant of struct `{sname}`"), state, None);
            }
        }
    }

    /// Opportunistically record proven non-overflowing integer operations so
    /// `--release` LLVM can emit `nsw`/`nuw` without rejecting ordinary code.
    /// Check `ensures` clauses on the return value of `expr`, splitting across
    /// tail `if`, `match`, and `block` branches so each branch uses its own
    /// path-sensitive facts (e.g. `clamp`, `abs`, `min`, `max`).
    fn verify_return_expr(
        &mut self,
        expr: &Expr,
        subst: &mut HashMap<LocalId, Term>,
        state: &mut State,
        fc: &buri_semantics::compiler::semantics::typed::FnContracts,
        body_params: &[LocalId],
    ) {
        if state.is_unreachable() {
            return;
        }
        match &expr.kind {
            ExprKind::Block { stmts, tail } => {
                for s in stmts {
                    self.verify_stmt(s, subst, state);
                }
                if let Some(t) = tail {
                    self.verify_return_expr(t, subst, state, fc, body_params);
                } else {
                    let res = self.fresh_var();
                    self.check_ensures(&res, state, fc, body_params);
                }
            }
            ExprKind::If { cond, then, else_ } => {
                let _ = self.verify_expr(cond, subst, state);
                let mut s_then = state.clone();
                let mut sub_then = subst.clone();
                self.assume_bool(cond, true, &sub_then, &mut s_then);
                if !s_then.is_unreachable() {
                    self.verify_return_expr(then, &mut sub_then, &mut s_then, fc, body_params);
                }
                let mut s_else = state.clone();
                let mut sub_else = subst.clone();
                self.assume_bool(cond, false, &sub_else, &mut s_else);
                if !s_else.is_unreachable() {
                    self.verify_return_expr(else_, &mut sub_else, &mut s_else, fc, body_params);
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                let scrut_t = self.verify_expr(scrutinee, subst, state);
                for arm in arms {
                    let mut arm_state = state.clone();
                    let mut arm_sub = subst.clone();
                    self.assume_pattern(&arm.pattern, &scrut_t, &mut arm_sub, &mut arm_state);
                    if let Some(g) = &arm.guard {
                        let _ = self.verify_expr(g, &mut arm_sub, &mut arm_state);
                        self.assume_bool(g, true, &arm_sub, &mut arm_state);
                    }
                    if arm_state.is_unreachable() {
                        self.out.dead_arms.insert(arm.span);
                        continue;
                    }
                    self.verify_return_expr(
                        &arm.body,
                        &mut arm_sub,
                        &mut arm_state,
                        fc,
                        body_params,
                    );
                }
            }
            _ => {
                let res = self.verify_expr(expr, subst, state);
                self.check_ensures(&res, state, fc, body_params);
            }
        }
    }

    fn check_ensures(
        &mut self,
        result_term: &Term,
        state: &mut State,
        fc: &buri_semantics::compiler::semantics::typed::FnContracts,
        body_params: &[LocalId],
    ) {
        let mut csub = HashMap::new();
        for (cl, bl) in fc.params.iter().zip(body_params.iter()) {
            csub.insert(*cl, Term::Var(bl.index() as u32));
        }
        if let Some(rl) = fc.ret_local {
            csub.insert(rl, result_term.clone());
        }
        for ens in &fc.ensures {
            if !self.prove_bool_expr(&ens.expr, &csub, state) {
                let fname = self.checked.tables.fn_info(self.fid).name.clone();
                self.fail(
                    ens.span,
                    format!("postcondition (`ensures`) of `{fname}`"),
                    state,
                    Some(result_term),
                );
            }
        }
    }

    fn record_opportunistic_no_overflow(
        &mut self,
        span: Span,
        prim: Prim,
        term: &Term,
        state: &State,
    ) {
        let Some((min_v, max_v)) = int_prim_range(prim) else {
            return;
        };
        let ok_lo = state
            .prove(&Fact::Le(Term::Const(min_v), term.clone()))
            .is_some();
        let ok_hi = state
            .prove(&Fact::Le(term.clone(), Term::Const(max_v)))
            .is_some();
        if ok_lo && ok_hi {
            self.out.no_overflow.insert(span);
        }
    }

    fn check_recursive_call(
        &mut self,
        arg_terms: &[Term],
        span: Span,
        subst: &HashMap<LocalId, Term>,
        state: &mut State,
    ) {
        let Some(fc) = self.checked.fn_contracts.get(&self.fid).cloned() else {
            return;
        };
        let (Some(rec), Some(term_cl)) = (&fc.recurses, &fc.terminates) else {
            return;
        };
        let mut next_sub = HashMap::new();
        for (pl, at) in fc.params.iter().zip(arg_terms.iter()) {
            next_sub.insert(*pl, at.clone());
        }
        // Build `cur_sub` mapping contract param locals to current function params.
        let mut cur_sub = HashMap::new();
        if let Some(body) = self.checked.bodies.get(&self.fid) {
            for (cl, bl) in fc.params.iter().zip(body.params.iter()) {
                let bt = subst
                    .get(bl)
                    .cloned()
                    .unwrap_or_else(|| Term::Var(bl.index() as u32));
                cur_sub.insert(*cl, bt);
            }
        }

        // 1. Must not recurse when `terminates` condition already holds.
        if !self.prove_negated_bool_expr(&term_cl.expr, &cur_sub, state) {
            self.fail(
                span,
                "recursive call is unreachable when `terminates` holds".to_string(),
                state,
                None,
            );
        }

        // 2. Measure strictly moves in the declared direction.
        let (Some(cur_m), Some(next_m)) = (
            self.expr_to_term(&rec.expr, &cur_sub, state),
            self.expr_to_term(&rec.expr, &next_sub, state),
        ) else {
            self.fail(span, "`recurses` measure progress".to_string(), state, None);
            return;
        };
        let step_goal = match rec.dir {
            RecurseDir::Increases => Fact::Lt(cur_m.clone(), next_m.clone()),
            RecurseDir::Decreases => Fact::Lt(next_m.clone(), cur_m.clone()),
        };
        if state.prove(&step_goal).is_none() {
            let dir_word = match rec.dir {
                RecurseDir::Increases => "increases",
                RecurseDir::Decreases => "decreases",
            };
            self.fail(
                span,
                format!("`recurses` measure strictly {dir_word}"),
                state,
                Some(&cur_m),
            );
            return;
        }

        // 3. Bound in `terminates` is approached without moving away or being skipped.
        if let ExprKind::Prim { op, args, .. } = &term_cl.expr.kind {
            let [lhs, rhs] = &**args;
            if let (Some(cl), Some(cr), Some(nl), Some(nr)) = (
                self.expr_to_term(lhs, &cur_sub, state),
                self.expr_to_term(rhs, &cur_sub, state),
                self.expr_to_term(lhs, &next_sub, state),
                self.expr_to_term(rhs, &next_sub, state),
            ) {
                // Check gap shrinks & stays bounded (handles both `==` with `requires` and `<=`/`>=`).
                let bound_ok = match rec.dir {
                    RecurseDir::Increases => {
                        // Look for ceiling `bound` where `cur_m < bound` and `next_bound <= bound`.
                        let c1 = state.prove(&Fact::Lt(cur_m.clone(), cr.clone())).is_some()
                            && state.prove(&Fact::Le(nr.clone(), cr.clone())).is_some();
                        let c2 = state.prove(&Fact::Lt(cur_m.clone(), cl.clone())).is_some()
                            && state.prove(&Fact::Le(nl.clone(), cl.clone())).is_some();
                        c1 || c2
                    }
                    RecurseDir::Decreases => {
                        // Look for floor `bound` where `bound < cur_m` and `bound <= next_bound`,
                        // OR `cur_m > 0` when `terminates (hi == lo)` with `cur_m = hi - lo`.
                        let c1 = state.prove(&Fact::Lt(cr.clone(), cur_m.clone())).is_some()
                            && state.prove(&Fact::Le(cr.clone(), nr.clone())).is_some();
                        let c2 = state.prove(&Fact::Lt(cl.clone(), cur_m.clone())).is_some()
                            && state.prove(&Fact::Le(cl.clone(), nl.clone())).is_some();
                        let c0 = matches!(op, PrimOp::Eq | PrimOp::Le | PrimOp::Ge)
                            && state
                                .prove(&Fact::Lt(Term::Const(0), cur_m.clone()))
                                .is_some();
                        c1 || c2 || c0
                    }
                };
                if !bound_ok {
                    self.fail(
                        span,
                        "termination bound is approached without skipping or moving away"
                            .to_string(),
                        state,
                        Some(&cur_m),
                    );
                }
            }
        }
    }
}

fn int_prim_range(p: Prim) -> Option<(i128, i128)> {
    match p {
        Prim::I8 => Some((i8::MIN as i128, i8::MAX as i128)),
        Prim::I16 => Some((i16::MIN as i128, i16::MAX as i128)),
        Prim::I32 => Some((i32::MIN as i128, i32::MAX as i128)),
        Prim::I64 => Some((i64::MIN as i128, i64::MAX as i128)),
        Prim::I128 => Some((i128::MIN, i128::MAX)),
        Prim::U8 => Some((0, u8::MAX as i128)),
        Prim::U16 => Some((0, u16::MAX as i128)),
        Prim::U32 => Some((0, u32::MAX as i128)),
        Prim::U64 => Some((0, u64::MAX as i128)),
        Prim::U128 => None,
        _ => None,
    }
}

/// Verify one function body against its contracts and obligations.
pub fn verify_fn(checked: &Checked, fid: FnId) -> (VerifiedFn, Vec<Diagnostic>) {
    let Some(body) = checked.bodies.get(&fid) else {
        return (VerifiedFn::default(), Vec::new());
    };
    if !body.needs_verify {
        return (VerifiedFn::default(), Vec::new());
    }

    let mut v = FnVerifier::new(checked, fid, body.locals.len());
    let mut state = State::new();
    let mut subst: HashMap<LocalId, Term> = HashMap::new();

    // Bind function parameters and assume struct invariants & non-negative lengths.
    for &p in &body.params {
        let pt = Term::Var(p.index() as u32);
        subst.insert(p, pt.clone());
        let pty = body.locals.get(p).ty;
        v.assume_struct_invariants(&pty, &pt, &mut state);
        if matches!(pty.kind(), TyKind::Array(_))
            || matches!(pty.kind(), TyKind::Con(c, _) if matches!(checked.tables.tycon(*c).def, TyDef::Prim(Prim::Str)))
        {
            let len = v.app(AppKey::ArrayLen, vec![pt]);
            state.assume(Fact::Le(Term::Const(0), len));
        }
    }

    // Assume this function's own `requires` clauses.
    let contracts = checked.fn_contracts.get(&fid).cloned();
    if let Some(fc) = &contracts {
        let mut csub = HashMap::new();
        for (cl, bl) in fc.params.iter().zip(body.params.iter()) {
            csub.insert(*cl, Term::Var(bl.index() as u32));
        }
        for req in &fc.requires {
            v.assume_bool(&req.expr, true, &csub, &mut state);
        }
    }

    // Walk and verify the function body (checking `ensures` branch-sensitively
    // across tail `if`/`match`/`block` expressions).
    if let Some(fc) = contracts.as_ref().filter(|fc| !fc.ensures.is_empty()) {
        v.verify_return_expr(&body.expr, &mut subst, &mut state, fc, &body.params);
    } else {
        let _ = v.verify_expr(&body.expr, &mut subst, &mut state);
    }

    (v.out, v.diags)
}
