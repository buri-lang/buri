//! Deny-by-default cycle and termination analysis over [`VerificationProgram`].
//!
//! Every cyclic strongly connected component (SCC) is tracked by default unless
//! it proves a valid termination measure. No contract-kind allowlist can let an
//! unmeasured recursive cycle slip through into circular contract assumptions.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use buri_diagnostics::diagnostics::Span;
use buri_semantics::compiler::semantics::resolve::Checked;
use buri_semantics::compiler::semantics::types::{ConstId, FnId, MethodId, TraitId, TyConId};
use buri_syntax::parsing::tree::RecurseDir;

use crate::ir::{
    VariableId, VerificationCallee, VerificationExpression, VerificationExpressionKind,
    VerificationFunction, VerificationPattern, VerificationPatternKind, VerificationProgram,
    VerificationType,
};

/// Result of deny-by-default SCC and termination analysis.
#[derive(Clone, Debug, Default)]
pub struct CycleAnalysis {
    /// SCC index for each function in `VerificationProgram`.
    scc_of: HashMap<FnId, usize>,
    /// Functions belonging to any cyclic SCC (`size > 1` or self-loop).
    in_cycle: HashSet<FnId>,
    /// Functions in a cyclic SCC that lack a valid termination measure.
    unmeasured_cycle: HashSet<FnId>,
    /// Functions that may not terminate (either in an unmeasured cycle or
    /// calling a function that may not terminate).
    may_not_terminate: HashSet<FnId>,
    /// Termination errors on contract-bearing cyclic functions.
    pub errors: Vec<CycleError>,
    /// Functions in reverse-topological (callee-before-caller) order.
    pub verification_order: Vec<FnId>,
}

/// One termination error reported on a cyclic contract-bearing function.
#[derive(Clone, Debug)]
pub struct CycleError {
    pub function: FnId,
    pub span: Span,
    pub message: String,
}

impl CycleAnalysis {
    /// Analyze all call edges (body, contracts, traits, function references, lambdas,
    /// and struct invariants/transitions) across `program`.
    pub fn analyze(program: &VerificationProgram, checked: &Checked) -> CycleAnalysis {
        let trait_impls = collect_trait_impls(checked);
        let mut graph: BTreeMap<FnId, CallEdges> = BTreeMap::new();
        for (&fid, func) in &program.functions {
            let mut edges = CallEdges::default();
            let mut visited_consts = HashSet::new();
            if let Some(body) = &func.body {
                collect_expression_edges(
                    body,
                    false,
                    program,
                    &trait_impls,
                    &mut visited_consts,
                    &mut edges,
                );
            }
            for clause in func
                .requires
                .iter()
                .chain(func.ensures.iter())
                .chain(func.on_crash.iter())
                .chain(func.terminates.iter())
            {
                collect_expression_edges(
                    &clause.expression,
                    true,
                    program,
                    &trait_impls,
                    &mut visited_consts,
                    &mut edges,
                );
            }
            if let Some(rec) = &func.recurses {
                collect_expression_edges(
                    &rec.expression,
                    true,
                    program,
                    &trait_impls,
                    &mut visited_consts,
                    &mut edges,
                );
            }
            // Include struct invariants and transitions on parameter/return types.
            for ty in func
                .locals
                .iter()
                .map(|l| &l.type_)
                .chain(std::iter::once(&func.return_type))
            {
                collect_type_contract_edges(ty, program, &trait_impls, &mut edges);
            }
            graph.insert(fid, edges);
        }

        let sccs = tarjan_sccs(&graph);
        let mut out = CycleAnalysis::default();
        for scc in &sccs {
            out.verification_order.extend(scc.iter().copied());
        }
        for (scc_index, scc) in sccs.iter().enumerate() {
            for &fid in scc {
                out.scc_of.insert(fid, scc_index);
            }
            let has_self_loop = scc.len() == 1
                && graph
                    .get(&scc[0])
                    .is_some_and(|e| e.all_targets().contains(&scc[0]));
            let is_cyclic = scc.len() > 1 || has_self_loop;
            if !is_cyclic {
                continue;
            }
            for &fid in scc {
                out.in_cycle.insert(fid);
            }
            let scc_set: HashSet<FnId> = scc.iter().copied().collect();
            let measured = scc_has_valid_measure(scc, &scc_set, program, &graph);
            if !measured {
                for &fid in scc {
                    out.unmeasured_cycle.insert(fid);
                    out.may_not_terminate.insert(fid);
                }
                // Report diagnostics on cyclic members that rely on contracts or transitions.
                for &fid in scc {
                    match program.functions.get(&fid) {
                        Some(func) => match function_needs_termination_proof(func, program) {
                            true => {
                                out.errors.push(CycleError {
                                    function: fid,
                                    span: func.span,
                                    message: format!(
                                        "recursive function `{}` needs a valid `recurses` termination measure",
                                        func.name
                                    ),
                                });
                            }
                            false => {}
                        },
                        None => {}
                    }
                }
            }
        }

        // Propagate `may_not_terminate` backward along call edges (fixed point).
        let mut changed = true;
        while changed {
            changed = false;
            for (&fid, edges) in &graph {
                if out.may_not_terminate.contains(&fid) {
                    continue;
                }
                if edges
                    .all_targets()
                    .iter()
                    .any(|callee| out.may_not_terminate.contains(callee))
                {
                    out.may_not_terminate.insert(fid);
                    changed = true;
                }
            }
        }

        out
    }

