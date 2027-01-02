//! Scoped, certificate-backed core contract verifier over [`VerificationProgram`].
//!
//! Soundness invariants enforced by construction:
//! - No ambient mutable context (`old` bindings and local environments live in
//!   an immutable [`EvaluationScope`] passed explicitly to every recursive call).
//! - Every proved fact passes through [`crate::domain::State::prove`] ->
//!   [`crate::cert::check`].
//! - Every assumption enters through explicit, locally auditable choke points.
//! - Path explosion fails closed instead of silently dropping paths.

use std::collections::{HashMap, HashSet};

use buri_diagnostics::diagnostics::{Diagnostic, Diagnostics, FileId, Span};
use buri_semantics::compiler::semantics::resolve::Checked;
use buri_semantics::compiler::semantics::types::{ConstId, FieldId, FnId, Prim, TyConId};
use buri_syntax::parsing::tree::RecurseDir;

use crate::cert::{Fact, Term};
use crate::cycles::CycleAnalysis;
use crate::domain::State;
use crate::ir::{
    FileSystemOperation, KnownOperation, ListOperation, MapOperation, OptionOperation,
    PathOperation, ResultOperation, StringOperation, VariableId, VerificationCallee,
    VerificationClause, VerificationConstant, VerificationExpression, VerificationExpressionKind,
    VerificationFunction, VerificationLiteral, VerificationPattern, VerificationPatternKind,
    VerificationPrimitiveOperator, VerificationProgram, VerificationTryKind, VerificationType,
    VerificationUnaryOperator,
};
use crate::on_crash::{CrashReturnKind, DurabilityState, DurabilitySummary};
use crate::report::{Executability, ObligationRecord, ObligationStatus, VerificationReport};

/// Maximum number of paths tracked simultaneously before failing closed.
const MAX_PATHS: usize = 64;

/// Immutable mapping from IR [`VariableId`] to solver [`Term`].
#[derive(Clone, Debug, Default)]
pub struct Environment {
    bindings: HashMap<VariableId, Term>,
}

impl Environment {
    pub fn get(&self, variable: VariableId) -> Option<&Term> {
        self.bindings.get(&variable)
    }

    pub fn with(&self, variable: VariableId, term: Term) -> Environment {
        let mut next = self.clone();
        next.bindings.insert(variable, term);
        next
    }
}

/// Immutable evaluation scope — eliminates ambient mutable `old_subst` leaks.
#[derive(Clone, Copy)]
pub struct EvaluationScope<'a> {
    pub current: &'a Environment,
    pub entry: Option<&'a Environment>,
}

impl<'a> EvaluationScope<'a> {
    pub fn new(current: &'a Environment, entry: Option<&'a Environment>) -> EvaluationScope<'a> {
        EvaluationScope { current, entry }
    }

    pub fn in_entry(&self) -> Option<EvaluationScope<'a>> {
        self.entry.map(|entry| EvaluationScope {
            current: entry,
            entry: Some(entry),
        })
    }
}

/// An assumed universal quantifier carried on a symbolic path.
#[derive(Clone)]
struct AssumedForall {
    variable: VariableId,
    variable_type: VerificationType,
    condition: Option<VerificationExpression>,
    body: VerificationExpression,
    environment: Environment,
}

/// Finite frame axioms recorded by modeled collection updates on a path.
/// Instantiated only on explicit skolemized `forall` variables and lookup indices/keys.
#[derive(Clone)]
enum CollectionFrame {
    /// `new_list = old_list.push(val)`:
    /// for every `i` with `0 <= i < old_len`, `at(new_list, i) == at(old_list, i)`.
    ListPush {
        old_list: Term,
        new_list: Term,
        old_len: Term,
    },
    /// `result = lhs.concat(ctx, rhs)`:
    /// - `0 <= i < lhs_len => at(result, i) == at(lhs, i)`
    /// - `0 <= i < rhs_len => at(result, lhs_len + i) == at(rhs, i)`
    /// - `lhs_len <= j < lhs_len + rhs_len => at(result, j) == at(rhs, j - lhs_len)`
    ListConcat {
        lhs: Term,
        rhs: Term,
        result: Term,
        lhs_len: Term,
        rhs_len: Term,
    },
    /// `new_map = old_map.insert(key, val)` or `old_map.remove(key)` (with structural key equality):
    /// for every `k` with `k != updated_key`, `map_get(new_map, k) == map_get(old_map, k)`.
    MapUpdate {
        old_map: Term,
        new_map: Term,
        updated_key: Term,
    },
}

/// Maximum number of lazy disjunction case splits per proof obligation
/// (`2^MAX_DISJUNCTION_SPLITS = 16` local solver branches, never multiplying
/// the function's symbolic execution paths).
const MAX_DISJUNCTION_SPLITS: usize = 4;

/// An unresolved disjunction (`left || right`) assumed from a verified callee's
/// `ensures` clause. Discharged lazily via unit resolution or bounded local case
/// splitting only when a downstream proof obligation actually needs it.
#[derive(Clone)]
struct AssumedDisjunction {
    left: VerificationExpression,
    right: VerificationExpression,
    environment: Environment,
    entry_environment: Environment,
}

/// Path state during symbolic execution of one function or constant.
#[derive(Clone)]
struct PathState {
    solver: State,
    environment: Environment,
    durability: DurabilityState,
    assumed_foralls: Vec<AssumedForall>,
    collection_frames: Vec<CollectionFrame>,
    assumed_disjunctions: Vec<AssumedDisjunction>,
    incomplete_assumptions: bool,
    saw_unsupported: bool,
    over_approximated: bool,
}

/// Bounded path collection that tracks truncation explicitly (fail closed).
struct BoundedPaths {
    paths: Vec<(PathState, Term)>,
    truncated: bool,
}

impl BoundedPaths {
    fn single(state: PathState, value: Term) -> BoundedPaths {
        BoundedPaths {
            paths: vec![(state, value)],
            truncated: false,
        }
    }

    fn empty() -> BoundedPaths {
        BoundedPaths {
            paths: Vec::new(),
            truncated: false,
        }
    }

    fn push(&mut self, state: PathState, value: Term) {
        match self.paths.len() < MAX_PATHS {
            true => self.paths.push((state, value)),
            false => self.truncated = true,
        }
    }

    fn extend_from(&mut self, other: BoundedPaths) {
        self.truncated |= other.truncated;
        for (state, value) in other.paths {
            self.push(state, value);
        }
    }
}

/// Exact representable `[min, max]` range for integer primitives supported in `i128`.
/// Returns `None` for `U128` (exceeds `i128::MAX`) and non-integers (fail closed).
pub fn integer_range(prim: Prim) -> Option<(i128, i128)> {
    Some(match prim {
        Prim::I8 => (i8::MIN as i128, i8::MAX as i128),
        Prim::I16 => (i16::MIN as i128, i16::MAX as i128),
        Prim::I32 => (i32::MIN as i128, i32::MAX as i128),
        Prim::I64 => (i64::MIN as i128, i64::MAX as i128),
        Prim::I128 => (i128::MIN, i128::MAX),
        Prim::U8 => (0, u8::MAX as i128),
        Prim::U16 => (0, u16::MAX as i128),
        Prim::U32 => (0, u32::MAX as i128),
        Prim::U64 => (0, u64::MAX as i128),
        Prim::U128
        | Prim::F32
        | Prim::F64
        | Prim::Bool
        | Prim::Char
        | Prim::Str
        | Prim::Template => {
            return None;
        }
    })
}

/// Verify every function and constant in `program` belonging to `files` (or all if `files` is `None`).
pub fn verify_program(
    program: &VerificationProgram,
    checked: &Checked,
    files: Option<&[FileId]>,
    diagnostics: &mut Diagnostics,
) -> VerificationReport {
    verify_program_with_cache(program, checked, files, None, diagnostics)
}

/// Verify `program` with an optional dev-only [`crate::cache::VerifyCache`].
pub fn verify_program_with_cache(
    program: &VerificationProgram,
    checked: &Checked,
    files: Option<&[FileId]>,
    cache: Option<&mut crate::cache::VerifyCache>,
    diagnostics: &mut Diagnostics,
) -> VerificationReport {
    verify_program_with_cache_and_untrusted(program, checked, files, cache, None, diagnostics)
}

/// Verify `program` with optional dev cache and cross-unit `untrusted_callees`
/// (`(FileId, fn_name)`) so failed or truncated upstream callees cannot be
/// assumed or cached as `Proved` in downstream units.
pub fn verify_program_with_cache_and_untrusted(
    program: &VerificationProgram,
    checked: &Checked,
    files: Option<&[FileId]>,
    mut cache: Option<&mut crate::cache::VerifyCache>,
    mut cross_unit_untrusted: Option<&mut HashSet<(FileId, String)>>,
    diagnostics: &mut Diagnostics,
) -> VerificationReport {
    let cycles = CycleAnalysis::analyze(program, checked);
    let option_con = checked.option_module.and_then(|m| {
        checked
            .tables
            .tycons
            .entries()
            .find(|(_, t)| t.module == m && t.name == "Option")
            .map(|(id, _)| id)
    });
    let result_con = checked.result_module.and_then(|m| {
        checked
            .tables
            .tycons
            .entries()
            .find(|(_, t)| t.module == m && t.name == "Result")
            .map(|(id, _)| id)
    });
    let durability_summary = DurabilitySummary::compute(program, result_con);
    let mut report = VerificationReport::default();

    let mut untrusted_callees: HashSet<FnId> = HashSet::new();
    for err in &cycles.errors {
        untrusted_callees.insert(err.function);
        match (
            program.functions.get(&err.function),
            cross_unit_untrusted.as_deref_mut(),
        ) {
            (Some(f), Some(cu)) => {
                cu.insert((f.span.file, f.name.clone()));
            }
            _ => {}
        }
        match files.is_none_or(|fs| fs.contains(&err.span.file)) {
            true => {
                emit_failure(diagnostics, err.span, &err.message, None);
                report.obligations.push(ObligationRecord {
                    item: program
                        .functions
                        .get(&err.function)
                        .map(|f| f.name.clone())
                        .unwrap_or_default(),
                    kind: "decreases",
                    label: err.message.clone(),
                    engine: "builtin",
                    status: ObligationStatus::Refuted,
                    executability: Executability::ProofOnly,
                    span: err.span,
                    counterexample: None,
                    assumptions: Vec::new(),
                });
            }
            false => {}
        }
    }

    // Seed local `untrusted_callees` from any cross-unit failed/truncated functions.
    match cross_unit_untrusted.as_deref() {
        Some(cu) => {
            for (&fid, func) in &program.functions {
                match cu.contains(&(func.span.file, func.name.clone())) {
                    true => {
                        untrusted_callees.insert(fid);
                    }
                    false => {}
                }
            }
        }
        None => {}
    }

    for &function_id in &cycles.verification_order {
        let func = match program.functions.get(&function_id) {
            Some(func) => func,
            None => continue,
        };
        if !func.needs_verification {
            continue;
        }
        if let Some(fs) = files {
            if !fs.contains(&func.span.file) {
                continue;
            }
        }
        let has_cycle_err = untrusted_callees.contains(&function_id);
        let digest = match (cache.as_ref(), has_cycle_err) {
            (Some(_), false) => Some(crate::cache::function_digest(program, function_id)),
            _ => None,
        };
        match (cache.as_deref(), digest.as_deref()) {
            (Some(c), Some(d)) => match c.get(d) {
                Some(cached) => {
                    report.obligations.extend(cached.iter().cloned());
                    continue;
                }
                None => {}
            },
            _ => {}
        }
        let mut verifier = FunctionVerifier::new(
            program,
            &cycles,
            &durability_summary,
            &untrusted_callees,
            Some(function_id),
            &func.name,
            option_con,
            result_con,
        );
        verifier.verify_function(func, diagnostics);
        let had_failure = verifier.had_failure;
        let obligations = verifier.obligations;
        match had_failure {
            true => {
                untrusted_callees.insert(function_id);
                match cross_unit_untrusted.as_deref_mut() {
                    Some(cu) => {
                        cu.insert((func.span.file, func.name.clone()));
                    }
                    None => {}
                }
            }
            false => match (has_cycle_err, cache.as_deref_mut(), digest) {
                (false, Some(c), Some(d)) => {
                    c.insert(d, obligations.clone());
                }
                _ => {}
            },
        }
        report.obligations.extend(obligations);
    }

    for (&const_id, constant) in &program.constants {
        match constant.needs_verification {
            true => {}
            false => continue,
        }
        match files {
            Some(fs) => match fs.contains(&constant.span.file) {
                true => {}
                false => continue,
            },
            None => {}
        }
        let digest = cache
            .as_ref()
            .map(|_| crate::cache::constant_digest(program, const_id));
        match (cache.as_deref(), digest.as_deref()) {
            (Some(c), Some(d)) => match c.get(d) {
                Some(cached) => {
                    report.obligations.extend(cached.iter().cloned());
                    continue;
                }
                None => {}
            },
            _ => {}
        }
        let mut verifier = FunctionVerifier::new(
            program,
            &cycles,
            &durability_summary,
            &untrusted_callees,
            None,
            &constant.name,
            option_con,
            result_con,
        );
        verifier.verify_constant(const_id, constant, diagnostics);
        match (verifier.had_failure, cache.as_deref_mut(), digest) {
            (false, Some(c), Some(d)) => {
                c.insert(d, verifier.obligations.clone());
            }
            _ => {}
        }
        report.obligations.extend(verifier.obligations);
    }

    report
        .obligations
        .extend(crate::refinement::verify_refinements(
            program,
            &cycles,
            files,
            diagnostics,
        ));

    let expected = crate::report::expected_obligations(program, files);
    report.reconcile_inventory(&expected, diagnostics);

    report
}

/// Fixed `Term::App` function-symbol tags (well-separated ranges so symbols never collide).
const SYMBOL_LEN: u32 = 1;
const SYMBOL_STR_LEN: u32 = 2;
const SYMBOL_AT: u32 = 3;
const SYMBOL_TAG: u32 = 4;
const SYMBOL_PATH_PARENT: u32 = 5;
const SYMBOL_OPTION_WITH_DEFAULT: u32 = 6;
const SYMBOL_MAP_GET: u32 = 7;
const SYMBOL_TUPLE_BASE: u32 = 0x1000_0000;
const SYMBOL_FIELD_BASE: u32 = 0x2000_0000;
const SYMBOL_ENUM_BASE: u32 = 0x4000_0000;
const SYMBOL_FN_BASE: u32 = 0x5000_0000;
const SYMBOL_ENUM_CTOR_BASE: u32 = 0x6000_0000;
const VAR_CONST_BASE: u32 = 0x8000_0000;
const VAR_SKOLEM_BASE: u32 = 0xC000_0000;

fn tuple_symbol(index: usize) -> u32 {
    SYMBOL_TUPLE_BASE.saturating_add(index as u32)
}

fn field_symbol(constructor: TyConId, field_index: FieldId) -> u32 {
    SYMBOL_FIELD_BASE
        .saturating_add((constructor.index() as u32).wrapping_mul(1024))
        .saturating_add(field_index.index() as u32)
}

fn enum_symbol(constructor: TyConId, variant_tag: usize, field_index: usize) -> u32 {
    SYMBOL_ENUM_BASE
        .saturating_add((constructor.index() as u32).wrapping_mul(4096))
        .saturating_add((variant_tag as u32).wrapping_mul(64))
        .saturating_add(field_index as u32)
}

fn enum_ctor_symbol(constructor: TyConId, variant_tag: usize) -> u32 {
    SYMBOL_ENUM_CTOR_BASE
        .saturating_add((constructor.index() as u32).wrapping_mul(256))
        .saturating_add(variant_tag as u32)
}

fn fn_symbol(fn_id: FnId) -> u32 {
    SYMBOL_FN_BASE.saturating_add(fn_id.index() as u32)
}

fn assume_bool(solver: &mut State, term: Term, truth: bool) {
    match truth {
        true => {
            solver.assume(Fact::BoolTrue(term.clone()));
            solver.assume(Fact::Eq(term, Term::Const(1)));
        }
        false => {
            solver.assume(Fact::BoolFalse(term.clone()));
            solver.assume(Fact::Eq(term, Term::Const(0)));
        }
    }
}

fn const_var(const_id: ConstId) -> Term {
    Term::Var(VAR_CONST_BASE.saturating_add(const_id.index() as u32))
}

struct FunctionVerifier<'a> {
    program: &'a VerificationProgram,
    cycles: &'a CycleAnalysis,
    durability_summary: &'a DurabilitySummary,
    untrusted_callees: &'a HashSet<FnId>,
    current_function: Option<FnId>,
    item_name: String,
    option_con: Option<TyConId>,
    result_con: Option<TyConId>,
    next_symbol: u32,
    term_names: HashMap<Term, String>,
    obligations: Vec<ObligationRecord>,
    had_failure: bool,
    lambda_dirty_early_exit: bool,
    eval_steps: u64,
    max_eval_steps: u64,
    deadline: Option<std::time::Instant>,
    budget_exceeded: Option<Span>,
}

