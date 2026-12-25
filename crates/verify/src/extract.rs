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
    FieldId, FnId, LocalId, ParamRole, Prim, TraitId, Ty, TyConId, TyDef, TyKind, VariantId,
};
use buri_syntax::parsing::tree::RecurseDir;

use crate::cert::{self, Fact, Term};
use crate::domain::State;
use crate::VerifiedFn;

/// Synthetic pure function symbol tags for `Term::App(sym, args)`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum AppKey {
    Fn(FnId, Vec<Ty>),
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
    is_int: bool,
    cond: Option<Expr>,
    body: Expr,
    bindings: HashMap<LocalId, Term>,
}

/// Semantic element-preservation fact for `result = base.push(ctx, item)`:
/// - for `0 <= i < base_len`: `result.at(i) == base.at(i)` and `result.get(i) == base.get(i)`
/// - for `i == base_len`: `result.at(i) == item` and `result.get(i) == .Some(item)`
#[derive(Clone)]
struct PushFact {
    result: Term,
    base: Term,
    base_len: Term,
    item: Term,
    some_item: Term,
    at_last_proof: cert::Proof,
    get_last_proof: cert::Proof,
}

/// Path-sensitive verification state (logical facts + active quantifiers).
/// Cloned across branches so quantifiers assumed in one branch never leak.
#[derive(Clone)]
struct PathState {
    state: State,
    quants: Vec<QuantFact>,
    pushes: Vec<PushFact>,
}

impl PathState {
    fn new() -> Self {
        PathState {
            state: State::new(),
            quants: Vec::new(),
            pushes: Vec::new(),
        }
    }
}

/// Per-function or per-constant verifier context.
struct FnVerifier<'a> {
    checked: &'a Checked,
    fid: Option<FnId>,
    locals: &'a typed::Locals,
    param_terms: Vec<Term>,
    active_ensures: Option<(FnId, std::sync::Arc<typed::FnContracts>)>,
    /// Map from `AppKey` to dense `u32` symbol id for `Term::App`.
    app_ids: HashMap<AppKey, u32>,
    next_app: u32,
    next_var: u32,
    /// Guards against re-entrant quantifier instantiation when a quantifier
    /// body itself mentions `xs.at(k)`.
    in_trigger: bool,
    /// Verified optimization spans validated by `cert::check`.
    out: VerifiedFn,
    /// Diagnostics emitted for this item.
    diags: Vec<Diagnostic>,
}

impl<'a> FnVerifier<'a> {
    fn new(checked: &'a Checked, fid: Option<FnId>, locals: &'a typed::Locals) -> Self {
        FnVerifier {
            checked,
            fid,
            locals,
            param_terms: Vec::new(),
            active_ensures: None,
            app_ids: HashMap::new(),
            next_app: 1,
            next_var: 1,
            in_trigger: false,
            out: VerifiedFn::default(),
            diags: Vec::new(),
        }
    }

    /// True when calling `fid` is observationally pure (no non-`Allocator`
    /// effect bounds and no concrete effect-carrying parameters), so two calls
    /// with identical pure arguments produce identical values.
    fn is_pure_or_alloc_only(&self, fid: FnId) -> bool {
        let info = self.checked.tables.fn_info(fid);
        let tables = &self.checked.tables;
        !info.generics.iter().any(|g| {
            g.bounds
                .iter()
                .any(|t| *t != TraitId::ALLOCATOR && tables.trait_(*t).is_effect)
        }) && !info
            .params
            .iter()
            .any(|p| tables.is_effect_carrying(&p.ty, &[]))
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
        ps: &mut PathState,
    ) -> Option<Term> {
        match &expr.kind {
            ExprKind::Int(m, neg) => int_lit_i128(m.get(), *neg).map(Term::Const),
            ExprKind::Bool(b) => Some(Term::Const(i128::from(*b))),
            ExprKind::Local(l) => subst.get(l).cloned(),
            ExprKind::Prim { op, prim, args } => {
                let [lhs, rhs] = &**args;
                let lt = self.expr_to_term(lhs, subst, ps)?;
                let rt = self.expr_to_term(rhs, subst, ps)?;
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
                let at = self.expr_to_term(arg, subst, ps)?;
                prim.prim()
                    .is_integer()
                    .then(|| Term::sub(Term::Const(0), at))
            }
            ExprKind::Field { base, index } => {
                let con = self.struct_con_of(&base.ty)?;
                let bt = self.expr_to_term(base, subst, ps)?;
                Some(self.app(AppKey::Field(con, *index), vec![bt]))
            }
            ExprKind::TupleIndex { base, index } => {
                let bt = self.expr_to_term(base, subst, ps)?;
                Some(self.app(AppKey::TupleIndex(index.index() as u32), vec![bt]))
            }
            ExprKind::CallFn { func, args } => {
                let mut targs = Vec::with_capacity(args.len());
                for a in args {
                    targs.push(self.expr_to_term(a, subst, ps)?);
                }
                match targs.as_slice() {
                    [recv] if self.is_len_fn(func.id) => {
                        let len = self.app(AppKey::ArrayLen, vec![recv.clone()]);
                        ps.state.assume(Fact::Le(Term::Const(0), len.clone()));
                        return Some(len);
                    }
                    [arr, idx] if self.is_array_fn(func.id, "at") => {
                        let res = self.app(AppKey::ArrayAt, vec![arr.clone(), idx.clone()]);
                        self.trigger_quants_for(idx, ps);
                        return Some(res);
                    }
                    [arr, idx] if self.is_array_fn(func.id, "get") => {
                        let res = self.app(AppKey::ArrayGet, vec![arr.clone(), idx.clone()]);
                        self.trigger_quants_for(idx, ps);
                        return Some(res);
                    }
                    _ => {}
                }
                if !self.is_pure_or_alloc_only(func.id) {
                    return None;
                }
                // Pure function application (skip `ctx` argument if `Allocator`-only).
                let info = self.checked.tables.fn_info(func.id);
                let pure_args: Vec<Term> = targs
                    .into_iter()
                    .zip(info.params.iter())
                    .filter(|(_, p)| p.role != ParamRole::Ctx)
                    .map(|(t, _)| t)
                    .collect();
                Some(self.app(AppKey::Fn(func.id, func.targs.clone()), pure_args))
            }
            ExprKind::Index { base, index, .. } => {
                let arr = self.expr_to_term(base, subst, ps)?;
                let idx = self.expr_to_term(index, subst, ps)?;
                self.trigger_quants_for(&idx, ps);
                Some(self.app(AppKey::ArrayGet, vec![arr, idx]))
            }
            ExprKind::EnumLit {
                con, variant, args, ..
            } => {
                let mut targs = Vec::with_capacity(args.len());
                for a in args {
                    targs.push(self.expr_to_term(a, subst, ps)?);
                }
                Some(self.app(AppKey::EnumVariant(*con, variant.index() as u32), targs))
            }
            ExprKind::Array { elems, .. } => {
                let arr = self.fresh_var();
                let len = self.app(AppKey::ArrayLen, vec![arr.clone()]);
                ps.state
                    .assume(Fact::Eq(len, Term::Const(elems.len() as i128)));
                for (i, e) in elems.iter().enumerate() {
                    if let Some(et) = self.expr_to_term(e, subst, ps) {
                        let at_i =
                            self.app(AppKey::ArrayAt, vec![arr.clone(), Term::Const(i as i128)]);
                        ps.state.assume(Fact::Eq(at_i, et));
                    }
                }
                Some(arr)
            }
            _ => None,
        }
    }

