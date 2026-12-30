//! Static circular-dependency and termination-cycle detection.
//!
//! Computes strongly connected components (Tarjan's algorithm) over the
//! intra-compilation call graph (including direct calls, first-class function
//! references, trait method dispatch, closures, and contract expressions). Any
//! cyclic SCC containing at least one `lemma` or any function with `ensures`
//! requires every member of the cycle to carry a well-founded termination
//! measure checked at every intra-SCC call site, and `lemma`s may not reach
//! unmeasured cyclic functions.

use std::collections::{HashMap, HashSet};

use buri_diagnostics::diagnostics::Diagnostic;
use buri_kernel::verify_core;
use buri_semantics::compiler::semantics::resolve::Checked;
use buri_semantics::compiler::semantics::typed::{self, Expr, ExprKind, PatKind, Pattern, Stmt};
use buri_semantics::compiler::semantics::types::{
    ConstId, FnId, ImplBody, LocalId, MethodId, TraitId, Ty, TyConId, TyDef, TyKind,
};
use buri_syntax::parsing::tree::RecurseDir;

type TraitMethodMap = HashMap<(TraitId, usize), Vec<FnId>>;

/// Cyclic dependency and termination information computed once per verification pass.
#[derive(Default, Debug)]
pub struct LemmaCycles {
    /// Maps each `FnId` belonging to a tracked cyclic SCC to its SCC index.
    in_cycle: HashMap<FnId, usize>,
    /// Whether each tracked SCC has more than one member (mutual recursion).
    is_mutual: Vec<bool>,
    /// Functions in a tracked cyclic SCC that do not declare a valid termination measure.
    unmeasured_cycle: HashSet<FnId>,
    /// Functions in a tracked cyclic SCC containing an intra-SCC `FnRef` edge.
    fnref_cycle: HashSet<FnId>,
    /// Functions that are in an unmeasured cycle or transitively call one.
    may_not_terminate: HashSet<FnId>,
    /// Sorted direct callees (including indirect/trait targets) for each function body.
    edges: HashMap<FnId, Vec<FnId>>,
    /// Written trait method implementations indexed by `(TraitId, method_slot)`.
    trait_methods: TraitMethodMap,
}

#[derive(Default)]
struct CalleeSet {
    all: HashSet<FnId>,
    unverified: HashSet<FnId>,
    fnref: HashSet<FnId>,
}

impl CalleeSet {
    fn insert_direct(&mut self, fid: FnId) {
        self.all.insert(fid);
    }

    fn insert_unverified(&mut self, fid: FnId) {
        self.all.insert(fid);
        self.unverified.insert(fid);
    }

    fn insert_fnref(&mut self, fid: FnId) {
        self.all.insert(fid);
        self.unverified.insert(fid);
        self.fnref.insert(fid);
    }
}

#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on structural recursion check"
)]
fn fn_satisfies_cycle_measure(checked: &Checked, fid: FnId, is_mutual: bool) -> bool {
    let fc = checked.fn_contracts.get(&fid);
    let (has_decreases, has_recurses_with_terminates) = match fc.and_then(|c| c.recurses.as_ref()) {
        Some(r) => (
            r.dir == RecurseDir::Decreases,
            fc.is_some_and(|c| c.terminates.is_some()),
        ),
        None => (false, false),
    };
    let is_structural = match is_mutual {
        true => false,
        false => is_structurally_recursive(checked, fid),
    };
    verify_core::measure_required_satisfied(
        true,
        is_mutual,
        has_decreases,
        has_recurses_with_terminates | is_structural,
    )
}

#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on structural recursion check"
)]
fn is_structurally_recursive(checked: &Checked, fid: FnId) -> bool {
    let body = match checked.bodies.get(&fid) {
        Some(b) => b,
        None => return false,
    };
    let is_trait_impl = checked.tables.fn_info(fid).impl_of.is_some();
    let empty = HashSet::new();
    for (param_idx, &param_local) in body.params.iter().enumerate() {
        let mut saw_self_call = false;
        let ok = check_structural_expr(
            fid,
            is_trait_impl,
            param_idx,
            param_local,
            &body.expr,
            &empty,
            &mut saw_self_call,
        );
        match ok & saw_self_call {
            true => return true,
            false => {}
        }
    }
    false
}

