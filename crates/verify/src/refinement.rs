//! Static concrete-to-abstract refinement verifier.
//!
//! Checks every `refinement` declaration in `Checked`:
//! - `init`: every concrete initial state maps under `project` to an allowed abstract initial state.
//! - `step`: from any concrete state satisfying struct invariants and `requires`, each public
//!   operation implements the abstract transition with matching projected state and observable output
//!   (or satisfies the declared `ensures` input/output relation).
//! - `internal`: internal rebalancing steps leave `project(state)` unchanged (stuttering) and, when
//!   `decreases (...)` is declared, strictly decrease a non-negative progress measure.
//!
//! Every discharged atomic obligation is validated by [`cert::check_goal`] via [`State::prove`].

use std::collections::{HashMap, HashSet};

use buri_diagnostics::diagnostics::{Diagnostic, Span};
use buri_semantics::compiler::semantics::resolve::Checked;
use buri_semantics::compiler::semantics::typed::{self, Expr, ExprKind, PatKind, PrimOp, Stmt};
use buri_semantics::compiler::semantics::types::{
    FieldId, FnId, LocalId, ParamRole, Prim, TraitId, Ty, TyConId, TyDef, TyKind,
};

use crate::cert::{Fact, Term};
use crate::cycles::LemmaCycles;
use crate::domain::State;
use crate::sym_eval::{self, cmp_fact, has_structural_equality};

const MAX_PATHS: usize = 64;
const MAX_INLINE_DEPTH: usize = 8;
const MAX_SEQ_DEPTH: usize = 8;

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum SymKey {
    Fn(FnId, Vec<Ty>),
    Field(TyConId, FieldId),
    TupleIndex(u32),
    ArrayLen,
    ArrayAt,
    ArrayGet,
    EnumVariant(TyConId, u32),
    StructCtor(TyConId),
    Mod,
    StrLit(String),
    CharLit(char),
    FloatLit(u64),
    UnitLit,
}

#[derive(Clone, Debug)]
enum SeqExpr {
    Literal(Vec<Term>),
    Push(Term, Term),
    PushFront(Term, Term),
    Concat(Term, Term),
    Reverse(Term),
    Take(Term, Term),
    Drop(Term, Term),
    Slice(Term, Term, Term),
}

#[derive(Clone, Debug)]
struct RefState {
    state: State,
    seq_defs: HashMap<Term, SeqExpr>,
    tuple_defs: HashMap<Term, Vec<Term>>,
    struct_defs: HashMap<Term, (TyConId, Vec<Term>)>,
    enum_defs: HashMap<Term, (TyConId, u32, Vec<Term>)>,
}

impl RefState {
    fn new() -> Self {
        Self {
            state: State::new(),
            seq_defs: HashMap::new(),
            tuple_defs: HashMap::new(),
            struct_defs: HashMap::new(),
            enum_defs: HashMap::new(),
        }
    }

    fn is_unreachable(&self) -> bool {
        self.state.is_contradictory()
    }

    fn lookup_def<T: Clone>(&self, map: &HashMap<Term, T>, t: &Term) -> Option<T> {
        map.get(t)
            .or_else(|| {
                self.state
                    .eq_class(t)
                    .into_iter()
                    .find_map(|eq| map.get(&eq))
            })
            .cloned()
    }

    fn lookup_seq(&self, t: &Term) -> Option<SeqExpr> {
        self.lookup_def(&self.seq_defs, t)
    }

    fn lookup_tuple(&self, t: &Term) -> Option<Vec<Term>> {
        self.lookup_def(&self.tuple_defs, t)
    }

    fn lookup_struct(&self, t: &Term) -> Option<(TyConId, Vec<Term>)> {
        self.lookup_def(&self.struct_defs, t)
    }

    fn lookup_enum(&self, t: &Term) -> Option<(TyConId, u32, Vec<Term>)> {
        self.lookup_def(&self.enum_defs, t)
    }
}

/// Bounded symbolic-path accumulator whose truncation flag is updated through
/// the Lean-verified `buri_kernel::verify_core::bounded_paths_*` predicates so
/// path-budget overflow cannot be silently ignored.
struct BoundedPaths<T> {
    items: Vec<T>,
    truncated: bool,
}

impl<T> BoundedPaths<T> {
    fn extend_with(&mut self, src: impl IntoIterator<Item = T>) {
        for item in src {
            if buri_kernel::verify_core::bounded_paths_push_truncates(self.items.len(), MAX_PATHS) {
                self.truncated =
                    buri_kernel::verify_core::bounded_paths_merge_truncated(self.truncated, true);
                break;
            }
            self.items.push(item);
        }
    }

    fn into_items_merging(self, truncated: &mut bool) -> Vec<T> {
        *truncated =
            buri_kernel::verify_core::bounded_paths_merge_truncated(*truncated, self.truncated);
        self.items
    }
}

struct RefinementVerifier<'a> {
    checked: &'a Checked,
    cycles: &'a LemmaCycles,
    refinement_name: &'a str,
    project: &'a typed::RefinementProject,
    project_local: Option<LocalId>,
    app_ids: HashMap<SymKey, u32>,
    float_lit_ids: HashSet<u32>,
    next_app: u32,
    next_var: u32,
    truncated: bool,
    precondition_diags: Vec<Diagnostic>,
    failed_requires: HashSet<(Span, FnId)>,
    failed_invariants: HashSet<(Span, TyConId)>,
    failed_checks: HashSet<(Span, &'static str)>,
}

impl<'a> RefinementVerifier<'a> {
    fn new(
        checked: &'a Checked,
        cycles: &'a LemmaCycles,
        refinement_name: &'a str,
        project: &'a typed::RefinementProject,
        project_local: Option<LocalId>,
    ) -> Self {
        Self {
            checked,
            cycles,
            refinement_name,
            project,
            project_local,
            app_ids: HashMap::new(),
            float_lit_ids: HashSet::new(),
            next_app: 1,
            next_var: 1,
            truncated: false,
            precondition_diags: Vec::new(),
            failed_requires: HashSet::new(),
            failed_invariants: HashSet::new(),
            failed_checks: HashSet::new(),
        }
    }

    fn record_check_failure(&mut self, span: Span, kind: &'static str, detail: impl Into<String>) {
        if self.failed_checks.insert((span, kind)) {
            self.precondition_diags.push(fail_diag(
                span,
                format!("refinement `{}`: {}", self.refinement_name, detail.into()),
            ));
        }
    }

    fn check_int_range(&mut self, prim: Prim, term: &Term, span: Span, state: &State) {
        let ok = sym_eval::int_prim_range(prim).is_some_and(|(min_v, max_v)| {
            state
                .prove(&Fact::Le(Term::Const(min_v), term.clone()))
                .is_some()
                && state
                    .prove(&Fact::Le(term.clone(), Term::Const(max_v)))
                    .is_some()
        });
        if !ok {
            self.record_check_failure(span, "overflow", "integer arithmetic overflow");
        }
    }

    fn is_identical_float_lit(&self, lhs: &Term, rhs: &Term) -> bool {
        matches!(
            (lhs, rhs),
            (Term::App(a, _), Term::App(b, _)) if a == b && self.float_lit_ids.contains(a)
        )
    }

    fn extend_capped<T>(&mut self, dst: &mut Vec<T>, src: impl IntoIterator<Item = T>) {
        let mut bounded = BoundedPaths {
            items: std::mem::take(dst),
            truncated: false,
        };
        bounded.extend_with(src);
        *dst = bounded.into_items_merging(&mut self.truncated);
    }

    fn paths_complete(&self) -> bool {
        buri_kernel::verify_core::bounded_paths_is_complete(self.truncated)
    }

    fn fresh_var(&mut self) -> Term {
        let id = self.next_var;
        self.next_var = self.next_var.saturating_add(1);
        Term::Var(id)
    }

    fn app_id(&mut self, key: SymKey) -> u32 {
        if let Some(&id) = self.app_ids.get(&key) {
            return id;
        }
        let id = self.next_app;
        self.next_app = self.next_app.saturating_add(1);
        self.app_ids.insert(key, id);
        id
    }

    fn app(&mut self, key: SymKey, args: Vec<Term>) -> Term {
        let id = self.app_id(key);
        Term::App(id, args)
    }

    fn len_of(&mut self, arr: &Term) -> Term {
        self.app(SymKey::ArrayLen, vec![arr.clone()])
    }

    fn at_of(&mut self, arr: &Term, idx: &Term) -> Term {
        self.app(SymKey::ArrayAt, vec![arr.clone(), idx.clone()])
    }

    fn seq_builtin_name(&self, fid: FnId) -> Option<&str> {
        let info = self.checked.tables.fn_info(fid);
        if self.checked.list_module == Some(info.module)
            || (self.checked.str_module == Some(info.module) && info.name == "length")
        {
            Some(info.name.as_str())
        } else {
            None
        }
    }

    fn is_empty_fn(&self, fid: FnId) -> bool {
        let info = self.checked.tables.fn_info(fid);
        info.name == "isEmpty"
            && (self.checked.list_module == Some(info.module)
                || self.checked.str_module == Some(info.module))
    }

    fn is_pure_or_alloc_only(&self, fid: FnId) -> bool {
        sym_eval::is_pure_or_alloc_only(self.checked, fid)
    }

