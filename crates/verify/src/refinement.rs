//! Refinement verification over [`VerificationRefinement`].
//!
//! Checks all five refinement obligation shapes (`InitMapsTo`, `InitEnsures`,
//! `StepMapsTo`, `StepEnsures`, `Internal` with optional `decreases`) over the
//! typed [`VerificationProgram`] IR, with sound algebraic list-sequence
//! normalization for queue/container refinements.

use std::collections::{HashMap, HashSet};

use buri_diagnostics::diagnostics::{Diagnostic, Diagnostics, FileId, Span};
use buri_semantics::compiler::semantics::types::{FieldId, FnId, Prim, TyConId};

use crate::cert::{Fact, Term};
use crate::cycles::CycleAnalysis;
use crate::domain::State;
use crate::ir::{
    KnownOperation, ListOperation, VariableId, VerificationCallee, VerificationExpression,
    VerificationExpressionKind, VerificationLiteral, VerificationPattern, VerificationPatternKind,
    VerificationPrimitiveOperator, VerificationProgram, VerificationRefinement,
    VerificationRefinementObligation, VerificationRefinementObligationKind,
    VerificationRefinementProject, VerificationType, VerificationUnaryOperator,
};
use crate::report::{Executability, ObligationRecord, ObligationStatus};

/// Maximum call inlining depth during refinement proof evaluation.
const MAX_INLINE_DEPTH: usize = 6;
/// Maximum paths explored per refinement obligation before failing closed.
const MAX_REFINEMENT_PATHS: usize = 32;

const REF_SYMBOL_FIELD_BASE: u32 = 0x2000_0000;
const REF_SYMBOL_TUPLE_BASE: u32 = 0x1000_0000;
const REF_SYMBOL_LEN: u32 = 1;

fn field_sym(con: TyConId, field: FieldId) -> u32 {
    REF_SYMBOL_FIELD_BASE
        .saturating_add((con.index() as u32).wrapping_mul(1024))
        .saturating_add(field.index() as u32)
}

fn tuple_sym(idx: usize) -> u32 {
    REF_SYMBOL_TUPLE_BASE.saturating_add(idx as u32)
}

/// Symbolic value during refinement evaluation: either a scalar/struct solver
/// `Term`, a tuple of values, or an algebraic list sequence.
#[derive(Clone, Debug)]
enum RefValue {
    Scalar(Term),
    Tuple(Vec<RefValue>),
    Sequence(Vec<SeqAtom>),
}

#[derive(Clone, Debug)]
enum SeqAtom {
    Element(Term),
    Slice(Term),
    Reversed(Vec<SeqAtom>),
}

impl RefValue {
    fn as_scalar(&self) -> Option<&Term> {
        match self {
            RefValue::Scalar(t) => Some(t),
            RefValue::Tuple(_) | RefValue::Sequence(_) => None,
        }
    }
}

/// Verify all `refinement` declarations in `program` belonging to `files` (or all if `files` is `None`).
pub fn verify_refinements(
    program: &VerificationProgram,
    cycles: &CycleAnalysis,
    files: Option<&[FileId]>,
    diagnostics: &mut Diagnostics,
) -> Vec<ObligationRecord> {
    let mut records = Vec::new();
    for refinement in &program.refinements {
        if let Some(fs) = files {
            if !fs.contains(&refinement.span.file) {
                continue;
            }
        }
        let mut checker = RefinementChecker {
            program,
            cycles,
            refinement,
            next_sym: 1,
            records: Vec::new(),
        };
        checker.verify_all(diagnostics);
        records.extend(checker.records);
    }
    records
}

#[derive(Clone)]
struct RefState {
    solver: State,
    env: HashMap<VariableId, RefValue>,
}

struct RefinementChecker<'a> {
    program: &'a VerificationProgram,
    cycles: &'a CycleAnalysis,
    refinement: &'a VerificationRefinement,
    next_sym: u32,
    records: Vec<ObligationRecord>,
}

impl<'a> RefinementChecker<'a> {
    fn fresh(&mut self) -> Term {
        let id = self.next_sym;
        self.next_sym = self.next_sym.saturating_add(1);
        Term::Var(id)
    }

    fn verify_all(&mut self, diagnostics: &mut Diagnostics) {
        for obligation in &self.refinement.obligations {
            self.verify_obligation(obligation, diagnostics);
        }
    }