    pub fn is_in_cycle(&self, fid: FnId) -> bool {
        self.in_cycle.contains(&fid)
    }

    pub fn is_unmeasured(&self, fid: FnId) -> bool {
        self.unmeasured_cycle.contains(&fid)
    }

    pub fn may_not_terminate(&self, fid: FnId) -> bool {
        self.may_not_terminate.contains(&fid)
    }

    pub fn same_cycle(&self, a: FnId, b: FnId) -> bool {
        match self.is_in_cycle(a) {
            true => self.scc_of.get(&a) == self.scc_of.get(&b),
            false => false,
        }
    }

    /// True only when `caller` may soundly assume `callee`'s `ensures` / `transition`
    /// clauses without risking circular (ex-falso) reasoning.
    pub fn can_assume_callee_contracts(&self, caller: FnId, callee: FnId) -> bool {
        match (
            self.is_unmeasured(callee),
            caller == callee,
            self.same_cycle(caller, callee),
        ) {
            (false, false, false) => true,
            _ => false,
        }
    }
}

#[derive(Default)]
struct CallEdges {
    direct: BTreeSet<FnId>,
    unverified: BTreeSet<FnId>,
}

impl CallEdges {
    fn all_targets(&self) -> BTreeSet<FnId> {
        self.direct.union(&self.unverified).copied().collect()
    }
}

fn collect_trait_impls(checked: &Checked) -> HashMap<(TraitId, MethodId), Vec<FnId>> {
    let mut map: HashMap<(TraitId, MethodId), Vec<FnId>> = HashMap::new();
    for (fid, info) in checked.tables.fns.entries() {
        if let Some((trait_id, method)) = info.impl_of {
            map.entry((trait_id, method)).or_default().push(fid);
        }
    }
    map
}

fn collect_type_contract_edges(
    ty: &VerificationType,
    program: &VerificationProgram,
    trait_impls: &HashMap<(TraitId, MethodId), Vec<FnId>>,
    edges: &mut CallEdges,
) {
    let mut visited = HashSet::new();
    collect_type_contract_edges_inner(ty, program, trait_impls, &mut visited, edges);
}