    /// Assume a boolean expression holds (`truth = true`) or is false
    /// (`truth = false`) in `ps`.
    fn assume_bool(
        &mut self,
        expr: &Expr,
        truth: bool,
        subst: &HashMap<LocalId, Term>,
        ps: &mut PathState,
    ) {
        match &expr.kind {
            ExprKind::Bool(b) => {
                if *b != truth {
                    // Contradiction: `0 < 0`
                    ps.state.assume(Fact::Lt(Term::Const(0), Term::Const(0)));
                }
            }
            ExprKind::Unary {
                op: typed::UnaryOp::Not,
                arg,
                ..
            } => {
                self.assume_bool(arg, !truth, subst, ps);
            }
            ExprKind::And { lhs, rhs } => {
                if truth {
                    self.assume_bool(lhs, true, subst, ps);
                    self.assume_bool(rhs, true, subst, ps);
                }
            }
            ExprKind::Or { lhs, rhs } => {
                if !truth {
                    self.assume_bool(lhs, false, subst, ps);
                    self.assume_bool(rhs, false, subst, ps);
                }
            }
            ExprKind::Forall(q) if truth => {
                ps.quants.push(QuantFact {
                    var: q.var,
                    is_int: self.int_prim_of(&q.var_ty).is_some(),
                    cond: q.cond.clone(),
                    body: q.body.clone(),
                    bindings: subst.clone(),
                });
            }
            ExprKind::Prim { op, prim, args } => {
                let [lhs, rhs] = &**args;
                let (Some(lt), Some(rt)) = (
                    self.expr_to_term(lhs, subst, ps),
                    self.expr_to_term(rhs, subst, ps),
                ) else {
                    return;
                };
                if let Some(fact) = cmp_fact(*op, *prim, lt, rt, truth) {
                    ps.state.assume(fact);
                }
            }
            ExprKind::CallFn { func, args } if self.is_empty_fn(func.id) => {
                if let Some(recv) = args.first().and_then(|a0| self.expr_to_term(a0, subst, ps)) {
                    let len = self.app(AppKey::ArrayLen, vec![recv]);
                    ps.state.assume(Fact::Le(Term::Const(0), len.clone()));
                    let fact = if truth {
                        Fact::Eq(len, Term::Const(0))
                    } else {
                        Fact::Lt(Term::Const(0), len)
                    };
                    ps.state.assume(fact);
                }
            }
            _ => {
                if let Some(t) = self.expr_to_term(expr, subst, ps) {
                    if truth {
                        ps.state.assume(Fact::BoolTrue(t));
                    } else {
                        ps.state.assume(Fact::BoolFalse(t));
                    }
                }
            }
        }
    }

    /// Record the element-preservation and appended-tail facts for
    /// `result = base.push(ctx, item)`.
    fn record_list_push(&mut self, base: Term, item: Term, result: Term, ps: &mut PathState) {
        let base_len = self.app(AppKey::ArrayLen, vec![base.clone()]);
        ps.state.assume(Fact::Le(Term::Const(0), base_len.clone()));
        let res_len = self.app(AppKey::ArrayLen, vec![result.clone()]);
        ps.state.assume(Fact::Le(Term::Const(0), res_len.clone()));
        ps.state.assume(Fact::Eq(
            res_len,
            Term::add(base_len.clone(), Term::Const(1)),
        ));
        let at_last = self.app(AppKey::ArrayAt, vec![result.clone(), base_len.clone()]);
        let at_last_proof = ps.state.assume(Fact::Eq(at_last, item.clone()));
        let get_last = self.app(AppKey::ArrayGet, vec![result.clone(), base_len.clone()]);
        let some_item = self.app(
            AppKey::EnumVariant(TyConId::OPTION, VariantId::SOME.index() as u32),
            vec![item.clone()],
        );
        let get_last_proof = ps.state.assume(Fact::Eq(get_last, some_item.clone()));
        ps.pushes.push(PushFact {
            result,
            base,
            base_len,
            item,
            some_item,
            at_last_proof,
            get_last_proof,
        });
    }

    /// Instantiate any active `List.push` frame axioms and integer-quantified
    /// `forall (var)` facts whose condition holds for `idx`.
    fn trigger_quants_for(&mut self, idx: &Term, ps: &mut PathState) {
        if self.in_trigger || (ps.quants.is_empty() && ps.pushes.is_empty()) {
            return;
        }
        self.in_trigger = true;
        let pushes = ps.pushes.clone();
        for p in pushes {
            let in_prefix = ps
                .state
                .prove(&Fact::Le(Term::Const(0), idx.clone()))
                .is_some()
                && ps
                    .state
                    .prove(&Fact::Lt(idx.clone(), p.base_len.clone()))
                    .is_some();
            if in_prefix {
                let res_at = self.app(AppKey::ArrayAt, vec![p.result.clone(), idx.clone()]);
                let base_at = self.app(AppKey::ArrayAt, vec![p.base.clone(), idx.clone()]);
                ps.state.assume(Fact::Eq(res_at, base_at));
                let res_get = self.app(AppKey::ArrayGet, vec![p.result.clone(), idx.clone()]);
                let base_get = self.app(AppKey::ArrayGet, vec![p.base.clone(), idx.clone()]);
                ps.state.assume(Fact::Eq(res_get, base_get));
            } else if let Some(eq_len) = ps.state.prove(&Fact::Eq(idx.clone(), p.base_len.clone()))
            {
                let at_id = self.app_id(AppKey::ArrayAt);
                let res_at = Term::App(at_id, vec![p.result.clone(), idx.clone()]);
                let cong_at = cert::Proof::Cong {
                    fn_id: at_id,
                    args: vec![cert::Proof::Refl(p.result.clone()), eq_len.clone()],
                };
                let trans_at = cert::Proof::TransEq(Box::new(cong_at), Box::new(p.at_last_proof));
                ps.state.record(Fact::Eq(res_at, p.item), trans_at);

                let get_id = self.app_id(AppKey::ArrayGet);
                let res_get = Term::App(get_id, vec![p.result.clone(), idx.clone()]);
                let cong_get = cert::Proof::Cong {
                    fn_id: get_id,
                    args: vec![cert::Proof::Refl(p.result), eq_len],
                };
                let trans_get =
                    cert::Proof::TransEq(Box::new(cong_get), Box::new(p.get_last_proof));
                ps.state.record(Fact::Eq(res_get, p.some_item), trans_get);
            }
        }
        let quants = ps.quants.clone();
        for q in quants {
            if !q.is_int {
                continue;
            }
            let mut sub = q.bindings;
            sub.insert(q.var, idx.clone());
            let cond_ok = match &q.cond {
                None => true,
                Some(c) => self.prove_bool_expr(c, &sub, ps),
            };
            if cond_ok {
                self.assume_bool(&q.body, true, &sub, ps);
            }
        }
        self.in_trigger = false;
    }