    fn verify_obligation(
        &mut self,
        obligation: &VerificationRefinementObligation,
        diagnostics: &mut Diagnostics,
    ) {
        let mut state = RefState {
            solver: State::new(),
            env: HashMap::new(),
        };

        for &param_var in &obligation.parameters {
            let local_ty = obligation
                .locals
                .iter()
                .find(|l| l.id == param_var)
                .map(|l| &l.type_);
            let val = self.fresh_value_for_type(local_ty, &mut state.solver);
            state.env.insert(param_var, val);
        }

        // Assume `requires` clauses for this refinement obligation.
        for req in &obligation.requires {
            let _ = self.assume_bool(&mut state, &req.expression, true);
        }

        if state.solver.is_contradictory() {
            self.record_pass(&obligation.name, obligation.span);
            return;
        }

        let label = format!(
            "refinement `{}` obligation `{}`",
            self.refinement.name, obligation.name
        );

        match &obligation.kind {
            VerificationRefinementObligationKind::InitMapsTo {
                concrete,
                abstract_,
            }
            | VerificationRefinementObligationKind::StepMapsTo {
                concrete,
                abstract_,
            } => {
                let Some(project) = &self.refinement.project else {
                    self.record_fail(
                        diagnostics,
                        obligation.span,
                        &format!("{label}: missing `project` clause"),
                    );
                    return;
                };
                let (c_paths, c_trunc) = self.eval_expr(concrete, state, &HashSet::new(), 0);
                if c_trunc {
                    self.record_fail(
                        diagnostics,
                        obligation.span,
                        &format!("{label}: path limit exceeded"),
                    );
                    return;
                }
                let mut all_ok = true;
                for (st_after_c, c_val) in c_paths {
                    let (a_paths, a_trunc) =
                        self.eval_expr(abstract_, st_after_c, &HashSet::new(), 0);
                    if a_trunc {
                        all_ok = false;
                        break;
                    }
                    for (st_after_a, a_val) in a_paths {
                        let (proj_paths, p_trunc) =
                            self.project_result(project, &c_val, &a_val, st_after_a);
                        if p_trunc || proj_paths.is_empty() {
                            all_ok = false;
                            break;
                        }
                        for (st_final, projected_val) in proj_paths {
                            if !self.values_equal(&st_final.solver, &projected_val, &a_val) {
                                all_ok = false;
                                break;
                            }
                        }
                        if !all_ok {
                            break;
                        }
                    }
                    if !all_ok {
                        break;
                    }
                }
                if all_ok {
                    self.record_pass(&label, obligation.span);
                } else {
                    self.record_fail(diagnostics, obligation.span, &label);
                }
            }
            VerificationRefinementObligationKind::InitEnsures { predicate }
            | VerificationRefinementObligationKind::StepEnsures { predicate } => {
                if self.prove_bool(&state, predicate) {
                    self.record_pass(&label, obligation.span);
                } else {
                    self.record_fail(diagnostics, obligation.span, &label);
                }
            }
            VerificationRefinementObligationKind::Internal {
                state_parameter_index,
                concrete,
                decreases,
            } => {
                let Some(project) = &self.refinement.project else {
                    self.record_fail(
                        diagnostics,
                        obligation.span,
                        &format!("{label}: missing `project` clause"),
                    );
                    return;
                };
                let Some(&state_param_var) = obligation.parameters.get(*state_parameter_index)
                else {
                    self.record_fail(
                        diagnostics,
                        obligation.span,
                        &format!("{label}: invalid state parameter index"),
                    );
                    return;
                };
                let Some(before_state_val) = state.env.get(&state_param_var).cloned() else {
                    self.record_fail(diagnostics, obligation.span, &label);
                    return;
                };
                let (before_proj_paths, bp_trunc) =
                    self.apply_project(project, &before_state_val, state);
                if bp_trunc || before_proj_paths.is_empty() {
                    self.record_fail(diagnostics, obligation.span, &label);
                    return;
                }
                let mut all_ok = true;
                for (st_before, before_proj) in before_proj_paths {
                    let before_measure = decreases.as_ref().and_then(|dec| {
                        let (m_paths, m_trunc) =
                            self.eval_expr(&dec.expression, st_before.clone(), &HashSet::new(), 0);
                        if m_trunc || m_paths.len() != 1 {
                            return None;
                        }
                        m_paths[0].1.as_scalar().cloned()
                    });
                    let (c_paths, c_trunc) =
                        self.eval_expr(concrete, st_before, &HashSet::new(), 0);
                    if c_trunc || c_paths.is_empty() {
                        all_ok = false;
                        break;
                    }
                    for (st_after_c, c_val) in c_paths {
                        let (after_proj_paths, ap_trunc) =
                            self.apply_project(project, &c_val, st_after_c);
                        if ap_trunc || after_proj_paths.is_empty() {
                            all_ok = false;
                            break;
                        }
                        for (st_final, after_proj) in after_proj_paths {
                            if !self.values_equal(&st_final.solver, &after_proj, &before_proj) {
                                all_ok = false;
                                break;
                            }
                            if let Some(dec) = decreases {
                                let Some(m_before) = &before_measure else {
                                    all_ok = false;
                                    break;
                                };
                                let mut after_measure_st = st_final.clone();
                                after_measure_st.env.insert(state_param_var, c_val.clone());
                                let (m_after_paths, m_trunc) = self.eval_expr(
                                    &dec.expression,
                                    after_measure_st,
                                    &HashSet::new(),
                                    0,
                                );
                                if m_trunc || m_after_paths.is_empty() {
                                    all_ok = false;
                                    break;
                                }
                                for (m_st, m_after_val) in m_after_paths {
                                    let Some(m_after) = m_after_val.as_scalar() else {
                                        all_ok = false;
                                        break;
                                    };
                                    let ok = m_st
                                        .solver
                                        .prove(&Fact::Le(Term::Const(0), m_after.clone()))
                                        .is_some()
                                        && m_st
                                            .solver
                                            .prove(&Fact::Lt(m_after.clone(), m_before.clone()))
                                            .is_some();
                                    if !ok {
                                        all_ok = false;
                                        break;
                                    }
                                }
                            }
                            if !all_ok {
                                break;
                            }
                        }
                        if !all_ok {
                            break;
                        }
                    }
                    if !all_ok {
                        break;
                    }
                }
                if all_ok {
                    self.record_pass(&label, obligation.span);
                } else {
                    self.record_fail(diagnostics, obligation.span, &label);
                }
            }
        }
    }

