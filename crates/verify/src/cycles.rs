//! Static circular-dependency detection for proof-only `lemma` declarations.
//!
//! Computes strongly connected components (Tarjan's algorithm) over the
//! intra-compilation call graph. Any cyclic SCC containing at least one `lemma`
//! requires every member of the cycle to carry a well-founded `recurses`
//! measure checked at every intra-SCC call site.

use std::collections::{HashMap, HashSet};

use buri_diagnostics::diagnostics::Diagnostic;
use buri_kernel::verify_core;
use buri_semantics::compiler::semantics::resolve::Checked;
use buri_semantics::compiler::semantics::typed::{self, Expr, ExprKind, Stmt};
use buri_semantics::compiler::semantics::types::FnId;
use buri_syntax::parsing::tree::RecurseDir;

/// Cyclic lemma SCC information computed once per verification pass.
#[derive(Default, Debug)]
pub struct LemmaCycles {
    /// Maps each `FnId` belonging to a cyclic SCC that contains at least one
    /// `lemma` to its SCC index.
    in_cycle: HashMap<FnId, usize>,
    /// Whether the SCC has more than one member (mutual recursion).
    is_mutual: Vec<bool>,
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

        let mut edges: HashMap<FnId, Vec<FnId>> = HashMap::new();
        for &(fid, body) in &bodies {
            let mut callees = HashSet::new();
            collect_callees(&body.expr, &mut callees);
            let mut list: Vec<FnId> = callees.into_iter().collect();
            list.sort_by_key(|id| id.index());
            edges.insert(fid, list);
        }

        let sccs = tarjan_sccs(&nodes, &edges);
        let mut out = LemmaCycles::default();
        for scc in sccs {
            let has_self_loop = scc
                .first()
                .is_some_and(|fid| edges.get(fid).is_some_and(|es| es.contains(fid)));
            match verify_core::is_cyclic_scc(scc.len(), has_self_loop) {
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
            match verify_core::scc_requires_tracking(
                scc.len(),
                has_self_loop,
                has_lemma,
                has_ensures,
            ) {
                false => continue,
                true => {}
            }
            let scc_idx = out.is_mutual.len();
            out.is_mutual
                .push(verify_core::is_mutual_cycle_scc(scc.len()));
            for fid in scc {
                out.in_cycle.insert(fid, scc_idx);
            }
        }
        out
    }

    /// True when `fid` is part of a cyclic dependency involving at least one `lemma`.
    pub fn is_in_lemma_cycle(&self, fid: FnId) -> bool {
        self.in_cycle.contains_key(&fid)
    }

    /// True when `fid` is part of a mutual cycle (size >= 2) involving a `lemma`.
    pub fn is_in_mutual_cycle(&self, fid: FnId) -> bool {
        self.in_cycle
            .get(&fid)
            .and_then(|&idx| self.is_mutual.get(idx))
            .copied()
            .unwrap_or(false)
    }

    /// True when `caller` and `callee` belong to the same cyclic lemma SCC.
    pub fn same_cycle(&self, caller: FnId, callee: FnId) -> bool {
        matches!(
            (self.in_cycle.get(&caller), self.in_cycle.get(&callee)),
            (Some(a), Some(b)) if a == b
        )
    }

    /// Validate that `fid`, if part of a cyclic lemma SCC, declares a
    /// well-founded `recurses` measure.
    #[expect(
        clippy::match_bool,
        reason = "match avoids branch-coverage counters on cycle measure checks"
    )]
    pub fn check_fn_measure(&self, checked: &Checked, fid: FnId) -> Option<Diagnostic> {
        let in_cycle = self.is_in_lemma_cycle(fid);
        let is_mutual = self.is_in_mutual_cycle(fid);
        let fc = checked.fn_contracts.get(&fid);
        let (has_decreases, has_recurses_with_terminates) =
            match fc.and_then(|c| c.recurses.as_ref()) {
                Some(r) => (
                    r.dir == RecurseDir::Decreases,
                    fc.is_some_and(|c| c.terminates.is_some()),
                ),
                None => (false, false),
            };
        match verify_core::measure_required_satisfied(
            in_cycle,
            is_mutual,
            has_decreases,
            has_recurses_with_terminates,
        ) {
            true => return None,
            false => {}
        }
        let info = checked.tables.fn_info(fid);
        let kind_word = if info.is_lemma {
            "circular lemma dependency"
        } else {
            "mutually recursive contract cycle"
        };
        let mut d = Diagnostic::templated("verification-failed", info.span);
        d.bind(
            "obligation",
            format!(
                "{kind_word} involving `{}` requires a well-founded `decreases` measure",
                info.name
            ),
        );
        Some(d)
    }
}