fn collect_type_contract_edges_inner(
    ty: &VerificationType,
    program: &VerificationProgram,
    trait_impls: &HashMap<(TraitId, MethodId), Vec<FnId>>,
    visited: &mut HashSet<TyConId>,
    edges: &mut CallEdges,
) {
    match ty {
        VerificationType::Constructed {
            constructor,
            type_arguments,
        } => {
            for arg in type_arguments {
                collect_type_contract_edges_inner(arg, program, trait_impls, visited, edges);
            }
            if visited.insert(*constructor) {
                match program.structs.get(constructor) {
                    Some(s) => {
                        let mut visited_consts = HashSet::new();
                        for clause in s.invariants.iter().chain(s.transitions.iter()) {
                            collect_expression_edges(
                                &clause.expression,
                                true,
                                program,
                                trait_impls,
                                &mut visited_consts,
                                edges,
                            );
                        }
                        for field_ty in &s.field_types {
                            collect_type_contract_edges_inner(
                                field_ty,
                                program,
                                trait_impls,
                                visited,
                                edges,
                            );
                        }
                    }
                    None => match program.enum_payload_types.get(constructor) {
                        Some(payloads) => {
                            for pty in payloads {
                                collect_type_contract_edges_inner(
                                    pty,
                                    program,
                                    trait_impls,
                                    visited,
                                    edges,
                                );
                            }
                        }
                        None => {}
                    },
                }
            }
        }
        VerificationType::Tuple(elements) => {
            for elem in elements {
                collect_type_contract_edges_inner(elem, program, trait_impls, visited, edges);
            }
        }
        VerificationType::Array(elem) => {
            collect_type_contract_edges_inner(elem, program, trait_impls, visited, edges);
        }
        VerificationType::Function {
            parameters,
            return_type,
        } => {
            for param in parameters {
                collect_type_contract_edges_inner(param, program, trait_impls, visited, edges);
            }
            collect_type_contract_edges_inner(return_type, program, trait_impls, visited, edges);
        }
        VerificationType::Context { type_arguments, .. } => {
            for arg in type_arguments {
                collect_type_contract_edges_inner(arg, program, trait_impls, visited, edges);
            }
        }
        VerificationType::Primitive(_)
        | VerificationType::Parameter(_)
        | VerificationType::Unit
        | VerificationType::SelfType
        | VerificationType::Unknown => {}
    }
}

fn collect_expression_edges(
    expr: &VerificationExpression,
    unverified_context: bool,
    program: &VerificationProgram,
    trait_impls: &HashMap<(TraitId, MethodId), Vec<FnId>>,
    visited_consts: &mut HashSet<ConstId>,
    edges: &mut CallEdges,
) {
    match &expr.kind {
        VerificationExpressionKind::Literal(_)
        | VerificationExpressionKind::Variable(_)
        | VerificationExpressionKind::Unsupported { .. } => {}
        VerificationExpressionKind::Constant(const_id) => match visited_consts.insert(*const_id) {
            true => match program.constants.get(const_id) {
                Some(c) => {
                    collect_expression_edges(
                        &c.body,
                        true,
                        program,
                        trait_impls,
                        visited_consts,
                        edges,
                    );
                }
                None => {}
            },
            false => {}
        },
        VerificationExpressionKind::FunctionReference { function, .. } => {
            edges.unverified.insert(*function);
        }
        VerificationExpressionKind::Lambda { body, .. } => {
            collect_expression_edges(body, true, program, trait_impls, visited_consts, edges);
        }
        VerificationExpressionKind::Call { callee, arguments } => {
            for arg in arguments {
                collect_expression_edges(
                    arg,
                    unverified_context,
                    program,
                    trait_impls,
                    visited_consts,
                    edges,
                );
            }
            match callee {
                VerificationCallee::Direct { function, .. }
                | VerificationCallee::Known {
                    function: Some(function),
                    ..
                } => {
                    if unverified_context {
                        edges.unverified.insert(*function);
                    } else {
                        edges.direct.insert(*function);
                    }
                }
                VerificationCallee::Trait {
                    trait_id, method, ..
                } => {
                    if let Some(impls) = trait_impls.get(&(*trait_id, *method)) {
                        for &impl_fn in impls {
                            edges.unverified.insert(impl_fn);
                        }
                    }
                }
                VerificationCallee::Known { function: None, .. }
                | VerificationCallee::RefinementProject
                | VerificationCallee::Opaque { .. } => {}
            }
        }
        VerificationExpressionKind::Let { value, body, .. } => {
            collect_expression_edges(
                value,
                unverified_context,
                program,
                trait_impls,
                visited_consts,
                edges,
            );
            collect_expression_edges(
                body,
                unverified_context,
                program,
                trait_impls,
                visited_consts,
                edges,
            );
        }
        VerificationExpressionKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            collect_expression_edges(
                condition,
                unverified_context,
                program,
                trait_impls,
                visited_consts,
                edges,
            );
            collect_expression_edges(
                then_branch,
                unverified_context,
                program,
                trait_impls,
                visited_consts,
                edges,
            );
            collect_expression_edges(
                else_branch,
                unverified_context,
                program,
                trait_impls,
                visited_consts,
                edges,
            );
        }
        VerificationExpressionKind::Match { scrutinee, arms } => {
            collect_expression_edges(
                scrutinee,
                unverified_context,
                program,
                trait_impls,
                visited_consts,
                edges,
            );
            for arm in arms {
                if let Some(guard) = &arm.guard {
                    collect_expression_edges(
                        guard,
                        unverified_context,
                        program,
                        trait_impls,
                        visited_consts,
                        edges,
                    );
                }
                collect_expression_edges(
                    &arm.body,
                    unverified_context,
                    program,
                    trait_impls,
                    visited_consts,
                    edges,
                );
            }
        }
        VerificationExpressionKind::And { left, right }
        | VerificationExpressionKind::Or { left, right } => {
            collect_expression_edges(
                left,
                unverified_context,
                program,
                trait_impls,
                visited_consts,
                edges,
            );
            collect_expression_edges(
                right,
                unverified_context,
                program,
                trait_impls,
                visited_consts,
                edges,
            );
        }
        VerificationExpressionKind::Try { base, .. }
        | VerificationExpressionKind::Unary { operand: base, .. }
        | VerificationExpressionKind::Field { base, .. }
        | VerificationExpressionKind::TupleIndex { base, .. }
        | VerificationExpressionKind::Old(base) => {
            collect_expression_edges(
                base,
                unverified_context,
                program,
                trait_impls,
                visited_consts,
                edges,
            );
        }
        VerificationExpressionKind::Struct {
            fields: arguments, ..
        } => {
            // Include struct invariants/transitions (and generic type args) of
            // anonymous intermediate constructions.
            collect_type_contract_edges(&expr.type_, program, trait_impls, edges);
            for arg in arguments {
                collect_expression_edges(
                    arg,
                    unverified_context,
                    program,
                    trait_impls,
                    visited_consts,
                    edges,
                );
            }
        }
        VerificationExpressionKind::Primitive { arguments, .. }
        | VerificationExpressionKind::Enum {
            fields: arguments, ..
        }
        | VerificationExpressionKind::Tuple(arguments)
        | VerificationExpressionKind::Array {
            elements: arguments,
            ..
        } => {
            for arg in arguments {
                collect_expression_edges(
                    arg,
                    unverified_context,
                    program,
                    trait_impls,
                    visited_consts,
                    edges,
                );
            }
        }
        VerificationExpressionKind::Index { base, index, .. } => {
            collect_expression_edges(
                base,
                unverified_context,
                program,
                trait_impls,
                visited_consts,
                edges,
            );
            collect_expression_edges(
                index,
                unverified_context,
                program,
                trait_impls,
                visited_consts,
                edges,
            );
        }
        VerificationExpressionKind::Forall {
            condition, body, ..
        } => {
            if let Some(cond) = condition {
                collect_expression_edges(cond, true, program, trait_impls, visited_consts, edges);
            }
            collect_expression_edges(body, true, program, trait_impls, visited_consts, edges);
        }
    }
}