    fn fresh_value_for_type(
        &mut self,
        ty: Option<&VerificationType>,
        solver: &mut State,
    ) -> RefValue {
        match ty {
            Some(VerificationType::Array(_)) => {
                let sym = self.fresh();
                let len = Term::App(REF_SYMBOL_LEN, vec![sym.clone()]);
                solver.assume(Fact::Le(Term::Const(0), len));
                RefValue::Sequence(vec![SeqAtom::Slice(sym)])
            }
            Some(VerificationType::Tuple(elems)) => RefValue::Tuple(
                elems
                    .iter()
                    .map(|e| self.fresh_value_for_type(Some(e), solver))
                    .collect(),
            ),
            Some(VerificationType::Constructed { constructor, .. }) => {
                let t = self.fresh();
                if let Some(st_info) = self.program.structs.get(constructor) {
                    if let Some(self_var) = st_info.self_variable {
                        let mut st = RefState {
                            solver: solver.clone(),
                            env: HashMap::new(),
                        };
                        st.env.insert(self_var, RefValue::Scalar(t.clone()));
                        for inv in &st_info.invariants {
                            let _ = self.assume_bool(&mut st, &inv.expression, true);
                        }
                        *solver = st.solver;
                    }
                }
                RefValue::Scalar(t)
            }
            Some(VerificationType::Primitive(p)) => {
                let t = self.fresh();
                if let Some((lo, hi)) = crate::verifier::integer_range(*p) {
                    solver.assume(Fact::Le(Term::Const(lo), t.clone()));
                    solver.assume(Fact::Le(t.clone(), Term::Const(hi)));
                }
                RefValue::Scalar(t)
            }
            _ => RefValue::Scalar(self.fresh()),
        }
    }

    /// Project a `concrete` result to match `abstract_` (handles both direct
    /// state projection and `(state, output)` tuple projection).
    fn project_result(
        &mut self,
        project: &VerificationRefinementProject,
        concrete_val: &RefValue,
        abstract_val: &RefValue,
        state: RefState,
    ) -> (Vec<(RefState, RefValue)>, bool) {
        if let (RefValue::Tuple(c_elems), RefValue::Tuple(a_elems)) = (concrete_val, abstract_val) {
            if c_elems.len() == 2 && a_elems.len() == 2 {
                let (first_paths, trunc) = self.apply_project(project, &c_elems[0], state);
                let out = first_paths
                    .into_iter()
                    .map(|(st, p0)| (st, RefValue::Tuple(vec![p0, c_elems[1].clone()])))
                    .collect();
                return (out, trunc);
            }
        }
        self.apply_project(project, concrete_val, state)
    }

    fn apply_project(
        &mut self,
        project: &VerificationRefinementProject,
        state_val: &RefValue,
        mut state: RefState,
    ) -> (Vec<(RefState, RefValue)>, bool) {
        let saved_env = state.env.clone();
        let mut proj_env = HashMap::new();
        for (idx, &pvar) in project.parameters.iter().enumerate() {
            if idx == project.state_parameter_index {
                proj_env.insert(pvar, state_val.clone());
            } else {
                proj_env.insert(pvar, RefValue::Scalar(self.fresh()));
            }
        }
        state.env = proj_env;
        let (paths, trunc) = self.eval_expr(&project.body, state, &HashSet::new(), 0);
        let restored = paths
            .into_iter()
            .map(|(mut st, val)| {
                st.env = saved_env.clone();
                (st, val)
            })
            .collect();
        (restored, trunc)
    }