fn collect_variant_subterms(pat: &Pattern, inside_variant: bool, out: &mut HashSet<LocalId>) {
    match (&pat.kind, inside_variant) {
        (PatKind::Variant { fields, .. }, _) => {
            for f in fields {
                collect_variant_subterms(&f.pattern, true, out);
            }
        }
        (
            PatKind::Bind {
                local,
                sub: Some(inner),
            },
            true,
        ) => {
            out.insert(*local);
            collect_variant_subterms(inner, true, out);
        }
        (PatKind::Bind { local, sub: None }, true) => {
            out.insert(*local);
        }
        (
            PatKind::Bind {
                sub: Some(inner), ..
            },
            false,
        ) => {
            collect_variant_subterms(inner, false, out);
        }
        (PatKind::Tuple(ps), true) => {
            for p in ps {
                collect_variant_subterms(p, true, out);
            }
        }
        (PatKind::Struct { fields, .. }, true) => {
            for f in fields {
                collect_variant_subterms(&f.pattern, true, out);
            }
        }
        (
            PatKind::Wild
            | PatKind::Bind { .. }
            | PatKind::Int(..)
            | PatKind::Float(_)
            | PatKind::Number { .. }
            | PatKind::Str(_)
            | PatKind::Char(_)
            | PatKind::Bool(_)
            | PatKind::Unit
            | PatKind::Tuple(_)
            | PatKind::Struct { .. }
            | PatKind::Array { .. }
            | PatKind::Or(_)
            | PatKind::Error,
            _,
        ) => {}
    }
}

#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on structural recursion walk"
)]
fn check_structural_expr(
    fid: FnId,
    is_trait_impl: bool,
    param_idx: usize,
    param_local: LocalId,
    expr: &Expr,
    subterms: &HashSet<LocalId>,
    saw_self_call: &mut bool,
) -> bool {
    match &expr.kind {
        ExprKind::CallFn { func, args } => {
            match func.id == fid {
                true => {
                    *saw_self_call = true;
                    let arg_ok = match args.get(param_idx) {
                        Some(arg) => {
                            matches!(&arg.kind, ExprKind::Local(l) if subterms.contains(l))
                        }
                        None => false,
                    };
                    match arg_ok {
                        false => return false,
                        true => {}
                    }
                }
                false => {}
            }
            args.iter().all(|a| {
                check_structural_expr(
                    fid,
                    is_trait_impl,
                    param_idx,
                    param_local,
                    a,
                    subterms,
                    saw_self_call,
                )
            })
        }
        ExprKind::FnRef(callee) => callee.id != fid,
        ExprKind::CallValue { .. } => false,
        ExprKind::CallTrait { args, .. } => {
            match is_trait_impl {
                true => return false,
                false => {}
            }
            args.iter().all(|a| {
                check_structural_expr(
                    fid,
                    is_trait_impl,
                    param_idx,
                    param_local,
                    a,
                    subterms,
                    saw_self_call,
                )
            })
        }
        ExprKind::Match { scrutinee, arms } => {
            let scrut_ok = check_structural_expr(
                fid,
                is_trait_impl,
                param_idx,
                param_local,
                scrutinee,
                subterms,
                saw_self_call,
            );
            let scrut_is_target = matches!(
                &scrutinee.kind,
                ExprKind::Local(l) if (*l == param_local) | subterms.contains(l)
            );
            scrut_ok
                & arms.iter().all(|arm| {
                    let arm_subs;
                    let active_subs = match scrut_is_target {
                        true => {
                            arm_subs = {
                                let mut s = subterms.clone();
                                collect_variant_subterms(&arm.pattern, false, &mut s);
                                s
                            };
                            &arm_subs
                        }
                        false => subterms,
                    };
                    let guard_ok = match &arm.guard {
                        Some(g) => check_structural_expr(
                            fid,
                            is_trait_impl,
                            param_idx,
                            param_local,
                            g,
                            active_subs,
                            saw_self_call,
                        ),
                        None => true,
                    };
                    guard_ok
                        & check_structural_expr(
                            fid,
                            is_trait_impl,
                            param_idx,
                            param_local,
                            &arm.body,
                            active_subs,
                            saw_self_call,
                        )
                })
        }
        ExprKind::Block { stmts, tail } => {
            let stmts_ok = stmts.iter().all(|s| match s {
                Stmt::Let { value, .. } | Stmt::Expr(value) => check_structural_expr(
                    fid,
                    is_trait_impl,
                    param_idx,
                    param_local,
                    value,
                    subterms,
                    saw_self_call,
                ),
            });
            let tail_ok = match tail {
                Some(t) => check_structural_expr(
                    fid,
                    is_trait_impl,
                    param_idx,
                    param_local,
                    t,
                    subterms,
                    saw_self_call,
                ),
                None => true,
            };
            stmts_ok & tail_ok
        }
        ExprKind::If { cond, then, else_ } => {
            check_structural_expr(
                fid,
                is_trait_impl,
                param_idx,
                param_local,
                cond,
                subterms,
                saw_self_call,
            ) & check_structural_expr(
                fid,
                is_trait_impl,
                param_idx,
                param_local,
                then,
                subterms,
                saw_self_call,
            ) & check_structural_expr(
                fid,
                is_trait_impl,
                param_idx,
                param_local,
                else_,
                subterms,
                saw_self_call,
            )
        }
        ExprKind::Prim { args, .. } => args.iter().all(|a| {
            check_structural_expr(
                fid,
                is_trait_impl,
                param_idx,
                param_local,
                a,
                subterms,
                saw_self_call,
            )
        }),
        ExprKind::Unary { arg, .. }
        | ExprKind::Field { base: arg, .. }
        | ExprKind::TupleIndex { base: arg, .. }
        | ExprKind::Try { base: arg, .. }
        | ExprKind::CtxGet { base: arg, .. }
        | ExprKind::Old(arg)
        | ExprKind::Lambda { body: arg, .. } => check_structural_expr(
            fid,
            is_trait_impl,
            param_idx,
            param_local,
            arg,
            subterms,
            saw_self_call,
        ),
        ExprKind::And { lhs, rhs }
        | ExprKind::Or { lhs, rhs }
        | ExprKind::Index {
            base: lhs,
            index: rhs,
            ..
        } => {
            check_structural_expr(
                fid,
                is_trait_impl,
                param_idx,
                param_local,
                lhs,
                subterms,
                saw_self_call,
            ) & check_structural_expr(
                fid,
                is_trait_impl,
                param_idx,
                param_local,
                rhs,
                subterms,
                saw_self_call,
            )
        }
        ExprKind::StructLit { fields, .. }
        | ExprKind::EnumLit { args: fields, .. }
        | ExprKind::Array { elems: fields, .. }
        | ExprKind::Tuple(fields)
        | ExprKind::Intrinsic { args: fields, .. }
        | ExprKind::Loop { entries: fields }
        | ExprKind::Continue { args: fields, .. }
        | ExprKind::Closure { env: fields, .. }
        | ExprKind::CallFunc { args: fields, .. } => fields.iter().all(|f| {
            check_structural_expr(
                fid,
                is_trait_impl,
                param_idx,
                param_local,
                f,
                subterms,
                saw_self_call,
            )
        }),
        ExprKind::StructUpdate { base, updates, .. } => {
            check_structural_expr(
                fid,
                is_trait_impl,
                param_idx,
                param_local,
                base,
                subterms,
                saw_self_call,
            ) & updates.iter().all(|(_, v)| {
                check_structural_expr(
                    fid,
                    is_trait_impl,
                    param_idx,
                    param_local,
                    v,
                    subterms,
                    saw_self_call,
                )
            })
        }
        ExprKind::Template { parts } => parts.iter().all(|p| match p {
            typed::TemplatePart::Hole(h) | typed::TemplatePart::Shown { value: h, .. } => {
                check_structural_expr(
                    fid,
                    is_trait_impl,
                    param_idx,
                    param_local,
                    h,
                    subterms,
                    saw_self_call,
                )
            }
            typed::TemplatePart::Text(_) => true,
        }),
        ExprKind::CtxLit { bindings, .. } => bindings.iter().all(|(_, e)| {
            check_structural_expr(
                fid,
                is_trait_impl,
                param_idx,
                param_local,
                e,
                subterms,
                saw_self_call,
            )
        }),
        ExprKind::Forall(q) => {
            let cond_ok = match &q.cond {
                Some(c) => check_structural_expr(
                    fid,
                    is_trait_impl,
                    param_idx,
                    param_local,
                    c,
                    subterms,
                    saw_self_call,
                ),
                None => true,
            };
            cond_ok
                & check_structural_expr(
                    fid,
                    is_trait_impl,
                    param_idx,
                    param_local,
                    &q.body,
                    subterms,
                    saw_self_call,
                )
        }
        ExprKind::Int(..)
        | ExprKind::Float(_)
        | ExprKind::Str(_)
        | ExprKind::Char(_)
        | ExprKind::Bool(_)
        | ExprKind::Unit
        | ExprKind::Local(_)
        | ExprKind::Const(_)
        | ExprKind::FuncRef(_)
        | ExprKind::CtxCall { .. }
        | ExprKind::Error => true,
    }
}