    fn struct_con_of(&self, ty: &Ty) -> Option<TyConId> {
        sym_eval::struct_con_of(self.checked, ty)
    }

    fn is_list_or_str(&self, ty: &Ty) -> bool {
        sym_eval::is_list_or_str(self.checked, ty)
    }

    fn assume_type_facts(
        &mut self,
        ty: &Ty,
        val: &Term,
        mut st: RefState,
        depth: usize,
    ) -> Vec<RefState> {
        if depth == 0 {
            return vec![st];
        }
        if self.is_list_or_str(ty) {
            let len = self.len_of(val);
            st.state.assume(Fact::Le(Term::Const(0), len.clone()));
            st.state
                .assume(Fact::Le(len, Term::Const(i64::MAX as i128)));
            return vec![st];
        }
        if let TyKind::Con(con, _) = ty.kind() {
            if let TyDef::Prim(p) = self.checked.tables.tycon(*con).def {
                if let Some((min_v, max_v)) = sym_eval::int_prim_range(p) {
                    st.state.assume(Fact::Le(Term::Const(min_v), val.clone()));
                    st.state.assume(Fact::Le(val.clone(), Term::Const(max_v)));
                }
                return vec![st];
            }
        }
        if let Some(con) = self.struct_con_of(ty) {
            let mut states = vec![st];
            // Assume struct invariants across all feasible disjunctive branches.
            if let Some(invs) = self.checked.struct_invariants.get(&con).cloned() {
                let mut sub = HashMap::new();
                sub.insert(invs.self_local, val.clone());
                for c in &invs.clauses {
                    let mut next = Vec::new();
                    for s in states {
                        let assumed = self.assume_bool(&c.expr, true, &sub, s, 0);
                        self.extend_capped(&mut next, assumed);
                    }
                    states = next;
                }
            }
            // Assume type facts (e.g. non-negative list lengths) for struct fields.
            let field_tys: Vec<Ty> = self
                .checked
                .tables
                .tycon(con)
                .fields()
                .iter()
                .map(|f| f.ty)
                .collect();
            for (i, fty) in field_tys.into_iter().enumerate() {
                let ft = self.app(SymKey::Field(con, FieldId::declared(i)), vec![val.clone()]);
                let mut next = Vec::new();
                for s in states {
                    let f_states = self.assume_type_facts(&fty, &ft, s, depth.saturating_sub(1));
                    self.extend_capped(&mut next, f_states);
                }
                states = next;
            }
            return states;
        }
        vec![st]
    }

    fn check_struct_invariants(
        &mut self,
        con: TyConId,
        val: &Term,
        span: Span,
        st: &RefState,
        depth: usize,
    ) {
        let Some(invs) = self.checked.struct_invariants.get(&con).cloned() else {
            return;
        };
        let mut sub = HashMap::new();
        sub.insert(invs.self_local, val.clone());
        for clause in &invs.clauses {
            if !self.prove_bool_expr(&clause.expr, &sub, st.clone(), depth.saturating_add(1))
                && self.failed_invariants.insert((span, con))
            {
                let sname = &self.checked.tables.tycon(con).name;
                self.precondition_diags.push(fail_diag(
                    span,
                    format!(
                        "refinement `{}`: invariant of `{sname}`",
                        self.refinement_name
                    ),
                ));
            }
        }
    }