    /// Try to prove a boolean contract expression `expr` under `subst` in `ps`.
    /// Returns `true` iff every atomic obligation inside `expr` passes `cert::check`.
    fn prove_bool_expr(
        &mut self,
        expr: &Expr,
        subst: &HashMap<LocalId, Term>,
        ps: &mut PathState,
    ) -> bool {
        if let ExprKind::Prim { op, prim, args } = &expr.kind {
            let [lhs, rhs] = &**args;
            if let (Some(lt), Some(rt)) = (
                self.expr_to_term(lhs, subst, ps),
                self.expr_to_term(rhs, subst, ps),
            ) {
                if let Some(goal) = cmp_fact(*op, *prim, lt, rt, true) {
                    return ps.state.prove(&goal).is_some();
                }
            }
            return ps.state.is_unreachable();
        }
        if ps.state.is_unreachable() {
            return true;
        }
        match &expr.kind {
            ExprKind::Bool(true) => true,
            ExprKind::Bool(false) => false,
            ExprKind::Block { stmts, tail } if stmts.is_empty() => tail
                .as_deref()
                .is_some_and(|t| self.prove_bool_expr(t, subst, ps)),
            ExprKind::And { lhs, rhs } => {
                self.prove_bool_expr(lhs, subst, ps) && self.prove_bool_expr(rhs, subst, ps)
            }
            ExprKind::Or { lhs, rhs } => {
                self.prove_bool_expr(lhs, subst, ps) || self.prove_bool_expr(rhs, subst, ps)
            }
            ExprKind::Unary {
                op: typed::UnaryOp::Not,
                arg,
                ..
            } => self.prove_negated_bool_expr(arg, subst, ps),
            ExprKind::Forall(q) => {
                // Skolemize: introduce a fresh arbitrary variable, assume its
                // struct invariants and `cond`, trigger existing integer
                // `forall` facts when `var` is integer-typed, and prove `body`.
                let fresh = self.fresh_var();
                let mut sub = subst.clone();
                sub.insert(q.var, fresh.clone());
                let mut branch = ps.clone();
                self.assume_struct_invariants(&q.var_ty, &fresh, &mut branch);
                if let Some(c) = &q.cond {
                    self.assume_bool(c, true, &sub, &mut branch);
                }
                if self.int_prim_of(&q.var_ty).is_some() {
                    self.trigger_quants_for(&fresh, &mut branch);
                }
                self.prove_bool_expr(&q.body, &sub, &mut branch)
            }
            ExprKind::If { cond, then, else_ } => {
                let mut s_then = ps.clone();
                self.assume_bool(cond, true, subst, &mut s_then);
                let ok_then = self.prove_bool_expr(then, subst, &mut s_then);
                let mut s_else = ps.clone();
                self.assume_bool(cond, false, subst, &mut s_else);
                let ok_else = self.prove_bool_expr(else_, subst, &mut s_else);
                ok_then && ok_else
            }
            ExprKind::Match { scrutinee, arms } => {
                let Some(scrut_t) = self.expr_to_term(scrutinee, subst, ps) else {
                    return false;
                };
                for arm in arms {
                    let mut arm_ps = ps.clone();
                    let mut arm_sub = subst.clone();
                    self.assume_pattern(&arm.pattern, &scrut_t, &mut arm_sub, &mut arm_ps);
                    if let Some(g) = &arm.guard {
                        self.assume_bool(g, true, &arm_sub, &mut arm_ps);
                    }
                    if !self.prove_bool_expr(&arm.body, &arm_sub, &mut arm_ps) {
                        return false;
                    }
                }
                true
            }
            ExprKind::CallFn { func, args } if self.is_empty_fn(func.id) => match args.as_slice() {
                [a0] => self.expr_to_term(a0, subst, ps).is_some_and(|recv| {
                    let len = self.app(AppKey::ArrayLen, vec![recv]);
                    ps.state.prove(&Fact::Eq(len, Term::Const(0))).is_some()
                }),
                _ => false,
            },
            ExprKind::CallTrait { trait_id, args, .. } if *trait_id == TraitId::EQUAL => {
                match args.as_slice() {
                    [lhs, rhs] => {
                        if self.contains_float(&lhs.ty) {
                            return false;
                        }
                        match (
                            self.expr_to_term(lhs, subst, ps),
                            self.expr_to_term(rhs, subst, ps),
                        ) {
                            (Some(lt), Some(rt)) => ps.state.prove(&Fact::Eq(lt, rt)).is_some(),
                            _ => false,
                        }
                    }
                    _ => false,
                }
            }
            _ => {
                let Some(t) = self.expr_to_term(expr, subst, ps) else {
                    return false;
                };
                ps.state.prove(&Fact::BoolTrue(t)).is_some()
            }
        }
    }

    fn prove_negated_bool_expr(
        &mut self,
        expr: &Expr,
        subst: &HashMap<LocalId, Term>,
        ps: &mut PathState,
    ) -> bool {
        match &expr.kind {
            ExprKind::Bool(false) => true,
            ExprKind::Bool(true) => false,
            ExprKind::Unary {
                op: typed::UnaryOp::Not,
                arg,
                ..
            } => self.prove_bool_expr(arg, subst, ps),
            ExprKind::Prim { op, prim, args } => {
                let [lhs, rhs] = &**args;
                let (Some(lt), Some(rt)) = (
                    self.expr_to_term(lhs, subst, ps),
                    self.expr_to_term(rhs, subst, ps),
                ) else {
                    return false;
                };
                cmp_fact(*op, *prim, lt, rt, false)
                    .is_some_and(|goal| ps.state.prove(&goal).is_some())
            }
            _ => {
                let Some(t) = self.expr_to_term(expr, subst, ps) else {
                    return false;
                };
                ps.state.prove(&Fact::BoolFalse(t)).is_some()
            }
        }
    }