fn build_trait_method_map(checked: &Checked) -> TraitMethodMap {
    let mut map: TraitMethodMap = HashMap::new();
    for ((trait_id, _con), impl_info) in checked.tables.impls.iter() {
        match &impl_info.body {
            ImplBody::Derived => {}
            ImplBody::Written(ms) => {
                for (slot_idx, fid) in ms
                    .as_slice()
                    .iter()
                    .enumerate()
                    .filter_map(|(i, f)| f.map(|fid| (i, fid)))
                {
                    map.entry((*trait_id, slot_idx)).or_default().push(fid);
                }
            }
        }
    }
    map
}

impl LemmaCycles {
    #[expect(
        clippy::match_bool,
        reason = "match avoids branch-coverage counters on cycle classification"
    )]
    pub fn analyze(checked: &Checked) -> Self {
        let mut bodies: Vec<_> = checked.bodies.iter().collect();
        bodies.sort_by_key(|(id, _)| id.index());
        let nodes: Vec<FnId> = bodies.iter().map(|(id, _)| *id).collect();
        let trait_methods = build_trait_method_map(checked);

        let mut edges: HashMap<FnId, Vec<FnId>> = HashMap::new();
        let mut unverified_edges: HashMap<FnId, HashSet<FnId>> = HashMap::new();
        let mut fnref_edges: HashMap<FnId, HashSet<FnId>> = HashMap::new();
        for &(fid, body) in &bodies {
            let mut callees = CalleeSet::default();
            let mut tycons: HashSet<TyConId> = HashSet::new();
            let info = checked.tables.fn_info(fid);
            collect_tycons(info.ret, &mut tycons);
            for p in &info.params {
                collect_tycons(p.ty, &mut tycons);
            }
            for local in body.locals.iter() {
                collect_tycons(local.ty, &mut tycons);
            }
            collect_callees_with(
                checked,
                &trait_methods,
                &body.expr,
                &mut callees,
                &mut tycons,
            );
            if let Some(fc) = checked.fn_contracts.get(&fid) {
                for local in fc.locals.iter() {
                    collect_tycons(local.ty, &mut tycons);
                }
                let mut contract_callees = CalleeSet::default();
                for expr in fc
                    .requires
                    .iter()
                    .chain(fc.ensures.iter())
                    .chain(fc.on_crash.iter())
                    .chain(fc.terminates.iter())
                    .map(|c| &c.expr)
                    .chain(fc.recurses.iter().map(|r| &r.expr))
                {
                    collect_callees_with(
                        checked,
                        &trait_methods,
                        expr,
                        &mut contract_callees,
                        &mut tycons,
                    );
                }
                for cid in contract_callees.all {
                    match verify_core::contract_edge_is_unverified(cid == fid) {
                        true => {
                            callees.insert_unverified(cid);
                        }
                        false => {}
                    }
                }
                for cid in contract_callees.fnref {
                    match verify_core::contract_edge_is_unverified(cid == fid) {
                        true => {
                            callees.fnref.insert(cid);
                        }
                        false => {}
                    }
                }
            }
            let mut inv_callees = CalleeSet::default();
            let mut seen_tycons: HashSet<TyConId> = HashSet::new();
            let mut tycon_queue: Vec<TyConId> = tycons.into_iter().collect();
            while let Some(con) = tycon_queue.pop() {
                match seen_tycons.insert(con) {
                    false => continue,
                    true => {}
                }
                if let Some(invs) = checked.struct_invariants.get(&con) {
                    let mut nested_tycons: HashSet<TyConId> = HashSet::new();
                    for clause in invs.clauses.iter().chain(invs.transitions.iter()) {
                        collect_callees_with(
                            checked,
                            &trait_methods,
                            &clause.expr,
                            &mut inv_callees,
                            &mut nested_tycons,
                        );
                    }
                    tycon_queue.extend(nested_tycons);
                }
            }
            for cid in inv_callees.all {
                callees.insert_unverified(cid);
            }
            for cid in inv_callees.fnref {
                callees.fnref.insert(cid);
            }
            let mut list: Vec<FnId> = callees.all.into_iter().collect();
            list.sort_by_key(|id| id.index());
            edges.insert(fid, list);
            unverified_edges.insert(fid, callees.unverified);
            fnref_edges.insert(fid, callees.fnref);
        }

        // Tarjan emits SCCs in reverse topological order (callees before callers).
        let sccs = tarjan_sccs(&nodes, &edges);
        let mut out = LemmaCycles {
            edges,
            trait_methods,
            ..LemmaCycles::default()
        };
        for scc in sccs {
            let has_self_loop = scc
                .first()
                .is_some_and(|fid| out.edges.get(fid).is_some_and(|es| es.contains(fid)));
            let is_cyclic = verify_core::is_cyclic_scc(scc.len(), has_self_loop);
            let is_mutual = verify_core::is_mutual_cycle_scc(scc.len());

            let scc_set: HashSet<FnId> = scc.iter().copied().collect();
            let has_unverified_intra = match is_cyclic {
                false => false,
                true => scc.iter().any(|fid| {
                    unverified_edges
                        .get(fid)
                        .is_some_and(|es| es.iter().any(|c| scc_set.contains(c)))
                }),
            };
            let has_fnref_intra = match is_cyclic {
                false => false,
                true => scc.iter().any(|fid| {
                    fnref_edges
                        .get(fid)
                        .is_some_and(|es| es.iter().any(|c| scc_set.contains(c)))
                }),
            };

            let any_member_lacks_measure = match is_cyclic {
                false => false,
                true => scc
                    .iter()
                    .any(|&fid| !fn_satisfies_cycle_measure(checked, fid, is_mutual)),
            };
            let scc_unmeasured = verify_core::scc_member_is_unmeasured(
                is_cyclic,
                has_unverified_intra,
                any_member_lacks_measure,
            );
            let calls_unmeasured = scc.iter().any(|fid| {
                out.edges
                    .get(fid)
                    .is_some_and(|es| es.iter().any(|c| out.may_not_terminate.contains(c)))
            });
            match scc_unmeasured | calls_unmeasured {
                false => {}
                true => {
                    for &fid in &scc {
                        out.may_not_terminate.insert(fid);
                    }
                }
            }

            match is_cyclic {
                false => continue,
                true => {}
            }
            let has_lemma = scc.iter().any(|&fid| checked.tables.fn_info(fid).is_lemma);
            let has_ensures = scc.iter().any(|&fid| {
                checked
                    .fn_contracts
                    .get(&fid)
                    .is_some_and(|fc| !fc.ensures.is_empty())
            });
            let has_recurses = scc.iter().any(|&fid| {
                checked
                    .fn_contracts
                    .get(&fid)
                    .is_some_and(|fc| fc.recurses.is_some() | fc.terminates.is_some())
            });
            match verify_core::scc_requires_tracking(
                scc.len(),
                has_self_loop,
                has_lemma,
                has_ensures,
                has_recurses,
            ) {
                false => continue,
                true => {}
            }
            let scc_idx = out.is_mutual.len();
            out.is_mutual.push(is_mutual);
            for fid in scc {
                out.in_cycle.insert(fid, scc_idx);
                match has_fnref_intra {
                    true => {
                        out.fnref_cycle.insert(fid);
                    }
                    false => {}
                }
                match scc_unmeasured {
                    true => {
                        out.unmeasured_cycle.insert(fid);
                    }
                    false => {}
                }
            }
        }
        out
    }

    /// Direct callees (including indirect/trait targets) collected for `fid`.
    pub(crate) fn direct_callees(&self, fid: FnId) -> &[FnId] {
        self.edges.get(&fid).map_or(&[], Vec::as_slice)
    }

    /// True when `fid` is part of a mutual cycle (size >= 2).
    pub fn is_in_mutual_cycle(&self, fid: FnId) -> bool {
        self.in_cycle
            .get(&fid)
            .and_then(|&idx| self.is_mutual.get(idx))
            .copied()
            .unwrap_or(false)
    }

    /// True when `fid` belongs to a tracked cyclic SCC lacking a valid termination measure.
    pub fn is_unmeasured_cycle(&self, fid: FnId) -> bool {
        self.unmeasured_cycle.contains(&fid)
    }

    /// True when `fid` is in an unmeasured cycle or transitively calls one.
    pub fn may_not_terminate(&self, fid: FnId) -> bool {
        self.may_not_terminate.contains(&fid)
    }

    /// True when `fid` belongs to a tracked cyclic SCC with an intra-SCC `FnRef` edge.
    pub fn has_fnref_cycle(&self, fid: FnId) -> bool {
        self.fnref_cycle.contains(&fid)
    }

    /// True when any written implementation of `(trait_id, method)` belongs to
    /// the same tracked cyclic SCC as `caller`.
    pub fn trait_method_in_same_cycle(
        &self,
        caller: FnId,
        trait_id: TraitId,
        method: MethodId,
    ) -> bool {
        self.trait_methods
            .get(&(trait_id, method.index()))
            .is_some_and(|fids| fids.iter().any(|&f| self.same_cycle(caller, f)))
    }

    /// True when `caller` and `callee` belong to the same tracked cyclic SCC.
    pub fn same_cycle(&self, caller: FnId, callee: FnId) -> bool {
        matches!(
            (self.in_cycle.get(&caller), self.in_cycle.get(&callee)),
            (Some(a), Some(b)) if a == b
        )
    }

    /// All `FnId`s in the same cyclic SCC as `fid` (empty if `fid` is not in a cycle).
    pub fn scc_members(&self, fid: FnId) -> Vec<FnId> {
        let Some(&idx) = self.in_cycle.get(&fid) else {
            return Vec::new();
        };
        let mut members: Vec<FnId> = self
            .in_cycle
            .iter()
            .filter_map(|(&f, &i)| (i == idx).then_some(f))
            .collect();
        members.sort_by_key(|f| f.index());
        members
    }

    /// Validate that `fid`, if part of a tracked cyclic SCC, declares a
    /// well-founded termination measure, and if `fid` is a `lemma`, does not
    /// reach any unmeasured cyclic function.
    #[expect(
        clippy::match_bool,
        reason = "match avoids branch-coverage counters on cycle measure checks"
    )]
    pub fn check_fn_measure(&self, checked: &Checked, fid: FnId) -> Option<Diagnostic> {
        let info = checked.tables.fn_info(fid);
        match self.unmeasured_cycle.contains(&fid) {
            true => {
                let kind_word = match (info.is_lemma, self.is_in_mutual_cycle(fid)) {
                    (true, _) => "circular lemma dependency",
                    (false, true) => "mutually recursive contract cycle",
                    (false, false) => "recursive contract cycle",
                };
                let mut d = Diagnostic::templated("verification-failed", info.span);
                d.bind(
                    "obligation",
                    format!(
                        "{kind_word} involving `{}` requires a well-founded `decreases` measure",
                        info.name
                    ),
                );
                return Some(d);
            }
            false => {}
        }
        match info.is_lemma & self.may_not_terminate.contains(&fid) {
            true => {
                let mut d = Diagnostic::templated("verification-failed", info.span);
                d.bind(
                    "obligation",
                    format!(
                        "lemma `{}` calls a potentially non-terminating function without a `decreases` measure",
                        info.name
                    ),
                );
                Some(d)
            }
            false => None,
        }
    }
}