fn scc_has_valid_measure(
    scc: &[FnId],
    scc_set: &HashSet<FnId>,
    program: &VerificationProgram,
    graph: &BTreeMap<FnId, CallEdges>,
) -> bool {
    // Any unverified edge within the SCC (via contracts, FnRef, Lambda, Trait) cannot
    // be checked for measure decrease and makes the SCC unmeasured.
    for &fid in scc {
        match graph.get(&fid) {
            Some(edges) => {
                if edges.unverified.iter().any(|t| scc_set.contains(t)) {
                    return false;
                }
            }
            None => {}
        }
    }
    // Every member must declare a `recurses` clause (with `terminates` when increasing)
    // or, for a single self-recursive function, strictly descend on a matched variant subterm.
    // Fail closed on multi-function cyclic SCCs (mutual recursion measure decrease
    // across distinct functions is not verified in the built-in verifier).
    if scc.len() == 1 {
        match program.functions.get(&scc[0]) {
            Some(func) => {
                if has_valid_explicit_measure(func) || is_structurally_recursive_on_variant(func) {
                    return true;
                }
            }
            None => {}
        }
        return false;
    }
    false
}

fn has_valid_explicit_measure(func: &VerificationFunction) -> bool {
    match &func.recurses {
        Some(rec) => match rec.direction {
            RecurseDir::Decreases => true,
            // `Increases` requires an explicit upper bound checked at termination;
            // fail closed unless `Decreases` is used.
            RecurseDir::Increases => false,
        },
        None => false,
    }
}