    /// Symbolically evaluate `expr` under `subst`, returning all reachable `(state, value)` paths.
    fn eval_expr(
        &mut self,
        expr: &Expr,
        subst: &HashMap<LocalId, Term>,
        st: RefState,
        depth: usize,
    ) -> Vec<(RefState, Term)> {
        match &expr.kind {
            ExprKind::Int(m, neg) => {
                let t = sym_eval::int_lit_term(m.get(), *neg, || self.fresh_var());
                vec![(st, t)]
            }
            ExprKind::Bool(b) => vec![(st, Term::Const(i128::from(*b)))],
            ExprKind::Str(s) => {
                let t = self.app(SymKey::StrLit(s.as_str().to_string()), vec![]);
                let len = self.len_of(&t);
                let mut s1 = st;
                s1.state.assume(Fact::Eq(
                    len,
                    Term::Const(s.as_str().chars().count() as i128),
                ));
                vec![(s1, t)]
            }
            ExprKind::Char(c) => vec![(st, self.app(SymKey::CharLit(*c), vec![]))],
            ExprKind::Float(f) => {
                let id = self.app_id(SymKey::FloatLit(f.to_bits()));
                self.float_lit_ids.insert(id);
                vec![(st, Term::App(id, vec![]))]
            }
            ExprKind::Unit => vec![(st, self.app(SymKey::UnitLit, vec![]))],
            ExprKind::Local(l) => {
                let t = subst.get(l).cloned().unwrap_or_else(|| self.fresh_var());
                vec![(st, t)]
            }
            ExprKind::Block { stmts, tail } => {
                let mut states = vec![(st, subst.clone())];
                for s in stmts {
                    let mut next = Vec::new();
                    for (cur_st, cur_sub) in states {
                        let res = self.eval_stmt(s, cur_sub, cur_st, depth);
                        self.extend_capped(&mut next, res);
                    }
                    states = next;
                }
                let mut out = Vec::new();
                for (cur_st, cur_sub) in states {
                    match tail {
                        Some(t) => {
                            let res = self.eval_expr(t, &cur_sub, cur_st, depth);
                            self.extend_capped(&mut out, res);
                        }
                        None => {
                            let v = self.fresh_var();
                            self.extend_capped(&mut out, std::iter::once((cur_st, v)));
                        }
                    }
                }
                out
            }
            ExprKind::If { cond, then, else_ } => {
                let mut out = Vec::new();
                for s_then in self.assume_bool(cond, true, subst, st.clone(), depth) {
                    let res = self.eval_expr(then, subst, s_then, depth);
                    self.extend_capped(&mut out, res);
                }
                for s_else in self.assume_bool(cond, false, subst, st, depth) {
                    let res = self.eval_expr(else_, subst, s_else, depth);
                    self.extend_capped(&mut out, res);
                }
                out
            }
            ExprKind::Match { scrutinee, arms } => {
                let mut out = Vec::new();
                for (s0, scrut_t) in self.eval_expr(scrutinee, subst, st, depth) {
                    for arm in arms {
                        for (arm_st, arm_sub) in
                            self.assume_pattern(&arm.pattern, &scrut_t, subst.clone(), s0.clone())
                        {
                            let guarded = match &arm.guard {
                                Some(g) => self.assume_bool(g, true, &arm_sub, arm_st, depth),
                                None => vec![arm_st],
                            };
                            for gs in guarded {
                                let res = self.eval_expr(&arm.body, &arm_sub, gs, depth);
                                self.extend_capped(&mut out, res);
                            }
                        }
                    }
                }
                out
            }
            ExprKind::Prim { op, prim, args } => {
                let [lhs, rhs] = &**args;
                self.eval_prim_binop((*op, *prim), (lhs, rhs), expr.span, subst, st, depth)
            }
            ExprKind::Unary { op, prim, arg } => {
                let mut out = Vec::new();
                for (s1, at) in self.eval_expr(arg, subst, st, depth) {
                    let t = match sym_eval::int_unop_term(*op, prim.prim(), at) {
                        Some(t) => {
                            self.check_int_range(prim.prim(), &t, expr.span, &s1.state);
                            t
                        }
                        None => self.fresh_var(),
                    };
                    out.push((s1, t));
                }
                out
            }
            ExprKind::StructLit { con, fields, .. } => {
                let evaluated = self.eval_expr_list(fields, subst, st, depth);
                let mut out = Vec::new();
                for (mut s1, fterms) in evaluated {
                    let val = self.app(SymKey::StructCtor(*con), fterms.clone());
                    for (i, ft) in fterms.iter().enumerate() {
                        let proj =
                            self.app(SymKey::Field(*con, FieldId::declared(i)), vec![val.clone()]);
                        s1.state.assume(Fact::Eq(proj, ft.clone()));
                    }
                    s1.struct_defs.insert(val.clone(), (*con, fterms));
                    self.check_struct_invariants(*con, &val, expr.span, &s1, depth);
                    out.push((s1, val));
                }
                out
            }
            ExprKind::StructUpdate { con, base, updates } => {
                let field_count = self.checked.tables.tycon(*con).fields().len();
                let mut out = Vec::new();
                for (s0, base_t) in self.eval_expr(base, subst, st, depth) {
                    let update_exprs: Vec<Expr> = updates.iter().map(|(_, e)| e.clone()).collect();
                    for (mut s1, uterms) in self.eval_expr_list(&update_exprs, subst, s0, depth) {
                        let mut umap: HashMap<FieldId, Term> = HashMap::new();
                        for ((fid, _), ut) in updates.iter().zip(uterms) {
                            umap.insert(*fid, ut);
                        }
                        let mut fterms = Vec::with_capacity(field_count);
                        for i in 0..field_count {
                            let fid = FieldId::declared(i);
                            let ft = match umap.get(&fid) {
                                Some(t) => t.clone(),
                                None => self.resolve_field(*con, fid, &base_t, &s1),
                            };
                            fterms.push(ft);
                        }
                        let val = self.app(SymKey::StructCtor(*con), fterms.clone());
                        for (i, ft) in fterms.iter().enumerate() {
                            let proj = self
                                .app(SymKey::Field(*con, FieldId::declared(i)), vec![val.clone()]);
                            s1.state.assume(Fact::Eq(proj, ft.clone()));
                        }
                        s1.struct_defs.insert(val.clone(), (*con, fterms));
                        self.check_struct_invariants(*con, &val, expr.span, &s1, depth);
                        out.push((s1, val));
                    }
                }
                out
            }
            ExprKind::Field { base, index } => self
                .eval_expr(base, subst, st, depth)
                .into_iter()
                .map(|(s1, bt)| {
                    let ft = self
                        .struct_con_of(&base.ty)
                        .map(|con| self.resolve_field(con, *index, &bt, &s1))
                        .unwrap_or_else(|| self.fresh_var());
                    (s1, ft)
                })
                .collect(),
            ExprKind::Tuple(elems) => {
                let mut out = Vec::new();
                for (mut s1, eterms) in self.eval_expr_list(elems, subst, st, depth) {
                    let tup = self.fresh_var();
                    for (i, et) in eterms.iter().enumerate() {
                        let proj = self.app(SymKey::TupleIndex(i as u32), vec![tup.clone()]);
                        s1.state.assume(Fact::Eq(proj, et.clone()));
                    }
                    s1.tuple_defs.insert(tup.clone(), eterms);
                    out.push((s1, tup));
                }
                out
            }
            ExprKind::TupleIndex { base, index } => {
                let idx = index.index();
                let mut out = Vec::new();
                for (s1, bt) in self.eval_expr(base, subst, st, depth) {
                    let t = s1
                        .lookup_tuple(&bt)
                        .and_then(|v| v.get(idx).cloned())
                        .unwrap_or_else(|| self.app(SymKey::TupleIndex(idx as u32), vec![bt]));
                    out.push((s1, t));
                }
                out
            }
            ExprKind::EnumLit {
                con, variant, args, ..
            } => {
                let vidx = variant.index() as u32;
                let mut out = Vec::new();
                for (mut s1, targs) in self.eval_expr_list(args, subst, st, depth) {
                    let val = self.app(SymKey::EnumVariant(*con, vidx), targs.clone());
                    s1.enum_defs.insert(val.clone(), (*con, vidx, targs));
                    out.push((s1, val));
                }
                out
            }
            ExprKind::Array { elems, .. } => {
                let mut out = Vec::new();
                for (mut s1, eterms) in self.eval_expr_list(elems, subst, st, depth) {
                    let arr = self.fresh_var();
                    let len = self.len_of(&arr);
                    s1.state
                        .assume(Fact::Eq(len, Term::Const(eterms.len() as i128)));
                    for (i, et) in eterms.iter().enumerate() {
                        let at_i = self.at_of(&arr, &Term::Const(i as i128));
                        s1.state.assume(Fact::Eq(at_i, et.clone()));
                    }
                    s1.seq_defs.insert(arr.clone(), SeqExpr::Literal(eterms));
                    out.push((s1, arr));
                }
                out
            }
            ExprKind::CallValue { callee, args } => {
                if matches!(&callee.kind, ExprKind::Local(l) if Some(*l) == self.project_local) {
                    let mut out = Vec::new();
                    for (s1, arg_terms) in self.eval_expr_list(args, subst, st, depth) {
                        let res = self.eval_project_with_args(&arg_terms, s1, depth);
                        self.extend_capped(&mut out, res);
                    }
                    return out;
                }
                self.record_check_failure(
                    expr.span,
                    "unsupported-call-value",
                    "unsupported indirect function call in refinement",
                );
                vec![(st, self.fresh_var())]
            }
            ExprKind::CallFn { func, args } => {
                let callee = func.id;
                let mut out = Vec::new();
                for (s1, arg_terms) in self.eval_expr_list(args, subst, st, depth) {
                    let res =
                        self.eval_call_fn(callee, &func.targs, &arg_terms, expr.span, s1, depth);
                    self.extend_capped(&mut out, res);
                }
                out
            }
            ExprKind::Index { base, index, .. } => {
                let mut out = Vec::new();
                for (s1, arr) in self.eval_expr(base, subst, st, depth) {
                    for (mut s2, idx) in self.eval_expr(index, subst, s1, depth) {
                        let len = self.len_of(&arr);
                        let in_bounds = sym_eval::prove_list_at_bounds(&mut s2.state, len, &idx);
                        if !in_bounds {
                            self.record_check_failure(expr.span, "index", "index bounds");
                        }
                        let val = self.app(SymKey::ArrayGet, vec![arr.clone(), idx]);
                        self.extend_capped(&mut out, std::iter::once((s2, val)));
                    }
                }
                out
            }
            ExprKind::CallTrait { trait_id, args, .. } => {
                if let (Some(op), Some(prim), [lhs, rhs]) = (
                    sym_eval::trait_arith_op(*trait_id),
                    sym_eval::int_prim_of(self.checked, &expr.ty),
                    args.as_slice(),
                ) {
                    return self.eval_prim_binop(
                        (op, prim),
                        (lhs, rhs),
                        expr.span,
                        subst,
                        st,
                        depth,
                    );
                }
                self.record_check_failure(
                    expr.span,
                    "unsupported",
                    "unsupported expression (`?`, loop, or trait call) in refinement",
                );
                vec![(st, self.fresh_var())]
            }
            ExprKind::Try { .. } | ExprKind::Loop { .. } | ExprKind::Continue { .. } => {
                self.record_check_failure(
                    expr.span,
                    "unsupported",
                    "unsupported expression (`?`, loop, or trait call) in refinement",
                );
                vec![(st, self.fresh_var())]
            }
            ExprKind::And { lhs, rhs } => {
                let mut out = Vec::new();
                for s_false in self.assume_bool(lhs, false, subst, st.clone(), depth) {
                    self.extend_capped(&mut out, std::iter::once((s_false, Term::Const(0))));
                }
                for s_true in self.assume_bool(lhs, true, subst, st, depth) {
                    let res = self.eval_expr(rhs, subst, s_true, depth);
                    self.extend_capped(&mut out, res);
                }
                out
            }
            ExprKind::Or { lhs, rhs } => {
                let mut out = Vec::new();
                for s_true in self.assume_bool(lhs, true, subst, st.clone(), depth) {
                    self.extend_capped(&mut out, std::iter::once((s_true, Term::Const(1))));
                }
                for s_false in self.assume_bool(lhs, false, subst, st, depth) {
                    let res = self.eval_expr(rhs, subst, s_false, depth);
                    self.extend_capped(&mut out, res);
                }
                out
            }
            ExprKind::Template { parts } => {
                let exprs: Vec<Expr> = parts
                    .iter()
                    .filter_map(|p| match p {
                        typed::TemplatePart::Hole(h)
                        | typed::TemplatePart::Shown { value: h, .. } => Some(h.clone()),
                        typed::TemplatePart::Text(_) => None,
                    })
                    .collect();
                self.eval_expr_list(&exprs, subst, st, depth)
                    .into_iter()
                    .map(|(s1, _)| (s1, self.fresh_var()))
                    .collect()
            }
            ExprKind::CtxLit { bindings, .. } => {
                let exprs: Vec<Expr> = bindings.iter().map(|(_, e)| e.clone()).collect();
                self.eval_expr_list(&exprs, subst, st, depth)
                    .into_iter()
                    .map(|(s1, _)| (s1, self.fresh_var()))
                    .collect()
            }
            ExprKind::CtxGet { base, .. } => self
                .eval_expr(base, subst, st, depth)
                .into_iter()
                .map(|(s1, _)| (s1, self.fresh_var()))
                .collect(),
            ExprKind::Const(_)
            | ExprKind::FnRef(_)
            | ExprKind::FuncRef(_)
            | ExprKind::CallFunc { .. }
            | ExprKind::Lambda { .. }
            | ExprKind::Forall(_)
            | ExprKind::Old(_)
            | ExprKind::Closure { .. }
            | ExprKind::CtxCall { .. }
            | ExprKind::Intrinsic { .. }
            | ExprKind::Error => vec![(st, self.fresh_var())],
        }
    }

    fn eval_prim_binop(
        &mut self,
        (op, prim): (PrimOp, Prim),
        (lhs, rhs): (&Expr, &Expr),
        span: Span,
        subst: &HashMap<LocalId, Term>,
        st: RefState,
        depth: usize,
    ) -> Vec<(RefState, Term)> {
        let mut out = Vec::new();
        for (s1, lt) in self.eval_expr(lhs, subst, st, depth) {
            for (s2, rt) in self.eval_expr(rhs, subst, s1, depth) {
                let t = if let Some(t) =
                    sym_eval::int_binop_term(op, prim, lt.clone(), rt.clone(), |l, r| {
                        self.app(SymKey::Mod, vec![l, r])
                    }) {
                    if matches!(op, PrimOp::Div | PrimOp::Rem) {
                        let non_zero = s2
                            .state
                            .prove(&Fact::Ne(rt.clone(), Term::Const(0)))
                            .is_some();
                        let no_min_neg1 = !prim.is_signed()
                            || s2.state.prove(&Fact::Ne(rt, Term::Const(-1))).is_some()
                            || s2
                                .state
                                .prove(&Fact::Le(Term::Const(0), lt.clone()))
                                .is_some();
                        if !(non_zero && no_min_neg1) {
                            self.record_check_failure(
                                span,
                                "div-zero",
                                "division or remainder by zero or signed MIN / -1",
                            );
                        }
                    } else {
                        self.check_int_range(prim, &t, span, &s2.state);
                    }
                    t
                } else {
                    self.fresh_var()
                };
                self.extend_capped(&mut out, std::iter::once((s2, t)));
            }
        }
        out
    }

