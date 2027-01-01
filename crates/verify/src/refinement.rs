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
        match files {
            Some(fs) => match fs.contains(&refinement.span.file) {
                true => {}
                false => continue,
            },
            None => {}
        }
        let mut checker = RefinementChecker {
            program,
            cycles,
            refinement,
            next_sym: 1,
            records: Vec::new(),
            invariant_failures: Vec::new(),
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
    invariant_failures: Vec<(Span, String)>,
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
        self.invariant_failures.clear();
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

        match state.solver.is_contradictory() {
            true => {
                self.record_pass(&obligation.name, obligation.span);
                return;
            }
            false => {}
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
                let project = match &self.refinement.project {
                    Some(project) => project,
                    None => {
                        self.record_fail(
                            diagnostics,
                            obligation.span,
                            &format!("{label}: missing `project` clause"),
                        );
                        return;
                    }
                };
                let (c_paths, c_trunc) = self.eval_expr(concrete, state, &HashSet::new(), 0);
                match c_trunc {
                    true => {
                        self.record_fail_with_status(
                            diagnostics,
                            obligation.span,
                            &format!("{label}: path limit exceeded"),
                            ObligationStatus::Unknown,
                        );
                        return;
                    }
                    false => {}
                }
                let mut all_ok = true;
                for (st_after_c, c_val) in c_paths {
                    let (a_paths, a_trunc) =
                        self.eval_expr(abstract_, st_after_c, &HashSet::new(), 0);
                    match a_trunc {
                        true => {
                            all_ok = false;
                            break;
                        }
                        false => {}
                    }
                    for (st_after_a, a_val) in a_paths {
                        let (proj_paths, p_trunc) =
                            self.project_result(project, &c_val, &a_val, st_after_a);
                        match (p_trunc, proj_paths.is_empty()) {
                            (false, false) => {}
                            _ => {
                                all_ok = false;
                                break;
                            }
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
                let inv_failed = self.emit_invariant_failures(diagnostics, &label);
                match (all_ok, inv_failed) {
                    (true, false) => self.record_pass(&label, obligation.span),
                    (false, false) => self.record_fail(diagnostics, obligation.span, &label),
                    (_, true) => {}
                }
            }
            VerificationRefinementObligationKind::InitEnsures { predicate }
            | VerificationRefinementObligationKind::StepEnsures { predicate } => {
                let ok = self.prove_bool(&state, predicate);
                let inv_failed = self.emit_invariant_failures(diagnostics, &label);
                match (ok, inv_failed) {
                    (true, false) => self.record_pass(&label, obligation.span),
                    (false, false) => self.record_fail(diagnostics, obligation.span, &label),
                    (_, true) => {}
                }
            }
            VerificationRefinementObligationKind::Internal {
                state_parameter_index,
                concrete,
                decreases,
            } => {
                let project = match &self.refinement.project {
                    Some(project) => project,
                    None => {
                        self.record_fail(
                            diagnostics,
                            obligation.span,
                            &format!("{label}: missing `project` clause"),
                        );
                        return;
                    }
                };
                let state_param_var = match obligation.parameters.get(*state_parameter_index) {
                    Some(&state_param_var) => state_param_var,
                    None => {
                        self.record_fail(
                            diagnostics,
                            obligation.span,
                            &format!("{label}: invalid state parameter index"),
                        );
                        return;
                    }
                };
                let before_state_val = match state.env.get(&state_param_var).cloned() {
                    Some(val) => val,
                    None => {
                        self.record_fail(diagnostics, obligation.span, &label);
                        return;
                    }
                };
                let (before_proj_paths, bp_trunc) =
                    self.apply_project(project, &before_state_val, state);
                match (bp_trunc, before_proj_paths.is_empty()) {
                    (false, false) => {}
                    _ => {
                        self.record_fail(diagnostics, obligation.span, &label);
                        return;
                    }
                }
                let mut all_ok = true;
                for (st_before, before_proj) in before_proj_paths {
                    let before_measure = decreases.as_ref().and_then(|dec| {
                        let (m_paths, m_trunc) =
                            self.eval_expr(&dec.expression, st_before.clone(), &HashSet::new(), 0);
                        match (m_trunc, m_paths.len()) {
                            (false, 1) => {}
                            _ => return None,
                        }
                        m_paths[0].1.as_scalar().cloned()
                    });
                    let (c_paths, c_trunc) =
                        self.eval_expr(concrete, st_before, &HashSet::new(), 0);
                    match (c_trunc, c_paths.is_empty()) {
                        (false, false) => {}
                        _ => {
                            all_ok = false;
                            break;
                        }
                    }
                    for (st_after_c, c_val) in c_paths {
                        let (after_proj_paths, ap_trunc) =
                            self.apply_project(project, &c_val, st_after_c);
                        match (ap_trunc, after_proj_paths.is_empty()) {
                            (false, false) => {}
                            _ => {
                                all_ok = false;
                                break;
                            }
                        }
                        for (st_final, after_proj) in after_proj_paths {
                            match self.values_equal(&st_final.solver, &after_proj, &before_proj) {
                                true => {}
                                false => {
                                    all_ok = false;
                                    break;
                                }
                            }
                            if let Some(dec) = decreases {
                                let m_before = match &before_measure {
                                    Some(m_before) => m_before,
                                    None => {
                                        all_ok = false;
                                        break;
                                    }
                                };
                                let mut after_measure_st = st_final.clone();
                                after_measure_st.env.insert(state_param_var, c_val.clone());
                                let (m_after_paths, m_trunc) = self.eval_expr(
                                    &dec.expression,
                                    after_measure_st,
                                    &HashSet::new(),
                                    0,
                                );
                                match (m_trunc, m_after_paths.is_empty()) {
                                    (false, false) => {}
                                    _ => {
                                        all_ok = false;
                                        break;
                                    }
                                }
                                for (m_st, m_after_val) in m_after_paths {
                                    let m_after = match m_after_val.as_scalar() {
                                        Some(m_after) => m_after,
                                        None => {
                                            all_ok = false;
                                            break;
                                        }
                                    };
                                    let ok = match m_st
                                        .solver
                                        .prove(&Fact::Le(Term::Const(0), m_after.clone()))
                                    {
                                        Some(_) => m_st
                                            .solver
                                            .prove(&Fact::Lt(m_after.clone(), m_before.clone()))
                                            .is_some(),
                                        None => false,
                                    };
                                    match ok {
                                        true => {}
                                        false => {
                                            all_ok = false;
                                            break;
                                        }
                                    }
                                }
                            }
                            match all_ok {
                                true => {}
                                false => break,
                            }
                        }
                        match all_ok {
                            true => {}
                            false => break,
                        }
                    }
                    match all_ok {
                        true => {}
                        false => break,
                    }
                }
                let inv_failed = self.emit_invariant_failures(diagnostics, &label);
                match (all_ok, inv_failed) {
                    (true, false) => self.record_pass(&label, obligation.span),
                    (false, false) => self.record_fail(diagnostics, obligation.span, &label),
                    (_, true) => {}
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
                match self.program.structs.get(constructor) {
                    Some(st_info) => {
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
                    None => {}
                }
                RefValue::Scalar(t)
            }
            Some(VerificationType::Primitive(p)) => {
                let t = self.fresh();
                match crate::verifier::integer_range(*p) {
                    Some((lo, hi)) => {
                        solver.assume(Fact::Le(Term::Const(lo), t.clone()));
                        solver.assume(Fact::Le(t.clone(), Term::Const(hi)));
                    }
                    None => {}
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
        match (concrete_val, abstract_val) {
            (RefValue::Tuple(c_elems), RefValue::Tuple(a_elems)) => {
                match (c_elems.len(), a_elems.len()) {
                    (2, 2) => {
                        let (first_paths, trunc) = self.apply_project(project, &c_elems[0], state);
                        let out = first_paths
                            .into_iter()
                            .map(|(st, p0)| (st, RefValue::Tuple(vec![p0, c_elems[1].clone()])))
                            .collect();
                        return (out, trunc);
                    }
                    _ => {}
                }
            }
            (RefValue::Scalar(_) | RefValue::Sequence(_), _)
            | (RefValue::Tuple(_), RefValue::Scalar(_) | RefValue::Sequence(_)) => {}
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
            match idx == project.state_parameter_index {
                true => {
                    proj_env.insert(pvar, state_val.clone());
                }
                false => {
                    proj_env.insert(pvar, RefValue::Scalar(self.fresh()));
                }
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
                    } => match *negative {
                        true => match *magnitude == (i128::MAX as u128).saturating_add(1) {
                            true => Term::Const(i128::MIN),
                            false => match i128::try_from(*magnitude) {
                                Ok(v) => Term::Const(-v),
                                Err(_) => self.fresh(),
                            },
                        },
                        false => match i128::try_from(*magnitude) {
                            Ok(v) => Term::Const(v),
                            Err(_) => self.fresh(),
                        },
                    },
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
                        match out.len() < MAX_REFINEMENT_PATHS {
                            true => out.push(p),
                            false => trunc = true,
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
                match then_st.solver.is_contradictory() {
                    false => {
                        let (t_paths, t_trunc) =
                            self.eval_expr(then_branch, then_st, inlining, depth);
                        trunc |= t_trunc;
                        out.extend(t_paths);
                    }
                    true => {}
                }

                let mut else_st = state;
                let _ = self.assume_bool(&mut else_st, condition, false);
                match else_st.solver.is_contradictory() {
                    false => {
                        let (e_paths, e_trunc) =
                            self.eval_expr(else_branch, else_st, inlining, depth);
                        trunc |= e_trunc;
                        for p in e_paths {
                            match out.len() < MAX_REFINEMENT_PATHS {
                                true => out.push(p),
                                false => trunc = true,
                            }
                        }
                    }
                    true => {}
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
                        match &val {
                            RefValue::Scalar(t) => {
                                st.solver.assume(Fact::Eq(proj, t.clone()));
                            }
                            RefValue::Sequence(atoms) => {
                                let norm = normalize_sequence(atoms);
                                match norm.is_empty() {
                                    true => {
                                        st.solver.assume(Fact::Eq(
                                            Term::App(REF_SYMBOL_LEN, vec![proj]),
                                            Term::Const(0),
                                        ));
                                    }
                                    false => {}
                                }
                            }
                            RefValue::Tuple(_) => {}
                        }
                    }
                    match self.program.structs.get(constructor) {
                        Some(st_info) => match st_info.self_variable {
                            Some(self_var) => {
                                let mut inv_st = st.clone();
                                inv_st
                                    .env
                                    .insert(self_var, RefValue::Scalar(s_term.clone()));
                                for inv in &st_info.invariants {
                                    match self.prove_bool(&inv_st, &inv.expression) {
                                        true => {
                                            let _ = self.assume_bool(
                                                &mut inv_st,
                                                &inv.expression,
                                                true,
                                            );
                                            st.solver = inv_st.solver.clone();
                                        }
                                        false => {
                                            self.invariant_failures.push((
                                                expr.span,
                                                format!(
                                                    "struct `{}` invariant violated during construction",
                                                    st_info.name
                                                ),
                                            ));
                                        }
                                    }
                                }
                            }
                            None => {}
                        },
                        None => {}
                    }
                    out.push((st, RefValue::Scalar(s_term)));
                }
                (out, trunc)
            }
            VerificationExpressionKind::Field { base, field_index } => {
                let (b_paths, trunc) = self.eval_expr(base, state, inlining, depth);
                let mut out = Vec::new();
                for (mut st, b_val) in b_paths {
                    let res = match (&base.type_, b_val.as_scalar()) {
                        (VerificationType::Constructed { constructor, .. }, Some(bt)) => {
                            let proj =
                                Term::App(field_sym(*constructor, *field_index), vec![bt.clone()]);
                            if matches!(expr.type_, VerificationType::Array(_)) {
                                let len = Term::App(REF_SYMBOL_LEN, vec![proj.clone()]);
                                st.solver.assume(Fact::Le(Term::Const(0), len.clone()));
                                match st.solver.prove(&Fact::Eq(len, Term::Const(0))) {
                                    Some(_) => RefValue::Sequence(Vec::new()),
                                    None => RefValue::Sequence(vec![SeqAtom::Slice(proj)]),
                                }
                            } else {
                                RefValue::Scalar(proj)
                            }
                        }
                        _ => self.fresh_value_for_type(Some(&expr.type_), &mut st.solver),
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
                        RefValue::Tuple(mut elems) => match *element_index < elems.len() {
                            true => elems.swap_remove(*element_index),
                            false => self.fresh_value_for_type(Some(&expr.type_), &mut st.solver),
                        },
                        RefValue::Scalar(bt) => {
                            RefValue::Scalar(Term::App(tuple_sym(*element_index), vec![bt]))
                        }
                        RefValue::Sequence(_) => {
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
                    let res = match (vals.len(), matches!(primitive, Prim::F32 | Prim::F64)) {
                        (2, false) => match (vals[0].as_scalar(), vals[1].as_scalar()) {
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
                        },
                        _ => RefValue::Scalar(self.fresh()),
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
                            match (
                                depth < MAX_INLINE_DEPTH,
                                inlining.contains(function),
                                self.cycles.is_in_cycle(*function),
                            ) {
                                (true, false, false) => {
                                    match self.program.functions.get(function) {
                                        Some(callee_fn) => match &callee_fn.body {
                                            Some(body) => {
                                                let saved_env = st.env.clone();
                                                let mut next_env = HashMap::new();
                                                for (&pvar, v) in
                                                    callee_fn.parameters.iter().zip(vals)
                                                {
                                                    next_env.insert(pvar, v);
                                                }
                                                st.env = next_env;
                                                // Soundness: prove callee's `requires` before inlining!
                                                let reqs_ok =
                                                    callee_fn.requires.iter().all(|req| {
                                                        self.prove_bool(&st, &req.expression)
                                                    });
                                                match reqs_ok {
                                                    false => {
                                                        st.env = saved_env;
                                                        trunc = true;
                                                        continue;
                                                    }
                                                    true => {}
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
                                                    match out.len() < MAX_REFINEMENT_PATHS {
                                                        true => out.push((cst, cval)),
                                                        false => trunc = true,
                                                    }
                                                }
                                                continue;
                                            }
                                            None => {}
                                        },
                                        None => {}
                                    }
                                }
                                _ => {}
                            }
                            let fresh =
                                self.fresh_value_for_type(Some(&expr.type_), &mut st.solver);
                            out.push((st, fresh));
                        }
                        VerificationCallee::RefinementProject => {
                            match (&self.refinement.project, vals.first()) {
                                (Some(project), Some(arg0)) => {
                                    let (p_paths, p_trunc) = self.apply_project(project, arg0, st);
                                    trunc |= p_trunc;
                                    out.extend(p_paths);
                                }
                                _ => {
                                    let fresh = self
                                        .fresh_value_for_type(Some(&expr.type_), &mut st.solver);
                                    out.push((st, fresh));
                                }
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
            VerificationExpressionKind::Match { scrutinee, arms } => {
                let (scrut_paths, mut trunc) = self.eval_expr(scrutinee, state, inlining, depth);
                let mut out = Vec::new();
                for (st, scrut_val) in scrut_paths {
                    for arm in arms {
                        let mut arm_st = st.clone();
                        self.assume_pattern(&mut arm_st, &arm.pattern, &scrut_val);
                        self.bind_pattern(&mut arm_st, &arm.pattern, &scrut_val);
                        match &arm.guard {
                            Some(guard) => {
                                let _ = self.assume_bool(&mut arm_st, guard, true);
                            }
                            None => {}
                        }
                        match arm_st.solver.is_contradictory() {
                            true => continue,
                            false => {}
                        }
                        let (b_paths, b_trunc) = self.eval_expr(&arm.body, arm_st, inlining, depth);
                        trunc |= b_trunc;
                        for p in b_paths {
                            match out.len() < MAX_REFINEMENT_PATHS {
                                true => out.push(p),
                                false => trunc = true,
                            }
                        }
                    }
                }
                (out, trunc)
            }
            VerificationExpressionKind::Enum { fields, .. } => {
                let (arg_paths, trunc) = self.eval_expr_list(fields, state, inlining, depth);
                let mut out = Vec::new();
                for (mut st, _) in arg_paths {
                    let v = self.fresh_value_for_type(Some(&expr.type_), &mut st.solver);
                    out.push((st, v));
                }
                (out, trunc)
            }
            VerificationExpressionKind::Constant(_)
            | VerificationExpressionKind::And { .. }
            | VerificationExpressionKind::Or { .. }
            | VerificationExpressionKind::Try { .. }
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
                    match next.len() < MAX_REFINEMENT_PATHS {
                        true => {
                            let mut nv = vals.clone();
                            nv.push(v);
                            next.push((st2, nv));
                        }
                        false => {
                            trunc = true;
                        }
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
            KnownOperation::List(ListOperation::Reverse) => match args.first() {
                Some(RefValue::Sequence(atoms)) => RefValue::Sequence(reverse_sequence(atoms)),
                Some(RefValue::Scalar(_) | RefValue::Tuple(_)) | None => {
                    self.fresh_value_for_type(Some(result_type), solver)
                }
            },
            KnownOperation::List(ListOperation::PushFront) => match (args.first(), args.last()) {
                (Some(RefValue::Sequence(atoms)), Some(elem)) => {
                    let elem_t = elem.as_scalar().cloned().unwrap_or_else(|| self.fresh());
                    let mut combined = vec![SeqAtom::Element(elem_t)];
                    combined.extend(atoms.iter().cloned());
                    RefValue::Sequence(normalize_sequence(&combined))
                }
                _ => self.fresh_value_for_type(Some(result_type), solver),
            },
            KnownOperation::List(ListOperation::Concat) => {
                // `a.concat(ctx, b)` or `concat(a, b)` — find first and last sequence arguments.
                let seqs: Vec<&Vec<SeqAtom>> = args
                    .iter()
                    .filter_map(|v| match v {
                        RefValue::Sequence(s) => Some(s),
                        RefValue::Scalar(_) | RefValue::Tuple(_) => None,
                    })
                    .collect();
                match seqs.len() {
                    2 => {
                        let mut combined = seqs[0].clone();
                        combined.extend(seqs[1].iter().cloned());
                        RefValue::Sequence(normalize_sequence(&combined))
                    }
                    _ => self.fresh_value_for_type(Some(result_type), solver),
                }
            }
            KnownOperation::List(ListOperation::Push) => match (args.first(), args.last()) {
                (Some(RefValue::Sequence(atoms)), Some(elem)) => {
                    let mut combined = atoms.clone();
                    let elem_t = elem.as_scalar().cloned().unwrap_or_else(|| self.fresh());
                    combined.push(SeqAtom::Element(elem_t));
                    RefValue::Sequence(normalize_sequence(&combined))
                }
                _ => self.fresh_value_for_type(Some(result_type), solver),
            },
            KnownOperation::List(ListOperation::Length) => match args.first() {
                Some(RefValue::Sequence(atoms)) => RefValue::Scalar(sequence_length(atoms)),
                Some(RefValue::Scalar(t)) => {
                    let len = Term::App(REF_SYMBOL_LEN, vec![t.clone()]);
                    solver.assume(Fact::Le(Term::Const(0), len.clone()));
                    RefValue::Scalar(len)
                }
                Some(RefValue::Tuple(_)) | None => {
                    self.fresh_value_for_type(Some(result_type), solver)
                }
            },
            KnownOperation::List(
                ListOperation::IsEmpty
                | ListOperation::At
                | ListOperation::Get
                | ListOperation::Slice
                | ListOperation::Take
                | ListOperation::Drop
                | ListOperation::Fold
                | ListOperation::Filter
                | ListOperation::Map,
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
                match subpattern {
                    Some(sub) => self.bind_pattern(state, sub, val),
                    None => {}
                }
            }
            VerificationPatternKind::Tuple(subs) => match val {
                RefValue::Tuple(elems) => {
                    for (sub, elem) in subs.iter().zip(elems.iter()) {
                        self.bind_pattern(state, sub, elem);
                    }
                }
                RefValue::Scalar(_) | RefValue::Sequence(_) => {}
            },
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
                match *b != truth {
                    true => {
                        state
                            .solver
                            .assume(Fact::Lt(Term::Const(1), Term::Const(0)));
                    }
                    false => {}
                }
                true
            }
            VerificationExpressionKind::Unary {
                operator: VerificationUnaryOperator::LogicalNot,
                operand,
            } => self.assume_bool(state, operand, !truth),
            VerificationExpressionKind::And { left, right } => match truth {
                true => {
                    let a = self.assume_bool(state, left, true);
                    let b = self.assume_bool(state, right, true);
                    match (a, b) {
                        (false, false) => false,
                        _ => true,
                    }
                }
                false => false,
            },
            VerificationExpressionKind::Or { left, right } => match truth {
                false => {
                    let a = self.assume_bool(state, left, false);
                    let b = self.assume_bool(state, right, false);
                    match (a, b) {
                        (false, false) => false,
                        _ => true,
                    }
                }
                true => false,
            },
            VerificationExpressionKind::Primitive {
                operator,
                primitive,
                arguments,
            } => {
                match (matches!(primitive, Prim::F32 | Prim::F64), arguments.len()) {
                    (false, 2) => {}
                    _ => return false,
                }
                let (l_paths, l_trunc) =
                    self.eval_expr(&arguments[0], state.clone(), &HashSet::new(), 0);
                let (r_paths, r_trunc) =
                    self.eval_expr(&arguments[1], state.clone(), &HashSet::new(), 0);
                match (l_trunc, r_trunc, l_paths.len(), r_paths.len()) {
                    (false, false, 1, 1) => {}
                    _ => return false,
                }
                let (lt, rt) = match (l_paths[0].1.as_scalar(), r_paths[0].1.as_scalar()) {
                    (Some(lt), Some(rt)) => (lt, rt),
                    _ => return false,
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
                let f = match fact {
                    Some(f) => f,
                    None => return false,
                };
                let target = match truth {
                    true => Some(f),
                    false => negate_fact(&f),
                };
                match target {
                    Some(tf) => {
                        state.solver.assume(tf);
                        true
                    }
                    None => false,
                }
            }
            VerificationExpressionKind::Variable(var) => {
                match state.env.get(var).and_then(RefValue::as_scalar) {
                    Some(t) => {
                        let _ = match truth {
                            true => state.solver.assume(Fact::BoolTrue(t.clone())),
                            false => state.solver.assume(Fact::BoolFalse(t.clone())),
                        };
                        true
                    }
                    None => false,
                }
            }
            VerificationExpressionKind::Literal(_)
            | VerificationExpressionKind::Constant(_)
            | VerificationExpressionKind::Let { .. }
            | VerificationExpressionKind::If { .. }
            | VerificationExpressionKind::Match { .. }
            | VerificationExpressionKind::Try { .. }
            | VerificationExpressionKind::Unary { .. }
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
            VerificationExpressionKind::And { left, right } => match self.prove_bool(state, left) {
                true => self.prove_bool(state, right),
                false => false,
            },
            VerificationExpressionKind::Or { left, right } => match self.prove_bool(state, left) {
                true => true,
                false => self.prove_bool(state, right),
            },
            VerificationExpressionKind::Primitive {
                operator,
                primitive,
                arguments,
            } => {
                match (matches!(primitive, Prim::F32 | Prim::F64), arguments.len()) {
                    (false, 2) => {}
                    _ => return false,
                }
                let (l_paths, l_trunc) =
                    self.eval_expr(&arguments[0], state.clone(), &HashSet::new(), 0);
                let (r_paths, r_trunc) =
                    self.eval_expr(&arguments[1], state.clone(), &HashSet::new(), 0);
                match (l_trunc, r_trunc, l_paths.len(), r_paths.len()) {
                    (false, false, 1, 1) => {}
                    _ => return false,
                }
                match *operator == VerificationPrimitiveOperator::StructuralEqual {
                    true => return self.values_equal(&state.solver, &l_paths[0].1, &r_paths[0].1),
                    false => {}
                }
                let (lt, rt) = match (l_paths[0].1.as_scalar(), r_paths[0].1.as_scalar()) {
                    (Some(lt), Some(rt)) => (lt, rt),
                    _ => return false,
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
            VerificationExpressionKind::Variable(var) => {
                match state.env.get(var).and_then(RefValue::as_scalar) {
                    Some(t) => state.solver.prove(&Fact::BoolTrue(t.clone())).is_some(),
                    None => false,
                }
            }
            VerificationExpressionKind::Literal(_)
            | VerificationExpressionKind::Constant(_)
            | VerificationExpressionKind::Let { .. }
            | VerificationExpressionKind::If { .. }
            | VerificationExpressionKind::Match { .. }
            | VerificationExpressionKind::Try { .. }
            | VerificationExpressionKind::Unary { .. }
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
            (RefValue::Tuple(ea), RefValue::Tuple(eb)) => match ea.len() == eb.len() {
                true => ea
                    .iter()
                    .zip(eb.iter())
                    .all(|(x, y)| self.values_equal(solver, x, y)),
                false => false,
            },
            (RefValue::Sequence(sa), RefValue::Sequence(sb)) => {
                let na = normalize_sequence(sa);
                let nb = normalize_sequence(sb);
                sequences_equal(solver, &na, &nb)
            }
            _ => false,
        }
    }

    fn assume_pattern(
        &mut self,
        state: &mut RefState,
        pattern: &VerificationPattern,
        value: &RefValue,
    ) {
        match (&pattern.kind, value.as_scalar()) {
            (VerificationPatternKind::Literal(lit), Some(sv)) => match lit {
                VerificationLiteral::Boolean(true) => {
                    state.solver.assume(Fact::BoolTrue(sv.clone()));
                }
                VerificationLiteral::Boolean(false) => {
                    state.solver.assume(Fact::BoolFalse(sv.clone()));
                }
                VerificationLiteral::Integer {
                    magnitude,
                    negative,
                    ..
                } => {
                    let signed = match *negative {
                        true => -(*magnitude as i128),
                        false => *magnitude as i128,
                    };
                    state
                        .solver
                        .assume(Fact::Eq(sv.clone(), Term::Const(signed)));
                }
                VerificationLiteral::Character(c) => {
                    state
                        .solver
                        .assume(Fact::Eq(sv.clone(), Term::Const(*c as i128)));
                }
                VerificationLiteral::Unit
                | VerificationLiteral::Float(_)
                | VerificationLiteral::String(_) => {}
            },
            (VerificationPatternKind::Bind { subpattern, .. }, _) => match subpattern {
                Some(sub) => self.assume_pattern(state, sub, value),
                None => {}
            },
            (
                VerificationPatternKind::Wildcard
                | VerificationPatternKind::Tuple(_)
                | VerificationPatternKind::Struct { .. }
                | VerificationPatternKind::Variant { .. }
                | VerificationPatternKind::Array { .. }
                | VerificationPatternKind::Or(_)
                | VerificationPatternKind::Unsupported { .. }
                | VerificationPatternKind::Literal(_),
                _,
            ) => {}
        }
    }

    fn emit_invariant_failures(&mut self, diagnostics: &mut Diagnostics, label: &str) -> bool {
        match self.invariant_failures.is_empty() {
            true => false,
            false => {
                let failures = std::mem::take(&mut self.invariant_failures);
                let mut seen: HashSet<(Span, String)> = HashSet::new();
                for (span, reason) in failures {
                    match seen.insert((span, reason.clone())) {
                        true => {
                            let msg = format!("{label}: {reason}");
                            diagnostics.push(
                                Diagnostic::error(span, msg.clone())
                                    .with_code("verification-failed"),
                            );
                            self.records.push(ObligationRecord {
                                item: self.refinement.name.clone(),
                                kind: "invariant",
                                label: msg,
                                engine: "builtin",
                                status: ObligationStatus::Refuted,
                                executability: Executability::ProofOnly,
                                span,
                                counterexample: None,
                                assumptions: Vec::new(),
                            });
                        }
                        false => {}
                    }
                }
                true
            }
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
        self.record_fail_with_status(diagnostics, span, label, ObligationStatus::Refuted);
    }

    fn record_fail_with_status(
        &mut self,
        diagnostics: &mut Diagnostics,
        span: Span,
        label: &str,
        status: ObligationStatus,
    ) {
        let diag = Diagnostic::error(span, format!("could not prove {label}"))
            .with_code("verification-failed");
        diagnostics.push(diag);
        self.records.push(ObligationRecord {
            item: self.refinement.name.clone(),
            kind: "refinement",
            label: label.to_string(),
            engine: "builtin",
            status,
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
    match a.len() == b.len() {
        false => false,
        true => a.iter().zip(b.iter()).all(|(x, y)| match (x, y) {
            (SeqAtom::Element(tx), SeqAtom::Element(ty))
            | (SeqAtom::Slice(tx), SeqAtom::Slice(ty)) => {
                solver.prove(&Fact::Eq(tx.clone(), ty.clone())).is_some()
            }
            (SeqAtom::Reversed(ix), SeqAtom::Reversed(iy)) => sequences_equal(solver, ix, iy),
            _ => false,
        }),
    }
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

    #[test]
    fn refinement_checks_struct_construction_invariants_across_all_sites() {
        // Positive controls: init, step, nested record, update, match arms, and helper return.
        let (ok_diags, _) = crate::verifier::verify_source_for_tests(
            r#"export struct Positive {
    export n: Int,
    invariant (self.n > 0),
}
export struct Wrapper {
    export inner: Positive,
}
export fn makeGood(): Positive {
    Positive { n: 1 }
}
export fn stepGood(p: Positive): Positive
    requires (p.n < 1000)
{
    Positive { ..p, n: p.n + 1 }
}
refinement GoodRef {
    project(x: Positive): Int { x.n }
    init direct(): Positive { n: 1 } => 1;
    init viaHelper(): makeGood() => 1;
    init viaMatch(flag: Bool): match (flag) { true => Positive { n: 1 }, false => Positive { n: 2 } }
        => if (flag) { 1 } else { 2 };
    step inc(p: Positive) requires (p.n < 1000): stepGood(p) => p.n + 1;
}
refinement GoodNested {
    project(w: Wrapper): Int { w.inner.n }
    init nested(): Wrapper { inner: Positive { n: 5 } } => 5;
}
"#,
        );
        assert!(
            !ok_diags.has_errors(),
            "valid refinement constructions must pass: {:?}",
            ok_diags.items
        );

        // Negative controls: every construction site violating `Positive`'s invariant must fail
        // with the invariant reason and construction span preserved.
        let negative_cases: &[(&str, &str)] = &[
            (
                "init-direct",
                r#"export struct Positive { export n: Int, invariant (self.n > 0), }
refinement Example {
    project(x: Positive): Int { x.n }
    init check(): Positive { n: -1 } => -1;
}"#,
            ),
            (
                "step-result",
                r#"export struct Positive { export n: Int, invariant (self.n > 0), }
refinement Example {
    project(x: Positive): Int { x.n }
    step bad(p: Positive): Positive { n: 0 } => 0;
}"#,
            ),
            (
                "nested-record",
                r#"export struct Positive { export n: Int, invariant (self.n > 0), }
export struct Wrapper { export inner: Positive, }
refinement Example {
    project(w: Wrapper): Int { w.inner.n }
    init bad(): Wrapper { inner: Positive { n: -1 } } => -1;
}"#,
            ),
            (
                "struct-update",
                r#"export struct Positive { export n: Int, invariant (self.n > 0), }
refinement Example {
    project(x: Positive): Int { x.n }
    step badUpdate(p: Positive): Positive { ..p, n: -2 } => -2;
}"#,
            ),
            (
                "match-arm",
                r#"export struct Positive { export n: Int, invariant (self.n > 0), }
refinement Example {
    project(x: Positive): Int { x.n }
    init badMatch(flag: Bool): match (flag) { true => Positive { n: 1 }, false => Positive { n: -1 } }
        => if (flag) { 1 } else { -1 };
}"#,
            ),
            (
                "helper-return",
                r#"export struct Positive { export n: Int, invariant (self.n > 0), }
export fn makeBad(): Positive { Positive { n: -1 } }
refinement Example {
    project(x: Positive): Int { x.n }
    init badHelper(): makeBad() => -1;
}"#,
            ),
        ];

        for (label, src) in negative_cases {
            let (diags, _) = crate::verifier::verify_source_for_tests(src);
            assert!(
                diags.has_errors(),
                "negative refinement invariant case `{label}` must be rejected"
            );
            assert!(
                diags.items.iter().any(|d| d.message.contains("invariant")
                    && d.span != buri_diagnostics::diagnostics::Span::NONE),
                "case `{label}` must preserve invariant reason and span, got: {:?}",
                diags.items
            );
        }
    }
}
