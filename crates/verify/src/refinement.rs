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

use std::collections::HashMap;

use buri_diagnostics::diagnostics::{Diagnostic, Span};
use buri_semantics::compiler::semantics::resolve::Checked;
use buri_semantics::compiler::semantics::typed::{self, Expr, ExprKind, PatKind, PrimOp, Stmt};
use buri_semantics::compiler::semantics::types::{
    FieldId, FnId, LocalId, ParamRole, Prim, TraitId, Ty, TyConId, TyDef, TyKind,
};

use crate::cert::{Fact, Term};
use crate::domain::State;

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

fn extend_capped<T>(dst: &mut Vec<T>, src: impl IntoIterator<Item = T>) {
    dst.extend(src.into_iter().take(MAX_PATHS.saturating_sub(dst.len())));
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

struct RefinementVerifier<'a> {
    checked: &'a Checked,
    project: &'a typed::RefinementProject,
    project_local: Option<LocalId>,
    app_ids: HashMap<SymKey, u32>,
    next_app: u32,
    next_var: u32,
}

impl<'a> RefinementVerifier<'a> {
    fn new(
        checked: &'a Checked,
        project: &'a typed::RefinementProject,
        project_local: Option<LocalId>,
    ) -> Self {
        Self {
            checked,
            project,
            project_local,
            app_ids: HashMap::new(),
            next_app: 1,
            next_var: 1,
        }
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

    fn is_list_or_str(&self, ty: &Ty) -> bool {
        matches!(ty.kind(), TyKind::Array(_))
            || matches!(ty.kind(), TyKind::Con(c, _) if matches!(self.checked.tables.tycon(*c).def, TyDef::Prim(Prim::Str)))
    }

    fn assume_type_facts(&mut self, ty: &Ty, val: &Term, st: &mut RefState, depth: usize) {
        if depth == 0 {
            return;
        }
        if self.is_list_or_str(ty) {
            let len = self.len_of(val);
            st.state.assume(Fact::Le(Term::Const(0), len));
            return;
        }
        if let Some(con) = self.struct_con_of(ty) {
            // Assume struct invariants.
            if let Some(invs) = self.checked.struct_invariants.get(&con).cloned() {
                let mut sub = HashMap::new();
                sub.insert(invs.self_local, val.clone());
                for c in &invs.clauses {
                    *st = self
                        .assume_bool(&c.expr, true, &sub, st.clone(), 0)
                        .into_iter()
                        .next()
                        .unwrap_or_else(|| st.clone());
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
                self.assume_type_facts(&fty, &ft, st, depth.saturating_sub(1));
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
                vec![(st, Term::Const(int_lit_i128(m.get(), *neg)))]
            }
            ExprKind::Bool(b) => vec![(st, Term::Const(i128::from(*b)))],
            ExprKind::Local(l) => {
                let t = subst.get(l).cloned().unwrap_or_else(|| self.fresh_var());
                vec![(st, t)]
            }
            ExprKind::Block { stmts, tail } => {
                let mut states = vec![(st, subst.clone())];
                for s in stmts {
                    let mut next = Vec::new();
                    for (cur_st, cur_sub) in states {
                        extend_capped(&mut next, self.eval_stmt(s, cur_sub, cur_st, depth));
                    }
                    states = next;
                }
                let mut out = Vec::new();
                for (cur_st, cur_sub) in states {
                    match tail {
                        Some(t) => {
                            extend_capped(&mut out, self.eval_expr(t, &cur_sub, cur_st, depth))
                        }
                        None => {
                            let v = self.fresh_var();
                            extend_capped(&mut out, std::iter::once((cur_st, v)));
                        }
                    }
                }
                out
            }
            ExprKind::If { cond, then, else_ } => {
                let mut out = Vec::new();
                for s_then in self.assume_bool(cond, true, subst, st.clone(), depth) {
                    extend_capped(&mut out, self.eval_expr(then, subst, s_then, depth));
                }
                for s_else in self.assume_bool(cond, false, subst, st, depth) {
                    extend_capped(&mut out, self.eval_expr(else_, subst, s_else, depth));
                }
                out
            }
            ExprKind::Match { scrutinee, arms } => {
                let mut out = Vec::new();
                for (s0, scrut_t) in self.eval_expr(scrutinee, subst, st, depth) {
                    for arm in arms {
                        let mut arm_st = s0.clone();
                        let mut arm_sub = subst.clone();
                        if !self.assume_pattern(&arm.pattern, &scrut_t, &mut arm_sub, &mut arm_st) {
                            continue;
                        }
                        let guarded = match &arm.guard {
                            Some(g) => self.assume_bool(g, true, &arm_sub, arm_st, depth),
                            None => vec![arm_st],
                        };
                        for gs in guarded {
                            extend_capped(&mut out, self.eval_expr(&arm.body, &arm_sub, gs, depth));
                        }
                    }
                }
                out
            }
            ExprKind::Prim { op, prim, args } => {
                let [lhs, rhs] = &**args;
                let mut out = Vec::new();
                for (s1, lt) in self.eval_expr(lhs, subst, st, depth) {
                    for (s2, rt) in self.eval_expr(rhs, subst, s1, depth) {
                        let t = if prim.is_integer() {
                            match op {
                                PrimOp::Add => Term::add(lt.clone(), rt),
                                PrimOp::Sub => Term::sub(lt.clone(), rt),
                                PrimOp::Mul => Term::mul(lt.clone(), rt),
                                PrimOp::Div => Term::tdiv(lt.clone(), rt),
                                PrimOp::Rem => self.app(SymKey::Mod, vec![lt.clone(), rt]),
                                _ => self.fresh_var(),
                            }
                        } else {
                            self.fresh_var()
                        };
                        extend_capped(&mut out, std::iter::once((s2, t)));
                    }
                }
                out
            }
            ExprKind::Unary { op, prim, arg } => {
                let mut out = Vec::new();
                for (s1, at) in self.eval_expr(arg, subst, st, depth) {
                    let t = if *op == typed::UnaryOp::Neg && prim.prim().is_integer() {
                        Term::sub(Term::Const(0), at)
                    } else {
                        self.fresh_var()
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
                        out.push((s1, val));
                    }
                }
                out
            }
            ExprKind::Field { base, index } => self
                .struct_con_of(&base.ty)
                .map(|con| {
                    self.eval_expr(base, subst, st, depth)
                        .into_iter()
                        .map(|(s1, bt)| {
                            let ft = self.resolve_field(con, *index, &bt, &s1);
                            (s1, ft)
                        })
                        .collect()
                })
                .unwrap_or_default(),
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
                        extend_capped(&mut out, self.eval_project_with_args(&arg_terms, s1, depth));
                    }
                    return out;
                }
                vec![(st, self.fresh_var())]
            }
            ExprKind::CallFn { func, args } => {
                let callee = func.id;
                let mut out = Vec::new();
                for (s1, arg_terms) in self.eval_expr_list(args, subst, st, depth) {
                    extend_capped(
                        &mut out,
                        self.eval_call_fn(callee, &func.targs, &arg_terms, s1, depth),
                    );
                }
                out
            }
            _ => vec![(st, self.fresh_var())],
        }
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
                let paths = self
                    .eval_expr(e, subst, cur_st, depth)
                    .into_iter()
                    .map(|(s1, v)| {
                        let mut vs = cur_vals.clone();
                        vs.push(v);
                        (s1, vs)
                    });
                extend_capped(&mut next, paths);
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
                for (mut s1, val_t) in self.eval_expr(value, &subst, st, depth) {
                    let mut sub1 = subst.clone();
                    self.assume_pattern(pattern, &val_t, &mut sub1, &mut s1);
                    out.push((s1, sub1));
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
        mut st: RefState,
        depth: usize,
    ) -> Vec<(RefState, Term)> {
        // 1. Built-in list / sequence operations with exact length + element semantics.
        match (self.seq_builtin_name(callee), arg_terms) {
            (Some("length"), [recv]) => {
                let len = self.len_of(recv);
                st.state.assume(Fact::Le(Term::Const(0), len.clone()));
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
                st.state.assume(Fact::Le(Term::Const(0), len));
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
                    st.state.assume(Fact::Le(Term::Const(0), len_res));
                }
                return vec![(st, res)];
            }
            _ => {}
        }