    fn eval_expr_list(
        &mut self,
        exprs: &[Expr],
        subst: &HashMap<LocalId, Term>,
        st: RefState,
        depth: usize,
    ) -> Vec<(RefState, Vec<Term>)> {
        let mut acc: Vec<(RefState, Vec<Term>)> = vec![(st, Vec::with_capacity(exprs.len()))];
        for e in exprs {
            let mut next = Vec::new();
            for (cur_st, cur_vals) in acc {
                let paths: Vec<_> = self
                    .eval_expr(e, subst, cur_st, depth)
                    .into_iter()
                    .map(|(s1, v)| {
                        let mut vs = cur_vals.clone();
                        vs.push(v);
                        (s1, vs)
                    })
                    .collect();
                self.extend_capped(&mut next, paths);
            }
            acc = next;
        }
        acc
    }

    fn eval_stmt(
        &mut self,
        stmt: &Stmt,
        subst: HashMap<LocalId, Term>,
        st: RefState,
        depth: usize,
    ) -> Vec<(RefState, HashMap<LocalId, Term>)> {
        match stmt {
            Stmt::Let { pattern, value, .. } => {
                let mut out = Vec::new();
                for (s1, val_t) in self.eval_expr(value, &subst, st, depth) {
                    let pat_paths = self.assume_pattern(pattern, &val_t, subst.clone(), s1);
                    self.extend_capped(&mut out, pat_paths);
                }
                out
            }
            Stmt::Expr(e) => self
                .eval_expr(e, &subst, st, depth)
                .into_iter()
                .map(|(s1, _)| (s1, subst.clone()))
                .collect(),
        }
    }

    fn resolve_field(&mut self, con: TyConId, fid: FieldId, base: &Term, st: &RefState) -> Term {
        st.lookup_struct(base)
            .and_then(|(_, fields)| fields.get(fid.index()).cloned())
            .unwrap_or_else(|| self.app(SymKey::Field(con, fid), vec![base.clone()]))
    }

    fn eval_project_with_args(
        &mut self,
        args: &[Term],
        st: RefState,
        depth: usize,
    ) -> Vec<(RefState, Term)> {
        let mut psub = HashMap::new();
        for (&pl, at) in self.project.params.iter().zip(args.iter()) {
            psub.insert(pl, at.clone());
        }
        self.eval_expr(&self.project.body, &psub, st, depth.saturating_add(1))
    }

    fn eval_project_on_state(
        &mut self,
        state_term: &Term,
        st: RefState,
        depth: usize,
    ) -> Vec<(RefState, Term)> {
        let mut args = Vec::with_capacity(self.project.params.len());
        for i in 0..self.project.params.len() {
            if i == self.project.state_param {
                args.push(state_term.clone());
            } else {
                args.push(self.fresh_var());
            }
        }
        self.eval_project_with_args(&args, st, depth)
    }

    fn eval_call_fn(
        &mut self,
        callee: FnId,
        targs: &[Ty],
        arg_terms: &[Term],
        call_span: Span,
        mut st: RefState,
        depth: usize,
    ) -> Vec<(RefState, Term)> {
        // 1. Establish callee `requires` preconditions under the current path
        //    state before builtin dispatch, inlining, or assuming `ensures`.
        if let Some(fc) = self.checked.fn_contracts.get(&callee).cloned() {
            if !fc.requires.is_empty() {
                let mut csub = HashMap::new();
                for (pl, at) in fc.params.iter().zip(arg_terms.iter()) {
                    csub.insert(*pl, at.clone());
                }
                for req in &fc.requires {
                    if !self.prove_bool_expr(&req.expr, &csub, st.clone(), depth.saturating_add(1))
                        && self.failed_requires.insert((call_span, callee))
                    {
                        let cname = &self.checked.tables.fn_info(callee).name;
                        self.precondition_diags.push(fail_diag(
                            call_span,
                            format!(
                                "refinement `{}`: precondition of `{cname}`",
                                self.refinement_name
                            ),
                        ));
                    }
                }
            }
        }

        // 2. Built-in list / sequence operations with exact length + element semantics.
        match (self.seq_builtin_name(callee), arg_terms) {
            (Some("length"), [recv]) => {
                let len = self.len_of(recv);
                st.state.assume(Fact::Le(Term::Const(0), len.clone()));
                st.state
                    .assume(Fact::Le(len.clone(), Term::Const(i64::MAX as i128)));
                return vec![(st, len)];
            }
            (Some("empty"), []) => {
                let arr = self.fresh_var();
                let len = self.len_of(&arr);
                st.state.assume(Fact::Eq(len, Term::Const(0)));
                st.seq_defs
                    .insert(arr.clone(), SeqExpr::Literal(Vec::new()));
                return vec![(st, arr)];
            }
            (Some("at"), [arr, idx]) => {
                let len = self.len_of(arr);
                let in_bounds = sym_eval::prove_list_at_bounds(&mut st.state, len, idx);
                if !in_bounds {
                    self.record_check_failure(call_span, "at", "list index bounds of `at`");
                }
                return self.resolve_at(arr, idx, st, MAX_SEQ_DEPTH);
            }
            (Some("get"), [arr, idx]) => {
                return vec![(
                    st,
                    self.app(SymKey::ArrayGet, vec![arr.clone(), idx.clone()]),
                )];
            }
            (Some("push"), [base, _ctx, item]) => {
                let res = self.fresh_var();
                let len_base = self.len_of(base);
                let len_res = self.len_of(&res);
                st.state.assume(Fact::Le(Term::Const(0), len_base.clone()));
                st.state
                    .assume(Fact::Eq(len_res, Term::add(len_base, Term::Const(1))));
                st.seq_defs
                    .insert(res.clone(), SeqExpr::Push(base.clone(), item.clone()));
                return vec![(st, res)];
            }
            (Some("pushFront"), [base, _ctx, item]) => {
                let res = self.fresh_var();
                let len_base = self.len_of(base);
                let len_res = self.len_of(&res);
                st.state.assume(Fact::Le(Term::Const(0), len_base.clone()));
                st.state
                    .assume(Fact::Eq(len_res, Term::add(len_base, Term::Const(1))));
                st.seq_defs
                    .insert(res.clone(), SeqExpr::PushFront(base.clone(), item.clone()));
                return vec![(st, res)];
            }
            (Some("concat"), [lhs, _ctx, rhs]) => {
                let res = self.fresh_var();
                let len_l = self.len_of(lhs);
                let len_r = self.len_of(rhs);
                let len_res = self.len_of(&res);
                st.state.assume(Fact::Le(Term::Const(0), len_l.clone()));
                st.state.assume(Fact::Le(Term::Const(0), len_r.clone()));
                st.state.assume(Fact::Eq(len_res, Term::add(len_l, len_r)));
                st.seq_defs
                    .insert(res.clone(), SeqExpr::Concat(lhs.clone(), rhs.clone()));
                return vec![(st, res)];
            }
            (Some("reverse"), [base, _ctx]) => {
                let res = self.fresh_var();
                let len_base = self.len_of(base);
                let len_res = self.len_of(&res);
                st.state.assume(Fact::Le(Term::Const(0), len_base.clone()));
                st.state.assume(Fact::Eq(len_res, len_base));
                st.seq_defs
                    .insert(res.clone(), SeqExpr::Reverse(base.clone()));
                return vec![(st, res)];
            }
            (Some("take"), [base, _ctx, n]) => {
                let res = self.fresh_var();
                let len_base = self.len_of(base);
                let len_res = self.len_of(&res);
                st.state.assume(Fact::Le(Term::Const(0), len_base.clone()));
                if st
                    .state
                    .prove(&Fact::Le(Term::Const(0), n.clone()))
                    .is_some()
                    && st.state.prove(&Fact::Le(n.clone(), len_base)).is_some()
                {
                    st.state.assume(Fact::Eq(len_res, n.clone()));
                    st.seq_defs
                        .insert(res.clone(), SeqExpr::Take(base.clone(), n.clone()));
                } else {
                    self.record_check_failure(call_span, "take", "list bounds of `take`");
                    st.state.assume(Fact::Le(Term::Const(0), len_res));
                }
                return vec![(st, res)];
            }
            (Some("drop"), [base, _ctx, n]) => {
                let res = self.fresh_var();
                let len_base = self.len_of(base);
                let len_res = self.len_of(&res);
                st.state.assume(Fact::Le(Term::Const(0), len_base.clone()));
                if st
                    .state
                    .prove(&Fact::Le(Term::Const(0), n.clone()))
                    .is_some()
                    && st
                        .state
                        .prove(&Fact::Le(n.clone(), len_base.clone()))
                        .is_some()
                {
                    st.state
                        .assume(Fact::Eq(len_res, Term::sub(len_base, n.clone())));
                    st.seq_defs
                        .insert(res.clone(), SeqExpr::Drop(base.clone(), n.clone()));
                } else {
                    self.record_check_failure(call_span, "drop", "list bounds of `drop`");
                    st.state.assume(Fact::Le(Term::Const(0), len_res));
                }
                return vec![(st, res)];
            }
            (Some("slice"), [base, _ctx, start, end]) => {
                let res = self.fresh_var();
                let len_base = self.len_of(base);
                let len_res = self.len_of(&res);
                st.state.assume(Fact::Le(Term::Const(0), len_base.clone()));
                if st
                    .state
                    .prove(&Fact::Le(Term::Const(0), start.clone()))
                    .is_some()
                    && st
                        .state
                        .prove(&Fact::Le(start.clone(), end.clone()))
                        .is_some()
                    && st.state.prove(&Fact::Le(end.clone(), len_base)).is_some()
                {
                    st.state
                        .assume(Fact::Eq(len_res, Term::sub(end.clone(), start.clone())));
                    st.seq_defs.insert(
                        res.clone(),
                        SeqExpr::Slice(base.clone(), start.clone(), end.clone()),
                    );
                } else {
                    self.record_check_failure(call_span, "slice", "list bounds of `slice`");
                    st.state.assume(Fact::Le(Term::Const(0), len_res));
                }
                return vec![(st, res)];
            }
            _ => {}
        }

        // 3. Inline user function body when available (and within inline budget).
        if depth < MAX_INLINE_DEPTH {
            if let Some(body) = self.checked.bodies.get(&callee).cloned() {
                let mut fsub = HashMap::new();
                for (&pl, at) in body.params.iter().zip(arg_terms.iter()) {
                    fsub.insert(pl, at.clone());
                }
                return self.eval_expr(&body.expr, &fsub, st, depth.saturating_add(1));
            }
        }

        // 4. Fallback: uninterpreted pure/alloc-only function symbol + `ensures` contracts
        //    (only assuming `ensures` when the callee is proven terminating).
        let res = if self.is_pure_or_alloc_only(callee) {
            let info = self.checked.tables.fn_info(callee);
            let pure_args: Vec<Term> = arg_terms
                .iter()
                .zip(info.params.iter())
                .filter(|(_, p)| p.role != ParamRole::Ctx)
                .map(|(t, _)| t.clone())
                .collect();
            self.app(SymKey::Fn(callee, targs.to_vec()), pure_args)
        } else {
            self.fresh_var()
        };
        let mut states = vec![st];
        if let Some(fc) = self.checked.fn_contracts.get(&callee).cloned() {
            if !fc.ensures.is_empty() {
                if !buri_kernel::verify_core::can_assume_callee_ensures(
                    self.checked.bodies.contains_key(&callee),
                    crate::is_trusted_bodyless_ensures(self.checked, callee),
                    self.cycles.is_unmeasured_cycle(callee),
                    false,
                ) {
                    let cname = &self.checked.tables.fn_info(callee).name;
                    let msg = if self.cycles.is_unmeasured_cycle(callee) {
                        format!(
                            "cannot assume `ensures` of recursive `{cname}` without `decreases`"
                        )
                    } else {
                        format!("cannot assume `ensures` of bodyless `{cname}`")
                    };
                    self.record_check_failure(call_span, "nonterminating-ensures", msg);
                } else {
                    let mut csub = HashMap::new();
                    for (pl, at) in fc.params.iter().zip(arg_terms.iter()) {
                        csub.insert(*pl, at.clone());
                    }
                    let _ = fc.ret_local.map(|rl| csub.insert(rl, res.clone()));
                    for ens in &fc.ensures {
                        let mut next = Vec::new();
                        for s in states {
                            let assumed = self.assume_bool(&ens.expr, true, &csub, s, depth);
                            self.extend_capped(&mut next, assumed);
                        }
                        states = next;
                    }
                }
            }
        }
        states.into_iter().map(|s| (s, res.clone())).collect()
    }