impl<'a> FunctionVerifier<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        program: &'a VerificationProgram,
        cycles: &'a CycleAnalysis,
        durability_summary: &'a DurabilitySummary,
        untrusted_callees: &'a HashSet<FnId>,
        current_function: Option<FnId>,
        item_name: &str,
        option_con: Option<TyConId>,
        result_con: Option<TyConId>,
    ) -> FunctionVerifier<'a> {
        let max_eval_steps = std::env::var("BURI_VERIFY_MAX_STEPS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(50_000);
        let deadline = std::env::var("BURI_VERIFY_TIMEOUT_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map(|ms| std::time::Instant::now() + std::time::Duration::from_millis(ms));
        FunctionVerifier {
            program,
            cycles,
            durability_summary,
            untrusted_callees,
            current_function,
            item_name: item_name.to_string(),
            option_con,
            result_con,
            next_symbol: 1,
            term_names: HashMap::new(),
            obligations: Vec::new(),
            had_failure: false,
            lambda_dirty_early_exit: false,
            eval_steps: 0,
            max_eval_steps,
            deadline,
            budget_exceeded: None,
        }
    }

    fn check_budget(&mut self, span: Span) -> bool {
        self.eval_steps = self.eval_steps.saturating_add(1);
        let over = self.budget_exceeded.is_some()
            | (self.eval_steps > self.max_eval_steps)
            | self
                .deadline
                .is_some_and(|d| std::time::Instant::now() >= d);
        match (over, self.budget_exceeded.is_none()) {
            (true, true) => {
                self.budget_exceeded = Some(span);
                true
            }
            (true, false) => true,
            (false, _) => false,
        }
    }

    fn fresh_term(&mut self, prefix: &str) -> Term {
        let id = self.next_symbol;
        self.next_symbol = self.next_symbol.saturating_add(1);
        let term = Term::Var(id);
        self.term_names
            .insert(term.clone(), format!("{prefix}_{id}"));
        term
    }

    fn record_pass(&mut self, label: &str, name: Option<&str>, span: Span) {
        self.obligations.push(ObligationRecord {
            item: self.item_name.clone(),
            kind: "contract",
            label: name.unwrap_or(label).to_string(),
            engine: "builtin",
            status: ObligationStatus::Proved,
            executability: Executability::Executable,
            span,
            counterexample: None,
            assumptions: Vec::new(),
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn record_fail_for_path(
        &mut self,
        diagnostics: &mut Diagnostics,
        span: Span,
        label: &str,
        name: Option<&str>,
        counterexample: Option<String>,
        saw_unsupported: bool,
        over_approximated: bool,
    ) {
        let (status, cex) = match (saw_unsupported, over_approximated, counterexample) {
            (true, _, _) => (ObligationStatus::Unsupported, None),
            (false, true, _) => (ObligationStatus::Unknown, None),
            (false, false, Some(witness)) => (ObligationStatus::Refuted, Some(witness)),
            (false, false, None) => (ObligationStatus::Unknown, None),
        };
        self.record_fail_with_status(diagnostics, span, label, name, cex, status);
    }

    fn record_fail(
        &mut self,
        diagnostics: &mut Diagnostics,
        span: Span,
        label: &str,
        name: Option<&str>,
        counterexample: Option<String>,
    ) {
        self.record_fail_for_path(diagnostics, span, label, name, counterexample, false, false);
    }

    fn record_fail_with_status(
        &mut self,
        diagnostics: &mut Diagnostics,
        span: Span,
        label: &str,
        name: Option<&str>,
        counterexample: Option<String>,
        status: ObligationStatus,
    ) {
        self.had_failure = true;
        emit_failure(diagnostics, span, label, counterexample.as_deref());
        self.obligations.push(ObligationRecord {
            item: self.item_name.clone(),
            kind: "contract",
            label: name.unwrap_or(label).to_string(),
            engine: "builtin",
            status,
            executability: Executability::Executable,
            span,
            counterexample,
            assumptions: Vec::new(),
        });
    }

    fn verify_function(&mut self, func: &VerificationFunction, diagnostics: &mut Diagnostics) {
        // Trait `impl` methods cannot declare `requires` (generic callers cannot check them).
        match (func.is_trait_implementation, func.requires.is_empty()) {
            (true, false) => {
                for req in &func.requires {
                    self.record_fail_with_status(
                        diagnostics,
                        req.span,
                        &format!(
                            "trait `impl` method `{}` cannot declare `requires`",
                            func.name
                        ),
                        req.name.as_deref(),
                        None,
                        ObligationStatus::Unsupported,
                    );
                }
                return;
            }
            _ => {}
        }

        let Some(body) = &func.body else {
            // Bodyless functions outside stdlib (e.g. platform.buri JS/FFI) cannot
            // declare unverified `ensures` or `onCrash`.
            match func.is_stdlib {
                false => {
                    for ens in &func.ensures {
                        self.record_fail(
                            diagnostics,
                            ens.span,
                            &format!(
                                "bodyless function `{}` cannot declare unverified `ensures`",
                                func.name
                            ),
                            ens.name.as_deref(),
                            None,
                        );
                    }
                    for oc in &func.on_crash {
                        self.record_fail(
                            diagnostics,
                            oc.span,
                            &format!(
                                "bodyless function `{}` cannot declare unverified `onCrash`",
                                func.name
                            ),
                            oc.name.as_deref(),
                            None,
                        );
                    }
                }
                true => {}
            }
            return;
        };

        let mut solver = State::new();
        let mut entry_env = Environment::default();
        let mut assumed_disjunctions = Vec::new();
        let mut incomplete_assumptions = false;

        for &param_var in &func.parameters {
            let local_info = func.locals.iter().find(|l| l.id == param_var);
            let name = local_info.map(|l| l.name.as_str()).unwrap_or("param");
            let term = self.fresh_term(name);
            self.term_names.insert(term.clone(), name.to_string());
            match local_info {
                Some(info) => match self.assume_type_invariants(
                    &mut solver,
                    &mut assumed_disjunctions,
                    &term,
                    &info.type_,
                ) {
                    true => {}
                    false => incomplete_assumptions = true,
                },
                None => {}
            }
            entry_env = entry_env.with(param_var, term);
        }

        // Assume this function's own `requires` clauses at entry.
        let mut assumed_foralls = Vec::new();
        for req in &func.requires {
            match self.assume_callee_predicate(
                &mut solver,
                &mut assumed_disjunctions,
                &req.expression,
                &entry_env,
                &entry_env,
            ) {
                true => {}
                false => incomplete_assumptions = true,
            }
            collect_assumed_foralls(&req.expression, &entry_env, &mut assumed_foralls);
        }

        let initial_state = PathState {
            solver,
            environment: entry_env.clone(),
            durability: DurabilityState::default(),
            assumed_foralls,
            collection_frames: Vec::new(),
            assumed_disjunctions,
            incomplete_assumptions,
            saw_unsupported: false,
            over_approximated: false,
        };

        crate::domain::note_verified_function();
        let results =
            self.eval_expression(body, initial_state, &entry_env, Some(func), diagnostics);
        let limit_label = format!(
            "path limit ({MAX_PATHS}) exceeded while verifying `{}`; simplify branching",
            func.name
        );
        match self.budget_exceeded {
            Some(active_span) => {
                let budget_label = format!(
                    "verification budget exceeded while verifying `{}` (steps: {})",
                    func.name, self.eval_steps
                );
                self.record_fail(diagnostics, active_span, &budget_label, None, None);
            }
            None => match results.truncated {
                true => {
                    self.record_fail(diagnostics, func.span, &limit_label, None, None);
                }
                false => {}
            },
        }

        // Verify `ensures` and struct `transition` clauses on every normal return path.
        let transition_plan = crate::transitions::plan_return_transitions(
            &func.return_type,
            self.program,
            self.option_con,
            self.result_con,
        );
        for unextractable_con in &transition_plan.unextractable {
            let sname = self
                .program
                .structs
                .get(unextractable_con)
                .map(|s| s.name.as_str())
                .unwrap_or("struct");
            self.record_fail(
                diagnostics,
                func.span,
                &format!(
                    "function `{}` returns transition-bearing struct `{sname}` inside an unextractable container",
                    func.name
                ),
                None,
                None,
            );
        }

        match results.paths.is_empty() {
            true => {
                for ens in &func.ensures {
                    match results.truncated {
                        true => self.record_fail_with_status(
                            diagnostics,
                            ens.span,
                            &format!("postcondition (`ensures`) of `{}` (truncated)", func.name),
                            ens.name.as_deref(),
                            None,
                            ObligationStatus::Unknown,
                        ),
                        false => self.obligations.push(ObligationRecord {
                            item: self.item_name.clone(),
                            kind: "contract",
                            label: ens.name.as_deref().unwrap_or("postcondition").to_string(),
                            engine: "builtin",
                            status: ObligationStatus::Proved,
                            executability: Executability::Executable,
                            span: ens.span,
                            counterexample: None,
                            assumptions: vec!["vacuous:no_reachable_return_path".to_string()],
                        }),
                    }
                }
                for oc in &func.on_crash {
                    match results.truncated {
                        true => self.record_fail_with_status(
                            diagnostics,
                            oc.span,
                            &format!("crash contract (`onCrash`) of `{}` (truncated)", func.name),
                            oc.name.as_deref(),
                            None,
                            ObligationStatus::Unknown,
                        ),
                        false => self.obligations.push(ObligationRecord {
                            item: self.item_name.clone(),
                            kind: "contract",
                            label: oc.name.as_deref().unwrap_or("onCrash").to_string(),
                            engine: "builtin",
                            status: ObligationStatus::Proved,
                            executability: Executability::ProofOnly,
                            span: oc.span,
                            counterexample: None,
                            assumptions: vec!["vacuous:no_reachable_return_path".to_string()],
                        }),
                    }
                }
            }
            false => {}
        }

        for (mut path_state, return_term) in results.paths {
            self.assume_path_type_invariants(&mut path_state, &return_term, &func.return_type);
            let post_env = match func.return_variable {
                Some(ret_var) => entry_env.with(ret_var, return_term.clone()),
                None => entry_env.clone(),
            };
            let post_scope = EvaluationScope::new(&post_env, Some(&entry_env));
            for (idx, ens) in func.ensures.iter().enumerate() {
                let label = format!("postcondition (`ensures[{idx}]`) of `{}`", func.name);
                self.prove_clause_with_foralls(
                    &path_state.solver,
                    &path_state.assumed_foralls,
                    &path_state.collection_frames,
                    &path_state.assumed_disjunctions,
                    path_state.incomplete_assumptions,
                    path_state.saw_unsupported,
                    path_state.over_approximated,
                    ens,
                    post_scope,
                    &label,
                    diagnostics,
                );
            }
            if !func.on_crash.is_empty() {
                let ret_kind =
                    self.classify_crash_return(&func.return_type, &return_term, &path_state.solver);
                self.check_on_crash_clauses(
                    func,
                    &path_state,
                    ret_kind,
                    &return_term,
                    post_scope,
                    diagnostics,
                );
            }
            for extraction in &transition_plan.extractions {
                self.check_return_transition(
                    &path_state.solver,
                    extraction,
                    &return_term,
                    func,
                    &entry_env,
                    diagnostics,
                );
            }
        }
        match results.truncated {
            true => self.propagate_path_truncation(&limit_label, func.span),
            false => {}
        }
    }

    /// When symbolic execution hit `MAX_PATHS`, append an `Unknown` omitted-path
    /// record for every distinct obligation checked on this item so `report.rs`
    /// never aggregates partial coverage as `Proved` (while preserving explored
    /// per-path diagnostics and letting any concrete `Refuted` counterexample win).
    fn propagate_path_truncation(&mut self, limit_label: &str, limit_span: Span) {
        let mut seen: Vec<(&'static str, String, Span, Executability)> = Vec::new();
        for ob in &self.obligations {
            match (ob.span == limit_span, ob.label == limit_label) {
                (true, true) => continue,
                _ => {}
            }
            let key = (ob.kind, ob.label.clone(), ob.span, ob.executability);
            match seen.contains(&key) {
                true => {}
                false => seen.push(key),
            }
        }
        for (kind, label, span, executability) in seen {
            self.obligations.push(ObligationRecord {
                item: self.item_name.clone(),
                kind,
                label,
                engine: "builtin",
                status: ObligationStatus::Unknown,
                executability,
                span,
                counterexample: None,
                assumptions: vec!["path_limit_exceeded".to_string()],
            });
        }
    }

    fn check_return_transition(
        &mut self,
        solver: &State,
        extraction: &crate::transitions::ReturnExtraction,
        return_term: &Term,
        func: &VerificationFunction,
        entry_env: &Environment,
        diagnostics: &mut Diagnostics,
    ) {
        let (target_con, extracted_term, guards) = crate::transitions::extract_return_term(
            extraction,
            return_term,
            tuple_symbol,
            enum_symbol,
            SYMBOL_TAG,
        );
        let struct_info = match self.program.structs.get(&target_con) {
            Some(struct_info) => struct_info,
            None => return,
        };
        let self_var = match struct_info.self_variable {
            Some(self_var) => self_var,
            None => return,
        };
        // Collect all input parameters of type `target_con`.
        let matching_params: Vec<Term> = func
            .parameters
            .iter()
            .filter_map(|&param_var| {
                let local = func.locals.iter().find(|l| l.id == param_var)?;
                match &local.type_ {
                    VerificationType::Constructed { constructor, .. } => {
                        match *constructor == target_con {
                            true => entry_env.get(param_var).cloned(),
                            false => None,
                        }
                    }
                    VerificationType::Primitive(_)
                    | VerificationType::Parameter(_)
                    | VerificationType::Tuple(_)
                    | VerificationType::Array(_)
                    | VerificationType::Function { .. }
                    | VerificationType::Context { .. }
                    | VerificationType::Unit
                    | VerificationType::SelfType
                    | VerificationType::Unknown => None,
                }
            })
            .collect();
        match matching_params.is_empty() {
            true => {
                // If `target_con` appears wrapped inside any parameter (tuple, Option,
                // list, wrapper struct, or enum), do NOT misclassify as a constructor:
                // fail closed instead of silently skipping transition checks.
                let wrapped_param = func.parameters.iter().any(|&param_var| {
                    func.locals
                        .iter()
                        .find(|l| l.id == param_var)
                        .is_some_and(|local| {
                            crate::transitions::type_contains_tycon(
                                &local.type_,
                                target_con,
                                self.program,
                            )
                        })
                });
                match wrapped_param {
                    true => {
                        for (idx, clause) in struct_info.transitions.iter().enumerate() {
                            let label = format!(
                                "transition[{idx}] of `{}` in `{}` (input passed inside wrapper parameter)",
                                struct_info.name, func.name
                            );
                            self.record_fail(
                                diagnostics,
                                clause.span,
                                &label,
                                clause.name.as_deref(),
                                None,
                            );
                        }
                    }
                    false => {}
                }
                return;
            }
            false => {}
        }
        let mut guarded_solver = solver.clone();
        for g in guards {
            guarded_solver.assume(g);
        }
        match guarded_solver.is_contradictory() {
            true => return,
            false => {}
        }
        let extracted_term = guarded_solver
            .equal_var(&extracted_term)
            .unwrap_or(extracted_term);
        // Existential across matching input parameters OUTSIDE universal across clauses:
        // ∃ old_term ∈ matching_params. ∀ clause ∈ struct_info.transitions. clause(old_term, ret)
        let satisfied_by_some_param = matching_params.iter().any(|old_term| {
            struct_info.transitions.iter().all(|clause| {
                let old_env = Environment::default().with(self_var, old_term.clone());
                let cur_env = Environment::default().with(self_var, extracted_term.clone());
                let scope = EvaluationScope::new(&cur_env, Some(&old_env));
                self.prove_predicate(&guarded_solver, &clause.expression, scope)
            })
        });
        for (idx, clause) in struct_info.transitions.iter().enumerate() {
            let label = format!(
                "transition[{idx}] of `{}` in `{}`",
                struct_info.name, func.name
            );
            if satisfied_by_some_param {
                self.record_pass(&label, clause.name.as_deref(), clause.span);
            } else {
                self.record_fail(
                    diagnostics,
                    clause.span,
                    &label,
                    clause.name.as_deref(),
                    None,
                );
            }
        }
    }

    fn classify_crash_return(
        &self,
        return_type: &VerificationType,
        return_term: &Term,
        solver: &State,
    ) -> CrashReturnKind {
        match return_type {
            VerificationType::Constructed { constructor, .. } => {
                match self.result_con == Some(*constructor) {
                    true => {}
                    false => return CrashReturnKind::NonResult,
                }
            }
            VerificationType::Primitive(_)
            | VerificationType::Parameter(_)
            | VerificationType::Tuple(_)
            | VerificationType::Array(_)
            | VerificationType::Function { .. }
            | VerificationType::Context { .. }
            | VerificationType::Unit
            | VerificationType::SelfType
            | VerificationType::Unknown => return CrashReturnKind::NonResult,
        }
        let tag = Term::App(SYMBOL_TAG, vec![return_term.clone()]);
        match solver.prove(&Fact::Eq(tag, Term::Const(1))) {
            Some(_) => CrashReturnKind::ResultErr,
            None => CrashReturnKind::ResultOkOrUnknown,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_on_crash_clauses(
        &mut self,
        func: &VerificationFunction,
        ps: &PathState,
        ret_kind: CrashReturnKind,
        return_term: &Term,
        post_scope: EvaluationScope<'_>,
        diagnostics: &mut Diagnostics,
    ) {
        let durable_ok = ps
            .durability
            .is_durable_at_exit(ret_kind, return_term, &ps.solver);
        for oc in &func.on_crash {
            if !durable_ok {
                let label = format!(
                    "`onCrash` durability of `{}`: unsynced filesystem write may be lost or partial on crash",
                    func.name
                );
                self.record_fail_for_path(
                    diagnostics,
                    oc.span,
                    &label,
                    oc.name.as_deref(),
                    None,
                    ps.saw_unsupported,
                    ps.over_approximated,
                );
            } else {
                let label = format!("`onCrash` obligation of `{}`", func.name);
                self.prove_clause_with_foralls(
                    &ps.solver,
                    &ps.assumed_foralls,
                    &ps.collection_frames,
                    &ps.assumed_disjunctions,
                    ps.incomplete_assumptions,
                    ps.saw_unsupported,
                    ps.over_approximated,
                    oc,
                    post_scope,
                    &label,
                    diagnostics,
                );
            }
        }
    }

    fn pattern_matches_result_ok(&self, pattern: &VerificationPattern) -> bool {
        match &pattern.kind {
            VerificationPatternKind::Variant {
                constructor,
                variant_tag,
                ..
            } => self.result_con == Some(*constructor) && variant_tag.index() == 0,
            VerificationPatternKind::Bind {
                subpattern: Some(sub),
                ..
            } => self.pattern_matches_result_ok(sub),
            VerificationPatternKind::Or(alts) => match alts.is_empty() {
                true => false,
                false => alts.iter().all(|p| self.pattern_matches_result_ok(p)),
            },
            VerificationPatternKind::Wildcard
            | VerificationPatternKind::Bind {
                subpattern: None, ..
            }
            | VerificationPatternKind::Literal(_)
            | VerificationPatternKind::Tuple(_)
            | VerificationPatternKind::Struct { .. }
            | VerificationPatternKind::Array { .. }
            | VerificationPatternKind::Unsupported { .. } => false,
        }
    }

    fn verify_constant(
        &mut self,
        _const_id: ConstId,
        constant: &VerificationConstant,
        diagnostics: &mut Diagnostics,
    ) {
        let initial_state = PathState {
            solver: State::new(),
            environment: Environment::default(),
            durability: DurabilityState::default(),
            assumed_foralls: Vec::new(),
            collection_frames: Vec::new(),
            assumed_disjunctions: Vec::new(),
            incomplete_assumptions: false,
            saw_unsupported: false,
            over_approximated: false,
        };
        let dummy_env = Environment::default();
        let results =
            self.eval_expression(&constant.body, initial_state, &dummy_env, None, diagnostics);
        let limit_label = format!(
            "path limit ({MAX_PATHS}) exceeded while verifying constant `{}`",
            constant.name
        );
        match self.budget_exceeded {
            Some(active_span) => {
                let budget_label = format!(
                    "verification budget exceeded while verifying constant `{}` (steps: {})",
                    constant.name, self.eval_steps
                );
                self.record_fail(diagnostics, active_span, &budget_label, None, None);
                self.propagate_path_truncation(&budget_label, active_span);
            }
            None => match results.truncated {
                true => {
                    self.record_fail(diagnostics, constant.span, &limit_label, None, None);
                    self.propagate_path_truncation(&limit_label, constant.span);
                }
                false => {}
            },
        }
    }

    /// Assume basic type and struct invariants onto `ps`, propagating
    /// `ps.incomplete_assumptions = true` whenever an invariant is unmodeled.
    fn assume_path_type_invariants(
        &mut self,
        ps: &mut PathState,
        term: &Term,
        ty: &VerificationType,
    ) {
        match self.assume_type_invariants(&mut ps.solver, &mut ps.assumed_disjunctions, term, ty) {
            true => {}
            false => ps.incomplete_assumptions = true,
        }
    }

    /// Choke point: assume basic type invariants (integer width range, array/string length >= 0,
    /// and struct invariants for record structs). Returns `false` if any struct invariant
    /// could not be modeled cleanly into `solver`.
    fn assume_type_invariants(
        &mut self,
        solver: &mut State,
        assumed_disjunctions: &mut Vec<AssumedDisjunction>,
        term: &Term,
        ty: &VerificationType,
    ) -> bool {
        match ty {
            VerificationType::Primitive(prim) => {
                if let Some((min_val, max_val)) = integer_range(*prim) {
                    solver.assume(Fact::Le(Term::Const(min_val), term.clone()));
                    solver.assume(Fact::Le(term.clone(), Term::Const(max_val)));
                } else if *prim == Prim::Str {
                    let len = Term::App(SYMBOL_STR_LEN, vec![term.clone()]);
                    solver.assume(Fact::Le(Term::Const(0), len));
                }
                true
            }
            VerificationType::Array(_) => {
                let len = Term::App(SYMBOL_LEN, vec![term.clone()]);
                solver.assume(Fact::Le(Term::Const(0), len.clone()));
                solver.assume(Fact::Le(len, Term::Const(i64::MAX as i128)));
                true
            }
            VerificationType::Constructed { constructor, .. } => {
                self.assume_struct_invariants(solver, assumed_disjunctions, term, *constructor)
            }
            VerificationType::Parameter(_)
            | VerificationType::Tuple(_)
            | VerificationType::Function { .. }
            | VerificationType::Context { .. }
            | VerificationType::Unit
            | VerificationType::SelfType
            | VerificationType::Unknown => true,
        }
    }

    fn assume_struct_invariants(
        &mut self,
        solver: &mut State,
        assumed_disjunctions: &mut Vec<AssumedDisjunction>,
        term: &Term,
        con_id: TyConId,
    ) -> bool {
        let Some(struct_info) = self.program.structs.get(&con_id) else {
            return true;
        };
        if struct_info.invariants.is_empty() {
            return true;
        }
        let self_var = match struct_info.self_variable {
            Some(self_var) => self_var,
            None => return true,
        };
        let env = Environment::default().with(self_var, term.clone());
        let mut all_modeled = true;
        for inv in &struct_info.invariants {
            match self.assume_callee_predicate(
                solver,
                assumed_disjunctions,
                &inv.expression,
                &env,
                &env,
            ) {
                true => {}
                false => all_modeled = false,
            }
        }
        all_modeled
    }

    /// Evaluate a [`VerificationExpression`] into bounded `(PathState, Term)` outcomes,
    /// checking arithmetic overflow, division/remainder safety, list bounds, struct
    /// invariants, and callee preconditions along every reachable path.
    fn eval_expression(
        &mut self,
        expr: &VerificationExpression,
        state: PathState,
        entry_env: &Environment,
        current_fn: Option<&VerificationFunction>,
        diagnostics: &mut Diagnostics,
    ) -> BoundedPaths {
        match self.check_budget(expr.span) {
            true => {
                return BoundedPaths {
                    paths: Vec::new(),
                    truncated: true,
                };
            }
            false => {}
        }
        match state.solver.is_contradictory() {
            true => return BoundedPaths::empty(),
            false => {}
        }
        match &expr.kind {
            VerificationExpressionKind::Literal(lit) => match self.literal_to_term(lit) {
                Some(term) => BoundedPaths::single(state, term),
                None => {
                    let mut next = state;
                    next.over_approximated = true;
                    let term = self.fresh_term("opaque_lit");
                    BoundedPaths::single(next, term)
                }
            },
            VerificationExpressionKind::Variable(var) => match state.environment.get(*var).cloned()
            {
                Some(term) => BoundedPaths::single(state, term),
                None => {
                    let mut next = state;
                    next.over_approximated = true;
                    let term = self.fresh_term("unbound");
                    BoundedPaths::single(next, term)
                }
            },
            VerificationExpressionKind::Constant(const_id) => {
                let term = const_var(*const_id);
                let mut next = state;
                self.assume_path_type_invariants(&mut next, &term, &expr.type_);
                BoundedPaths::single(next, term)
            }
            VerificationExpressionKind::Let {
                pattern,
                value,
                body,
            } => {
                let val_paths =
                    self.eval_expression(value, state, entry_env, current_fn, diagnostics);
                let mut out = BoundedPaths::empty();
                out.truncated |= val_paths.truncated;
                for (mut ps, val_term) in val_paths.paths {
                    self.bind_pattern(&mut ps, pattern, &val_term);
                    let body_paths =
                        self.eval_expression(body, ps, entry_env, current_fn, diagnostics);
                    out.extend_from(body_paths);
                }
                out
            }
            VerificationExpressionKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let cond_paths =
                    self.eval_expression(condition, state, entry_env, current_fn, diagnostics);
                let mut out = BoundedPaths::empty();
                out.truncated |= cond_paths.truncated;
                for (ps, cond_term) in cond_paths.paths {
                    // True branch
                    let mut then_ps = ps.clone();
                    assume_bool(&mut then_ps.solver, cond_term.clone(), true);
                    let scope = EvaluationScope::new(&then_ps.environment, Some(entry_env));
                    match self.assume_predicate(&mut then_ps.solver, condition, true, scope) {
                        true => {}
                        false => then_ps.incomplete_assumptions = true,
                    }
                    self.propagate_disjunctions(&mut then_ps);
                    if !then_ps.solver.is_contradictory() {
                        out.extend_from(self.eval_expression(
                            then_branch,
                            then_ps,
                            entry_env,
                            current_fn,
                            diagnostics,
                        ));
                    }
                    // False branch
                    let mut else_ps = ps;
                    assume_bool(&mut else_ps.solver, cond_term, false);
                    let scope = EvaluationScope::new(&else_ps.environment, Some(entry_env));
                    match self.assume_predicate(&mut else_ps.solver, condition, false, scope) {
                        true => {}
                        false => else_ps.incomplete_assumptions = true,
                    }
                    self.propagate_disjunctions(&mut else_ps);
                    if !else_ps.solver.is_contradictory() {
                        out.extend_from(self.eval_expression(
                            else_branch,
                            else_ps,
                            entry_env,
                            current_fn,
                            diagnostics,
                        ));
                    }
                }
                out
            }
            VerificationExpressionKind::And { left, right } => {
                let left_paths =
                    self.eval_expression(left, state, entry_env, current_fn, diagnostics);
                let mut out = BoundedPaths::empty();
                out.truncated |= left_paths.truncated;
                for (ps, left_term) in left_paths.paths {
                    // Short-circuit false
                    let mut false_ps = ps.clone();
                    assume_bool(&mut false_ps.solver, left_term.clone(), false);
                    let scope = EvaluationScope::new(&false_ps.environment, Some(entry_env));
                    match self.assume_predicate(&mut false_ps.solver, left, false, scope) {
                        true => {}
                        false => false_ps.incomplete_assumptions = true,
                    }
                    self.propagate_disjunctions(&mut false_ps);
                    if !false_ps.solver.is_contradictory() {
                        let f = self.fresh_term("and_false");
                        assume_bool(&mut false_ps.solver, f.clone(), false);
                        out.push(false_ps, f);
                    }
                    // Evaluate right when left is true
                    let mut true_ps = ps;
                    assume_bool(&mut true_ps.solver, left_term, true);
                    let scope = EvaluationScope::new(&true_ps.environment, Some(entry_env));
                    match self.assume_predicate(&mut true_ps.solver, left, true, scope) {
                        true => {}
                        false => true_ps.incomplete_assumptions = true,
                    }
                    self.propagate_disjunctions(&mut true_ps);
                    if !true_ps.solver.is_contradictory() {
                        out.extend_from(self.eval_expression(
                            right,
                            true_ps,
                            entry_env,
                            current_fn,
                            diagnostics,
                        ));
                    }
                }
                out
            }
            VerificationExpressionKind::Or { left, right } => {
                let left_paths =
                    self.eval_expression(left, state, entry_env, current_fn, diagnostics);
                let mut out = BoundedPaths::empty();
                out.truncated |= left_paths.truncated;
                for (ps, left_term) in left_paths.paths {
                    // Short-circuit true
                    let mut true_ps = ps.clone();
                    assume_bool(&mut true_ps.solver, left_term.clone(), true);
                    let scope = EvaluationScope::new(&true_ps.environment, Some(entry_env));
                    match self.assume_predicate(&mut true_ps.solver, left, true, scope) {
                        true => {}
                        false => true_ps.incomplete_assumptions = true,
                    }
                    self.propagate_disjunctions(&mut true_ps);
                    if !true_ps.solver.is_contradictory() {
                        let t = self.fresh_term("or_true");
                        assume_bool(&mut true_ps.solver, t.clone(), true);
                        out.push(true_ps, t);
                    }
                    // Evaluate right when left is false
                    let mut false_ps = ps;
                    assume_bool(&mut false_ps.solver, left_term, false);
                    let scope = EvaluationScope::new(&false_ps.environment, Some(entry_env));
                    match self.assume_predicate(&mut false_ps.solver, left, false, scope) {
                        true => {}
                        false => false_ps.incomplete_assumptions = true,
                    }
                    self.propagate_disjunctions(&mut false_ps);
                    if !false_ps.solver.is_contradictory() {
                        out.extend_from(self.eval_expression(
                            right,
                            false_ps,
                            entry_env,
                            current_fn,
                            diagnostics,
                        ));
                    }
                }
                out
            }
            VerificationExpressionKind::Unary { operator, operand } => {
                let op_paths =
                    self.eval_expression(operand, state, entry_env, current_fn, diagnostics);
                let mut out = BoundedPaths::empty();
                out.truncated |= op_paths.truncated;
                for (mut ps, arg_term) in op_paths.paths {
                    let result = match operator {
                        VerificationUnaryOperator::Negate => match &expr.type_ {
                            VerificationType::Primitive(Prim::F32 | Prim::F64 | Prim::U128) => {
                                ps.over_approximated = true;
                                self.fresh_term("neg_opaque")
                            }
                            VerificationType::Primitive(prim) => {
                                match integer_range(*prim) {
                                    Some((min_val, _)) => match min_val < 0 {
                                        true => {
                                            let goal =
                                                Fact::Ne(arg_term.clone(), Term::Const(min_val));
                                            self.check_fact(
                                                &ps,
                                                &goal,
                                                expr.span,
                                                "negation overflow check",
                                                diagnostics,
                                            );
                                        }
                                        false => {}
                                    },
                                    None => {}
                                }
                                Term::sub(Term::Const(0), arg_term)
                            }
                            VerificationType::Parameter(_)
                            | VerificationType::Tuple(_)
                            | VerificationType::Array(_)
                            | VerificationType::Constructed { .. }
                            | VerificationType::Function { .. }
                            | VerificationType::Context { .. }
                            | VerificationType::Unit
                            | VerificationType::SelfType
                            | VerificationType::Unknown => {
                                ps.over_approximated = true;
                                self.fresh_term("neg_opaque")
                            }
                        },
                        VerificationUnaryOperator::LogicalNot => {
                            let res = self.fresh_term("not");
                            match ps.solver.prove(&Fact::BoolTrue(arg_term.clone())) {
                                Some(_) => {
                                    ps.solver.assume(Fact::BoolFalse(res.clone()));
                                }
                                None => match ps.solver.prove(&Fact::BoolFalse(arg_term)) {
                                    Some(_) => {
                                        ps.solver.assume(Fact::BoolTrue(res.clone()));
                                    }
                                    None => {}
                                },
                            }
                            res
                        }
                        VerificationUnaryOperator::BitwiseNot => {
                            ps.over_approximated = true;
                            let res = self.fresh_term("bitnot");
                            self.assume_path_type_invariants(&mut ps, &res, &expr.type_);
                            res
                        }
                    };
                    out.push(ps, result);
                }
                out
            }
            VerificationExpressionKind::Primitive {
                operator,
                primitive,
                arguments,
            } => {
                match arguments.len() == 2 {
                    true => {}
                    false => {
                        let mut next = state;
                        next.over_approximated = true;
                        let res = self.fresh_term("prim");
                        return BoundedPaths::single(next, res);
                    }
                }
                let lhs_paths =
                    self.eval_expression(&arguments[0], state, entry_env, current_fn, diagnostics);
                let mut out = BoundedPaths::empty();
                out.truncated |= lhs_paths.truncated;
                for (ps_l, lhs_term) in lhs_paths.paths {
                    let rhs_paths = self.eval_expression(
                        &arguments[1],
                        ps_l,
                        entry_env,
                        current_fn,
                        diagnostics,
                    );
                    out.truncated |= rhs_paths.truncated;
                    for (mut ps, rhs_term) in rhs_paths.paths {
                        let res = self.eval_primitive_op(
                            *operator,
                            *primitive,
                            lhs_term.clone(),
                            rhs_term,
                            expr.span,
                            &mut ps,
                            diagnostics,
                        );
                        out.push(ps, res);
                    }
                }
                out
            }
            VerificationExpressionKind::Struct {
                constructor,
                fields,
                ..
            } => {
                let mut current_paths = vec![(state, Vec::with_capacity(fields.len()))];
                let mut truncated = false;
                for field_expr in fields {
                    let mut next_paths = Vec::new();
                    for (ps, vals) in current_paths {
                        let evaluated = self.eval_expression(
                            field_expr,
                            ps,
                            entry_env,
                            current_fn,
                            diagnostics,
                        );
                        truncated |= evaluated.truncated;
                        for (ps2, fval) in evaluated.paths {
                            match next_paths.len() < MAX_PATHS {
                                true => {
                                    let mut v = vals.clone();
                                    v.push(fval);
                                    next_paths.push((ps2, v));
                                }
                                false => {
                                    truncated = true;
                                }
                            }
                        }
                    }
                    current_paths = next_paths;
                }
                let mut out = BoundedPaths::empty();
                out.truncated = truncated;
                for (mut ps, field_terms) in current_paths {
                    let struct_term = self.fresh_term("struct");
                    for (idx, fterm) in field_terms.into_iter().enumerate() {
                        let proj =
                            field_term(struct_term.clone(), *constructor, FieldId::declared(idx));
                        ps.solver.assume(Fact::Eq(proj, fterm));
                    }
                    // Prove every struct invariant at construction.
                    match self.program.structs.get(constructor) {
                        Some(struct_info) => match struct_info.self_variable {
                            Some(self_var) => {
                                let inv_env =
                                    Environment::default().with(self_var, struct_term.clone());
                                let inv_scope = EvaluationScope::new(&inv_env, Some(&inv_env));
                                for inv in &struct_info.invariants {
                                    let label = format!("invariant of `{}`", struct_info.name);
                                    self.prove_clause_with_foralls(
                                        &ps.solver,
                                        &ps.assumed_foralls,
                                        &ps.collection_frames,
                                        &ps.assumed_disjunctions,
                                        ps.incomplete_assumptions,
                                        ps.saw_unsupported,
                                        ps.over_approximated,
                                        inv,
                                        inv_scope,
                                        &label,
                                        diagnostics,
                                    );
                                }
                            }
                            None => {}
                        },
                        None => {}
                    }
                    out.push(ps, struct_term);
                }
                out
            }
            VerificationExpressionKind::Field { base, field_index } => {
                let base_paths =
                    self.eval_expression(base, state, entry_env, current_fn, diagnostics);
                let mut out = BoundedPaths::empty();
                out.truncated |= base_paths.truncated;
                for (mut ps, base_term) in base_paths.paths {
                    let res = match &base.type_ {
                        VerificationType::Constructed { constructor, .. } => {
                            field_term(base_term, *constructor, *field_index)
                        }
                        VerificationType::Primitive(_)
                        | VerificationType::Parameter(_)
                        | VerificationType::Tuple(_)
                        | VerificationType::Array(_)
                        | VerificationType::Function { .. }
                        | VerificationType::Context { .. }
                        | VerificationType::Unit
                        | VerificationType::SelfType
                        | VerificationType::Unknown => {
                            ps.over_approximated = true;
                            self.fresh_term("field")
                        }
                    };
                    self.assume_path_type_invariants(&mut ps, &res, &expr.type_);
                    out.push(ps, res);
                }
                out
            }
            VerificationExpressionKind::Tuple(elements) => {
                let mut current_paths = vec![(state, Vec::with_capacity(elements.len()))];
                let mut truncated = false;
                for elem in elements {
                    let mut next_paths = Vec::new();
                    for (ps, vals) in current_paths {
                        let evaluated =
                            self.eval_expression(elem, ps, entry_env, current_fn, diagnostics);
                        truncated |= evaluated.truncated;
                        for (ps2, v) in evaluated.paths {
                            match next_paths.len() < MAX_PATHS {
                                true => {
                                    let mut next_v = vals.clone();
                                    next_v.push(v);
                                    next_paths.push((ps2, next_v));
                                }
                                false => {
                                    truncated = true;
                                }
                            }
                        }
                    }
                    current_paths = next_paths;
                }
                let mut out = BoundedPaths::empty();
                out.truncated = truncated;
                for (mut ps, elem_terms) in current_paths {
                    let tup = self.fresh_term("tuple");
                    for (idx, et) in elem_terms.into_iter().enumerate() {
                        let proj = Term::App(tuple_symbol(idx), vec![tup.clone()]);
                        ps.solver.assume(Fact::Eq(proj, et));
                    }
                    out.push(ps, tup);
                }
                out
            }
            VerificationExpressionKind::TupleIndex {
                base,
                element_index,
            } => {
                let base_paths =
                    self.eval_expression(base, state, entry_env, current_fn, diagnostics);
                let mut out = BoundedPaths::empty();
                out.truncated |= base_paths.truncated;
                for (mut ps, base_term) in base_paths.paths {
                    let res = Term::App(tuple_symbol(*element_index), vec![base_term]);
                    self.assume_path_type_invariants(&mut ps, &res, &expr.type_);
                    out.push(ps, res);
                }
                out
            }
            VerificationExpressionKind::Array { elements, .. } => {
                let mut current_paths: Vec<(PathState, Vec<Term>)> = vec![(state, Vec::new())];
                let mut truncated = false;
                for elem in elements {
                    let mut next_paths = Vec::new();
                    for (ps, elem_terms) in current_paths {
                        let evaluated =
                            self.eval_expression(elem, ps, entry_env, current_fn, diagnostics);
                        truncated |= evaluated.truncated;
                        for (ps2, elem_term) in evaluated.paths {
                            match next_paths.len() < MAX_PATHS {
                                true => {
                                    let mut terms = elem_terms.clone();
                                    terms.push(elem_term);
                                    next_paths.push((ps2, terms));
                                }
                                false => truncated = true,
                            }
                        }
                    }
                    current_paths = next_paths;
                }
                let mut out = BoundedPaths::empty();
                out.truncated = truncated;
                for (mut ps, elem_terms) in current_paths {
                    let arr = self.fresh_term("array");
                    let len = Term::App(SYMBOL_LEN, vec![arr.clone()]);
                    ps.solver
                        .assume(Fact::Eq(len, Term::Const(elements.len() as i128)));
                    for (idx, elem_term) in elem_terms.into_iter().enumerate() {
                        ps.solver.assume(Fact::Eq(
                            Term::App(SYMBOL_AT, vec![arr.clone(), Term::Const(idx as i128)]),
                            elem_term,
                        ));
                    }
                    out.push(ps, arr);
                }
                out
            }
            VerificationExpressionKind::Enum {
                constructor,
                variant_tag,
                fields,
                ..
            } => {
                let mut current_paths = vec![(state, Vec::with_capacity(fields.len()))];
                let mut truncated = false;
                for f in fields {
                    let mut next_paths = Vec::new();
                    for (ps, vals) in current_paths {
                        let evaluated =
                            self.eval_expression(f, ps, entry_env, current_fn, diagnostics);
                        truncated |= evaluated.truncated;
                        for (ps2, v) in evaluated.paths {
                            match next_paths.len() < MAX_PATHS {
                                true => {
                                    let mut next_v = vals.clone();
                                    next_v.push(v);
                                    next_paths.push((ps2, next_v));
                                }
                                false => {
                                    truncated = true;
                                }
                            }
                        }
                    }
                    current_paths = next_paths;
                }
                let mut out = BoundedPaths::empty();
                out.truncated = truncated;
                for (mut ps, field_terms) in current_paths {
                    let en = self.fresh_term("enum");
                    let tag = Term::App(SYMBOL_TAG, vec![en.clone()]);
                    ps.solver
                        .assume(Fact::Eq(tag, Term::Const(variant_tag.index() as i128)));
                    for (idx, ft) in field_terms.iter().enumerate() {
                        let proj = Term::App(
                            enum_symbol(*constructor, variant_tag.index(), idx),
                            vec![en.clone()],
                        );
                        ps.solver.assume(Fact::Eq(proj, ft.clone()));
                    }
                    let ctor = Term::App(
                        enum_ctor_symbol(*constructor, variant_tag.index()),
                        field_terms,
                    );
                    ps.solver.assume(Fact::Eq(en.clone(), ctor));
                    out.push(ps, en);
                }
                out
            }
            VerificationExpressionKind::Index { base, index, .. } => {
                // `xs[i]` returns `Option<T>` (never traps).
                let base_paths =
                    self.eval_expression(base, state, entry_env, current_fn, diagnostics);
                let mut out = BoundedPaths::empty();
                out.truncated |= base_paths.truncated;
                for (ps_b, _) in base_paths.paths {
                    let idx_paths =
                        self.eval_expression(index, ps_b, entry_env, current_fn, diagnostics);
                    out.truncated |= idx_paths.truncated;
                    for (mut ps, _) in idx_paths.paths {
                        ps.over_approximated = true;
                        let res = self.fresh_term("index_opt");
                        out.push(ps, res);
                    }
                }
                out
            }
            VerificationExpressionKind::Match { scrutinee, arms } => {
                let scrut_paths =
                    self.eval_expression(scrutinee, state, entry_env, current_fn, diagnostics);
                let mut out = BoundedPaths::empty();
                out.truncated |= scrut_paths.truncated;
                for (ps, scrut_term) in scrut_paths.paths {
                    let mut remaining_state = ps;
                    for arm in arms {
                        match remaining_state.solver.is_contradictory() {
                            true => break,
                            false => {}
                        }
                        let mut arm_ps = remaining_state.clone();
                        self.assume_pattern_matches(&mut arm_ps, &arm.pattern, &scrut_term);
                        match arm_ps.solver.is_contradictory() {
                            true => continue,
                            false => {}
                        }
                        if self.pattern_matches_result_ok(&arm.pattern) {
                            arm_ps
                                .durability
                                .discharge_sync_ok(&scrut_term, &arm_ps.solver);
                        }
                        if let Some(guard) = &arm.guard {
                            let guard_paths = self.eval_expression(
                                guard,
                                arm_ps,
                                entry_env,
                                current_fn,
                                diagnostics,
                            );
                            out.truncated |= guard_paths.truncated;
                            for (mut gps, gterm) in guard_paths.paths {
                                match gps.durability.is_dirty() {
                                    true => {
                                        // Side-effecting guard may execute even when it returns false
                                        // and falls through to subsequent arms.
                                        remaining_state.durability.mark_unknown_dirty();
                                    }
                                    false => {}
                                }
                                assume_bool(&mut gps.solver, gterm, true);
                                let scope = EvaluationScope::new(&gps.environment, Some(entry_env));
                                match self.assume_predicate(&mut gps.solver, guard, true, scope) {
                                    true => {}
                                    false => gps.incomplete_assumptions = true,
                                }
                                self.propagate_disjunctions(&mut gps);
                                match gps.solver.is_contradictory() {
                                    false => {
                                        out.extend_from(self.eval_expression(
                                            &arm.body,
                                            gps,
                                            entry_env,
                                            current_fn,
                                            diagnostics,
                                        ));
                                    }
                                    true => {}
                                }
                            }
                        } else {
                            out.extend_from(self.eval_expression(
                                &arm.body,
                                arm_ps,
                                entry_env,
                                current_fn,
                                diagnostics,
                            ));
                            // Only narrow `remaining_state` when the pattern has no guard.
                            self.assume_pattern_refuted(
                                &mut remaining_state.solver,
                                &arm.pattern,
                                &scrut_term,
                            );
                        }
                    }
                }
                out
            }
            VerificationExpressionKind::Try { base, kind } => {
                let base_paths =
                    self.eval_expression(base, state, entry_env, current_fn, diagnostics);
                let mut out = BoundedPaths::empty();
                out.truncated |= base_paths.truncated;
                for (ps, base_term) in base_paths.paths {
                    // Check `ensures` on early-return `.None`/`.Err` path if reachable.
                    let mut early_ps = ps.clone();
                    let tag = Term::App(SYMBOL_TAG, vec![base_term.clone()]);
                    let fail_tag = match kind {
                        VerificationTryKind::Option | VerificationTryKind::Result => 1,
                    };
                    early_ps
                        .solver
                        .assume(Fact::Eq(tag.clone(), Term::Const(fail_tag)));
                    match current_fn {
                        Some(cfn) => match (
                            early_ps.solver.is_contradictory(),
                            cfn.ensures.is_empty(),
                            cfn.on_crash.is_empty(),
                        ) {
                            (false, false, _) | (false, _, false) => {
                                let mut early_ps = early_ps;
                                early_ps.over_approximated = true;
                                let ret_term = self.fresh_term("early_ret");
                                let ret_tag = Term::App(SYMBOL_TAG, vec![ret_term.clone()]);
                                early_ps
                                    .solver
                                    .assume(Fact::Eq(ret_tag, Term::Const(fail_tag)));
                                let post_env = match cfn.return_variable {
                                    Some(ret_var) => entry_env.with(ret_var, ret_term.clone()),
                                    None => entry_env.clone(),
                                };
                                let post_scope = EvaluationScope::new(&post_env, Some(entry_env));
                                for ens in &cfn.ensures {
                                    let label = format!(
                                        "postcondition (`ensures`) on `?` exit of `{}`",
                                        cfn.name
                                    );
                                    self.prove_clause_with_foralls(
                                        &early_ps.solver,
                                        &early_ps.assumed_foralls,
                                        &early_ps.collection_frames,
                                        &early_ps.assumed_disjunctions,
                                        early_ps.incomplete_assumptions,
                                        early_ps.saw_unsupported,
                                        early_ps.over_approximated,
                                        ens,
                                        post_scope,
                                        &label,
                                        diagnostics,
                                    );
                                }
                                if !cfn.on_crash.is_empty() {
                                    let ret_kind = match kind {
                                        VerificationTryKind::Result => CrashReturnKind::ResultErr,
                                        VerificationTryKind::Option => CrashReturnKind::NonResult,
                                    };
                                    self.check_on_crash_clauses(
                                        cfn,
                                        &early_ps,
                                        ret_kind,
                                        &base_term,
                                        post_scope,
                                        diagnostics,
                                    );
                                }
                            }
                            _ => {}
                        },
                        None => match (
                            early_ps.solver.is_contradictory(),
                            early_ps.durability.is_dirty(),
                        ) {
                            (false, true) => {
                                self.lambda_dirty_early_exit = true;
                            }
                            _ => {}
                        },
                    }
                    // Continue normal path assuming `.Some`/`.Ok` (tag 0).
                    let mut ok_ps = ps;
                    ok_ps.solver.assume(Fact::Eq(tag, Term::Const(0)));
                    match ok_ps.solver.is_contradictory() {
                        false => {
                            if matches!(kind, VerificationTryKind::Result) {
                                ok_ps
                                    .durability
                                    .discharge_sync_ok(&base_term, &ok_ps.solver);
                            }
                            ok_ps.over_approximated = true;
                            let payload = self.fresh_term("try_ok");
                            self.assume_path_type_invariants(&mut ok_ps, &payload, &expr.type_);
                            out.push(ok_ps, payload);
                        }
                        true => {}
                    }
                }
                out
            }
            VerificationExpressionKind::Call { callee, arguments } => {
                match callee {
                    VerificationCallee::Known {
                        operation:
                            KnownOperation::List(
                                list_op @ (ListOperation::Fold
                                | ListOperation::FoldCtx
                                | ListOperation::Map
                                | ListOperation::MapCtx
                                | ListOperation::Filter
                                | ListOperation::FilterCtx),
                            ),
                        ..
                    } => {
                        return self.eval_higher_order_list_call(
                            *list_op,
                            arguments,
                            &expr.type_,
                            state,
                            entry_env,
                            current_fn,
                            diagnostics,
                        );
                    }
                    VerificationCallee::Known { .. }
                    | VerificationCallee::Direct { .. }
                    | VerificationCallee::Trait { .. }
                    | VerificationCallee::RefinementProject
                    | VerificationCallee::Opaque { .. } => {}
                }
                let mut current_paths = vec![(state, Vec::with_capacity(arguments.len()))];
                let mut truncated = false;
                for arg in arguments {
                    let mut next_paths = Vec::new();
                    for (ps, vals) in current_paths {
                        let evaluated =
                            self.eval_expression(arg, ps, entry_env, current_fn, diagnostics);
                        truncated |= evaluated.truncated;
                        for (ps2, v) in evaluated.paths {
                            match next_paths.len() < MAX_PATHS {
                                true => {
                                    let mut next_v = vals.clone();
                                    next_v.push(v);
                                    next_paths.push((ps2, next_v));
                                }
                                false => {
                                    truncated = true;
                                }
                            }
                        }
                    }
                    current_paths = next_paths;
                }
                let mut out = BoundedPaths::empty();
                out.truncated = truncated;
                for (ps, arg_terms) in current_paths {
                    let called = self.eval_call(
                        callee,
                        &arg_terms,
                        &expr.type_,
                        expr.span,
                        ps,
                        entry_env,
                        current_fn,
                        diagnostics,
                    );
                    out.truncated |= called.truncated;
                    for (ps2, result) in called.paths {
                        out.push(ps2, result);
                    }
                }
                out
            }
            VerificationExpressionKind::FunctionReference { function, .. } => {
                match self.program.functions.get(function) {
                    Some(callee_fn) => match callee_fn.requires.is_empty() {
                        false => {
                            self.record_fail(
                                diagnostics,
                                expr.span,
                                &format!(
                                    "function `{}` has `requires` and cannot be passed as a first-class function value",
                                    callee_fn.name
                                ),
                                None,
                                None,
                            );
                        }
                        true => {}
                    },
                    None => {}
                }
                let mut next = state;
                next.over_approximated = true;
                let res = self.fresh_term("fn_val");
                BoundedPaths::single(next, res)
            }
            VerificationExpressionKind::Lambda {
                parameters, body, ..
            } => {
                // Verify the lambda body under fresh parameter values so broken
                // invariants, overflow, div-by-zero, or preconditions inside lambdas are caught.
                // Mark `over_approximated = true` because standalone lambda parameters are
                // unconstrained symbolic values, so unproved checks emit `Unknown` rather than
                // fabricated `Refuted` counterexamples.
                let mut lambda_ps = state.clone();
                lambda_ps.over_approximated = true;
                for &pvar in parameters {
                    let pt = self.fresh_term("lambda_param");
                    match current_fn.and_then(|cfn| cfn.locals.iter().find(|l| l.id == pvar)) {
                        Some(local) => {
                            self.assume_path_type_invariants(&mut lambda_ps, &pt, &local.type_);
                        }
                        None => {}
                    }
                    lambda_ps.environment = lambda_ps.environment.with(pvar, pt);
                }
                let prev_lambda_dirty = self.lambda_dirty_early_exit;
                self.lambda_dirty_early_exit = false;
                let lambda_res =
                    self.eval_expression(body, lambda_ps, entry_env, None, diagnostics);
                let early_dirty = self.lambda_dirty_early_exit;
                self.lambda_dirty_early_exit = prev_lambda_dirty;
                let mut next_state = state;
                let lambda_dirty = match early_dirty {
                    true => true,
                    false => lambda_res
                        .paths
                        .iter()
                        .any(|(lps, _)| lps.durability.is_dirty()),
                };
                match lambda_dirty {
                    true => next_state.durability.mark_unknown_dirty(),
                    false => {}
                }
                let res = self.fresh_term("lambda_val");
                let mut out = BoundedPaths::single(next_state, res);
                out.truncated = lambda_res.truncated;
                out
            }
            VerificationExpressionKind::Forall { .. } | VerificationExpressionKind::Old(_) => {
                let res = self.fresh_term("spec_only");
                BoundedPaths::single(state, res)
            }
            VerificationExpressionKind::Unsupported { .. } => {
                let mut next = state;
                next.saw_unsupported = true;
                next.durability.mark_unknown_dirty();
                let res = self.fresh_term("unsupported");
                BoundedPaths::single(next, res)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_primitive_op(
        &mut self,
        operator: VerificationPrimitiveOperator,
        primitive: Prim,
        lhs: Term,
        rhs: Term,
        span: Span,
        ps: &mut PathState,
        diagnostics: &mut Diagnostics,
    ) -> Term {
        match operator {
            VerificationPrimitiveOperator::Add
            | VerificationPrimitiveOperator::Subtract
            | VerificationPrimitiveOperator::Multiply => {
                // Never apply exact mathematical ring axioms to IEEE-754 floats.
                match matches!(primitive, Prim::F32 | Prim::F64) {
                    true => {
                        ps.over_approximated = true;
                        return self.fresh_term("float_arith");
                    }
                    false => {}
                }
                let result = if operator == VerificationPrimitiveOperator::Add {
                    Term::add(lhs, rhs)
                } else if operator == VerificationPrimitiveOperator::Subtract {
                    Term::sub(lhs, rhs)
                } else {
                    Term::mul(lhs, rhs)
                };
                match integer_range(primitive) {
                    Some((min_val, max_val)) => {
                        self.check_fact(
                            ps,
                            &Fact::Le(Term::Const(min_val), result.clone()),
                            span,
                            "arithmetic underflow check",
                            diagnostics,
                        );
                        self.check_fact(
                            ps,
                            &Fact::Le(result.clone(), Term::Const(max_val)),
                            span,
                            "arithmetic overflow check",
                            diagnostics,
                        );
                    }
                    None => match primitive == Prim::U128 {
                        true => {
                            self.record_fail_for_path(
                                diagnostics,
                                span,
                                "U128 arithmetic overflow cannot be proved in built-in verifier",
                                None,
                                None,
                                ps.saw_unsupported,
                                ps.over_approximated,
                            );
                        }
                        false => {}
                    },
                }
                result
            }
            VerificationPrimitiveOperator::Divide | VerificationPrimitiveOperator::Remainder => {
                match integer_range(primitive) {
                    Some((min_val, _)) => {
                        self.check_fact(
                            ps,
                            &Fact::Ne(rhs.clone(), Term::Const(0)),
                            span,
                            "division by zero check",
                            diagnostics,
                        );
                        let solver = &mut ps.solver;
                        match min_val < 0 {
                            true => {
                                // Signed MIN / -1 overflows: prove lhs != MIN OR rhs != -1.
                                let safe = match solver
                                    .prove(&Fact::Ne(lhs.clone(), Term::Const(min_val)))
                                {
                                    Some(_) => true,
                                    None => solver
                                        .prove(&Fact::Ne(rhs.clone(), Term::Const(-1)))
                                        .is_some(),
                                };
                                match safe {
                                    true => {}
                                    false => {
                                        self.record_fail(
                                            diagnostics,
                                            span,
                                            "signed division overflow check (`MIN / -1`)",
                                            None,
                                            None,
                                        );
                                    }
                                }
                            }
                            false => {}
                        }
                        let lhs_nonneg = solver
                            .prove(&Fact::Le(Term::Const(0), lhs.clone()))
                            .is_some();
                        let rhs_pos = solver
                            .prove(&Fact::Lt(Term::Const(0), rhs.clone()))
                            .is_some();
                        if operator == VerificationPrimitiveOperator::Divide {
                            let q = Term::tdiv(lhs.clone(), rhs.clone());
                            match lhs_nonneg {
                                true => match rhs {
                                    Term::Const(k) => match (k > 0, k <= (1_i128 << 30)) {
                                        (true, true) => {
                                            solver.assume(Fact::Le(Term::Const(0), q.clone()));
                                            solver.assume(Fact::Le(q.clone(), lhs.clone()));
                                            let kq = Term::mul(Term::Const(k), q.clone());
                                            solver.assume(Fact::Le(kq.clone(), lhs.clone()));
                                            solver.assume(Fact::Le(
                                                Term::sub(lhs, Term::Const(k - 1)),
                                                kq,
                                            ));
                                        }
                                        _ => {}
                                    },
                                    Term::Var(_)
                                    | Term::Add(..)
                                    | Term::Sub(..)
                                    | Term::Mul(..)
                                    | Term::TDiv(..)
                                    | Term::App(..) => match rhs_pos {
                                        true => {
                                            solver.assume(Fact::Le(Term::Const(0), q.clone()));
                                            solver.assume(Fact::Le(q.clone(), lhs));
                                        }
                                        false => {}
                                    },
                                },
                                false => {}
                            }
                            q
                        } else {
                            ps.over_approximated = true;
                            let res = self.fresh_term("rem");
                            self.assume_type_invariants(
                                solver,
                                &mut ps.assumed_disjunctions,
                                &res,
                                &VerificationType::Primitive(primitive),
                            );
                            match (lhs_nonneg, rhs_pos) {
                                (true, true) => {
                                    solver.assume(Fact::Le(Term::Const(0), res.clone()));
                                    solver.assume(Fact::Lt(res.clone(), rhs));
                                    solver.assume(Fact::Le(res.clone(), lhs));
                                }
                                _ => {}
                            }
                            res
                        }
                    }
                    None => match primitive == Prim::U128 {
                        true => {
                            ps.over_approximated = true;
                            self.record_fail(
                                diagnostics,
                                span,
                                "U128 division/remainder cannot be proved safe in built-in verifier",
                                None,
                                None,
                            );
                            self.fresh_term("div_u128")
                        }
                        false => {
                            ps.over_approximated = true;
                            self.fresh_term("div_other")
                        }
                    },
                }
            }
            VerificationPrimitiveOperator::StructuralEqual
            | VerificationPrimitiveOperator::StructuralNotEqual
            | VerificationPrimitiveOperator::LessThan
            | VerificationPrimitiveOperator::LessThanOrEqual
            | VerificationPrimitiveOperator::GreaterThan
            | VerificationPrimitiveOperator::GreaterThanOrEqual => {
                let solver = &mut ps.solver;
                let is_float = matches!(primitive, Prim::F32 | Prim::F64);
                let res = self.fresh_term("cmp");
                match is_float {
                    false => match comparison_fact(operator, lhs, rhs) {
                        Some(f) => match solver.prove(&f) {
                            Some(_) => {
                                solver.assume(Fact::BoolTrue(res.clone()));
                            }
                            None => match negate_fact(&f) {
                                Some(neg) => match solver.prove(&neg) {
                                    Some(_) => {
                                        solver.assume(Fact::BoolFalse(res.clone()));
                                    }
                                    None => {}
                                },
                                None => {}
                            },
                        },
                        None => {}
                    },
                    true => {
                        ps.over_approximated = true;
                    }
                }
                res
            }
            VerificationPrimitiveOperator::FloatEqual
            | VerificationPrimitiveOperator::FloatNotEqual
            | VerificationPrimitiveOperator::BitwiseAnd
            | VerificationPrimitiveOperator::BitwiseOr
            | VerificationPrimitiveOperator::BitwiseXor => {
                ps.over_approximated = true;
                let res = self.fresh_term("op");
                let _ = self.assume_type_invariants(
                    &mut ps.solver,
                    &mut ps.assumed_disjunctions,
                    &res,
                    &VerificationType::Primitive(primitive),
                );
                res
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_higher_order_list_call(
        &mut self,
        list_op: ListOperation,
        arguments: &[VerificationExpression],
        result_type: &VerificationType,
        state: PathState,
        entry_env: &Environment,
        current_fn: Option<&VerificationFunction>,
        diagnostics: &mut Diagnostics,
    ) -> BoundedPaths {
        let (is_fold, is_map, is_ctx, callback_idx, init_idx) = match list_op {
            ListOperation::Fold => (true, false, false, 1usize, Some(2usize)),
            ListOperation::FoldCtx => (true, false, true, 2usize, Some(3usize)),
            ListOperation::Map => (false, true, false, arguments.len().saturating_sub(1), None),
            ListOperation::MapCtx => (false, true, true, arguments.len().saturating_sub(1), None),
            ListOperation::Filter => (false, false, false, arguments.len().saturating_sub(1), None),
            ListOperation::FilterCtx => {
                (false, false, true, arguments.len().saturating_sub(1), None)
            }
            ListOperation::Length
            | ListOperation::IsEmpty
            | ListOperation::Get
            | ListOperation::At
            | ListOperation::Push
            | ListOperation::PushFront
            | ListOperation::Concat
            | ListOperation::Reverse
            | ListOperation::Take
            | ListOperation::Drop
            | ListOperation::Slice => {
                let mut next = state;
                next.over_approximated = true;
                let res = self.fresh_term("known_call");
                self.assume_path_type_invariants(&mut next, &res, result_type);
                return BoundedPaths::single(next, res);
            }
        };

        // Evaluate all non-callback arguments first so list emptiness / length is known
        // before deciding whether the callback is reachable.
        let mut current_paths: Vec<(PathState, Vec<Option<Term>>)> =
            vec![(state, vec![None; arguments.len()])];
        let mut truncated = false;
        for (idx, arg) in arguments.iter().enumerate() {
            match idx == callback_idx {
                true => continue,
                false => {}
            }
            let mut next_paths = Vec::new();
            for (ps, vals) in current_paths {
                let evaluated = self.eval_expression(arg, ps, entry_env, current_fn, diagnostics);
                truncated |= evaluated.truncated;
                for (ps2, v) in evaluated.paths {
                    match next_paths.len() < MAX_PATHS {
                        true => {
                            let mut next_v = vals.clone();
                            next_v[idx] = Some(v);
                            next_paths.push((ps2, next_v));
                        }
                        false => {
                            truncated = true;
                        }
                    }
                }
            }
            current_paths = next_paths;
        }

        let mut out = BoundedPaths::empty();
        out.truncated = truncated;
        for (mut ps, arg_terms) in current_paths {
            let xs_term = match arg_terms.first().and_then(|t| t.clone()) {
                Some(t) => t,
                None => {
                    ps.over_approximated = true;
                    let res = self.fresh_term("list_ho");
                    self.assume_path_type_invariants(&mut ps, &res, result_type);
                    out.push(ps, res);
                    continue;
                }
            };
            let ctx_term = match is_ctx {
                true => arg_terms.get(1).and_then(|t| t.clone()),
                false => None,
            };
            let init_term = init_idx.and_then(|i| arg_terms.get(i).and_then(|t| t.clone()));

            let len = Term::App(SYMBOL_LEN, vec![xs_term.clone()]);
            ps.solver.assume(Fact::Le(Term::Const(0), len.clone()));

            // 1. Empty list (`xs.length() == 0`): callback is unreachable.
            match (
                ps.solver
                    .prove(&Fact::Eq(len.clone(), Term::Const(0)))
                    .is_some(),
                is_fold,
                init_term.clone(),
            ) {
                (true, true, Some(init)) => {
                    out.push(ps, init);
                    continue;
                }
                (true, false, _) => {
                    let res = self.fresh_term("list_empty_ho");
                    let res_len = Term::App(SYMBOL_LEN, vec![res.clone()]);
                    ps.solver.assume(Fact::Eq(res_len, Term::Const(0)));
                    self.assume_path_type_invariants(&mut ps, &res, result_type);
                    out.push(ps, res);
                    continue;
                }
                _ => {}
            }

            // 2. Non-empty / unconstrained list: check callback under `len > 0`.
            let is_singleton = ps
                .solver
                .prove(&Fact::Eq(len.clone(), Term::Const(1)))
                .is_some();
            let mut non_empty_ps = ps.clone();
            non_empty_ps
                .solver
                .assume(Fact::Lt(Term::Const(0), len.clone()));
            let mut singleton_fold_result: Option<(PathState, Term)> = None;
            match (
                non_empty_ps.solver.is_contradictory(),
                arguments.get(callback_idx),
            ) {
                (false, Some(cb_expr)) => match &cb_expr.kind {
                    VerificationExpressionKind::Lambda {
                        parameters, body, ..
                    } => {
                        let mut cb_ps = non_empty_ps;
                        let raw_elem = Term::App(SYMBOL_AT, vec![xs_term.clone(), Term::Const(0)]);
                        let elem_term = cb_ps.solver.equal_var(&raw_elem).unwrap_or(raw_elem);
                        match is_singleton {
                            true => {
                                let bound_terms: Vec<Option<Term>> = match (is_fold, is_ctx) {
                                    (true, false) => vec![init_term.clone(), Some(elem_term)],
                                    (true, true) => {
                                        vec![ctx_term.clone(), init_term.clone(), Some(elem_term)]
                                    }
                                    (false, false) => vec![Some(elem_term)],
                                    (false, true) => vec![ctx_term.clone(), Some(elem_term)],
                                };
                                for (pidx, &pvar) in parameters.iter().enumerate() {
                                    let pt = match bound_terms.get(pidx).and_then(|t| t.clone()) {
                                        Some(t) => t,
                                        None => {
                                            cb_ps.over_approximated = true;
                                            self.fresh_term("lambda_param")
                                        }
                                    };
                                    match current_fn
                                        .and_then(|cfn| cfn.locals.iter().find(|l| l.id == pvar))
                                    {
                                        Some(local) => {
                                            self.assume_path_type_invariants(
                                                &mut cb_ps,
                                                &pt,
                                                &local.type_,
                                            );
                                        }
                                        None => {}
                                    }
                                    cb_ps.environment = cb_ps.environment.with(pvar, pt);
                                }
                            }
                            false => {
                                cb_ps.over_approximated = true;
                                for &pvar in parameters {
                                    let pt = self.fresh_term("lambda_param");
                                    match current_fn
                                        .and_then(|cfn| cfn.locals.iter().find(|l| l.id == pvar))
                                    {
                                        Some(local) => {
                                            self.assume_path_type_invariants(
                                                &mut cb_ps,
                                                &pt,
                                                &local.type_,
                                            );
                                        }
                                        None => {}
                                    }
                                    cb_ps.environment = cb_ps.environment.with(pvar, pt);
                                }
                            }
                        }
                        let prev_lambda_dirty = self.lambda_dirty_early_exit;
                        self.lambda_dirty_early_exit = false;
                        let cb_res =
                            self.eval_expression(body, cb_ps, entry_env, None, diagnostics);
                        let early_dirty = self.lambda_dirty_early_exit;
                        self.lambda_dirty_early_exit = prev_lambda_dirty;
                        out.truncated |= cb_res.truncated;
                        let cb_dirty = early_dirty
                            | cb_res
                                .paths
                                .iter()
                                .any(|(lps, _)| lps.durability.is_dirty());
                        match cb_dirty {
                            true => ps.durability.mark_unknown_dirty(),
                            false => {}
                        }
                        match (
                            is_singleton,
                            is_fold,
                            cb_res.truncated,
                            cb_res.paths.len() == 1,
                        ) {
                            (true, true, false, true) => {
                                let (cb_end, cb_val) = cb_res.paths.into_iter().next().unwrap();
                                let mut exact_ps = ps.clone();
                                exact_ps.solver = cb_end.solver;
                                exact_ps.collection_frames = cb_end.collection_frames;
                                exact_ps.assumed_foralls = cb_end.assumed_foralls;
                                exact_ps.assumed_disjunctions = cb_end.assumed_disjunctions;
                                exact_ps.over_approximated |= cb_end.over_approximated;
                                exact_ps.saw_unsupported |= cb_end.saw_unsupported;
                                exact_ps.incomplete_assumptions |= cb_end.incomplete_assumptions;
                                singleton_fold_result = Some((exact_ps, cb_val));
                            }
                            _ => {}
                        }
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
                    | VerificationExpressionKind::Forall { .. }
                    | VerificationExpressionKind::Old(_)
                    | VerificationExpressionKind::Unsupported { .. } => {
                        let cb_res = self.eval_expression(
                            cb_expr,
                            non_empty_ps,
                            entry_env,
                            current_fn,
                            diagnostics,
                        );
                        out.truncated |= cb_res.truncated;
                        match cb_res
                            .paths
                            .iter()
                            .any(|(lps, _)| lps.durability.is_dirty())
                        {
                            true => ps.durability.mark_unknown_dirty(),
                            false => {}
                        }
                    }
                },
                _ => {}
            }

            match singleton_fold_result {
                Some((exact_ps, exact_val)) => {
                    out.push(exact_ps, exact_val);
                    continue;
                }
                None => {}
            }

            ps.over_approximated = true;
            let res = self.fresh_term("list_ho");
            self.assume_path_type_invariants(&mut ps, &res, result_type);
            match (is_fold, is_map) {
                (false, true) => {
                    let res_len = Term::App(SYMBOL_LEN, vec![res.clone()]);
                    ps.solver.assume(Fact::Le(Term::Const(0), res_len.clone()));
                    ps.solver.assume(Fact::Eq(res_len, len));
                }
                (false, false) => {
                    let res_len = Term::App(SYMBOL_LEN, vec![res.clone()]);
                    ps.solver.assume(Fact::Le(Term::Const(0), res_len.clone()));
                    ps.solver.assume(Fact::Le(res_len, len));
                }
                (true, _) => {}
            }
            out.push(ps, res);
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_call(
        &mut self,
        callee: &VerificationCallee,
        arg_terms: &[Term],
        result_type: &VerificationType,
        span: Span,
        mut ps: PathState,
        entry_env: &Environment,
        current_fn: Option<&VerificationFunction>,
        diagnostics: &mut Diagnostics,
    ) -> BoundedPaths {
        match callee {
            VerificationCallee::Known { operation, .. } => {
                let solver = &mut ps.solver;
                let durability = &mut ps.durability;
                match operation {
                    KnownOperation::List(ListOperation::Length) => match arg_terms.first() {
                        Some(xs) => {
                            let len = Term::App(SYMBOL_LEN, vec![xs.clone()]);
                            solver.assume(Fact::Le(Term::Const(0), len.clone()));
                            return BoundedPaths::single(ps, len);
                        }
                        None => {}
                    },
                    KnownOperation::List(ListOperation::Push) => {
                        match (arg_terms.len() >= 2, arg_terms.first(), arg_terms.last()) {
                            (true, Some(xs), Some(val)) => {
                                let res = self.fresh_term("list_push");
                                let old_len = Term::App(SYMBOL_LEN, vec![xs.clone()]);
                                let new_len = Term::App(SYMBOL_LEN, vec![res.clone()]);
                                solver.assume(Fact::Le(Term::Const(0), old_len.clone()));
                                solver.assume(Fact::Eq(
                                    new_len.clone(),
                                    Term::add(old_len.clone(), Term::Const(1)),
                                ));
                                solver.assume(Fact::Le(Term::Const(0), new_len));
                                solver.assume(Fact::Eq(
                                    Term::App(SYMBOL_AT, vec![res.clone(), old_len.clone()]),
                                    val.clone(),
                                ));
                                ps.collection_frames.push(CollectionFrame::ListPush {
                                    old_list: xs.clone(),
                                    new_list: res.clone(),
                                    old_len,
                                });
                                return BoundedPaths::single(ps, res);
                            }
                            _ => {}
                        }
                    }
                    KnownOperation::List(ListOperation::Concat) => {
                        match (arg_terms.len() >= 2, arg_terms.first(), arg_terms.last()) {
                            (true, Some(lhs), Some(rhs)) => {
                                let res = self.fresh_term("list_concat");
                                let lhs_len = Term::App(SYMBOL_LEN, vec![lhs.clone()]);
                                let rhs_len = Term::App(SYMBOL_LEN, vec![rhs.clone()]);
                                let new_len = Term::App(SYMBOL_LEN, vec![res.clone()]);
                                solver.assume(Fact::Le(Term::Const(0), lhs_len.clone()));
                                solver.assume(Fact::Le(Term::Const(0), rhs_len.clone()));
                                solver.assume(Fact::Eq(
                                    new_len.clone(),
                                    Term::add(lhs_len.clone(), rhs_len.clone()),
                                ));
                                solver.assume(Fact::Le(Term::Const(0), new_len));
                                ps.collection_frames.push(CollectionFrame::ListConcat {
                                    lhs: lhs.clone(),
                                    rhs: rhs.clone(),
                                    result: res.clone(),
                                    lhs_len,
                                    rhs_len,
                                });
                                return BoundedPaths::single(ps, res);
                            }
                            _ => {}
                        }
                    }
                    KnownOperation::List(ListOperation::IsEmpty) => match arg_terms.first() {
                        Some(xs) => {
                            let len = Term::App(SYMBOL_LEN, vec![xs.clone()]);
                            let res = self.fresh_term("is_empty");
                            match solver.prove(&Fact::Eq(len.clone(), Term::Const(0))) {
                                Some(_) => {
                                    solver.assume(Fact::BoolTrue(res.clone()));
                                }
                                None => match solver.prove(&Fact::Lt(Term::Const(0), len)) {
                                    Some(_) => {
                                        solver.assume(Fact::BoolFalse(res.clone()));
                                    }
                                    None => {}
                                },
                            }
                            return BoundedPaths::single(ps, res);
                        }
                        None => {}
                    },
                    KnownOperation::List(ListOperation::At) => match arg_terms {
                        [xs, idx] => {
                            let len = Term::App(SYMBOL_LEN, vec![xs.clone()]);
                            self.check_fact(
                                &ps,
                                &Fact::Le(Term::Const(0), idx.clone()),
                                span,
                                "list index non-negative (`0 <= index`)",
                                diagnostics,
                            );
                            self.check_fact(
                                &ps,
                                &Fact::Lt(idx.clone(), len),
                                span,
                                "list index in bounds (`index < xs.length()`)",
                                diagnostics,
                            );
                            let res = Term::App(SYMBOL_AT, vec![xs.clone(), idx.clone()]);
                            self.assume_path_type_invariants(&mut ps, &res, result_type);
                            self.instantiate_foralls(&mut ps.solver, &ps.assumed_foralls, idx);
                            self.instantiate_collection_frames(
                                &mut ps.solver,
                                &ps.collection_frames,
                                idx,
                            );
                            return BoundedPaths::single(ps, res);
                        }
                        _ => {}
                    },
                    KnownOperation::String(StringOperation::Length) => match arg_terms.first() {
                        Some(s) => {
                            let len = Term::App(SYMBOL_STR_LEN, vec![s.clone()]);
                            solver.assume(Fact::Le(Term::Const(0), len.clone()));
                            solver.assume(Fact::Le(len.clone(), Term::Const(i64::MAX as i128)));
                            return BoundedPaths::single(ps, len);
                        }
                        None => {}
                    },
                    KnownOperation::Path(PathOperation::Parent) => match arg_terms.first() {
                        Some(path) => {
                            ps.over_approximated = true;
                            let parent = Term::App(SYMBOL_PATH_PARENT, vec![path.clone()]);
                            return BoundedPaths::single(ps, parent);
                        }
                        None => {}
                    },
                    KnownOperation::FileSystem(fs_op) => {
                        ps.over_approximated = true;
                        let res = self.fresh_term("fs_res");
                        match self.assume_type_invariants(
                            solver,
                            &mut ps.assumed_disjunctions,
                            &res,
                            result_type,
                        ) {
                            true => {}
                            false => ps.incomplete_assumptions = true,
                        }
                        match fs_op {
                            FileSystemOperation::WriteArgument(idx) => match arg_terms.get(*idx) {
                                Some(path) => durability.mark_non_atomic_write(path.clone()),
                                None => durability.mark_unknown_dirty(),
                            },
                            FileSystemOperation::DirMutateArgument(idx) => {
                                match (arg_terms.get(*idx), self.option_con) {
                                    (Some(path), Some(opt_con)) => {
                                        let parent_term =
                                            Term::App(SYMBOL_PATH_PARENT, vec![path.clone()]);
                                        let parent_tag =
                                            Term::App(SYMBOL_TAG, vec![parent_term.clone()]);
                                        match solver.prove(&Fact::Eq(parent_tag, Term::Const(0))) {
                                            Some(_) => {
                                                let dir = Term::App(
                                                    enum_symbol(opt_con, 0, 0),
                                                    vec![parent_term],
                                                );
                                                durability.mark_dirty_dir(dir, Some(res.clone()));
                                            }
                                            None => durability.mark_unknown_dirty(),
                                        }
                                    }
                                    _ => durability.mark_unknown_dirty(),
                                }
                            }
                            FileSystemOperation::RenameArguments(src_idx, dst_idx) => {
                                match (
                                    arg_terms.get(*src_idx),
                                    arg_terms.get(*dst_idx),
                                    self.option_con,
                                ) {
                                    (Some(src), Some(dst), Some(opt_con)) => {
                                        let mut dirs = Vec::with_capacity(2);
                                        let mut all_ok = true;
                                        for p in [src, dst] {
                                            let parent_term =
                                                Term::App(SYMBOL_PATH_PARENT, vec![p.clone()]);
                                            let parent_tag =
                                                Term::App(SYMBOL_TAG, vec![parent_term.clone()]);
                                            match solver
                                                .prove(&Fact::Eq(parent_tag, Term::Const(0)))
                                            {
                                                Some(_) => {
                                                    dirs.push(Term::App(
                                                        enum_symbol(opt_con, 0, 0),
                                                        vec![parent_term],
                                                    ));
                                                }
                                                None => all_ok = false,
                                            }
                                        }
                                        match all_ok {
                                            true => {
                                                durability.mark_dirty_dirs(&dirs, Some(res.clone()))
                                            }
                                            false => durability.mark_unknown_dirty(),
                                        }
                                    }
                                    _ => durability.mark_unknown_dirty(),
                                }
                            }
                            FileSystemOperation::WriteAtomicArgument(idx) => {
                                match arg_terms.get(*idx) {
                                    Some(path) => {
                                        durability.mark_dirty(path.clone());
                                        let parent_term =
                                            Term::App(SYMBOL_PATH_PARENT, vec![path.clone()]);
                                        let parent_tag = Term::App(SYMBOL_TAG, vec![parent_term]);
                                        match solver.prove(&Fact::Eq(parent_tag, Term::Const(0))) {
                                            Some(_) => {
                                                durability
                                                    .record_pending_sync(res.clone(), path.clone());
                                            }
                                            None => {}
                                        }
                                    }
                                    None => durability.mark_unknown_dirty(),
                                }
                            }
                            FileSystemOperation::SyncArgument(idx) => match arg_terms.get(*idx) {
                                Some(path) => {
                                    durability.record_pending_sync(res.clone(), path.clone());
                                }
                                None => {}
                            },
                            FileSystemOperation::WriteUnknown => {
                                durability.mark_unknown_dirty();
                            }
                        }
                        return BoundedPaths::single(ps, res);
                    }
                    KnownOperation::Option(OptionOperation::WithDefault) => {
                        match (arg_terms.first(), arg_terms.get(1)) {
                            (Some(opt), Some(def)) => {
                                let res = Term::App(
                                    SYMBOL_OPTION_WITH_DEFAULT,
                                    vec![opt.clone(), def.clone()],
                                );
                                let tag = Term::App(SYMBOL_TAG, vec![opt.clone()]);
                                match (
                                    solver.prove(&Fact::Eq(tag.clone(), Term::Const(0))),
                                    self.option_con,
                                ) {
                                    (Some(_), Some(opt_con)) => {
                                        let payload = Term::App(
                                            enum_symbol(opt_con, 0, 0),
                                            vec![opt.clone()],
                                        );
                                        solver.assume(Fact::Eq(res.clone(), payload));
                                    }
                                    _ => match solver.prove(&Fact::Eq(tag, Term::Const(1))) {
                                        Some(_) => {
                                            solver.assume(Fact::Eq(res.clone(), def.clone()));
                                        }
                                        None => {
                                            ps.over_approximated = true;
                                        }
                                    },
                                }
                                match self.assume_type_invariants(
                                    solver,
                                    &mut ps.assumed_disjunctions,
                                    &res,
                                    result_type,
                                ) {
                                    true => {}
                                    false => ps.incomplete_assumptions = true,
                                }
                                return BoundedPaths::single(ps, res);
                            }
                            _ => {}
                        }
                    }
                    KnownOperation::Option(OptionOperation::IsSome)
                    | KnownOperation::Result(ResultOperation::IsOk) => match arg_terms.first() {
                        Some(val) => {
                            let res = self.fresh_term("is_first_variant");
                            let tag = Term::App(SYMBOL_TAG, vec![val.clone()]);
                            match solver.prove(&Fact::Eq(tag.clone(), Term::Const(0))) {
                                Some(_) => {
                                    solver.assume(Fact::BoolTrue(res.clone()));
                                }
                                None => match solver.prove(&Fact::Eq(tag, Term::Const(1))) {
                                    Some(_) => {
                                        solver.assume(Fact::BoolFalse(res.clone()));
                                    }
                                    None => {}
                                },
                            }
                            return BoundedPaths::single(ps, res);
                        }
                        None => {}
                    },
                    KnownOperation::Option(OptionOperation::IsNone)
                    | KnownOperation::Result(ResultOperation::IsErr) => match arg_terms.first() {
                        Some(val) => {
                            let res = self.fresh_term("is_second_variant");
                            let tag = Term::App(SYMBOL_TAG, vec![val.clone()]);
                            match solver.prove(&Fact::Eq(tag.clone(), Term::Const(1))) {
                                Some(_) => {
                                    solver.assume(Fact::BoolTrue(res.clone()));
                                }
                                None => match solver.prove(&Fact::Eq(tag, Term::Const(0))) {
                                    Some(_) => {
                                        solver.assume(Fact::BoolFalse(res.clone()));
                                    }
                                    None => {}
                                },
                            }
                            return BoundedPaths::single(ps, res);
                        }
                        None => {}
                    },
                    KnownOperation::Map(MapOperation::Get) => {
                        match (arg_terms.len() >= 2, arg_terms.first(), arg_terms.last()) {
                            (true, Some(map), Some(key)) => {
                                let res = Term::App(SYMBOL_MAP_GET, vec![map.clone(), key.clone()]);
                                match self.assume_type_invariants(
                                    solver,
                                    &mut ps.assumed_disjunctions,
                                    &res,
                                    result_type,
                                ) {
                                    true => {}
                                    false => ps.incomplete_assumptions = true,
                                }
                                self.instantiate_collection_frames(
                                    solver,
                                    &ps.collection_frames,
                                    key,
                                );
                                return BoundedPaths::single(ps, res);
                            }
                            _ => {}
                        }
                    }
                    KnownOperation::Map(MapOperation::Insert { structural_key_eq }) => {
                        match (
                            structural_key_eq,
                            arg_terms.len() >= 3,
                            arg_terms.first(),
                            arg_terms.get(arg_terms.len().saturating_sub(2)),
                            arg_terms.last(),
                        ) {
                            (true, true, Some(map), Some(key), Some(val)) => {
                                let res = self.fresh_term("map_insert");
                                match self.assume_type_invariants(
                                    solver,
                                    &mut ps.assumed_disjunctions,
                                    &res,
                                    result_type,
                                ) {
                                    true => {}
                                    false => ps.incomplete_assumptions = true,
                                }
                                match self.option_con {
                                    Some(opt_con) => {
                                        let some_val = Term::App(
                                            enum_ctor_symbol(opt_con, 0),
                                            vec![val.clone()],
                                        );
                                        let get_term = Term::App(
                                            SYMBOL_MAP_GET,
                                            vec![res.clone(), key.clone()],
                                        );
                                        solver.assume(Fact::Eq(get_term.clone(), some_val));
                                        solver.assume(Fact::Eq(
                                            Term::App(SYMBOL_TAG, vec![get_term.clone()]),
                                            Term::Const(0),
                                        ));
                                        solver.assume(Fact::Eq(
                                            Term::App(enum_symbol(opt_con, 0, 0), vec![get_term]),
                                            val.clone(),
                                        ));
                                    }
                                    None => {}
                                }
                                ps.collection_frames.push(CollectionFrame::MapUpdate {
                                    old_map: map.clone(),
                                    new_map: res.clone(),
                                    updated_key: key.clone(),
                                });
                                return BoundedPaths::single(ps, res);
                            }
                            _ => {}
                        }
                    }
                    KnownOperation::Map(MapOperation::Remove { structural_key_eq }) => {
                        match (
                            structural_key_eq,
                            arg_terms.len() >= 2,
                            arg_terms.first(),
                            arg_terms.last(),
                        ) {
                            (true, true, Some(map), Some(key)) => {
                                let res = self.fresh_term("map_remove");
                                match self.assume_type_invariants(
                                    solver,
                                    &mut ps.assumed_disjunctions,
                                    &res,
                                    result_type,
                                ) {
                                    true => {}
                                    false => ps.incomplete_assumptions = true,
                                }
                                match self.option_con {
                                    Some(opt_con) => {
                                        let none_val =
                                            Term::App(enum_ctor_symbol(opt_con, 1), Vec::new());
                                        let get_term = Term::App(
                                            SYMBOL_MAP_GET,
                                            vec![res.clone(), key.clone()],
                                        );
                                        solver.assume(Fact::Eq(get_term.clone(), none_val));
                                        solver.assume(Fact::Eq(
                                            Term::App(SYMBOL_TAG, vec![get_term]),
                                            Term::Const(1),
                                        ));
                                    }
                                    None => {}
                                }
                                ps.collection_frames.push(CollectionFrame::MapUpdate {
                                    old_map: map.clone(),
                                    new_map: res.clone(),
                                    updated_key: key.clone(),
                                });
                                return BoundedPaths::single(ps, res);
                            }
                            _ => {}
                        }
                    }
                    KnownOperation::String(StringOperation::IsEmpty) => match arg_terms.first() {
                        Some(s) => {
                            let len = Term::App(SYMBOL_STR_LEN, vec![s.clone()]);
                            let res = self.fresh_term("str_is_empty");
                            match solver.prove(&Fact::Eq(len.clone(), Term::Const(0))) {
                                Some(_) => {
                                    solver.assume(Fact::BoolTrue(res.clone()));
                                }
                                None => match solver.prove(&Fact::Lt(Term::Const(0), len)) {
                                    Some(_) => {
                                        solver.assume(Fact::BoolFalse(res.clone()));
                                    }
                                    None => {}
                                },
                            }
                            return BoundedPaths::single(ps, res);
                        }
                        None => {}
                    },
                    KnownOperation::List(_) | KnownOperation::Set(_) | KnownOperation::Map(_) => {}
                }
                ps.over_approximated = true;
                let res = self.fresh_term("known_call");
                self.assume_path_type_invariants(&mut ps, &res, result_type);
                BoundedPaths::single(ps, res)
            }
            VerificationCallee::Direct { function, .. } => {
                let callee_fn = self.program.functions.get(function);
                let res = self.fresh_term("call_ret");
                if callee_fn.is_some_and(|f| f.is_pure) {
                    ps.solver.assume(Fact::Eq(
                        res.clone(),
                        Term::App(fn_symbol(*function), arg_terms.to_vec()),
                    ));
                }
                self.assume_path_type_invariants(&mut ps, &res, result_type);
                let callee_fn = match callee_fn {
                    Some(callee_fn) => callee_fn,
                    None => {
                        ps.over_approximated = true;
                        return BoundedPaths::single(ps, res);
                    }
                };
                // Build a fresh immutable environment strictly for this callee.
                let mut callee_env = Environment::default();
                for (&param_var, arg_term) in callee_fn.parameters.iter().zip(arg_terms.iter()) {
                    callee_env = callee_env.with(param_var, arg_term.clone());
                }
                let callee_pre_scope = EvaluationScope::new(&callee_env, Some(&callee_env));
                let obs_before = self.obligations.len();
                for req in &callee_fn.requires {
                    let label = format!("precondition (`requires`) of `{}`", callee_fn.name);
                    self.prove_clause_with_foralls(
                        &ps.solver,
                        &ps.assumed_foralls,
                        &ps.collection_frames,
                        &ps.assumed_disjunctions,
                        ps.incomplete_assumptions,
                        ps.saw_unsupported,
                        ps.over_approximated,
                        req,
                        callee_pre_scope,
                        &label,
                        diagnostics,
                    );
                }
                // After checking callee preconditions, the return value is abstracted
                // by its contract summary rather than exact body execution.
                ps.over_approximated = true;
                let mut self_measure_checked = false;
                if Some(*function) == self.current_function {
                    if let Some(rec) = current_fn.and_then(|cfn| cfn.recurses.as_ref()) {
                        self.check_measure_decrease(
                            &ps,
                            rec,
                            entry_env,
                            &callee_env,
                            span,
                            diagnostics,
                        );
                        self_measure_checked = true;
                    }
                }
                let call_checks_ok = self
                    .obligations
                    .get(obs_before..)
                    .is_some_and(|slice| slice.iter().all(|o| o.status.is_proved()));
                // Assume callee's `ensures` only when cycle analysis proves it is non-circular
                // (or a measured self-recursive call whose preconditions and decreasing measure
                // were just verified — well-founded induction) AND the callee has a trusted impl.
                let has_trusted_impl = match callee_fn.body.is_some() {
                    true => true,
                    false => callee_fn.is_stdlib,
                };
                let measured_self_ok = match (
                    self_measure_checked,
                    call_checks_ok,
                    self.cycles.is_unmeasured(*function),
                ) {
                    (true, true, false) => true,
                    _ => false,
                };
                let may_assume = match (
                    has_trusted_impl,
                    self.untrusted_callees.contains(function),
                    measured_self_ok,
                ) {
                    (false, _, _) | (_, true, _) => false,
                    (true, false, true) => true,
                    (true, false, false) => match self.current_function {
                        Some(caller) => self.cycles.can_assume_callee_contracts(caller, *function),
                        None => !self.cycles.is_unmeasured(*function),
                    },
                };
                // Update durability state for direct callee: if callee may leave
                // dirty writes (or is circular with caller, or bodyless), fail closed.
                match (
                    !may_assume,
                    callee_fn.body.is_none(),
                    self.durability_summary.callee_may_leave_dirty(*function),
                ) {
                    (false, false, false) => {}
                    _ => ps.durability.mark_unknown_dirty(),
                }
                match (may_assume, callee_fn.ensures.is_empty()) {
                    (true, false) => {
                        let post_env = match callee_fn.return_variable {
                            Some(ret_var) => callee_env.with(ret_var, res.clone()),
                            None => callee_env.clone(),
                        };
                        // `entry` is strictly `callee_env`, NEVER the caller's `entry_env`!
                        for ens in &callee_fn.ensures {
                            collect_assumed_foralls(
                                &ens.expression,
                                &post_env,
                                &mut ps.assumed_foralls,
                            );
                            match self.assume_callee_predicate(
                                &mut ps.solver,
                                &mut ps.assumed_disjunctions,
                                &ens.expression,
                                &post_env,
                                &callee_env,
                            ) {
                                true => {}
                                false => ps.incomplete_assumptions = true,
                            }
                        }
                        BoundedPaths::single(ps, res)
                    }
                    _ => BoundedPaths::single(ps, res),
                }
            }
            VerificationCallee::Trait {
                structural_equality,
                ..
            } => {
                match structural_equality {
                    false => ps.durability.mark_unknown_dirty(),
                    true => {}
                }
                ps.over_approximated = true;
                let res = self.fresh_term("trait_call");
                self.assume_path_type_invariants(&mut ps, &res, result_type);
                BoundedPaths::single(ps, res)
            }
            VerificationCallee::RefinementProject | VerificationCallee::Opaque { .. } => {
                ps.durability.mark_unknown_dirty();
                ps.over_approximated = true;
                let res = self.fresh_term("opaque_call");
                self.assume_path_type_invariants(&mut ps, &res, result_type);
                BoundedPaths::single(ps, res)
            }
        }
    }

    /// Assume a callee's `ensures` predicate without splitting symbolic paths:
    /// resolves disjunctions immediately via unit resolution when possible, and
    /// otherwise records them as lazy [`AssumedDisjunction`] entries discharged
    /// on demand only when a downstream proof obligation needs them.
    fn assume_callee_predicate(
        &self,
        solver: &mut State,
        assumed_disjunctions: &mut Vec<AssumedDisjunction>,
        expr: &VerificationExpression,
        post_env: &Environment,
        entry_env: &Environment,
    ) -> bool {
        let scope = EvaluationScope::new(post_env, Some(entry_env));
        match &expr.kind {
            VerificationExpressionKind::And { left, right } => {
                let a = self.assume_callee_predicate(
                    solver,
                    assumed_disjunctions,
                    left,
                    post_env,
                    entry_env,
                );
                let b = self.assume_callee_predicate(
                    solver,
                    assumed_disjunctions,
                    right,
                    post_env,
                    entry_env,
                );
                match (a, b) {
                    (true, true) => true,
                    _ => false,
                }
            }
            VerificationExpressionKind::Or { left, right } => {
                let left_false = self.prove_negated_predicate(solver, left, scope);
                let right_false = self.prove_negated_predicate(solver, right, scope);
                match (left_false, right_false) {
                    (true, false) => self.assume_callee_predicate(
                        solver,
                        assumed_disjunctions,
                        right,
                        post_env,
                        entry_env,
                    ),
                    (false, true) => self.assume_callee_predicate(
                        solver,
                        assumed_disjunctions,
                        left,
                        post_env,
                        entry_env,
                    ),
                    (true, true) => {
                        solver.assume(Fact::Lt(Term::Const(0), Term::Const(0)));
                        true
                    }
                    (false, false) => {
                        assumed_disjunctions.push(AssumedDisjunction {
                            left: (**left).clone(),
                            right: (**right).clone(),
                            environment: post_env.clone(),
                            entry_environment: entry_env.clone(),
                        });
                        true
                    }
                }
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
            | VerificationExpressionKind::Unsupported { .. } => {
                self.assume_predicate(solver, expr, true, scope)
            }
        }
    }

    fn check_measure_decrease(
        &mut self,
        ps: &PathState,
        rec: &crate::ir::VerificationRecurseClause,
        entry_env: &Environment,
        call_env: &Environment,
        span: Span,
        diagnostics: &mut Diagnostics,
    ) {
        let entry_scope = EvaluationScope::new(entry_env, Some(entry_env));
        let call_scope = EvaluationScope::new(call_env, Some(call_env));
        let before = match self.expr_to_term(&rec.expression, entry_scope) {
            Some(before) => before,
            None => {
                self.record_fail(
                    diagnostics,
                    span,
                    "termination measure expression is unsupported",
                    rec.name.as_deref(),
                    None,
                );
                return;
            }
        };
        let after = match self.expr_to_term(&rec.expression, call_scope) {
            Some(after) => after,
            None => {
                self.record_fail(
                    diagnostics,
                    span,
                    "termination measure expression is unsupported at recursive call",
                    rec.name.as_deref(),
                    None,
                );
                return;
            }
        };
        match rec.direction {
            RecurseDir::Decreases => {
                self.check_fact(
                    ps,
                    &Fact::Le(Term::Const(0), before.clone()),
                    span,
                    "termination measure non-negative (`measure >= 0`)",
                    diagnostics,
                );
                self.check_fact(
                    ps,
                    &Fact::Lt(after, before),
                    span,
                    "termination measure strictly decreases",
                    diagnostics,
                );
            }
            RecurseDir::Increases => {
                self.check_fact(
                    ps,
                    &Fact::Lt(before, after),
                    span,
                    "termination measure strictly increases",
                    diagnostics,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn prove_clause_with_foralls(
        &mut self,
        solver: &State,
        assumed_foralls: &[AssumedForall],
        collection_frames: &[CollectionFrame],
        assumed_disjunctions: &[AssumedDisjunction],
        incomplete_assumptions: bool,
        saw_unsupported: bool,
        over_approximated: bool,
        clause: &VerificationClause,
        scope: EvaluationScope<'_>,
        label: &str,
        diagnostics: &mut Diagnostics,
    ) {
        let mut enriched_solver = None;
        match collection_frames.is_empty() {
            false => {
                let mut candidates = Vec::new();
                self.collect_lookup_candidates(&clause.expression, scope, &mut candidates);
                match candidates.is_empty() {
                    false => {
                        let mut s = solver.clone();
                        for candidate in &candidates {
                            self.instantiate_collection_frames(
                                &mut s,
                                collection_frames,
                                candidate,
                            );
                        }
                        enriched_solver = Some(s);
                    }
                    true => {}
                }
            }
            true => {}
        }
        let active_solver = match enriched_solver.as_ref() {
            Some(s) => s,
            None => solver,
        };
        let proved = self.prove_with_disjunctions(
            active_solver,
            assumed_foralls,
            collection_frames,
            assumed_disjunctions,
            &clause.expression,
            scope,
            0,
        );
        match proved {
            true => self.record_pass(label, clause.name.as_deref(), clause.span),
            false => {
                // Only promote to `Refuted` when the solver environment captures
                // all active path assumptions; otherwise report `Unknown` / `Unsupported`.
                let allow_counterexample = match (
                    incomplete_assumptions,
                    saw_unsupported,
                    over_approximated,
                    assumed_foralls.is_empty(),
                    collection_frames.is_empty(),
                    assumed_disjunctions.is_empty(),
                ) {
                    (false, false, false, true, true, true) => true,
                    _ => false,
                };
                let counterexample = match allow_counterexample {
                    true => self.try_counterexample(solver, &clause.expression, scope),
                    false => None,
                };
                let clause_unsupported = match saw_unsupported {
                    true => true,
                    false => expr_contains_unsupported(&clause.expression),
                };
                self.record_fail_for_path(
                    diagnostics,
                    clause.span,
                    label,
                    clause.name.as_deref(),
                    counterexample,
                    clause_unsupported,
                    over_approximated | incomplete_assumptions,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn prove_with_disjunctions(
        &self,
        solver: &State,
        assumed_foralls: &[AssumedForall],
        collection_frames: &[CollectionFrame],
        assumed_disjunctions: &[AssumedDisjunction],
        expr: &VerificationExpression,
        scope: EvaluationScope<'_>,
        split_depth: usize,
    ) -> bool {
        match self.prove_predicate_with_foralls(
            solver,
            assumed_foralls,
            collection_frames,
            expr,
            scope,
            0,
        ) {
            true => return true,
            false => {}
        }
        match assumed_disjunctions.is_empty() {
            true => return false,
            false => {}
        }
        let mut unit_solver = solver.clone();
        let mut remaining: Vec<AssumedDisjunction> = Vec::new();
        let mut resolved_any = false;
        for disj in assumed_disjunctions {
            let dscope = EvaluationScope::new(&disj.environment, Some(&disj.entry_environment));
            let left_false = self.prove_negated_predicate(&unit_solver, &disj.left, dscope);
            let right_false = self.prove_negated_predicate(&unit_solver, &disj.right, dscope);
            match (left_false, right_false) {
                (true, false) => {
                    resolved_any = true;
                    self.assume_callee_predicate(
                        &mut unit_solver,
                        &mut remaining,
                        &disj.right,
                        &disj.environment,
                        &disj.entry_environment,
                    );
                }
                (false, true) => {
                    resolved_any = true;
                    self.assume_callee_predicate(
                        &mut unit_solver,
                        &mut remaining,
                        &disj.left,
                        &disj.environment,
                        &disj.entry_environment,
                    );
                }
                (true, true) => {
                    unit_solver.assume(Fact::Lt(Term::Const(0), Term::Const(0)));
                    return true;
                }
                (false, false) => {
                    remaining.push(disj.clone());
                }
            }
        }
        match resolved_any {
            true => match self.prove_predicate_with_foralls(
                &unit_solver,
                assumed_foralls,
                collection_frames,
                expr,
                scope,
                0,
            ) {
                true => return true,
                false => {}
            },
            false => {}
        }
        match (split_depth < MAX_DISJUNCTION_SPLITS, remaining.is_empty()) {
            (true, false) => {
                let last_idx = remaining.len().saturating_sub(1);
                let chosen = remaining.remove(last_idx);
                let mut left_solver = unit_solver.clone();
                let mut left_rem = remaining.clone();
                self.assume_callee_predicate(
                    &mut left_solver,
                    &mut left_rem,
                    &chosen.left,
                    &chosen.environment,
                    &chosen.entry_environment,
                );
                match self.prove_with_disjunctions(
                    &left_solver,
                    assumed_foralls,
                    collection_frames,
                    &left_rem,
                    expr,
                    scope,
                    split_depth.saturating_add(1),
                ) {
                    false => return false,
                    true => {}
                }
                let mut right_solver = unit_solver;
                let mut right_rem = remaining;
                self.assume_callee_predicate(
                    &mut right_solver,
                    &mut right_rem,
                    &chosen.right,
                    &chosen.environment,
                    &chosen.entry_environment,
                );
                self.prove_with_disjunctions(
                    &right_solver,
                    assumed_foralls,
                    collection_frames,
                    &right_rem,
                    expr,
                    scope,
                    split_depth.saturating_add(1),
                )
            }
            _ => false,
        }
    }

    fn collect_lookup_candidates(
        &self,
        expr: &VerificationExpression,
        scope: EvaluationScope<'_>,
        out: &mut Vec<Term>,
    ) {
        match &expr.kind {
            VerificationExpressionKind::Call { callee, arguments } => {
                match callee {
                    VerificationCallee::Known {
                        operation: KnownOperation::List(ListOperation::At),
                        ..
                    } => match arguments
                        .get(1)
                        .and_then(|idx_e| self.expr_to_term(idx_e, scope))
                    {
                        Some(t) => out.push(t),
                        None => {}
                    },
                    VerificationCallee::Known {
                        operation: KnownOperation::Map(MapOperation::Get),
                        ..
                    } => match arguments
                        .last()
                        .and_then(|key_e| self.expr_to_term(key_e, scope))
                    {
                        Some(t) => out.push(t),
                        None => {}
                    },
                    VerificationCallee::Known { .. }
                    | VerificationCallee::Direct { .. }
                    | VerificationCallee::Trait { .. }
                    | VerificationCallee::RefinementProject
                    | VerificationCallee::Opaque { .. } => {}
                }
                for arg in arguments {
                    self.collect_lookup_candidates(arg, scope, out);
                }
            }
            VerificationExpressionKind::And { left, right }
            | VerificationExpressionKind::Or { left, right } => {
                self.collect_lookup_candidates(left, scope, out);
                self.collect_lookup_candidates(right, scope, out);
            }
            VerificationExpressionKind::Primitive { arguments, .. } => {
                for arg in arguments {
                    self.collect_lookup_candidates(arg, scope, out);
                }
            }
            VerificationExpressionKind::Unary { operand, .. } => {
                self.collect_lookup_candidates(operand, scope, out);
            }
            VerificationExpressionKind::Field { base, .. } => {
                self.collect_lookup_candidates(base, scope, out);
            }
            VerificationExpressionKind::Old(inner) => match scope.in_entry() {
                Some(entry_scope) => self.collect_lookup_candidates(inner, entry_scope, out),
                None => {}
            },
            VerificationExpressionKind::Literal(_)
            | VerificationExpressionKind::Variable(_)
            | VerificationExpressionKind::Constant(_)
            | VerificationExpressionKind::Let { .. }
            | VerificationExpressionKind::If { .. }
            | VerificationExpressionKind::Match { .. }
            | VerificationExpressionKind::Try { .. }
            | VerificationExpressionKind::Struct { .. }
            | VerificationExpressionKind::Enum { .. }
            | VerificationExpressionKind::Tuple(_)
            | VerificationExpressionKind::TupleIndex { .. }
            | VerificationExpressionKind::Array { .. }
            | VerificationExpressionKind::Index { .. }
            | VerificationExpressionKind::FunctionReference { .. }
            | VerificationExpressionKind::Lambda { .. }
            | VerificationExpressionKind::Forall { .. }
            | VerificationExpressionKind::Unsupported { .. } => {}
        }
    }

    fn instantiate_collection_frames(
        &self,
        solver: &mut State,
        frames: &[CollectionFrame],
        candidate: &Term,
    ) {
        for frame in frames {
            match frame {
                CollectionFrame::ListPush {
                    old_list,
                    new_list,
                    old_len,
                } => {
                    let ge_zero = solver
                        .prove(&Fact::Le(Term::Const(0), candidate.clone()))
                        .is_some();
                    let lt_len = solver
                        .prove(&Fact::Lt(candidate.clone(), old_len.clone()))
                        .is_some();
                    match (ge_zero, lt_len) {
                        (true, true) => {
                            solver.assume(Fact::Eq(
                                Term::App(SYMBOL_AT, vec![new_list.clone(), candidate.clone()]),
                                Term::App(SYMBOL_AT, vec![old_list.clone(), candidate.clone()]),
                            ));
                        }
                        _ => {}
                    }
                }
                CollectionFrame::ListConcat {
                    lhs,
                    rhs,
                    result,
                    lhs_len,
                    rhs_len,
                } => {
                    let ge_zero = solver
                        .prove(&Fact::Le(Term::Const(0), candidate.clone()))
                        .is_some();
                    let lt_lhs = solver
                        .prove(&Fact::Lt(candidate.clone(), lhs_len.clone()))
                        .is_some();
                    match (ge_zero, lt_lhs) {
                        (true, true) => {
                            solver.assume(Fact::Eq(
                                Term::App(SYMBOL_AT, vec![result.clone(), candidate.clone()]),
                                Term::App(SYMBOL_AT, vec![lhs.clone(), candidate.clone()]),
                            ));
                        }
                        _ => {}
                    }
                    let lt_rhs = solver
                        .prove(&Fact::Lt(candidate.clone(), rhs_len.clone()))
                        .is_some();
                    match (ge_zero, lt_rhs) {
                        (true, true) => {
                            solver.assume(Fact::Eq(
                                Term::App(
                                    SYMBOL_AT,
                                    vec![
                                        result.clone(),
                                        Term::add(lhs_len.clone(), candidate.clone()),
                                    ],
                                ),
                                Term::App(SYMBOL_AT, vec![rhs.clone(), candidate.clone()]),
                            ));
                        }
                        _ => {}
                    }
                    let ge_lhs = solver
                        .prove(&Fact::Le(lhs_len.clone(), candidate.clone()))
                        .is_some();
                    let lt_total = solver
                        .prove(&Fact::Lt(
                            candidate.clone(),
                            Term::add(lhs_len.clone(), rhs_len.clone()),
                        ))
                        .is_some();
                    match (ge_lhs, lt_total) {
                        (true, true) => {
                            solver.assume(Fact::Eq(
                                Term::App(SYMBOL_AT, vec![result.clone(), candidate.clone()]),
                                Term::App(
                                    SYMBOL_AT,
                                    vec![
                                        rhs.clone(),
                                        Term::sub(candidate.clone(), lhs_len.clone()),
                                    ],
                                ),
                            ));
                        }
                        _ => {}
                    }
                }
                CollectionFrame::MapUpdate {
                    old_map,
                    new_map,
                    updated_key,
                } => match solver.prove(&Fact::Ne(candidate.clone(), updated_key.clone())) {
                    Some(_) => {
                        solver.assume(Fact::Eq(
                            Term::App(SYMBOL_MAP_GET, vec![new_map.clone(), candidate.clone()]),
                            Term::App(SYMBOL_MAP_GET, vec![old_map.clone(), candidate.clone()]),
                        ));
                    }
                    None => {}
                },
            }
        }
    }

    fn instantiate_foralls(
        &self,
        solver: &mut State,
        assumed_foralls: &[AssumedForall],
        candidate: &Term,
    ) {
        for af in assumed_foralls {
            // Soundness: only instantiate `af` with `candidate` if `candidate` is
            // proved to inhabit `af.variable_type` (prevents e.g. instantiating U8 with 300).
            let type_ok = match &af.variable_type {
                VerificationType::Primitive(p) => match integer_range(*p) {
                    Some((lo, hi)) => {
                        match solver.prove(&Fact::Le(Term::Const(lo), candidate.clone())) {
                            Some(_) => solver
                                .prove(&Fact::Le(candidate.clone(), Term::Const(hi)))
                                .is_some(),
                            None => false,
                        }
                    }
                    None => false,
                },
                VerificationType::Parameter(_)
                | VerificationType::Tuple(_)
                | VerificationType::Array(_)
                | VerificationType::Constructed { .. }
                | VerificationType::Function { .. }
                | VerificationType::Context { .. }
                | VerificationType::Unit
                | VerificationType::SelfType
                | VerificationType::Unknown => false,
            };
            if !type_ok {
                continue;
            }
            let inst_env = af.environment.with(af.variable, candidate.clone());
            let inst_scope = EvaluationScope::new(&inst_env, Some(&inst_env));
            let guard_holds = match &af.condition {
                Some(cond) => self.prove_predicate(solver, cond, inst_scope),
                None => true,
            };
            if guard_holds {
                let _ = self.assume_predicate(solver, &af.body, true, inst_scope);
            }
        }
    }

    fn propagate_disjunctions(&self, ps: &mut PathState) {
        let mut progress = true;
        loop {
            match (
                progress,
                ps.assumed_disjunctions.is_empty(),
                ps.solver.is_contradictory(),
            ) {
                (true, false, false) => {}
                _ => break,
            }
            progress = false;
            let mut idx = 0;
            loop {
                match idx < ps.assumed_disjunctions.len() {
                    true => {}
                    false => break,
                }
                let scope = EvaluationScope::new(
                    &ps.assumed_disjunctions[idx].environment,
                    Some(&ps.assumed_disjunctions[idx].entry_environment),
                );
                let left_false = self.prove_negated_predicate(
                    &ps.solver,
                    &ps.assumed_disjunctions[idx].left,
                    scope,
                );
                let right_false = self.prove_negated_predicate(
                    &ps.solver,
                    &ps.assumed_disjunctions[idx].right,
                    scope,
                );
                match (left_false, right_false) {
                    (true, false) => {
                        let d = ps.assumed_disjunctions.remove(idx);
                        match self.assume_callee_predicate(
                            &mut ps.solver,
                            &mut ps.assumed_disjunctions,
                            &d.right,
                            &d.environment,
                            &d.entry_environment,
                        ) {
                            true => {}
                            false => ps.incomplete_assumptions = true,
                        }
                        progress = true;
                    }
                    (false, true) => {
                        let d = ps.assumed_disjunctions.remove(idx);
                        match self.assume_callee_predicate(
                            &mut ps.solver,
                            &mut ps.assumed_disjunctions,
                            &d.left,
                            &d.environment,
                            &d.entry_environment,
                        ) {
                            true => {}
                            false => ps.incomplete_assumptions = true,
                        }
                        progress = true;
                    }
                    (true, true) => {
                        ps.assumed_disjunctions.remove(idx);
                        ps.solver.assume(Fact::Lt(Term::Const(0), Term::Const(0)));
                        progress = true;
                        break;
                    }
                    (false, false) => {
                        idx += 1;
                    }
                }
            }
        }
    }

    fn prove_fact_with_disjunctions(
        &self,
        solver: &State,
        assumed_disjunctions: &[AssumedDisjunction],
        goal: &Fact,
        depth: usize,
    ) -> bool {
        match (
            solver.prove(goal).is_some(),
            depth >= 2,
            assumed_disjunctions.is_empty(),
        ) {
            (true, _, _) => return true,
            (false, true, _) | (false, false, true) => return false,
            (false, false, false) => {}
        }
        for (idx, disj) in assumed_disjunctions.iter().enumerate() {
            let mut rest = Vec::with_capacity(assumed_disjunctions.len().saturating_sub(1));
            for (j, d) in assumed_disjunctions.iter().enumerate() {
                match j != idx {
                    true => rest.push(d.clone()),
                    false => {}
                }
            }
            let mut left_solver = solver.clone();
            let mut left_rest = rest.clone();
            let left_ok = self.assume_callee_predicate(
                &mut left_solver,
                &mut left_rest,
                &disj.left,
                &disj.environment,
                &disj.entry_environment,
            );
            let mut right_solver = solver.clone();
            let mut right_rest = rest;
            let right_ok = self.assume_callee_predicate(
                &mut right_solver,
                &mut right_rest,
                &disj.right,
                &disj.environment,
                &disj.entry_environment,
            );
            match (left_ok, right_ok) {
                (true, true) => {
                    match self.prove_fact_with_disjunctions(
                        &left_solver,
                        &left_rest,
                        goal,
                        depth + 1,
                    ) {
                        true => match self.prove_fact_with_disjunctions(
                            &right_solver,
                            &right_rest,
                            goal,
                            depth + 1,
                        ) {
                            true => return true,
                            false => {}
                        },
                        false => {}
                    }
                }
                _ => {}
            }
        }
        false
    }

    fn check_fact(
        &mut self,
        ps: &PathState,
        goal: &Fact,
        span: Span,
        label: &str,
        diagnostics: &mut Diagnostics,
    ) {
        let proved = match (
            ps.solver.prove(goal).is_some(),
            ps.assumed_disjunctions.is_empty(),
        ) {
            (true, _) => true,
            (false, true) => false,
            (false, false) => {
                self.prove_fact_with_disjunctions(&ps.solver, &ps.assumed_disjunctions, goal, 0)
            }
        };
        match proved {
            true => self.record_pass(label, None, span),
            false => {
                let allow_counterexample = match (
                    ps.incomplete_assumptions,
                    ps.saw_unsupported,
                    ps.over_approximated,
                    ps.assumed_foralls.is_empty(),
                    ps.collection_frames.is_empty(),
                    ps.assumed_disjunctions.is_empty(),
                ) {
                    (false, false, false, true, true, true) => true,
                    _ => false,
                };
                let counterexample = match allow_counterexample {
                    true => negate_fact(goal).and_then(|neg| {
                        crate::smt::find_counterexample(
                            &ps.solver.env,
                            &[vec![neg]],
                            &self.term_names,
                        )
                    }),
                    false => None,
                };
                self.record_fail_for_path(
                    diagnostics,
                    span,
                    label,
                    None,
                    counterexample,
                    ps.saw_unsupported,
                    ps.over_approximated | ps.incomplete_assumptions,
                );
            }
        }
    }

    /// Pure, fail-closed predicate prover using `State::prove` -> `cert::check`.
    fn prove_predicate(
        &self,
        solver: &State,
        expr: &VerificationExpression,
        scope: EvaluationScope<'_>,
    ) -> bool {
        self.prove_predicate_with_foralls(solver, &[], &[], expr, scope, 0)
    }

    fn prove_predicate_with_foralls(
        &self,
        solver: &State,
        assumed_foralls: &[AssumedForall],
        collection_frames: &[CollectionFrame],
        expr: &VerificationExpression,
        scope: EvaluationScope<'_>,
        skolem_depth: u32,
    ) -> bool {
        match solver.is_contradictory() {
            true => return true,
            false => {}
        }
        match &expr.kind {
            VerificationExpressionKind::Literal(VerificationLiteral::Boolean(true)) => true,
            VerificationExpressionKind::Literal(VerificationLiteral::Boolean(false)) => false,
            VerificationExpressionKind::And { left, right } => {
                match self.prove_predicate_with_foralls(
                    solver,
                    assumed_foralls,
                    collection_frames,
                    left,
                    scope,
                    skolem_depth,
                ) {
                    true => {}
                    false => return false,
                }
                let mut right_solver = solver.clone();
                let _ = self.assume_predicate(&mut right_solver, left, true, scope);
                self.prove_predicate_with_foralls(
                    &right_solver,
                    assumed_foralls,
                    collection_frames,
                    right,
                    scope,
                    skolem_depth,
                )
            }
            VerificationExpressionKind::Or { left, right } => {
                match self.prove_predicate_with_foralls(
                    solver,
                    assumed_foralls,
                    collection_frames,
                    left,
                    scope,
                    skolem_depth,
                ) {
                    true => return true,
                    false => {}
                }
                match self.prove_predicate_with_foralls(
                    solver,
                    assumed_foralls,
                    collection_frames,
                    right,
                    scope,
                    skolem_depth,
                ) {
                    true => return true,
                    false => {}
                }
                // Try proving `right` assuming `!left` (sound when `left` is pure).
                let mut assumed = solver.clone();
                match self.assume_predicate(&mut assumed, left, false, scope) {
                    true => self.prove_predicate_with_foralls(
                        &assumed,
                        assumed_foralls,
                        collection_frames,
                        right,
                        scope,
                        skolem_depth,
                    ),
                    false => false,
                }
            }
            VerificationExpressionKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let mut then_solver = solver.clone();
                let _ = self.assume_predicate(&mut then_solver, condition, true, scope);
                let mut else_solver = solver.clone();
                let _ = self.assume_predicate(&mut else_solver, condition, false, scope);
                match self.prove_predicate_with_foralls(
                    &then_solver,
                    assumed_foralls,
                    collection_frames,
                    then_branch,
                    scope,
                    skolem_depth,
                ) {
                    true => self.prove_predicate_with_foralls(
                        &else_solver,
                        assumed_foralls,
                        collection_frames,
                        else_branch,
                        scope,
                        skolem_depth,
                    ),
                    false => false,
                }
            }
            VerificationExpressionKind::Unary {
                operator: VerificationUnaryOperator::LogicalNot,
                operand,
            } => self.prove_negated_predicate(solver, operand, scope),
            VerificationExpressionKind::Old(inner) => scope.in_entry().is_some_and(|entry_scope| {
                self.prove_predicate_with_foralls(
                    solver,
                    assumed_foralls,
                    collection_frames,
                    inner,
                    entry_scope,
                    skolem_depth,
                )
            }),
            VerificationExpressionKind::Forall {
                variable,
                variable_type,
                condition,
                body,
            } => {
                match skolem_depth >= 8 {
                    true => return false,
                    false => {}
                }
                let skolem_id = VAR_SKOLEM_BASE
                    .saturating_add(skolem_depth.saturating_mul(65_536))
                    .saturating_add(variable.0 & 0xFFFF);
                let skolem = Term::Var(skolem_id);
                let mut child_solver = solver.clone();
                match variable_type {
                    VerificationType::Primitive(p) => match integer_range(*p) {
                        Some((lo, hi)) => {
                            child_solver.assume(Fact::Le(Term::Const(lo), skolem.clone()));
                            child_solver.assume(Fact::Le(skolem.clone(), Term::Const(hi)));
                        }
                        None => {}
                    },
                    VerificationType::Parameter(_)
                    | VerificationType::Tuple(_)
                    | VerificationType::Array(_)
                    | VerificationType::Constructed { .. }
                    | VerificationType::Function { .. }
                    | VerificationType::Context { .. }
                    | VerificationType::Unit
                    | VerificationType::SelfType
                    | VerificationType::Unknown => {}
                }
                let child_env = scope.current.with(*variable, skolem.clone());
                let child_scope = EvaluationScope::new(&child_env, scope.entry);
                match condition {
                    Some(cond) => {
                        let _ = self.assume_predicate(&mut child_solver, cond, true, child_scope);
                    }
                    None => {}
                }
                match child_solver.is_contradictory() {
                    true => {
                        // Vacuous universal quantification.
                        return true;
                    }
                    false => {}
                }
                self.instantiate_foralls(&mut child_solver, assumed_foralls, &skolem);
                self.instantiate_collection_frames(&mut child_solver, collection_frames, &skolem);
                self.prove_predicate_with_foralls(
                    &child_solver,
                    assumed_foralls,
                    collection_frames,
                    body,
                    child_scope,
                    skolem_depth.saturating_add(1),
                )
            }
            VerificationExpressionKind::Primitive {
                operator,
                primitive,
                arguments,
            } => {
                let is_float = matches!(primitive, Prim::F32 | Prim::F64);
                match (is_float, operator, arguments.as_slice()) {
                    (true, VerificationPrimitiveOperator::FloatEqual, [lhs_e, rhs_e]) => {
                        match (
                            self.expr_to_term(lhs_e, scope),
                            self.expr_to_term(rhs_e, scope),
                        ) {
                            (Some(lhs), Some(rhs)) => solver.prove(&Fact::Eq(lhs, rhs)).is_some(),
                            _ => false,
                        }
                    }
                    (false, _, [lhs_e, rhs_e]) => match (
                        self.expr_to_term(lhs_e, scope),
                        self.expr_to_term(rhs_e, scope),
                    ) {
                        (Some(lhs), Some(rhs)) => comparison_fact(*operator, lhs, rhs)
                            .is_some_and(|fact| solver.prove(&fact).is_some()),
                        _ => false,
                    },
                    _ => false,
                }
            }
            VerificationExpressionKind::Variable(var) => scope.current.get(*var).is_some_and(|t| {
                match solver.prove(&Fact::BoolTrue(t.clone())) {
                    Some(_) => true,
                    None => solver.prove(&Fact::Eq(t.clone(), Term::Const(1))).is_some(),
                }
            }),
            VerificationExpressionKind::Field { .. } => {
                self.expr_to_term(expr, scope).is_some_and(|t| {
                    match solver.prove(&Fact::BoolTrue(t.clone())) {
                        Some(_) => true,
                        None => solver.prove(&Fact::Eq(t, Term::Const(1))).is_some(),
                    }
                })
            }
            VerificationExpressionKind::Call {
                callee:
                    VerificationCallee::Known {
                        operation:
                            KnownOperation::Option(OptionOperation::IsSome)
                            | KnownOperation::Result(ResultOperation::IsOk),
                        ..
                    },
                arguments,
            } => arguments.first().is_some_and(|a| {
                self.expr_to_term(a, scope).is_some_and(|t| {
                    solver
                        .prove(&Fact::Eq(Term::App(SYMBOL_TAG, vec![t]), Term::Const(0)))
                        .is_some()
                })
            }),
            VerificationExpressionKind::Call {
                callee:
                    VerificationCallee::Known {
                        operation:
                            KnownOperation::Option(OptionOperation::IsNone)
                            | KnownOperation::Result(ResultOperation::IsErr),
                        ..
                    },
                arguments,
            } => arguments.first().is_some_and(|a| {
                self.expr_to_term(a, scope).is_some_and(|t| {
                    solver
                        .prove(&Fact::Eq(Term::App(SYMBOL_TAG, vec![t]), Term::Const(1)))
                        .is_some()
                })
            }),
            VerificationExpressionKind::Call {
                callee:
                    VerificationCallee::Known {
                        operation: KnownOperation::List(ListOperation::IsEmpty),
                        ..
                    },
                arguments,
            } => arguments.first().is_some_and(|a| {
                self.expr_to_term(a, scope).is_some_and(|t| {
                    solver
                        .prove(&Fact::Eq(Term::App(SYMBOL_LEN, vec![t]), Term::Const(0)))
                        .is_some()
                })
            }),
            VerificationExpressionKind::Call {
                callee:
                    VerificationCallee::Known {
                        operation: KnownOperation::String(StringOperation::IsEmpty),
                        ..
                    },
                arguments,
            } => arguments.first().is_some_and(|a| {
                self.expr_to_term(a, scope).is_some_and(|t| {
                    solver
                        .prove(&Fact::Eq(
                            Term::App(SYMBOL_STR_LEN, vec![t]),
                            Term::Const(0),
                        ))
                        .is_some()
                })
            }),
            VerificationExpressionKind::Call {
                callee:
                    VerificationCallee::Trait {
                        reflexive_equality: true,
                        ..
                    },
                arguments,
            } => match arguments.as_slice() {
                [lhs_e, rhs_e] => match (
                    self.expr_to_term(lhs_e, scope),
                    self.expr_to_term(rhs_e, scope),
                ) {
                    (Some(lhs), Some(rhs)) => solver.prove(&Fact::Eq(lhs, rhs)).is_some(),
                    _ => false,
                },
                _ => false,
            },
            VerificationExpressionKind::Literal(_)
            | VerificationExpressionKind::Constant(_)
            | VerificationExpressionKind::Let { .. }
            | VerificationExpressionKind::Match { .. }
            | VerificationExpressionKind::Try { .. }
            | VerificationExpressionKind::Unary { .. }
            | VerificationExpressionKind::Struct { .. }
            | VerificationExpressionKind::Enum { .. }
            | VerificationExpressionKind::Tuple(_)
            | VerificationExpressionKind::TupleIndex { .. }
            | VerificationExpressionKind::Array { .. }
            | VerificationExpressionKind::Index { .. }
            | VerificationExpressionKind::Call { .. }
            | VerificationExpressionKind::FunctionReference { .. }
            | VerificationExpressionKind::Lambda { .. }
            | VerificationExpressionKind::Unsupported { .. } => false,
        }
    }

    fn prove_negated_predicate(
        &self,
        solver: &State,
        expr: &VerificationExpression,
        scope: EvaluationScope<'_>,
    ) -> bool {
        match solver.is_contradictory() {
            true => return true,
            false => {}
        }
        match &expr.kind {
            VerificationExpressionKind::Literal(VerificationLiteral::Boolean(false)) => true,
            VerificationExpressionKind::Literal(VerificationLiteral::Boolean(true)) => false,
            VerificationExpressionKind::Unary {
                operator: VerificationUnaryOperator::LogicalNot,
                operand,
            } => self.prove_predicate(solver, operand, scope),
            VerificationExpressionKind::And { left, right } => {
                match self.prove_negated_predicate(solver, left, scope) {
                    true => true,
                    false => self.prove_negated_predicate(solver, right, scope),
                }
            }
            VerificationExpressionKind::Or { left, right } => {
                match self.prove_negated_predicate(solver, left, scope) {
                    true => self.prove_negated_predicate(solver, right, scope),
                    false => false,
                }
            }
            VerificationExpressionKind::Old(inner) => scope.in_entry().is_some_and(|entry_scope| {
                self.prove_negated_predicate(solver, inner, entry_scope)
            }),
            VerificationExpressionKind::Primitive {
                operator,
                primitive,
                arguments,
            } => {
                match (matches!(primitive, Prim::F32 | Prim::F64), arguments.len()) {
                    (false, 2) => {}
                    _ => return false,
                }
                let lhs = match self.expr_to_term(&arguments[0], scope) {
                    Some(lhs) => lhs,
                    None => return false,
                };
                let rhs = match self.expr_to_term(&arguments[1], scope) {
                    Some(rhs) => rhs,
                    None => return false,
                };
                comparison_fact(*operator, lhs, rhs)
                    .and_then(|fact| negate_fact(&fact))
                    .is_some_and(|neg| solver.prove(&neg).is_some())
            }
            VerificationExpressionKind::Variable(var) => scope.current.get(*var).is_some_and(|t| {
                match solver.prove(&Fact::BoolFalse(t.clone())) {
                    Some(_) => true,
                    None => solver.prove(&Fact::Eq(t.clone(), Term::Const(0))).is_some(),
                }
            }),
            VerificationExpressionKind::Field { .. } => {
                self.expr_to_term(expr, scope).is_some_and(|t| {
                    match solver.prove(&Fact::BoolFalse(t.clone())) {
                        Some(_) => true,
                        None => solver.prove(&Fact::Eq(t, Term::Const(0))).is_some(),
                    }
                })
            }
            VerificationExpressionKind::Call {
                callee:
                    VerificationCallee::Known {
                        operation:
                            KnownOperation::Option(OptionOperation::IsSome)
                            | KnownOperation::Result(ResultOperation::IsOk),
                        ..
                    },
                arguments,
            } => arguments.first().is_some_and(|a| {
                self.expr_to_term(a, scope).is_some_and(|t| {
                    solver
                        .prove(&Fact::Eq(Term::App(SYMBOL_TAG, vec![t]), Term::Const(1)))
                        .is_some()
                })
            }),
            VerificationExpressionKind::Call {
                callee:
                    VerificationCallee::Known {
                        operation:
                            KnownOperation::Option(OptionOperation::IsNone)
                            | KnownOperation::Result(ResultOperation::IsErr),
                        ..
                    },
                arguments,
            } => arguments.first().is_some_and(|a| {
                self.expr_to_term(a, scope).is_some_and(|t| {
                    solver
                        .prove(&Fact::Eq(Term::App(SYMBOL_TAG, vec![t]), Term::Const(0)))
                        .is_some()
                })
            }),
            VerificationExpressionKind::Call {
                callee:
                    VerificationCallee::Known {
                        operation: KnownOperation::List(ListOperation::IsEmpty),
                        ..
                    },
                arguments,
            } => arguments.first().is_some_and(|a| {
                self.expr_to_term(a, scope).is_some_and(|t| {
                    solver
                        .prove(&Fact::Lt(Term::Const(0), Term::App(SYMBOL_LEN, vec![t])))
                        .is_some()
                })
            }),
            VerificationExpressionKind::Call {
                callee:
                    VerificationCallee::Known {
                        operation: KnownOperation::String(StringOperation::IsEmpty),
                        ..
                    },
                arguments,
            } => arguments.first().is_some_and(|a| {
                self.expr_to_term(a, scope).is_some_and(|t| {
                    solver
                        .prove(&Fact::Lt(
                            Term::Const(0),
                            Term::App(SYMBOL_STR_LEN, vec![t]),
                        ))
                        .is_some()
                })
            }),
            VerificationExpressionKind::Call {
                callee:
                    VerificationCallee::Trait {
                        structural_equality: true,
                        ..
                    },
                arguments,
            } => match arguments.as_slice() {
                [lhs_e, rhs_e] => match (
                    self.expr_to_term(lhs_e, scope),
                    self.expr_to_term(rhs_e, scope),
                ) {
                    (Some(lhs), Some(rhs)) => {
                        match solver.prove(&Fact::Ne(lhs.clone(), rhs.clone())) {
                            Some(_) => true,
                            None => match (&lhs_e.kind, &rhs_e.kind) {
                                (_, VerificationExpressionKind::Enum { variant_tag, .. }) => solver
                                    .prove(&Fact::Ne(
                                        Term::App(SYMBOL_TAG, vec![lhs]),
                                        Term::Const(variant_tag.index() as i128),
                                    ))
                                    .is_some(),
                                (VerificationExpressionKind::Enum { variant_tag, .. }, _) => solver
                                    .prove(&Fact::Ne(
                                        Term::App(SYMBOL_TAG, vec![rhs]),
                                        Term::Const(variant_tag.index() as i128),
                                    ))
                                    .is_some(),
                                _ => false,
                            },
                        }
                    }
                    _ => false,
                },
                _ => false,
            },
            VerificationExpressionKind::Literal(_)
            | VerificationExpressionKind::Constant(_)
            | VerificationExpressionKind::Let { .. }
            | VerificationExpressionKind::If { .. }
            | VerificationExpressionKind::Match { .. }
            | VerificationExpressionKind::Try { .. }
            | VerificationExpressionKind::Unary { .. }
            | VerificationExpressionKind::Struct { .. }
            | VerificationExpressionKind::Enum { .. }
            | VerificationExpressionKind::Tuple(_)
            | VerificationExpressionKind::TupleIndex { .. }
            | VerificationExpressionKind::Array { .. }
            | VerificationExpressionKind::Index { .. }
            | VerificationExpressionKind::Call { .. }
            | VerificationExpressionKind::FunctionReference { .. }
            | VerificationExpressionKind::Lambda { .. }
            | VerificationExpressionKind::Forall { .. }
            | VerificationExpressionKind::Unsupported { .. } => false,
        }
    }

    /// Choke point: assume a pure boolean predicate holds (or its negation if `truth == false`).
    /// Returns `true` only when the assumption was modeled cleanly.
    fn assume_predicate(
        &self,
        solver: &mut State,
        expr: &VerificationExpression,
        truth: bool,
        scope: EvaluationScope<'_>,
    ) -> bool {
        match &expr.kind {
            VerificationExpressionKind::Literal(VerificationLiteral::Boolean(b)) => {
                match *b == truth {
                    true => {}
                    false => {
                        solver.assume(Fact::Lt(Term::Const(0), Term::Const(0)));
                    }
                }
                true
            }
            VerificationExpressionKind::And { left, right } => match truth {
                true => {
                    let a = self.assume_predicate(solver, left, true, scope);
                    let b = self.assume_predicate(solver, right, true, scope);
                    match a {
                        true => b,
                        false => false,
                    }
                }
                false => false,
            },
            VerificationExpressionKind::Or { left, right } => match truth {
                false => {
                    let a = self.assume_predicate(solver, left, false, scope);
                    let b = self.assume_predicate(solver, right, false, scope);
                    match a {
                        true => b,
                        false => false,
                    }
                }
                true => false,
            },
            VerificationExpressionKind::Unary {
                operator: VerificationUnaryOperator::LogicalNot,
                operand,
            } => self.assume_predicate(solver, operand, !truth, scope),
            VerificationExpressionKind::Old(inner) => scope.in_entry().is_some_and(|entry_scope| {
                self.assume_predicate(solver, inner, truth, entry_scope)
            }),
            VerificationExpressionKind::Primitive {
                operator,
                primitive,
                arguments,
            } => {
                match (matches!(primitive, Prim::F32 | Prim::F64), arguments.len()) {
                    (false, 2) => {}
                    _ => return false,
                }
                let lhs = match self.expr_to_term(&arguments[0], scope) {
                    Some(lhs) => lhs,
                    None => return false,
                };
                let rhs = match self.expr_to_term(&arguments[1], scope) {
                    Some(rhs) => rhs,
                    None => return false,
                };
                let fact = match comparison_fact(*operator, lhs, rhs) {
                    Some(fact) => fact,
                    None => return false,
                };
                let target = match truth {
                    true => Some(fact),
                    false => negate_fact(&fact),
                };
                match target {
                    Some(f) => {
                        solver.assume(f);
                        true
                    }
                    None => false,
                }
            }
            VerificationExpressionKind::Variable(var) => match scope.current.get(*var) {
                Some(term) => {
                    assume_bool(solver, term.clone(), truth);
                    true
                }
                None => false,
            },
            VerificationExpressionKind::Field { .. } => match self.expr_to_term(expr, scope) {
                Some(term) => {
                    assume_bool(solver, term, truth);
                    true
                }
                None => false,
            },
            VerificationExpressionKind::Call {
                callee:
                    VerificationCallee::Known {
                        operation:
                            KnownOperation::Option(OptionOperation::IsSome)
                            | KnownOperation::Result(ResultOperation::IsOk),
                        ..
                    },
                arguments,
            } => match arguments.first().and_then(|a| self.expr_to_term(a, scope)) {
                Some(t) => {
                    let expected_tag = match truth {
                        true => 0,
                        false => 1,
                    };
                    solver.assume(Fact::Eq(
                        Term::App(SYMBOL_TAG, vec![t]),
                        Term::Const(expected_tag),
                    ));
                    true
                }
                None => false,
            },
            VerificationExpressionKind::Call {
                callee:
                    VerificationCallee::Known {
                        operation:
                            KnownOperation::Option(OptionOperation::IsNone)
                            | KnownOperation::Result(ResultOperation::IsErr),
                        ..
                    },
                arguments,
            } => match arguments.first().and_then(|a| self.expr_to_term(a, scope)) {
                Some(t) => {
                    let expected_tag = match truth {
                        true => 1,
                        false => 0,
                    };
                    solver.assume(Fact::Eq(
                        Term::App(SYMBOL_TAG, vec![t]),
                        Term::Const(expected_tag),
                    ));
                    true
                }
                None => false,
            },
            VerificationExpressionKind::Call {
                callee:
                    VerificationCallee::Known {
                        operation: KnownOperation::List(ListOperation::IsEmpty),
                        ..
                    },
                arguments,
            } => match arguments.first().and_then(|a| self.expr_to_term(a, scope)) {
                Some(t) => {
                    let len = Term::App(SYMBOL_LEN, vec![t]);
                    match truth {
                        true => {
                            solver.assume(Fact::Eq(len, Term::Const(0)));
                        }
                        false => {
                            solver.assume(Fact::Lt(Term::Const(0), len));
                        }
                    }
                    true
                }
                None => false,
            },
            VerificationExpressionKind::Call {
                callee:
                    VerificationCallee::Known {
                        operation: KnownOperation::String(StringOperation::IsEmpty),
                        ..
                    },
                arguments,
            } => match arguments.first().and_then(|a| self.expr_to_term(a, scope)) {
                Some(t) => {
                    let len = Term::App(SYMBOL_STR_LEN, vec![t]);
                    match truth {
                        true => {
                            solver.assume(Fact::Eq(len, Term::Const(0)));
                        }
                        false => {
                            solver.assume(Fact::Lt(Term::Const(0), len));
                        }
                    }
                    true
                }
                None => false,
            },
            VerificationExpressionKind::Call {
                callee:
                    VerificationCallee::Trait {
                        structural_equality: true,
                        ..
                    },
                arguments,
            } => match arguments.as_slice() {
                [lhs_e, rhs_e] => match (
                    self.expr_to_term(lhs_e, scope),
                    self.expr_to_term(rhs_e, scope),
                ) {
                    (Some(lhs), Some(rhs)) => {
                        match truth {
                            true => {
                                solver.assume(Fact::Eq(lhs.clone(), rhs.clone()));
                                match (&lhs_e.kind, &rhs_e.kind) {
                                    (_, VerificationExpressionKind::Enum { variant_tag, .. }) => {
                                        solver.assume(Fact::Eq(
                                            Term::App(SYMBOL_TAG, vec![lhs]),
                                            Term::Const(variant_tag.index() as i128),
                                        ));
                                    }
                                    (VerificationExpressionKind::Enum { variant_tag, .. }, _) => {
                                        solver.assume(Fact::Eq(
                                            Term::App(SYMBOL_TAG, vec![rhs]),
                                            Term::Const(variant_tag.index() as i128),
                                        ));
                                    }
                                    _ => {}
                                }
                            }
                            false => {
                                solver.assume(Fact::Ne(lhs, rhs));
                            }
                        }
                        true
                    }
                    _ => false,
                },
                _ => false,
            },
            VerificationExpressionKind::Literal(_)
            | VerificationExpressionKind::Constant(_)
            | VerificationExpressionKind::Let { .. }
            | VerificationExpressionKind::If { .. }
            | VerificationExpressionKind::Match { .. }
            | VerificationExpressionKind::Try { .. }
            | VerificationExpressionKind::Unary { .. }
            | VerificationExpressionKind::Struct { .. }
            | VerificationExpressionKind::Enum { .. }
            | VerificationExpressionKind::Tuple(_)
            | VerificationExpressionKind::TupleIndex { .. }
            | VerificationExpressionKind::Array { .. }
            | VerificationExpressionKind::Index { .. }
            | VerificationExpressionKind::Call { .. }
            | VerificationExpressionKind::FunctionReference { .. }
            | VerificationExpressionKind::Lambda { .. }
            | VerificationExpressionKind::Forall { .. }
            | VerificationExpressionKind::Unsupported { .. } => false,
        }
    }

    /// Pure expression-to-term translation for contract clauses and measures.
    fn expr_to_term(
        &self,
        expr: &VerificationExpression,
        scope: EvaluationScope<'_>,
    ) -> Option<Term> {
        match &expr.kind {
            VerificationExpressionKind::Literal(lit) => self.literal_to_term(lit),
            VerificationExpressionKind::Variable(var) => scope.current.get(*var).cloned(),
            VerificationExpressionKind::Constant(const_id) => Some(const_var(*const_id)),
            VerificationExpressionKind::Old(inner) => {
                let entry_scope = scope.in_entry()?;
                self.expr_to_term(inner, entry_scope)
            }
            VerificationExpressionKind::Field { base, field_index } => {
                let base_term = self.expr_to_term(base, scope)?;
                match &base.type_ {
                    VerificationType::Constructed { constructor, .. } => {
                        Some(field_term(base_term, *constructor, *field_index))
                    }
                    VerificationType::Primitive(_)
                    | VerificationType::Parameter(_)
                    | VerificationType::Tuple(_)
                    | VerificationType::Array(_)
                    | VerificationType::Function { .. }
                    | VerificationType::Context { .. }
                    | VerificationType::Unit
                    | VerificationType::SelfType
                    | VerificationType::Unknown => None,
                }
            }
            VerificationExpressionKind::TupleIndex {
                base,
                element_index,
            } => {
                let base_term = self.expr_to_term(base, scope)?;
                Some(Term::App(tuple_symbol(*element_index), vec![base_term]))
            }
            VerificationExpressionKind::Unary {
                operator: VerificationUnaryOperator::Negate,
                operand,
            } => match &expr.type_ {
                VerificationType::Primitive(Prim::F32 | Prim::F64 | Prim::U128) => None,
                VerificationType::Primitive(_)
                | VerificationType::Parameter(_)
                | VerificationType::Tuple(_)
                | VerificationType::Array(_)
                | VerificationType::Constructed { .. }
                | VerificationType::Function { .. }
                | VerificationType::Context { .. }
                | VerificationType::Unit
                | VerificationType::SelfType
                | VerificationType::Unknown => {
                    let op = self.expr_to_term(operand, scope)?;
                    Some(Term::sub(Term::Const(0), op))
                }
            },
            VerificationExpressionKind::Primitive {
                operator,
                primitive,
                arguments,
            } => {
                match (matches!(primitive, Prim::F32 | Prim::F64), arguments.len()) {
                    (false, 2) => {}
                    _ => return None,
                }
                let lhs = self.expr_to_term(&arguments[0], scope)?;
                let rhs = self.expr_to_term(&arguments[1], scope)?;
                match operator {
                    VerificationPrimitiveOperator::Add => Some(Term::add(lhs, rhs)),
                    VerificationPrimitiveOperator::Subtract => Some(Term::sub(lhs, rhs)),
                    VerificationPrimitiveOperator::Multiply => Some(Term::mul(lhs, rhs)),
                    VerificationPrimitiveOperator::Divide => Some(Term::tdiv(lhs, rhs)),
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
                    | VerificationPrimitiveOperator::GreaterThanOrEqual => None,
                }
            }
            VerificationExpressionKind::Call {
                callee: VerificationCallee::Known { operation, .. },
                arguments,
            } => match operation {
                KnownOperation::List(ListOperation::Length) => {
                    let xs = self.expr_to_term(arguments.first()?, scope)?;
                    Some(Term::App(SYMBOL_LEN, vec![xs]))
                }
                KnownOperation::List(ListOperation::At) => {
                    let xs = self.expr_to_term(arguments.first()?, scope)?;
                    let idx = self.expr_to_term(arguments.get(1)?, scope)?;
                    Some(Term::App(SYMBOL_AT, vec![xs, idx]))
                }
                KnownOperation::String(StringOperation::Length) => {
                    let s = self.expr_to_term(arguments.first()?, scope)?;
                    Some(Term::App(SYMBOL_STR_LEN, vec![s]))
                }
                KnownOperation::Option(OptionOperation::WithDefault) => {
                    let opt = self.expr_to_term(arguments.first()?, scope)?;
                    let def = self.expr_to_term(arguments.get(1)?, scope)?;
                    Some(Term::App(SYMBOL_OPTION_WITH_DEFAULT, vec![opt, def]))
                }
                KnownOperation::Map(MapOperation::Get) => {
                    let map = self.expr_to_term(arguments.first()?, scope)?;
                    let key = self.expr_to_term(arguments.last()?, scope)?;
                    Some(Term::App(SYMBOL_MAP_GET, vec![map, key]))
                }
                KnownOperation::List(_)
                | KnownOperation::String(_)
                | KnownOperation::Set(_)
                | KnownOperation::Map(_)
                | KnownOperation::Option(_)
                | KnownOperation::Result(_)
                | KnownOperation::Path(_)
                | KnownOperation::FileSystem(_) => None,
            },
            VerificationExpressionKind::Call {
                callee: VerificationCallee::Direct { function, .. },
                arguments,
            } => match self
                .program
                .functions
                .get(function)
                .is_some_and(|f| f.is_pure)
            {
                true => {
                    let mut lowered = Vec::with_capacity(arguments.len());
                    for arg in arguments {
                        lowered.push(self.expr_to_term(arg, scope)?);
                    }
                    Some(Term::App(fn_symbol(*function), lowered))
                }
                false => None,
            },
            VerificationExpressionKind::Enum {
                constructor,
                variant_tag,
                fields,
                ..
            } => {
                let mut fterms = Vec::with_capacity(fields.len());
                for f in fields {
                    fterms.push(self.expr_to_term(f, scope)?);
                }
                Some(Term::App(
                    enum_ctor_symbol(*constructor, variant_tag.index()),
                    fterms,
                ))
            }
            VerificationExpressionKind::Let { .. }
            | VerificationExpressionKind::If { .. }
            | VerificationExpressionKind::Match { .. }
            | VerificationExpressionKind::And { .. }
            | VerificationExpressionKind::Or { .. }
            | VerificationExpressionKind::Try { .. }
            | VerificationExpressionKind::Unary { .. }
            | VerificationExpressionKind::Struct { .. }
            | VerificationExpressionKind::Tuple(_)
            | VerificationExpressionKind::Array { .. }
            | VerificationExpressionKind::Index { .. }
            | VerificationExpressionKind::Call { .. }
            | VerificationExpressionKind::FunctionReference { .. }
            | VerificationExpressionKind::Lambda { .. }
            | VerificationExpressionKind::Forall { .. }
            | VerificationExpressionKind::Unsupported { .. } => None,
        }
    }

    fn literal_to_term(&self, lit: &VerificationLiteral) -> Option<Term> {
        match lit {
            VerificationLiteral::Integer {
                magnitude,
                negative,
                ..
            } => match *negative {
                true => match *magnitude == (i128::MAX as u128).saturating_add(1) {
                    true => Some(Term::Const(i128::MIN)),
                    false => i128::try_from(*magnitude).ok().map(|v| Term::Const(-v)),
                },
                false => i128::try_from(*magnitude).ok().map(Term::Const),
            },
            VerificationLiteral::Boolean(b) => Some(Term::Const(i128::from(*b))),
            VerificationLiteral::Character(c) => Some(Term::Const(*c as i128)),
            VerificationLiteral::Unit => Some(Term::Const(0)),
            VerificationLiteral::Float(_) | VerificationLiteral::String(_) => None,
        }
    }

    fn bind_pattern(&mut self, ps: &mut PathState, pattern: &VerificationPattern, value: &Term) {
        match &pattern.kind {
            VerificationPatternKind::Wildcard | VerificationPatternKind::Literal(_) => {}
            VerificationPatternKind::Bind {
                variable,
                subpattern,
            } => {
                let bound = match value {
                    Term::Const(_) | Term::Var(_) => value.clone(),
                    Term::Add(..)
                    | Term::Sub(..)
                    | Term::Mul(..)
                    | Term::TDiv(..)
                    | Term::App(..) => {
                        let v = self.fresh_term("bind");
                        ps.solver.assume(Fact::Eq(v.clone(), value.clone()));
                        v
                    }
                };
                ps.environment = ps.environment.with(*variable, bound.clone());
                match subpattern {
                    Some(sub) => self.bind_pattern(ps, sub, &bound),
                    None => {}
                }
            }
            VerificationPatternKind::Tuple(elements) => {
                for (idx, elem_pat) in elements.iter().enumerate() {
                    let proj = Term::App(tuple_symbol(idx), vec![value.clone()]);
                    self.assume_path_type_invariants(ps, &proj, &elem_pat.type_);
                    self.bind_pattern(ps, elem_pat, &proj);
                }
            }
            VerificationPatternKind::Struct {
                constructor,
                fields,
            } => {
                for f in fields {
                    let proj = field_term(value.clone(), *constructor, f.field_index);
                    self.assume_path_type_invariants(ps, &proj, &f.pattern.type_);
                    self.bind_pattern(ps, &f.pattern, &proj);
                }
            }
            VerificationPatternKind::Variant {
                constructor,
                variant_tag,
                fields,
            } => {
                let mut fterms = Vec::with_capacity(fields.len());
                for (idx, f) in fields.iter().enumerate() {
                    let proj = Term::App(
                        enum_symbol(*constructor, variant_tag.index(), idx),
                        vec![value.clone()],
                    );
                    self.assume_path_type_invariants(ps, &proj, &f.pattern.type_);
                    self.bind_pattern(ps, &f.pattern, &proj);
                    fterms.push(proj);
                }
                ps.solver.assume(Fact::Eq(
                    value.clone(),
                    Term::App(enum_ctor_symbol(*constructor, variant_tag.index()), fterms),
                ));
            }
            VerificationPatternKind::Array { .. }
            | VerificationPatternKind::Or(_)
            | VerificationPatternKind::Unsupported { .. } => {}
        }
    }

    fn assume_pattern_matches(
        &mut self,
        ps: &mut PathState,
        pattern: &VerificationPattern,
        value: &Term,
    ) {
        self.bind_pattern(ps, pattern, value);
        match &pattern.kind {
            VerificationPatternKind::Literal(lit) => match lit {
                VerificationLiteral::Integer { .. } | VerificationLiteral::Character(_) => {
                    match self.literal_to_term(lit) {
                        Some(t) => {
                            ps.solver.assume(Fact::Eq(value.clone(), t));
                        }
                        None => {}
                    }
                }
                VerificationLiteral::Boolean(true) => {
                    ps.solver.assume(Fact::BoolTrue(value.clone()));
                }
                VerificationLiteral::Boolean(false) => {
                    ps.solver.assume(Fact::BoolFalse(value.clone()));
                }
                VerificationLiteral::Float(_) | VerificationLiteral::String(_) => {
                    ps.incomplete_assumptions = true;
                }
                VerificationLiteral::Unit => {}
            },
            VerificationPatternKind::Variant { variant_tag, .. } => {
                let tag = Term::App(SYMBOL_TAG, vec![value.clone()]);
                ps.solver
                    .assume(Fact::Eq(tag, Term::Const(variant_tag.index() as i128)));
            }
            VerificationPatternKind::Array { .. } | VerificationPatternKind::Or(_) => {
                ps.incomplete_assumptions = true;
            }
            VerificationPatternKind::Unsupported { .. } => {
                ps.saw_unsupported = true;
                ps.incomplete_assumptions = true;
            }
            VerificationPatternKind::Wildcard
            | VerificationPatternKind::Bind { .. }
            | VerificationPatternKind::Tuple(_)
            | VerificationPatternKind::Struct { .. } => {}
        }
    }

    fn assume_pattern_refuted(
        &self,
        solver: &mut State,
        pattern: &VerificationPattern,
        value: &Term,
    ) {
        match &pattern.kind {
            VerificationPatternKind::Wildcard => {
                solver.assume(Fact::Lt(Term::Const(0), Term::Const(0)));
            }
            VerificationPatternKind::Bind {
                subpattern: None, ..
            } => {
                solver.assume(Fact::Lt(Term::Const(0), Term::Const(0)));
            }
            VerificationPatternKind::Literal(lit) => match lit {
                VerificationLiteral::Integer { .. } | VerificationLiteral::Character(_) => {
                    match self.literal_to_term(lit) {
                        Some(t) => {
                            solver.assume(Fact::Ne(value.clone(), t));
                        }
                        None => {}
                    }
                }
                VerificationLiteral::Boolean(true) => {
                    solver.assume(Fact::BoolFalse(value.clone()));
                }
                VerificationLiteral::Boolean(false) => {
                    solver.assume(Fact::BoolTrue(value.clone()));
                }
                VerificationLiteral::Float(_)
                | VerificationLiteral::String(_)
                | VerificationLiteral::Unit => {}
            },
            VerificationPatternKind::Variant {
                variant_tag,
                fields,
                ..
            } => {
                // Only refute the variant tag when every field sub-pattern is irrefutable.
                // Otherwise (e.g. `.Some(0)`), subsequent `.Some(_)` arms remain reachable!
                let all_fields_irrefutable = fields.iter().all(|f| {
                    matches!(
                        f.pattern.kind,
                        VerificationPatternKind::Wildcard
                            | VerificationPatternKind::Bind {
                                subpattern: None,
                                ..
                            }
                    )
                });
                if all_fields_irrefutable {
                    let tag = Term::App(SYMBOL_TAG, vec![value.clone()]);
                    solver.assume(Fact::Ne(tag, Term::Const(variant_tag.index() as i128)));
                }
            }
            VerificationPatternKind::Bind {
                subpattern: Some(_),
                ..
            }
            | VerificationPatternKind::Tuple(_)
            | VerificationPatternKind::Struct { .. }
            | VerificationPatternKind::Array { .. }
            | VerificationPatternKind::Or(_)
            | VerificationPatternKind::Unsupported { .. } => {}
        }
    }

    fn try_counterexample(
        &self,
        solver: &State,
        expr: &VerificationExpression,
        scope: EvaluationScope<'_>,
    ) -> Option<String> {
        if let VerificationExpressionKind::Primitive {
            operator,
            primitive,
            arguments,
        } = &expr.kind
        {
            match (matches!(primitive, Prim::F32 | Prim::F64), arguments.len()) {
                (false, 2) => {
                    let lhs = self.expr_to_term(&arguments[0], scope)?;
                    let rhs = self.expr_to_term(&arguments[1], scope)?;
                    let fact = comparison_fact(*operator, lhs, rhs)?;
                    let neg = negate_fact(&fact)?;
                    return crate::smt::find_counterexample(
                        &solver.env,
                        &[vec![neg]],
                        &self.term_names,
                    );
                }
                _ => {}
            }
        }
        None
    }
}

fn field_term(base: Term, constructor: TyConId, field_index: FieldId) -> Term {
    Term::App(field_symbol(constructor, field_index), vec![base])
}

fn comparison_fact(operator: VerificationPrimitiveOperator, lhs: Term, rhs: Term) -> Option<Fact> {
    Some(match operator {
        VerificationPrimitiveOperator::StructuralEqual => Fact::Eq(lhs, rhs),
        VerificationPrimitiveOperator::StructuralNotEqual => Fact::Ne(lhs, rhs),
        VerificationPrimitiveOperator::LessThan => Fact::Lt(lhs, rhs),
        VerificationPrimitiveOperator::LessThanOrEqual => Fact::Le(lhs, rhs),
        VerificationPrimitiveOperator::GreaterThan => Fact::Lt(rhs, lhs),
        VerificationPrimitiveOperator::GreaterThanOrEqual => Fact::Le(rhs, lhs),
        VerificationPrimitiveOperator::Add
        | VerificationPrimitiveOperator::Subtract
        | VerificationPrimitiveOperator::Multiply
        | VerificationPrimitiveOperator::Divide
        | VerificationPrimitiveOperator::Remainder
        | VerificationPrimitiveOperator::BitwiseAnd
        | VerificationPrimitiveOperator::BitwiseOr
        | VerificationPrimitiveOperator::BitwiseXor
        | VerificationPrimitiveOperator::FloatEqual
        | VerificationPrimitiveOperator::FloatNotEqual => return None,
    })
}

fn negate_fact(fact: &Fact) -> Option<Fact> {
    Some(match fact {
        Fact::Eq(a, b) => Fact::Ne(a.clone(), b.clone()),
        Fact::Ne(a, b) => Fact::Eq(a.clone(), b.clone()),
        Fact::Le(a, b) => Fact::Lt(b.clone(), a.clone()),
        Fact::Lt(a, b) => Fact::Le(b.clone(), a.clone()),
        Fact::BoolTrue(t) => Fact::BoolFalse(t.clone()),
        Fact::BoolFalse(t) => Fact::BoolTrue(t.clone()),
    })
}

fn emit_failure(
    diagnostics: &mut Diagnostics,
    span: Span,
    message: &str,
    counterexample: Option<&str>,
) {
    let mut diag = Diagnostic::templated("verification-failed", span);
    diag.bind("obligation", message.to_string());
    if let Some(ce) = counterexample {
        diag.note(format!("counterexample: {ce}"));
    }
    diagnostics.push(diag);
}

fn expr_contains_unsupported(expr: &VerificationExpression) -> bool {
    match &expr.kind {
        VerificationExpressionKind::Unsupported { .. } => true,
        VerificationExpressionKind::And { left, right }
        | VerificationExpressionKind::Or { left, right } => match expr_contains_unsupported(left) {
            true => true,
            false => expr_contains_unsupported(right),
        },
        VerificationExpressionKind::If {
            condition,
            then_branch,
            else_branch,
        } => match expr_contains_unsupported(condition) {
            true => true,
            false => match expr_contains_unsupported(then_branch) {
                true => true,
                false => expr_contains_unsupported(else_branch),
            },
        },
        VerificationExpressionKind::Unary { operand, .. }
        | VerificationExpressionKind::Old(operand)
        | VerificationExpressionKind::Try { base: operand, .. }
        | VerificationExpressionKind::Field { base: operand, .. }
        | VerificationExpressionKind::TupleIndex { base: operand, .. } => {
            expr_contains_unsupported(operand)
        }
        VerificationExpressionKind::Primitive { arguments, .. }
        | VerificationExpressionKind::Call { arguments, .. }
        | VerificationExpressionKind::Tuple(arguments)
        | VerificationExpressionKind::Enum {
            fields: arguments, ..
        }
        | VerificationExpressionKind::Struct {
            fields: arguments, ..
        }
        | VerificationExpressionKind::Array {
            elements: arguments,
            ..
        } => arguments.iter().any(expr_contains_unsupported),
        VerificationExpressionKind::Index { base, index, .. } => {
            match expr_contains_unsupported(base) {
                true => true,
                false => expr_contains_unsupported(index),
            }
        }
        VerificationExpressionKind::Forall {
            condition, body, ..
        } => match condition.as_deref().is_some_and(expr_contains_unsupported) {
            true => true,
            false => expr_contains_unsupported(body),
        },
        VerificationExpressionKind::Let { value, body, .. } => {
            match expr_contains_unsupported(value) {
                true => true,
                false => expr_contains_unsupported(body),
            }
        }
        VerificationExpressionKind::Match { scrutinee, arms } => {
            match expr_contains_unsupported(scrutinee) {
                true => true,
                false => arms.iter().any(|arm| {
                    match arm.guard.as_ref().is_some_and(expr_contains_unsupported) {
                        true => true,
                        false => expr_contains_unsupported(&arm.body),
                    }
                }),
            }
        }
        VerificationExpressionKind::Lambda { body, .. } => expr_contains_unsupported(body),
        VerificationExpressionKind::Literal(_)
        | VerificationExpressionKind::Variable(_)
        | VerificationExpressionKind::Constant(_)
        | VerificationExpressionKind::FunctionReference { .. } => false,
    }
}

fn collect_assumed_foralls(
    expr: &VerificationExpression,
    env: &Environment,
    out: &mut Vec<AssumedForall>,
) {
    match &expr.kind {
        VerificationExpressionKind::And { left, right } => {
            collect_assumed_foralls(left, env, out);
            collect_assumed_foralls(right, env, out);
        }
        VerificationExpressionKind::Forall {
            variable,
            variable_type,
            condition,
            body,
            ..
        } => {
            out.push(AssumedForall {
                variable: *variable,
                variable_type: variable_type.clone(),
                condition: condition.as_deref().cloned(),
                body: (**body).clone(),
                environment: env.clone(),
            });
        }
        VerificationExpressionKind::Literal(_)
        | VerificationExpressionKind::Variable(_)
        | VerificationExpressionKind::Constant(_)
        | VerificationExpressionKind::Let { .. }
        | VerificationExpressionKind::If { .. }
        | VerificationExpressionKind::Match { .. }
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
        | VerificationExpressionKind::Old(_)
        | VerificationExpressionKind::Unsupported { .. } => {}
    }
}

#[cfg(test)]
pub(crate) fn verify_source_for_tests(source: &str) -> (Diagnostics, VerificationReport) {
    let checked = crate::lower::tests::check_source_for_tests(source);
    let program = crate::lower::lower_program(&checked);
    let mut diagnostics = Diagnostics::new();
    let report = verify_program(&program, &checked, None, &mut diagnostics);
    (diagnostics, report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verify_source(source: &str) -> (Diagnostics, VerificationReport) {
        verify_source_for_tests(source)
    }

    #[test]
    fn valid_clamp_and_old_postcondition_verify() {
        let (diags, _) = verify_source(
            "fn inc(v: Int, max: Int): Int
                requires (0 <= v && v <= max && max < 1000)
                ensures (0 <= return && return <= max && return >= old(v))
            {
                if (v < max) { v + 1 } else { max }
            }",
        );
        assert!(!diags.has_errors(), "unexpected errors: {:?}", diags.items);
    }

    #[test]
    fn broken_postcondition_fails_with_verification_failed() {
        let (diags, _) = verify_source(
            "fn bad(x: Int): Int
                requires (x >= 0 && x < 100)
                ensures (return > x + 1)
            {
                x + 1
            }",
        );
        assert!(diags.has_errors());
        assert!(diags
            .items
            .iter()
            .any(|d| d.code.as_deref() == Some("verification-failed")));
    }

    #[test]
    fn callee_old_in_ensures_does_not_leak_caller_entry_environment() {
        // Regression test for the R10 stale `old_subst` ex-falso bug:
        // calling `id(0)` inside `caller(1)` must bind `id`'s `old(p)` to `0`, NOT `1`!
        let (diags, _) = verify_source(
            "fn id(p: Int): Int
                ensures (return == old(p))
            {
                p
            }
            fn caller(x: Int): Int
                requires (x == 1)
                ensures (false)
            {
                let _ = id(0);
                x
            }",
        );
        assert!(
            diags.has_errors(),
            "stale old_subst ex-falso must NOT prove `ensures (false)`"
        );
    }

    #[test]
    fn struct_invariant_checked_at_construction() {
        let (diags, _) = verify_source(
            "struct Positive {
                n: Int,
                invariant (self.n > 0),
            }
            fn bad_ctor(): Positive {
                Positive { n: 0 }
            }",
        );
        assert!(diags.has_errors());
    }

    #[test]
    fn division_by_zero_rejected_unless_proven_nonzero() {
        let (bad, _) = verify_source(
            "fn div_bad(a: Int, b: Int): Int
                requires (a >= 0 && a <= 10)
            {
                a / b
            }",
        );
        assert!(bad.has_errors());

        let (good, _) = verify_source(
            "fn div_good(a: Int, b: Int): Int
                requires (a >= 0 && a <= 10 && b > 0)
            {
                a / b
            }",
        );
        assert!(!good.has_errors(), "unexpected errors: {:?}", good.items);
    }

    #[test]
    fn forall_universal_intro_and_vacuous_pass() {
        let (good, _) = verify_source(
            "fn tautologies(x: Int): Int
                requires (x >= 0)
                ensures (forall (k: Int) (k == k))
                ensures (forall (m: Int) (m >= 0 => m + 1 > 0))
                ensures (forall (k: Int) (k < k => k == 99))
            {
                x
            }",
        );
        assert!(!good.has_errors(), "unexpected errors: {:?}", good.items);
    }

    #[test]
    fn forall_bounded_array_instantiation_and_out_of_range_rejection() {
        let (good, _) = verify_source(
            "fn first_nonneg(xs: [Int]): Int
                requires (xs.length() > 0)
                requires (forall (k: Int) (0 <= k && k < xs.length() => xs.at(k) >= 0))
                ensures (return >= 0)
            {
                xs.at(0)
            }",
        );
        assert!(!good.has_errors(), "unexpected errors: {:?}", good.items);

        let (bad, _) = verify_source(
            "fn out_of_range(xs: [Int]): Int
                requires (xs.length() > 0)
                requires (forall (k: Int) (k > 100 => xs.at(k) >= 0))
                ensures (return >= 0)
            {
                xs.at(0)
            }",
        );
        assert!(
            bad.has_errors(),
            "out-of-range forall must NOT prove xs.at(0) >= 0"
        );
    }

    #[test]
    fn negated_forall_fails_closed() {
        let (bad, _) = verify_source(
            "fn neg_forall(): Int
                requires (!(forall (k: Int) (k >= 0)))
                ensures (false)
            {
                0
            }",
        );
        assert!(bad.has_errors(), "negated forall must NOT prove false");
    }

    #[test]
    fn projection_preserves_option_field_equality_and_bool_field_gates() {
        // Astra `projection` repro: identity preserves Option<Int> field equality and
        // boolean struct field gates behave identically to scalar booleans.
        let (ok, _) = verify_source(
            r#"export struct State {
    stopped: Bool,
    vote: Option<Int>,
}
export fn identity(s: State): State
    ensures (return.vote == s.vote)
    ensures (return.stopped == s.stopped)
{ s }
export fn canRun(s: State): Bool
    ensures (return == false || !s.stopped)
{ if (s.stopped) { false } else { true } }
export fn scalar(stopped: Bool): Bool
    ensures (return == false || !stopped)
{ if (stopped) { false } else { true } }
"#,
        );
        assert!(
            !ok.has_errors(),
            "projection repro must pass: {:?}",
            ok.items
        );

        // Negative control: flipped boolean gate must still fail.
        let (bad_gate, _) = verify_source(
            r#"export struct State {
    stopped: Bool,
    vote: Option<Int>,
}
export fn brokenRun(s: State): Bool
    ensures (return == false || !s.stopped)
{ if (s.stopped) { true } else { false } }
"#,
        );
        assert!(
            bad_gate.has_errors(),
            "broken boolean field gate must be rejected"
        );
    }

    #[test]
    fn collections_list_push_and_measured_recursion_contracts_verify() {
        // Astra `collections` repro: single list push proves length growth and new last element.
        let (ok_push, _) = verify_source(
            r#"from "platform/effect" import { Allocator };
export fn append<C: Allocator>(ctx: C, xs: [Int], value: Int): [Int]
    ensures (return.length() == xs.length() + 1)
    ensures (return.at(xs.length()) == value)
{ xs.push(ctx, value) }
"#,
        );
        assert!(
            !ok_push.has_errors(),
            "collections repro must pass: {:?}",
            ok_push.items
        );

        // Negative control: out-of-bounds index after push must be rejected.
        let (bad_idx, _) = verify_source(
            r#"from "platform/effect" import { Allocator };
export fn badAppend<C: Allocator>(ctx: C, xs: [Int], value: Int): [Int]
    ensures (return.at(xs.length() + 1) == value)
{ xs.push(ctx, value) }
"#,
        );
        assert!(
            bad_idx.has_errors(),
            "out-of-bounds index after List.push must be rejected"
        );

        // Astra `recursive` repro: measured self-recursion reuses contract soundly.
        let (ok_rec, _) = verify_source(
            r#"export fn advance(n: Int): Int
    requires (0 <= n && n <= 10)
    ensures (n <= return && return <= 10)
    decreases (10 - n)
{ if (n < 10) { advance(n + 1) } else { n } }
"#,
        );
        assert!(
            !ok_rec.has_errors(),
            "recursive repro must pass: {:?}",
            ok_rec.items
        );

        // Negative control: non-decreasing self-recursion must NOT assume ensures (no ex-falso!).
        let (bad_rec, _) = verify_source(
            r#"export fn loopBad(n: Int): Int
    requires (0 <= n && n <= 10)
    ensures (return == 999)
    decreases (10 - n)
{ if (n < 10) { loopBad(n) } else { 999 } }
"#,
        );
        assert!(
            bad_rec.has_errors(),
            "non-decreasing recursion must fail closed"
        );
    }

    #[test]
    fn record_update_preserves_map_and_set_fields_while_rejecting_mutation() {
        let (ok, _) = verify_source(
            r#"from "core/orderedmap" import { OrderedMap };

export struct State {
    name: Str,
    items: OrderedMap<Str, Int>,
    pending: [Int],
}

export fn rename(s: State, name: Str): State
    ensures (return.items == s.items)
    ensures (return.pending == s.pending)
{
    State { ..s, name }
}
"#,
        );
        assert!(
            !ok.has_errors(),
            "record update preserving OrderedMap/List fields must pass: {:?}",
            ok.items
        );

        // Negative control: mutating the asserted OrderedMap field must fail.
        let (bad_mut, _) = verify_source(
            r#"from "core/orderedmap" import { OrderedMap };
from "platform/effect" import { Allocator };

export struct State {
    name: Str,
    items: OrderedMap<Str, Int>,
}

export fn mutateItems<C: Allocator>(ctx: C, s: State, name: Str): State
    ensures (return.items == s.items)
{
    State { ..s, name, items: s.items.insert(ctx, "k", 1) }
}
"#,
        );
        assert!(
            bad_mut.has_errors(),
            "mutated OrderedMap field must NOT prove return.items == s.items"
        );

        // SPEC 7.2: OrderedMap<Str, Float> has reflexive equality (NaN == NaN, -0.0 == +0.0),
        // so unchanged value transport proves return.scores == s.scores, while mutating it fails.
        let (ok_float_map, _) = verify_source(
            r#"from "core/orderedmap" import { OrderedMap };

export struct State {
    scores: OrderedMap<Str, Float>,
}

export fn keepScores(s: State): State
    ensures (return.scores == s.scores)
{
    s
}
"#,
        );
        assert!(
            !ok_float_map.has_errors(),
            "OrderedMap<Str, Float> unchanged transport must pass under SPEC 7.2: {:?}",
            ok_float_map.items
        );
    }

    #[test]
    fn enum_canonical_terms_and_option_result_operations_verify() {
        let (ok, _) = verify_source(
            r#"derive Equal for Role;
export enum Role {
    Follower,
    Leader,
}
export struct Node {
    term: Int,
    role: Role,
    votedFor: Option<Int>,
    prior: Option<Int>,
}
export fn stepDown(node: Node, term: Int): Node
    ensures clearsVote (term <= node.term || return.votedFor == .None)
    ensures (return.role == .Follower)
    ensures (return.prior.isNone())
{
    if (term > node.term) {
        Node { term, role: .Follower, votedFor: .None, prior: .None }
    } else {
        Node { ..node, role: .Follower, prior: .None }
    }
}
export fn canServe(node: Node): Bool
    ensures servesLeader (return == false || node.role == .Leader)
{
    match (node.role) {
        .Leader => true,
        .Follower => false,
    }
}
export fn setScope(tenants: [Int]): Option<[Int]>
    ensures (return == .Some(tenants))
{
    .Some(tenants)
}
export fn mergeHard(writeHard: Option<Int>, durableHard: Int): Int
    ensures recorded (return == writeHard.withDefault(durableHard))
{
    writeHard.withDefault(durableHard)
}
"#,
        );
        assert!(
            !ok.has_errors(),
            "Enum/Option positive controls must pass: {:?}",
            ok.items
        );

        // Negative controls: wrong variant must be rejected.
        let (bad_role, _) = verify_source(
            r#"derive Equal for Role;
export enum Role { Follower, Leader }
export fn badRole(): Role ensures (return == .Leader) { .Follower }
"#,
        );
        assert!(bad_role.has_errors(), "wrong variant must be rejected");

        let (bad_is_none, _) = verify_source(
            r#"export fn badNone(x: Int): Option<Int> ensures (return.isNone()) { .Some(x) }"#,
        );
        assert!(
            bad_is_none.has_errors(),
            "Some(x) must NOT prove return.isNone()"
        );
    }

    #[test]
    fn compositional_disjunctive_helper_contracts_propagate_through_record_updates() {
        let (ok, _) = verify_source(
            r#"export struct ServerState {
    nextId: Int,
    floor: Int,
    limit: Int,
}
export fn floorAfter(cur: Int, req: Int, lim: Int): Int
    requires (cur >= 0)
    requires (req >= 0)
    requires (lim >= 0)
    ensures ((req <= lim && return == cur) || (req > lim && return == req))
{
    if (req <= lim) { cur } else { req }
}
export fn advance(s: ServerState, req: Int): ServerState
    requires (s.floor >= 0)
    requires (s.limit >= 0)
    requires (s.nextId >= s.floor)
    requires (req >= 0)
    ensures ((req <= s.limit && return.floor == s.floor) || (req > s.limit && return.floor == req))
    ensures (return.nextId >= return.floor)
{
    let nextFloor = floorAfter(s.floor, req, s.limit);
    let nextId = if (s.nextId >= nextFloor) { s.nextId } else { nextFloor };
    ServerState { ..s, nextId, floor: nextFloor }
}
export fn unitResolved(cur: Int, req: Int, lim: Int): Int
    requires (cur >= 0)
    requires (req >= 0)
    requires (lim >= 0)
    requires (req <= lim)
    ensures (return == cur)
{
    floorAfter(cur, req, lim)
}
"#,
        );
        assert!(
            !ok.has_errors(),
            "disjunctive helper contracts must propagate into caller: {:?}",
            ok.items
        );

        // Negative control: flipping the postcondition branch must be rejected.
        let (bad, _) = verify_source(
            r#"export fn floorAfter(cur: Int, req: Int, lim: Int): Int
    requires (cur >= 0)
    requires (req >= 0)
    requires (lim >= 0)
    ensures ((req <= lim && return == cur) || (req > lim && return == req))
{
    if (req <= lim) { cur } else { req }
}
export fn badCaller(cur: Int, req: Int, lim: Int): Int
    requires (cur >= 0)
    requires (req >= 0)
    requires (lim >= 0)
    ensures (return == cur)
{
    floorAfter(cur, req, lim)
}
"#,
        );
        assert!(
            bad.has_errors(),
            "unjustified single-branch claim must be rejected"
        );
    }

    #[test]
    fn collection_frames_prove_list_push_prefix_and_map_unrelated_keys() {
        let (ok, _) = verify_source(
            r#"from "platform/effect" import { Allocator };
from "core/orderedmap" import { OrderedMap };

export fn enqueue<C: Allocator>(ctx: C, pending: [Int], id: Int): [Int]
    ensures (return.length() == pending.length() + 1)
    ensures (return.at(pending.length()) == id)
    ensures (forall (i: Int) (0 <= i && i < pending.length() => return.at(i) == pending.at(i)))
{
    pending.push(ctx, id)
}

export fn putEntry<C: Allocator>(
    ctx: C,
    m: OrderedMap<Str, Int>,
    k: Str,
    v: Int,
): OrderedMap<Str, Int>
    ensures (return.get(k) == .Some(v))
    ensures (forall (other: Str) (other != k => return.get(other) == m.get(other)))
{
    m.insert(ctx, k, v)
}

export fn delEntry<C: Allocator>(
    ctx: C,
    m: OrderedMap<Str, Int>,
    k: Str,
): OrderedMap<Str, Int>
    ensures (return.get(k) == .None)
    ensures (forall (other: Str) (other != k => return.get(other) == m.get(other)))
{
    m.remove(ctx, k)
}
"#,
        );
        assert!(
            !ok.has_errors(),
            "list push prefix and map unrelated-key frames must verify: {:?}",
            ok.items
        );

        // Negative control 1: claiming an updated map key is unchanged must fail.
        let (bad_map, _) = verify_source(
            r#"from "platform/effect" import { Allocator };
from "core/orderedmap" import { OrderedMap };

export fn badPut<C: Allocator>(
    ctx: C,
    m: OrderedMap<Str, Int>,
    k: Str,
    v: Int,
): OrderedMap<Str, Int>
    ensures (return.get(k) == m.get(k))
{
    m.insert(ctx, k, v)
}
"#,
        );
        assert!(
            bad_map.has_errors(),
            "updated map key must NOT be proved equal to old value"
        );

        // Negative control 2: custom Equal key must fail closed on map frame reasoning.
        let (bad_custom_key, _) = verify_source(
            r#"from "platform/effect" import { Allocator };
from "core/orderedmap" import { OrderedMap };

export struct CustomKey {
    raw: Int,
}
impl Equal for CustomKey {
    fn equal(self, other: CustomKey): Bool {
        true
    }
}
impl Ordered for CustomKey {
    fn compare(self, other: CustomKey): Order {
        .Equal
    }
}
export fn badCustomKey<C: Allocator>(
    ctx: C,
    m: OrderedMap<CustomKey, Int>,
    k: CustomKey,
    v: Int,
): OrderedMap<CustomKey, Int>
    ensures (return.get(k) == .Some(v))
{
    m.insert(ctx, k, v)
}
"#,
        );
        assert!(
            bad_custom_key.has_errors(),
            "custom Equal key must fail closed on map update frame"
        );

        // Negative control 3: claiming prefix equality when pushing to a different list must fail.
        let (bad_list, _) = verify_source(
            r#"from "platform/effect" import { Allocator };

export fn badEnqueue<C: Allocator>(ctx: C, pending: [Int], other: [Int], id: Int): [Int]
    requires (pending.length() == other.length())
    ensures (forall (i: Int) (0 <= i && i < pending.length() => return.at(i) == pending.at(i)))
{
    other.push(ctx, id)
}
"#,
        );
        assert!(
            bad_list.has_errors(),
            "pushing onto a different list must NOT prove prefix preservation of `pending`"
        );
    }

    #[test]
    fn path_exhaustion_propagates_unknown_to_clauses_and_blocks_downstream_callers() {
        // Exact Astra 0.3.103 repro: 7 independent boolean branches (128 paths > 64)
        // where all 64 explored paths have `b0 == true` and return 0, while omitted
        // paths have `b0 == false` and return 1.
        let (diags, report) = verify_source(
            r#"export fn actual(b0: Bool, b1: Bool, b2: Bool, b3: Bool, b4: Bool, b5: Bool, b6: Bool): Int
    ensures (return == 0)
{
    let _ = if (b0) { 1 } else { 0 };
    let _ = if (b1) { 1 } else { 0 };
    let _ = if (b2) { 1 } else { 0 };
    let _ = if (b3) { 1 } else { 0 };
    let _ = if (b4) { 1 } else { 0 };
    let _ = if (b5) { 1 } else { 0 };
    let _ = if (b6) { 1 } else { 0 };
    if (b0) { 0 } else { 1 }
}

export fn caller(b0: Bool, b1: Bool, b2: Bool, b3: Bool, b4: Bool, b5: Bool, b6: Bool): Int
    ensures (return == 0)
{
    actual(b0, b1, b2, b3, b4, b5, b6)
}
"#,
        );
        assert!(diags.has_errors(), "truncated function must fail");
        let actual_ensures: Vec<_> = report
            .obligations
            .iter()
            .filter(|o| o.item == "actual" && o.label.contains("ensures[0]"))
            .collect();
        assert!(
            actual_ensures
                .iter()
                .any(|o| o.status == ObligationStatus::Proved),
            "explored per-path successes must be preserved as diagnostics"
        );
        let merged_actual = actual_ensures
            .iter()
            .fold(ObligationStatus::Proved, |acc, o| acc.merge(o.status));
        assert_eq!(
            merged_actual,
            ObligationStatus::Unknown,
            "truncated ensures[0] must aggregate to Unknown, never Proved"
        );

        let caller_ensures: Vec<_> = report
            .obligations
            .iter()
            .filter(|o| o.item == "caller" && o.label.contains("ensures[0]"))
            .collect();
        assert!(
            !caller_ensures.is_empty()
                && caller_ensures
                    .iter()
                    .all(|o| o.status != ObligationStatus::Proved),
            "downstream caller must NOT assume ensures of a truncated callee: {caller_ensures:?}"
        );

        // Counterexample precedence: if an explored path refutes `ensures[0]`,
        // the aggregate must remain `Refuted` even when path exhaustion occurred.
        let (_, refuted_report) = verify_source(
            r#"export fn actualRefuted(x: Int, b0: Bool, b1: Bool, b2: Bool, b3: Bool, b4: Bool, b5: Bool, b6: Bool): Int
    requires (0 <= x && x <= 10)
    ensures (return == x)
{
    let _ = if (b0) { 1 } else { 0 };
    let _ = if (b1) { 1 } else { 0 };
    let _ = if (b2) { 1 } else { 0 };
    let _ = if (b3) { 1 } else { 0 };
    let _ = if (b4) { 1 } else { 0 };
    let _ = if (b5) { 1 } else { 0 };
    let _ = if (b6) { 1 } else { 0 };
    if (b0) { x + 1 } else { x }
}
"#,
        );
        let merged_refuted = refuted_report
            .obligations
            .iter()
            .filter(|o| o.item == "actualRefuted" && o.label.contains("ensures[0]"))
            .fold(ObligationStatus::Proved, |acc, o| acc.merge(o.status));
        assert_eq!(
            merged_refuted,
            ObligationStatus::Refuted,
            "concrete counterexample must still refute a truncated clause"
        );
    }

    #[test]
    fn lazy_disjunctions_avoid_path_explosion_across_many_helper_calls() {
        // 8 calls to a disjunctive helper would create 2^8 = 256 > 64 paths under
        // eager call-site splitting. Lazy disjunctions verify in 1 symbolic path.
        let (ok, report) = verify_source(
            r#"export fn floorAfter(cur: Int, req: Int, lim: Int): Int
    requires (cur >= 0)
    requires (req >= 0)
    requires (lim >= 0)
    ensures ((req <= lim && return == cur) || (req > lim && return == req))
{
    if (req <= lim) { cur } else { req }
}
export fn eightCalls(a: Int, b: Int, lim: Int): Int
    requires (a >= 0 && b >= 0 && lim >= 0)
    ensures ((b <= lim && return == a) || (b > lim && return == b))
{
    let _ = floorAfter(a, b, lim);
    let _ = floorAfter(a, b, lim);
    let _ = floorAfter(a, b, lim);
    let _ = floorAfter(a, b, lim);
    let _ = floorAfter(a, b, lim);
    let _ = floorAfter(a, b, lim);
    let _ = floorAfter(a, b, lim);
    floorAfter(a, b, lim)
}
"#,
        );
        assert!(
            !ok.has_errors(),
            "8 disjunctive helper calls must verify without hitting MAX_PATHS: {:?}",
            ok.items
        );
        let eight_ensures: Vec<_> = report
            .obligations
            .iter()
            .filter(|o| o.item == "eightCalls" && o.label.contains("ensures[0]"))
            .collect();
        assert_eq!(
            eight_ensures.len(),
            1,
            "eightCalls must execute in 1 symbolic path (no eager path multiplication)"
        );
    }

    #[test]
    fn ws1_soundness_float_arith_max_len_push_custom_ordered_lambda_counterexample_and_transitions()
    {
        // 1. Float arithmetic must NOT apply exact ring axioms (e.g. x - x == 0.0).
        let (float_bad, _) = verify_source(
            r#"export fn floatRing(x: Float): Float
    ensures (return == 0.0)
{
    x - x
}
"#,
        );
        assert!(
            float_bad.has_errors(),
            "float subtraction must NOT prove x - x == 0.0"
        );

        // 2. Maximal-length List.push + .length() must NOT derive a vacuous contradiction.
        let (max_push_bad, _) = verify_source(
            r#"from "platform/effect" import { Allocator };
export fn maxPush<C: Allocator>(ctx: C, xs: [Int], v: Int): Int
    requires (xs.length() == 9223372036854775807)
    ensures (false)
{
    let ys = xs.push(ctx, v);
    let _ = ys.length();
    0
}
"#,
        );
        assert!(
            max_push_bad.has_errors(),
            "List.push + .length() at i64::MAX must NOT vacuously prove false"
        );

        // 3. Derived Equal + custom (key-collapsing) Ordered must fail closed on OrderedMap frame.
        let (custom_ord_bad, _) = verify_source(
            r#"from "platform/effect" import { Allocator };
from "core/orderedmap" import { OrderedMap };

derive Equal for CollapsingKey;
export struct CollapsingKey {
    id: Int,
    tag: Int,
}
impl Ordered for CollapsingKey {
    fn compare(self, other: CollapsingKey): Order {
        .Equal
    }
}
export fn badOrderedMapFrame<C: Allocator>(
    ctx: C,
    m: OrderedMap<CollapsingKey, Int>,
    k: CollapsingKey,
    v: Int,
): OrderedMap<CollapsingKey, Int>
    ensures (forall (other: CollapsingKey) (other != k => return.get(other) == m.get(other)))
{
    m.insert(ctx, k, v)
}
"#,
        );
        assert!(
            custom_ord_bad.has_errors(),
            "custom Ordered key must fail closed on OrderedMap frame even with derived Equal"
        );

        // 4. Lambda path truncation must propagate to the enclosing function.
        let (lambda_trunc_bad, _) = verify_source(
            r#"export fn lambdaTrunc(b0: Bool, b1: Bool, b2: Bool, b3: Bool, b4: Bool, b5: Bool, b6: Bool): Int
    ensures (return == 0)
{
    let _ = fn() => {
        let _ = if (b0) { 1 } else { 0 };
        let _ = if (b1) { 1 } else { 0 };
        let _ = if (b2) { 1 } else { 0 };
        let _ = if (b3) { 1 } else { 0 };
        let _ = if (b4) { 1 } else { 0 };
        let _ = if (b5) { 1 } else { 0 };
        let _ = if (b6) { 1 } else { 0 };
        0
    };
    0
}
"#,
        );
        assert!(
            lambda_trunc_bad.has_errors(),
            "path truncation inside lambda must propagate and fail enclosing function"
        );

        // 5. Unmodeled requires (`%` is not modeled in solver) must report Unknown, NOT spurious Refuted.
        let (incomplete_diags, incomplete_report) = verify_source(
            r#"export fn incompleteReq(x: Int): Int
    requires (x % 2 == 1)
    ensures (return != 0)
{
    x
}
"#,
        );
        assert!(
            incomplete_diags.has_errors(),
            "unmodeled remainder requires fails to prove ensures"
        );
        let inc_ens: Vec<_> = incomplete_report
            .obligations
            .iter()
            .filter(|o| o.item == "incompleteReq" && o.label.contains("ensures[0]"))
            .collect();
        assert!(
            !inc_ens.is_empty()
                && inc_ens
                    .iter()
                    .all(|o| o.status == ObligationStatus::Unknown),
            "incomplete assumptions must emit Unknown, never spurious Refuted: {inc_ens:?}"
        );

        // 6. Non-generic enum containing a transition-bearing struct must fail closed.
        let (enum_trans_bad, _) = verify_source(
            r#"export struct Counter {
    n: Int,
    transition (self.n >= old(self.n)),
}
export enum Outcome {
    Updated(Counter),
    Unchanged,
}
export fn hideInEnum(c: Counter): Outcome {
    .Updated(Counter { n: c.n - 1 })
}
"#,
        );
        assert!(
            enum_trans_bad.has_errors(),
            "transition-bearing struct hidden in non-generic enum must fail closed"
        );

        // 7. Nested transition-bearing struct inside another transition-bearing struct must fail closed.
        let (nested_trans_bad, _) = verify_source(
            r#"export struct Inner {
    n: Int,
    transition (self.n >= old(self.n)),
}
export struct Outer {
    inner: Inner,
    transition (true),
}
export fn regressInner(o: Outer): Outer {
    Outer { inner: Inner { n: o.inner.n - 1 } }
}
"#,
        );
        assert!(
            nested_trans_bad.has_errors(),
            "nested transition-bearing struct inside outer transition struct must fail closed"
        );

        // 8. Transition-bearing struct passed inside a wrapper parameter must NOT be misclassified as constructor.
        let (wrapped_param_bad, _) = verify_source(
            r#"export struct Counter {
    n: Int,
    transition (self.n >= old(self.n)),
}
export struct Boxed {
    c: Counter,
}
export fn unwrapAndRegress(b: Boxed): Counter {
    Counter { n: b.c.n - 1 }
}
"#,
        );
        assert!(
            wrapped_param_bad.has_errors(),
            "transition-bearing struct passed in wrapper parameter must fail closed"
        );

        // 9. Derived Equal + custom Hash must fail closed on Map frame.
        let (custom_hash_bad, _) = verify_source(
            r#"from "platform/effect" import { Allocator };
from "core/map" import { Map };

derive Equal for CustomHashKey;
export struct CustomHashKey {
    id: Int,
}
impl Hash for CustomHashKey {
    fn hash(self): Uint {
        0
    }
}
export fn badMapHashFrame<C: Allocator>(
    ctx: C,
    m: Map<CustomHashKey, Int>,
    k: CustomHashKey,
    v: Int,
): Map<CustomHashKey, Int>
    ensures (forall (other: CustomHashKey) (other != k => return.get(other) == m.get(other)))
{
    m.insert(ctx, k, v)
}
"#,
        );
        assert!(
            custom_hash_bad.has_errors(),
            "custom Hash key must fail closed on Map frame even with derived Equal"
        );

        // 10. Dirty write inside a lambda before `?` must fail enclosing `onCrash`
        //     even when the normal `.Ok` path syncs the file.
        let (lambda_dirty_bad, _) = verify_source(
            r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite };
from "core/io" import { IoError };
from "core/path" import { Path };
from "platform/effect" import { Allocator };

export fn dirtyInLambda<C: Allocator + FileSystemWrite>(ctx: C, p: Path): Int
    onCrash (true)
{
    let _: fn(C) => Result<Int, IoError> = fn(c) => {
        let _ = fs.writeText(c, p, "data")?;
        let _ = fs.sync(c, p)?;
        .Ok(0)
    };
    0
}
"#,
        );
        assert!(
            lambda_dirty_bad.has_errors(),
            "unsynced write inside lambda must fail enclosing onCrash durability"
        );

        // 11. `?` inside a lambda must NOT check the enclosing function's `ensures`.
        let (lambda_try_ok, _) = verify_source(
            r#"export fn tryInLambda(x: Option<Int>): Int
    ensures (return == 42)
{
    let _: fn() => Option<Int> = fn() => {
        let v = x?;
        .Some(v)
    };
    42
}
"#,
        );
        assert!(
            !lambda_try_ok.has_errors(),
            "`?` inside a lambda must not conflate with enclosing function ensures: {:?}",
            lambda_try_ok.items
        );

        // 12. `check_fact` (div-by-zero) under genuinely unmodeled `requires` (`%`) must report Unknown, NOT Refuted,
        //     while a modeled disjunctive `requires (x == 1 || x == 2)` now proves `10 / x` cleanly.
        let (div_disj_ok, _) = verify_source(
            r#"export fn divUnderDisj(x: Int): Int
    requires (x == 1 || x == 2)
{
    10 / x
}
"#,
        );
        assert!(
            !div_disj_ok.has_errors(),
            "modeled disjunctive requires (x == 1 || x == 2) should prove 10 / x: {:?}",
            div_disj_ok.items
        );
        let (div_inc_diags, div_inc_report) = verify_source(
            r#"export fn divUnderMod(x: Int): Int
    requires (x % 2 == 1)
{
    10 / x
}
"#,
        );
        assert!(
            div_inc_diags.has_errors(),
            "unmodeled modulo requires cannot prove div-by-zero"
        );
        let div_obs: Vec<_> = div_inc_report
            .obligations
            .iter()
            .filter(|o| o.item == "divUnderMod" && o.label.contains("division by zero"))
            .collect();
        assert!(
            !div_obs.is_empty() && div_obs.iter().all(|o| o.status == ObligationStatus::Unknown),
            "check_fact under incomplete assumptions must emit Unknown, never spurious Refuted: {div_obs:?}"
        );
    }

    #[test]
    fn list_concat_preserves_length_prefix_and_suffix_with_negative_controls() {
        let (ok, _) = verify_source(
            r#"from "platform/effect" import { Allocator };

export fn appendBatch<C: Allocator>(ctx: C, existing: [Int], added: [Int]): [Int]
    ensures (return.length() == existing.length() + added.length())
    ensures (forall (i: Int) (0 <= i && i < existing.length() => return.at(i) == existing.at(i)))
    ensures (forall (i: Int) (0 <= i && i < added.length() => return.at(existing.length() + i) == added.at(i)))
    ensures (forall (j: Int) (existing.length() <= j && j < return.length() => return.at(j) == added.at(j - existing.length())))
{
    existing.concat(ctx, added)
}

export fn appendOne<C: Allocator>(ctx: C, existing: [Int], item: Int): [Int]
    ensures (return.length() == existing.length() + 1)
    ensures (forall (i: Int) (0 <= i && i < existing.length() => return.at(i) == existing.at(i)))
    ensures (return.at(existing.length()) == item)
{
    existing.concat(ctx, [item])
}
"#,
        );
        assert!(
            !ok.has_errors(),
            "list.concat length, prefix, shifted suffix, direct suffix, and array literal element preservation must pass: {:?}",
            ok.items
        );

        // Negative control: swapping concatenated lists must fail prefix preservation.
        let (swapped_bad, _) = verify_source(
            r#"from "platform/effect" import { Allocator };

export fn appendSwapped<C: Allocator>(ctx: C, existing: [Int], added: [Int]): [Int]
    ensures (forall (i: Int) (0 <= i && i < existing.length() => return.at(i) == existing.at(i)))
{
    added.concat(ctx, existing)
}
"#,
        );
        assert!(
            swapped_bad.has_errors(),
            "swapped list.concat must NOT prove prefix preservation"
        );

        // Negative control: dropping an element must fail length/suffix preservation.
        let (dropped_bad, _) = verify_source(
            r#"from "platform/effect" import { Allocator };

export fn dropAdded<C: Allocator>(ctx: C, existing: [Int], added: [Int]): [Int]
    ensures (return.length() == existing.length() + added.length())
{
    existing
}
"#,
        );
        assert!(
            dropped_bad.has_errors(),
            "dropping added list must NOT prove concat length preservation"
        );
    }

    #[test]
    fn pure_call_congruence_proves_fold_identity_and_rejects_substitution() {
        let (ok, _) = verify_source(
            r#"export struct Access {
    owner: Str,
    grants: [Int],
}

export fn filterGrants(grants: [Int], cutoff: Int): [Int] {
    grants
}

export fn accessSince(a: Access, cutoff: Int): Access
    ensures (return.owner == a.owner)
    ensures (return.grants == filterGrants(a.grants, cutoff))
    ensures (return.grants.length() == filterGrants(a.grants, cutoff).length())
    ensures (forall (i: Int) (0 <= i && i < return.grants.length() => return.grants.at(i) == filterGrants(a.grants, cutoff).at(i)))
{
    Access { ..a, grants: filterGrants(a.grants, cutoff) }
}

export fn bump(x: Int): Int
    requires (x >= 0 && x < 1000)
    ensures (return == old(x) + 1)
{
    x + 1
}

export fn bumpTwice(x: Int): Int
    requires (x >= 0 && x < 500)
    ensures (return == old(x) + 2)
{
    bump(bump(x))
}
"#,
        );
        assert!(
            !ok.has_errors(),
            "pure call congruence must prove call identity, length, and indexed access: {:?}",
            ok.items
        );

        // Negative control: returning initial grants instead of pure call result must fail.
        let (bad_sub, _) = verify_source(
            r#"export struct Access {
    owner: Str,
    grants: [Int],
}

export fn filterGrants(grants: [Int], cutoff: Int): [Int] {
    grants
}

export fn badAccessSince(a: Access, cutoff: Int): Access
    ensures (return.grants == filterGrants(a.grants, cutoff))
{
    a
}
"#,
        );
        assert!(
            bad_sub.has_errors(),
            "returning initial grants instead of filterGrants(...) must fail"
        );

        // Negative control: effectful calls (and generic higher-order functions that may carry
        // effects through unbounded type parameters) must NOT get pure congruence identity.
        let (bad_eff, _) = verify_source(
            r#"from "platform/effect" import { Clock };

export fn readTick<C: Clock>(ctx: C, salt: Int): Int {
    salt
}

export fn twoTicksEqual<C: Clock>(ctx: C, salt: Int): (Int, Int)
    ensures (return.0 == return.1)
{
    let a = readTick(ctx, salt);
    let b = readTick(ctx, salt);
    (a, b)
}
"#,
        );
        assert!(
            bad_eff.has_errors(),
            "effectful calls must NOT be treated as pure congruent terms"
        );

        let (bad_generic_ho, _) = verify_source(
            r#"from "platform/effect" import { Clock };

export fn runWith<T>(x: T, f: fn(T) => Int): Int {
    f(x)
}

export fn genericHigherOrderNotPure<C: Clock>(ctx: C): (Int, Int)
    ensures (return.0 == return.1)
{
    let f = fn(c: C) => 1;
    let a = runWith(ctx, f);
    let b = runWith(ctx, f);
    (a, b)
}
"#,
        );
        assert!(
            bad_generic_ho.has_errors(),
            "generic higher-order calls with unbounded T must NOT be treated as pure congruent terms"
        );
    }

    #[test]
    fn float_transport_reflexive_equality_and_negative_controls() {
        let (ok, _) = verify_source(
            r#"from "platform/effect" import { Allocator };

derive Equal for Entry;
export struct Entry {
    name: Str,
    weight: Float,
    fields: [Float],
}

export fn renameEntry(e: Entry, name: Str): Entry
    ensures (return.weight == e.weight)
    ensures (return.fields == e.fields)
{
    Entry { ..e, name }
}

export fn appendEntry<C: Allocator>(ctx: C, xs: [Entry], e: Entry): [Entry]
    ensures (return.length() == xs.length() + 1)
    ensures (return.at(xs.length()) == e)
    ensures (forall (i: Int) (0 <= i && i < xs.length() => return.at(i) == xs.at(i)))
{
    xs.push(ctx, e)
}
"#,
        );
        assert!(
            !ok.has_errors(),
            "float-bearing Entry transport and list append must pass under SPEC 7.2: {:?}",
            ok.items
        );

        // Negative control 1: replacing a float field must fail.
        let (bad_replace, _) = verify_source(
            r#"export struct Entry {
    name: Str,
    weight: Float,
    fields: [Float],
}

export fn zeroWeight(e: Entry): Entry
    ensures (return.weight == e.weight)
{
    Entry { ..e, weight: 0.0 }
}
"#,
        );
        assert!(
            bad_replace.has_errors(),
            "replacing a Float field must NOT prove return.weight == e.weight"
        );

        // Negative control 2: assuming `a == b` on Float must NOT conflate -0.0 and +0.0 into
        // solver term identity for pure calls `f(a) == f(b)`.
        let (bad_float_assume, _) = verify_source(
            r#"export fn observe(x: Float): Int {
    0
}

export fn floatEqNotSubstitutable(a: Float, b: Float): Int
    requires (a == b)
    ensures (observe(a) == observe(b))
{
    0
}
"#,
        );
        assert!(
            bad_float_assume.has_errors(),
            "Float equality in requires must NOT assume solver Fact::Eq (prevents -0.0/+0.0 conflation)"
        );

        // Negative control 3: custom `impl Equal` must NOT be treated as reflexive.
        let (bad_custom_eq, _) = verify_source(
            r#"export struct Custom {
    v: Int,
}

impl Equal for Custom {
    fn equal(self, other: Custom): Bool {
        false
    }
}

export fn keepCustom(c: Custom): Custom
    ensures (return == c)
{
    c
}
"#,
        );
        assert!(
            bad_custom_eq.has_errors(),
            "custom `impl Equal` must NOT be assumed reflexive"
        );
    }

    #[test]
    fn predicate_symmetry_across_requires_ensures_and_disjunctions() {
        let (ok, _) = verify_source(
            r#"export struct Pair {
    a: Int,
    b: Int,
    invariant (self.a == 0 || self.b == 0),
}

export fn symmetricPredicates(
    opt: Option<Int>,
    res: Result<Int, Str>,
    xs: [Int],
    s: Str,
    p: Pair,
): Int
    requires (opt.isSome())
    requires (!res.isErr())
    requires (!xs.isEmpty())
    requires (s.isEmpty())
    requires (p.a != 0)
    ensures (!opt.isNone())
    ensures (res.isOk())
    ensures (xs.length() > 0)
    ensures (s.isEmpty())
    ensures (p.b == 0)
{
    0
}

export fn symmetricEmptyList(xs: [Int], s: Str, opt: Option<Int>, res: Result<Int, Str>): Int
    requires (xs.isEmpty())
    requires (!s.isEmpty())
    requires (opt.isNone())
    requires (res.isErr())
    ensures (xs.isEmpty())
    ensures (!s.isEmpty())
    ensures (opt.isNone())
    ensures (!res.isOk())
{
    0
}
"#,
        );
        assert!(
            !ok.has_errors(),
            "symmetric isSome/isNone/isOk/isErr/isEmpty and disjunctive invariants must pass: {:?}",
            ok.items
        );

        // Negative control: `requires (xs.isEmpty())` must NOT prove `!xs.isEmpty()`.
        let (bad_empty, _) = verify_source(
            r#"export fn badEmpty(xs: [Int]): Int
    requires (xs.isEmpty())
    ensures (!xs.isEmpty())
{
    0
}
"#,
        );
        assert!(
            bad_empty.has_errors(),
            "xs.isEmpty() must NOT prove !xs.isEmpty()"
        );
    }

    #[test]
    fn connected_raft_lease_vote_reply_and_leadership_transfer_acceptance_test() {
        // Positive: connected Raft step + caller (`dispatchMessage`) proving lease expiry,
        // leadership transfer, vote-reply term monotonicity, and new-term step-down.
        let (ok, _) = verify_source(
            r#"derive Equal for Role;
export enum Role {
    Follower,
    Candidate,
    Leader,
}

export struct RaftNode {
    export term: Int,
    export role: Role,
    export votedFor: Option<Int>,
    export leaseValid: Bool,
    invariant (self.term >= 0),
    transition (self.term >= old(self.term)),
}

export fn handleVoteReply(node: RaftNode, replyTerm: Int, granted: Bool): RaftNode
    requires (replyTerm >= 0)
    ensures (return.term >= node.term)
    ensures (replyTerm <= node.term || return.role == .Follower)
    ensures (replyTerm <= node.term || !return.leaseValid)
{
    if (replyTerm > node.term) {
        RaftNode { term: replyTerm, role: .Follower, votedFor: .None, leaseValid: false }
    } else if (granted && node.role == .Candidate) {
        RaftNode { ..node, role: .Leader, leaseValid: true }
    } else {
        node
    }
}

export fn handleNewTerm(node: RaftNode, reqTerm: Int): RaftNode
    requires (reqTerm >= 0)
    ensures (return.term >= node.term)
    ensures (reqTerm <= node.term || return.role == .Follower)
    ensures (reqTerm <= node.term || return.votedFor == .None)
    ensures (reqTerm <= node.term || !return.leaseValid)
{
    if (reqTerm > node.term) {
        RaftNode { term: reqTerm, role: .Follower, votedFor: .None, leaseValid: false }
    } else {
        node
    }
}

export fn expireLease(node: RaftNode): RaftNode
    ensures (!return.leaseValid)
    ensures (return.term == node.term)
{
    RaftNode { ..node, leaseValid: false }
}

export fn transferLeadership(node: RaftNode): RaftNode
    ensures (return.role == .Follower)
    ensures (!return.leaseValid)
    ensures (return.term == node.term)
{
    RaftNode { ..node, role: .Follower, leaseValid: false }
}

export fn canServeLinearizableRead(node: RaftNode, callerLeaseValid: Bool): Bool
    ensures (return == false || (node.role == .Leader && node.leaseValid && callerLeaseValid))
    ensures (node.role == .Follower || node.role == .Candidate || !node.leaseValid || !callerLeaseValid || return == true)
{
    if (callerLeaseValid && node.leaseValid) {
        match (node.role) {
            .Leader => true,
            .Follower => false,
            .Candidate => false,
        }
    } else {
        false
    }
}

export fn dispatchRead(node: RaftNode, callerLeaseValid: Bool): Bool
    requires (callerLeaseValid)
    requires (node.role == .Leader && node.leaseValid)
    ensures (return == true)
{
    canServeLinearizableRead(node, callerLeaseValid)
}
"#,
        );
        assert!(
            !ok.has_errors(),
            "connected Raft lease/vote-reply/new-term/transfer acceptance test must pass: {:?}",
            ok.items
        );

        // Also verify the connected Raft program exports cleanly to Lean 4 with zero omissions.
        let raft_checked = crate::lower::tests::check_source_for_tests(
            r#"derive Equal for Role;
export enum Role {
    Follower,
    Candidate,
    Leader,
}
export struct RaftNode {
    export term: Int,
    export role: Role,
    export leaseValid: Bool,
    invariant (self.term >= 0),
    transition (self.term >= old(self.term)),
}
export fn expireLease(node: RaftNode): RaftNode
    ensures (!return.leaseValid)
    ensures (return.term == node.term)
{
    RaftNode { ..node, leaseValid: false }
}
export fn canServeLinearizableRead(node: RaftNode, callerLeaseValid: Bool): Bool
    ensures (return == false || (node.role == .Leader && node.leaseValid && callerLeaseValid))
{
    if (callerLeaseValid && node.leaseValid) {
        match (node.role) {
            .Leader => true,
            .Follower => false,
            .Candidate => false,
        }
    } else {
        false
    }
}
export fn dispatchRead(node: RaftNode, callerLeaseValid: Bool): Bool
    requires (callerLeaseValid && node.role == .Leader && node.leaseValid)
    ensures (return == true)
{
    canServeLinearizableRead(node, callerLeaseValid)
}
"#,
        );
        let raft_prog = crate::lower::lower_program(&raft_checked);
        let mut lean_diags = Diagnostics::new();
        let raft_lean = crate::lean_export::export_program(&raft_prog, None, &mut lean_diags);
        assert!(
            !lean_diags.has_errors() && raft_lean.manifest.omissions.is_empty(),
            "connected Raft model must export cleanly to Lean 4: diags={:?}, omissions={:?}",
            lean_diags.items,
            raft_lean.manifest.omissions
        );

        // Negative control: flipping the caller's lease flag to `false` MUST break the connected proof!
        let (bad_flipped_lease, _) = verify_source(
            r#"derive Equal for Role;
export enum Role {
    Follower,
    Candidate,
    Leader,
}

export struct RaftNode {
    export term: Int,
    export role: Role,
    export leaseValid: Bool,
    invariant (self.term >= 0),
}

export fn canServeLinearizableRead(node: RaftNode, callerLeaseValid: Bool): Bool
    ensures (return == false || (node.role == .Leader && node.leaseValid && callerLeaseValid))
    ensures (node.role == .Follower || node.role == .Candidate || !node.leaseValid || !callerLeaseValid || return == true)
{
    if (callerLeaseValid && node.leaseValid) {
        match (node.role) {
            .Leader => true,
            .Follower => false,
            .Candidate => false,
        }
    } else {
        false
    }
}

export fn dispatchReadFlipped(node: RaftNode): Bool
    requires (node.role == .Leader && node.leaseValid)
    ensures (return == true)
{
    canServeLinearizableRead(node, false)
}
"#,
        );
        assert!(
            bad_flipped_lease.has_errors(),
            "flipping the Raft caller's lease flag to `false` must break the connected proof"
        );
    }

    #[test]
    fn solver_scaling_laws_and_struct_invariant_scope_stay_bounded() {
        fn build_chain_source(n: usize) -> String {
            let mut src = String::from(
                "export fn step(x: Int): Int\n    requires (x >= 0 && x < 100000)\n    ensures (return == x + 1)\n{\n    x + 1\n}\n\nexport fn chain(x0: Int): Int\n    requires (x0 >= 0 && x0 < 1000)\n    ensures (return >= 0)\n{\n    let arr = [",
            );
            for i in 0..n {
                if i > 0 {
                    src.push_str(", ");
                }
                src.push_str(&format!("{i}"));
            }
            src.push_str("];\n    let _ = arr.length();\n");
            for i in 0..n {
                let prev = if i == 0 {
                    "x0".to_string()
                } else {
                    format!("x{i}")
                };
                src.push_str(&format!("    let x{} = step({prev});\n", i + 1));
            }
            src.push_str(&format!("    x{n}\n}}\n"));
            src
        }

        let src_small = build_chain_source(15);
        let src_large = build_chain_source(30);

        crate::domain::reset_solver_metrics();
        let (d_small, _) = verify_source(&src_small);
        let m_small = crate::domain::solver_metrics();
        assert!(
            !d_small.has_errors(),
            "15-step pure call + array chain must verify cleanly: {:?}",
            d_small.items
        );

        crate::domain::reset_solver_metrics();
        let (d_large, _) = verify_source(&src_large);
        let m_large = crate::domain::solver_metrics();
        assert!(
            !d_large.has_errors(),
            "30-step pure call + array chain must verify cleanly: {:?}",
            d_large.items
        );

        // Scaling law: doubling N (15 -> 30) must stay near-linear (ratio <= 3.0, never O(N^2)/O(N^3)).
        let bfs_ratio = (m_large.eq_bfs_calls.max(1) as f64) / (m_small.eq_bfs_calls.max(1) as f64);
        let scan_ratio = (m_large.contradiction_scans.max(1) as f64)
            / (m_small.contradiction_scans.max(1) as f64);
        assert!(
            bfs_ratio <= 3.0,
            "eq_bfs_calls grew superlinearly on 2x chain: small={}, large={}, ratio={bfs_ratio:.2}",
            m_small.eq_bfs_calls,
            m_large.eq_bfs_calls
        );
        assert!(
            scan_ratio <= 3.0,
            "contradiction_scans grew superlinearly on 2x chain: small={}, large={}, ratio={scan_ratio:.2}",
            m_small.contradiction_scans,
            m_large.contradiction_scans
        );

        // Regression test: distinct constant equality (e.g. `1 == 2`) must still be detected as
        // contradictory even when `nes` and strict edges are empty, and `is_contradictory()`
        // cache must remain monotonic across subsequent `assume(Eq(..))` calls.
        {
            let mut st = crate::domain::State::new();
            st.assume(crate::cert::Fact::Eq(
                crate::cert::Term::Const(1),
                crate::cert::Term::Const(2),
            ));
            assert!(
                st.is_contradictory(),
                "1 == 2 must be detected as contradictory"
            );
            st.assume(crate::cert::Fact::Eq(
                crate::cert::Term::Var(1),
                crate::cert::Term::Var(2),
            ));
            assert!(
                st.is_contradictory(),
                "contradiction cache must remain monotonic after additional assumptions"
            );
        }

        // Struct-invariant scope test: adding an invariant on `Session` inside `Outer` must NOT
        // sweep contract-free pass-through functions into symbolic execution, while STILL checking
        // every function that actually constructs `Session`.
        let scope_src = r#"export struct Session {
    export replayFloor: Int,
    export pushSequence: Int,
    invariant (self.replayFloor <= self.pushSequence),
}

export struct Outer {
    export session: Session,
    export tag: Int,
}

export fn pass1(o: Outer): Outer { o }
export fn pass2(o: Outer): Outer { pass1(o) }
export fn pass3(o: Outer): Outer { pass2(o) }
export fn pass4(o: Outer): Outer { pass3(o) }
export fn pass5(o: Outer): Outer { pass4(o) }

export fn makeValid(): Outer {
    Outer { session: Session { replayFloor: 1, pushSequence: 5 }, tag: 0 }
}
"#;
        crate::domain::reset_solver_metrics();
        let (d_scope, _) = verify_source(scope_src);
        let m_scope = crate::domain::solver_metrics();
        assert!(
            !d_scope.has_errors(),
            "valid Session constructor inside Outer must pass: {:?}",
            d_scope.items
        );
        assert_eq!(
            m_scope.verified_functions, 1,
            "only makeValid (which constructs Session) should be verified, not the 5 pass-through helpers (got {})",
            m_scope.verified_functions
        );

        // Negative control: constructing an invalid Session inside a contract-free wrapper MUST still fail closed.
        let bad_scope_src = r#"export struct Session {
    export replayFloor: Int,
    export pushSequence: Int,
    invariant (self.replayFloor <= self.pushSequence),
}

export struct Outer {
    export session: Session,
    export tag: Int,
}

export fn makeInvalid(): Outer {
    Outer { session: Session { replayFloor: 10, pushSequence: 5 }, tag: 0 }
}
"#;
        let (d_bad, _) = verify_source(bad_scope_src);
        assert!(
            d_bad.has_errors(),
            "invalid Session construction inside contract-free wrapper must fail closed"
        );
    }

    #[test]
    fn refutation_soundness_and_higher_order_list_semantics() {
        // 1. Empty-fold (`//fold` repro): callback is unreachable and initial accumulator is exact -> Proved.
        let (d_empty, r_empty) = verify_source(
            r#"from "platform/effect" import { Allocator };
export fn sum<C: Allocator>(ctx: C, xs: [[Int]]): Int
    requires (xs.length() == 0)
    ensures (return >= 0)
{
    xs.foldCtx(ctx, fn(c, total, row) => total + row.length(), 0)
}
export fn emptyMap<C: Allocator>(ctx: C, xs: [Int]): [Int]
    requires (xs.length() == 0)
    ensures (return.length() == 0)
{
    xs.mapCtx(ctx, fn(c, x) => x + 1)
}
export fn emptyFilter<C: Allocator>(ctx: C, xs: [Int]): [Int]
    requires (xs.length() == 0)
    ensures (return.length() == 0)
{
    xs.filterCtx(ctx, fn(c, x) => (1 / x) > 0)
}
"#,
        );
        assert!(
            !d_empty.has_errors(),
            "empty foldCtx/mapCtx/filterCtx must verify cleanly: {:?}",
            d_empty.items
        );
        assert!(
            r_empty.obligations.iter().all(|o| o.status.is_proved()),
            "all empty-collection obligations must be Proved: {:?}",
            r_empty.obligations
        );

        // 2. Non-empty / unconstrained list with unmodeled fold accumulator -> Unknown (NEVER fabricated Refuted).
        let (d_uncon, r_uncon) = verify_source(
            r#"from "platform/effect" import { Allocator };
export fn sumUnconstrained<C: Allocator>(ctx: C, xs: [[Int]]): Int
    ensures (return >= 0)
{
    xs.foldCtx(ctx, fn(c, total, row) => total + row.length(), 0)
}
"#,
        );
        assert!(
            d_uncon.has_errors(),
            "unconstrained foldCtx must fail closed"
        );
        assert!(
            r_uncon
                .obligations
                .iter()
                .all(|o| o.status != ObligationStatus::Refuted),
            "unconstrained foldCtx must NEVER fabricate Refuted: {:?}",
            r_uncon.obligations
        );
        assert!(
            r_uncon
                .obligations
                .iter()
                .any(|o| o.status == ObligationStatus::Unknown && o.counterexample.is_none()),
            "unconstrained foldCtx must report Unknown without a fabricated witness: {:?}",
            r_uncon.obligations
        );

        // 3. Concrete reachable failing callback on a single-element list -> Refuted with valid witness.
        let (d_single, r_single) = verify_source(
            r#"export fn singleOverflow(x: Int): Int
    ensures (return >= 0)
{
    [x].fold(fn(acc, e) => acc + e, 1)
}
"#,
        );
        assert!(
            d_single.has_errors(),
            "singleton overflowing fold must fail"
        );
        assert!(
            r_single
                .obligations
                .iter()
                .any(|o| o.status == ObligationStatus::Refuted && o.counterexample.is_some()),
            "concrete reachable singleton callback failure must emit Refuted with witness: {:?}",
            r_single.obligations
        );

        // 4. Opaque/unconstrained helper return failing a postcondition -> Unknown, NOT Refuted.
        let (d_helper, r_helper) = verify_source(
            r#"fn helper(x: Int): Int { x }
export fn callsHelper(x: Int): Int
    ensures (return >= 0)
{
    helper(x)
}
"#,
        );
        assert!(
            d_helper.has_errors(),
            "unconstrained helper must fail closed"
        );
        let helper_ens: Vec<_> = r_helper
            .obligations
            .iter()
            .filter(|o| o.item == "callsHelper" && o.label.contains("ensures"))
            .collect();
        assert!(
            !helper_ens.is_empty()
                && helper_ens
                    .iter()
                    .all(|o| o.status == ObligationStatus::Unknown && o.counterexample.is_none()),
            "helper call without exact body semantics must emit Unknown, not Refuted: {helper_ens:?}"
        );

        // 5. Unsupported construct failing a postcondition -> Unsupported, NEVER Refuted.
        {
            let checked = crate::lower::tests::check_source_for_tests(
                r#"export fn usesUnsupported(x: Int): Int
    ensures (return > 0)
{
    x
}
export fn usesBitwise(x: Int): Int
    ensures (return > 0)
{
    x & 1
}
"#,
            );
            let mut prog = crate::lower::lower_program(&checked);
            for func in prog.functions.values_mut() {
                if func.name == "usesUnsupported" {
                    let span = func.span;
                    let orig_body = func.body.clone().unwrap();
                    func.body = Some(crate::ir::VerificationExpression {
                        kind: crate::ir::VerificationExpressionKind::Let {
                            pattern: crate::ir::VerificationPattern {
                                kind: crate::ir::VerificationPatternKind::Wildcard,
                                type_: crate::ir::VerificationType::Unit,
                                span,
                            },
                            value: Box::new(crate::ir::VerificationExpression {
                                kind: crate::ir::VerificationExpressionKind::Unsupported {
                                    reason: "synthetic unsupported node",
                                },
                                type_: crate::ir::VerificationType::Unit,
                                span,
                            }),
                            body: Box::new(orig_body),
                        },
                        type_: func.return_type.clone(),
                        span,
                    });
                }
            }
            let mut d_unsup = Diagnostics::new();
            let r_unsup = verify_program(&prog, &checked, None, &mut d_unsup);
            assert!(d_unsup.has_errors());
            assert!(
                r_unsup
                    .obligations
                    .iter()
                    .all(|o| o.status != ObligationStatus::Refuted),
                "unsupported and unmodeled bitwise ops must NEVER fabricate Refuted: {:?}",
                r_unsup.obligations
            );
            assert!(
                r_unsup.obligations.iter().any(|o| {
                    o.item == "usesUnsupported"
                        && o.status == ObligationStatus::Unsupported
                        && o.counterexample.is_none()
                }),
                "real unsupported construct must emit Unsupported without witness: {:?}",
                r_unsup.obligations
            );
        }

        // 6. Refinement proof failure without concrete witness -> Unknown, NOT Refuted.
        let (d_ref, r_ref) = verify_source(
            r#"export struct Conc { export v: Int }
refinement BadRef {
    project(c: Conc): Int { c.v }
    init bad(): Conc { v: 1 } => 2;
}
"#,
        );
        assert!(d_ref.has_errors());
        assert!(
            r_ref
                .obligations
                .iter()
                .all(|o| o.status != ObligationStatus::Refuted),
            "refinement failure without concrete witness must report Unknown, not Refuted: {:?}",
            r_ref.obligations
        );
        assert!(
            r_ref
                .obligations
                .iter()
                .any(|o| o.status == ObligationStatus::Unknown),
            "refinement failure must emit Unknown: {:?}",
            r_ref.obligations
        );
    }
}