    fn eval_expr(
        &mut self,
        expr: &VerificationExpression,
        mut state: RefState,
        inlining: &HashSet<FnId>,
        depth: usize,
    ) -> (Vec<(RefState, RefValue)>, bool) {
        match &expr.kind {
            VerificationExpressionKind::Literal(lit) => {
                let term = match lit {
                    VerificationLiteral::Integer {
                        magnitude,
                        negative,
                        ..
                    } => {
                        if *negative {
                            if *magnitude == (i128::MAX as u128).saturating_add(1) {
                                Term::Const(i128::MIN)
                            } else if let Ok(v) = i128::try_from(*magnitude) {
                                Term::Const(-v)
                            } else {
                                self.fresh()
                            }
                        } else if let Ok(v) = i128::try_from(*magnitude) {
                            Term::Const(v)
                        } else {
                            self.fresh()
                        }
                    }
                    VerificationLiteral::Boolean(true) => {
                        let t = self.fresh();
                        state.solver.assume(Fact::BoolTrue(t.clone()));
                        t
                    }
                    VerificationLiteral::Boolean(false) => {
                        let t = self.fresh();
                        state.solver.assume(Fact::BoolFalse(t.clone()));
                        t
                    }
                    VerificationLiteral::Character(c) => Term::Const(*c as i128),
                    VerificationLiteral::Unit => Term::Const(0),
                    VerificationLiteral::Float(_) | VerificationLiteral::String(_) => self.fresh(),
                };
                (vec![(state, RefValue::Scalar(term))], false)
            }
            VerificationExpressionKind::Variable(var) => {
                let val = state.env.get(var).cloned().unwrap_or_else(|| {
                    self.fresh_value_for_type(Some(&expr.type_), &mut state.solver)
                });
                (vec![(state, val)], false)
            }
            VerificationExpressionKind::Let {
                pattern,
                value,
                body,
            } => {
                let (v_paths, mut trunc) = self.eval_expr(value, state, inlining, depth);
                let mut out = Vec::new();
                for (mut st, val) in v_paths {
                    self.bind_pattern(&mut st, pattern, &val);
                    let (b_paths, b_trunc) = self.eval_expr(body, st, inlining, depth);
                    trunc |= b_trunc;
                    for p in b_paths {
                        if out.len() < MAX_REFINEMENT_PATHS {
                            out.push(p);
                        } else {
                            trunc = true;
                        }
                    }
                }
                (out, trunc)
            }
            VerificationExpressionKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let mut out = Vec::new();
                let mut trunc = false;

                let mut then_st = state.clone();
                let _ = self.assume_bool(&mut then_st, condition, true);
                if !then_st.solver.is_contradictory() {
                    let (t_paths, t_trunc) = self.eval_expr(then_branch, then_st, inlining, depth);
                    trunc |= t_trunc;
                    out.extend(t_paths);
                }

                let mut else_st = state;
                let _ = self.assume_bool(&mut else_st, condition, false);
                if !else_st.solver.is_contradictory() {
                    let (e_paths, e_trunc) = self.eval_expr(else_branch, else_st, inlining, depth);
                    trunc |= e_trunc;
                    for p in e_paths {
                        if out.len() < MAX_REFINEMENT_PATHS {
                            out.push(p);
                        } else {
                            trunc = true;
                        }
                    }
                }
                (out, trunc)
            }
            VerificationExpressionKind::Struct {
                constructor,
                fields,
                ..
            } => {
                let (arg_paths, trunc) = self.eval_expr_list(fields, state, inlining, depth);
                let mut out = Vec::new();
                for (mut st, vals) in arg_paths {
                    let s_term = self.fresh();
                    for (idx, val) in vals.into_iter().enumerate() {
                        let proj = Term::App(
                            field_sym(*constructor, FieldId::declared(idx)),
                            vec![s_term.clone()],
                        );
                        if let Some(t) = val.as_scalar() {
                            st.solver.assume(Fact::Eq(proj, t.clone()));
                        } else if let RefValue::Sequence(atoms) = &val {
                            let norm = normalize_sequence(atoms);
                            if norm.is_empty() {
                                st.solver.assume(Fact::Eq(
                                    Term::App(REF_SYMBOL_LEN, vec![proj]),
                                    Term::Const(0),
                                ));
                            }
                        }
                    }
                    out.push((st, RefValue::Scalar(s_term)));
                }
                (out, trunc)
            }
            VerificationExpressionKind::Field { base, field_index } => {
                let (b_paths, trunc) = self.eval_expr(base, state, inlining, depth);
                let mut out = Vec::new();
                for (mut st, b_val) in b_paths {
                    let res = if let (VerificationType::Constructed { constructor, .. }, Some(bt)) =
                        (&base.type_, b_val.as_scalar())
                    {
                        let proj =
                            Term::App(field_sym(*constructor, *field_index), vec![bt.clone()]);
                        if matches!(expr.type_, VerificationType::Array(_)) {
                            let len = Term::App(REF_SYMBOL_LEN, vec![proj.clone()]);
                            st.solver.assume(Fact::Le(Term::Const(0), len.clone()));
                            if st.solver.prove(&Fact::Eq(len, Term::Const(0))).is_some() {
                                RefValue::Sequence(Vec::new())
                            } else {
                                RefValue::Sequence(vec![SeqAtom::Slice(proj)])
                            }
                        } else {
                            RefValue::Scalar(proj)
                        }
                    } else {
                        self.fresh_value_for_type(Some(&expr.type_), &mut st.solver)
                    };
                    out.push((st, res));
                }
                (out, trunc)
            }
            VerificationExpressionKind::Tuple(elems) => {
                let (elem_paths, trunc) = self.eval_expr_list(elems, state, inlining, depth);
                let out = elem_paths
                    .into_iter()
                    .map(|(st, vals)| (st, RefValue::Tuple(vals)))
                    .collect();
                (out, trunc)
            }
            VerificationExpressionKind::TupleIndex {
                base,
                element_index,
            } => {
                let (b_paths, trunc) = self.eval_expr(base, state, inlining, depth);
                let mut out = Vec::new();
                for (mut st, b_val) in b_paths {
                    let v = match b_val {
                        RefValue::Tuple(mut elems) if *element_index < elems.len() => {
                            elems.swap_remove(*element_index)
                        }
                        RefValue::Scalar(bt) => {
                            RefValue::Scalar(Term::App(tuple_sym(*element_index), vec![bt]))
                        }
                        RefValue::Tuple(_) | RefValue::Sequence(_) => {
                            self.fresh_value_for_type(Some(&expr.type_), &mut st.solver)
                        }
                    };
                    out.push((st, v));
                }
                (out, trunc)
            }
            VerificationExpressionKind::Array { elements, .. } => {
                let (elem_paths, trunc) = self.eval_expr_list(elements, state, inlining, depth);
                let out = elem_paths
                    .into_iter()
                    .map(|(st, vals)| {
                        let atoms: Vec<SeqAtom> = vals
                            .into_iter()
                            .map(|v| match v {
                                RefValue::Scalar(t) => SeqAtom::Element(t),
                                RefValue::Tuple(_) | RefValue::Sequence(_) => {
                                    SeqAtom::Element(self.fresh())
                                }
                            })
                            .collect();
                        (st, RefValue::Sequence(normalize_sequence(&atoms)))
                    })
                    .collect();
                (out, trunc)
            }
            VerificationExpressionKind::Unary { operator, operand } => {
                let (op_paths, trunc) = self.eval_expr(operand, state, inlining, depth);
                let mut out = Vec::new();
                for (st, val) in op_paths {
                    let res = match (operator, val.as_scalar()) {
                        (VerificationUnaryOperator::Negate, Some(t)) => {
                            RefValue::Scalar(Term::sub(Term::Const(0), t.clone()))
                        }
                        _ => RefValue::Scalar(self.fresh()),
                    };
                    out.push((st, res));
                }
                (out, trunc)
            }
            VerificationExpressionKind::Primitive {
                operator,
                primitive,
                arguments,
            } => {
                let (arg_paths, trunc) = self.eval_expr_list(arguments, state, inlining, depth);
                let mut out = Vec::new();
                for (st, vals) in arg_paths {
                    let res = if vals.len() == 2 && !matches!(primitive, Prim::F32 | Prim::F64) {
                        match (vals[0].as_scalar(), vals[1].as_scalar()) {
                            (Some(l), Some(r)) => match operator {
                                VerificationPrimitiveOperator::Add => {
                                    RefValue::Scalar(Term::add(l.clone(), r.clone()))
                                }
                                VerificationPrimitiveOperator::Subtract => {
                                    RefValue::Scalar(Term::sub(l.clone(), r.clone()))
                                }
                                VerificationPrimitiveOperator::Multiply => {
                                    RefValue::Scalar(Term::mul(l.clone(), r.clone()))
                                }
                                VerificationPrimitiveOperator::Divide => {
                                    RefValue::Scalar(Term::tdiv(l.clone(), r.clone()))
                                }
                                VerificationPrimitiveOperator::Remainder
                                | VerificationPrimitiveOperator::BitwiseAnd
                                | VerificationPrimitiveOperator::BitwiseOr
                                | VerificationPrimitiveOperator::BitwiseXor
                                | VerificationPrimitiveOperator::StructuralEqual
                                | VerificationPrimitiveOperator::StructuralNotEqual
                                | VerificationPrimitiveOperator::FloatEqual
                                | VerificationPrimitiveOperator::FloatNotEqual
                                | VerificationPrimitiveOperator::LessThan
                                | VerificationPrimitiveOperator::LessThanOrEqual
                                | VerificationPrimitiveOperator::GreaterThan
                                | VerificationPrimitiveOperator::GreaterThanOrEqual => {
                                    RefValue::Scalar(self.fresh())
                                }
                            },
                            _ => RefValue::Scalar(self.fresh()),
                        }
                    } else {
                        RefValue::Scalar(self.fresh())
                    };
                    out.push((st, res));
                }
                (out, trunc)
            }
            VerificationExpressionKind::Call { callee, arguments } => {
                let (arg_paths, mut trunc) = self.eval_expr_list(arguments, state, inlining, depth);
                let mut out = Vec::new();
                for (mut st, vals) in arg_paths {
                    match callee {
                        VerificationCallee::Known { operation, .. } => {
                            let val =
                                self.eval_known_op(*operation, &vals, &expr.type_, &mut st.solver);
                            out.push((st, val));
                        }
                        VerificationCallee::Direct { function, .. } => {
                            if depth < MAX_INLINE_DEPTH
                                && !inlining.contains(function)
                                && !self.cycles.is_in_cycle(*function)
                            {
                                if let Some(callee_fn) = self.program.functions.get(function) {
                                    if let Some(body) = &callee_fn.body {
                                        let saved_env = st.env.clone();
                                        let mut next_env = HashMap::new();
                                        for (&pvar, v) in callee_fn.parameters.iter().zip(vals) {
                                            next_env.insert(pvar, v);
                                        }
                                        st.env = next_env;
                                        // Soundness: prove callee's `requires` before inlining!
                                        let reqs_ok = callee_fn
                                            .requires
                                            .iter()
                                            .all(|req| self.prove_bool(&st, &req.expression));
                                        if !reqs_ok {
                                            st.env = saved_env;
                                            trunc = true;
                                            continue;
                                        }
                                        let mut next_inlining = inlining.clone();
                                        next_inlining.insert(*function);
                                        let (c_paths, c_trunc) = self.eval_expr(
                                            body,
                                            st,
                                            &next_inlining,
                                            depth.saturating_add(1),
                                        );
                                        trunc |= c_trunc;
                                        for (mut cst, cval) in c_paths {
                                            cst.env = saved_env.clone();
                                            if out.len() < MAX_REFINEMENT_PATHS {
                                                out.push((cst, cval));
                                            } else {
                                                trunc = true;
                                            }
                                        }
                                        continue;
                                    }
                                }
                            }
                            let fresh =
                                self.fresh_value_for_type(Some(&expr.type_), &mut st.solver);
                            out.push((st, fresh));
                        }
                        VerificationCallee::RefinementProject => {
                            if let (Some(project), Some(arg0)) =
                                (&self.refinement.project, vals.first())
                            {
                                let (p_paths, p_trunc) = self.apply_project(project, arg0, st);
                                trunc |= p_trunc;
                                out.extend(p_paths);
                            } else {
                                let fresh =
                                    self.fresh_value_for_type(Some(&expr.type_), &mut st.solver);
                                out.push((st, fresh));
                            }
                        }
                        VerificationCallee::Trait { .. } | VerificationCallee::Opaque { .. } => {
                            let fresh =
                                self.fresh_value_for_type(Some(&expr.type_), &mut st.solver);
                            out.push((st, fresh));
                        }
                    }
                }
                (out, trunc)
            }
            VerificationExpressionKind::Constant(_)
            | VerificationExpressionKind::Match { .. }
            | VerificationExpressionKind::And { .. }
            | VerificationExpressionKind::Or { .. }
            | VerificationExpressionKind::Try { .. }
            | VerificationExpressionKind::Enum { .. }
            | VerificationExpressionKind::Index { .. }
            | VerificationExpressionKind::FunctionReference { .. }
            | VerificationExpressionKind::Lambda { .. }
            | VerificationExpressionKind::Forall { .. }
            | VerificationExpressionKind::Old(_)
            | VerificationExpressionKind::Unsupported { .. } => {
                let v = self.fresh_value_for_type(Some(&expr.type_), &mut state.solver);
                (vec![(state, v)], false)
            }
        }
    }

    fn eval_expr_list(
        &mut self,
        exprs: &[VerificationExpression],
        state: RefState,
        inlining: &HashSet<FnId>,
        depth: usize,
    ) -> (Vec<(RefState, Vec<RefValue>)>, bool) {
        let mut current = vec![(state, Vec::with_capacity(exprs.len()))];
        let mut trunc = false;
        for e in exprs {
            let mut next = Vec::new();
            for (st, vals) in current {
                let (e_paths, e_trunc) = self.eval_expr(e, st, inlining, depth);
                trunc |= e_trunc;
                for (st2, v) in e_paths {
                    if next.len() < MAX_REFINEMENT_PATHS {
                        let mut nv = vals.clone();
                        nv.push(v);
                        next.push((st2, nv));
                    } else {
                        trunc = true;
                    }
                }
            }
            current = next;
        }
        (current, trunc)
    }

    fn eval_known_op(
        &mut self,
        op: KnownOperation,
        args: &[RefValue],
        result_type: &VerificationType,
        solver: &mut State,
    ) -> RefValue {
        match op {
            KnownOperation::List(ListOperation::Reverse) => {
                if let Some(RefValue::Sequence(atoms)) = args.first() {
                    return RefValue::Sequence(reverse_sequence(atoms));
                }
                self.fresh_value_for_type(Some(result_type), solver)
            }
            KnownOperation::List(ListOperation::PushFront) => {
                if let (Some(RefValue::Sequence(atoms)), Some(elem)) = (args.first(), args.last()) {
                    let elem_t = elem.as_scalar().cloned().unwrap_or_else(|| self.fresh());
                    let mut combined = vec![SeqAtom::Element(elem_t)];
                    combined.extend(atoms.iter().cloned());
                    return RefValue::Sequence(normalize_sequence(&combined));
                }
                self.fresh_value_for_type(Some(result_type), solver)
            }
            KnownOperation::List(ListOperation::Concat) => {
                // `a.concat(ctx, b)` or `concat(a, b)` — find first and last sequence arguments.
                let seqs: Vec<&Vec<SeqAtom>> = args
                    .iter()
                    .filter_map(|v| match v {
                        RefValue::Sequence(s) => Some(s),
                        RefValue::Scalar(_) | RefValue::Tuple(_) => None,
                    })
                    .collect();
                if seqs.len() == 2 {
                    let mut combined = seqs[0].clone();
                    combined.extend(seqs[1].iter().cloned());
                    return RefValue::Sequence(normalize_sequence(&combined));
                }
                self.fresh_value_for_type(Some(result_type), solver)
            }
            KnownOperation::List(ListOperation::Push) => {
                if let (Some(RefValue::Sequence(atoms)), Some(elem)) = (args.first(), args.last()) {
                    let mut combined = atoms.clone();
                    let elem_t = elem.as_scalar().cloned().unwrap_or_else(|| self.fresh());
                    combined.push(SeqAtom::Element(elem_t));
                    return RefValue::Sequence(normalize_sequence(&combined));
                }
                self.fresh_value_for_type(Some(result_type), solver)
            }
            KnownOperation::List(ListOperation::Length) => {
                if let Some(RefValue::Sequence(atoms)) = args.first() {
                    return RefValue::Scalar(sequence_length(atoms));
                }
                if let Some(t) = args.first().and_then(RefValue::as_scalar) {
                    let len = Term::App(REF_SYMBOL_LEN, vec![t.clone()]);
                    solver.assume(Fact::Le(Term::Const(0), len.clone()));
                    return RefValue::Scalar(len);
                }
                self.fresh_value_for_type(Some(result_type), solver)
            }
            KnownOperation::List(
                ListOperation::IsEmpty
                | ListOperation::At
                | ListOperation::Get
                | ListOperation::Slice
                | ListOperation::Take
                | ListOperation::Drop,
            )
            | KnownOperation::String(_)
            | KnownOperation::Set(_)
            | KnownOperation::Map(_)
            | KnownOperation::Option(_)
            | KnownOperation::Result(_)
            | KnownOperation::Path(_)
            | KnownOperation::FileSystem(_) => self.fresh_value_for_type(Some(result_type), solver),
        }
    }

    fn bind_pattern(
        &mut self,
        state: &mut RefState,
        pattern: &VerificationPattern,
        val: &RefValue,
    ) {
        match &pattern.kind {
            VerificationPatternKind::Bind {
                variable,
                subpattern,
            } => {
                state.env.insert(*variable, val.clone());
                if let Some(sub) = subpattern {
                    self.bind_pattern(state, sub, val);
                }
            }
            VerificationPatternKind::Tuple(subs) => {
                if let RefValue::Tuple(elems) = val {
                    for (sub, elem) in subs.iter().zip(elems.iter()) {
                        self.bind_pattern(state, sub, elem);
                    }
                }
            }
            VerificationPatternKind::Wildcard
            | VerificationPatternKind::Literal(_)
            | VerificationPatternKind::Struct { .. }
            | VerificationPatternKind::Variant { .. }
            | VerificationPatternKind::Array { .. }
            | VerificationPatternKind::Or(_)
            | VerificationPatternKind::Unsupported { .. } => {}
        }
    }

    fn assume_bool(
        &mut self,
        state: &mut RefState,
        expr: &VerificationExpression,
        truth: bool,
    ) -> bool {
        match &expr.kind {
            VerificationExpressionKind::Literal(VerificationLiteral::Boolean(b)) => {
                if *b != truth {
                    state
                        .solver
                        .assume(Fact::Lt(Term::Const(1), Term::Const(0)));
                }
                true
            }
            VerificationExpressionKind::Unary {
                operator: VerificationUnaryOperator::LogicalNot,
                operand,
            } => self.assume_bool(state, operand, !truth),
            VerificationExpressionKind::And { left, right } if truth => {
                let a = self.assume_bool(state, left, true);
                let b = self.assume_bool(state, right, true);
                a || b
            }
            VerificationExpressionKind::Or { left, right } if !truth => {
                let a = self.assume_bool(state, left, false);
                let b = self.assume_bool(state, right, false);
                a || b
            }
            VerificationExpressionKind::Primitive {
                operator,
                primitive,
                arguments,
            } if !matches!(primitive, Prim::F32 | Prim::F64) && arguments.len() == 2 => {
                let (l_paths, l_trunc) =
                    self.eval_expr(&arguments[0], state.clone(), &HashSet::new(), 0);
                let (r_paths, r_trunc) =
                    self.eval_expr(&arguments[1], state.clone(), &HashSet::new(), 0);
                if l_trunc || r_trunc || l_paths.len() != 1 || r_paths.len() != 1 {
                    return false;
                }
                let (Some(lt), Some(rt)) = (l_paths[0].1.as_scalar(), r_paths[0].1.as_scalar())
                else {
                    return false;
                };
                let fact = match operator {
                    VerificationPrimitiveOperator::StructuralEqual => {
                        Some(Fact::Eq(lt.clone(), rt.clone()))
                    }
                    VerificationPrimitiveOperator::StructuralNotEqual => {
                        Some(Fact::Ne(lt.clone(), rt.clone()))
                    }
                    VerificationPrimitiveOperator::LessThan => {
                        Some(Fact::Lt(lt.clone(), rt.clone()))
                    }
                    VerificationPrimitiveOperator::LessThanOrEqual => {
                        Some(Fact::Le(lt.clone(), rt.clone()))
                    }
                    VerificationPrimitiveOperator::GreaterThan => {
                        Some(Fact::Lt(rt.clone(), lt.clone()))
                    }
                    VerificationPrimitiveOperator::GreaterThanOrEqual => {
                        Some(Fact::Le(rt.clone(), lt.clone()))
                    }
                    VerificationPrimitiveOperator::Add
                    | VerificationPrimitiveOperator::Subtract
                    | VerificationPrimitiveOperator::Multiply
                    | VerificationPrimitiveOperator::Divide
                    | VerificationPrimitiveOperator::Remainder
                    | VerificationPrimitiveOperator::FloatEqual
                    | VerificationPrimitiveOperator::FloatNotEqual
                    | VerificationPrimitiveOperator::BitwiseAnd
                    | VerificationPrimitiveOperator::BitwiseOr
                    | VerificationPrimitiveOperator::BitwiseXor => None,
                };
                let Some(f) = fact else {
                    return false;
                };
                let target = if truth { Some(f) } else { negate_fact(&f) };
                if let Some(tf) = target {
                    state.solver.assume(tf);
                    return true;
                }
                false
            }
            VerificationExpressionKind::Literal(_)
            | VerificationExpressionKind::Variable(_)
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
        }
    }

    fn prove_bool(&mut self, state: &RefState, expr: &VerificationExpression) -> bool {
        match &expr.kind {
            VerificationExpressionKind::Literal(VerificationLiteral::Boolean(b)) => *b,
            VerificationExpressionKind::And { left, right } => {
                self.prove_bool(state, left) && self.prove_bool(state, right)
            }
            VerificationExpressionKind::Or { left, right } => {
                self.prove_bool(state, left) || self.prove_bool(state, right)
            }
            VerificationExpressionKind::Primitive {
                operator,
                primitive,
                arguments,
            } if !matches!(primitive, Prim::F32 | Prim::F64) && arguments.len() == 2 => {
                let (l_paths, l_trunc) =
                    self.eval_expr(&arguments[0], state.clone(), &HashSet::new(), 0);
                let (r_paths, r_trunc) =
                    self.eval_expr(&arguments[1], state.clone(), &HashSet::new(), 0);
                if l_trunc || r_trunc || l_paths.len() != 1 || r_paths.len() != 1 {
                    return false;
                }
                if *operator == VerificationPrimitiveOperator::StructuralEqual {
                    return self.values_equal(&state.solver, &l_paths[0].1, &r_paths[0].1);
                }
                let (Some(lt), Some(rt)) = (l_paths[0].1.as_scalar(), r_paths[0].1.as_scalar())
                else {
                    return false;
                };
                let fact = match operator {
                    VerificationPrimitiveOperator::StructuralEqual => {
                        Fact::Eq(lt.clone(), rt.clone())
                    }
                    VerificationPrimitiveOperator::StructuralNotEqual => {
                        Fact::Ne(lt.clone(), rt.clone())
                    }
                    VerificationPrimitiveOperator::LessThan => Fact::Lt(lt.clone(), rt.clone()),
                    VerificationPrimitiveOperator::LessThanOrEqual => {
                        Fact::Le(lt.clone(), rt.clone())
                    }
                    VerificationPrimitiveOperator::GreaterThan => Fact::Lt(rt.clone(), lt.clone()),
                    VerificationPrimitiveOperator::GreaterThanOrEqual => {
                        Fact::Le(rt.clone(), lt.clone())
                    }
                    VerificationPrimitiveOperator::Add
                    | VerificationPrimitiveOperator::Subtract
                    | VerificationPrimitiveOperator::Multiply
                    | VerificationPrimitiveOperator::Divide
                    | VerificationPrimitiveOperator::Remainder
                    | VerificationPrimitiveOperator::FloatEqual
                    | VerificationPrimitiveOperator::FloatNotEqual
                    | VerificationPrimitiveOperator::BitwiseAnd
                    | VerificationPrimitiveOperator::BitwiseOr
                    | VerificationPrimitiveOperator::BitwiseXor => return false,
                };
                state.solver.prove(&fact).is_some()
            }
            VerificationExpressionKind::Literal(_)
            | VerificationExpressionKind::Variable(_)
            | VerificationExpressionKind::Constant(_)
            | VerificationExpressionKind::Let { .. }
            | VerificationExpressionKind::If { .. }
            | VerificationExpressionKind::Match { .. }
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
        }
    }

    fn values_equal(&self, solver: &State, a: &RefValue, b: &RefValue) -> bool {
        match (a, b) {
            (RefValue::Scalar(ta), RefValue::Scalar(tb)) => {
                solver.prove(&Fact::Eq(ta.clone(), tb.clone())).is_some()
            }
            (RefValue::Tuple(ea), RefValue::Tuple(eb)) => {
                ea.len() == eb.len()
                    && ea
                        .iter()
                        .zip(eb.iter())
                        .all(|(x, y)| self.values_equal(solver, x, y))
            }
            (RefValue::Sequence(sa), RefValue::Sequence(sb)) => {
                let na = normalize_sequence(sa);
                let nb = normalize_sequence(sb);
                sequences_equal(solver, &na, &nb)
            }
            _ => false,
        }
    }

    fn record_pass(&mut self, label: &str, span: Span) {
        self.records.push(ObligationRecord {
            item: self.refinement.name.clone(),
            kind: "refinement",
            label: label.to_string(),
            engine: "builtin",
            status: ObligationStatus::Proved,
            executability: Executability::ProofOnly,
            span,
            counterexample: None,
            assumptions: Vec::new(),
        });
    }

    fn record_fail(&mut self, diagnostics: &mut Diagnostics, span: Span, label: &str) {
        let diag = Diagnostic::error(span, format!("could not prove {label}"))
            .with_code("verification-failed");
        diagnostics.push(diag);
        self.records.push(ObligationRecord {
            item: self.refinement.name.clone(),
            kind: "refinement",
            label: label.to_string(),
            engine: "builtin",
            status: ObligationStatus::Refuted,
            executability: Executability::ProofOnly,
            span,
            counterexample: None,
            assumptions: Vec::new(),
        });
    }
}