    /// Resolve `arr.at(idx)` across sequence constructors (`Push`, `PushFront`, `Concat`,
    /// `Reverse`, `Take`, `Drop`, `Slice`, `Literal`), returning exhaustive path splits.
    fn resolve_at(
        &mut self,
        arr: &Term,
        idx: &Term,
        st: RefState,
        depth: usize,
    ) -> Vec<(RefState, Term)> {
        if st.is_unreachable() {
            return Vec::new();
        }
        if depth == 0 {
            let t = self.at_of(arr, idx);
            return vec![(st, t)];
        }
        let Some(seq) = st.lookup_seq(arr) else {
            let t = self.at_of(arr, idx);
            return vec![(st, t)];
        };
        let next = depth.saturating_sub(1);
        match seq {
            SeqExpr::Literal(elems) => {
                let mut out = Vec::new();
                for (k, et) in elems.into_iter().enumerate() {
                    let mut b = st.clone();
                    b.state
                        .assume(Fact::Eq(idx.clone(), Term::Const(k as i128)));
                    if !b.is_unreachable() {
                        out.push((b, et));
                    }
                }
                out
            }
            SeqExpr::Push(base, item) => {
                let len_base = self.len_of(&base);
                let mut out = Vec::new();
                if st
                    .state
                    .prove(&Fact::Le(len_base.clone(), idx.clone()))
                    .is_none()
                {
                    let mut b1 = st.clone();
                    b1.state.assume(Fact::Lt(idx.clone(), len_base.clone()));
                    out.extend(self.resolve_at(&base, idx, b1, next));
                }
                if st
                    .state
                    .prove(&Fact::Lt(idx.clone(), len_base.clone()))
                    .is_none()
                {
                    let mut b2 = st;
                    b2.state.assume(Fact::Eq(idx.clone(), len_base));
                    if !b2.is_unreachable() {
                        out.push((b2, item));
                    }
                }
                out
            }
            SeqExpr::PushFront(base, item) => {
                let mut out = Vec::new();
                if st
                    .state
                    .prove(&Fact::Lt(Term::Const(0), idx.clone()))
                    .is_none()
                {
                    let mut b1 = st.clone();
                    b1.state.assume(Fact::Eq(idx.clone(), Term::Const(0)));
                    if !b1.is_unreachable() {
                        out.push((b1, item));
                    }
                }
                if st
                    .state
                    .prove(&Fact::Le(idx.clone(), Term::Const(0)))
                    .is_none()
                {
                    let mut b2 = st;
                    b2.state.assume(Fact::Lt(Term::Const(0), idx.clone()));
                    let j = self.fresh_var();
                    b2.state
                        .assume(Fact::Eq(j.clone(), Term::sub(idx.clone(), Term::Const(1))));
                    out.extend(self.resolve_at(&base, &j, b2, next));
                }
                out
            }
            SeqExpr::Concat(lhs, rhs) => {
                let len_l = self.len_of(&lhs);
                let mut out = Vec::new();
                if st
                    .state
                    .prove(&Fact::Le(len_l.clone(), idx.clone()))
                    .is_none()
                {
                    let mut b1 = st.clone();
                    b1.state.assume(Fact::Lt(idx.clone(), len_l.clone()));
                    out.extend(self.resolve_at(&lhs, idx, b1, next));
                }
                if st
                    .state
                    .prove(&Fact::Lt(idx.clone(), len_l.clone()))
                    .is_none()
                {
                    let mut b2 = st;
                    b2.state.assume(Fact::Le(len_l.clone(), idx.clone()));
                    let j = self.fresh_var();
                    b2.state
                        .assume(Fact::Eq(j.clone(), Term::sub(idx.clone(), len_l)));
                    out.extend(self.resolve_at(&rhs, &j, b2, next));
                }
                out
            }
            SeqExpr::Reverse(base) => {
                let len_base = self.len_of(&base);
                let mut b = st;
                let j = self.fresh_var();
                let rev_idx = Term::sub(Term::sub(len_base, Term::Const(1)), idx.clone());
                b.state.assume(Fact::Eq(j.clone(), rev_idx));
                self.resolve_at(&base, &j, b, next)
            }
            SeqExpr::Take(base, _n) => self.resolve_at(&base, idx, st, next),
            SeqExpr::Drop(base, n) => {
                let mut b = st;
                let j = self.fresh_var();
                b.state
                    .assume(Fact::Eq(j.clone(), Term::add(idx.clone(), n)));
                self.resolve_at(&base, &j, b, next)
            }
            SeqExpr::Slice(base, start, _end) => {
                let mut b = st;
                let j = self.fresh_var();
                b.state
                    .assume(Fact::Eq(j.clone(), Term::add(start, idx.clone())));
                self.resolve_at(&base, &j, b, next)
            }
        }
    }