    /// Assume a struct value's declared invariants in `ps`.
    fn assume_struct_invariants(&mut self, ty: &Ty, val: &Term, ps: &mut PathState) {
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
            self.assume_bool(c, true, &sub, ps);
        }
    }

    fn assume_pattern(
        &mut self,
        pat: &typed::Pattern,
        val: &Term,
        subst: &mut HashMap<LocalId, Term>,
        ps: &mut PathState,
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
                        let v = self.fresh_var();
                        subst.insert(*local, v.clone());
                        ps.state.assume(Fact::Eq(v.clone(), val.clone()));
                        v
                    }
                };
                self.assume_struct_invariants(&pat.ty, &lt, ps);
                if let Some(inner) = sub {
                    self.assume_pattern(inner, &lt, subst, ps);
                }
            }
            PatKind::Int(m, neg) => {
                if let Some(v) = int_lit_i128(m.get(), *neg) {
                    ps.state.assume(Fact::Eq(val.clone(), Term::Const(v)));
                }
            }
            PatKind::Bool(b) => {
                ps.state
                    .assume(Fact::Eq(val.clone(), Term::Const(i128::from(*b))));
            }
            PatKind::Struct { con, fields } => {
                for f in fields {
                    let ft = self.app(AppKey::Field(*con, f.index), vec![val.clone()]);
                    self.assume_pattern(&f.pattern, &ft, subst, ps);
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
                    self.assume_pattern(&f.pattern, &ft, subst, ps);
                    payload_terms.push(ft);
                }
                let ctor = self.app(
                    AppKey::EnumVariant(*con, variant.index() as u32),
                    payload_terms,
                );
                ps.state.assume(Fact::Eq(val.clone(), ctor));
                // Special case: matching `.Some(_)` on `xs.get(i)` proves `0 <= i < xs.length()`.
                if *con == TyConId::OPTION && *variant == VariantId::SOME {
                    if let Term::App(id, args) = val {
                        let get_id = self.app_id(AppKey::ArrayGet);
                        if let (true, [arr, idx]) = (*id == get_id, args.as_slice()) {
                            let len = self.app(AppKey::ArrayLen, vec![arr.clone()]);
                            ps.state.assume(Fact::Le(Term::Const(0), idx.clone()));
                            ps.state.assume(Fact::Lt(idx.clone(), len));
                        }
                    }
                }
            }
            PatKind::Array { elems, rest, .. } => {
                let len = self.app(AppKey::ArrayLen, vec![val.clone()]);
                let n = elems.len() as i128;
                if rest.is_open() {
                    ps.state.assume(Fact::Le(Term::Const(n), len));
                } else {
                    ps.state.assume(Fact::Eq(len, Term::Const(n)));
                }
                for (i, ep) in elems.iter().enumerate() {
                    let elem_t =
                        self.app(AppKey::ArrayAt, vec![val.clone(), Term::Const(i as i128)]);
                    self.assume_pattern(ep, &elem_t, subst, ps);
                }
            }
            PatKind::Tuple(elems) => {
                for (i, ep) in elems.iter().enumerate() {
                    let elem_t = self.app(AppKey::TupleIndex(i as u32), vec![val.clone()]);
                    self.assume_pattern(ep, &elem_t, subst, ps);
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

    fn verify_stmt(&mut self, s: &Stmt, subst: &mut HashMap<LocalId, Term>, ps: &mut PathState) {
        match s {
            Stmt::Let { pattern, value, .. } => {
                let val_t = self.verify_expr(value, subst, ps);
                self.assume_pattern(pattern, &val_t, subst, ps);
            }
            Stmt::Expr(e) => {
                let _ = self.verify_expr(e, subst, ps);
            }
        }
    }

    /// Walk and verify an executable expression, returning the symbolic [`Term`]
    /// representing its result value.
    fn verify_expr(
        &mut self,
        expr: &Expr,
        subst: &mut HashMap<LocalId, Term>,
        ps: &mut PathState,
    ) -> Term {
        if ps.state.is_unreachable() {
            return self.fresh_var();
        }
        match &expr.kind {
            ExprKind::Int(m, neg) => int_lit_i128(m.get(), *neg)
                .map(Term::Const)
                .unwrap_or_else(|| self.fresh_var()),
            ExprKind::Bool(b) => Term::Const(i128::from(*b)),
            ExprKind::Local(l) => subst.get(l).cloned().unwrap_or_else(|| self.fresh_var()),
            ExprKind::Const(_) => {
                let res = self.fresh_var();
                self.assume_struct_invariants(&expr.ty, &res, ps);
                res
            }
            ExprKind::Block { stmts, tail } => {
                for s in stmts {
                    self.verify_stmt(s, subst, ps);
                }
                match tail {
                    Some(t) => self.verify_expr(t, subst, ps),
                    None => self.fresh_var(),
                }
            }
            ExprKind::If { cond, then, else_ } => {
                let _ = self.verify_expr(cond, subst, ps);
                let res = self.fresh_var();

                let mut s_then = ps.clone();
                let mut sub_then = subst.clone();
                self.assume_bool(cond, true, &sub_then, &mut s_then);
                let t_then = self.verify_expr(then, &mut sub_then, &mut s_then);

                let mut s_else = ps.clone();
                let mut sub_else = subst.clone();
                self.assume_bool(cond, false, &sub_else, &mut s_else);
                let t_else = self.verify_expr(else_, &mut sub_else, &mut s_else);

                // Join interval bounds of `t_then` and `t_else` onto `res` (keeps
                // sequential `if` chains linear rather than 2^k).
                match (s_then.state.is_unreachable(), s_else.state.is_unreachable()) {
                    (true, false) => {
                        ps.state.assume(Fact::Eq(res.clone(), t_else));
                    }
                    (false, true) => {
                        ps.state.assume(Fact::Eq(res.clone(), t_then));
                    }
                    (false, false) => {
                        if let (Some((lo1, _)), Some((lo2, _))) =
                            (s_then.state.eval_lo(&t_then), s_else.state.eval_lo(&t_else))
                        {
                            ps.state
                                .assume(Fact::Le(Term::Const(lo1.min(lo2)), res.clone()));
                        }
                        if let (Some((hi1, _)), Some((hi2, _))) =
                            (s_then.state.eval_hi(&t_then), s_else.state.eval_hi(&t_else))
                        {
                            ps.state
                                .assume(Fact::Le(res.clone(), Term::Const(hi1.max(hi2))));
                        }
                        if t_then == t_else {
                            ps.state.assume(Fact::Eq(res.clone(), t_then));
                        }
                    }
                    (true, true) => {}
                }
                self.assume_struct_invariants(&expr.ty, &res, ps);
                res
            }
            ExprKind::Match { scrutinee, arms } => {
                enum BoundJoin {
                    Empty,
                    Bound(i128),
                    Unbounded,
                }
                let scrut_t = self.verify_expr(scrutinee, subst, ps);
                let res = self.fresh_var();
                let mut joined_lo = BoundJoin::Empty;
                let mut joined_hi = BoundJoin::Empty;

                for arm in arms {
                    let mut arm_ps = ps.clone();
                    let mut arm_sub = subst.clone();
                    self.assume_pattern(&arm.pattern, &scrut_t, &mut arm_sub, &mut arm_ps);
                    if let Some(g) = &arm.guard {
                        let _ = self.verify_expr(g, &mut arm_sub, &mut arm_ps);
                        self.assume_bool(g, true, &arm_sub, &mut arm_ps);
                    }
                    if arm_ps.state.is_unreachable() {
                        continue;
                    }
                    let t_arm = self.verify_expr(&arm.body, &mut arm_sub, &mut arm_ps);
                    joined_lo = match (joined_lo, arm_ps.state.eval_lo(&t_arm)) {
                        (BoundJoin::Empty, Some((v, _))) => BoundJoin::Bound(v),
                        (BoundJoin::Bound(prev), Some((v, _))) => BoundJoin::Bound(prev.min(v)),
                        _ => BoundJoin::Unbounded,
                    };
                    joined_hi = match (joined_hi, arm_ps.state.eval_hi(&t_arm)) {
                        (BoundJoin::Empty, Some((v, _))) => BoundJoin::Bound(v),
                        (BoundJoin::Bound(prev), Some((v, _))) => BoundJoin::Bound(prev.max(v)),
                        _ => BoundJoin::Unbounded,
                    };
                }
                if let BoundJoin::Bound(lo) = joined_lo {
                    ps.state.assume(Fact::Le(Term::Const(lo), res.clone()));
                }
                if let BoundJoin::Bound(hi) = joined_hi {
                    ps.state.assume(Fact::Le(res.clone(), Term::Const(hi)));
                }
                self.assume_struct_invariants(&expr.ty, &res, ps);
                res
            }
            ExprKind::Prim { op, prim, args } => {
                let [lhs, rhs] = &**args;
                let lt = self.verify_expr(lhs, subst, ps);
                let rt = self.verify_expr(rhs, subst, ps);
                if !prim.is_integer() {
                    return self.fresh_var();
                }
                self.verify_int_binop(*op, *prim, lt, rt, expr.span, ps)
            }
            ExprKind::Unary { op, prim, arg } => {
                let at = self.verify_expr(arg, subst, ps);
                if *op == typed::UnaryOp::Neg && prim.prim().is_integer() {
                    Term::sub(Term::Const(0), at)
                } else {
                    self.fresh_var()
                }
            }
            ExprKind::And { lhs, rhs } => {
                let _ = self.verify_expr(lhs, subst, ps);
                let mut s_rhs = ps.clone();
                let mut sub_rhs = subst.clone();
                self.assume_bool(lhs, true, &sub_rhs, &mut s_rhs);
                let _ = self.verify_expr(rhs, &mut sub_rhs, &mut s_rhs);
                self.fresh_var()
            }
            ExprKind::Or { lhs, rhs } => {
                let _ = self.verify_expr(lhs, subst, ps);
                let mut s_rhs = ps.clone();
                let mut sub_rhs = subst.clone();
                self.assume_bool(lhs, false, &sub_rhs, &mut s_rhs);
                let _ = self.verify_expr(rhs, &mut sub_rhs, &mut s_rhs);
                self.fresh_var()
            }
            ExprKind::StructLit { con, fields, .. } => {
                let mut fterms = Vec::with_capacity(fields.len());
                for f in fields {
                    fterms.push(self.verify_expr(f, subst, ps));
                }
                let val = self.app(AppKey::StructCtor(*con), fterms.clone());
                for (i, ft) in fterms.iter().enumerate() {
                    let proj =
                        self.app(AppKey::Field(*con, FieldId::declared(i)), vec![val.clone()]);
                    ps.state.assume(Fact::Eq(proj, ft.clone()));
                }
                self.check_struct_invariants(*con, &val, expr.span, ps);
                val
            }
            ExprKind::StructUpdate { con, base, updates } => {
                let base_t = self.verify_expr(base, subst, ps);
                let mut updated: HashMap<FieldId, Term> = HashMap::new();
                for (fid, val_e) in updates {
                    let vt = self.verify_expr(val_e, subst, ps);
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
                    ps.state.assume(Fact::Eq(new_proj, rhs));
                }
                self.check_struct_invariants(*con, &val, expr.span, ps);
                val
            }
            ExprKind::Field { base, index } => {
                let bt = self.verify_expr(base, subst, ps);
                self.struct_con_of(&base.ty)
                    .map(|con| self.app(AppKey::Field(con, *index), vec![bt]))
                    .unwrap_or_else(|| self.fresh_var())
            }
            ExprKind::TupleIndex { base, index } => {
                let bt = self.verify_expr(base, subst, ps);
                self.app(AppKey::TupleIndex(index.index() as u32), vec![bt])
            }
            ExprKind::CallFn { func, args } => {
                let mut arg_terms = Vec::with_capacity(args.len());
                for a in args {
                    arg_terms.push(self.verify_expr(a, subst, ps));
                }
                let callee = func.id;

                // 1. Check callee's `requires` clauses.
                if let Some(fc) = self.checked.fn_contracts.get(&callee).cloned() {
                    let mut csub = HashMap::new();
                    for (pl, at) in fc.params.iter().zip(arg_terms.iter()) {
                        csub.insert(*pl, at.clone());
                    }
                    for req in &fc.requires {
                        if !self.prove_bool_expr(&req.expr, &csub, ps) {
                            let cname = &self.checked.tables.fn_info(callee).name;
                            self.fail(
                                expr.span,
                                format!("precondition of `{cname}`"),
                                &ps.state,
                                arg_terms.get(1).or_else(|| arg_terms.first()),
                            );
                        }
                    }
                }

                // 2. If calling `core/list.at`, mark unchecked load when bounds are proved.
                if let [arr, idx] = arg_terms.as_slice() {
                    if self.is_array_fn(callee, "at") {
                        let len = self.app(AppKey::ArrayLen, vec![arr.clone()]);
                        ps.state.assume(Fact::Le(Term::Const(0), len.clone()));
                        let ok_lo = ps
                            .state
                            .prove(&Fact::Le(Term::Const(0), idx.clone()))
                            .is_some();
                        let ok_hi = ps.state.prove(&Fact::Lt(idx.clone(), len)).is_some();
                        if ok_lo && ok_hi {
                            self.out.unchecked_at.insert(expr.span);
                        }
                        let res = self.app(AppKey::ArrayAt, vec![arr.clone(), idx.clone()]);
                        self.trigger_quants_for(idx, ps);
                        self.assume_struct_invariants(&expr.ty, &res, ps);
                        return res;
                    }
                }

                // 3. Recursive call termination check (`recurses` + `terminates`).
                if Some(callee) == self.fid {
                    self.check_recursive_call(callee, &arg_terms, expr.span, ps);
                }

                // 4. Produce result term and assume callee's `ensures` + struct invariants.
                let res = if self.is_len_fn(callee) {
                    match arg_terms.as_slice() {
                        [recv] => {
                            let len = self.app(AppKey::ArrayLen, vec![recv.clone()]);
                            ps.state.assume(Fact::Le(Term::Const(0), len.clone()));
                            len
                        }
                        _ => self.fresh_var(),
                    }
                } else if self.is_array_fn(callee, "get") {
                    match arg_terms.as_slice() {
                        [arr, idx] => {
                            self.trigger_quants_for(idx, ps);
                            self.app(AppKey::ArrayGet, vec![arr.clone(), idx.clone()])
                        }
                        _ => self.fresh_var(),
                    }
                } else if self.is_array_fn(callee, "push") {
                    // Use a fresh `Term::Var` so `let ys = xs.push(ctx, x);`
                    // shares the exact same term identity without indirection,
                    // while equating it to the pure `App` for congruence.
                    match arg_terms.as_slice() {
                        [arr, _ctx, item] => {
                            let v = self.fresh_var();
                            let pure_app = self.app(
                                AppKey::Fn(callee, func.targs.clone()),
                                vec![arr.clone(), item.clone()],
                            );
                            ps.state.assume(Fact::Eq(v.clone(), pure_app));
                            v
                        }
                        _ => self.fresh_var(),
                    }
                } else if self.is_pure_or_alloc_only(callee) {
                    let info = self.checked.tables.fn_info(callee);
                    let pure_args: Vec<Term> = arg_terms
                        .iter()
                        .zip(info.params.iter())
                        .filter(|(_, p)| p.role != ParamRole::Ctx)
                        .map(|(t, _)| t.clone())
                        .collect();
                    self.app(AppKey::Fn(callee, func.targs.clone()), pure_args)
                } else {
                    self.fresh_var()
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
                        self.assume_bool(&ens.expr, true, &csub, ps);
                    }
                }
                if let (true, [arr, _ctx, item]) =
                    (self.is_array_fn(callee, "push"), arg_terms.as_slice())
                {
                    self.record_list_push(arr.clone(), item.clone(), res.clone(), ps);
                }
                self.assume_struct_invariants(&expr.ty, &res, ps);
                res
            }
            ExprKind::Index { base, index, .. } => {
                let arr = self.verify_expr(base, subst, ps);
                let idx = self.verify_expr(index, subst, ps);
                self.trigger_quants_for(&idx, ps);
                self.app(AppKey::ArrayGet, vec![arr, idx])
            }
            ExprKind::Array { elems, .. } => {
                let arr = self.fresh_var();
                let len = self.app(AppKey::ArrayLen, vec![arr.clone()]);
                ps.state
                    .assume(Fact::Eq(len, Term::Const(elems.len() as i128)));
                for (i, e) in elems.iter().enumerate() {
                    let et = self.verify_expr(e, subst, ps);
                    let at_i = self.app(AppKey::ArrayAt, vec![arr.clone(), Term::Const(i as i128)]);
                    ps.state.assume(Fact::Eq(at_i, et));
                }
                arr
            }
            ExprKind::Tuple(elems) => {
                let tup = self.fresh_var();
                for (i, e) in elems.iter().enumerate() {
                    let et = self.verify_expr(e, subst, ps);
                    let proj = self.app(AppKey::TupleIndex(i as u32), vec![tup.clone()]);
                    ps.state.assume(Fact::Eq(proj, et));
                }
                tup
            }
            ExprKind::EnumLit {
                con, variant, args, ..
            } => {
                let mut targs = Vec::with_capacity(args.len());
                for a in args {
                    targs.push(self.verify_expr(a, subst, ps));
                }
                self.app(AppKey::EnumVariant(*con, variant.index() as u32), targs)
            }
            ExprKind::Lambda { params, body, .. } => {
                // Verify the lambda body assuming struct invariants on its params.
                // Clear `active_ensures` because `?` inside a lambda exits the
                // lambda rather than the enclosing function.
                let mut l_ps = ps.clone();
                let mut l_sub = subst.clone();
                for &p in params {
                    let pt = self.fresh_var();
                    l_sub.insert(p, pt.clone());
                    let pty = self.locals.get(p).ty;
                    self.assume_struct_invariants(&pty, &pt, &mut l_ps);
                }
                let saved_ensures = self.active_ensures.take();
                let _ = self.verify_expr(body, &mut l_sub, &mut l_ps);
                self.active_ensures = saved_ensures;
                self.fresh_var()
            }
            ExprKind::CallValue { callee, args } => {
                let _ = self.verify_expr(callee, subst, ps);
                for a in args {
                    let _ = self.verify_expr(a, subst, ps);
                }
                self.fresh_var()
            }
            ExprKind::CallTrait { trait_id, args, .. } => {
                let mut targs = Vec::with_capacity(args.len());
                for a in args {
                    targs.push(self.verify_expr(a, subst, ps));
                }
                if let (Some(op), Some(prim), [lt, rt]) = (
                    trait_arith_op(*trait_id),
                    self.int_prim_of(&expr.ty),
                    targs.as_slice(),
                ) {
                    self.verify_int_binop(op, prim, lt.clone(), rt.clone(), expr.span, ps)
                } else {
                    self.fresh_var()
                }
            }
            ExprKind::Intrinsic { args, .. } => {
                for a in args {
                    let _ = self.verify_expr(a, subst, ps);
                }
                self.fresh_var()
            }
            ExprKind::Try { base, kind } => {
                let base_t = self.verify_expr(base, subst, ps);
                if let Some((fid, fc)) = self.active_ensures.clone() {
                    let early_ret = match kind {
                        typed::OptionOrResult::Option => self.app(
                            AppKey::EnumVariant(TyConId::OPTION, VariantId::NONE.index() as u32),
                            vec![],
                        ),
                        typed::OptionOrResult::Result => {
                            let err_v = self.fresh_var();
                            self.app(
                                AppKey::EnumVariant(TyConId::RESULT, VariantId::ERR.index() as u32),
                                vec![err_v],
                            )
                        }
                    };
                    let mut early_ps = ps.clone();
                    early_ps.state.assume(Fact::Eq(base_t, early_ret.clone()));
                    self.check_ensures(fid, &early_ret, &mut early_ps, &fc);
                }
                let res = self.fresh_var();
                self.assume_struct_invariants(&expr.ty, &res, ps);
                res
            }
            ExprKind::Template { parts } => {
                for p in parts {
                    if let typed::TemplatePart::Hole(h)
                    | typed::TemplatePart::Shown { value: h, .. } = p
                    {
                        let _ = self.verify_expr(h, subst, ps);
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
                        &ps.state,
                        None,
                    );
                }
                self.fresh_var()
            }
            ExprKind::CtxLit { bindings, .. } => {
                for (_, e) in bindings {
                    let _ = self.verify_expr(e, subst, ps);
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

    fn contains_float(&self, ty: &Ty) -> bool {
        match ty.kind() {
            TyKind::Con(con, args) => {
                matches!(
                    self.checked.tables.tycon(*con).def,
                    TyDef::Prim(p) if p.is_float()
                ) || args.iter().any(|a| self.contains_float(a))
            }
            TyKind::Array(elem) => self.contains_float(elem),
            TyKind::Tuple(elems) => elems.iter().any(|e| self.contains_float(e)),
            _ => false,
        }
    }

    fn verify_int_binop(
        &mut self,
        op: PrimOp,
        prim: Prim,
        lt: Term,
        rt: Term,
        span: Span,
        ps: &mut PathState,
    ) -> Term {
        match op {
            PrimOp::Div | PrimOp::Rem => {
                let non_zero = ps
                    .state
                    .prove(&Fact::Ne(rt.clone(), Term::Const(0)))
                    .is_some();
                let no_min_neg1 = !prim.is_signed()
                    || ps
                        .state
                        .prove(&Fact::Ne(rt.clone(), Term::Const(-1)))
                        .is_some()
                    || ps
                        .state
                        .prove(&Fact::Le(Term::Const(0), lt.clone()))
                        .is_some();
                if non_zero && no_min_neg1 {
                    self.out.safe_divs.insert(span);
                }
                if op == PrimOp::Div {
                    let res = Term::tdiv(lt.clone(), rt.clone());
                    if let (Some(p_nn), Some(p_pos)) = (
                        ps.state.prove(&Fact::Le(Term::Const(0), lt.clone())),
                        ps.state.prove(&Fact::Le(Term::Const(1), rt.clone())),
                    ) {
                        ps.state.record(
                            Fact::Le(Term::Const(0), res.clone()),
                            cert::Proof::TDivNonNeg {
                                a_nn: Box::new(p_nn),
                                b_pos: Box::new(p_pos),
                            },
                        );
                    }
                    if let (Some(p_pos), Some(p_ge2)) = (
                        ps.state.prove(&Fact::Le(Term::Const(1), lt.clone())),
                        ps.state.prove(&Fact::Le(Term::Const(2), rt)),
                    ) {
                        ps.state.record(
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
                    if ps.state.prove(&Fact::Le(Term::Const(0), lt)).is_some()
                        && ps
                            .state
                            .prove(&Fact::Lt(Term::Const(0), rt.clone()))
                            .is_some()
                    {
                        ps.state.assume(Fact::Le(Term::Const(0), res.clone()));
                        ps.state.assume(Fact::Lt(res.clone(), rt));
                    }
                    res
                }
            }
            PrimOp::Add => {
                let res = Term::add(lt, rt);
                self.record_opportunistic_no_overflow(span, prim, &res, &ps.state);
                res
            }
            PrimOp::Sub => {
                let res = Term::sub(lt, rt);
                self.record_opportunistic_no_overflow(span, prim, &res, &ps.state);
                res
            }
            PrimOp::Mul => {
                let res = Term::mul(lt, rt);
                self.record_opportunistic_no_overflow(span, prim, &res, &ps.state);
                res
            }
            _ => self.fresh_var(),
        }
    }

    fn check_struct_invariants(
        &mut self,
        con: TyConId,
        val: &Term,
        span: Span,
        ps: &mut PathState,
    ) {
        let Some(invs) = self.checked.struct_invariants.get(&con).cloned() else {
            return;
        };
        let mut isub = HashMap::new();
        isub.insert(invs.self_local, val.clone());
        let sname = self.checked.tables.tycon(con).name.clone();
        for clause in &invs.clauses {
            if !self.prove_bool_expr(&clause.expr, &isub, ps) {
                self.fail(
                    span,
                    format!("invariant of struct `{sname}`"),
                    &ps.state,
                    None,
                );
            }
        }
    }

    /// Check `ensures` clauses on the return value of `expr`, splitting across
    /// tail `if`, `match`, and `block` branches so each branch uses its own
    /// path-sensitive facts (e.g. `clamp`, `abs`, `min`, `max`).
    fn verify_return_expr(
        &mut self,
        fid: FnId,
        expr: &Expr,
        subst: &mut HashMap<LocalId, Term>,
        ps: &mut PathState,
        fc: &typed::FnContracts,
    ) {
        if ps.state.is_unreachable() {
            return;
        }
        match &expr.kind {
            ExprKind::Block { stmts, tail } => {
                for s in stmts {
                    self.verify_stmt(s, subst, ps);
                }
                if let Some(t) = tail {
                    self.verify_return_expr(fid, t, subst, ps, fc);
                } else {
                    let res = self.fresh_var();
                    self.check_ensures(fid, &res, ps, fc);
                }
            }
            ExprKind::If { cond, then, else_ } => {
                let _ = self.verify_expr(cond, subst, ps);
                let mut s_then = ps.clone();
                let mut sub_then = subst.clone();
                self.assume_bool(cond, true, &sub_then, &mut s_then);
                if !s_then.state.is_unreachable() {
                    self.verify_return_expr(fid, then, &mut sub_then, &mut s_then, fc);
                }
                let mut s_else = ps.clone();
                let mut sub_else = subst.clone();
                self.assume_bool(cond, false, &sub_else, &mut s_else);
                if !s_else.state.is_unreachable() {
                    self.verify_return_expr(fid, else_, &mut sub_else, &mut s_else, fc);
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                let scrut_t = self.verify_expr(scrutinee, subst, ps);
                for arm in arms {
                    let mut arm_ps = ps.clone();
                    let mut arm_sub = subst.clone();
                    self.assume_pattern(&arm.pattern, &scrut_t, &mut arm_sub, &mut arm_ps);
                    if let Some(g) = &arm.guard {
                        let _ = self.verify_expr(g, &mut arm_sub, &mut arm_ps);
                        self.assume_bool(g, true, &arm_sub, &mut arm_ps);
                    }
                    if arm_ps.state.is_unreachable() {
                        continue;
                    }
                    self.verify_return_expr(fid, &arm.body, &mut arm_sub, &mut arm_ps, fc);
                }
            }
            _ => {
                let res = self.verify_expr(expr, subst, ps);
                self.check_ensures(fid, &res, ps, fc);
            }
        }
    }

    fn check_ensures(
        &mut self,
        fid: FnId,
        result_term: &Term,
        ps: &mut PathState,
        fc: &typed::FnContracts,
    ) {
        let mut csub = HashMap::new();
        for (cl, pt) in fc.params.iter().zip(self.param_terms.iter()) {
            csub.insert(*cl, pt.clone());
        }
        csub.extend(fc.ret_local.map(|rl| (rl, result_term.clone())));
        for ens in &fc.ensures {
            if !self.prove_bool_expr(&ens.expr, &csub, ps) {
                let fname = self.checked.tables.fn_info(fid).name.clone();
                self.fail(
                    ens.span,
                    format!("postcondition (`ensures`) of `{fname}`"),
                    &ps.state,
                    Some(result_term),
                );
            }
        }
    }

    /// Opportunistically record proven non-overflowing integer operations so
    /// `--release` LLVM can emit `nsw`/`nuw` without rejecting ordinary code.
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
        fid: FnId,
        arg_terms: &[Term],
        span: Span,
        ps: &mut PathState,
    ) {
        let Some(fc) = self.checked.fn_contracts.get(&fid).cloned() else {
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
        for (cl, pt) in fc.params.iter().zip(self.param_terms.iter()) {
            cur_sub.insert(*cl, pt.clone());
        }

        // 1. Must not recurse when `terminates` condition already holds.
        if !self.prove_negated_bool_expr(&term_cl.expr, &cur_sub, ps) {
            self.fail(
                span,
                "recursive call is unreachable when `terminates` holds".to_string(),
                &ps.state,
                None,
            );
        }

        // 2. Measure strictly moves in the declared direction.
        let (Some(cur_m), Some(next_m)) = (
            self.expr_to_term(&rec.expr, &cur_sub, ps),
            self.expr_to_term(&rec.expr, &next_sub, ps),
        ) else {
            self.fail(
                span,
                "`recurses` measure progress".to_string(),
                &ps.state,
                None,
            );
            return;
        };
        let step_goal = match rec.dir {
            RecurseDir::Increases => Fact::Lt(cur_m.clone(), next_m.clone()),
            RecurseDir::Decreases => Fact::Lt(next_m.clone(), cur_m.clone()),
        };
        if ps.state.prove(&step_goal).is_none() {
            let dir_word = match rec.dir {
                RecurseDir::Increases => "increases",
                RecurseDir::Decreases => "decreases",
            };
            self.fail(
                span,
                format!("`recurses` measure strictly {dir_word}"),
                &ps.state,
                Some(&cur_m),
            );
            return;
        }

        // 3. Bound in `terminates` is approached without moving away or being skipped.
        let bound_ok = match &term_cl.expr.kind {
            ExprKind::Prim { op, prim, args }
                if prim.is_integer()
                    && matches!(
                        op,
                        PrimOp::Eq | PrimOp::Le | PrimOp::Lt | PrimOp::Ge | PrimOp::Gt
                    ) =>
            {
                let [lhs, rhs] = &**args;
                match (
                    self.expr_to_term(lhs, &cur_sub, ps),
                    self.expr_to_term(rhs, &cur_sub, ps),
                    self.expr_to_term(lhs, &next_sub, ps),
                    self.expr_to_term(rhs, &next_sub, ps),
                ) {
                    (Some(cl), Some(cr), Some(nl), Some(nr)) => {
                        let is_eq = *op == PrimOp::Eq;
                        match rec.dir {
                            RecurseDir::Increases => {
                                let check_ceil = |m_side: &Term, b_cur: &Term, b_next: &Term| {
                                    cert::linear_eq(&cur_m, m_side)
                                        && ps
                                            .state
                                            .prove(&Fact::Lt(cur_m.clone(), b_cur.clone()))
                                            .is_some()
                                        && ps
                                            .state
                                            .prove(&Fact::Le(b_next.clone(), b_cur.clone()))
                                            .is_some()
                                        && (!is_eq
                                            || ps
                                                .state
                                                .prove(&Fact::Le(next_m.clone(), b_next.clone()))
                                                .is_some())
                                };
                                check_ceil(&cl, &cr, &nr) || check_ceil(&cr, &cl, &nl)
                            }
                            RecurseDir::Decreases => {
                                let check_floor = |m_side: &Term, b_cur: &Term, b_next: &Term| {
                                    cert::linear_eq(&cur_m, m_side)
                                        && ps
                                            .state
                                            .prove(&Fact::Lt(b_cur.clone(), cur_m.clone()))
                                            .is_some()
                                        && ps
                                            .state
                                            .prove(&Fact::Le(b_cur.clone(), b_next.clone()))
                                            .is_some()
                                        && (!is_eq
                                            || ps
                                                .state
                                                .prove(&Fact::Le(b_next.clone(), next_m.clone()))
                                                .is_some())
                                };
                                let check_diff =
                                    |hi_c: &Term, lo_c: &Term, hi_n: &Term, lo_n: &Term| {
                                        cert::linear_eq(
                                            &cur_m,
                                            &Term::sub(hi_c.clone(), lo_c.clone()),
                                        ) && matches!(op, PrimOp::Eq | PrimOp::Le | PrimOp::Ge)
                                            && ps
                                                .state
                                                .prove(&Fact::Lt(Term::Const(0), cur_m.clone()))
                                                .is_some()
                                            && (!is_eq
                                                || ps
                                                    .state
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
                &ps.state,
                Some(&cur_m),
            );
        }
    }
}

fn cmp_fact(op: PrimOp, prim: Prim, lt: Term, rt: Term, truth: bool) -> Option<Fact> {
    let eff = match (op, truth) {
        (PrimOp::Eq, true) | (PrimOp::Ne, false) => PrimOp::Eq,
        (PrimOp::Ne, true) | (PrimOp::Eq, false) => PrimOp::Ne,
        (PrimOp::Lt, true) | (PrimOp::Ge, false) => PrimOp::Lt,
        (PrimOp::Le, true) | (PrimOp::Gt, false) => PrimOp::Le,
        (PrimOp::Gt, true) | (PrimOp::Le, false) => PrimOp::Gt,
        (PrimOp::Ge, true) | (PrimOp::Lt, false) => PrimOp::Ge,
        _ => return None,
    };
    if matches!(eff, PrimOp::Eq | PrimOp::Ne) {
        if prim.is_float() {
            return None;
        }
        return Some(if eff == PrimOp::Eq {
            Fact::Eq(lt, rt)
        } else {
            Fact::Ne(lt, rt)
        });
    }
    if !prim.is_integer() {
        return None;
    }
    Some(match eff {
        PrimOp::Lt => Fact::Lt(lt, rt),
        PrimOp::Le => Fact::Le(lt, rt),
        PrimOp::Gt => Fact::Lt(rt, lt),
        _ => Fact::Le(rt, lt),
    })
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
    if neg {
        (mag <= i128::MIN.unsigned_abs()).then_some(0i128.wrapping_sub(mag as i128))
    } else {
        i128::try_from(mag).ok()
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
    let mut v = FnVerifier::new(checked, Some(fid), &body.locals);
    let mut ps = PathState::new();
    let mut subst: HashMap<LocalId, Term> = HashMap::new();

    // Bind function parameters and assume struct invariants & non-negative lengths.
    for &p in &body.params {
        let pt = v.fresh_var();
        v.param_terms.push(pt.clone());
        subst.insert(p, pt.clone());
        let pty = body.locals.get(p).ty;
        v.assume_struct_invariants(&pty, &pt, &mut ps);
        if matches!(pty.kind(), TyKind::Array(_))
            || matches!(pty.kind(), TyKind::Con(c, _) if matches!(checked.tables.tycon(*c).def, TyDef::Prim(Prim::Str)))
        {
            let len = v.app(AppKey::ArrayLen, vec![pt]);
            ps.state.assume(Fact::Le(Term::Const(0), len));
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
                    &ps.state,
                    None,
                );
            }
        } else {
            let mut csub = HashMap::new();
            for (cl, pt) in fc.params.iter().zip(v.param_terms.iter()) {
                csub.insert(*cl, pt.clone());
            }
            for req in &fc.requires {
                v.assume_bool(&req.expr, true, &csub, &mut ps);
            }
        }
    }

    // Walk and verify the function body (checking `ensures` branch-sensitively
    // across tail `if`/`match`/`block` expressions and early `?` returns).
    if let Some(fc) = contracts.filter(|fc| !fc.ensures.is_empty()) {
        v.active_ensures = Some((fid, std::sync::Arc::clone(&fc)));
        v.verify_return_expr(fid, &body.expr, &mut subst, &mut ps, &fc);
    } else {
        let _ = v.verify_expr(&body.expr, &mut subst, &mut ps);
    }

    (v.out, v.diags)
}

/// Verify one module-level `let` constant initializer against its obligations.
pub fn verify_const(
    checked: &Checked,
    expr: &Expr,
    locals: &typed::Locals,
) -> (VerifiedFn, Vec<Diagnostic>) {
    let mut v = FnVerifier::new(checked, None, locals);
    let mut ps = PathState::new();
    let mut subst: HashMap<LocalId, Term> = HashMap::new();
    let _ = v.verify_expr(expr, &mut subst, &mut ps);
    (v.out, v.diags)
}