fn normalize_sequence(atoms: &[SeqAtom]) -> Vec<SeqAtom> {
    let mut out = Vec::new();
    for atom in atoms {
        match atom {
            SeqAtom::Reversed(inner) => {
                let rev = reverse_sequence(inner);
                out.extend(rev);
            }
            SeqAtom::Element(t) => out.push(SeqAtom::Element(t.clone())),
            SeqAtom::Slice(t) => out.push(SeqAtom::Slice(t.clone())),
        }
    }
    out
}

fn reverse_sequence(atoms: &[SeqAtom]) -> Vec<SeqAtom> {
    let norm = normalize_sequence(atoms);
    let mut out = Vec::new();
    for atom in norm.into_iter().rev() {
        match atom {
            SeqAtom::Element(t) => out.push(SeqAtom::Element(t)),
            SeqAtom::Reversed(inner) => out.extend(normalize_sequence(&inner)),
            SeqAtom::Slice(t) => out.push(SeqAtom::Reversed(vec![SeqAtom::Slice(t)])),
        }
    }
    out
}

fn sequence_length(atoms: &[SeqAtom]) -> Term {
    let mut acc = Term::Const(0);
    for atom in atoms {
        let part = match atom {
            SeqAtom::Element(_) => Term::Const(1),
            SeqAtom::Slice(t) => Term::App(REF_SYMBOL_LEN, vec![t.clone()]),
            SeqAtom::Reversed(inner) => sequence_length(inner),
        };
        acc = Term::add(acc, part);
    }
    acc
}