    /// Assume boolean expression `expr` has truth value `truth`, splitting paths
    /// on negated `&&` and positive `||` so branch conditions stay exact.
    fn assume_bool(
        &mut self,
        expr: &Expr,
        truth: bool,
        subst: &HashMap<LocalId, Term>,
        st: RefState,
        depth: usize,
    ) -> Vec<RefState> {
        match &expr.kind {
            ExprKind::Bool(b) => {
                if *b == truth {
                    vec![st]
                } else {
                    Vec::new()
                }
            }
            ExprKind::Unary {
                op: typed::UnaryOp::Not,
                arg,
                ..
            } => self.assume_bool(arg, !truth, subst, st, depth),
            ExprKind::And { lhs, rhs } => {
                if truth {
                    let mut out = Vec::new();
                    for s1 in self.assume_bool(lhs, true, subst, st, depth) {
                        out.extend(self.assume_bool(rhs, true, subst, s1, depth));
                    }
                    out
                } else {
                    let mut out = self.assume_bool(lhs, false, subst, st.clone(), depth);
                    for s1 in self.assume_bool(lhs, true, subst, st, depth) {
                        out.extend(self.assume_bool(rhs, false, subst, s1, depth));
                    }
                    out
                }
            }
            ExprKind::Or { lhs, rhs } => {
                if !truth {
                    let mut out = Vec::new();
                    for s1 in self.assume_bool(lhs, false, subst, st, depth) {
                        out.extend(self.assume_bool(rhs, false, subst, s1, depth));
                    }
                    out
                } else {
                    let mut out = self.assume_bool(lhs, true, subst, st.clone(), depth);
                    for s1 in self.assume_bool(lhs, false, subst, st, depth) {
                        out.extend(self.assume_bool(rhs, true, subst, s1, depth));
                    }
                    out
                }
            }
            ExprKind::Prim { op, prim, args } => {
                let [lhs, rhs] = &**args;
                let mut out = Vec::new();
                for (s1, lt) in self.eval_expr(lhs, subst, st, depth) {
                    for (mut s2, rt) in self.eval_expr(rhs, subst, s1, depth) {
                        sym_eval::assume_cmp_fact(&mut s2.state, *op, *prim, lt.clone(), rt, truth);
                        if !s2.is_unreachable() {
                            out.push(s2);
                        }
                    }
                }
                out
            }
            ExprKind::CallFn { func, args } if self.is_empty_fn(func.id) => args
                .first()
                .map(|a0| {
                    let mut out = Vec::new();
                    for (mut s1, recv) in self.eval_expr(a0, subst, st, depth) {
                        let len = self.len_of(&recv);
                        sym_eval::assume_is_empty(&mut s1.state, len, truth);
                        if !s1.is_unreachable() {
                            out.push(s1);
                        }
                    }
                    out
                })
                .unwrap_or_default(),
            ExprKind::Int(..)
            | ExprKind::Float(_)
            | ExprKind::Str(_)
            | ExprKind::Char(_)
            | ExprKind::Unit
            | ExprKind::Local(_)
            | ExprKind::Const(_)
            | ExprKind::FnRef(_)
            | ExprKind::FuncRef(_)
            | ExprKind::CallValue { .. }
            | ExprKind::CallFn { .. }
            | ExprKind::CallFunc { .. }
            | ExprKind::CallTrait { .. }
            | ExprKind::StructLit { .. }
            | ExprKind::StructUpdate { .. }
            | ExprKind::EnumLit { .. }
            | ExprKind::Tuple(_)
            | ExprKind::Array { .. }
            | ExprKind::Field { .. }
            | ExprKind::TupleIndex { .. }
            | ExprKind::Index { .. }
            | ExprKind::Block { .. }
            | ExprKind::If { .. }
            | ExprKind::Match { .. }
            | ExprKind::Lambda { .. }
            | ExprKind::Try { .. }
            | ExprKind::Forall(_)
            | ExprKind::Old(_)
            | ExprKind::Loop { .. }
            | ExprKind::Continue { .. }
            | ExprKind::Closure { .. }
            | ExprKind::Unary { .. }
            | ExprKind::Template { .. }
            | ExprKind::CtxLit { .. }
            | ExprKind::CtxGet { .. }
            | ExprKind::CtxCall { .. }
            | ExprKind::Intrinsic { .. }
            | ExprKind::Error => {
                let mut out = Vec::new();
                for (mut s1, t) in self.eval_expr(expr, subst, st, depth) {
                    sym_eval::assume_bool_val(&mut s1.state, t, truth);
                    if !s1.is_unreachable() {
                        out.push(s1);
                    }
                }
                out
            }
        }
    }

    fn assume_pattern(
        &mut self,
        pat: &typed::Pattern,
        val: &Term,
        mut subst: HashMap<LocalId, Term>,
        mut st: RefState,
    ) -> Vec<(RefState, HashMap<LocalId, Term>)> {
        match &pat.kind {
            PatKind::Wild => vec![(st, subst)],
            PatKind::Bind { local, sub } => {
                subst.insert(*local, val.clone());
                let states = self.assume_type_facts(&pat.ty, val, st, 2);
                match sub {
                    Some(inner) => {
                        let mut out = Vec::new();
                        for s in states {
                            let res = self.assume_pattern(inner, val, subst.clone(), s);
                            self.extend_capped(&mut out, res);
                        }
                        out
                    }
                    None => states
                        .into_iter()
                        .filter(|s| !s.is_unreachable())
                        .map(|s| (s, subst.clone()))
                        .collect(),
                }
            }
            PatKind::Int(m, neg) => {
                sym_eval::assume_int_lit_eq(&mut st.state, val, m.get(), *neg);
                if st.is_unreachable() {
                    Vec::new()
                } else {
                    vec![(st, subst)]
                }
            }
            PatKind::Bool(b) => {
                st.state
                    .assume(Fact::Eq(val.clone(), Term::Const(i128::from(*b))));
                if st.is_unreachable() {
                    Vec::new()
                } else {
                    vec![(st, subst)]
                }
            }
            PatKind::Tuple(elems) => {
                let mut acc = vec![(st, subst)];
                for (i, ep) in elems.iter().enumerate() {
                    let mut next = Vec::new();
                    for (cur_st, cur_sub) in acc {
                        let elem_t = cur_st
                            .lookup_tuple(val)
                            .and_then(|v| v.get(i).cloned())
                            .unwrap_or_else(|| {
                                self.app(SymKey::TupleIndex(i as u32), vec![val.clone()])
                            });
                        let res = self.assume_pattern(ep, &elem_t, cur_sub, cur_st);
                        self.extend_capped(&mut next, res);
                    }
                    acc = next;
                }
                acc.into_iter()
                    .filter(|(s, _)| !s.is_unreachable())
                    .collect()
            }
            PatKind::Struct { con, fields } => {
                let mut acc = vec![(st, subst)];
                for f in fields {
                    let mut next = Vec::new();
                    for (cur_st, cur_sub) in acc {
                        let ft = self.resolve_field(*con, f.index, val, &cur_st);
                        let res = self.assume_pattern(&f.pattern, &ft, cur_sub, cur_st);
                        self.extend_capped(&mut next, res);
                    }
                    acc = next;
                }
                acc.into_iter()
                    .filter(|(s, _)| !s.is_unreachable())
                    .collect()
            }
            PatKind::Variant {
                con,
                variant,
                fields,
            } => {
                let vidx = variant.index() as u32;
                if let Some((_, ev, eargs)) = st.lookup_enum(val) {
                    if ev != vidx {
                        return Vec::new();
                    }
                    let mut acc = vec![(st, subst)];
                    for f in fields {
                        for arg_t in eargs.iter().skip(f.index.index()).take(1) {
                            let mut next = Vec::new();
                            for (cur_st, cur_sub) in acc {
                                let res = self.assume_pattern(&f.pattern, arg_t, cur_sub, cur_st);
                                self.extend_capped(&mut next, res);
                            }
                            acc = next;
                        }
                    }
                    return acc
                        .into_iter()
                        .filter(|(s, _)| !s.is_unreachable())
                        .collect();
                }
                let declared_len = self
                    .checked
                    .tables
                    .tycon(*con)
                    .variant(*variant)
                    .fields
                    .len();
                let payload_terms: Vec<Term> =
                    (0..declared_len).map(|_| self.fresh_var()).collect();
                let mut acc = vec![(st, subst)];
                for f in fields {
                    for ft in payload_terms.iter().skip(f.index.index()).take(1) {
                        let mut next = Vec::new();
                        for (cur_st, cur_sub) in acc {
                            let res = self.assume_pattern(&f.pattern, ft, cur_sub, cur_st);
                            self.extend_capped(&mut next, res);
                        }
                        acc = next;
                    }
                }
                let ctor = self.app(SymKey::EnumVariant(*con, vidx), payload_terms.clone());
                let mut out = Vec::new();
                for (mut cur_st, cur_sub) in acc {
                    cur_st.state.assume(Fact::Eq(val.clone(), ctor.clone()));
                    cur_st
                        .enum_defs
                        .insert(val.clone(), (*con, vidx, payload_terms.clone()));
                    out.push((cur_st, cur_sub));
                }
                out
            }
            PatKind::Float(_)
            | PatKind::Number { .. }
            | PatKind::Str(_)
            | PatKind::Char(_)
            | PatKind::Unit
            | PatKind::Array { .. }
            | PatKind::Or(_)
            | PatKind::Error => vec![(st, subst)],
        }
    }

