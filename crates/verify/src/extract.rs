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
    body: &'a typed::Body,
    /// Map from `AppKey` to dense `u32` symbol id for `Term::App`.
    app_ids: HashMap<AppKey, u32>,
    next_app: u32,
    next_var: u32,
    /// Active quantified facts (from `requires` or callee `ensures`).
    quants: Vec<QuantFact>,
    /// Guards against re-entrant quantifier instantiation when a quantifier
    /// body itself mentions `xs.at(k)`.
    in_trigger: bool,
    /// Verified optimization spans validated by `cert::check`.
    out: VerifiedFn,
    /// Diagnostics emitted for this function.
    diags: Vec<Diagnostic>,
}

impl<'a> FnVerifier<'a> {
    fn new(checked: &'a Checked, fid: FnId, body: &'a typed::Body) -> Self {
        FnVerifier {
            checked,
            fid,
            body,
            app_ids: HashMap::new(),
            next_app: 1,
            next_var: (body.locals.len() as u32).saturating_add(16),
            quants: Vec::new(),
            in_trigger: false,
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

    fn is_len_fn(&self, fid: FnId) -> bool {
        self.is_array_fn(fid, "length") || self.is_str_fn(fid, "length")
    }

    fn is_empty_fn(&self, fid: FnId) -> bool {
        self.is_array_fn(fid, "isEmpty") || self.is_str_fn(fid, "isEmpty")
    }

    fn is_array_fn(&self, fid: FnId, name: &str) -> bool {
        let info = self.checked.tables.fn_info(fid);
        self.checked.list_module == Some(info.module) && info.name == name
    }

    fn is_str_fn(&self, fid: FnId, name: &str) -> bool {
        let info = self.checked.tables.fn_info(fid);
        self.checked.str_module == Some(info.module) && info.name == name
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
            ExprKind::Int(m, neg) => int_lit_i128(m.get(), *neg).map(Term::Const),
            ExprKind::Bool(b) => Some(Term::Const(i128::from(*b))),
            ExprKind::Local(l) => subst
                .get(l)
                .cloned()
                .or_else(|| Some(Term::Var(l.index() as u32))),
            ExprKind::Prim { op, prim, args } => {
                let [lhs, rhs] = &**args;
                let lt = self.expr_to_term(lhs, subst, state)?;
                let rt = self.expr_to_term(rhs, subst, state)?;
                match (prim.is_integer(), op) {
                    (true, PrimOp::Add) => Some(Term::add(lt, rt)),
                    (true, PrimOp::Sub) => Some(Term::sub(lt, rt)),
                    (true, PrimOp::Mul) => Some(Term::mul(lt, rt)),
                    (true, PrimOp::Div) => Some(Term::tdiv(lt, rt)),
                    (true, PrimOp::Rem) => Some(self.app(AppKey::Mod, vec![lt, rt])),
                    _ => None,
                }
            }
            ExprKind::Unary {
                op: typed::UnaryOp::Neg,
                prim,
                arg,
            } => {
                let at = self.expr_to_term(arg, subst, state)?;
                prim.prim()
                    .is_integer()
                    .then(|| Term::sub(Term::Const(0), at))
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
                match targs.as_slice() {
                    [recv] if self.is_len_fn(func.id) => {
                        let len = self.app(AppKey::ArrayLen, vec![recv.clone()]);
                        state.assume(Fact::Le(Term::Const(0), len.clone()));
                        return Some(len);
                    }
                    [arr, idx] if self.is_array_fn(func.id, "at") => {
                        let res = self.app(AppKey::ArrayAt, vec![arr.clone(), idx.clone()]);
                        self.trigger_quants_for(idx, state);
                        return Some(res);
                    }
                    [arr, idx] if self.is_array_fn(func.id, "get") => {
                        return Some(self.app(AppKey::ArrayGet, vec![arr.clone(), idx.clone()]));
                    }
                    _ => {}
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
            ExprKind::CallFn { func, args } if self.is_empty_fn(func.id) => {
                if let Some(recv) = args
                    .first()
                    .and_then(|a0| self.expr_to_term(a0, subst, state))
                {
                    let len = self.app(AppKey::ArrayLen, vec![recv]);
                    state.assume(Fact::Le(Term::Const(0), len.clone()));
                    let fact = if truth {
                        Fact::Eq(len, Term::Const(0))
                    } else {
                        Fact::Lt(Term::Const(0), len)
                    };
                    state.assume(fact);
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
        if self.in_trigger || self.quants.is_empty() {
            return;
        }
        self.in_trigger = true;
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
        self.in_trigger = false;
    }

    /// Try to prove a boolean contract expression `expr` under `subst` in `state`.
    /// Returns `true` iff every atomic obligation inside `expr` passes `cert::check`.
    fn prove_bool_expr(
        &mut self,
        expr: &Expr,
        subst: &HashMap<LocalId, Term>,
        state: &mut State,
    ) -> bool {
        if let ExprKind::Prim { op, args, .. } = &expr.kind {
            let [lhs, rhs] = &**args;
            if let (Some(lt), Some(rt)) = (
                self.expr_to_term(lhs, subst, state),
                self.expr_to_term(rhs, subst, state),
            ) {
                let goal = match op {
                    PrimOp::Eq => Fact::Eq(lt, rt),
                    PrimOp::Ne => Fact::Ne(lt, rt),
                    PrimOp::Lt => Fact::Lt(lt, rt),
                    PrimOp::Le => Fact::Le(lt, rt),
                    PrimOp::Gt => Fact::Lt(rt, lt),
                    PrimOp::Ge => Fact::Le(rt, lt),
                    _ => return state.is_unreachable(),
                };
                return state.prove(&goal).is_some();
            }
            return state.is_unreachable();
        }
        if state.is_unreachable() {
            return true;
        }
        match &expr.kind {
            ExprKind::Bool(true) => true,
            ExprKind::Bool(false) => false,
            ExprKind::Block { stmts, tail } if stmts.is_empty() => tail
                .as_deref()
                .is_some_and(|t| self.prove_bool_expr(t, subst, state)),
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
            ExprKind::CallFn { func, args } if self.is_empty_fn(func.id) => match args.as_slice() {
                [a0] => self.expr_to_term(a0, subst, state).is_some_and(|recv| {
                    let len = self.app(AppKey::ArrayLen, vec![recv]);
                    state.prove(&Fact::Eq(len, Term::Const(0))).is_some()
                }),
                _ => false,
            },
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
        let mut sub = HashMap::new();
        sub.insert(invs.self_local, val.clone());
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
                if let Some(v) = int_lit_i128(m.get(), *neg) {
                    state.assume(Fact::Eq(val.clone(), Term::Const(v)));
                }
            }
            PatKind::Bool(b) => {
                state.assume(Fact::Eq(val.clone(), Term::Const(i128::from(*b))));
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
                        if let (true, [arr, idx]) = (*id == get_id, args.as_slice()) {
                            let len = self.app(AppKey::ArrayLen, vec![arr.clone()]);
                            state.assume(Fact::Le(Term::Const(0), idx.clone()));
                            state.assume(Fact::Lt(idx.clone(), len));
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
            ExprKind::Int(m, neg) => int_lit_i128(m.get(), *neg)
                .map(Term::Const)
                .unwrap_or_else(|| self.fresh_var()),
            ExprKind::Bool(b) => Term::Const(i128::from(*b)),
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
                enum BoundJoin {
                    Empty,
                    Bound(i128),
                    Unbounded,
                }
                let scrut_t = self.verify_expr(scrutinee, subst, state);
                let res = self.fresh_var();
                let mut joined_lo = BoundJoin::Empty;
                let mut joined_hi = BoundJoin::Empty;

                for arm in arms {
                    let mut arm_state = state.clone();
                    let mut arm_sub = subst.clone();
                    self.assume_pattern(&arm.pattern, &scrut_t, &mut arm_sub, &mut arm_state);
                    if let Some(g) = &arm.guard {
                        let _ = self.verify_expr(g, &mut arm_sub, &mut arm_state);
                        self.assume_bool(g, true, &arm_sub, &mut arm_state);
                    }
                    if arm_state.is_unreachable() {
                        continue;
                    }
                    let t_arm = self.verify_expr(&arm.body, &mut arm_sub, &mut arm_state);
                    joined_lo = match (joined_lo, arm_state.eval_lo(&t_arm)) {
                        (BoundJoin::Empty, Some((v, _))) => BoundJoin::Bound(v),
                        (BoundJoin::Bound(prev), Some((v, _))) => BoundJoin::Bound(prev.min(v)),
                        _ => BoundJoin::Unbounded,
                    };
                    joined_hi = match (joined_hi, arm_state.eval_hi(&t_arm)) {
                        (BoundJoin::Empty, Some((v, _))) => BoundJoin::Bound(v),
                        (BoundJoin::Bound(prev), Some((v, _))) => BoundJoin::Bound(prev.max(v)),
                        _ => BoundJoin::Unbounded,
                    };
                }
                if let BoundJoin::Bound(lo) = joined_lo {
                    state.assume(Fact::Le(Term::Const(lo), res.clone()));
                }
                if let BoundJoin::Bound(hi) = joined_hi {
                    state.assume(Fact::Le(res.clone(), Term::Const(hi)));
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
                self.verify_int_binop(*op, *prim, lt, rt, expr.span, state)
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
                self.struct_con_of(&base.ty)
                    .map(|con| self.app(AppKey::Field(con, *index), vec![bt]))
                    .unwrap_or_else(|| self.fresh_var())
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
                if let Some(fc) = self.checked.fn_contracts.get(&callee).cloned() {
                    let mut csub = HashMap::new();
                    for (pl, at) in fc.params.iter().zip(arg_terms.iter()) {
                        csub.insert(*pl, at.clone());
                    }
                    for req in &fc.requires {
                        if !self.prove_bool_expr(&req.expr, &csub, state) {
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

                // 2. If calling `core/list.at`, mark unchecked load when bounds are proved.
                if let [arr, idx] = arg_terms.as_slice() {
                    if self.is_array_fn(callee, "at") {
                        let len = self.app(AppKey::ArrayLen, vec![arr.clone()]);
                        state.assume(Fact::Le(Term::Const(0), len.clone()));
                        let ok_lo = state
                            .prove(&Fact::Le(Term::Const(0), idx.clone()))
                            .is_some();
                        let ok_hi = state.prove(&Fact::Lt(idx.clone(), len)).is_some();
                        if ok_lo && ok_hi {
                            self.out.unchecked_at.insert(expr.span);
                        }
                        let res = self.app(AppKey::ArrayAt, vec![arr.clone(), idx.clone()]);
                        self.trigger_quants_for(idx, state);
                        self.assume_struct_invariants(&expr.ty, &res, state);
                        return res;
                    }
                }

                // 3. Recursive call termination check (`recurses` + `terminates`).
                if callee == self.fid {
                    self.check_recursive_call(&arg_terms, expr.span, subst, state);
                }

                // 4. Produce result term and assume callee's `ensures` + struct invariants.
                let res = if self.is_len_fn(callee) {
                    match arg_terms.as_slice() {
                        [recv] => {
                            let len = self.app(AppKey::ArrayLen, vec![recv.clone()]);
                            state.assume(Fact::Le(Term::Const(0), len.clone()));
                            len
                        }
                        _ => self.fresh_var(),
                    }
                } else if self.is_array_fn(callee, "get") {
                    match arg_terms.as_slice() {
                        [arr, idx] => self.app(AppKey::ArrayGet, vec![arr.clone(), idx.clone()]),
                        _ => self.fresh_var(),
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
                for &p in params {
                    let pt = Term::Var(p.index() as u32);
                    l_sub.insert(p, pt.clone());
                    let pty = self.body.locals.get(p).ty;
                    self.assume_struct_invariants(&pty, &pt, &mut l_state);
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
            ExprKind::CallTrait { trait_id, args, .. } => {
                let mut targs = Vec::with_capacity(args.len());
                for a in args {
                    targs.push(self.verify_expr(a, subst, state));
                }
                if let (Some(op), Some(prim), [lt, rt]) = (
                    trait_arith_op(*trait_id),
                    self.int_prim_of(&expr.ty),
                    targs.as_slice(),
                ) {
                    self.verify_int_binop(op, prim, lt.clone(), rt.clone(), expr.span, state)
                } else {
                    self.fresh_var()
                }
            }
            ExprKind::Intrinsic { args, .. } => {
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
            ExprKind::FnRef(callee) => {
                if self.checked.tables.fn_info(callee.id).has_requires {
                    let cname = self.checked.tables.fn_info(callee.id).name.clone();
                    self.fail(
                        expr.span,
                        format!(
                            "precondition of `{cname}` (cannot pass a function with `requires` as a value)"
                        ),
                        state,
                        None,
                    );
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

    fn int_prim_of(&self, ty: &Ty) -> Option<Prim> {
        match ty.kind() {
            TyKind::Con(con, _) => match self.checked.tables.tycon(*con).def {
                TyDef::Prim(p) if p.is_integer() => Some(p),
                _ => None,
            },
            _ => None,
        }
    }

    fn verify_int_binop(
        &mut self,
        op: PrimOp,
        prim: Prim,
        lt: Term,
        rt: Term,
        span: Span,
        state: &mut State,
    ) -> Term {
        match op {
            PrimOp::Div | PrimOp::Rem => {
                let non_zero = state.prove(&Fact::Ne(rt.clone(), Term::Const(0))).is_some();
                let no_min_neg1 = !prim.is_signed()
                    || state
                        .prove(&Fact::Ne(rt.clone(), Term::Const(-1)))
                        .is_some()
                    || state.prove_le(&Term::Const(0), &lt).is_some();
                if non_zero && no_min_neg1 {
                    self.out.safe_divs.insert(span);
                }
                if op == PrimOp::Div {
                    let res = Term::tdiv(lt.clone(), rt.clone());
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
                self.record_opportunistic_no_overflow(span, prim, &res, state);
                res
            }
            PrimOp::Sub => {
                let res = Term::sub(lt, rt);
                self.record_opportunistic_no_overflow(span, prim, &res, state);
                res
            }
            PrimOp::Mul => {
                let res = Term::mul(lt, rt);
                self.record_opportunistic_no_overflow(span, prim, &res, state);
                res
            }
            _ => self.fresh_var(),
        }
    }

    fn check_struct_invariants(&mut self, con: TyConId, val: &Term, span: Span, state: &mut State) {
        let Some(invs) = self.checked.struct_invariants.get(&con).cloned() else {
            return;
        };
        let mut isub = HashMap::new();
        isub.insert(invs.self_local, val.clone());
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
        csub.extend(fc.ret_local.map(|rl| (rl, result_term.clone())));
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
        for (cl, bl) in fc.params.iter().zip(self.body.params.iter()) {
            let bt = subst
                .get(bl)
                .cloned()
                .unwrap_or_else(|| Term::Var(bl.index() as u32));
            cur_sub.insert(*cl, bt);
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
        let bound_ok = match &term_cl.expr.kind {
            ExprKind::Prim { op, args, .. }
                if matches!(
                    op,
                    PrimOp::Eq | PrimOp::Le | PrimOp::Lt | PrimOp::Ge | PrimOp::Gt
                ) =>
            {
                let [lhs, rhs] = &**args;
                match (
                    self.expr_to_term(lhs, &cur_sub, state),
                    self.expr_to_term(rhs, &cur_sub, state),
                    self.expr_to_term(lhs, &next_sub, state),
                    self.expr_to_term(rhs, &next_sub, state),
                ) {
                    (Some(cl), Some(cr), Some(nl), Some(nr)) => {
                        let is_eq = *op == PrimOp::Eq;
                        match rec.dir {
                            RecurseDir::Increases => {
                                let check_ceil = |m_side: &Term, b_cur: &Term, b_next: &Term| {
                                    cert::linear_eq(&cur_m, m_side)
                                        && state
                                            .prove(&Fact::Lt(cur_m.clone(), b_cur.clone()))
                                            .is_some()
                                        && state
                                            .prove(&Fact::Le(b_next.clone(), b_cur.clone()))
                                            .is_some()
                                        && (!is_eq
                                            || state
                                                .prove(&Fact::Le(next_m.clone(), b_next.clone()))
                                                .is_some())
                                };
                                check_ceil(&cl, &cr, &nr) || check_ceil(&cr, &cl, &nl)
                            }
                            RecurseDir::Decreases => {
                                let check_floor = |m_side: &Term, b_cur: &Term, b_next: &Term| {
                                    cert::linear_eq(&cur_m, m_side)
                                        && state
                                            .prove(&Fact::Lt(b_cur.clone(), cur_m.clone()))
                                            .is_some()
                                        && state
                                            .prove(&Fact::Le(b_cur.clone(), b_next.clone()))
                                            .is_some()
                                        && (!is_eq
                                            || state
                                                .prove(&Fact::Le(b_next.clone(), next_m.clone()))
                                                .is_some())
                                };
                                let check_diff =
                                    |hi_c: &Term, lo_c: &Term, hi_n: &Term, lo_n: &Term| {
                                        cert::linear_eq(
                                            &cur_m,
                                            &Term::sub(hi_c.clone(), lo_c.clone()),
                                        ) && matches!(op, PrimOp::Eq | PrimOp::Le | PrimOp::Ge)
                                            && state
                                                .prove(&Fact::Lt(Term::Const(0), cur_m.clone()))
                                                .is_some()
                                            && (!is_eq
                                                || state
                                                    .prove(&Fact::Le(lo_n.clone(), hi_n.clone()))
                                                    .is_some())
                                    };
                                check_floor(&cl, &cr, &nr)
                                    || check_floor(&cr, &cl, &nl)
                                    || check_diff(&cr, &cl, &nr, &nl)
                                    || check_diff(&cl, &cr, &nl, &nr)
                            }
                        }
                    }
                    _ => false,
                }
            }
            _ => false,
        };
        if !bound_ok {
            self.fail(
                span,
                "termination bound is approached without skipping or moving away".to_string(),
                state,
                Some(&cur_m),
            );
        }
    }
}

fn trait_arith_op(trait_id: buri_semantics::compiler::semantics::types::TraitId) -> Option<PrimOp> {
    use buri_semantics::compiler::semantics::types::TraitId;
    match trait_id {
        TraitId::ADD => Some(PrimOp::Add),
        TraitId::SUBTRACT => Some(PrimOp::Sub),
        TraitId::MULTIPLY => Some(PrimOp::Mul),
        TraitId::DIVIDE => Some(PrimOp::Div),
        TraitId::REMAINDER => Some(PrimOp::Rem),
        _ => None,
    }
}

fn int_lit_i128(mag: u128, neg: bool) -> Option<i128> {
    let raw = i128::try_from(mag).ok()?;
    if neg {
        raw.checked_neg()
    } else {
        Some(raw)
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
pub fn verify_fn(
    checked: &Checked,
    fid: FnId,
    body: &typed::Body,
) -> (VerifiedFn, Vec<Diagnostic>) {
    let mut v = FnVerifier::new(checked, fid, body);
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

    // Assume this function's own `requires` clauses, except on trait `impl`
    // methods where generic `CallTrait` callers cannot check extra preconditions.
    let contracts = checked.fn_contracts.get(&fid).cloned();
    if let Some(fc) = &contracts {
        if checked.tables.fn_info(fid).impl_of.is_some() && !fc.requires.is_empty() {
            let fname = checked.tables.fn_info(fid).name.clone();
            for req in &fc.requires {
                v.fail(
                    req.span,
                    format!("trait `impl` method `{fname}` cannot declare `requires`"),
                    &state,
                    None,
                );
            }
        } else {
            let mut csub = HashMap::new();
            for (cl, bl) in fc.params.iter().zip(body.params.iter()) {
                csub.insert(*cl, Term::Var(bl.index() as u32));
            }
            for req in &fc.requires {
                v.assume_bool(&req.expr, true, &csub, &mut state);
            }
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