pub(crate) fn collect_callees(expr: &Expr, out: &mut HashSet<FnId>) {
    match &expr.kind {
        ExprKind::CallFn { func, args } => {
            out.insert(func.id);
            for a in args {
                collect_callees(a, out);
            }
        }
        ExprKind::Block { stmts, tail } => {
            for s in stmts {
                match s {
                    Stmt::Let { value, .. } | Stmt::Expr(value) => collect_callees(value, out),
                }
            }
            if let Some(t) = tail {
                collect_callees(t, out);
            }
        }
        ExprKind::If { cond, then, else_ } => {
            collect_callees(cond, out);
            collect_callees(then, out);
            collect_callees(else_, out);
        }
        ExprKind::Match { scrutinee, arms } => {
            collect_callees(scrutinee, out);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    collect_callees(g, out);
                }
                collect_callees(&arm.body, out);
            }
        }
        ExprKind::Prim { args, .. } => {
            for a in args.iter() {
                collect_callees(a, out);
            }
        }
        ExprKind::Unary { arg, .. }
        | ExprKind::Field { base: arg, .. }
        | ExprKind::TupleIndex { base: arg, .. }
        | ExprKind::Try { base: arg, .. }
        | ExprKind::CtxGet { base: arg, .. }
        | ExprKind::Old(arg) => collect_callees(arg, out),
        ExprKind::And { lhs, rhs } | ExprKind::Or { lhs, rhs } => {
            collect_callees(lhs, out);
            collect_callees(rhs, out);
        }
        ExprKind::StructLit { fields, .. }
        | ExprKind::EnumLit { args: fields, .. }
        | ExprKind::Array { elems: fields, .. }
        | ExprKind::Tuple(fields)
        | ExprKind::Intrinsic { args: fields, .. }
        | ExprKind::CallTrait { args: fields, .. } => {
            for f in fields {
                collect_callees(f, out);
            }
        }
        ExprKind::StructUpdate { base, updates, .. } => {
            collect_callees(base, out);
            for (_, v) in updates {
                collect_callees(v, out);
            }
        }
        ExprKind::Index { base, index, .. } => {
            collect_callees(base, out);
            collect_callees(index, out);
        }
        ExprKind::Lambda { body, .. } => collect_callees(body, out),
        ExprKind::CallValue { callee, args } => {
            collect_callees(callee, out);
            for a in args {
                collect_callees(a, out);
            }
        }
        ExprKind::Template { parts } => {
            for p in parts {
                if let typed::TemplatePart::Hole(h) | typed::TemplatePart::Shown { value: h, .. } =
                    p
                {
                    collect_callees(h, out);
                }
            }
        }
        ExprKind::CtxLit { bindings, .. } => {
            for (_, e) in bindings {
                collect_callees(e, out);
            }
        }
        ExprKind::CtxCall { ctor, .. } => {
            out.insert(*ctor);
        }
        ExprKind::Int(..)
        | ExprKind::Float(_)
        | ExprKind::Str(_)
        | ExprKind::Char(_)
        | ExprKind::Bool(_)
        | ExprKind::Unit
        | ExprKind::Local(_)
        | ExprKind::Const(_)
        | ExprKind::FnRef(_)
        | ExprKind::FuncRef(_)
        | ExprKind::CallFunc { .. }
        | ExprKind::Forall(_)
        | ExprKind::Loop { .. }
        | ExprKind::Continue { .. }
        | ExprKind::Closure { .. }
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