    /// Prove that `lhs == rhs` at type `ty` in `st`, using `State::prove` (backed by
    /// `cert::check_goal`) plus structural / sequence extensionality for `[T]`, tuples,
    /// structs, and enums.
    fn prove_terms_equal(&mut self, lhs: &Term, rhs: &Term, ty: Ty, st: &RefState) -> bool {
        if !has_structural_equality(self.checked, ty) {
            return self.is_identical_float_lit(lhs, rhs);
        }
        if st
            .state
            .prove(&Fact::Eq(lhs.clone(), rhs.clone()))
            .is_some()
        {
            return true;
        }
        match ty.kind() {
            TyKind::Array(elem_ty) => {
                let len_l = self.len_of(lhs);
                let len_r = self.len_of(rhs);
                if st.state.prove(&Fact::Eq(len_l.clone(), len_r)).is_none() {
                    return false;
                }
                let i = self.fresh_var();
                let mut elem_st = st.clone();
                elem_st.state.assume(Fact::Le(Term::Const(0), i.clone()));
                elem_st.state.assume(Fact::Lt(i.clone(), len_l));
                if elem_st.is_unreachable() {
                    return true;
                }
                let lhs_branches = self.resolve_at(lhs, &i, elem_st, MAX_SEQ_DEPTH);
                non_empty_all(lhs_branches, |(s1, v1)| {
                    let rhs_branches = self.resolve_at(rhs, &i, s1, MAX_SEQ_DEPTH);
                    non_empty_all(rhs_branches, |(s2, v2)| {
                        self.prove_terms_equal(&v1, &v2, *elem_ty, &s2)
                    })
                })
            }
            TyKind::Tuple(elems) => {
                for (k, ety) in elems.iter().enumerate() {
                    let lk = st
                        .lookup_tuple(lhs)
                        .and_then(|v| v.get(k).cloned())
                        .unwrap_or_else(|| {
                            self.app(SymKey::TupleIndex(k as u32), vec![lhs.clone()])
                        });
                    let rk = st
                        .lookup_tuple(rhs)
                        .and_then(|v| v.get(k).cloned())
                        .unwrap_or_else(|| {
                            self.app(SymKey::TupleIndex(k as u32), vec![rhs.clone()])
                        });
                    if !self.prove_terms_equal(&lk, &rk, *ety, st) {
                        return false;
                    }
                }
                true
            }
            TyKind::Con(con, targs) => match &self.checked.tables.tycon(*con).def {
                TyDef::Struct { fields, .. } => {
                    let field_tys: Vec<Ty> = fields.iter().map(|f| f.ty).collect();
                    for (k, fty) in field_tys.into_iter().enumerate() {
                        let fid = FieldId::declared(k);
                        let lf = self.resolve_field(*con, fid, lhs, st);
                        let rf = self.resolve_field(*con, fid, rhs, st);
                        if !self.prove_terms_equal(&lf, &rf, fty, st) {
                            return false;
                        }
                    }
                    true
                }
                TyDef::Enum { variants } => {
                    let (Some((_, v1, a1)), Some((_, v2, a2))) =
                        (st.lookup_enum(lhs), st.lookup_enum(rhs))
                    else {
                        return false;
                    };
                    if v1 != v2 {
                        return false;
                    }
                    let payload_tys: Vec<Ty> = variants
                        .as_slice()
                        .get(v1 as usize)
                        .map(|v| {
                            v.fields
                                .iter()
                                .map(|f| sym_eval::subst_ty_params(f.ty, targs))
                                .collect()
                        })
                        .unwrap_or_default();
                    for (k, (x, y)) in a1.iter().zip(a2.iter()).enumerate() {
                        let pty = payload_tys.get(k).copied().unwrap_or(Ty::ERROR);
                        if !self.prove_terms_equal(x, y, pty, st) {
                            return false;
                        }
                    }
                    true
                }
                _ => false,
            },
            TyKind::Var(_)
            | TyKind::Param(_)
            | TyKind::Fn(..)
            | TyKind::Unit
            | TyKind::Ctx(..)
            | TyKind::SelfTy
            | TyKind::Error => false,
        }
    }

    fn prove_bool_expr(
        &mut self,
        expr: &Expr,
        subst: &HashMap<LocalId, Term>,
        st: RefState,
        depth: usize,
    ) -> bool {
        match &expr.kind {
            ExprKind::Bool(true) => true,
            ExprKind::Bool(false) => false,
            ExprKind::Block { stmts, tail } => {
                let mut states = vec![(st, subst.clone())];
                for s in stmts {
                    let mut next = Vec::new();
                    for (cur_st, cur_sub) in states {
                        let res = self.eval_stmt(s, cur_sub, cur_st, depth);
                        self.extend_capped(&mut next, res);
                    }
                    states = next;
                }
                tail.as_deref().is_some_and(|t| {
                    non_empty_all(states, |(s1, sub1)| {
                        self.prove_bool_expr(t, &sub1, s1, depth)
                    })
                })
            }
            ExprKind::And { lhs, rhs } => {
                self.prove_bool_expr(lhs, subst, st.clone(), depth)
                    && self.prove_bool_expr(rhs, subst, st, depth)
            }
            ExprKind::Or { lhs, rhs } => {
                self.prove_bool_expr(lhs, subst, st.clone(), depth)
                    || self.prove_bool_expr(rhs, subst, st, depth)
            }
            ExprKind::If { cond, then, else_ } => {
                let then_states = self.assume_bool(cond, true, subst, st.clone(), depth);
                let else_states = self.assume_bool(cond, false, subst, st, depth);
                let has_any = !then_states.is_empty() || !else_states.is_empty();
                has_any
                    && then_states
                        .into_iter()
                        .all(|s1| self.prove_bool_expr(then, subst, s1, depth))
                    && else_states
                        .into_iter()
                        .all(|s1| self.prove_bool_expr(else_, subst, s1, depth))
            }
            ExprKind::Prim { op, prim, args } => {
                let [lhs, rhs] = &**args;
                let l_paths = self.eval_expr(lhs, subst, st, depth);
                non_empty_all(l_paths, |(s1, lt)| {
                    let r_paths = self.eval_expr(rhs, subst, s1, depth);
                    non_empty_all(r_paths, |(s2, rt)| {
                        if *op == PrimOp::Eq && !prim.is_float() {
                            self.prove_terms_equal(&lt, &rt, lhs.ty, &s2)
                        } else if let Some(goal) = cmp_fact(*op, *prim, lt.clone(), rt, true) {
                            s2.state.prove(&goal).is_some()
                        } else {
                            false
                        }
                    })
                })
            }
            ExprKind::CallTrait { trait_id, args, .. } if *trait_id == TraitId::EQUAL => {
                args.first().zip(args.get(1)).is_some_and(|(lhs, rhs)| {
                    if !has_structural_equality(self.checked, lhs.ty) {
                        return false;
                    }
                    let l_paths = self.eval_expr(lhs, subst, st, depth);
                    non_empty_all(l_paths, |(s1, lt)| {
                        let r_paths = self.eval_expr(rhs, subst, s1, depth);
                        non_empty_all(r_paths, |(s2, rt)| {
                            self.prove_terms_equal(&lt, &rt, lhs.ty, &s2)
                        })
                    })
                })
            }
            ExprKind::CallFn { func, args } if self.is_empty_fn(func.id) => {
                args.first().is_some_and(|a0| {
                    non_empty_all(self.eval_expr(a0, subst, st, depth), |(s1, recv)| {
                        let len = self.len_of(&recv);
                        s1.state.prove(&Fact::Eq(len, Term::Const(0))).is_some()
                    })
                })
            }
            ExprKind::Int(..)
            | ExprKind::Float(_)
            | ExprKind::Str(_)
            | ExprKind::Char(_)
            | ExprKind::Unit
            | ExprKind::Local(_)
            | ExprKind::Const(_)
            | ExprKind::FnRef(_)
            | ExprKind::FuncRef(_)
            | ExprKind::CallValue { .. }
            | ExprKind::CallFn { .. }
            | ExprKind::CallFunc { .. }
            | ExprKind::CallTrait { .. }
            | ExprKind::StructLit { .. }
            | ExprKind::StructUpdate { .. }
            | ExprKind::EnumLit { .. }
            | ExprKind::Tuple(_)
            | ExprKind::Array { .. }
            | ExprKind::Field { .. }
            | ExprKind::TupleIndex { .. }
            | ExprKind::Index { .. }
            | ExprKind::Match { .. }
            | ExprKind::Lambda { .. }
            | ExprKind::Try { .. }
            | ExprKind::Forall(_)
            | ExprKind::Old(_)
            | ExprKind::Loop { .. }
            | ExprKind::Continue { .. }
            | ExprKind::Closure { .. }
            | ExprKind::Unary { .. }
            | ExprKind::Template { .. }
            | ExprKind::CtxLit { .. }
            | ExprKind::CtxGet { .. }
            | ExprKind::CtxCall { .. }
            | ExprKind::Intrinsic { .. }
            | ExprKind::Error => {
                non_empty_all(self.eval_expr(expr, subst, st, depth), |(s1, t)| {
                    s1.state.prove(&Fact::BoolTrue(t)).is_some()
                })
            }
        }
    }
}

fn non_empty_all<T>(items: impl IntoIterator<Item = T>, mut pred: impl FnMut(T) -> bool) -> bool {
    let mut it = items.into_iter();
    let Some(first) = it.next() else {
        return false;
    };
    pred(first) && it.all(pred)
}