fn function_needs_termination_proof(
    func: &VerificationFunction,
    program: &VerificationProgram,
) -> bool {
    match (
        !func.ensures.is_empty(),
        !func.on_crash.is_empty(),
        func.recurses.is_some(),
        func.terminates.is_some(),
    ) {
        (true, _, _, _) | (_, true, _, _) | (_, _, true, _) | (_, _, _, true) => return true,
        (false, false, false, false) => {}
    }
    match type_has_transitions(&func.return_type, program) {
        true => true,
        false => func
            .locals
            .iter()
            .any(|l| type_has_transitions(&l.type_, program)),
    }
}

fn type_has_transitions(ty: &VerificationType, program: &VerificationProgram) -> bool {
    let mut visited = HashSet::new();
    type_has_transitions_inner(ty, program, &mut visited)
}

fn type_has_transitions_inner(
    ty: &VerificationType,
    program: &VerificationProgram,
    visited: &mut HashSet<TyConId>,
) -> bool {
    match ty {
        VerificationType::Constructed {
            constructor,
            type_arguments,
        } => {
            match program
                .structs
                .get(constructor)
                .is_some_and(|s| !s.transitions.is_empty())
            {
                true => true,
                false => {
                    match type_arguments
                        .iter()
                        .any(|a| type_has_transitions_inner(a, program, visited))
                    {
                        true => return true,
                        false => {}
                    }
                    match visited.insert(*constructor) {
                        false => false,
                        true => {
                            let found = match program.structs.get(constructor) {
                                Some(st) => st
                                    .field_types
                                    .iter()
                                    .any(|f| type_has_transitions_inner(f, program, visited)),
                                None => match program.enum_payload_types.get(constructor) {
                                    Some(payloads) => payloads
                                        .iter()
                                        .any(|p| type_has_transitions_inner(p, program, visited)),
                                    None => false,
                                },
                            };
                            visited.remove(constructor);
                            found
                        }
                    }
                }
            }
        }
        VerificationType::Tuple(elements) => elements
            .iter()
            .any(|e| type_has_transitions_inner(e, program, visited)),
        VerificationType::Array(elem) => type_has_transitions_inner(elem, program, visited),
        VerificationType::Function {
            parameters,
            return_type,
        } => match parameters
            .iter()
            .any(|p| type_has_transitions_inner(p, program, visited))
        {
            true => true,
            false => type_has_transitions_inner(return_type, program, visited),
        },
        VerificationType::Context { type_arguments, .. } => type_arguments
            .iter()
            .any(|a| type_has_transitions_inner(a, program, visited)),
        VerificationType::Primitive(_)
        | VerificationType::Parameter(_)
        | VerificationType::Unit
        | VerificationType::SelfType
        | VerificationType::Unknown => false,
    }
}

/// True when a self-recursive function has a parameter `p` that is strictly
/// descended into via enum variant destructuring at every self-call.
fn is_structurally_recursive_on_variant(func: &VerificationFunction) -> bool {
    let body = match &func.body {
        Some(body) => body,
        None => return false,
    };
    for (param_index, &param_var) in func.parameters.iter().enumerate() {
        let mut saw_call = false;
        let subterms = HashSet::new();
        let ok = check_structural_expr(
            body,
            func.id,
            param_index,
            param_var,
            &subterms,
            &mut saw_call,
        );
        match (ok, saw_call) {
            (true, true) => return true,
            _ => {}
        }
    }
    false
}