        // 2. Inline user function body when available (and within inline budget).
        if depth < MAX_INLINE_DEPTH {
            if let Some(body) = self.checked.bodies.get(&callee).cloned() {
                let mut fsub = HashMap::new();
                for (&pl, at) in body.params.iter().zip(arg_terms.iter()) {
                    fsub.insert(pl, at.clone());
                }
                return self.eval_expr(&body.expr, &fsub, st, depth.saturating_add(1));
            }
        }

        // 3. Fallback: uninterpreted pure/alloc-only function symbol + `ensures` contracts.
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
        if let Some(fc) = self.checked.fn_contracts.get(&callee).cloned() {
            let mut csub = HashMap::new();
            for (pl, at) in fc.params.iter().zip(arg_terms.iter()) {
                csub.insert(*pl, at.clone());
            }
            if let Some(rl) = fc.ret_local {
                csub.insert(rl, res.clone());
            }
            for ens in &fc.ensures {
                st = self
                    .assume_bool(&ens.expr, true, &csub, st.clone(), depth)
                    .into_iter()
                    .next()
                    .unwrap_or(st);
            }
        }
        vec![(st, res)]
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
                        if let Some(fact) = cmp_fact(*op, *prim, lt.clone(), rt, truth) {
                            s2.state.assume(fact);
                        }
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
                        s1.state.assume(Fact::Le(Term::Const(0), len.clone()));
                        let fact = if truth {
                            Fact::Eq(len, Term::Const(0))
                        } else {
                            Fact::Lt(Term::Const(0), len)
                        };
                        s1.state.assume(fact);
                        if !s1.is_unreachable() {
                            out.push(s1);
                        }
                    }
                    out
                })
                .unwrap_or_default(),
            _ => {
                let mut out = Vec::new();
                for (mut s1, t) in self.eval_expr(expr, subst, st, depth) {
                    if truth {
                        s1.state.assume(Fact::BoolTrue(t));
                    } else {
                        s1.state.assume(Fact::BoolFalse(t));
                    }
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
        subst: &mut HashMap<LocalId, Term>,
        st: &mut RefState,
    ) -> bool {
        match &pat.kind {
            PatKind::Wild => true,
            PatKind::Bind { local, sub } => {
                subst.insert(*local, val.clone());
                self.assume_type_facts(&pat.ty, val, st, 2);
                match sub {
                    Some(inner) => self.assume_pattern(inner, val, subst, st),
                    None => !st.is_unreachable(),
                }
            }
            PatKind::Int(m, neg) => {
                let v = int_lit_i128(m.get(), *neg);
                st.state.assume(Fact::Eq(val.clone(), Term::Const(v)));
                !st.is_unreachable()
            }
            PatKind::Bool(b) => {
                st.state
                    .assume(Fact::Eq(val.clone(), Term::Const(i128::from(*b))));
                !st.is_unreachable()
            }
            PatKind::Tuple(elems) => {
                for (i, ep) in elems.iter().enumerate() {
                    let elem_t = st
                        .lookup_tuple(val)
                        .and_then(|v| v.get(i).cloned())
                        .unwrap_or_else(|| {
                            self.app(SymKey::TupleIndex(i as u32), vec![val.clone()])
                        });
                    if !self.assume_pattern(ep, &elem_t, subst, st) {
                        return false;
                    }
                }
                !st.is_unreachable()
            }
            PatKind::Struct { con, fields } => {
                for f in fields {
                    let ft = self.resolve_field(*con, f.index, val, st);
                    if !self.assume_pattern(&f.pattern, &ft, subst, st) {
                        return false;
                    }
                }
                !st.is_unreachable()
            }
            PatKind::Variant {
                con,
                variant,
                fields,
            } => {
                let vidx = variant.index() as u32;
                if let Some((_, ev, eargs)) = st.lookup_enum(val) {
                    if ev != vidx {
                        return false;
                    }
                    for (f, arg_t) in fields.iter().zip(eargs.iter()) {
                        if !self.assume_pattern(&f.pattern, arg_t, subst, st) {
                            return false;
                        }
                    }
                    return !st.is_unreachable();
                }
                let mut payload_terms = Vec::with_capacity(fields.len());
                for f in fields {
                    let ft = self.fresh_var();
                    self.assume_pattern(&f.pattern, &ft, subst, st);
                    payload_terms.push(ft);
                }
                let ctor = self.app(SymKey::EnumVariant(*con, vidx), payload_terms.clone());
                st.state.assume(Fact::Eq(val.clone(), ctor));
                st.enum_defs
                    .insert(val.clone(), (*con, vidx, payload_terms));
                !st.is_unreachable()
            }
            _ => !st.is_unreachable(),
        }
    }

    /// Prove that `lhs == rhs` at type `ty` in `st`, using `State::prove` (backed by
    /// `cert::check_goal`) plus structural / sequence extensionality for `[T]`, tuples,
    /// structs, and enums.
    fn prove_terms_equal(&mut self, lhs: &Term, rhs: &Term, ty: Ty, st: &RefState) -> bool {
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
                for (s1, v1) in lhs_branches {
                    let rhs_branches = self.resolve_at(rhs, &i, s1, MAX_SEQ_DEPTH);
                    for (s2, v2) in rhs_branches {
                        if !self.prove_terms_equal(&v1, &v2, *elem_ty, &s2) {
                            return false;
                        }
                    }
                }
                true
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
                                .map(|f| subst_ty_params(f.ty, targs))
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
            _ => false,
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
                        extend_capped(&mut next, self.eval_stmt(s, cur_sub, cur_st, depth));
                    }
                    states = next;
                }
                tail.as_deref().is_some_and(|t| {
                    states
                        .into_iter()
                        .all(|(s1, sub1)| self.prove_bool_expr(t, &sub1, s1, depth))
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
                let ok_then = self
                    .assume_bool(cond, true, subst, st.clone(), depth)
                    .into_iter()
                    .all(|s1| self.prove_bool_expr(then, subst, s1, depth));
                let ok_else = self
                    .assume_bool(cond, false, subst, st, depth)
                    .into_iter()
                    .all(|s1| self.prove_bool_expr(else_, subst, s1, depth));
                ok_then && ok_else
            }
            ExprKind::Prim { op, prim, args } => {
                let [lhs, rhs] = &**args;
                let l_paths = self.eval_expr(lhs, subst, st, depth);
                for (s1, lt) in l_paths {
                    let r_paths = self.eval_expr(rhs, subst, s1, depth);
                    for (s2, rt) in r_paths {
                        if *op == PrimOp::Eq && !prim.is_float() {
                            if !self.prove_terms_equal(&lt, &rt, lhs.ty, &s2) {
                                return false;
                            }
                        } else if let Some(goal) = cmp_fact(*op, *prim, lt.clone(), rt, true) {
                            if s2.state.prove(&goal).is_none() {
                                return false;
                            }
                        } else {
                            return false;
                        }
                    }
                }
                true
            }
            ExprKind::CallTrait { trait_id, args, .. } if *trait_id == TraitId::EQUAL => {
                args.first().zip(args.get(1)).is_some_and(|(lhs, rhs)| {
                    let l_paths = self.eval_expr(lhs, subst, st, depth);
                    for (s1, lt) in l_paths {
                        let r_paths = self.eval_expr(rhs, subst, s1, depth);
                        for (s2, rt) in r_paths {
                            if !self.prove_terms_equal(&lt, &rt, lhs.ty, &s2) {
                                return false;
                            }
                        }
                    }
                    true
                })
            }
            ExprKind::CallFn { func, args } if self.is_empty_fn(func.id) => {
                args.first().is_some_and(|a0| {
                    self.eval_expr(a0, subst, st, depth)
                        .into_iter()
                        .all(|(s1, recv)| {
                            let len = self.len_of(&recv);
                            s1.state.prove(&Fact::Eq(len, Term::Const(0))).is_some()
                        })
                })
            }
            _ => self
                .eval_expr(expr, subst, st, depth)
                .into_iter()
                .all(|(s1, t)| s1.state.prove(&Fact::BoolTrue(t)).is_some()),
        }
    }
}