fn fail_diag(span: Span, obligation: String) -> Diagnostic {
    let mut d = Diagnostic::templated("verification-failed", span);
    d.bind("obligation", obligation);
    d
}

/// Verify all obligations of a single `refinement` declaration.
pub fn verify_refinement(
    checked: &Checked,
    refinement: &typed::Refinement,
    cycles: &LemmaCycles,
) -> Vec<Diagnostic> {
    let mut diags = Vec::new();
    let Some(project) = &refinement.project else {
        diags.push(fail_diag(
            refinement.span,
            format!(
                "refinement `{}` is missing a `project` clause",
                refinement.name
            ),
        ));
        return diags;
    };

    for ob in &refinement.obligations {
        let mut v =
            RefinementVerifier::new(checked, cycles, &refinement.name, project, ob.project_local);
        let mut base_states = vec![RefState::new()];
        let mut subst: HashMap<LocalId, Term> = HashMap::new();
        let mut param_terms = Vec::with_capacity(ob.params.len());
        for &p in &ob.params {
            let pt = v.fresh_var();
            param_terms.push(pt.clone());
            subst.insert(p, pt.clone());
            let pty = ob.locals.get(p).ty;
            let mut next = Vec::new();
            for s in base_states {
                let assumed = v.assume_type_facts(&pty, &pt, s, 2);
                v.extend_capped(&mut next, assumed);
            }
            base_states = next;
        }

        for req in &ob.requires {
            let mut next = Vec::new();
            for s in base_states {
                let assumed = v.assume_bool(&req.expr, true, &subst, s, 0);
                v.extend_capped(&mut next, assumed);
            }
            base_states = next;
        }

        match &ob.kind {
            typed::RefinementObligationKind::InitMapsTo {
                concrete,
                abstract_,
            }
            | typed::RefinementObligationKind::StepMapsTo {
                concrete,
                abstract_,
            } => {
                let kind_word =
                    if matches!(ob.kind, typed::RefinementObligationKind::InitMapsTo { .. }) {
                        "init"
                    } else {
                        "step"
                    };
                let is_pair = match concrete.ty.kind() {
                    TyKind::Tuple(elems) if elems.len() == 2 => elems.get(1).copied(),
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
                };
                let ok = base_states.into_iter().all(|bs| {
                    non_empty_all(v.eval_expr(concrete, &subst, bs, 0), |(s1, c_val)| {
                        if let Some(out_ty) = is_pair {
                            let c_state = s1
                                .lookup_tuple(&c_val)
                                .and_then(|t| t.first().cloned())
                                .unwrap_or_else(|| {
                                    v.app(SymKey::TupleIndex(0), vec![c_val.clone()])
                                });
                            let c_out = s1
                                .lookup_tuple(&c_val)
                                .and_then(|t| t.get(1).cloned())
                                .unwrap_or_else(|| {
                                    v.app(SymKey::TupleIndex(1), vec![c_val.clone()])
                                });
                            non_empty_all(
                                v.eval_project_on_state(&c_state, s1, 0),
                                |(s2, proj_c)| {
                                    non_empty_all(
                                        v.eval_expr(abstract_, &subst, s2, 0),
                                        |(s3, a_val)| {
                                            let a_state = s3
                                                .lookup_tuple(&a_val)
                                                .and_then(|t| t.first().cloned())
                                                .unwrap_or_else(|| {
                                                    v.app(
                                                        SymKey::TupleIndex(0),
                                                        vec![a_val.clone()],
                                                    )
                                                });
                                            let a_out = s3
                                                .lookup_tuple(&a_val)
                                                .and_then(|t| t.get(1).cloned())
                                                .unwrap_or_else(|| {
                                                    v.app(
                                                        SymKey::TupleIndex(1),
                                                        vec![a_val.clone()],
                                                    )
                                                });
                                            v.prove_terms_equal(
                                                &proj_c,
                                                &a_state,
                                                project.abstract_ty,
                                                &s3,
                                            ) && v.prove_terms_equal(&c_out, &a_out, out_ty, &s3)
                                        },
                                    )
                                },
                            )
                        } else {
                            non_empty_all(v.eval_project_on_state(&c_val, s1, 0), |(s2, proj_c)| {
                                non_empty_all(
                                    v.eval_expr(abstract_, &subst, s2, 0),
                                    |(s3, a_val)| {
                                        v.prove_terms_equal(
                                            &proj_c,
                                            &a_val,
                                            project.abstract_ty,
                                            &s3,
                                        )
                                    },
                                )
                            })
                        }
                    })
                });
                if !ok {
                    diags.push(fail_diag(
                        ob.span,
                        format!(
                            "refinement `{}`: {kind_word} `{}`",
                            refinement.name, ob.name
                        ),
                    ));
                } else if !v.paths_complete() {
                    diags.push(fail_diag(
                        ob.span,
                        format!(
                            "refinement `{}`: {kind_word} `{}` (symbolic path budget of {MAX_PATHS} exceeded; verification incomplete)",
                            refinement.name, ob.name
                        ),
                    ));
                }
                diags.extend(v.precondition_diags);
            }
            typed::RefinementObligationKind::InitEnsures { pred }
            | typed::RefinementObligationKind::StepEnsures { pred } => {
                let kind_word =
                    if matches!(ob.kind, typed::RefinementObligationKind::InitEnsures { .. }) {
                        "init"
                    } else {
                        "step"
                    };
                let ok = base_states
                    .into_iter()
                    .all(|bs| v.prove_bool_expr(pred, &subst, bs, 0));
                if !ok {
                    diags.push(fail_diag(
                        ob.span,
                        format!(
                            "refinement `{}`: {kind_word} `{}`",
                            refinement.name, ob.name
                        ),
                    ));
                } else if !v.paths_complete() {
                    diags.push(fail_diag(
                        ob.span,
                        format!(
                            "refinement `{}`: {kind_word} `{}` (symbolic path budget of {MAX_PATHS} exceeded; verification incomplete)",
                            refinement.name, ob.name
                        ),
                    ));
                }
                diags.extend(v.precondition_diags);
            }
            typed::RefinementObligationKind::Internal {
                state_param,
                concrete,
                decreases,
            } => {
                let Some((pre_state, &state_local)) = param_terms
                    .get(*state_param)
                    .cloned()
                    .zip(ob.params.get(*state_param))
                else {
                    diags.push(fail_diag(
                        ob.span,
                        format!(
                            "refinement `{}`: internal `{}` (missing concrete state parameter)",
                            refinement.name, ob.name
                        ),
                    ));
                    continue;
                };

                let mut eval_groups: Vec<Vec<(RefState, Term)>> =
                    Vec::with_capacity(base_states.len());
                for bs in base_states {
                    eval_groups.push(v.eval_expr(concrete, &subst, bs, 0));
                }
                let stutter_ok = eval_groups.iter().all(|paths| {
                    non_empty_all(paths.iter(), |(s1, next_state)| {
                        non_empty_all(
                            v.eval_project_on_state(next_state, s1.clone(), 0),
                            |(s2, proj_next)| {
                                non_empty_all(
                                    v.eval_project_on_state(&pre_state, s2, 0),
                                    |(s3, proj_pre)| {
                                        v.prove_terms_equal(
                                            &proj_next,
                                            &proj_pre,
                                            project.abstract_ty,
                                            &s3,
                                        )
                                    },
                                )
                            },
                        )
                    })
                });
                let progress_ok = decreases.as_ref().is_none_or(|dec| {
                    eval_groups.iter().all(|paths| {
                        non_empty_all(paths.iter(), |(s1, next_state)| {
                            let mut after_sub = subst.clone();
                            after_sub.insert(state_local, next_state.clone());
                            non_empty_all(
                                v.eval_expr(&dec.expr, &subst, s1.clone(), 0),
                                |(s2, m_before)| {
                                    non_empty_all(
                                        v.eval_expr(&dec.expr, &after_sub, s2, 0),
                                        |(s3, m_after)| {
                                            s3.state
                                                .prove(&Fact::Le(Term::Const(0), m_after.clone()))
                                                .is_some()
                                                && s3
                                                    .state
                                                    .prove(&Fact::Lt(m_after, m_before.clone()))
                                                    .is_some()
                                        },
                                    )
                                },
                            )
                        })
                    })
                });
                if !stutter_ok {
                    diags.push(fail_diag(
                        ob.span,
                        format!(
                            "refinement `{}`: internal `{}` (projected abstract state unchanged)",
                            refinement.name, ob.name
                        ),
                    ));
                }
                if !progress_ok {
                    let pspan = decreases.as_ref().map_or(ob.span, |d| d.span);
                    diags.push(fail_diag(
                        pspan,
                        format!(
                            "refinement `{}`: progress `{}` (measure non-negative and strictly decreasing)",
                            refinement.name, ob.name
                        ),
                    ));
                }
                if stutter_ok && progress_ok && !v.paths_complete() {
                    diags.push(fail_diag(
                        ob.span,
                        format!(
                            "refinement `{}`: internal `{}` (symbolic path budget of {MAX_PATHS} exceeded; verification incomplete)",
                            refinement.name, ob.name
                        ),
                    ));
                }
                diags.extend(v.precondition_diags);
            }
        }
    }

    diags
}