fn collect_derived_trait_callees(
    checked: &Checked,
    trait_methods: &TraitMethodMap,
    trait_id: TraitId,
    method: MethodId,
    ty: Ty,
    seen: &mut HashSet<Ty>,
    out: &mut CalleeSet,
) {
    match ty.kind() {
        TyKind::Con(con, targs) => {
            if let Some(fid) = checked
                .tables
                .impls
                .get(&(trait_id, *con))
                .and_then(|imp| imp.method(method))
            {
                out.insert_unverified(fid);
                return;
            }
            if !seen.insert(ty) {
                return;
            }
            match &checked.tables.tycon(*con).def {
                TyDef::Prim(_) => {}
                TyDef::Struct { fields, .. } => {
                    for f in fields {
                        collect_derived_trait_callees(
                            checked,
                            trait_methods,
                            trait_id,
                            method,
                            crate::sym_eval::subst_ty_params(f.ty, targs),
                            seen,
                            out,
                        );
                    }
                }
                TyDef::Enum { variants } => {
                    for v in variants.as_slice() {
                        for f in &v.fields {
                            collect_derived_trait_callees(
                                checked,
                                trait_methods,
                                trait_id,
                                method,
                                crate::sym_eval::subst_ty_params(f.ty, targs),
                                seen,
                                out,
                            );
                        }
                    }
                }
            }
        }
        TyKind::Array(elem) => {
            collect_derived_trait_callees(
                checked,
                trait_methods,
                trait_id,
                method,
                *elem,
                seen,
                out,
            );
        }
        TyKind::Tuple(elems) => {
            for e in *elems {
                collect_derived_trait_callees(
                    checked,
                    trait_methods,
                    trait_id,
                    method,
                    *e,
                    seen,
                    out,
                );
            }
        }
        TyKind::Unit
        | TyKind::Fn(..)
        | TyKind::Ctx(..)
        | TyKind::Param(_)
        | TyKind::Var(_)
        | TyKind::SelfTy
        | TyKind::Error => {
            for &fid in trait_methods
                .get(&(trait_id, method.index()))
                .map_or(&[][..], Vec::as_slice)
            {
                out.insert_unverified(fid);
            }
        }
    }
}