fn check_structural_expr(
    expr: &VerificationExpression,
    self_fn: FnId,
    param_index: usize,
    param_var: VariableId,
    subterms: &HashSet<VariableId>,
    saw_call: &mut bool,
) -> bool {
    match &expr.kind {
        VerificationExpressionKind::Literal(_)
        | VerificationExpressionKind::Variable(_)
        | VerificationExpressionKind::Constant(_)
        | VerificationExpressionKind::Unsupported { .. } => true,
        VerificationExpressionKind::FunctionReference { function, .. } => *function != self_fn,
        VerificationExpressionKind::Lambda { body, .. } => {
            check_structural_expr(body, self_fn, param_index, param_var, subterms, saw_call)
        }
        VerificationExpressionKind::Call { callee, arguments } => {
            for arg in arguments {
                if !check_structural_expr(arg, self_fn, param_index, param_var, subterms, saw_call)
                {
                    return false;
                }
            }
            if let VerificationCallee::Direct { function, .. } = callee {
                if *function == self_fn {
                    *saw_call = true;
                    return arguments.get(param_index).is_some_and(|arg| {
                        matches!(
                            arg.kind,
                            VerificationExpressionKind::Variable(v) if subterms.contains(&v)
                        )
                    });
                }
            }
            true
        }
        VerificationExpressionKind::Match { scrutinee, arms } => {
            if !check_structural_expr(
                scrutinee,
                self_fn,
                param_index,
                param_var,
                subterms,
                saw_call,
            ) {
                return false;
            }
            let matching_param = match scrutinee.kind {
                VerificationExpressionKind::Variable(v) => match v == param_var {
                    true => true,
                    false => subterms.contains(&v),
                },
                VerificationExpressionKind::Literal(_)
                | VerificationExpressionKind::Constant(_)
                | VerificationExpressionKind::Let { .. }
                | VerificationExpressionKind::If { .. }
                | VerificationExpressionKind::Match { .. }
                | VerificationExpressionKind::And { .. }
                | VerificationExpressionKind::Or { .. }
                | VerificationExpressionKind::Try { .. }
                | VerificationExpressionKind::Unary { .. }
                | VerificationExpressionKind::Primitive { .. }
                | VerificationExpressionKind::Struct { .. }
                | VerificationExpressionKind::Field { .. }
                | VerificationExpressionKind::Enum { .. }
                | VerificationExpressionKind::Tuple(_)
                | VerificationExpressionKind::TupleIndex { .. }
                | VerificationExpressionKind::Array { .. }
                | VerificationExpressionKind::Index { .. }
                | VerificationExpressionKind::Call { .. }
                | VerificationExpressionKind::FunctionReference { .. }
                | VerificationExpressionKind::Lambda { .. }
                | VerificationExpressionKind::Forall { .. }
                | VerificationExpressionKind::Old(_)
                | VerificationExpressionKind::Unsupported { .. } => false,
            };
            for arm in arms {
                let mut arm_subterms = subterms.clone();
                if matching_param {
                    collect_variant_subterm_binds(&arm.pattern, &mut arm_subterms);
                }
                match &arm.guard {
                    Some(guard) => match check_structural_expr(
                        guard,
                        self_fn,
                        param_index,
                        param_var,
                        &arm_subterms,
                        saw_call,
                    ) {
                        true => {}
                        false => return false,
                    },
                    None => {}
                }
                if !check_structural_expr(
                    &arm.body,
                    self_fn,
                    param_index,
                    param_var,
                    &arm_subterms,
                    saw_call,
                ) {
                    return false;
                }
            }
            true
        }
        VerificationExpressionKind::Let { value, body, .. } => {
            match check_structural_expr(value, self_fn, param_index, param_var, subterms, saw_call)
            {
                true => {
                    check_structural_expr(body, self_fn, param_index, param_var, subterms, saw_call)
                }
                false => false,
            }
        }
        VerificationExpressionKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            match check_structural_expr(
                condition,
                self_fn,
                param_index,
                param_var,
                subterms,
                saw_call,
            ) {
                false => false,
                true => match check_structural_expr(
                    then_branch,
                    self_fn,
                    param_index,
                    param_var,
                    subterms,
                    saw_call,
                ) {
                    false => false,
                    true => check_structural_expr(
                        else_branch,
                        self_fn,
                        param_index,
                        param_var,
                        subterms,
                        saw_call,
                    ),
                },
            }
        }
        VerificationExpressionKind::And { left, right }
        | VerificationExpressionKind::Or { left, right } => {
            match check_structural_expr(left, self_fn, param_index, param_var, subterms, saw_call) {
                true => check_structural_expr(
                    right,
                    self_fn,
                    param_index,
                    param_var,
                    subterms,
                    saw_call,
                ),
                false => false,
            }
        }
        VerificationExpressionKind::Try { base, .. }
        | VerificationExpressionKind::Unary { operand: base, .. }
        | VerificationExpressionKind::Field { base, .. }
        | VerificationExpressionKind::TupleIndex { base, .. }
        | VerificationExpressionKind::Old(base) => {
            check_structural_expr(base, self_fn, param_index, param_var, subterms, saw_call)
        }
        VerificationExpressionKind::Primitive { arguments, .. }
        | VerificationExpressionKind::Struct {
            fields: arguments, ..
        }
        | VerificationExpressionKind::Enum {
            fields: arguments, ..
        }
        | VerificationExpressionKind::Tuple(arguments)
        | VerificationExpressionKind::Array {
            elements: arguments,
            ..
        } => arguments
            .iter()
            .all(|a| check_structural_expr(a, self_fn, param_index, param_var, subterms, saw_call)),
        VerificationExpressionKind::Index { base, index, .. } => {
            match check_structural_expr(base, self_fn, param_index, param_var, subterms, saw_call) {
                true => check_structural_expr(
                    index,
                    self_fn,
                    param_index,
                    param_var,
                    subterms,
                    saw_call,
                ),
                false => false,
            }
        }
        VerificationExpressionKind::Forall {
            condition, body, ..
        } => {
            let cond_ok = match condition {
                Some(c) => {
                    check_structural_expr(c, self_fn, param_index, param_var, subterms, saw_call)
                }
                None => true,
            };
            match cond_ok {
                true => {
                    check_structural_expr(body, self_fn, param_index, param_var, subterms, saw_call)
                }
                false => false,
            }
        }
    }
}