fn sequences_equal(solver: &State, a: &[SeqAtom], b: &[SeqAtom]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b.iter()).all(|(x, y)| match (x, y) {
        (SeqAtom::Element(tx), SeqAtom::Element(ty)) | (SeqAtom::Slice(tx), SeqAtom::Slice(ty)) => {
            solver.prove(&Fact::Eq(tx.clone(), ty.clone())).is_some()
        }
        (SeqAtom::Reversed(ix), SeqAtom::Reversed(iy)) => sequences_equal(solver, ix, iy),
        _ => false,
    })
}

fn negate_fact(fact: &Fact) -> Option<Fact> {
    match fact {
        Fact::Eq(a, b) => Some(Fact::Ne(a.clone(), b.clone())),
        Fact::Ne(a, b) => Some(Fact::Eq(a.clone(), b.clone())),
        Fact::Lt(a, b) => Some(Fact::Le(b.clone(), a.clone())),
        Fact::Le(a, b) => Some(Fact::Lt(b.clone(), a.clone())),
        Fact::BoolTrue(a) => Some(Fact::BoolFalse(a.clone())),
        Fact::BoolFalse(a) => Some(Fact::BoolTrue(a.clone())),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn valid_init_step_and_internal_refinement_pass() {
        let (diags, _) = crate::verifier::verify_source_for_tests(
            r#"export struct Counter {
    export val: Int,
    invariant (self.val >= 0),
}

export fn bump(c: Counter): Counter
    requires (c.val < 1000)
{
    Counter { val: c.val + 1 }
}

export fn noop(c: Counter): Counter {
    c
}

refinement CounterRef {
    project(c: Counter): Int {
        c.val
    }

    init zero(): Counter { val: 0 } => 0;
    step inc(c: Counter)
        requires (c.val >= 0 && c.val < 1000): bump(c) => c.val + 1;
    step checkEns(c: Counter)
        requires (c.val >= 0)
        ensures (c.val >= 0);
    internal stay(c: Counter): noop(c);
}
"#,
        );
        assert!(!diags.has_errors(), "unexpected errors: {:?}", diags.items);
    }

    #[test]
    fn broken_refinement_step_and_internal_are_rejected() {
        let (bad_step, _) = crate::verifier::verify_source_for_tests(
            r#"export struct Counter {
    export val: Int,
}

export fn bump(c: Counter): Counter {
    Counter { val: c.val + 2 }
}

refinement BadCounterRef {
    project(c: Counter): Int {
        c.val
    }

    step inc(c: Counter): bump(c) => c.val + 1;
}
"#,
        );
        assert!(bad_step.has_errors(), "broken step must be rejected");

        let (bad_internal, _) = crate::verifier::verify_source_for_tests(
            r#"export struct Counter {
    export val: Int,
}

export fn mutate(c: Counter): Counter {
    Counter { val: c.val + 1 }
}

refinement BadInternalRef {
    project(c: Counter): Int {
        c.val
    }

    internal badStep(c: Counter): mutate(c);
}
"#,
        );
        assert!(
            bad_internal.has_errors(),
            "internal step that changes abstract state must be rejected"
        );
    }
}