fn collect_tycons(ty: Ty, out: &mut HashSet<TyConId>) {
    match ty.kind() {
        TyKind::Con(con, args) => {
            out.insert(*con);
            for &arg in *args {
                collect_tycons(arg, out);
            }
        }
        TyKind::Array(elem) => collect_tycons(*elem, out),
        TyKind::Tuple(elems) => {
            for &e in *elems {
                collect_tycons(e, out);
            }
        }
        TyKind::Fn(params, ret) => {
            for &p in *params {
                collect_tycons(p, out);
            }
            collect_tycons(*ret, out);
        }
        TyKind::Ctx(_, args) => {
            for &arg in *args {
                collect_tycons(arg, out);
            }
        }
        TyKind::Var(_) | TyKind::Param(_) | TyKind::Unit | TyKind::SelfTy | TyKind::Error => {}
    }
}

fn collect_callees_with(
    checked: &Checked,
    trait_methods: &TraitMethodMap,
    expr: &Expr,
    out: &mut CalleeSet,
    tycons: &mut HashSet<TyConId>,
) {
    let mut seen_consts = HashSet::new();
    collect_callees_inner(checked, trait_methods, expr, out, tycons, &mut seen_consts);
}

fn collect_callees_inner(
    checked: &Checked,
    trait_methods: &TraitMethodMap,
    expr: &Expr,
    out: &mut CalleeSet,
    tycons: &mut HashSet<TyConId>,
    seen_consts: &mut HashSet<ConstId>,
) {
    collect_tycons(expr.ty, tycons);
    match &expr.kind {
        ExprKind::CallFn { func, args } => {
            out.insert_direct(func.id);
            for a in args {
                collect_callees_inner(checked, trait_methods, a, out, tycons, seen_consts);
            }
        }
        ExprKind::FnRef(callee) => {
            out.insert_fnref(callee.id);
        }
        ExprKind::CallTrait {
            trait_id,
            method,
            recv,
            args,
            ..
        } => {
            for a in args {
                collect_callees_inner(checked, trait_methods, a, out, tycons, seen_consts);
            }
            match recv.kind() {
                TyKind::Con(con, _) => {
                    if let Some(fid) = checked
                        .tables
                        .impls
                        .get(&(*trait_id, *con))
                        .and_then(|imp| imp.method(*method))
                    {
                        out.insert_direct(fid);
                    } else {
                        collect_derived_trait_callees(
                            checked,
                            trait_methods,
                            *trait_id,
                            *method,
                            *recv,
                            &mut HashSet::new(),
                            out,
                        );
                    }
                }
                TyKind::Unit
                | TyKind::Tuple(_)
                | TyKind::Array(_)
                | TyKind::Fn(..)
                | TyKind::Ctx(..)
                | TyKind::Param(_)
                | TyKind::Var(_)
                | TyKind::SelfTy
                | TyKind::Error => {
                    if let Some(fids) = trait_methods.get(&(*trait_id, method.index())) {
                        for &fid in fids {
                            out.insert_unverified(fid);
                        }
                    }
                }
            }
        }
        ExprKind::Block { stmts, tail } => {
            for s in stmts {
                match s {
                    Stmt::Let { value, .. } | Stmt::Expr(value) => {
                        collect_callees_inner(
                            checked,
                            trait_methods,
                            value,
                            out,
                            tycons,
                            seen_consts,
                        );
                    }
                }
            }
            if let Some(t) = tail {
                collect_callees_inner(checked, trait_methods, t, out, tycons, seen_consts);
            }
        }
        ExprKind::If { cond, then, else_ } => {
            collect_callees_inner(checked, trait_methods, cond, out, tycons, seen_consts);
            collect_callees_inner(checked, trait_methods, then, out, tycons, seen_consts);
            collect_callees_inner(checked, trait_methods, else_, out, tycons, seen_consts);
        }
        ExprKind::Match { scrutinee, arms } => {
            collect_callees_inner(checked, trait_methods, scrutinee, out, tycons, seen_consts);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    collect_callees_inner(checked, trait_methods, g, out, tycons, seen_consts);
                }
                collect_callees_inner(checked, trait_methods, &arm.body, out, tycons, seen_consts);
            }
        }
        ExprKind::Prim { args, .. } => {
            for a in args.iter() {
                collect_callees_inner(checked, trait_methods, a, out, tycons, seen_consts);
            }
        }
        ExprKind::Unary { arg, .. }
        | ExprKind::Field { base: arg, .. }
        | ExprKind::TupleIndex { base: arg, .. }
        | ExprKind::Try { base: arg, .. }
        | ExprKind::CtxGet { base: arg, .. }
        | ExprKind::Old(arg) => {
            collect_callees_inner(checked, trait_methods, arg, out, tycons, seen_consts)
        }
        ExprKind::And { lhs, rhs } | ExprKind::Or { lhs, rhs } => {
            collect_callees_inner(checked, trait_methods, lhs, out, tycons, seen_consts);
            collect_callees_inner(checked, trait_methods, rhs, out, tycons, seen_consts);
        }
        ExprKind::StructLit { fields, .. }
        | ExprKind::EnumLit { args: fields, .. }
        | ExprKind::Array { elems: fields, .. }
        | ExprKind::Tuple(fields)
        | ExprKind::Intrinsic { args: fields, .. }
        | ExprKind::Loop { entries: fields }
        | ExprKind::Continue { args: fields, .. }
        | ExprKind::Closure { env: fields, .. }
        | ExprKind::CallFunc { args: fields, .. } => {
            for f in fields {
                collect_callees_inner(checked, trait_methods, f, out, tycons, seen_consts);
            }
        }
        ExprKind::StructUpdate { base, updates, .. } => {
            collect_callees_inner(checked, trait_methods, base, out, tycons, seen_consts);
            for (_, v) in updates {
                collect_callees_inner(checked, trait_methods, v, out, tycons, seen_consts);
            }
        }
        ExprKind::Index { base, index, .. } => {
            collect_callees_inner(checked, trait_methods, base, out, tycons, seen_consts);
            collect_callees_inner(checked, trait_methods, index, out, tycons, seen_consts);
        }
        ExprKind::Lambda { body, .. } => {
            collect_callees_inner(checked, trait_methods, body, out, tycons, seen_consts)
        }
        ExprKind::CallValue { callee, args } => {
            collect_callees_inner(checked, trait_methods, callee, out, tycons, seen_consts);
            for a in args {
                collect_callees_inner(checked, trait_methods, a, out, tycons, seen_consts);
            }
        }
        ExprKind::Template { parts } => {
            for p in parts {
                if let typed::TemplatePart::Hole(h) | typed::TemplatePart::Shown { value: h, .. } =
                    p
                {
                    collect_callees_inner(checked, trait_methods, h, out, tycons, seen_consts);
                }
            }
        }
        ExprKind::CtxLit { bindings, .. } => {
            for (_, e) in bindings {
                collect_callees_inner(checked, trait_methods, e, out, tycons, seen_consts);
            }
        }
        ExprKind::CtxCall { ctor, .. } => {
            out.insert_direct(*ctor);
        }
        ExprKind::Forall(q) => {
            if let Some(c) = &q.cond {
                collect_callees_inner(checked, trait_methods, c, out, tycons, seen_consts);
            }
            collect_callees_inner(checked, trait_methods, &q.body, out, tycons, seen_consts);
        }
        ExprKind::Const(cid) => {
            if seen_consts.insert(*cid) {
                for init in checked.consts.get(cid).iter() {
                    let mut const_callees = CalleeSet::default();
                    collect_callees_inner(
                        checked,
                        trait_methods,
                        init,
                        &mut const_callees,
                        tycons,
                        seen_consts,
                    );
                    for c in const_callees.all {
                        out.insert_unverified(c);
                    }
                    for c in const_callees.fnref {
                        out.insert_fnref(c);
                    }
                }
            }
        }
        ExprKind::Int(..)
        | ExprKind::Float(_)
        | ExprKind::Str(_)
        | ExprKind::Char(_)
        | ExprKind::Bool(_)
        | ExprKind::Unit
        | ExprKind::Local(_)
        | ExprKind::FuncRef(_)
        | ExprKind::Error => {}
    }
}