fn collect_variant_subterm_binds(pattern: &VerificationPattern, out: &mut HashSet<VariableId>) {
    match &pattern.kind {
        VerificationPatternKind::Variant { fields, .. } => {
            for field in fields {
                collect_all_pattern_binds(&field.pattern, out);
            }
        }
        VerificationPatternKind::Bind {
            subpattern: Some(sub),
            ..
        } => collect_variant_subterm_binds(sub, out),
        VerificationPatternKind::Or(alternatives) => {
            // Only variables bound as strict subterms in *every* alternative are safe.
            match alternatives.split_first() {
                Some((first, rest)) => {
                    let mut common = HashSet::new();
                    collect_variant_subterm_binds(first, &mut common);
                    for alt in rest {
                        let mut alt_set = HashSet::new();
                        collect_variant_subterm_binds(alt, &mut alt_set);
                        common.retain(|v| alt_set.contains(v));
                    }
                    out.extend(common);
                }
                None => {}
            }
        }
        VerificationPatternKind::Wildcard
        | VerificationPatternKind::Bind {
            subpattern: None, ..
        }
        | VerificationPatternKind::Literal(_)
        | VerificationPatternKind::Tuple(_)
        | VerificationPatternKind::Struct { .. }
        | VerificationPatternKind::Array { .. }
        | VerificationPatternKind::Unsupported { .. } => {}
    }
}

fn collect_all_pattern_binds(pattern: &VerificationPattern, out: &mut HashSet<VariableId>) {
    match &pattern.kind {
        VerificationPatternKind::Bind {
            variable,
            subpattern,
        } => {
            out.insert(*variable);
            match subpattern {
                Some(sub) => collect_all_pattern_binds(sub, out),
                None => {}
            }
        }
        VerificationPatternKind::Tuple(elements) => {
            for e in elements {
                collect_all_pattern_binds(e, out);
            }
        }
        VerificationPatternKind::Struct { fields, .. }
        | VerificationPatternKind::Variant { fields, .. } => {
            for f in fields {
                collect_all_pattern_binds(&f.pattern, out);
            }
        }
        VerificationPatternKind::Array { elements, rest, .. } => {
            for e in elements {
                collect_all_pattern_binds(e, out);
            }
            match rest {
                crate::ir::VerificationArrayRest::Bound(v) => {
                    out.insert(*v);
                }
                crate::ir::VerificationArrayRest::None
                | crate::ir::VerificationArrayRest::Ignored => {}
            }
        }
        VerificationPatternKind::Or(alternatives) => match alternatives.split_first() {
            Some((first, rest)) => {
                let mut common = HashSet::new();
                collect_all_pattern_binds(first, &mut common);
                for alt in rest {
                    let mut alt_set = HashSet::new();
                    collect_all_pattern_binds(alt, &mut alt_set);
                    common.retain(|v| alt_set.contains(v));
                }
                out.extend(common);
            }
            None => {}
        },
        VerificationPatternKind::Wildcard
        | VerificationPatternKind::Literal(_)
        | VerificationPatternKind::Unsupported { .. } => {}
    }
}