fn subst_ty_params(ty: Ty, targs: &[Ty]) -> Ty {
    match ty.kind() {
        TyKind::Param(idx) => targs.get(*idx as usize).copied().unwrap_or(ty),
        TyKind::Array(elem) => Ty::array(subst_ty_params(*elem, targs)),
        TyKind::Tuple(elems) => Ty::tuple(elems.iter().map(|e| subst_ty_params(*e, targs))),
        TyKind::Con(con, args) => Ty::con(*con, args.iter().map(|a| subst_ty_params(*a, targs))),
        _ => ty,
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

fn int_lit_i128(mag: u128, neg: bool) -> i128 {
    if neg {
        0i128.wrapping_sub(mag as i128)
    } else {
        mag as i128
    }
}

fn fail_diag(span: Span, obligation: String) -> Diagnostic {
    let mut d = Diagnostic::templated("verification-failed", span);
    d.bind("obligation", obligation);
    d
}

/// Verify all obligations of a single `refinement` declaration.
pub fn verify_refinement(checked: &Checked, refinement: &typed::Refinement) -> Vec<Diagnostic> {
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
        let mut v = RefinementVerifier::new(checked, project, ob.project_local);
        let mut init_st = RefState::new();
        let mut subst: HashMap<LocalId, Term> = HashMap::new();
        let mut param_terms = Vec::with_capacity(ob.params.len());
        for &p in &ob.params {
            let pt = v.fresh_var();
            param_terms.push(pt.clone());
            subst.insert(p, pt.clone());
            let pty = ob.locals.get(p).ty;
            v.assume_type_facts(&pty, &pt, &mut init_st, 2);
        }

        let mut base_states = vec![init_st];
        for req in &ob.requires {
            let mut next = Vec::new();
            for s in base_states {
                next.extend(v.assume_bool(&req.expr, true, &subst, s, 0));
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
                    _ => None,
                };
                let mut ok = true;
                'outer: for bs in base_states {
                    let c_paths = v.eval_expr(concrete, &subst, bs, 0);
                    for (s1, c_val) in c_paths {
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
                            for (s2, proj_c) in v.eval_project_on_state(&c_state, s1, 0) {
                                for (s3, a_val) in v.eval_expr(abstract_, &subst, s2, 0) {
                                    let a_state = s3
                                        .lookup_tuple(&a_val)
                                        .and_then(|t| t.first().cloned())
                                        .unwrap_or_else(|| {
                                            v.app(SymKey::TupleIndex(0), vec![a_val.clone()])
                                        });
                                    let a_out = s3
                                        .lookup_tuple(&a_val)
                                        .and_then(|t| t.get(1).cloned())
                                        .unwrap_or_else(|| {
                                            v.app(SymKey::TupleIndex(1), vec![a_val.clone()])
                                        });
                                    if !v.prove_terms_equal(
                                        &proj_c,
                                        &a_state,
                                        project.abstract_ty,
                                        &s3,
                                    ) || !v.prove_terms_equal(&c_out, &a_out, out_ty, &s3)
                                    {
                                        ok = false;
                                        break 'outer;
                                    }
                                }
                            }
                        } else {
                            for (s2, proj_c) in v.eval_project_on_state(&c_val, s1, 0) {
                                for (s3, a_val) in v.eval_expr(abstract_, &subst, s2, 0) {
                                    if !v.prove_terms_equal(
                                        &proj_c,
                                        &a_val,
                                        project.abstract_ty,
                                        &s3,
                                    ) {
                                        ok = false;
                                        break 'outer;
                                    }
                                }
                            }
                        }
                    }
                }
                if !ok {
                    diags.push(fail_diag(
                        ob.span,
                        format!(
                            "refinement `{}`: {kind_word} `{}`",
                            refinement.name, ob.name
                        ),
                    ));
                }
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
                }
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

                let mut next_paths = Vec::new();
                for bs in base_states {
                    next_paths.extend(v.eval_expr(concrete, &subst, bs, 0));
                }
                let stutter_ok = next_paths.iter().all(|(s1, next_state)| {
                    v.eval_project_on_state(next_state, s1.clone(), 0)
                        .into_iter()
                        .all(|(s2, proj_next)| {
                            v.eval_project_on_state(&pre_state, s2, 0).into_iter().all(
                                |(s3, proj_pre)| {
                                    v.prove_terms_equal(
                                        &proj_next,
                                        &proj_pre,
                                        project.abstract_ty,
                                        &s3,
                                    )
                                },
                            )
                        })
                });
                let progress_ok = decreases.as_ref().is_none_or(|dec| {
                    next_paths.iter().all(|(s1, next_state)| {
                        let mut after_sub = subst.clone();
                        after_sub.insert(state_local, next_state.clone());
                        v.eval_expr(&dec.expr, &subst, s1.clone(), 0)
                            .into_iter()
                            .all(|(s2, m_before)| {
                                v.eval_expr(&dec.expr, &after_sub, s2, 0).into_iter().all(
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
            }
        }
    }

    diags
}