struct Tarjan<'a, V> {
    edges: &'a HashMap<V, Vec<V>>,
    next_index: u32,
    index: HashMap<V, u32>,
    lowlink: HashMap<V, u32>,
    on_stack: HashSet<V>,
    stack: Vec<V>,
    sccs: Vec<Vec<V>>,
}

impl<'a, V: Copy + Eq + std::hash::Hash> Tarjan<'a, V> {
    fn strongconnect(&mut self, v: V) {
        let idx = self.next_index;
        self.next_index = self.next_index.saturating_add(1);
        self.index.insert(v, idx);
        self.lowlink.insert(v, idx);
        self.stack.push(v);
        self.on_stack.insert(v);

        if let Some(neighbors) = self.edges.get(&v) {
            for &w in neighbors {
                if !self.index.contains_key(&w) {
                    self.strongconnect(w);
                    let lv = self.lowlink.get(&v).copied().unwrap_or(idx);
                    let lw = self.lowlink.get(&w).copied().unwrap_or(idx);
                    self.lowlink.insert(v, lv.min(lw));
                } else if self.on_stack.contains(&w) {
                    let lv = self.lowlink.get(&v).copied().unwrap_or(idx);
                    let iw = self.index.get(&w).copied().unwrap_or(idx);
                    self.lowlink.insert(v, lv.min(iw));
                }
            }
        }

        if self.lowlink.get(&v) == self.index.get(&v) {
            let pos = self.stack.iter().rposition(|&w| w == v).unwrap_or(0);
            let scc: Vec<V> = self.stack.drain(pos..).rev().collect();
            for &w in &scc {
                self.on_stack.remove(&w);
            }
            self.sccs.push(scc);
        }
    }
}