fn tarjan_sccs(graph: &BTreeMap<FnId, CallEdges>) -> Vec<Vec<FnId>> {
    struct State<'a> {
        graph: &'a BTreeMap<FnId, CallEdges>,
        next_index: usize,
        index: HashMap<FnId, usize>,
        lowlink: HashMap<FnId, usize>,
        on_stack: HashSet<FnId>,
        stack: Vec<FnId>,
        sccs: Vec<Vec<FnId>>,
    }

    fn strong_connect(v: FnId, s: &mut State<'_>) {
        let v_idx = s.next_index;
        s.next_index = s.next_index.saturating_add(1);
        s.index.insert(v, v_idx);
        s.lowlink.insert(v, v_idx);
        s.stack.push(v);
        s.on_stack.insert(v);

        match s.graph.get(&v) {
            Some(edges) => {
                for w in edges.all_targets() {
                    if !s.graph.contains_key(&w) {
                        continue;
                    }
                    if !s.index.contains_key(&w) {
                        strong_connect(w, s);
                        let w_low = s.lowlink[&w];
                        let v_low = s.lowlink[&v];
                        match w_low < v_low {
                            true => {
                                s.lowlink.insert(v, w_low);
                            }
                            false => {}
                        }
                    } else if s.on_stack.contains(&w) {
                        let w_idx = s.index[&w];
                        let v_low = s.lowlink[&v];
                        if w_idx < v_low {
                            s.lowlink.insert(v, w_idx);
                        }
                    }
                }
            }
            None => {}
        }

        if s.lowlink[&v] == s.index[&v] {
            let mut scc = Vec::new();
            loop {
                match s.stack.pop() {
                    Some(w) => {
                        s.on_stack.remove(&w);
                        scc.push(w);
                        if w == v {
                            break;
                        }
                    }
                    None => break,
                }
            }
            s.sccs.push(scc);
        }
    }

    let mut state = State {
        graph,
        next_index: 0,
        index: HashMap::new(),
        lowlink: HashMap::new(),
        on_stack: HashSet::new(),
        stack: Vec::new(),
        sccs: Vec::new(),
    };

    for &node in graph.keys() {
        if !state.index.contains_key(&node) {
            strong_connect(node, &mut state);
        }
    }
    state.sccs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lower::lower_program;

    #[test]
    fn unmeasured_recursion_on_transition_struct_is_tracked_and_rejected() {
        let checked = crate::lower::tests::check_source_for_tests(
            "struct Contra {
                x: Int,
                transition (false),
            }
            fn loop_contra(c: Contra): Contra {
                loop_contra(c)
            }",
        );
        let program = lower_program(&checked);
        let analysis = CycleAnalysis::analyze(&program, &checked);
        let loop_fn = program
            .functions
            .values()
            .find(|f| f.name == "loop_contra")
            .expect("loop_contra");
        assert!(analysis.is_in_cycle(loop_fn.id));
        assert!(analysis.is_unmeasured(loop_fn.id));
        assert!(!analysis.can_assume_callee_contracts(loop_fn.id, loop_fn.id));
        assert!(
            analysis.errors.iter().any(|e| e.function == loop_fn.id),
            "expected termination error on unmeasured transition recursion"
        );
    }

    #[test]
    fn measured_recursion_is_not_flagged_as_unmeasured() {
        let checked = crate::lower::tests::check_source_for_tests(
            "fn countdown(n: Int): Int
                requires (n >= 0)
                recurses (n decreases)
                terminates (n == 0)
                ensures (return == 0)
            {
                if (n == 0) { 0 } else { countdown(n - 1) }
            }",
        );
        let program = lower_program(&checked);
        let analysis = CycleAnalysis::analyze(&program, &checked);
        let f = program
            .functions
            .values()
            .find(|f| f.name == "countdown")
            .expect("countdown");
        assert!(analysis.is_in_cycle(f.id));
        assert!(!analysis.is_unmeasured(f.id));
        assert!(analysis.errors.is_empty());
    }

    #[test]
    fn unmeasured_plain_recursion_still_tracked_deny_by_default() {
        let checked = crate::lower::tests::check_source_for_tests(
            "fn spin(n: Int): Int {
                spin(n)
            }",
        );
        let program = lower_program(&checked);
        let analysis = CycleAnalysis::analyze(&program, &checked);
        let f = program
            .functions
            .values()
            .find(|f| f.name == "spin")
            .expect("spin");
        // Tracked deny-by-default even with zero contracts, but no diagnostic emitted.
        assert!(analysis.is_in_cycle(f.id));
        assert!(analysis.is_unmeasured(f.id));
        assert!(analysis.may_not_terminate(f.id));
        assert!(analysis.errors.is_empty());
    }
}