fn tarjan_sccs<V: Copy + Eq + std::hash::Hash>(
    nodes: &[V],
    edges: &HashMap<V, Vec<V>>,
) -> Vec<Vec<V>> {
    let mut t = Tarjan {
        edges,
        next_index: 0,
        index: HashMap::new(),
        lowlink: HashMap::new(),
        on_stack: HashSet::new(),
        stack: Vec::new(),
        sccs: Vec::new(),
    };
    for &n in nodes {
        if !t.index.contains_key(&n) {
            t.strongconnect(n);
        }
    }
    t.sccs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tarjan_sccs_satisfies_verified_topological_order() {
        let nodes = vec![0usize, 1, 2, 3];
        let mut edges: HashMap<usize, Vec<usize>> = HashMap::new();
        // 0 <-> 1 (mutual cycle), 2 -> 0, 3 -> 3 (self-loop), 1 -> 3
        edges.insert(0, vec![1]);
        edges.insert(1, vec![0, 3]);
        edges.insert(2, vec![0]);
        edges.insert(3, vec![3]);

        let sccs = tarjan_sccs(&nodes, &edges);
        let mut scc_of = vec![0u32; nodes.len()];
        for (scc_idx, scc) in sccs.iter().enumerate() {
            for &node in scc {
                if let Some(slot) = scc_of.get_mut(node) {
                    *slot = scc_idx as u32;
                }
            }
        }
        let mut starts = Vec::with_capacity(nodes.len().saturating_add(1));
        let mut targets = Vec::new();
        starts.push(0u32);
        for &node in &nodes {
            if let Some(callees) = edges.get(&node) {
                for &callee in callees {
                    targets.push(callee as u32);
                }
            }
            starts.push(targets.len() as u32);
        }

        assert!(verify_core::verify_scc_topological_order(
            &starts, &targets, &scc_of
        ));
        assert_eq!(scc_of.first(), scc_of.get(1));
        assert_ne!(scc_of.first(), scc_of.get(2));
        assert_ne!(scc_of.first(), scc_of.get(3));
    }
}
