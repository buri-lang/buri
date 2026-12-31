//! Polymorphic SSA fact extractor and obligation checker over `Checked`.
//!
//! Walks each function body whose `needs_verify` bit is set, once per
//! declaration (before monomorphization). Every discharged obligation passes
//! through [`cert::check`], recording only certificate-validated spans in
//! [`VerifiedFn`] for `--release` elision.

use std::collections::{BTreeSet, HashMap, HashSet};

use buri_diagnostics::diagnostics::{Diagnostic, Span};
use buri_semantics::compiler::semantics::resolve::Checked;
use buri_semantics::compiler::semantics::typed::{self, Expr, ExprKind, PatKind, PrimOp, Stmt};
use buri_semantics::compiler::semantics::types::{
    FieldId, FnId, GenericInfo, LocalId, MethodId, ParamRole, Prim, Scalar, TraitId, Ty, TyConId,
    TyDef, TyKind, VariantId,
};
use buri_syntax::parsing::tree::RecurseDir;

use crate::cert::{self, Fact, Term};
use crate::cycles::LemmaCycles;
use crate::domain::State;
use crate::sym_eval::{self, cmp_fact, has_structural_equality};
use crate::VerifiedFn;

/// Synthetic pure function symbol tags for `Term::App(sym, args)`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum AppKey {
    Fn(FnId, Vec<Ty>),
    Field(TyConId, FieldId),
    TupleIndex(u32),
    TupleCtor(u32),
    ArrayLen,
    ArrayAt,
    ArrayGet,
    EnumVariant(TyConId, u32),
    EnumTag(TyConId),
    EnumField(TyConId, u32, u32),
    StructCtor(TyConId),
    Mod,
    StrLit(String),
    CharLit(char),
    UnitLit,
    SetEmpty,
    SetHas,
    MapEmpty,
    MapGet,
    MapHas,
    OptionIsSome,
    OptionIsNone,
    ResultIsOk,
    ResultIsErr,
    TraitEqual,
    PathParent,
}

/// Structural definition of a `core/set.Set` term for on-demand axiom instantiation.
#[derive(Clone, Debug)]
enum SetDef {
    Empty,
    Insert {
        base: Term,
        elem: Term,
        structural_eq: bool,
    },
    Remove {
        base: Term,
        elem: Term,
        structural_eq: bool,
    },
    Union {
        a: Term,
        b: Term,
        structural_eq: bool,
    },
    Intersect {
        a: Term,
        b: Term,
        structural_eq: bool,
    },
    Difference {
        a: Term,
        b: Term,
        structural_eq: bool,
    },
}

/// Structural definition of a `core/map.Map` term for on-demand axiom instantiation.
#[derive(Clone, Debug)]
enum MapDef {
    Empty,
    Insert {
        base: Term,
        key: Term,
        value: Term,
        structural_eq: bool,
    },
    Remove {
        base: Term,
        key: Term,
        structural_eq: bool,
    },
}

/// Structural definition of a `core/option.Option.withDefault` result.
#[derive(Clone, Debug)]
enum OptionDef {
    WithDefault { opt: Term, fallback: Term },
}

/// One bounded case split over a collection update or option unwrap.
#[derive(Clone, Debug)]
enum SplitKind {
    EqNe(Term, Term),
    OptionCases {
        res: Term,
        opt: Term,
        fallback: Term,
    },
}

const MAX_SPLIT_DEPTH: usize = 6;

/// Active quantified fact `forall (var: T) (cond => body)` with bindings
/// captured from the scope where it was introduced.
#[derive(Clone)]
struct QuantFact {
    var: LocalId,
    var_ty: Ty,
    cond: Option<Expr>,
    body: Expr,
    bindings: HashMap<LocalId, Term>,
    old_subst: Option<HashMap<LocalId, Term>>,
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

/// Deferred conditional boolean fact (`match` or `if`) assumed in a contract
/// or unfolded pure predicate, triggered once its branch becomes uniquely decided.
#[derive(Clone)]
enum CondFact {
    Match {
        scrutinee: Expr,
        arms: Vec<typed::Arm>,
        truth: bool,
        bindings: HashMap<LocalId, Term>,
        old_subst: Option<HashMap<LocalId, Term>>,
    },
    If {
        cond: Expr,
        then: Expr,
        else_: Expr,
        truth: bool,
        bindings: HashMap<LocalId, Term>,
        old_subst: Option<HashMap<LocalId, Term>>,
    },
}

/// Abstract filesystem crash-durability state along a verification path.
#[derive(Clone, Default)]
struct CrashState {
    /// Known filesystem path terms written and not yet proved synced.
    dirty: HashSet<Term>,
    /// True if an untracked/unknown/opaque filesystem write occurred (cannot be
    /// cleared by syncing a specific known path).
    unknown_dirty: bool,
    /// Conditional syncs `(sync_result_term, path_term)`: `path_term` is discharged
    /// from `dirty` ONLY along control-flow paths that establish `sync_result_term == .Ok(_)`.
    /// Any subsequent write clears all pending syncs (conservative aliasing).
    pending_syncs: HashSet<(Term, Term)>,
    /// Monotonic flag: true once any closure or function reference that may
    /// perform a filesystem write has been created along this path.
    has_dirty_closure: bool,
    /// Monotonic flag: true once any filesystem write has occurred along this
    /// path (even if later synced), used to detect dirty lambda bodies.
    ever_dirty: bool,
}

impl CrashState {
    fn flags(&self) -> buri_kernel::verify_core::CrashFlags {
        buri_kernel::verify_core::CrashFlags {
            has_pending_syncs: !self.pending_syncs.is_empty(),
            ever_dirty: self.ever_dirty,
            has_dirty_closure: self.has_dirty_closure,
            unknown_dirty: self.unknown_dirty,
        }
    }

    fn mark_dirty(&mut self, path: Term) {
        // Any write may alias any prior pending sync path, so invalidate all
        // pending syncs (matching `SummaryState::mark_dirty`).
        let next = buri_kernel::verify_core::crash_mark_dirty_flags(self.flags());
        self.pending_syncs.retain(|_| next.has_pending_syncs);
        self.dirty.insert(path);
        self.ever_dirty = next.ever_dirty;
        self.has_dirty_closure = next.has_dirty_closure;
        self.unknown_dirty = next.unknown_dirty;
    }

    fn mark_unknown_dirty(&mut self) {
        self.unknown_dirty = true;
        self.ever_dirty = true;
    }

    fn record_sync(&mut self, sync_result: Term, path: Term) {
        self.pending_syncs.insert((sync_result, path));
    }

    /// Count dirty paths for which no sync has been attempted on this path.
    /// Used on `.Err(_)` returns: a failed `fs.sync(p)` leaves `p` in `pending_syncs`
    /// and is excused on `.Err`, whereas an unsynced prior write is NOT excused.
    fn unattempted_dirty_count(&self, state: &State) -> usize {
        self.dirty
            .iter()
            .filter(|d| {
                !self
                    .pending_syncs
                    .iter()
                    .any(|(_, p)| state.prove(&Fact::Eq((*d).clone(), p.clone())).is_some())
            })
            .count()
    }

    fn discharge_sync_ok(&mut self, ok_result: &Term, state: &State) {
        let mut discharged_paths = Vec::new();
        self.pending_syncs.retain(|(r, p)| {
            let matches = state
                .prove(&Fact::Eq(r.clone(), ok_result.clone()))
                .is_some();
            if matches {
                discharged_paths.push(p.clone());
                false
            } else {
                true
            }
        });
        for path in discharged_paths {
            self.dirty.retain(|d| {
                let same = state.prove(&Fact::Eq(d.clone(), path.clone())).is_some();
                !buri_kernel::verify_core::crash_sync_discharges_path(same, false)
            });
        }
    }

    fn join(&self, other: &Self) -> Self {
        let joined = buri_kernel::verify_core::crash_join_flags(self.flags(), other.flags());
        let dirty = self.dirty.union(&other.dirty).cloned().collect();
        let pending_syncs = self
            .pending_syncs
            .intersection(&other.pending_syncs)
            .cloned()
            .collect();
        CrashState {
            dirty,
            unknown_dirty: joined.unknown_dirty,
            pending_syncs,
            has_dirty_closure: joined.has_dirty_closure,
            ever_dirty: joined.ever_dirty,
        }
    }
}

/// Classification of a `core/fs` or `core/fs::FileSystemWrite` operation.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FsOp {
    /// Writes/mutates the `Path` at argument index `usize`.
    WriteArg(usize),
    /// Renames `src` (first index) to `dst` (second index), dirtying BOTH paths.
    RenameArgs(usize, usize),
    /// Writes/mutates an untracked or multi-path target (e.g. `removeTree`,
    /// `makeTemporaryDirectory`, or an unknown `FileSystemWrite` method).
    WriteUnknown,
    /// Syncs the `Path` at argument index `usize` on `.Ok(_)`.
    SyncArg(usize),
    /// `core/fs.writeAtomic(ctx, path, body)`: durable only when `path.parent()`
    /// is proved `.Some(_)` (bare filenames skip parent dir sync in `fs.buri`).
    WriteAtomic(usize),
}

/// Abstract path target in an interprocedural crash-effect summary.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum SummaryTarget {
    Param(usize),
    Unknown,
}

/// Interprocedural crash-effect summary for a `FileSystemWrite`-capable helper.
#[derive(Clone, Default)]
struct CrashSummary {
    /// Targets that may be left dirty if the callee's return value is discarded.
    may_dirty_on_err_or_discard: HashSet<SummaryTarget>,
    /// Targets already dirty BEFORE an `.Err(_)` return (torn writes on `?`).
    may_dirty_on_err: HashSet<SummaryTarget>,
    /// Targets that may still be dirty even when the callee returns `.Ok(_)`.
    may_dirty_on_ok: HashSet<SummaryTarget>,
    /// Parameter indices guaranteed to be synced (with no subsequent write)
    /// whenever the callee returns `.Ok(_)`.
    must_sync_on_ok: HashSet<usize>,
}

impl CrashSummary {
    fn unknown_dirty() -> Self {
        let mut s = HashSet::new();
        s.insert(SummaryTarget::Unknown);
        CrashSummary {
            may_dirty_on_err_or_discard: s.clone(),
            may_dirty_on_err: s.clone(),
            may_dirty_on_ok: s,
            must_sync_on_ok: HashSet::new(),
        }
    }
}

/// Abstract value tracked during interprocedural crash-effect summarization.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SummaryVal {
    Param(usize),
    SyncResult(usize),
    FreshWrite,
    Other,
}

/// One extraction step to unwrap a post-state struct value `S` from a
/// function's return value when checking struct `transition` clauses.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RetExtractStep {
    /// Return value is `Result<T, E>`: unwrap `.Ok(t)`.
    ResultOk,
    /// Return value is `Option<T>`: unwrap `.Some(t)`.
    OptionSome,
    /// Return value is a tuple `(..., T, ...)`: project element `idx`.
    TupleElem(usize),
}

/// One active struct `transition` obligation enforced on every return path.
#[derive(Clone)]
struct ActiveTransition {
    con: TyConId,
    extract: Vec<RetExtractStep>,
    prev_terms: Vec<Term>,
    invs: std::sync::Arc<typed::StructInvariants>,
}

/// One active nested `Map<K, V>` transition obligation enforced on every return path.
#[derive(Clone)]
struct NestedMapTransition {
    container_con: TyConId,
    extract: Vec<RetExtractStep>,
    field_id: FieldId,
    val_con: TyConId,
    val_invs: std::sync::Arc<typed::StructInvariants>,
    prev_containers: Vec<Term>,
}

/// Abstract state along one path during interprocedural crash-effect summarization.
#[derive(Clone, Default)]
struct SummaryState {
    dirty: HashSet<SummaryTarget>,
    must_synced: HashSet<usize>,
    locals: HashMap<LocalId, SummaryVal>,
    has_dirty_closure: bool,
    ever_dirty: bool,
}

impl SummaryState {
    fn flags(&self) -> buri_kernel::verify_core::CrashFlags {
        buri_kernel::verify_core::CrashFlags {
            has_pending_syncs: !self.must_synced.is_empty(),
            ever_dirty: self.ever_dirty,
            has_dirty_closure: self.has_dirty_closure,
            unknown_dirty: self.dirty.contains(&SummaryTarget::Unknown),
        }
    }

    fn mark_dirty(&mut self, target: SummaryTarget) {
        let next = buri_kernel::verify_core::crash_mark_dirty_flags(self.flags());
        self.dirty.insert(target);
        self.ever_dirty = next.ever_dirty;
        self.has_dirty_closure = next.has_dirty_closure;
        // Any write may alias any `Path` parameter, so it invalidates all prior
        // syncs, saved sync results, and prior fresh-write results.
        self.must_synced.retain(|_| next.has_pending_syncs);
        self.locals
            .retain(|_, v| !matches!(v, SummaryVal::SyncResult(_) | SummaryVal::FreshWrite));
    }

    fn mark_synced_param(&mut self, p: usize) {
        self.dirty.remove(&SummaryTarget::Param(p));
        self.must_synced.insert(p);
    }

    fn join(&self, other: &Self) -> Self {
        let joined = buri_kernel::verify_core::crash_join_flags(self.flags(), other.flags());
        let dirty = self.dirty.union(&other.dirty).copied().collect();
        let must_synced = self
            .must_synced
            .intersection(&other.must_synced)
            .copied()
            .collect();
        let locals = self
            .locals
            .iter()
            .filter_map(|(k, v)| (other.locals.get(k) == Some(v)).then_some((*k, *v)))
            .collect();
        SummaryState {
            dirty,
            must_synced,
            locals,
            has_dirty_closure: joined.has_dirty_closure,
            ever_dirty: joined.ever_dirty,
        }
    }
}

/// Path-sensitive verification state (logical facts + active quantifiers +
/// collection defs + deferred conditional facts). Cloned across branches so
/// facts assumed in one branch never leak.
#[derive(Clone)]
struct PathState {
    state: State,
    quants: Vec<QuantFact>,
    pushes: Vec<PushFact>,
    instantiated: HashSet<(usize, Term)>,
    str_lits: Vec<(String, Term)>,
    set_defs: HashMap<Term, SetDef>,
    map_defs: HashMap<Term, MapDef>,
    option_defs: HashMap<Term, OptionDef>,
    enum_eqs: Vec<(Term, TyConId, u32, Vec<Term>)>,
    set_queries: Vec<(Term, Term, Ty)>,
    map_queries: Vec<(Term, Term, Ty)>,
    subset_facts: Vec<(Term, Term)>,
    set_eq_facts: Vec<(Term, Term)>,
    map_eq_facts: Vec<(Term, Term)>,
    split_notes: Vec<String>,
    conds: Vec<CondFact>,
    assumed_ensures: HashSet<Term>,
    enum_payloads: HashMap<(Term, u32, u32), Term>,
    /// Known enum constructor tag & payloads for a term, propagated across
    /// structural equalities (e.g. `c.selected == .None`) so match elimination
    /// sees constructor disjointness and injectivity immediately.
    enum_tags: HashMap<Term, (TyConId, VariantId, Vec<Term>)>,
    /// Crash-durability tracking state (dirty paths, unknown dirty writes,
    /// and conditional syncs pending `.Ok(_)` proof).
    crash: CrashState,
}

impl PathState {
    fn new() -> Self {
        PathState {
            state: State::new(),
            quants: Vec::new(),
            pushes: Vec::new(),
            instantiated: HashSet::new(),
            str_lits: Vec::new(),
            set_defs: HashMap::new(),
            map_defs: HashMap::new(),
            option_defs: HashMap::new(),
            enum_eqs: Vec::new(),
            set_queries: Vec::new(),
            map_queries: Vec::new(),
            subset_facts: Vec::new(),
            set_eq_facts: Vec::new(),
            map_eq_facts: Vec::new(),
            split_notes: Vec::new(),
            conds: Vec::new(),
            assumed_ensures: HashSet::new(),
            enum_payloads: HashMap::new(),
            enum_tags: HashMap::new(),
            crash: CrashState::default(),
        }
    }
}

/// Per-function or per-constant verifier context.
struct FnVerifier<'a> {
    checked: &'a Checked,
    cycles: &'a LemmaCycles,
    fid: Option<FnId>,
    locals: &'a typed::Locals,
    /// When evaluating a contract (`requires`/`ensures`) or struct invariant,
    /// holds that contract's own `Locals` arena so `LocalId` names resolve safely.
    contract_locals: Option<typed::Locals>,
    param_terms: Vec<Term>,
    param_tys: Vec<Ty>,
    active_ensures: Option<(FnId, std::sync::Arc<typed::FnContracts>)>,
    /// Pre-state substitution used when evaluating `old(...)` inside struct `transition` clauses.
    old_subst: Option<HashMap<LocalId, Term>>,
    /// Direct or wrapped (`Result`/`Option`/tuple) struct transitions to enforce on every return path.
    active_transitions: Vec<ActiveTransition>,
    /// Nested `Map<K, V>` fields whose value struct carries `transition` clauses.
    nested_map_transitions: Vec<NestedMapTransition>,
    /// Map from `AppKey` to dense `u32` symbol id for `Term::App`.
    app_ids: HashMap<AppKey, u32>,
    /// Human-readable names for terms (params, Skolem vars, literals) for diagnostics.
    term_names: HashMap<Term, String>,
    /// Most specific unestablished collection/membership obligation from the latest failed proof.
    last_failure: Option<String>,
    /// Symbolic pure call records so calls (even bound to locals) can be
    /// unfolded on demand by one fuel-bounded step.
    pure_calls: HashMap<Term, (FnId, Vec<Term>)>,
    next_app: u32,
    next_var: u32,
    /// Guards against re-entrant quantifier/conditional instantiation.
    in_trigger: bool,
    /// Current pure-function unfolding nesting depth (capped at 2).
    unfold_depth: u8,
    /// Functions whose bodies were unfolded during verification of this item.
    unfolded_fns: HashSet<FnId>,
    /// Modular assumptions relied upon during verification of this item.
    assumptions: BTreeSet<String>,
    /// Memoized interprocedural crash-effect summaries for `FileSystemWrite`-capable helpers.
    crash_summaries: HashMap<FnId, CrashSummary>,
    /// Crash state snapshotted after evaluating arguments of the most recent
    /// `CallFn`/`CallTrait`, before applying the callee's own crash effect.
    last_call_pre_crash: Option<CrashState>,
    /// Verified optimization spans validated by `cert::check`.
    out: VerifiedFn,
    /// Poison sets: any span that failed proof on at least one reachable path
    /// is removed from `out.{safe_divs, no_overflow, unchecked_at}` via `span_elision_safe`.
    unsafe_divs: HashSet<Span>,
    may_overflow: HashSet<Span>,
    unsafe_at: HashSet<Span>,
    /// Diagnostics emitted for this item.
    diags: Vec<Diagnostic>,
    /// Validated symbolic counterexamples aligned 1-to-1 with `diags`.
    diag_counterexamples: Vec<Option<String>>,
}

impl<'a> FnVerifier<'a> {
    fn new(
        checked: &'a Checked,
        cycles: &'a LemmaCycles,
        fid: Option<FnId>,
        locals: &'a typed::Locals,
    ) -> Self {
        FnVerifier {
            checked,
            cycles,
            fid,
            locals,
            contract_locals: None,
            param_terms: Vec::new(),
            param_tys: Vec::new(),
            active_ensures: None,
            old_subst: None,
            active_transitions: Vec::new(),
            nested_map_transitions: Vec::new(),
            app_ids: HashMap::new(),
            term_names: HashMap::new(),
            last_failure: None,
            pure_calls: HashMap::new(),
            next_app: 1,
            next_var: 1,
            in_trigger: false,
            unfold_depth: 0,
            unfolded_fns: HashSet::new(),
            assumptions: BTreeSet::new(),
            crash_summaries: HashMap::new(),
            last_call_pre_crash: None,
            out: VerifiedFn::default(),
            unsafe_divs: HashSet::new(),
            may_overflow: HashSet::new(),
            unsafe_at: HashSet::new(),
            diags: Vec::new(),
            diag_counterexamples: Vec::new(),
        }
    }

    /// Intersect optimization spans across all reachable paths by subtracting
    /// poison spans via the Lean-proved `span_elision_safe` kernel guard.
    fn finalize_verified_spans(&mut self) {
        let unsafe_divs = &self.unsafe_divs;
        self.out.safe_divs.retain(|sp| {
            buri_kernel::verify_core::span_elision_safe(true, unsafe_divs.contains(sp))
        });
        let may_overflow = &self.may_overflow;
        self.out.no_overflow.retain(|sp| {
            buri_kernel::verify_core::span_elision_safe(true, may_overflow.contains(sp))
        });
        let unsafe_at = &self.unsafe_at;
        self.out
            .unchecked_at
            .retain(|sp| buri_kernel::verify_core::span_elision_safe(true, unsafe_at.contains(sp)));
    }

    fn is_pure_or_alloc_only(&self, fid: FnId) -> bool {
        sym_eval::is_pure_or_alloc_only(self.checked, fid)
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

    /// Record enum variant tag and payload field projections on `val`.
    /// This gives constructor disjointness (`None != Some(x)`) and injectivity
    /// (`Some(a) == Some(b) => a == b`) using only `cert.rs` equalities.
    fn assume_enum_ctor(
        &mut self,
        con: TyConId,
        variant: VariantId,
        val: &Term,
        payload_terms: &[Term],
        ps: &mut PathState,
    ) {
        let v_idx = variant.index() as u32;
        let tag = self.app(AppKey::EnumTag(con), vec![val.clone()]);
        ps.state
            .assume(Fact::Eq(tag, Term::Const(i128::from(v_idx))));
        for (i, pt) in payload_terms.iter().enumerate() {
            let idx = i as u32;
            let proj = self.app(AppKey::EnumField(con, v_idx, idx), vec![val.clone()]);
            ps.state.assume(Fact::Eq(proj, pt.clone()));
            ps.enum_payloads
                .entry((val.clone(), v_idx, idx))
                .or_insert_with(|| pt.clone());
        }
        ps.enum_tags
            .entry(val.clone())
            .or_insert_with(|| (con, variant, payload_terms.to_vec()));
    }

    /// Assume `lhs == rhs` and propagate any known enum tag/payload facts
    /// between `lhs` and `rhs`.
    fn assume_eq_propagating(&mut self, lhs: &Term, rhs: &Term, ps: &mut PathState) {
        ps.state.assume(Fact::Eq(lhs.clone(), rhs.clone()));
        if let Some((con, var, payloads)) = ps.enum_tags.get(rhs).cloned() {
            if !ps.enum_tags.contains_key(lhs) {
                self.assume_enum_ctor(con, var, lhs, &payloads, ps);
            }
        } else if let Some((con, var, payloads)) = ps.enum_tags.get(lhs).cloned() {
            self.assume_enum_ctor(con, var, rhs, &payloads, ps);
        }
    }

    /// Return the checked body of `fid` when it is a pure (or allocator-only),
    /// non-stdlib-collection function that can be unfolded one step, recording
    /// `fid` in `unfolded_fns` so modular cache entries track its body.
    fn unfoldable_pure_body(&mut self, fid: FnId) -> Option<&'a typed::Body> {
        let info = self.checked.tables.fn_info(fid);
        let stdlib_mods = [
            self.checked.set_module,
            self.checked.map_module,
            self.checked.option_module,
            self.checked.str_module,
        ];
        if !buri_kernel::verify_core::can_unfold_pure_callee(
            !stdlib_mods.contains(&Some(info.module)),
            self.is_pure_or_alloc_only(fid),
            self.cycles.may_not_terminate(fid),
            self.cycles.is_unmeasured_cycle(fid),
        ) {
            return None;
        }
        let body = self.checked.bodies.get(&fid).map(|v| &**v)?;
        self.unfolded_fns.insert(fid);
        Some(body)
    }

    fn term_in_ty_range(&self, ty: &Ty, t: &Term, ps: &PathState) -> bool {
        match sym_eval::int_prim_of(self.checked, ty).and_then(sym_eval::int_prim_range) {
            Some((min_v, max_v)) => {
                ps.state
                    .prove(&Fact::Le(Term::Const(min_v), t.clone()))
                    .is_some()
                    & ps.state
                        .prove(&Fact::Le(t.clone(), Term::Const(max_v)))
                        .is_some()
            }
            None => true,
        }
    }

    fn set_elem_structural(&self, set_expr: Option<&Expr>) -> bool {
        match set_expr.map(|e| e.ty.kind()) {
            Some(TyKind::Con(_, targs)) => targs
                .first()
                .is_some_and(|t| has_structural_equality(self.checked, *t)),
            _ => false,
        }
    }

    fn prove_struct_invariants(&mut self, con: TyConId, val: &Term, ps: &mut PathState) -> bool {
        let Some(invs) = self.checked.struct_invariants.get(&con).cloned() else {
            return true;
        };
        let mut isub = HashMap::new();
        isub.insert(invs.self_local, val.clone());
        let saved_locals = self.contract_locals.replace(invs.locals.clone());
        let ok = invs
            .clauses
            .iter()
            .all(|cl| self.prove_bool_expr(&cl.expr, &isub, ps));
        self.contract_locals = saved_locals;
        ok
    }

    fn callee_in_unmeasured_cycle(&self, callee: FnId) -> bool {
        self.cycles.is_unmeasured_cycle(callee)
    }

    fn callee_in_same_cycle(&self, callee: FnId) -> bool {
        self.fid
            .is_some_and(|caller| self.cycles.same_cycle(caller, callee))
    }

    fn can_assume_callee_ensures(&self, callee: FnId, in_same_cycle: bool) -> bool {
        buri_kernel::verify_core::can_assume_callee_ensures(
            self.checked.bodies.contains_key(&callee),
            crate::is_trusted_bodyless_ensures(self.checked, callee),
            self.callee_in_unmeasured_cycle(callee),
            in_same_cycle,
        )
    }

    /// Assume unconditional `ensures` clauses of `callee` for a pure call term
    /// `res`, avoiding self-recursion, same-cycle recursion, and duplicate assumptions.
    #[expect(
        clippy::match_bool,
        reason = "match avoids branch-coverage counters on unmeasured cycle guard"
    )]
    fn assume_unconditional_ensures(
        &mut self,
        callee: FnId,
        arg_terms: &[Term],
        res: &Term,
        ps: &mut PathState,
    ) {
        match self.can_assume_callee_ensures(
            callee,
            (Some(callee) == self.fid) | self.callee_in_same_cycle(callee),
        ) {
            false => return,
            true => {}
        }
        if self.in_trigger || !ps.assumed_ensures.insert(res.clone()) {
            return;
        }
        let Some(fc) = self.checked.fn_contracts.get(&callee).cloned() else {
            return;
        };
        if !fc.requires.is_empty() || fc.ensures.is_empty() {
            return;
        }
        let fn_info = self.checked.tables.fn_info(callee);
        if !fn_info
            .params
            .iter()
            .zip(arg_terms.iter())
            .all(|(p, at)| self.term_in_ty_range(&p.ty, at, ps))
        {
            return;
        }
        let cname = fn_info.name.clone();
        self.assumptions.insert(format!("callee_ensures:{cname}"));
        let mut csub = HashMap::new();
        for (pl, at) in fc.params.iter().zip(arg_terms.iter()) {
            csub.insert(*pl, at.clone());
        }
        csub.extend(fc.ret_local.map(|rl| (rl, res.clone())));
        for ens in &fc.ensures {
            self.assume_bool(&ens.expr, true, &csub, ps);
        }
    }

    /// Unfold one step of a pure function call `call_term == fid(args)` when
    /// the active branch of `fid`'s body is uniquely decided in `ps` and all
    /// callee `requires` clauses are established.
    fn prove_callee_requires_terms(
        &mut self,
        fid: FnId,
        args: &[Term],
        ps: &mut PathState,
    ) -> bool {
        let Some(fc) = self.checked.fn_contracts.get(&fid).cloned() else {
            return true;
        };
        if fc.requires.is_empty() {
            return true;
        }
        let mut rsub = HashMap::new();
        for (pl, at) in fc.params.iter().zip(args.iter()) {
            rsub.insert(*pl, at.clone());
        }
        let saved_locals = self.contract_locals.replace(fc.locals.clone());
        let saved_depth = self.unfold_depth;
        self.unfold_depth = self.unfold_depth.saturating_add(1);
        let reqs_ok = fc
            .requires
            .iter()
            .all(|req| self.prove_bool_expr(&req.expr, &rsub, ps));
        self.unfold_depth = saved_depth;
        self.contract_locals = saved_locals;
        reqs_ok
    }

    fn unfold_pure_call(&mut self, call_term: &Term, ps: &mut PathState) {
        let Some((fid, args)) = self.pure_calls.get(call_term).cloned() else {
            return;
        };
        let Some(body) = self.unfoldable_pure_body(fid) else {
            return;
        };
        let fn_info = self.checked.tables.fn_info(fid);
        if !fn_info
            .params
            .iter()
            .zip(args.iter())
            .all(|(p, at)| self.term_in_ty_range(&p.ty, at, ps))
        {
            return;
        }
        if !self.prove_callee_requires_terms(fid, &args, ps) {
            return;
        }
        self.unfolded_fns.insert(fid);
        let body_params = body.params.clone();
        let body_expr = body.expr.clone();
        let mut sub = HashMap::new();
        for (p, at) in body_params.iter().zip(args.iter()) {
            sub.insert(*p, at.clone());
        }
        self.unfold_depth = self.unfold_depth.saturating_add(1);
        let rhs = self.eval_decided_body(&body_expr, call_term, &mut sub, ps);
        self.unfold_depth = self.unfold_depth.saturating_sub(1);
        if let Some(rhs_t) = rhs {
            self.assume_eq_propagating(call_term, &rhs_t, ps);
        }
    }

    /// Follow only branches that are already uniquely decided in `ps` to obtain
    /// a symbolic term for a pure function's body.
    fn eval_decided_body(
        &mut self,
        expr: &Expr,
        call_term: &Term,
        subst: &mut HashMap<LocalId, Term>,
        ps: &mut PathState,
    ) -> Option<Term> {
        match &expr.kind {
            ExprKind::Block { stmts, tail } => {
                for s in stmts {
                    match s {
                        Stmt::Let { pattern, value, .. } => {
                            let vt = self.expr_to_term(value, subst, ps)?;
                            self.assume_pattern(pattern, &vt, subst, ps);
                        }
                        Stmt::Expr(_) => return None,
                    }
                }
                let t = tail.as_deref()?;
                self.eval_decided_body(t, call_term, subst, ps)
            }
            ExprKind::If { cond, then, else_ } => {
                if self.prove_bool_expr(cond, subst, ps) {
                    self.eval_decided_body(then, call_term, subst, ps)
                } else if self.prove_negated_bool_expr(cond, subst, ps) {
                    self.eval_decided_body(else_, call_term, subst, ps)
                } else {
                    None
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                let scrut_t = self.expr_to_term(scrutinee, subst, ps)?;
                let mut matched: Option<(&typed::Arm, HashMap<LocalId, Term>, PathState)> = None;
                for arm in arms {
                    let mut arm_ps = ps.clone();
                    let mut arm_sub = subst.clone();
                    self.assume_pattern(&arm.pattern, &scrut_t, &mut arm_sub, &mut arm_ps);
                    if let Some(g) = &arm.guard {
                        self.assume_bool(g, true, &arm_sub, &mut arm_ps);
                    }
                    if arm_ps.state.is_unreachable() {
                        continue;
                    }
                    if matched.is_some() {
                        // More than one arm is reachable: not uniquely decided.
                        return None;
                    }
                    matched = Some((arm, arm_sub, arm_ps));
                }
                let (arm, mut arm_sub, arm_ps) = matched?;
                *ps = arm_ps;
                self.eval_decided_body(&arm.body, call_term, &mut arm_sub, ps)
            }
            ExprKind::StructLit { con, fields, .. } => {
                let mut fterms = Vec::with_capacity(fields.len());
                for f in fields {
                    fterms.push(self.expr_to_term(f, subst, ps)?);
                }
                let val = self.app(AppKey::StructCtor(*con), fterms.clone());
                for (i, (f, ft)) in fields.iter().zip(fterms.iter()).enumerate() {
                    if self.term_in_ty_range(&f.ty, ft, ps) {
                        let fid = FieldId::declared(i);
                        let proj_val = self.app(AppKey::Field(*con, fid), vec![val.clone()]);
                        self.assume_eq_propagating(&proj_val, ft, ps);
                        let proj_call = self.app(AppKey::Field(*con, fid), vec![call_term.clone()]);
                        self.assume_eq_propagating(&proj_call, ft, ps);
                    }
                }
                if !self.prove_struct_invariants(*con, &val, ps) {
                    return None;
                }
                Some(val)
            }
            ExprKind::EnumLit {
                con, variant, args, ..
            } => {
                let mut targs = Vec::with_capacity(args.len());
                for a in args {
                    targs.push(self.expr_to_term(a, subst, ps)?);
                }
                let val = self.app(
                    AppKey::EnumVariant(*con, variant.index() as u32),
                    targs.clone(),
                );
                self.assume_enum_ctor(*con, *variant, &val, &targs, ps);
                self.assume_enum_ctor(*con, *variant, call_term, &targs, ps);
                Some(val)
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
            | ExprKind::CallValue { .. }
            | ExprKind::CallFn { .. }
            | ExprKind::CallFunc { .. }
            | ExprKind::CallTrait { .. }
            | ExprKind::StructUpdate { .. }
            | ExprKind::Tuple(_)
            | ExprKind::Array { .. }
            | ExprKind::Field { .. }
            | ExprKind::TupleIndex { .. }
            | ExprKind::Index { .. }
            | ExprKind::Lambda { .. }
            | ExprKind::And { .. }
            | ExprKind::Or { .. }
            | ExprKind::Try { .. }
            | ExprKind::Forall(_)
            | ExprKind::Old(_)
            | ExprKind::Loop { .. }
            | ExprKind::Continue { .. }
            | ExprKind::Closure { .. }
            | ExprKind::Prim { .. }
            | ExprKind::Unary { .. }
            | ExprKind::Template { .. }
            | ExprKind::CtxLit { .. }
            | ExprKind::CtxGet { .. }
            | ExprKind::CtxCall { .. }
            | ExprKind::Intrinsic { .. }
            | ExprKind::Error => self.expr_to_term(expr, subst, ps),
        }
    }

    fn is_len_fn(&self, fid: FnId) -> bool {
        self.is_array_fn(fid, "length")
            || self.is_str_fn(fid, "length")
            || self.is_set_fn(fid, "length")
            || self.is_map_fn(fid, "length")
    }

    fn is_empty_fn(&self, fid: FnId) -> bool {
        self.is_array_fn(fid, "isEmpty")
            || self.is_str_fn(fid, "isEmpty")
            || self.is_set_fn(fid, "isEmpty")
            || self.is_map_fn(fid, "isEmpty")
    }

    fn is_trap_free_builtin(&self, fid: FnId) -> bool {
        self.is_len_fn(fid)
            | self.is_empty_fn(fid)
            | self.is_set_fn(fid, "has")
            | self.is_map_fn(fid, "has")
            | self.is_map_fn(fid, "get")
            | self.is_option_fn(fid, "isSome")
            | self.is_option_fn(fid, "isNone")
            | self.is_result_fn(fid, "isOk")
            | self.is_result_fn(fid, "isErr")
    }

    fn is_array_fn(&self, fid: FnId, name: &str) -> bool {
        let info = self.checked.tables.fn_info(fid);
        self.checked.list_module == Some(info.module) && info.name == name
    }

    fn is_str_fn(&self, fid: FnId, name: &str) -> bool {
        let info = self.checked.tables.fn_info(fid);
        self.checked.str_module == Some(info.module) && info.name == name
    }

    fn is_set_fn(&self, fid: FnId, name: &str) -> bool {
        let info = self.checked.tables.fn_info(fid);
        self.checked.set_module == Some(info.module) && info.name == name
    }

    fn is_map_fn(&self, fid: FnId, name: &str) -> bool {
        let info = self.checked.tables.fn_info(fid);
        self.checked.map_module == Some(info.module) && info.name == name
    }

    fn is_option_fn(&self, fid: FnId, name: &str) -> bool {
        let info = self.checked.tables.fn_info(fid);
        self.checked.option_module == Some(info.module) && info.name == name
    }

    fn is_result_fn(&self, fid: FnId, name: &str) -> bool {
        let info = self.checked.tables.fn_info(fid);
        self.checked.result_module == Some(info.module) && info.name == name
    }

    fn is_path_parent_fn(&self, fid: FnId) -> bool {
        let info = self.checked.tables.fn_info(fid);
        let param_is_path = match info.params.first().map(|p| p.ty.kind()) {
            Some(TyKind::Con(c, _)) => {
                let tc = self.checked.tables.tycon(*c);
                (self.checked.path_module == Some(tc.module)) & (tc.name == "Path")
            }
            _ => false,
        };
        let ret_is_opt = match info.ret.kind() {
            TyKind::Con(c, _) => *c == TyConId::OPTION,
            TyKind::Var(_)
            | TyKind::Param(_)
            | TyKind::Array(_)
            | TyKind::Tuple(_)
            | TyKind::Fn(..)
            | TyKind::Unit
            | TyKind::Ctx(..)
            | TyKind::SelfTy
            | TyKind::Error => false,
        };
        (self.checked.path_module == Some(info.module))
            & (info.name == "parent")
            & (info.params.len() == 1)
            & param_is_path
            & ret_is_opt
    }

    fn is_fs_write_trait(&self, trait_id: TraitId) -> bool {
        let tinfo = self.checked.tables.trait_(trait_id);
        self.checked.fs_module == Some(tinfo.module) && tinfo.name == "FileSystemWrite"
    }

    fn fs_write_trait_op(&self, trait_id: TraitId, method: MethodId) -> Option<FsOp> {
        if !self.is_fs_write_trait(trait_id) {
            return None;
        }
        let mname = self
            .checked
            .tables
            .trait_(trait_id)
            .methods
            .get(method)
            .name
            .as_str();
        Some(match mname {
            "writeFile" | "writeFileBytes" | "appendFile" | "removeFile" | "removeDir"
            | "makeDir" => FsOp::WriteArg(1),
            "renameFile" => FsOp::RenameArgs(1, 2),
            "copyFile" => FsOp::WriteArg(2),
            "syncFile" => FsOp::SyncArg(1),
            _ => FsOp::WriteUnknown,
        })
    }

    fn fs_fn_op(&self, fid: FnId) -> Option<FsOp> {
        let info = self.checked.tables.fn_info(fid);
        info.impl_of
            .and_then(|(trait_id, method)| self.fs_write_trait_op(trait_id, method))
            .or_else(|| {
                if self.checked.fs_module != Some(info.module) {
                    return None;
                }
                match info.name.as_str() {
                    "writeText" | "writeBytes" | "append" | "remove" | "removeDir" | "makeDir" => {
                        Some(FsOp::WriteArg(1))
                    }
                    "rename" => Some(FsOp::RenameArgs(1, 2)),
                    "copy" => Some(FsOp::WriteArg(2)),
                    "removeTree" | "makeTemporaryDirectory" => Some(FsOp::WriteUnknown),
                    "sync" => Some(FsOp::SyncArg(1)),
                    "writeAtomic" => Some(FsOp::WriteAtomic(1)),
                    _ => None,
                }
            })
    }

    fn fn_may_have_fs_write(&self, fid: FnId) -> bool {
        if self.checked.fs_module.is_none() {
            return false;
        }
        let info = self.checked.tables.fn_info(fid);
        let tables = &self.checked.tables;
        info.generics
            .iter()
            .any(|g| g.bounds.iter().any(|&t| self.is_fs_write_trait(t)))
            || info
                .params
                .iter()
                .any(|p| tables.is_effect_carrying(&p.ty, &[]))
    }

    fn ty_may_hof_write(
        &self,
        ty: Ty,
        generics: &[GenericInfo],
        seen: &mut HashSet<TyConId>,
    ) -> bool {
        let tables = &self.checked.tables;
        match ty.kind() {
            TyKind::Fn(params, ret) => {
                tables.is_effect_carrying(&ty, generics)
                    | tables.may_carry_effect(&ty, generics)
                    | self.ty_may_hof_write(*ret, generics, seen)
                    | params.iter().any(|p| {
                        tables.is_effect_carrying(p, generics)
                            | tables.may_carry_effect(p, generics)
                            | self.ty_may_hof_write(*p, generics, seen)
                    })
            }
            TyKind::Tuple(elems) => elems
                .iter()
                .any(|e| self.ty_may_hof_write(*e, generics, seen)),
            TyKind::Array(elem) => self.ty_may_hof_write(*elem, generics, seen),
            TyKind::Con(con, args) => {
                if args
                    .iter()
                    .any(|a| self.ty_may_hof_write(*a, generics, seen))
                {
                    return true;
                }
                if !seen.insert(*con) {
                    return false;
                }
                match &tables.tycon(*con).def {
                    TyDef::Struct { fields, .. } => fields.iter().any(|f| {
                        self.ty_may_hof_write(sym_eval::subst_ty_params(f.ty, args), generics, seen)
                    }),
                    TyDef::Enum { variants } => variants.as_slice().iter().any(|v| {
                        v.fields.iter().any(|f| {
                            self.ty_may_hof_write(
                                sym_eval::subst_ty_params(f.ty, args),
                                generics,
                                seen,
                            )
                        })
                    }),
                    TyDef::Prim(_) => false,
                }
            }
            TyKind::Var(_)
            | TyKind::Param(_)
            | TyKind::Unit
            | TyKind::Ctx(..)
            | TyKind::SelfTy
            | TyKind::Error => false,
        }
    }

    fn args_may_hof_write(&self, args: &[Expr], generics: &[GenericInfo]) -> bool {
        args.iter()
            .any(|a| self.ty_may_hof_write(a.ty, generics, &mut HashSet::new()))
    }

    fn ty_is_result(&self, ty: &Ty) -> bool {
        matches!(ty.kind(), TyKind::Con(con, _) if *con == TyConId::RESULT)
    }

    fn local_name(&self, id: LocalId) -> Option<String> {
        let locals = self.contract_locals.as_ref().unwrap_or(self.locals);
        (id.index() < locals.len()).then(|| locals.get(id).name.to_string())
    }

    fn name_term(&mut self, t: &Term, name: String) {
        self.term_names.entry(t.clone()).or_insert(name);
    }

    fn name_local(&mut self, t: &Term, id: LocalId) {
        if let Some(name) = self.local_name(id) {
            self.name_term(t, name);
        }
    }

    fn display_term(&self, t: &Term) -> String {
        if let Some(n) = self.term_names.get(t) {
            return n.clone();
        }
        match t {
            Term::Const(c) => c.to_string(),
            Term::Var(id) => format!("v{id}"),
            Term::Add(a, b) => format!("({} + {})", self.display_term(a), self.display_term(b)),
            Term::Sub(a, b) => format!("({} - {})", self.display_term(a), self.display_term(b)),
            Term::Mul(a, b) => format!("({} * {})", self.display_term(a), self.display_term(b)),
            Term::TDiv(a, b) => format!("({} / {})", self.display_term(a), self.display_term(b)),
            Term::App(id, args) => {
                if self.app_ids.get(&AppKey::SetHas) == Some(id) {
                    let mut it = args.iter().map(|a| self.display_term(a));
                    return format!(
                        "{}.has({})",
                        it.next().unwrap_or_default(),
                        it.next().unwrap_or_default()
                    );
                }
                if self.app_ids.get(&AppKey::MapGet) == Some(id) {
                    let mut it = args.iter().map(|a| self.display_term(a));
                    return format!(
                        "{}.get({})",
                        it.next().unwrap_or_default(),
                        it.next().unwrap_or_default()
                    );
                }
                if self.app_ids.get(&AppKey::MapHas) == Some(id) {
                    let mut it = args.iter().map(|a| self.display_term(a));
                    return format!(
                        "{}.has({})",
                        it.next().unwrap_or_default(),
                        it.next().unwrap_or_default()
                    );
                }
                if self.app_ids.get(&AppKey::SetEmpty) == Some(id) {
                    return "set.empty()".to_string();
                }
                if self.app_ids.get(&AppKey::MapEmpty) == Some(id) {
                    return "map.empty()".to_string();
                }
                if self.app_ids.get(&AppKey::EnumVariant(
                    TyConId::OPTION,
                    VariantId::NONE.index() as u32,
                )) == Some(id)
                {
                    return ".None".to_string();
                }
                if self.app_ids.get(&AppKey::EnumVariant(
                    TyConId::OPTION,
                    VariantId::SOME.index() as u32,
                )) == Some(id)
                {
                    return format!(
                        ".Some({})",
                        args.first()
                            .map(|a| self.display_term(a))
                            .unwrap_or_default()
                    );
                }
                let rendered: Vec<String> = args.iter().map(|a| self.display_term(a)).collect();
                format!("f{id}({})", rendered.join(", "))
            }
        }
    }

    fn record_failure(&mut self, msg: String, ps: &PathState) {
        let full = if ps.split_notes.is_empty() {
            msg
        } else {
            format!("{msg} (case: {})", ps.split_notes.join(" && "))
        };
        self.last_failure.get_or_insert(full);
    }

    fn option_none_term(&mut self) -> Term {
        self.app(
            AppKey::EnumVariant(TyConId::OPTION, VariantId::NONE.index() as u32),
            vec![],
        )
    }

    fn intern_str_lit(&mut self, s: &str, ps: &mut PathState) -> Term {
        let t = self.app(AppKey::StrLit(s.to_string()), vec![]);
        self.name_term(&t, format!("\"{s}\""));
        if !ps.str_lits.iter().any(|(existing, _)| existing == s) {
            // Assume pairwise distinctness against previously seen string literals (bounded).
            let existing: Vec<Term> = ps
                .str_lits
                .iter()
                .take(32)
                .map(|(_, et)| et.clone())
                .collect();
            for et in existing {
                ps.state.assume(Fact::Ne(t.clone(), et));
            }
            ps.str_lits.push((s.to_string(), t.clone()));
        }
        t
    }

    fn assume_bool_val(&self, t: Term, truth: bool, ps: &mut PathState) {
        sym_eval::assume_bool_val(&mut ps.state, t, truth);
    }

    fn propagate_def<T: Clone>(map: &mut HashMap<Term, T>, a: &Term, b: &Term) {
        if let Some(d) = map.get(b).cloned() {
            map.entry(a.clone()).or_insert(d);
        } else if let Some(d) = map.get(a).cloned() {
            map.entry(b.clone()).or_insert(d);
        }
    }

    fn assume_eq_with_propagation(&mut self, a: Term, b: Term, ps: &mut PathState) {
        ps.state.assume(Fact::Eq(a.clone(), b.clone()));
        // Propagate collection/option defs across equalities.
        Self::propagate_def(&mut ps.set_defs, &a, &b);
        Self::propagate_def(&mut ps.map_defs, &a, &b);
        Self::propagate_def(&mut ps.option_defs, &a, &b);
        self.assume_eq_propagating(&a, &b, ps);
        self.propagate_enum_eqs(ps);
    }

    fn register_enum_eq(
        &mut self,
        val: Term,
        con: TyConId,
        variant: u32,
        args: Vec<Term>,
        ps: &mut PathState,
    ) {
        let ctor = self.app(AppKey::EnumVariant(con, variant), args.clone());
        ps.state.assume(Fact::Eq(val.clone(), ctor));
        let entry = (val, con, variant, args);
        if !ps.enum_eqs.contains(&entry) {
            ps.enum_eqs.push(entry);
        }
        self.propagate_enum_eqs(ps);
    }

    fn propagate_enum_eqs(&mut self, ps: &mut PathState) {
        if ps.state.is_unreachable() || ps.enum_eqs.len() < 2 {
            return;
        }
        let snapshot = ps.enum_eqs.clone();
        let mut new_eqs: Vec<(Term, Term)> = Vec::new();
        for (i, (v1, c1, var1, args1)) in snapshot.iter().enumerate() {
            for (v2, c2, var2, args2) in snapshot.iter().skip(i.saturating_add(1)) {
                if c1 != c2 {
                    continue;
                }
                if ps.state.prove(&Fact::Eq(v1.clone(), v2.clone())).is_none() {
                    continue;
                }
                if var1 != var2 {
                    // Disjoint constructors of the same enum cannot be equal.
                    let t1 = self.app(AppKey::EnumVariant(*c1, *var1), args1.clone());
                    let t2 = self.app(AppKey::EnumVariant(*c2, *var2), args2.clone());
                    ps.state.assume(Fact::Ne(t1, t2));
                    return;
                } else {
                    // Constructor injectivity: C(a1, ...) == C(b1, ...) => a1 == b1, ...
                    for (a, b) in args1.iter().zip(args2.iter()) {
                        if a != b && ps.state.prove(&Fact::Eq(a.clone(), b.clone())).is_none() {
                            new_eqs.push((a.clone(), b.clone()));
                        }
                    }
                }
            }
        }
        for (a, b) in new_eqs {
            self.assume_eq_with_propagation(a, b, ps);
        }
    }

    fn resolve_set_def(&self, s: &Term, ps: &PathState) -> Option<SetDef> {
        if let Some(d) = ps.set_defs.get(s) {
            return Some(d.clone());
        }
        for eq_t in ps.state.eq_class(s) {
            if let Some(d) = ps.set_defs.get(&eq_t) {
                return Some(d.clone());
            }
            // One level of field projection over equal bases (e.g. `return.1.issued == next.issued`).
            if let Term::App(sym, args) = &eq_t {
                if let [base] = args.as_slice() {
                    for b_eq in ps.state.eq_class(base) {
                        if b_eq == *base {
                            continue;
                        }
                        let lifted = Term::App(*sym, vec![b_eq]);
                        for eq2 in ps.state.eq_class(&lifted) {
                            if let Some(d) = ps.set_defs.get(&eq2) {
                                return Some(d.clone());
                            }
                        }
                    }
                }
            }
        }
        None
    }

    fn resolve_map_def(&self, m: &Term, ps: &PathState) -> Option<MapDef> {
        ps.map_defs.get(m).cloned()
    }

    fn known_option_payload(&self, opt: &Term, ps: &PathState) -> Option<Option<Term>> {
        for (v, con, _var, args) in &ps.enum_eqs {
            if *con != TyConId::OPTION {
                continue;
            }
            if ps.state.prove(&Fact::Eq(opt.clone(), v.clone())).is_some() {
                return Some(args.first().cloned());
            }
        }
        None
    }

    fn instantiate_set_axioms(
        &mut self,
        s: &Term,
        x: &Term,
        elem_ty: Ty,
        ps: &mut PathState,
        depth: usize,
    ) {
        let Some(next_d) = depth.checked_sub(1) else {
            return;
        };
        if ps.state.is_unreachable() {
            return;
        }
        if !ps.set_queries.iter().any(|(qs, qx, _)| qs == s && qx == x) {
            ps.set_queries.push((s.clone(), x.clone(), elem_ty));
        }
        let has_t = self.app(AppKey::SetHas, vec![s.clone(), x.clone()]);

        // Apply structural set axioms (Insert/Remove only when element equality is structural).
        let elem_structural = has_structural_equality(self.checked, elem_ty);
        if let Some(def) = self.resolve_set_def(s, ps) {
            match def {
                SetDef::Empty => {
                    self.assume_bool_val(has_t.clone(), false, ps);
                }
                SetDef::Insert {
                    base,
                    elem,
                    structural_eq,
                } if structural_eq & elem_structural => {
                    if ps.state.prove(&Fact::Eq(x.clone(), elem.clone())).is_some() {
                        self.assume_bool_val(has_t.clone(), true, ps);
                    } else if ps.state.prove(&Fact::Ne(x.clone(), elem)).is_some() {
                        let base_has = self.app(AppKey::SetHas, vec![base.clone(), x.clone()]);
                        ps.state.assume(Fact::Eq(has_t.clone(), base_has));
                        self.instantiate_set_axioms(&base, x, elem_ty, ps, next_d);
                    }
                }
                SetDef::Remove {
                    base,
                    elem,
                    structural_eq,
                } if structural_eq & elem_structural => {
                    if ps.state.prove(&Fact::Eq(x.clone(), elem.clone())).is_some() {
                        self.assume_bool_val(has_t.clone(), false, ps);
                    } else if ps.state.prove(&Fact::Ne(x.clone(), elem)).is_some() {
                        let base_has = self.app(AppKey::SetHas, vec![base.clone(), x.clone()]);
                        ps.state.assume(Fact::Eq(has_t.clone(), base_has));
                        self.instantiate_set_axioms(&base, x, elem_ty, ps, next_d);
                    }
                }
                SetDef::Insert { .. }
                | SetDef::Remove { .. }
                | SetDef::Union { .. }
                | SetDef::Intersect { .. }
                | SetDef::Difference { .. } => {}
            }
        }

        // Propagate assumed `subset_facts` and `set_eq_facts`.
        let subsets = ps.subset_facts.clone();
        for (sub, sup) in subsets {
            if ps.state.prove(&Fact::Eq(s.clone(), sub)).is_some()
                && ps.state.prove(&Fact::BoolTrue(has_t.clone())).is_some()
            {
                let sup_has = self.app(AppKey::SetHas, vec![sup, x.clone()]);
                self.assume_bool_val(sup_has, true, ps);
            }
        }
        let eqs = ps.set_eq_facts.clone();
        for (a, b) in eqs {
            if ps.state.prove(&Fact::Eq(s.clone(), a.clone())).is_some() {
                let bh = self.app(AppKey::SetHas, vec![b, x.clone()]);
                ps.state.assume(Fact::Eq(has_t.clone(), bh));
            } else if ps.state.prove(&Fact::Eq(s.clone(), b)).is_some() {
                let ah = self.app(AppKey::SetHas, vec![a, x.clone()]);
                ps.state.assume(Fact::Eq(has_t.clone(), ah));
            }
        }
    }

    fn instantiate_map_axioms(
        &mut self,
        m: &Term,
        k: &Term,
        key_ty: Ty,
        ps: &mut PathState,
        depth: usize,
    ) {
        let Some(next_d) = depth.checked_sub(1) else {
            return;
        };
        if ps.state.is_unreachable() {
            return;
        }
        if !ps.map_queries.iter().any(|(qm, qk, _)| qm == m && qk == k) {
            ps.map_queries.push((m.clone(), k.clone(), key_ty));
        }
        let get_t = self.app(AppKey::MapGet, vec![m.clone(), k.clone()]);
        let has_t = self.app(AppKey::MapHas, vec![m.clone(), k.clone()]);

        // Link `MapGet(m, k)` and `MapHas(m, k)`.
        match self.known_option_payload(&get_t, ps) {
            Some(None) => self.assume_bool_val(has_t.clone(), false, ps),
            Some(Some(_)) => self.assume_bool_val(has_t.clone(), true, ps),
            None => {
                if ps.state.prove(&Fact::BoolFalse(has_t.clone())).is_some() {
                    self.register_enum_eq(
                        get_t.clone(),
                        TyConId::OPTION,
                        VariantId::NONE.index() as u32,
                        vec![],
                        ps,
                    );
                } else if ps.state.prove(&Fact::BoolTrue(has_t.clone())).is_some() {
                    let none = self.option_none_term();
                    ps.state.assume(Fact::Ne(get_t.clone(), none));
                }
            }
        }

        // Apply structural map axioms (Insert/Remove only when key equality is structural).
        let key_structural = has_structural_equality(self.checked, key_ty);
        if let Some(def) = self.resolve_map_def(m, ps) {
            match def {
                MapDef::Empty => {
                    self.register_enum_eq(
                        get_t.clone(),
                        TyConId::OPTION,
                        VariantId::NONE.index() as u32,
                        vec![],
                        ps,
                    );
                    self.assume_bool_val(has_t.clone(), false, ps);
                }
                MapDef::Insert {
                    base,
                    key,
                    value,
                    structural_eq,
                } if structural_eq & key_structural => {
                    if ps.state.prove(&Fact::Eq(k.clone(), key.clone())).is_some() {
                        self.register_enum_eq(
                            get_t.clone(),
                            TyConId::OPTION,
                            VariantId::SOME.index() as u32,
                            vec![value],
                            ps,
                        );
                        self.assume_bool_val(has_t.clone(), true, ps);
                    } else if ps.state.prove(&Fact::Ne(k.clone(), key)).is_some() {
                        let base_get = self.app(AppKey::MapGet, vec![base.clone(), k.clone()]);
                        let base_has = self.app(AppKey::MapHas, vec![base.clone(), k.clone()]);
                        self.assume_eq_with_propagation(get_t.clone(), base_get, ps);
                        ps.state.assume(Fact::Eq(has_t.clone(), base_has));
                        self.instantiate_map_axioms(&base, k, key_ty, ps, next_d);
                    }
                }
                MapDef::Remove {
                    base,
                    key,
                    structural_eq,
                } if structural_eq & key_structural => {
                    if ps.state.prove(&Fact::Eq(k.clone(), key.clone())).is_some() {
                        self.register_enum_eq(
                            get_t.clone(),
                            TyConId::OPTION,
                            VariantId::NONE.index() as u32,
                            vec![],
                            ps,
                        );
                        self.assume_bool_val(has_t.clone(), false, ps);
                    } else if ps.state.prove(&Fact::Ne(k.clone(), key)).is_some() {
                        let base_get = self.app(AppKey::MapGet, vec![base.clone(), k.clone()]);
                        let base_has = self.app(AppKey::MapHas, vec![base.clone(), k.clone()]);
                        self.assume_eq_with_propagation(get_t.clone(), base_get, ps);
                        ps.state.assume(Fact::Eq(has_t.clone(), base_has));
                        self.instantiate_map_axioms(&base, k, key_ty, ps, next_d);
                    }
                }
                MapDef::Insert { .. } | MapDef::Remove { .. } => {}
            }
        }

        // Propagate assumed `map_eq_facts`.
        let eqs = ps.map_eq_facts.clone();
        for (a, b) in eqs {
            if ps.state.prove(&Fact::Eq(m.clone(), a.clone())).is_some() {
                let bg = self.app(AppKey::MapGet, vec![b.clone(), k.clone()]);
                let bh = self.app(AppKey::MapHas, vec![b, k.clone()]);
                self.assume_eq_with_propagation(get_t.clone(), bg, ps);
                ps.state.assume(Fact::Eq(has_t.clone(), bh));
            } else if ps.state.prove(&Fact::Eq(m.clone(), b)).is_some() {
                let ag = self.app(AppKey::MapGet, vec![a.clone(), k.clone()]);
                let ah = self.app(AppKey::MapHas, vec![a, k.clone()]);
                self.assume_eq_with_propagation(get_t.clone(), ag, ps);
                ps.state.assume(Fact::Eq(has_t.clone(), ah));
            }
        }
    }

    fn saturate_collections(&mut self, ps: &mut PathState) {
        for _ in 0..2 {
            if ps.state.is_unreachable() {
                return;
            }
            // Resolve any `Option.withDefault` whose option is now known.
            let opt_defs: Vec<(Term, OptionDef)> = ps
                .option_defs
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            for (res, OptionDef::WithDefault { opt, fallback }) in opt_defs {
                match self.known_option_payload(&opt, ps) {
                    Some(None) => self.assume_eq_with_propagation(res, fallback, ps),
                    Some(Some(v)) => self.assume_eq_with_propagation(res, v, ps),
                    None => {}
                }
            }
            let mqs = ps.map_queries.clone();
            for (m, k, kty) in mqs {
                self.instantiate_map_axioms(&m, &k, kty, ps, 8);
                self.trigger_quants_for_typed(&k, kty, ps);
            }
            let sqs = ps.set_queries.clone();
            for (s, x, xty) in sqs {
                self.instantiate_set_axioms(&s, &x, xty, ps, 8);
                self.trigger_quants_for_typed(&x, xty, ps);
            }
            // Also trigger quantifiers for function parameters of matching types.
            let params: Vec<(Term, Ty)> = self
                .param_terms
                .iter()
                .cloned()
                .zip(self.param_tys.iter().copied())
                .collect();
            for (pt, pty) in params {
                self.trigger_quants_for_typed(&pt, pty, ps);
            }
        }
    }

    fn find_next_split(&mut self, ps: &PathState) -> Option<SplitKind> {
        // 1. Unresolved map update key comparison (only for structurally comparable keys).
        for (m, k, key_ty) in &ps.map_queries {
            if !has_structural_equality(self.checked, *key_ty) {
                continue;
            }
            if let Some(
                MapDef::Insert {
                    key: k0,
                    structural_eq: true,
                    ..
                }
                | MapDef::Remove {
                    key: k0,
                    structural_eq: true,
                    ..
                },
            ) = self.resolve_map_def(m, ps)
            {
                if ps.state.prove(&Fact::Eq(k.clone(), k0.clone())).is_none()
                    && ps.state.prove(&Fact::Ne(k.clone(), k0.clone())).is_none()
                {
                    return Some(SplitKind::EqNe(k.clone(), k0));
                }
            }
        }
        // 2. Unresolved set update element comparison (only for structurally comparable elements).
        for (s, x, elem_ty) in &ps.set_queries {
            if !has_structural_equality(self.checked, *elem_ty) {
                continue;
            }
            if let Some(
                SetDef::Insert {
                    elem: e0,
                    structural_eq: true,
                    ..
                }
                | SetDef::Remove {
                    elem: e0,
                    structural_eq: true,
                    ..
                },
            ) = self.resolve_set_def(s, ps)
            {
                if ps.state.prove(&Fact::Eq(x.clone(), e0.clone())).is_none()
                    && ps.state.prove(&Fact::Ne(x.clone(), e0.clone())).is_none()
                {
                    return Some(SplitKind::EqNe(x.clone(), e0));
                }
            }
        }
        // 3. Unresolved `Option.withDefault` case split.
        for (res, OptionDef::WithDefault { opt, fallback }) in &ps.option_defs {
            if self.known_option_payload(opt, ps).is_none() {
                return Some(SplitKind::OptionCases {
                    res: res.clone(),
                    opt: opt.clone(),
                    fallback: fallback.clone(),
                });
            }
        }
        None
    }

    fn struct_con_of(&self, ty: &Ty) -> Option<TyConId> {
        sym_eval::struct_con_of(self.checked, ty)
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
            ExprKind::Int(m, neg) => sym_eval::int_lit_i128(m.get(), *neg).map(Term::Const),
            ExprKind::Bool(b) => Some(Term::Const(i128::from(*b))),
            ExprKind::Str(s) => Some(self.intern_str_lit(s.as_str(), ps)),
            ExprKind::Char(c) => Some(self.app(AppKey::CharLit(*c), vec![])),
            ExprKind::Unit => Some(self.app(AppKey::UnitLit, vec![])),
            ExprKind::Local(l) => subst.get(l).cloned(),
            ExprKind::Block { stmts, tail } if stmts.is_empty() => tail
                .as_deref()
                .and_then(|t| self.expr_to_term(t, subst, ps)),
            ExprKind::Old(inner) => {
                let os = self.old_subst.clone()?;
                self.expr_to_term(inner, &os, ps)
            }
            ExprKind::StructLit { con, fields, .. } => {
                let mut fterms = Vec::with_capacity(fields.len());
                for f in fields {
                    fterms.push(self.expr_to_term(f, subst, ps)?);
                }
                let val = self.app(AppKey::StructCtor(*con), fterms.clone());
                for (i, (f, ft)) in fields.iter().zip(fterms.iter()).enumerate() {
                    if self.term_in_ty_range(&f.ty, ft, ps) {
                        let proj =
                            self.app(AppKey::Field(*con, FieldId::declared(i)), vec![val.clone()]);
                        self.assume_eq_propagating(&proj, ft, ps);
                    }
                }
                if !self.prove_struct_invariants(*con, &val, ps) {
                    return None;
                }
                Some(val)
            }
            ExprKind::Prim { op, prim, args } => {
                let [lhs, rhs] = &**args;
                let lt = self.expr_to_term(lhs, subst, ps)?;
                let rt = self.expr_to_term(rhs, subst, ps)?;
                sym_eval::int_binop_term(*op, *prim, lt, rt, |l, r| {
                    self.app(AppKey::Mod, vec![l, r])
                })
            }
            ExprKind::Unary { op, prim, arg } => {
                let at = self.expr_to_term(arg, subst, ps)?;
                sym_eval::int_unop_term(*op, prim.prim(), at)
            }
            ExprKind::Field { base, index } => {
                let con = self.struct_con_of(&base.ty)?;
                let bt = self.expr_to_term(base, subst, ps)?;
                let ft = self.app(AppKey::Field(con, *index), vec![bt]);
                if let Some((min_v, max_v)) =
                    sym_eval::int_prim_of(self.checked, &expr.ty).and_then(sym_eval::int_prim_range)
                {
                    ps.state.assume(Fact::Le(Term::Const(min_v), ft.clone()));
                    ps.state.assume(Fact::Le(ft.clone(), Term::Const(max_v)));
                }
                Some(ft)
            }
            ExprKind::TupleIndex { base, index } => {
                let bt = self.expr_to_term(base, subst, ps)?;
                let tt = self.app(AppKey::TupleIndex(index.index() as u32), vec![bt]);
                if let Some((min_v, max_v)) =
                    sym_eval::int_prim_of(self.checked, &expr.ty).and_then(sym_eval::int_prim_range)
                {
                    ps.state.assume(Fact::Le(Term::Const(min_v), tt.clone()));
                    ps.state.assume(Fact::Le(tt.clone(), Term::Const(max_v)));
                }
                Some(tt)
            }
            ExprKind::Tuple(elems) => {
                let mut targs = Vec::with_capacity(elems.len());
                for e in elems {
                    targs.push(self.expr_to_term(e, subst, ps)?);
                }
                let tup = self.app(AppKey::TupleCtor(targs.len() as u32), targs.clone());
                for (i, (e, et)) in elems.iter().zip(targs).enumerate() {
                    if self.term_in_ty_range(&e.ty, &et, ps) {
                        let proj = self.app(AppKey::TupleIndex(i as u32), vec![tup.clone()]);
                        self.assume_eq_with_propagation(proj, et, ps);
                    }
                }
                Some(tup)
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
                    [] if self.is_set_fn(func.id, "empty") => {
                        let s = self.app(AppKey::SetEmpty, vec![]);
                        ps.set_defs.entry(s.clone()).or_insert(SetDef::Empty);
                        let len = self.app(AppKey::ArrayLen, vec![s.clone()]);
                        ps.state.assume(Fact::Eq(len, Term::Const(0)));
                        return Some(s);
                    }
                    [set_t, item_t] if self.is_set_fn(func.id, "has") => {
                        let res = self.app(AppKey::SetHas, vec![set_t.clone(), item_t.clone()]);
                        let item_ty = args.get(1).map(|a| a.ty).unwrap_or(expr.ty);
                        self.instantiate_set_axioms(set_t, item_t, item_ty, ps, 8);
                        self.trigger_quants_for_typed(item_t, item_ty, ps);
                        return Some(res);
                    }
                    [] if self.is_map_fn(func.id, "empty") => {
                        let m = self.app(AppKey::MapEmpty, vec![]);
                        ps.map_defs.entry(m.clone()).or_insert(MapDef::Empty);
                        let len = self.app(AppKey::ArrayLen, vec![m.clone()]);
                        ps.state.assume(Fact::Eq(len, Term::Const(0)));
                        return Some(m);
                    }
                    [map_t, key_t] if self.is_map_fn(func.id, "get") => {
                        let res = self.app(AppKey::MapGet, vec![map_t.clone(), key_t.clone()]);
                        let key_ty = args.get(1).map(|a| a.ty).unwrap_or(expr.ty);
                        self.instantiate_map_axioms(map_t, key_t, key_ty, ps, 8);
                        self.trigger_quants_for_typed(key_t, key_ty, ps);
                        return Some(res);
                    }
                    [map_t, key_t] if self.is_map_fn(func.id, "has") => {
                        let res = self.app(AppKey::MapHas, vec![map_t.clone(), key_t.clone()]);
                        let key_ty = args.get(1).map(|a| a.ty).unwrap_or(expr.ty);
                        self.instantiate_map_axioms(map_t, key_t, key_ty, ps, 8);
                        self.trigger_quants_for_typed(key_t, key_ty, ps);
                        return Some(res);
                    }
                    [opt_t] if self.is_option_fn(func.id, "isSome") => {
                        return Some(self.app(AppKey::OptionIsSome, vec![opt_t.clone()]));
                    }
                    [opt_t] if self.is_option_fn(func.id, "isNone") => {
                        return Some(self.app(AppKey::OptionIsNone, vec![opt_t.clone()]));
                    }
                    [opt_t, fb_t] if self.is_option_fn(func.id, "withDefault") => {
                        let res = self.app(
                            AppKey::Fn(func.id, func.targs.clone()),
                            vec![opt_t.clone(), fb_t.clone()],
                        );
                        ps.option_defs
                            .entry(res.clone())
                            .or_insert(OptionDef::WithDefault {
                                opt: opt_t.clone(),
                                fallback: fb_t.clone(),
                            });
                        match self.known_option_payload(opt_t, ps) {
                            Some(None) => {
                                self.assume_eq_with_propagation(res.clone(), fb_t.clone(), ps)
                            }
                            Some(Some(v)) => self.assume_eq_with_propagation(res.clone(), v, ps),
                            None => {}
                        }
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
                    .iter()
                    .zip(info.params.iter())
                    .filter(|(_, p)| p.role != ParamRole::Ctx)
                    .map(|(t, _)| t.clone())
                    .collect();
                let res = self.app(AppKey::Fn(func.id, func.targs.clone()), pure_args);
                if let [arr, _ctx, item] = targs.as_slice() {
                    if self.is_array_fn(func.id, "push") {
                        self.record_list_push(arr.clone(), item.clone(), res.clone(), ps);
                    }
                }
                self.pure_calls
                    .insert(res.clone(), (func.id, targs.clone()));
                self.assume_unconditional_ensures(func.id, &targs, &res, ps);
                Some(res)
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
                let val = self.app(
                    AppKey::EnumVariant(*con, variant.index() as u32),
                    targs.clone(),
                );
                self.register_enum_eq(val.clone(), *con, variant.index() as u32, targs.clone(), ps);
                self.assume_enum_ctor(*con, *variant, &val, &targs, ps);
                Some(val)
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
            ExprKind::Float(_)
            | ExprKind::Const(_)
            | ExprKind::FnRef(_)
            | ExprKind::FuncRef(_)
            | ExprKind::CallValue { .. }
            | ExprKind::CallFunc { .. }
            | ExprKind::CallTrait { .. }
            | ExprKind::StructUpdate { .. }
            | ExprKind::Block { .. }
            | ExprKind::If { .. }
            | ExprKind::Match { .. }
            | ExprKind::Lambda { .. }
            | ExprKind::And { .. }
            | ExprKind::Or { .. }
            | ExprKind::Try { .. }
            | ExprKind::Forall(_)
            | ExprKind::Loop { .. }
            | ExprKind::Continue { .. }
            | ExprKind::Closure { .. }
            | ExprKind::Template { .. }
            | ExprKind::CtxLit { .. }
            | ExprKind::CtxGet { .. }
            | ExprKind::CtxCall { .. }
            | ExprKind::Intrinsic { .. }
            | ExprKind::Error => None,
        }
    }

    /// Assume a boolean expression holds (`truth = true`) or is false
    /// (`truth = false`) in `ps`. Returns `true` if fully applied, or `false`
    /// if a `match`/`if` inside the expression was still unresolved and should
    /// be retried once more facts are known.
    fn assume_bool(
        &mut self,
        expr: &Expr,
        truth: bool,
        subst: &HashMap<LocalId, Term>,
        ps: &mut PathState,
    ) -> bool {
        match &expr.kind {
            ExprKind::Bool(b) => {
                if *b != truth {
                    // Contradiction: `0 < 0`
                    ps.state.assume(Fact::Lt(Term::Const(0), Term::Const(0)));
                }
                true
            }
            ExprKind::Block { stmts, tail } if stmts.is_empty() => tail
                .as_deref()
                .is_none_or(|t| self.assume_bool(t, truth, subst, ps)),
            ExprKind::Unary {
                op: typed::UnaryOp::Not,
                arg,
                ..
            } => self.assume_bool(arg, !truth, subst, ps),
            ExprKind::And { lhs, rhs } => {
                if truth {
                    let a = self.assume_bool(lhs, true, subst, ps);
                    let b = self.assume_bool(rhs, true, subst, ps);
                    a & b
                } else {
                    true
                }
            }
            ExprKind::Or { lhs, rhs } => {
                if !truth {
                    let a = self.assume_bool(lhs, false, subst, ps);
                    let b = self.assume_bool(rhs, false, subst, ps);
                    a & b
                } else {
                    true
                }
            }
            ExprKind::Old(inner) => match self.old_subst.clone() {
                Some(os) => self.assume_bool(inner, truth, &os, ps),
                None => true,
            },
            ExprKind::Forall(q) if truth => {
                ps.quants.push(QuantFact {
                    var: q.var,
                    var_ty: q.var_ty,
                    cond: q.cond.clone(),
                    body: q.body.clone(),
                    bindings: subst.clone(),
                    old_subst: self.old_subst.clone(),
                });
                true
            }
            ExprKind::If { cond, then, else_ } => {
                if self.try_fire_if(cond, then, else_, truth, subst, ps) {
                    true
                } else {
                    ps.conds.push(CondFact::If {
                        cond: (**cond).clone(),
                        then: (**then).clone(),
                        else_: (**else_).clone(),
                        truth,
                        bindings: subst.clone(),
                        old_subst: self.old_subst.clone(),
                    });
                    false
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                if truth {
                    if let Some(scrut_t) = self.expr_to_term(scrutinee, subst, ps) {
                        // Fast path: if `scrut_t` provably matches one Option variant
                        // and the arm's payload pattern is irrefutable, assume that arm's body.
                        if let Some(opt_payload) = self.known_option_payload(&scrut_t, ps) {
                            for arm in arms {
                                if arm.guard.is_some() {
                                    break;
                                }
                                match (&arm.pattern.kind, &opt_payload) {
                                    (PatKind::Variant { variant, .. }, None) => {
                                        if *variant == VariantId::NONE {
                                            return self.assume_bool(&arm.body, true, subst, ps);
                                        }
                                    }
                                    (
                                        PatKind::Variant {
                                            variant, fields, ..
                                        },
                                        Some(payload),
                                    ) => {
                                        if *variant == VariantId::SOME {
                                            if !fields
                                                .iter()
                                                .all(|f| is_irrefutable_pat(&f.pattern))
                                            {
                                                break;
                                            }
                                            let mut arm_sub = subst.clone();
                                            for f in fields {
                                                self.assume_pattern(
                                                    &f.pattern,
                                                    payload,
                                                    &mut arm_sub,
                                                    ps,
                                                );
                                            }
                                            return self.assume_bool(&arm.body, true, &arm_sub, ps);
                                        }
                                    }
                                    (PatKind::Wild, _) => {
                                        return self.assume_bool(&arm.body, true, subst, ps);
                                    }
                                    (PatKind::Bind { local, sub: None }, _) => {
                                        let mut arm_sub = subst.clone();
                                        arm_sub.insert(*local, scrut_t.clone());
                                        return self.assume_bool(&arm.body, true, &arm_sub, ps);
                                    }
                                    _ => break,
                                }
                            }
                        }
                    }
                }
                if self.try_fire_match(scrutinee, arms, truth, subst, ps) {
                    true
                } else {
                    ps.conds.push(CondFact::Match {
                        scrutinee: (**scrutinee).clone(),
                        arms: arms.clone(),
                        truth,
                        bindings: subst.clone(),
                        old_subst: self.old_subst.clone(),
                    });
                    false
                }
            }
            ExprKind::Prim { op, prim, args } => {
                let [lhs, rhs] = &**args;
                let (Some(lt), Some(rt)) = (
                    self.expr_to_term(lhs, subst, ps),
                    self.expr_to_term(rhs, subst, ps),
                ) else {
                    return true;
                };
                if let Some(fact) =
                    sym_eval::assume_cmp_fact(&mut ps.state, *op, *prim, lt, rt, truth)
                {
                    if let Fact::Eq(a, b) = fact {
                        self.assume_eq_with_propagation(a, b, ps);
                    }
                    self.trigger_conds(ps);
                }
                true
            }
            ExprKind::CallTrait {
                trait_id: TraitId::EQUAL,
                args,
                ..
            } => {
                if let (Some(lt), Some(rt)) = (
                    args.first().and_then(|e| self.expr_to_term(e, subst, ps)),
                    args.get(1).and_then(|e| self.expr_to_term(e, subst, ps)),
                ) {
                    if args
                        .first()
                        .is_some_and(|e| has_structural_equality(self.checked, e.ty))
                    {
                        if truth {
                            self.assume_eq_with_propagation(lt, rt, ps);
                        } else {
                            ps.state.assume(Fact::Ne(lt, rt));
                        }
                    } else {
                        let eq_term = self.app(AppKey::TraitEqual, vec![lt, rt]);
                        self.assume_bool_val(eq_term, truth, ps);
                    }
                }
                true
            }
            ExprKind::CallFn { func, args } if self.is_set_fn(func.id, "has") => {
                if let Some((st, (kt, k_ty))) = args
                    .first()
                    .and_then(|s_e| self.expr_to_term(s_e, subst, ps))
                    .zip(
                        args.get(1)
                            .and_then(|k_e| self.expr_to_term(k_e, subst, ps).map(|t| (t, k_e.ty))),
                    )
                {
                    self.instantiate_set_axioms(&st, &kt, k_ty, ps, 8);
                    self.assume_set_has(&st, &kt, truth, ps);
                }
                true
            }
            ExprKind::CallFn { func, args } if self.is_empty_fn(func.id) => {
                if let Some(recv) = args.first().and_then(|a0| self.expr_to_term(a0, subst, ps)) {
                    let len = self.app(AppKey::ArrayLen, vec![recv.clone()]);
                    sym_eval::assume_is_empty(&mut ps.state, len, truth);
                    if truth {
                        if self.is_set_fn(func.id, "isEmpty") {
                            ps.set_defs.entry(recv).or_insert(SetDef::Empty);
                        } else if self.is_map_fn(func.id, "isEmpty") {
                            ps.map_defs.entry(recv).or_insert(MapDef::Empty);
                        }
                    }
                    self.trigger_conds(ps);
                }
                true
            }
            ExprKind::CallFn { func, args }
                if self.is_option_fn(func.id, "isSome") || self.is_option_fn(func.id, "isNone") =>
            {
                let is_some = self.is_option_fn(func.id, "isSome");
                if let Some(opt_t) = args.first().and_then(|e| self.expr_to_term(e, subst, ps)) {
                    let key = if is_some {
                        AppKey::OptionIsSome
                    } else {
                        AppKey::OptionIsNone
                    };
                    let t = self.app(key, vec![opt_t.clone()]);
                    self.assume_bool_val(t, truth, ps);
                    if is_some == truth {
                        let none = self.option_none_term();
                        ps.state.assume(Fact::Ne(opt_t.clone(), none));
                        if self.known_option_payload(&opt_t, ps).is_none() {
                            let v = self.fresh_var();
                            self.register_enum_eq(
                                opt_t,
                                TyConId::OPTION,
                                VariantId::SOME.index() as u32,
                                vec![v],
                                ps,
                            );
                        }
                    } else {
                        self.register_enum_eq(
                            opt_t,
                            TyConId::OPTION,
                            VariantId::NONE.index() as u32,
                            vec![],
                            ps,
                        );
                    }
                }
                true
            }
            ExprKind::CallFn { func, args }
                if self.is_result_fn(func.id, "isOk") || self.is_result_fn(func.id, "isErr") =>
            {
                let is_ok = self.is_result_fn(func.id, "isOk");
                let res_opt = args.first().and_then(|e| self.expr_to_term(e, subst, ps));
                for res_t in [res_opt].into_iter().flatten() {
                    let key = if is_ok {
                        AppKey::ResultIsOk
                    } else {
                        AppKey::ResultIsErr
                    };
                    let t = self.app(key, vec![res_t.clone()]);
                    self.assume_bool_val(t, truth, ps);
                    if is_ok == truth {
                        let v = self.fresh_var();
                        self.assume_enum_ctor(
                            TyConId::RESULT,
                            VariantId::OK,
                            &res_t,
                            std::slice::from_ref(&v),
                            ps,
                        );
                        ps.crash.discharge_sync_ok(&res_t, &ps.state);
                    } else {
                        let e = self.fresh_var();
                        self.assume_enum_ctor(
                            TyConId::RESULT,
                            VariantId::ERR,
                            &res_t,
                            std::slice::from_ref(&e),
                            ps,
                        );
                    }
                }
                true
            }
            ExprKind::CallFn { func, args } if self.is_set_fn(func.id, "isSubsetOf") && truth => {
                if self.set_elem_structural(args.first()) {
                    if let (Some(sub), Some(sup)) = (
                        args.first().and_then(|e| self.expr_to_term(e, subst, ps)),
                        args.get(2).and_then(|e| self.expr_to_term(e, subst, ps)),
                    ) {
                        ps.subset_facts.push((sub, sup));
                    }
                }
                true
            }
            ExprKind::CallFn { func, args } if self.is_set_fn(func.id, "equals") && truth => {
                if self.set_elem_structural(args.first()) {
                    if let (Some(s1), Some(s2)) = (
                        args.first().and_then(|e| self.expr_to_term(e, subst, ps)),
                        args.get(2).and_then(|e| self.expr_to_term(e, subst, ps)),
                    ) {
                        ps.set_eq_facts.push((s1, s2));
                    }
                }
                true
            }
            ExprKind::CallFn { func, args } if self.is_map_fn(func.id, "equals") && truth => {
                let kv_structural = match args.first().map(|e| e.ty.kind()) {
                    Some(TyKind::Con(_, targs)) => {
                        targs
                            .first()
                            .is_some_and(|k| has_structural_equality(self.checked, *k))
                            && targs
                                .get(1)
                                .is_some_and(|v| has_structural_equality(self.checked, *v))
                    }
                    _ => false,
                };
                if kv_structural {
                    if let (Some(m1), Some(m2)) = (
                        args.first().and_then(|e| self.expr_to_term(e, subst, ps)),
                        args.get(2).and_then(|e| self.expr_to_term(e, subst, ps)),
                    ) {
                        ps.map_eq_facts.push((m1, m2));
                    }
                }
                true
            }
            ExprKind::CallFn { func, args } => {
                let mut targs = Vec::with_capacity(args.len());
                let mut all_ok = true;
                for a in args {
                    match self.expr_to_term(a, subst, ps) {
                        Some(at) => targs.push(at),
                        None => {
                            all_ok = false;
                            break;
                        }
                    }
                }
                if all_ok {
                    if let Some(t) = self.expr_to_term(expr, subst, ps) {
                        self.assume_bool_val(t, truth, ps);
                    }
                    // Also unfold one step of a pure boolean predicate so its
                    // defining `match`/`if` clauses become available when
                    // branch conditions are decided later.
                    if self.unfold_depth < 1 {
                        if let Some(body) = self.unfoldable_pure_body(func.id) {
                            let fn_info = self.checked.tables.fn_info(func.id);
                            let args_in_range = fn_info
                                .params
                                .iter()
                                .zip(targs.iter())
                                .all(|(p, at)| self.term_in_ty_range(&p.ty, at, ps));
                            if args_in_range
                                && self.prove_callee_requires_terms(func.id, &targs, ps)
                            {
                                let body_params = body.params.clone();
                                let body_expr = body.expr.clone();
                                let mut bsub = HashMap::new();
                                for (p, at) in body_params.iter().zip(targs.iter()) {
                                    bsub.insert(*p, at.clone());
                                }
                                self.unfold_depth = self.unfold_depth.saturating_add(1);
                                self.assume_bool(&body_expr, truth, &bsub, ps);
                                self.unfold_depth = self.unfold_depth.saturating_sub(1);
                            }
                        }
                    }
                    self.trigger_conds(ps);
                }
                true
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
            | ExprKind::Lambda { .. }
            | ExprKind::Try { .. }
            | ExprKind::Forall(_)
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
                if let Some(t) = self.expr_to_term(expr, subst, ps) {
                    self.assume_bool_val(t, truth, ps);
                    self.trigger_conds(ps);
                }
                true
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

    fn try_fire_if(
        &mut self,
        cond: &Expr,
        then: &Expr,
        else_: &Expr,
        truth: bool,
        subst: &HashMap<LocalId, Term>,
        ps: &mut PathState,
    ) -> bool {
        if self.prove_bool_expr(cond, subst, ps) {
            self.assume_bool(then, truth, subst, ps);
            return true;
        }
        if self.prove_negated_bool_expr(cond, subst, ps) {
            self.assume_bool(else_, truth, subst, ps);
            return true;
        }
        false
    }

    fn try_fire_match(
        &mut self,
        scrutinee: &Expr,
        arms: &[typed::Arm],
        truth: bool,
        subst: &HashMap<LocalId, Term>,
        ps: &mut PathState,
    ) -> bool {
        let Some(scrut_t) = self.expr_to_term(scrutinee, subst, ps) else {
            return false;
        };
        let mut matched: Option<(&typed::Arm, HashMap<LocalId, Term>, PathState)> = None;
        for arm in arms {
            let mut arm_ps = ps.clone();
            let mut arm_sub = subst.clone();
            self.assume_pattern_inner(&arm.pattern, &scrut_t, &mut arm_sub, &mut arm_ps, false);
            if let Some(g) = &arm.guard {
                self.assume_bool(g, true, &arm_sub, &mut arm_ps);
            }
            if arm_ps.state.is_unreachable() {
                continue;
            }
            if matched.is_some() {
                return false;
            }
            matched = Some((arm, arm_sub, arm_ps));
        }
        let Some((arm, arm_sub, arm_ps)) = matched else {
            // Every arm is unreachable: contradiction.
            ps.state.assume(Fact::Lt(Term::Const(0), Term::Const(0)));
            return true;
        };
        *ps = arm_ps;
        self.assume_bool(&arm.body, truth, &arm_sub, ps);
        true
    }

    /// Assume a set membership fact `s.has(k) == truth`, propagating set
    /// constructor axioms (`empty`, `insert`, `remove`).
    fn assume_set_has(&mut self, set_t: &Term, key_t: &Term, truth: bool, ps: &mut PathState) {
        let has_t = self.app(AppKey::SetHas, vec![set_t.clone(), key_t.clone()]);
        if truth {
            ps.state.assume(Fact::BoolTrue(has_t.clone()));
        } else {
            ps.state.assume(Fact::BoolFalse(has_t.clone()));
        }
        match self.resolve_set_def(set_t, ps) {
            Some(SetDef::Empty) => {
                ps.state.assume(Fact::BoolFalse(has_t));
            }
            Some(SetDef::Insert {
                base,
                elem,
                structural_eq: true,
            }) if !truth => {
                ps.state.assume(Fact::Ne(key_t.clone(), elem));
                self.assume_set_has(&base, key_t, false, ps);
            }
            Some(SetDef::Remove {
                base,
                elem,
                structural_eq: true,
            }) if truth => {
                ps.state.assume(Fact::Ne(key_t.clone(), elem));
                self.assume_set_has(&base, key_t, true, ps);
            }
            Some(SetDef::Union {
                a,
                b,
                structural_eq: true,
            }) if !truth => {
                self.assume_set_has(&a, key_t, false, ps);
                self.assume_set_has(&b, key_t, false, ps);
            }
            Some(SetDef::Intersect {
                a,
                b,
                structural_eq: true,
            }) if truth => {
                self.assume_set_has(&a, key_t, true, ps);
                self.assume_set_has(&b, key_t, true, ps);
            }
            Some(SetDef::Difference {
                a,
                b,
                structural_eq: true,
            }) if truth => {
                self.assume_set_has(&a, key_t, true, ps);
                self.assume_set_has(&b, key_t, false, ps);
            }
            _ => {}
        }
    }

    /// Assume `assumed == truth` (case-splitting on `Or`, negated `And`, and
    /// `SetInsert.has(k)`) and prove `goal` on every resulting branch.
    fn prove_with_assumed_bool<F>(
        &mut self,
        assumed: &Expr,
        truth: bool,
        subst: &HashMap<LocalId, Term>,
        ps: &PathState,
        goal: &mut F,
    ) -> bool
    where
        F: FnMut(&mut Self, &mut PathState) -> bool,
    {
        match &assumed.kind {
            ExprKind::Old(inner) => match self.old_subst.clone() {
                Some(os) => self.prove_with_assumed_bool(inner, truth, &os, ps, goal),
                None => goal(self, &mut ps.clone()),
            },
            ExprKind::Unary {
                op: typed::UnaryOp::Not,
                arg,
                ..
            } => self.prove_with_assumed_bool(arg, !truth, subst, ps, goal),
            ExprKind::Or { lhs, rhs } if truth => {
                self.prove_with_assumed_bool(lhs, true, subst, ps, goal)
                    && self.prove_with_assumed_bool(rhs, true, subst, ps, goal)
            }
            ExprKind::And { lhs, rhs } if !truth => {
                self.prove_with_assumed_bool(lhs, false, subst, ps, goal)
                    && self.prove_with_assumed_bool(rhs, false, subst, ps, goal)
            }
            ExprKind::CallFn { func, args } if self.is_set_fn(func.id, "has") => {
                let mut branch = ps.clone();
                if let Some((st, kt)) = args
                    .first()
                    .and_then(|s_e| self.expr_to_term(s_e, subst, &mut branch))
                    .zip(
                        args.get(1)
                            .and_then(|k_e| self.expr_to_term(k_e, subst, &mut branch)),
                    )
                {
                    return self.prove_with_assumed_set_has(&st, &kt, truth, &branch, 4, goal);
                }
                self.assume_bool(assumed, truth, subst, &mut branch);
                goal(self, &mut branch)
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
            | ExprKind::And { .. }
            | ExprKind::Or { .. }
            | ExprKind::Try { .. }
            | ExprKind::Forall(_)
            | ExprKind::Loop { .. }
            | ExprKind::Continue { .. }
            | ExprKind::Closure { .. }
            | ExprKind::Prim { .. }
            | ExprKind::Unary { .. }
            | ExprKind::Template { .. }
            | ExprKind::CtxLit { .. }
            | ExprKind::CtxGet { .. }
            | ExprKind::CtxCall { .. }
            | ExprKind::Intrinsic { .. }
            | ExprKind::Error => {
                let mut branch = ps.clone();
                self.assume_bool(assumed, truth, subst, &mut branch);
                goal(self, &mut branch)
            }
        }
    }

    fn prove_with_assumed_set_has<F>(
        &mut self,
        set_t: &Term,
        key_t: &Term,
        truth: bool,
        ps: &PathState,
        depth: usize,
        goal: &mut F,
    ) -> bool
    where
        F: FnMut(&mut Self, &mut PathState) -> bool,
    {
        let mut branch = ps.clone();
        self.assume_set_has(set_t, key_t, truth, &mut branch);
        if branch.state.is_unreachable() {
            return true;
        }
        if depth > 0 {
            match self.resolve_set_def(set_t, &branch) {
                Some(SetDef::Insert {
                    base,
                    elem,
                    structural_eq: true,
                }) if truth => {
                    let mut eq_branch = branch.clone();
                    eq_branch.state.assume(Fact::Eq(key_t.clone(), elem));
                    self.trigger_quants_for(key_t, &mut eq_branch);
                    let ok_eq = goal(self, &mut eq_branch);
                    if !ok_eq {
                        return false;
                    }
                    return self.prove_with_assumed_set_has(
                        &base,
                        key_t,
                        true,
                        &branch,
                        depth.saturating_sub(1),
                        goal,
                    );
                }
                Some(SetDef::Remove {
                    base,
                    elem,
                    structural_eq: true,
                }) if !truth => {
                    let mut eq_branch = branch.clone();
                    eq_branch.state.assume(Fact::Eq(key_t.clone(), elem));
                    self.trigger_quants_for(key_t, &mut eq_branch);
                    let ok_eq = goal(self, &mut eq_branch);
                    if !ok_eq {
                        return false;
                    }
                    return self.prove_with_assumed_set_has(
                        &base,
                        key_t,
                        false,
                        &branch,
                        depth.saturating_sub(1),
                        goal,
                    );
                }
                Some(SetDef::Union {
                    a,
                    b,
                    structural_eq: true,
                }) if truth => {
                    return self.prove_with_assumed_set_has(
                        &a,
                        key_t,
                        true,
                        &branch,
                        depth.saturating_sub(1),
                        goal,
                    ) && self.prove_with_assumed_set_has(
                        &b,
                        key_t,
                        true,
                        &branch,
                        depth.saturating_sub(1),
                        goal,
                    );
                }
                Some(SetDef::Intersect {
                    a,
                    b,
                    structural_eq: true,
                }) if !truth => {
                    return self.prove_with_assumed_set_has(
                        &a,
                        key_t,
                        false,
                        &branch,
                        depth.saturating_sub(1),
                        goal,
                    ) && self.prove_with_assumed_set_has(
                        &b,
                        key_t,
                        false,
                        &branch,
                        depth.saturating_sub(1),
                        goal,
                    );
                }
                Some(SetDef::Difference {
                    a,
                    b,
                    structural_eq: true,
                }) if !truth => {
                    return self.prove_with_assumed_set_has(
                        &a,
                        key_t,
                        false,
                        &branch,
                        depth.saturating_sub(1),
                        goal,
                    ) && self.prove_with_assumed_set_has(
                        &b,
                        key_t,
                        true,
                        &branch,
                        depth.saturating_sub(1),
                        goal,
                    );
                }
                _ => {}
            }
        }
        self.trigger_quants_for(key_t, &mut branch);
        goal(self, &mut branch)
    }

    fn prove_set_has_true(
        &mut self,
        set_t: &Term,
        key_t: &Term,
        ps: &mut PathState,
        depth: usize,
    ) -> bool {
        let has_t = self.app(AppKey::SetHas, vec![set_t.clone(), key_t.clone()]);
        if ps.state.prove(&Fact::BoolTrue(has_t)).is_some() {
            return true;
        }
        let Some(next_d) = depth.checked_sub(1) else {
            return false;
        };
        match self.resolve_set_def(set_t, ps) {
            Some(SetDef::Insert {
                base,
                structural_eq: true,
                ..
            }) => self.prove_set_has_true(&base, key_t, ps, next_d),
            Some(SetDef::Remove {
                base,
                elem,
                structural_eq: true,
            }) => {
                ps.state.prove(&Fact::Ne(key_t.clone(), elem)).is_some()
                    && self.prove_set_has_true(&base, key_t, ps, next_d)
            }
            Some(SetDef::Union {
                a,
                b,
                structural_eq: true,
            }) => {
                self.prove_set_has_true(&a, key_t, ps, next_d)
                    || self.prove_set_has_true(&b, key_t, ps, next_d)
            }
            Some(SetDef::Intersect {
                a,
                b,
                structural_eq: true,
            }) => {
                self.prove_set_has_true(&a, key_t, ps, next_d)
                    && self.prove_set_has_true(&b, key_t, ps, next_d)
            }
            Some(SetDef::Difference {
                a,
                b,
                structural_eq: true,
            }) => {
                self.prove_set_has_true(&a, key_t, ps, next_d)
                    && self.prove_set_has_false(&b, key_t, ps, next_d)
            }
            _ => false,
        }
    }

    fn prove_set_has_false(
        &mut self,
        set_t: &Term,
        key_t: &Term,
        ps: &mut PathState,
        depth: usize,
    ) -> bool {
        let has_t = self.app(AppKey::SetHas, vec![set_t.clone(), key_t.clone()]);
        if ps.state.prove(&Fact::BoolFalse(has_t)).is_some() {
            return true;
        }
        if let Some(next_d) = depth.checked_sub(1) {
            match self.resolve_set_def(set_t, ps) {
                Some(SetDef::Empty) => return true,
                Some(SetDef::Insert {
                    base,
                    elem,
                    structural_eq: true,
                }) => {
                    if ps.state.prove(&Fact::Ne(key_t.clone(), elem)).is_some()
                        && self.prove_set_has_false(&base, key_t, ps, next_d)
                    {
                        return true;
                    }
                }
                Some(SetDef::Remove {
                    base,
                    structural_eq: true,
                    ..
                }) if self.prove_set_has_false(&base, key_t, ps, next_d) => {
                    return true;
                }
                Some(SetDef::Union {
                    a,
                    b,
                    structural_eq: true,
                }) if self.prove_set_has_false(&a, key_t, ps, next_d)
                    && self.prove_set_has_false(&b, key_t, ps, next_d) =>
                {
                    return true;
                }
                Some(SetDef::Intersect {
                    a,
                    b,
                    structural_eq: true,
                }) if self.prove_set_has_false(&a, key_t, ps, next_d)
                    || self.prove_set_has_false(&b, key_t, ps, next_d) =>
                {
                    return true;
                }
                Some(SetDef::Difference {
                    a,
                    b,
                    structural_eq: true,
                }) if self.prove_set_has_false(&a, key_t, ps, next_d)
                    || self.prove_set_has_true(&b, key_t, ps, next_d) =>
                {
                    return true;
                }
                _ => {}
            }
        }
        // Proof by contradiction: if assuming `set_t.has(key_t)` derives a
        // certified contradiction (e.g. via a struct invariant quantifier),
        // then `!set_t.has(key_t)` holds.
        let mut contra = ps.clone();
        self.assume_set_has(set_t, key_t, true, &mut contra);
        self.trigger_quants_for(key_t, &mut contra);
        contra.state.is_unreachable()
    }

    /// Re-check deferred conditional (`match`/`if`) facts after new branch or
    /// pattern facts enter `ps`, bounded to 4 rounds for cascading triggers.
    fn trigger_conds(&mut self, ps: &mut PathState) {
        if self.in_trigger || ps.conds.is_empty() || ps.state.is_unreachable() {
            return;
        }
        self.in_trigger = true;
        for _ in 0..4 {
            let pending = std::mem::take(&mut ps.conds);
            let mut remaining = Vec::new();
            let mut fired_any = false;
            for cf in pending {
                let fired = match &cf {
                    CondFact::If {
                        cond,
                        then,
                        else_,
                        truth,
                        bindings,
                        old_subst,
                    } => {
                        let prev_old = std::mem::replace(&mut self.old_subst, old_subst.clone());
                        let ok = self.try_fire_if(cond, then, else_, *truth, bindings, ps);
                        self.old_subst = prev_old;
                        ok
                    }
                    CondFact::Match {
                        scrutinee,
                        arms,
                        truth,
                        bindings,
                        old_subst,
                    } => {
                        let prev_old = std::mem::replace(&mut self.old_subst, old_subst.clone());
                        let ok = self.try_fire_match(scrutinee, arms, *truth, bindings, ps);
                        self.old_subst = prev_old;
                        ok
                    }
                };
                if fired {
                    fired_any = true;
                } else {
                    remaining.push(cf);
                }
            }
            // Newly pushed `CondFact`s from fired bodies live in `ps.conds`;
            // keep both them and any still-pending facts.
            remaining.extend(std::mem::take(&mut ps.conds));
            ps.conds = remaining;
            if !fired_any || ps.conds.is_empty() {
                break;
            }
        }
        self.in_trigger = false;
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
        for (qi, q) in quants.into_iter().enumerate() {
            let (min_v, max_v) = match sym_eval::int_prim_of(self.checked, &q.var_ty)
                .and_then(sym_eval::int_prim_range)
            {
                Some(bounds) => bounds,
                None => continue,
            };
            let lo_ok = ps
                .state
                .prove(&Fact::Le(Term::Const(min_v), idx.clone()))
                .is_some();
            let hi_ok = ps
                .state
                .prove(&Fact::Le(idx.clone(), Term::Const(max_v)))
                .is_some();
            if !(lo_ok & hi_ok) {
                continue;
            }
            if !ps.instantiated.insert((qi, idx.clone())) {
                continue;
            }
            let mut sub = q.bindings;
            sub.insert(q.var, idx.clone());
            let prev_old = std::mem::replace(&mut self.old_subst, q.old_subst);
            let cond_ok = match &q.cond {
                None => true,
                Some(c) => self.prove_bool_expr_d(c, &sub, ps, 0),
            };
            if cond_ok {
                if !self.assume_bool(&q.body, true, &sub, ps) {
                    ps.instantiated.remove(&(qi, idx.clone()));
                }
            } else {
                ps.instantiated.remove(&(qi, idx.clone()));
            }
            self.old_subst = prev_old;
        }
        self.in_trigger = false;
    }

    /// Instantiate any active `forall (var: T)` facts matching `cand_ty` whose
    /// condition holds for `cand`.
    fn trigger_quants_for_typed(&mut self, cand: &Term, cand_ty: Ty, ps: &mut PathState) {
        if self.in_trigger || ps.quants.is_empty() {
            return;
        }
        self.in_trigger = true;
        let quants = ps.quants.clone();
        for (qi, q) in quants.into_iter().enumerate() {
            if q.var_ty != cand_ty || !self.term_in_ty_range(&q.var_ty, cand, ps) {
                continue;
            }
            if !ps.instantiated.insert((qi, cand.clone())) {
                continue;
            }
            let mut sub = q.bindings;
            sub.insert(q.var, cand.clone());
            let prev_old = std::mem::replace(&mut self.old_subst, q.old_subst);
            let cond_ok = match &q.cond {
                None => true,
                Some(c) => self.prove_bool_expr_d(c, &sub, ps, 0),
            };
            if cond_ok {
                if !self.assume_bool(&q.body, true, &sub, ps) {
                    // Body had an unresolved `match`/`if`; allow retry once resolved.
                    ps.instantiated.remove(&(qi, cand.clone()));
                }
            } else {
                // Allow retry later if condition becomes provable after a case split.
                ps.instantiated.remove(&(qi, cand.clone()));
            }
            self.old_subst = prev_old;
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
        self.last_failure = None;
        let mut scratch = ps.clone();
        self.prove_bool_expr_d(expr, subst, &mut scratch, MAX_SPLIT_DEPTH)
    }

    fn prove_bool_expr_d(
        &mut self,
        expr: &Expr,
        subst: &HashMap<LocalId, Term>,
        ps: &mut PathState,
        split_depth: usize,
    ) -> bool {
        if self.prove_bool_expr_once(expr, subst, ps, split_depth) {
            return true;
        }
        // Saturate collection axioms & quantifiers once, then retry.
        self.saturate_collections(ps);
        if self.prove_bool_expr_once(expr, subst, ps, split_depth) {
            return true;
        }
        // Bounded case-splitting over unresolved collection updates / option unwraps.
        if let Some(next_split) = split_depth.checked_sub(1) {
            if let Some(split) = self.find_next_split(ps) {
                return self.prove_with_split(expr, subst, ps, split, next_split);
            }
        }
        // Record a descriptive failure note for leaf obligations.
        self.record_expr_failure(expr, subst, ps);
        false
    }

    fn prove_with_split(
        &mut self,
        expr: &Expr,
        subst: &HashMap<LocalId, Term>,
        ps: &PathState,
        split: SplitKind,
        next_depth: usize,
    ) -> bool {
        match split {
            SplitKind::EqNe(a, b) => {
                let mut b_eq = ps.clone();
                let a_name = self.display_term(&a);
                let b_name = self.display_term(&b);
                b_eq.split_notes.push(format!("`{a_name} == {b_name}`"));
                self.assume_eq_with_propagation(a.clone(), b.clone(), &mut b_eq);
                self.saturate_collections(&mut b_eq);
                if !self.prove_bool_expr_d(expr, subst, &mut b_eq, next_depth) {
                    return false;
                }
                let mut b_ne = ps.clone();
                b_ne.split_notes.push(format!("`{a_name} != {b_name}`"));
                b_ne.state.assume(Fact::Ne(a, b));
                self.saturate_collections(&mut b_ne);
                self.prove_bool_expr_d(expr, subst, &mut b_ne, next_depth)
            }
            SplitKind::OptionCases { res, opt, fallback } => {
                let opt_name = self.display_term(&opt);
                let mut b_none = ps.clone();
                b_none.split_notes.push(format!("`{opt_name} == .None`"));
                self.register_enum_eq(
                    opt.clone(),
                    TyConId::OPTION,
                    VariantId::NONE.index() as u32,
                    vec![],
                    &mut b_none,
                );
                self.assume_eq_with_propagation(res.clone(), fallback, &mut b_none);
                self.saturate_collections(&mut b_none);
                if !self.prove_bool_expr_d(expr, subst, &mut b_none, next_depth) {
                    return false;
                }
                let mut b_some = ps.clone();
                let payload = self.fresh_var();
                b_some.split_notes.push(format!("`{opt_name} == .Some(_)`"));
                self.register_enum_eq(
                    opt,
                    TyConId::OPTION,
                    VariantId::SOME.index() as u32,
                    vec![payload.clone()],
                    &mut b_some,
                );
                self.assume_eq_with_propagation(res, payload, &mut b_some);
                self.saturate_collections(&mut b_some);
                self.prove_bool_expr_d(expr, subst, &mut b_some, next_depth)
            }
        }
    }

    fn record_expr_failure(
        &mut self,
        expr: &Expr,
        subst: &HashMap<LocalId, Term>,
        ps: &mut PathState,
    ) {
        if self.last_failure.is_some() {
            return;
        }
        match &expr.kind {
            ExprKind::CallFn { func, args } if self.is_set_fn(func.id, "has") => {
                if let (Some(st), Some(xt)) = (
                    args.first().and_then(|e| self.expr_to_term(e, subst, ps)),
                    args.get(1).and_then(|e| self.expr_to_term(e, subst, ps)),
                ) {
                    let msg = format!(
                        "could not establish membership obligation `{}.has({})`",
                        self.display_term(&st),
                        self.display_term(&xt)
                    );
                    self.record_failure(msg, ps);
                }
            }
            ExprKind::CallFn { func, args } if self.is_map_fn(func.id, "has") => {
                if let (Some(mt), Some(kt)) = (
                    args.first().and_then(|e| self.expr_to_term(e, subst, ps)),
                    args.get(1).and_then(|e| self.expr_to_term(e, subst, ps)),
                ) {
                    let msg = format!(
                        "could not establish key membership obligation `{}.has({})`",
                        self.display_term(&mt),
                        self.display_term(&kt)
                    );
                    self.record_failure(msg, ps);
                }
            }
            ExprKind::CallTrait {
                trait_id: TraitId::EQUAL,
                args,
                ..
            } => {
                if let (Some(lt), Some(rt)) = (
                    args.first().and_then(|e| self.expr_to_term(e, subst, ps)),
                    args.get(1).and_then(|e| self.expr_to_term(e, subst, ps)),
                ) {
                    let msg = format!(
                        "could not establish equality obligation `{} == {}`",
                        self.display_term(&lt),
                        self.display_term(&rt)
                    );
                    self.record_failure(msg, ps);
                }
            }
            ExprKind::Prim {
                op: PrimOp::Eq | PrimOp::Ne,
                args,
                ..
            } => {
                let [lhs, rhs] = &**args;
                if let (Some(lt), Some(rt)) = (
                    self.expr_to_term(lhs, subst, ps),
                    self.expr_to_term(rhs, subst, ps),
                ) {
                    let msg = format!(
                        "could not establish obligation `{} == {}`",
                        self.display_term(&lt),
                        self.display_term(&rt)
                    );
                    self.record_failure(msg, ps);
                }
            }
            ExprKind::Bool(false) if !ps.split_notes.is_empty() => {
                self.record_failure("could not rule out mismatching branch".to_string(), ps);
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
            | ExprKind::And { .. }
            | ExprKind::Or { .. }
            | ExprKind::Try { .. }
            | ExprKind::Forall(_)
            | ExprKind::Old(_)
            | ExprKind::Loop { .. }
            | ExprKind::Continue { .. }
            | ExprKind::Closure { .. }
            | ExprKind::Prim { .. }
            | ExprKind::Unary { .. }
            | ExprKind::Template { .. }
            | ExprKind::CtxLit { .. }
            | ExprKind::CtxGet { .. }
            | ExprKind::CtxCall { .. }
            | ExprKind::Intrinsic { .. }
            | ExprKind::Error => {}
        }
    }

    fn prove_bool_expr_once(
        &mut self,
        expr: &Expr,
        subst: &HashMap<LocalId, Term>,
        ps: &mut PathState,
        split_depth: usize,
    ) -> bool {
        if let ExprKind::Prim { op, prim, args } = &expr.kind {
            let [lhs, rhs] = &**args;
            if *prim == Prim::Bool && matches!(op, PrimOp::Eq | PrimOp::Ne) {
                return if *op == PrimOp::Eq {
                    self.prove_with_assumed_bool(lhs, true, subst, ps, &mut |v, p| {
                        v.prove_bool_expr(rhs, subst, p)
                    }) && self.prove_with_assumed_bool(rhs, true, subst, ps, &mut |v, p| {
                        v.prove_bool_expr(lhs, subst, p)
                    })
                } else {
                    self.prove_with_assumed_bool(lhs, true, subst, ps, &mut |v, p| {
                        v.prove_negated_bool_expr(rhs, subst, p)
                    }) && self.prove_with_assumed_bool(lhs, false, subst, ps, &mut |v, p| {
                        v.prove_bool_expr(rhs, subst, p)
                    })
                };
            }
            if let (Some(lt), Some(rt)) = (
                self.expr_to_term(lhs, subst, ps),
                self.expr_to_term(rhs, subst, ps),
            ) {
                if let Some(goal) = cmp_fact(*op, *prim, lt, rt, true) {
                    if ps.state.prove(&goal).is_some() {
                        return true;
                    }
                }
            }
            if ps.state.is_unreachable() {
                return true;
            }
            return false;
        }
        if ps.state.is_unreachable() {
            return true;
        }
        match &expr.kind {
            ExprKind::Bool(true) => true,
            ExprKind::Bool(false) => false,
            ExprKind::Block { stmts, tail } if stmts.is_empty() => tail
                .as_deref()
                .is_some_and(|t| self.prove_bool_expr_d(t, subst, ps, split_depth)),
            ExprKind::And { lhs, rhs } => {
                self.prove_bool_expr_d(lhs, subst, ps, split_depth)
                    && self.prove_bool_expr_d(rhs, subst, ps, split_depth)
            }
            ExprKind::Or { lhs, rhs } => {
                if !self.expr_is_trap_free(lhs, subst, ps) {
                    return false;
                }
                let saved = self.last_failure.clone();
                if self.prove_bool_expr_d(lhs, subst, ps, split_depth)
                    || self.prove_bool_expr_d(rhs, subst, ps, split_depth)
                    || split_depth.checked_sub(1).is_some_and(|next_split| {
                        self.prove_with_assumed_bool(lhs, false, subst, ps, &mut |v, p| {
                            v.prove_bool_expr_d(rhs, subst, p, next_split)
                        })
                    })
                {
                    self.last_failure = saved;
                    true
                } else {
                    false
                }
            }
            ExprKind::Unary {
                op: typed::UnaryOp::Not,
                arg,
                ..
            } => self.prove_negated_bool_expr_d(arg, subst, ps, split_depth),
            ExprKind::Old(inner) => match self.old_subst.clone() {
                Some(os) => self.prove_bool_expr_d(inner, &os, ps, split_depth),
                None => false,
            },
            ExprKind::CallTrait {
                trait_id: TraitId::EQUAL,
                args,
                ..
            } => {
                if let (Some(lt), Some(rt)) = (
                    args.first().and_then(|e| self.expr_to_term(e, subst, ps)),
                    args.get(1).and_then(|e| self.expr_to_term(e, subst, ps)),
                ) {
                    if args
                        .first()
                        .is_some_and(|e| has_structural_equality(self.checked, e.ty))
                    {
                        return ps.state.prove(&Fact::Eq(lt, rt)).is_some();
                    }
                    let eq_term = self.app(AppKey::TraitEqual, vec![lt, rt]);
                    return Self::is_known_true(ps, &eq_term);
                }
                false
            }
            ExprKind::Forall(q) => {
                // Skolemize: introduce a fresh arbitrary variable of ANY type,
                // assume its struct invariants and `cond`, trigger existing
                // `forall` facts of matching type, and prove `body`.
                let fresh = self.fresh_var();
                self.name_local(&fresh, q.var);
                let mut sub = subst.clone();
                sub.insert(q.var, fresh.clone());
                let mut branch = ps.clone();
                if let Some((min_v, max_v)) = sym_eval::int_prim_of(self.checked, &q.var_ty)
                    .and_then(sym_eval::int_prim_range)
                {
                    branch
                        .state
                        .assume(Fact::Le(Term::Const(min_v), fresh.clone()));
                    branch
                        .state
                        .assume(Fact::Le(fresh.clone(), Term::Const(max_v)));
                }
                self.assume_struct_invariants(&q.var_ty, &fresh, &mut branch);
                if let Some(c) = &q.cond {
                    self.prove_with_assumed_bool(c, true, &sub, &branch, &mut |v, p| {
                        v.trigger_quants_for_typed(&fresh, q.var_ty, p);
                        v.prove_bool_expr_d(&q.body, &sub, p, split_depth)
                    })
                } else {
                    self.trigger_quants_for_typed(&fresh, q.var_ty, &mut branch);
                    self.prove_bool_expr_d(&q.body, &sub, &mut branch, split_depth)
                }
            }
            ExprKind::If { cond, then, else_ } => {
                let mut s_then = ps.clone();
                self.assume_bool(cond, true, subst, &mut s_then);
                let ok_then = self.prove_bool_expr_d(then, subst, &mut s_then, split_depth);
                let mut s_else = ps.clone();
                self.assume_bool(cond, false, subst, &mut s_else);
                let ok_else = self.prove_bool_expr_d(else_, subst, &mut s_else, split_depth);
                ok_then && ok_else
            }
            ExprKind::Match { scrutinee, arms } => {
                let Some(scrut_t) = self.expr_to_term(scrutinee, subst, ps) else {
                    return false;
                };
                // Track matched `(Option, Option)` combinations so a catch-all `_` arm
                // only has to prove the remaining unmatched combinations.
                let opt_pair = self.extract_option_pair_terms(scrutinee, &scrut_t);
                let mut covered = [false; 4]; // [NN, NS, SN, SS]
                for arm in arms {
                    if let (Some((t0, t1)), PatKind::Wild) = (&opt_pair, &arm.pattern.kind) {
                        if arm.guard.is_none() {
                            if !self.prove_uncovered_option_pair_cases(
                                t0,
                                t1,
                                covered,
                                &arm.body,
                                subst,
                                ps,
                                split_depth,
                            ) {
                                return false;
                            }
                            continue;
                        }
                    }
                    let mut arm_ps = ps.clone();
                    let mut arm_sub = subst.clone();
                    self.assume_pattern(&arm.pattern, &scrut_t, &mut arm_sub, &mut arm_ps);
                    if let Some(g) = &arm.guard {
                        self.assume_bool(g, true, &arm_sub, &mut arm_ps);
                    }
                    if !self.prove_bool_expr_d(&arm.body, &arm_sub, &mut arm_ps, split_depth) {
                        return false;
                    }
                    if opt_pair.is_some() && arm.guard.is_none() {
                        mark_option_pair_coverage(&arm.pattern, &mut covered);
                    }
                }
                true
            }
            ExprKind::CallFn { func, args } if self.is_set_fn(func.id, "has") => {
                let Some((st, kt)) = args
                    .first()
                    .and_then(|s_e| self.expr_to_term(s_e, subst, ps))
                    .zip(
                        args.get(1)
                            .and_then(|k_e| self.expr_to_term(k_e, subst, ps)),
                    )
                else {
                    return false;
                };
                self.prove_set_has_true(&st, &kt, ps, 4)
            }
            ExprKind::CallFn { func, args } if self.is_empty_fn(func.id) => match args.as_slice() {
                [a0] => self.expr_to_term(a0, subst, ps).is_some_and(|recv| {
                    let len = self.app(AppKey::ArrayLen, vec![recv]);
                    ps.state.prove(&Fact::Eq(len, Term::Const(0))).is_some()
                }),
                _ => false,
            },
            ExprKind::CallFn { func, args } if self.is_option_fn(func.id, "isSome") => args
                .first()
                .and_then(|e| self.expr_to_term(e, subst, ps))
                .is_some_and(|opt_t| {
                    let t = self.app(AppKey::OptionIsSome, vec![opt_t.clone()]);
                    ps.state.prove(&Fact::BoolTrue(t)).is_some()
                        || matches!(self.known_option_payload(&opt_t, ps), Some(Some(_)))
                }),
            ExprKind::CallFn { func, args } if self.is_option_fn(func.id, "isNone") => args
                .first()
                .and_then(|e| self.expr_to_term(e, subst, ps))
                .is_some_and(|opt_t| {
                    let t = self.app(AppKey::OptionIsNone, vec![opt_t.clone()]);
                    ps.state.prove(&Fact::BoolTrue(t)).is_some()
                        || matches!(self.known_option_payload(&opt_t, ps), Some(None))
                }),
            ExprKind::CallFn { func, args } => {
                let Some(t) = self.expr_to_term(expr, subst, ps) else {
                    return false;
                };
                if Self::is_known_true(ps, &t) {
                    return true;
                }
                // Try unfolding pure argument calls (e.g. `applyEdit`, `removeShape`,
                // `applyEditsFrom`) and retrying direct equality/substitution proof.
                if self.unfold_depth < 2 {
                    let arg_terms: Vec<Term> = args
                        .iter()
                        .filter_map(|a| self.expr_to_term(a, subst, ps))
                        .collect();
                    for at in &arg_terms {
                        self.unfold_pure_call(at, ps);
                    }
                    if Self::is_known_true(ps, &t) {
                        return true;
                    }
                    // Try unfolding the predicate itself one step (e.g. `canvasValid`,
                    // `containsShape`).
                    if let Some(body) = self.unfoldable_pure_body(func.id) {
                        if (arg_terms.len() == body.params.len())
                            & self.prove_callee_requires_terms(func.id, &arg_terms, ps)
                        {
                            self.unfolded_fns.insert(func.id);
                            let body_params = body.params.clone();
                            let body_expr = body.expr.clone();
                            let mut bsub = HashMap::new();
                            for (p, at) in body_params.iter().zip(arg_terms.iter()) {
                                bsub.insert(*p, at.clone());
                            }
                            self.unfold_depth = self.unfold_depth.saturating_add(1);
                            let ok = self.prove_bool_expr_d(&body_expr, &bsub, ps, split_depth);
                            self.unfold_depth = self.unfold_depth.saturating_sub(1);
                            return ok;
                        }
                    }
                }
                false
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
            | ExprKind::Lambda { .. }
            | ExprKind::Try { .. }
            | ExprKind::Loop { .. }
            | ExprKind::Continue { .. }
            | ExprKind::Closure { .. }
            | ExprKind::Prim { .. }
            | ExprKind::Unary { .. }
            | ExprKind::Template { .. }
            | ExprKind::CtxLit { .. }
            | ExprKind::CtxGet { .. }
            | ExprKind::CtxCall { .. }
            | ExprKind::Intrinsic { .. }
            | ExprKind::Error => {
                let Some(t) = self.expr_to_term(expr, subst, ps) else {
                    return false;
                };
                Self::is_known_true(ps, &t)
            }
        }
    }

    fn is_known_true(ps: &PathState, t: &Term) -> bool {
        ps.state.prove(&Fact::BoolTrue(t.clone())).is_some()
            || ps
                .state
                .prove(&Fact::Eq(t.clone(), Term::Const(1)))
                .is_some()
    }

    fn extract_option_pair_terms(
        &mut self,
        scrutinee: &Expr,
        scrut_t: &Term,
    ) -> Option<(Term, Term)> {
        let TyKind::Tuple(ts) = scrutinee.ty.kind() else {
            return None;
        };
        let [t0_ty, t1_ty] = ts else {
            return None;
        };
        let is_opt = |ty: &Ty| matches!(ty.kind(), TyKind::Con(c, _) if *c == TyConId::OPTION);
        if !is_opt(t0_ty) || !is_opt(t1_ty) {
            return None;
        }
        let a = self.app(AppKey::TupleIndex(0), vec![scrut_t.clone()]);
        let b = self.app(AppKey::TupleIndex(1), vec![scrut_t.clone()]);
        Some((a, b))
    }

    #[allow(clippy::too_many_arguments)]
    fn prove_uncovered_option_pair_cases(
        &mut self,
        t0: &Term,
        t1: &Term,
        covered: [bool; 4],
        body: &Expr,
        subst: &HashMap<LocalId, Term>,
        ps: &PathState,
        split_depth: usize,
    ) -> bool {
        let none_v = VariantId::NONE.index() as u32;
        let some_v = VariantId::SOME.index() as u32;
        let t0_name = self.display_term(t0);
        let t1_name = self.display_term(t1);
        for (idx, &is_cov) in covered.iter().enumerate() {
            if is_cov {
                continue;
            }
            let mut arm_ps = ps.clone();
            let (s0, s1) = match idx {
                0 => {
                    self.register_enum_eq(t0.clone(), TyConId::OPTION, none_v, vec![], &mut arm_ps);
                    self.register_enum_eq(t1.clone(), TyConId::OPTION, none_v, vec![], &mut arm_ps);
                    (".None", ".None")
                }
                1 => {
                    let v1 = self.fresh_var();
                    self.register_enum_eq(t0.clone(), TyConId::OPTION, none_v, vec![], &mut arm_ps);
                    self.register_enum_eq(
                        t1.clone(),
                        TyConId::OPTION,
                        some_v,
                        vec![v1],
                        &mut arm_ps,
                    );
                    (".None", ".Some(_)")
                }
                2 => {
                    let v0 = self.fresh_var();
                    self.register_enum_eq(
                        t0.clone(),
                        TyConId::OPTION,
                        some_v,
                        vec![v0],
                        &mut arm_ps,
                    );
                    self.register_enum_eq(t1.clone(), TyConId::OPTION, none_v, vec![], &mut arm_ps);
                    (".Some(_)", ".None")
                }
                _ => {
                    let v0 = self.fresh_var();
                    let v1 = self.fresh_var();
                    self.register_enum_eq(
                        t0.clone(),
                        TyConId::OPTION,
                        some_v,
                        vec![v0],
                        &mut arm_ps,
                    );
                    self.register_enum_eq(
                        t1.clone(),
                        TyConId::OPTION,
                        some_v,
                        vec![v1],
                        &mut arm_ps,
                    );
                    (".Some(_)", ".Some(_)")
                }
            };
            arm_ps
                .split_notes
                .push(format!("`{t0_name} == {s0}` vs `{t1_name} == {s1}`"));
            if !self.prove_bool_expr_d(body, subst, &mut arm_ps, split_depth) {
                return false;
            }
        }
        true
    }

    fn prove_negated_bool_expr(
        &mut self,
        expr: &Expr,
        subst: &HashMap<LocalId, Term>,
        ps: &mut PathState,
    ) -> bool {
        let mut scratch = ps.clone();
        self.prove_negated_bool_expr_d(expr, subst, &mut scratch, MAX_SPLIT_DEPTH)
    }

    fn prove_negated_bool_expr_d(
        &mut self,
        expr: &Expr,
        subst: &HashMap<LocalId, Term>,
        ps: &mut PathState,
        split_depth: usize,
    ) -> bool {
        if self.prove_negated_bool_expr_once(expr, subst, ps, split_depth) {
            return true;
        }
        self.saturate_collections(ps);
        if self.prove_negated_bool_expr_once(expr, subst, ps, split_depth) {
            return true;
        }
        if let Some(next_split) = split_depth.checked_sub(1) {
            if let Some(split) = self.find_next_split(ps) {
                let neg_expr = Expr::new(
                    ExprKind::Unary {
                        op: typed::UnaryOp::Not,
                        prim: Scalar::Bool,
                        arg: Box::new(expr.clone()),
                    },
                    expr.ty,
                    expr.span,
                );
                return self.prove_with_split(&neg_expr, subst, ps, split, next_split);
            }
        }
        if let Some(t) = self.expr_to_term(expr, subst, ps) {
            let msg = format!(
                "could not establish negated obligation `!{}`",
                self.display_term(&t)
            );
            self.record_failure(msg, ps);
        }
        false
    }

    fn prove_negated_bool_expr_once(
        &mut self,
        expr: &Expr,
        subst: &HashMap<LocalId, Term>,
        ps: &mut PathState,
        split_depth: usize,
    ) -> bool {
        if ps.state.is_unreachable() {
            return true;
        }
        match &expr.kind {
            ExprKind::Bool(false) => true,
            ExprKind::Bool(true) => false,
            ExprKind::Or { lhs, rhs } => {
                self.prove_negated_bool_expr_d(lhs, subst, ps, split_depth)
                    && self.prove_negated_bool_expr_d(rhs, subst, ps, split_depth)
            }
            ExprKind::And { lhs, rhs } => {
                if !self.expr_is_trap_free(lhs, subst, ps) {
                    return false;
                }
                self.prove_negated_bool_expr_d(lhs, subst, ps, split_depth)
                    || self.prove_negated_bool_expr_d(rhs, subst, ps, split_depth)
                    || split_depth.checked_sub(1).is_some_and(|next_split| {
                        self.prove_with_assumed_bool(lhs, true, subst, ps, &mut |v, p| {
                            v.prove_negated_bool_expr_d(rhs, subst, p, next_split)
                        })
                    })
            }
            ExprKind::Block { stmts, tail } if stmts.is_empty() => tail
                .as_deref()
                .is_some_and(|t| self.prove_negated_bool_expr_d(t, subst, ps, split_depth)),
            ExprKind::Unary {
                op: typed::UnaryOp::Not,
                arg,
                ..
            } => self.prove_bool_expr_d(arg, subst, ps, split_depth),
            ExprKind::Old(inner) => match self.old_subst.clone() {
                Some(os) => self.prove_negated_bool_expr_d(inner, &os, ps, split_depth),
                None => false,
            },
            ExprKind::CallFn { func, args } if self.is_set_fn(func.id, "has") => {
                let Some((st, kt)) = args
                    .first()
                    .and_then(|s_e| self.expr_to_term(s_e, subst, ps))
                    .zip(
                        args.get(1)
                            .and_then(|k_e| self.expr_to_term(k_e, subst, ps)),
                    )
                else {
                    return false;
                };
                self.prove_set_has_false(&st, &kt, ps, 4)
            }
            ExprKind::Prim { op, prim, args } => {
                let [lhs, rhs] = &**args;
                if *prim == Prim::Bool && matches!(op, PrimOp::Eq | PrimOp::Ne) {
                    return if *op == PrimOp::Eq {
                        // `!(lhs == rhs)` <=> `lhs != rhs`
                        self.prove_with_assumed_bool(lhs, true, subst, ps, &mut |v, p| {
                            v.prove_negated_bool_expr(rhs, subst, p)
                        }) && self.prove_with_assumed_bool(lhs, false, subst, ps, &mut |v, p| {
                            v.prove_bool_expr(rhs, subst, p)
                        })
                    } else {
                        // `!(lhs != rhs)` <=> `lhs == rhs`
                        self.prove_with_assumed_bool(lhs, true, subst, ps, &mut |v, p| {
                            v.prove_bool_expr(rhs, subst, p)
                        }) && self.prove_with_assumed_bool(rhs, true, subst, ps, &mut |v, p| {
                            v.prove_bool_expr(lhs, subst, p)
                        })
                    };
                }
                let (Some(lt), Some(rt)) = (
                    self.expr_to_term(lhs, subst, ps),
                    self.expr_to_term(rhs, subst, ps),
                ) else {
                    return false;
                };
                cmp_fact(*op, *prim, lt, rt, false)
                    .is_some_and(|goal| ps.state.prove(&goal).is_some())
            }
            ExprKind::CallTrait {
                trait_id: TraitId::EQUAL,
                args,
                ..
            } => {
                if let (Some(lt), Some(rt)) = (
                    args.first().and_then(|e| self.expr_to_term(e, subst, ps)),
                    args.get(1).and_then(|e| self.expr_to_term(e, subst, ps)),
                ) {
                    if args
                        .first()
                        .is_some_and(|e| has_structural_equality(self.checked, e.ty))
                    {
                        return ps.state.prove(&Fact::Ne(lt, rt)).is_some();
                    }
                    let eq_term = self.app(AppKey::TraitEqual, vec![lt, rt]);
                    return ps.state.prove(&Fact::BoolFalse(eq_term.clone())).is_some()
                        || ps.state.prove(&Fact::Eq(eq_term, Term::Const(0))).is_some();
                }
                false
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
            | ExprKind::Block { .. }
            | ExprKind::If { .. }
            | ExprKind::Match { .. }
            | ExprKind::Lambda { .. }
            | ExprKind::Try { .. }
            | ExprKind::Forall(_)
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
                let Some(t) = self.expr_to_term(expr, subst, ps) else {
                    return false;
                };
                ps.state.prove(&Fact::BoolFalse(t.clone())).is_some()
                    || ps.state.prove(&Fact::Eq(t, Term::Const(0))).is_some()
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
        if !invs.clauses.is_empty() {
            let sname = self.checked.tables.tycon(con).name.clone();
            self.assumptions.insert(format!("struct_invariant:{sname}"));
        }
        let mut sub = HashMap::new();
        sub.insert(invs.self_local, val.clone());
        let clauses: Vec<Expr> = invs.clauses.iter().map(|c| c.expr.clone()).collect();
        for c in &clauses {
            self.assume_bool(c, true, &sub, ps);
        }
    }

    /// Soundly verify that evaluating `expr` under `ps` cannot trap (division/rem
    /// by zero or `MIN / -1`, out-of-bounds `core/list.at`, or unproved callee
    /// `requires`). Used before short-circuiting `lhs || rhs`.
    fn expr_is_trap_free(
        &mut self,
        expr: &Expr,
        subst: &HashMap<LocalId, Term>,
        ps: &mut PathState,
    ) -> bool {
        match &expr.kind {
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
            | ExprKind::Lambda { .. }
            | ExprKind::Closure { .. }
            | ExprKind::Forall(_)
            | ExprKind::Error => true,
            ExprKind::Old(inner) => match self.old_subst.clone() {
                Some(os) => self.expr_is_trap_free(inner, &os, ps),
                None => false,
            },
            ExprKind::Block { stmts, tail } => {
                stmts.is_empty()
                    & tail
                        .as_deref()
                        .is_none_or(|t| self.expr_is_trap_free(t, subst, ps))
            }
            ExprKind::Unary { op, prim, arg } => {
                let sub_ok = self.expr_is_trap_free(arg, subst, ps);
                let is_neg = (*op == typed::UnaryOp::Neg) & prim.prim().is_integer();
                if !(sub_ok & is_neg) {
                    return sub_ok;
                }
                self.expr_to_term(expr, subst, ps)
                    .is_some_and(|t| Self::term_in_int_range(prim.prim(), &t, &ps.state))
            }
            ExprKind::Field { base: arg, .. }
            | ExprKind::TupleIndex { base: arg, .. }
            | ExprKind::CtxGet { base: arg, .. } => self.expr_is_trap_free(arg, subst, ps),
            ExprKind::Prim { op, prim, args } => {
                let [lhs, rhs] = &**args;
                let sub_ok =
                    self.expr_is_trap_free(lhs, subst, ps) & self.expr_is_trap_free(rhs, subst, ps);
                let is_arith =
                    prim.is_integer() & matches!(op, PrimOp::Add | PrimOp::Sub | PrimOp::Mul);
                if sub_ok & is_arith {
                    return self
                        .expr_to_term(expr, subst, ps)
                        .is_some_and(|t| Self::term_in_int_range(*prim, &t, &ps.state));
                }
                let is_div = prim.is_integer() & matches!(op, PrimOp::Div | PrimOp::Rem);
                if !(sub_ok & is_div) {
                    return sub_ok;
                }
                match (
                    self.expr_to_term(lhs, subst, ps),
                    self.expr_to_term(rhs, subst, ps),
                ) {
                    (Some(lt), Some(rt)) => {
                        let non_zero = ps
                            .state
                            .prove(&Fact::Ne(rt.clone(), Term::Const(0)))
                            .is_some();
                        let no_min_neg1 = (!prim.is_signed())
                            | ps.state.prove(&Fact::Ne(rt, Term::Const(-1))).is_some()
                            | ps.state.prove(&Fact::Le(Term::Const(0), lt)).is_some();
                        non_zero & no_min_neg1
                    }
                    _ => false,
                }
            }
            ExprKind::And { lhs, rhs } => {
                let lhs_ok = self.expr_is_trap_free(lhs, subst, ps);
                let mut rhs_ps = ps.clone();
                self.assume_bool(lhs, true, subst, &mut rhs_ps);
                let rhs_ok =
                    rhs_ps.state.is_unreachable() | self.expr_is_trap_free(rhs, subst, &mut rhs_ps);
                lhs_ok & rhs_ok
            }
            ExprKind::Or { lhs, rhs } => {
                let lhs_ok = self.expr_is_trap_free(lhs, subst, ps);
                let mut rhs_ps = ps.clone();
                self.assume_bool(lhs, false, subst, &mut rhs_ps);
                let rhs_ok =
                    rhs_ps.state.is_unreachable() | self.expr_is_trap_free(rhs, subst, &mut rhs_ps);
                lhs_ok & rhs_ok
            }
            ExprKind::If { cond, then, else_ } => {
                let c_ok = self.expr_is_trap_free(cond, subst, ps);
                let mut t_ps = ps.clone();
                self.assume_bool(cond, true, subst, &mut t_ps);
                let t_ok =
                    t_ps.state.is_unreachable() | self.expr_is_trap_free(then, subst, &mut t_ps);
                let mut e_ps = ps.clone();
                self.assume_bool(cond, false, subst, &mut e_ps);
                let e_ok =
                    e_ps.state.is_unreachable() | self.expr_is_trap_free(else_, subst, &mut e_ps);
                c_ok & t_ok & e_ok
            }
            ExprKind::CallFn { func, args } => {
                let args_ok = args
                    .iter()
                    .fold(true, |acc, a| acc & self.expr_is_trap_free(a, subst, ps));
                if !args_ok {
                    return false;
                }
                if self.is_array_fn(func.id, "at") {
                    return match (
                        args.first().and_then(|a| self.expr_to_term(a, subst, ps)),
                        args.get(1).and_then(|a| self.expr_to_term(a, subst, ps)),
                    ) {
                        (Some(arr), Some(idx)) => {
                            let len = self.app(AppKey::ArrayLen, vec![arr]);
                            sym_eval::prove_list_at_bounds(&mut ps.state, len, &idx)
                        }
                        _ => false,
                    };
                }
                if self.is_trap_free_builtin(func.id) {
                    return true;
                }
                let Some(body) = (self.unfold_depth < 2)
                    .then(|| self.unfoldable_pure_body(func.id))
                    .flatten()
                else {
                    return false;
                };
                let body_params = body.params.clone();
                let body_expr = body.expr.clone();
                let arg_terms: Vec<Term> = args
                    .iter()
                    .filter_map(|a| self.expr_to_term(a, subst, ps))
                    .collect();
                if (arg_terms.len() != body_params.len())
                    | !self.prove_callee_requires_terms(func.id, &arg_terms, ps)
                {
                    return false;
                }
                let mut bsub = HashMap::new();
                for (p, at) in body_params.iter().zip(arg_terms.iter()) {
                    bsub.insert(*p, at.clone());
                }
                self.unfold_depth = self.unfold_depth.saturating_add(1);
                let ok = self.expr_is_trap_free(&body_expr, &bsub, ps);
                self.unfold_depth = self.unfold_depth.saturating_sub(1);
                ok
            }
            ExprKind::StructLit { fields: args, .. }
            | ExprKind::EnumLit { args, .. }
            | ExprKind::Tuple(args)
            | ExprKind::Array { elems: args, .. } => args
                .iter()
                .fold(true, |acc, a| acc & self.expr_is_trap_free(a, subst, ps)),
            ExprKind::StructUpdate { base, updates, .. } => {
                let base_ok = self.expr_is_trap_free(base, subst, ps);
                updates.iter().fold(base_ok, |acc, (_, e)| {
                    acc & self.expr_is_trap_free(e, subst, ps)
                })
            }
            ExprKind::Index { base, index, .. } => {
                self.expr_is_trap_free(base, subst, ps) & self.expr_is_trap_free(index, subst, ps)
            }
            ExprKind::Match { scrutinee, arms } => {
                let s_ok = self.expr_is_trap_free(scrutinee, subst, ps);
                arms.iter().fold(s_ok, |acc, arm| {
                    let g_ok = arm
                        .guard
                        .as_ref()
                        .is_none_or(|g| self.expr_is_trap_free(g, subst, ps));
                    acc & g_ok & self.expr_is_trap_free(&arm.body, subst, ps)
                })
            }
            ExprKind::Template { parts } => parts.iter().fold(true, |acc, p| {
                acc & match p {
                    typed::TemplatePart::Text(_) => true,
                    typed::TemplatePart::Hole(h) => self.expr_is_trap_free(h, subst, ps),
                    typed::TemplatePart::Shown { .. } => false,
                }
            }),
            ExprKind::CtxLit { bindings, .. } => bindings.iter().fold(true, |acc, (_, e)| {
                acc & self.expr_is_trap_free(e, subst, ps)
            }),
            ExprKind::CallTrait {
                trait_id,
                recv,
                args,
                ..
            } => {
                let is_eq = *trait_id == TraitId::EQUAL;
                let recv_structural = has_structural_equality(self.checked, *recv);
                let args_ok = match is_eq & recv_structural {
                    true => args
                        .iter()
                        .fold(true, |acc, a| acc & self.expr_is_trap_free(a, subst, ps)),
                    false => false,
                };
                buri_kernel::verify_core::call_trait_is_trap_free(is_eq, recv_structural, args_ok)
            }
            ExprKind::CallValue { .. }
            | ExprKind::Intrinsic { .. }
            | ExprKind::CallFunc { .. }
            | ExprKind::Try { .. }
            | ExprKind::Loop { .. }
            | ExprKind::Continue { .. }
            | ExprKind::CtxCall { .. } => false,
        }
    }

    fn assume_pattern(
        &mut self,
        pat: &typed::Pattern,
        val: &Term,
        subst: &mut HashMap<LocalId, Term>,
        ps: &mut PathState,
    ) {
        self.assume_pattern_inner(pat, val, subst, ps, true);
    }

    fn assume_pattern_inner(
        &mut self,
        pat: &typed::Pattern,
        val: &Term,
        subst: &mut HashMap<LocalId, Term>,
        ps: &mut PathState,
        trigger: bool,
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
                    Term::Add(..)
                    | Term::Sub(..)
                    | Term::Mul(..)
                    | Term::TDiv(..)
                    | Term::App(..) => {
                        let v = self.fresh_var();
                        subst.insert(*local, v.clone());
                        self.assume_eq_with_propagation(v.clone(), val.clone(), ps);
                        v
                    }
                };
                self.name_local(&lt, *local);
                self.assume_struct_invariants(&pat.ty, &lt, ps);
                if let Some(inner) = sub {
                    self.assume_pattern_inner(inner, &lt, subst, ps, false);
                }
            }
            PatKind::Int(m, neg) => {
                sym_eval::assume_int_lit_eq(&mut ps.state, val, m.get(), *neg);
            }
            PatKind::Bool(b) => {
                ps.state
                    .assume(Fact::Eq(val.clone(), Term::Const(i128::from(*b))));
            }
            PatKind::Struct { con, fields } => {
                for f in fields {
                    let ft = self.app(AppKey::Field(*con, f.index), vec![val.clone()]);
                    self.assume_pattern_inner(&f.pattern, &ft, subst, ps, false);
                }
            }
            PatKind::Variant {
                con,
                variant,
                fields,
            } => {
                let v_idx = variant.index() as u32;
                let declared_len = self
                    .checked
                    .tables
                    .tycon(*con)
                    .variant(*variant)
                    .fields
                    .len();
                let payload_terms: Vec<Term> = (0..declared_len)
                    .map(|slot_i| {
                        ps.enum_payloads
                            .get(&(val.clone(), v_idx, slot_i as u32))
                            .cloned()
                            .unwrap_or_else(|| self.fresh_var())
                    })
                    .collect();
                for f in fields {
                    for ft in payload_terms.iter().skip(f.index.index()).take(1) {
                        self.assume_pattern_inner(&f.pattern, ft, subst, ps, false);
                    }
                }
                self.register_enum_eq(val.clone(), *con, v_idx, payload_terms.clone(), ps);
                self.assume_enum_ctor(*con, *variant, val, &payload_terms, ps);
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
                // Matching `Result::Ok(_)` establishes that any conditional sync
                // tied to `val` succeeded on this branch.
                if *con == TyConId::RESULT && *variant == VariantId::OK {
                    ps.crash.discharge_sync_ok(val, &ps.state);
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
                    self.assume_pattern_inner(ep, &elem_t, subst, ps, false);
                }
            }
            PatKind::Tuple(elems) => {
                for (i, ep) in elems.iter().enumerate() {
                    let elem_t = self.app(AppKey::TupleIndex(i as u32), vec![val.clone()]);
                    self.assume_pattern_inner(ep, &elem_t, subst, ps, false);
                }
            }
            PatKind::Float(_)
            | PatKind::Number { .. }
            | PatKind::Str(_)
            | PatKind::Char(_)
            | PatKind::Unit
            | PatKind::Or(_)
            | PatKind::Error => {}
        }
        if trigger {
            self.trigger_conds(ps);
        }
    }

    fn fail(&mut self, span: Span, obligation: String, state: &State, hint_term: Option<&Term>) {
        self.fail_with_ce(span, obligation, state, hint_term, None);
    }

    fn fail_with_ce(
        &mut self,
        span: Span,
        obligation: String,
        state: &State,
        hint_term: Option<&Term>,
        counterexample: Option<String>,
    ) {
        let mut d = Diagnostic::templated("verification-failed", span);
        d.bind("obligation", obligation);
        if let Some(note) = self.last_failure.take() {
            d.notes.push(note);
        }
        if let Some(t) = hint_term {
            if let Some(desc) = state.describe_term(t) {
                d.notes.push(format!("known bounds at this site: {desc}"));
            }
        }
        self.diags.push(d);
        self.diag_counterexamples.push(counterexample);
    }

    /// Lower `expr == truth` into a small DNF list of conjunctions of `Fact`s
    /// for sound counterexample validation. Returns an empty list if `expr`
    /// cannot be represented faithfully as atomic arithmetic/boolean facts.
    fn bool_expr_dnf(
        &mut self,
        expr: &Expr,
        truth: bool,
        subst: &HashMap<LocalId, Term>,
        ps: &mut PathState,
        depth: u8,
    ) -> Vec<Vec<Fact>> {
        let Some(next_depth) = depth.checked_sub(1) else {
            return Vec::new();
        };
        match &expr.kind {
            ExprKind::Bool(b) => {
                if *b == truth {
                    vec![vec![Fact::Eq(Term::Const(0), Term::Const(0))]]
                } else {
                    Vec::new()
                }
            }
            ExprKind::Unary {
                op: typed::UnaryOp::Not,
                arg,
                ..
            } => self.bool_expr_dnf(arg, !truth, subst, ps, next_depth),
            ExprKind::And { lhs, rhs } => {
                if truth {
                    let lb = self.bool_expr_dnf(lhs, true, subst, ps, next_depth);
                    let rb = self.bool_expr_dnf(rhs, true, subst, ps, next_depth);
                    combine_dnf(&lb, &rb)
                } else {
                    let mut out = self.bool_expr_dnf(lhs, false, subst, ps, next_depth);
                    out.extend(self.bool_expr_dnf(rhs, false, subst, ps, next_depth));
                    out.truncate(8);
                    out
                }
            }
            ExprKind::Or { lhs, rhs } => {
                if truth {
                    let mut out = self.bool_expr_dnf(lhs, true, subst, ps, next_depth);
                    out.extend(self.bool_expr_dnf(rhs, true, subst, ps, next_depth));
                    out.truncate(8);
                    out
                } else {
                    let lb = self.bool_expr_dnf(lhs, false, subst, ps, next_depth);
                    let rb = self.bool_expr_dnf(rhs, false, subst, ps, next_depth);
                    combine_dnf(&lb, &rb)
                }
            }
            ExprKind::Prim { op, prim, args } => {
                let [lhs, rhs] = &**args;
                let (Some(lt), Some(rt)) = (
                    self.expr_to_term(lhs, subst, ps),
                    self.expr_to_term(rhs, subst, ps),
                ) else {
                    return Vec::new();
                };
                cmp_fact(*op, *prim, lt, rt, truth)
                    .map(|f| vec![vec![f]])
                    .unwrap_or_default()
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
                let Some(t) = self.expr_to_term(expr, subst, ps) else {
                    return Vec::new();
                };
                let f = if truth {
                    Fact::BoolTrue(t)
                } else {
                    Fact::BoolFalse(t)
                };
                vec![vec![f]]
            }
        }
    }

    /// Find a validated symbolic counterexample for a rejected boolean goal
    /// `expr` under the exact failing branch state `ps`.
    fn find_ce_for_bool_expr(
        &mut self,
        expr: &Expr,
        subst: &HashMap<LocalId, Term>,
        ps: &PathState,
    ) -> Option<String> {
        let mut scratch_ps = ps.clone();
        let neg_branches = self.bool_expr_dnf(expr, false, subst, &mut scratch_ps, 8);
        crate::smt::find_counterexample(&ps.state.env, &neg_branches, &self.term_names)
            .map(|m| format!("symbolic: {m}"))
    }

    /// Find a validated symbolic counterexample for a rejected atomic `Fact`
    /// under the exact failing branch state `ps`.
    fn find_ce_for_fact(&self, goal: &Fact, ps: &PathState) -> Option<String> {
        let neg = match goal {
            Fact::Eq(a, b) => Fact::Ne(a.clone(), b.clone()),
            Fact::Ne(a, b) => Fact::Eq(a.clone(), b.clone()),
            Fact::Le(a, b) => Fact::Lt(b.clone(), a.clone()),
            Fact::Lt(a, b) => Fact::Le(b.clone(), a.clone()),
            Fact::BoolTrue(t) => Fact::BoolFalse(t.clone()),
            Fact::BoolFalse(t) => Fact::BoolTrue(t.clone()),
        };
        crate::smt::find_counterexample(&ps.state.env, &[vec![neg]], &self.term_names)
            .map(|m| format!("symbolic: {m}"))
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
            ExprKind::Int(m, neg) => sym_eval::int_lit_term(m.get(), *neg, || self.fresh_var()),
            ExprKind::Bool(b) => Term::Const(i128::from(*b)),
            ExprKind::Str(s) => self.intern_str_lit(s.as_str(), ps),
            ExprKind::Char(c) => self.app(AppKey::CharLit(*c), vec![]),
            ExprKind::Unit => self.app(AppKey::UnitLit, vec![]),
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
                let cond_t = self.verify_expr(cond, subst, ps);
                let res = self.fresh_var();

                let mut s_then = ps.clone();
                let mut sub_then = subst.clone();
                self.assume_bool(cond, true, &sub_then, &mut s_then);
                self.assume_cond_term(&cond_t, true, &mut s_then);
                let t_then = self.verify_expr(then, &mut sub_then, &mut s_then);

                let mut s_else = ps.clone();
                let mut sub_else = subst.clone();
                self.assume_bool(cond, false, &sub_else, &mut s_else);
                self.assume_cond_term(&cond_t, false, &mut s_else);
                let t_else = self.verify_expr(else_, &mut sub_else, &mut s_else);

                // Join interval bounds of `t_then` and `t_else` onto `res` (keeps
                // sequential `if` chains linear rather than 2^k), and soundly
                // join filesystem crash state across reachable branches.
                match (s_then.state.is_unreachable(), s_else.state.is_unreachable()) {
                    (true, false) => {
                        ps.state.assume(Fact::Eq(res.clone(), t_else));
                        ps.crash = s_else.crash;
                    }
                    (false, true) => {
                        ps.state.assume(Fact::Eq(res.clone(), t_then));
                        ps.crash = s_then.crash;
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
                        ps.crash = s_then.crash.join(&s_else.crash);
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
                let mut joined_crash: Option<CrashState> = None;

                for arm in arms {
                    let mut arm_ps = ps.clone();
                    let mut arm_sub = subst.clone();
                    self.assume_pattern(&arm.pattern, &scrut_t, &mut arm_sub, &mut arm_ps);
                    if let Some(g) = &arm.guard {
                        for () in (!arm_ps.state.is_unreachable()).then_some(()).into_iter() {
                            let g_t = self.verify_expr(g, &mut arm_sub, &mut arm_ps);
                            // Guard side effects happen before the guard result is tested,
                            // so subsequent arms inherit any dirty writes performed in `g`.
                            ps.crash = ps.crash.join(&arm_ps.crash);
                            self.assume_bool(g, true, &arm_sub, &mut arm_ps);
                            self.assume_cond_term(&g_t, true, &mut arm_ps);
                        }
                    }
                    if arm_ps.state.is_unreachable() {
                        continue;
                    }
                    let t_arm = self.verify_expr(&arm.body, &mut arm_sub, &mut arm_ps);
                    joined_crash = Some(match joined_crash {
                        None => arm_ps.crash,
                        Some(acc) => acc.join(&arm_ps.crash),
                    });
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
                let prev = std::mem::take(&mut ps.crash);
                ps.crash = joined_crash.unwrap_or(prev);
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
                sym_eval::int_unop_term(*op, prim.prim(), at).unwrap_or_else(|| self.fresh_var())
            }
            ExprKind::And { lhs, rhs } => {
                let lhs_t = self.verify_expr(lhs, subst, ps);
                let mut s_short = ps.clone();
                self.assume_bool(lhs, false, subst, &mut s_short);
                self.assume_cond_term(&lhs_t, false, &mut s_short);
                let short_reachable = !s_short.state.is_unreachable();

                let mut s_rhs = ps.clone();
                let mut sub_rhs = subst.clone();
                self.assume_bool(lhs, true, &sub_rhs, &mut s_rhs);
                self.assume_cond_term(&lhs_t, true, &mut s_rhs);
                let rhs_reachable = !s_rhs.state.is_unreachable();
                if rhs_reachable {
                    let _ = self.verify_expr(rhs, &mut sub_rhs, &mut s_rhs);
                }
                ps.crash = match (short_reachable, rhs_reachable) {
                    (true, true) => s_short.crash.join(&s_rhs.crash),
                    (false, true) => s_rhs.crash,
                    (true, false) => s_short.crash,
                    (false, false) => ps.crash.clone(),
                };
                self.fresh_var()
            }
            ExprKind::Or { lhs, rhs } => {
                let lhs_t = self.verify_expr(lhs, subst, ps);
                let mut s_short = ps.clone();
                self.assume_bool(lhs, true, subst, &mut s_short);
                self.assume_cond_term(&lhs_t, true, &mut s_short);
                let short_reachable = !s_short.state.is_unreachable();

                let mut s_rhs = ps.clone();
                let mut sub_rhs = subst.clone();
                self.assume_bool(lhs, false, &sub_rhs, &mut s_rhs);
                self.assume_cond_term(&lhs_t, false, &mut s_rhs);
                let rhs_reachable = !s_rhs.state.is_unreachable();
                if rhs_reachable {
                    let _ = self.verify_expr(rhs, &mut sub_rhs, &mut s_rhs);
                }
                ps.crash = match (short_reachable, rhs_reachable) {
                    (true, true) => s_short.crash.join(&s_rhs.crash),
                    (false, true) => s_rhs.crash,
                    (true, false) => s_short.crash,
                    (false, false) => ps.crash.clone(),
                };
                self.fresh_var()
            }
            ExprKind::StructLit { con, fields, .. } => {
                let decl_fields = self.checked.tables.tycon(*con).fields().clone();
                let mut fterms = Vec::with_capacity(fields.len());
                for f in fields {
                    fterms.push(self.verify_expr(f, subst, ps));
                }
                let val = self.app(AppKey::StructCtor(*con), fterms.clone());
                for (i, (f, ft)) in fields.iter().zip(fterms.iter()).enumerate() {
                    let fid = FieldId::declared(i);
                    // Ghost field initializers are erased at runtime and never trap on
                    // integer overflow; guard their field equality on `term_in_ty_range`
                    // so overflowing ghost arithmetic cannot contradict `Field` bounds.
                    if !decl_fields.get(fid).ghost || self.term_in_ty_range(&f.ty, ft, ps) {
                        let proj = self.app(AppKey::Field(*con, fid), vec![val.clone()]);
                        self.assume_eq_propagating(&proj, ft, ps);
                    }
                }
                self.check_struct_invariants(*con, &val, expr.span, ps);
                val
            }
            ExprKind::StructUpdate { con, base, updates } => {
                let base_t = self.verify_expr(base, subst, ps);
                let decl_fields = self.checked.tables.tycon(*con).fields().clone();
                let mut updated: HashMap<FieldId, (Ty, Term)> = HashMap::new();
                for (fid, val_e) in updates {
                    let vt = self.verify_expr(val_e, subst, ps);
                    updated.insert(*fid, (val_e.ty, vt));
                }
                let val = self.fresh_var();
                let field_count = decl_fields.len();
                for i in 0..field_count {
                    let fid = FieldId::declared(i);
                    let new_proj = self.app(AppKey::Field(*con, fid), vec![val.clone()]);
                    match updated.get(&fid) {
                        Some((fty, vt)) => {
                            if !decl_fields.get(fid).ghost || self.term_in_ty_range(fty, vt, ps) {
                                ps.state.assume(Fact::Eq(new_proj, vt.clone()));
                            }
                        }
                        None => {
                            let rhs = self.app(AppKey::Field(*con, fid), vec![base_t.clone()]);
                            ps.state.assume(Fact::Eq(new_proj, rhs));
                        }
                    }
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
                            let cname = self.checked.tables.fn_info(callee).name.clone();
                            let ce = self.find_ce_for_bool_expr(&req.expr, &csub, ps);
                            self.fail_with_ce(
                                expr.span,
                                format!("precondition of `{cname}`"),
                                &ps.state,
                                arg_terms.get(1).or_else(|| arg_terms.first()),
                                ce,
                            );
                        }
                    }
                }

                // 2. If calling `core/list.at`, mark unchecked load when bounds are proved.
                if let [arr, idx] = arg_terms.as_slice() {
                    if self.is_array_fn(callee, "at") {
                        let len = self.app(AppKey::ArrayLen, vec![arr.clone()]);
                        if sym_eval::prove_list_at_bounds(&mut ps.state, len, idx) {
                            self.out.unchecked_at.insert(expr.span);
                        } else {
                            self.unsafe_at.insert(expr.span);
                        }
                        let res = self.app(AppKey::ArrayAt, vec![arr.clone(), idx.clone()]);
                        self.trigger_quants_for(idx, ps);
                        self.assume_struct_invariants(&expr.ty, &res, ps);
                        return res;
                    }
                }

                // 3. Recursive or mutually-recursive call termination check.
                if Some(callee) == self.fid {
                    self.check_recursive_call(callee, &arg_terms, expr.span, ps);
                } else if let Some(caller) = self
                    .fid
                    .filter(|&caller| self.cycles.same_cycle(caller, callee))
                {
                    self.check_mutual_recursive_call(caller, callee, &arg_terms, expr.span, ps);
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
                } else if self.is_array_fn(callee, "map")
                    || self.is_array_fn(callee, "sort")
                    || self.is_array_fn(callee, "reverse")
                {
                    self.fresh_var()
                } else if self.is_set_fn(callee, "empty") {
                    let s = self.app(AppKey::SetEmpty, vec![]);
                    ps.set_defs.entry(s.clone()).or_insert(SetDef::Empty);
                    let len = self.app(AppKey::ArrayLen, vec![s.clone()]);
                    ps.state.assume(Fact::Eq(len, Term::Const(0)));
                    s
                } else if self.is_set_fn(callee, "has") {
                    match arg_terms.as_slice() {
                        [set_t, item_t] => {
                            let has_t =
                                self.app(AppKey::SetHas, vec![set_t.clone(), item_t.clone()]);
                            let item_ty = args.get(1).map(|a| a.ty).unwrap_or(expr.ty);
                            self.instantiate_set_axioms(set_t, item_t, item_ty, ps, 8);
                            self.trigger_quants_for_typed(item_t, item_ty, ps);
                            has_t
                        }
                        _ => self.fresh_var(),
                    }
                } else if self.is_set_fn(callee, "insert") {
                    match arg_terms.as_slice() {
                        [set_t, _ctx, item_t] => {
                            let structural_eq = args
                                .get(2)
                                .is_some_and(|a| has_structural_equality(self.checked, a.ty));
                            let res = self.app(
                                AppKey::Fn(callee, func.targs.clone()),
                                vec![set_t.clone(), item_t.clone()],
                            );
                            ps.set_defs.insert(
                                res.clone(),
                                SetDef::Insert {
                                    base: set_t.clone(),
                                    elem: item_t.clone(),
                                    structural_eq,
                                },
                            );
                            if structural_eq {
                                let has_t =
                                    self.app(AppKey::SetHas, vec![res.clone(), item_t.clone()]);
                                self.assume_bool_val(has_t, true, ps);
                            }
                            res
                        }
                        _ => self.fresh_var(),
                    }
                } else if self.is_set_fn(callee, "remove") {
                    match arg_terms.as_slice() {
                        [set_t, _ctx, item_t] => {
                            let structural_eq = args
                                .get(2)
                                .is_some_and(|a| has_structural_equality(self.checked, a.ty));
                            let res = self.app(
                                AppKey::Fn(callee, func.targs.clone()),
                                vec![set_t.clone(), item_t.clone()],
                            );
                            ps.set_defs.insert(
                                res.clone(),
                                SetDef::Remove {
                                    base: set_t.clone(),
                                    elem: item_t.clone(),
                                    structural_eq,
                                },
                            );
                            if structural_eq {
                                let has_t =
                                    self.app(AppKey::SetHas, vec![res.clone(), item_t.clone()]);
                                self.assume_bool_val(has_t, false, ps);
                            }
                            res
                        }
                        _ => self.fresh_var(),
                    }
                } else if self.is_set_fn(callee, "union") {
                    match arg_terms.as_slice() {
                        [a_t, _ctx, b_t] => {
                            let structural_eq = self.set_elem_structural(args.first());
                            let res = self.app(
                                AppKey::Fn(callee, func.targs.clone()),
                                vec![a_t.clone(), b_t.clone()],
                            );
                            ps.set_defs.insert(
                                res.clone(),
                                SetDef::Union {
                                    a: a_t.clone(),
                                    b: b_t.clone(),
                                    structural_eq,
                                },
                            );
                            res
                        }
                        _ => self.fresh_var(),
                    }
                } else if self.is_set_fn(callee, "intersect") {
                    match arg_terms.as_slice() {
                        [a_t, _ctx, b_t] => {
                            let structural_eq = self.set_elem_structural(args.first());
                            let res = self.app(
                                AppKey::Fn(callee, func.targs.clone()),
                                vec![a_t.clone(), b_t.clone()],
                            );
                            ps.set_defs.insert(
                                res.clone(),
                                SetDef::Intersect {
                                    a: a_t.clone(),
                                    b: b_t.clone(),
                                    structural_eq,
                                },
                            );
                            res
                        }
                        _ => self.fresh_var(),
                    }
                } else if self.is_set_fn(callee, "difference") {
                    match arg_terms.as_slice() {
                        [a_t, _ctx, b_t] => {
                            let structural_eq = self.set_elem_structural(args.first());
                            let res = self.app(
                                AppKey::Fn(callee, func.targs.clone()),
                                vec![a_t.clone(), b_t.clone()],
                            );
                            ps.set_defs.insert(
                                res.clone(),
                                SetDef::Difference {
                                    a: a_t.clone(),
                                    b: b_t.clone(),
                                    structural_eq,
                                },
                            );
                            res
                        }
                        _ => self.fresh_var(),
                    }
                } else if self.is_map_fn(callee, "empty") {
                    let m = self.app(AppKey::MapEmpty, vec![]);
                    ps.map_defs.entry(m.clone()).or_insert(MapDef::Empty);
                    let len = self.app(AppKey::ArrayLen, vec![m.clone()]);
                    ps.state.assume(Fact::Eq(len, Term::Const(0)));
                    m
                } else if self.is_map_fn(callee, "get") {
                    match arg_terms.as_slice() {
                        [map_t, key_t] => {
                            let get_t =
                                self.app(AppKey::MapGet, vec![map_t.clone(), key_t.clone()]);
                            let key_ty = args.get(1).map(|a| a.ty).unwrap_or(expr.ty);
                            self.instantiate_map_axioms(map_t, key_t, key_ty, ps, 8);
                            self.trigger_quants_for_typed(key_t, key_ty, ps);
                            get_t
                        }
                        _ => self.fresh_var(),
                    }
                } else if self.is_map_fn(callee, "has") {
                    match arg_terms.as_slice() {
                        [map_t, key_t] => {
                            let has_t =
                                self.app(AppKey::MapHas, vec![map_t.clone(), key_t.clone()]);
                            let key_ty = args.get(1).map(|a| a.ty).unwrap_or(expr.ty);
                            self.instantiate_map_axioms(map_t, key_t, key_ty, ps, 8);
                            self.trigger_quants_for_typed(key_t, key_ty, ps);
                            has_t
                        }
                        _ => self.fresh_var(),
                    }
                } else if self.is_map_fn(callee, "insert") {
                    match arg_terms.as_slice() {
                        [map_t, _ctx, key_t, val_t] => {
                            let structural_eq = args
                                .get(2)
                                .is_some_and(|a| has_structural_equality(self.checked, a.ty));
                            let res = self.app(
                                AppKey::Fn(callee, func.targs.clone()),
                                vec![map_t.clone(), key_t.clone(), val_t.clone()],
                            );
                            ps.map_defs.insert(
                                res.clone(),
                                MapDef::Insert {
                                    base: map_t.clone(),
                                    key: key_t.clone(),
                                    value: val_t.clone(),
                                    structural_eq,
                                },
                            );
                            if structural_eq {
                                let get_t =
                                    self.app(AppKey::MapGet, vec![res.clone(), key_t.clone()]);
                                self.register_enum_eq(
                                    get_t,
                                    TyConId::OPTION,
                                    VariantId::SOME.index() as u32,
                                    vec![val_t.clone()],
                                    ps,
                                );
                                let has_t =
                                    self.app(AppKey::MapHas, vec![res.clone(), key_t.clone()]);
                                self.assume_bool_val(has_t, true, ps);
                            }
                            res
                        }
                        _ => self.fresh_var(),
                    }
                } else if self.is_map_fn(callee, "remove") {
                    match arg_terms.as_slice() {
                        [map_t, _ctx, key_t] => {
                            let structural_eq = args
                                .get(2)
                                .is_some_and(|a| has_structural_equality(self.checked, a.ty));
                            let res = self.app(
                                AppKey::Fn(callee, func.targs.clone()),
                                vec![map_t.clone(), key_t.clone()],
                            );
                            ps.map_defs.insert(
                                res.clone(),
                                MapDef::Remove {
                                    base: map_t.clone(),
                                    key: key_t.clone(),
                                    structural_eq,
                                },
                            );
                            if structural_eq {
                                let get_t =
                                    self.app(AppKey::MapGet, vec![res.clone(), key_t.clone()]);
                                self.register_enum_eq(
                                    get_t,
                                    TyConId::OPTION,
                                    VariantId::NONE.index() as u32,
                                    vec![],
                                    ps,
                                );
                                let has_t =
                                    self.app(AppKey::MapHas, vec![res.clone(), key_t.clone()]);
                                self.assume_bool_val(has_t, false, ps);
                            }
                            res
                        }
                        _ => self.fresh_var(),
                    }
                } else if self.is_option_fn(callee, "withDefault") {
                    match arg_terms.as_slice() {
                        [opt_t, fb_t] => {
                            let res = self.app(
                                AppKey::Fn(callee, func.targs.clone()),
                                vec![opt_t.clone(), fb_t.clone()],
                            );
                            ps.option_defs.insert(
                                res.clone(),
                                OptionDef::WithDefault {
                                    opt: opt_t.clone(),
                                    fallback: fb_t.clone(),
                                },
                            );
                            match self.known_option_payload(opt_t, ps) {
                                Some(None) => {
                                    self.assume_eq_with_propagation(res.clone(), fb_t.clone(), ps)
                                }
                                Some(Some(v)) => {
                                    self.assume_eq_with_propagation(res.clone(), v, ps)
                                }
                                None => {}
                            }
                            res
                        }
                        _ => self.fresh_var(),
                    }
                } else if self.is_option_fn(callee, "isSome") {
                    match arg_terms.as_slice() {
                        [opt_t] => self.app(AppKey::OptionIsSome, vec![opt_t.clone()]),
                        _ => self.fresh_var(),
                    }
                } else if self.is_option_fn(callee, "isNone") {
                    match arg_terms.as_slice() {
                        [opt_t] => self.app(AppKey::OptionIsNone, vec![opt_t.clone()]),
                        _ => self.fresh_var(),
                    }
                } else if self.is_result_fn(callee, "isOk") {
                    match arg_terms.as_slice() {
                        [res_t] => self.app(AppKey::ResultIsOk, vec![res_t.clone()]),
                        _ => self.fresh_var(),
                    }
                } else if self.is_result_fn(callee, "isErr") {
                    match arg_terms.as_slice() {
                        [res_t] => self.app(AppKey::ResultIsErr, vec![res_t.clone()]),
                        _ => self.fresh_var(),
                    }
                } else if self.is_path_parent_fn(callee) {
                    match arg_terms.as_slice() {
                        [path_t] => self.app(AppKey::PathParent, vec![path_t.clone()]),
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
                    let res = self.app(AppKey::Fn(callee, func.targs.clone()), pure_args);
                    self.pure_calls
                        .insert(res.clone(), (callee, arg_terms.clone()));
                    res
                } else {
                    self.fresh_var()
                };

                if self.can_assume_callee_ensures(callee, false) {
                    if let Some(fc) = self.checked.fn_contracts.get(&callee).cloned() {
                        if !fc.ensures.is_empty() {
                            let cname = self.checked.tables.fn_info(callee).name.clone();
                            self.assumptions.insert(format!("callee_ensures:{cname}"));
                        }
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
                }
                self.assume_call_transitions(callee, &arg_terms, &res, ps);
                self.last_call_pre_crash = Some(ps.crash.clone());
                self.record_call_crash_effect(callee, args, &arg_terms, &res, ps);
                if let (true, [arr, _ctx, item]) =
                    (self.is_array_fn(callee, "push"), arg_terms.as_slice())
                {
                    self.record_list_push(arr.clone(), item.clone(), res.clone(), ps);
                } else if self.is_array_fn(callee, "map")
                    || self.is_array_fn(callee, "sort")
                    || self.is_array_fn(callee, "reverse")
                {
                    for arr in arg_terms.iter().take(1) {
                        let arr_len = self.app(AppKey::ArrayLen, vec![arr.clone()]);
                        let res_len = self.app(AppKey::ArrayLen, vec![res.clone()]);
                        self.assume_eq_with_propagation(res_len, arr_len, ps);
                    }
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
                let mut targs = Vec::with_capacity(elems.len());
                for e in elems {
                    targs.push(self.verify_expr(e, subst, ps));
                }
                let tup = self.app(AppKey::TupleCtor(targs.len() as u32), targs.clone());
                for (i, et) in targs.into_iter().enumerate() {
                    let proj = self.app(AppKey::TupleIndex(i as u32), vec![tup.clone()]);
                    self.assume_eq_with_propagation(proj, et, ps);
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
                let val = self.app(
                    AppKey::EnumVariant(*con, variant.index() as u32),
                    targs.clone(),
                );
                self.register_enum_eq(val.clone(), *con, variant.index() as u32, targs.clone(), ps);
                self.assume_enum_ctor(*con, *variant, &val, &targs, ps);
                val
            }
            ExprKind::Lambda { params, body, .. } => {
                // Verify the lambda body assuming struct invariants on its params.
                // Clear `active_ensures` because `?` inside a lambda exits the
                // lambda rather than the enclosing function.
                let mut l_ps = ps.clone();
                l_ps.crash = CrashState {
                    has_dirty_closure: ps.crash.has_dirty_closure,
                    ..CrashState::default()
                };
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
                ps.crash.has_dirty_closure |= buri_kernel::verify_core::crash_lambda_taints_closure(
                    l_ps.crash.ever_dirty,
                    l_ps.crash.has_dirty_closure,
                );
                self.fresh_var()
            }
            ExprKind::CallValue { callee, args } => {
                let _ = self.verify_expr(callee, subst, ps);
                let generics = self
                    .fid
                    .map(|f| self.checked.tables.fn_info(f).generics.as_ref())
                    .unwrap_or(&[]);
                let has_fs = self.checked.fs_module.is_some();
                let mut may_write = buri_kernel::verify_core::crash_call_marks_unknown_dirty(
                    ps.crash.has_dirty_closure,
                    true,
                ) | (has_fs
                    & (self.checked.tables.is_effect_carrying(&callee.ty, generics)
                        | self.checked.tables.may_carry_effect(&callee.ty, generics)));
                for a in args {
                    let _ = self.verify_expr(a, subst, ps);
                    may_write |= has_fs
                        & (self.checked.tables.is_effect_carrying(&a.ty, generics)
                            | self.checked.tables.may_carry_effect(&a.ty, generics));
                }
                if self
                    .fid
                    .is_some_and(|caller| self.cycles.has_fnref_cycle(caller))
                {
                    self.fail(
                        expr.span,
                        "unverified recursive call measure via function value".to_string(),
                        &ps.state,
                        None,
                    );
                }
                if may_write {
                    ps.crash.mark_unknown_dirty();
                }
                self.fresh_var()
            }
            ExprKind::CallTrait {
                trait_id,
                method,
                recv,
                args,
                ..
            } => {
                let mut targs = Vec::with_capacity(args.len());
                for a in args {
                    targs.push(self.verify_expr(a, subst, ps));
                }
                let resolved_callee = match recv.kind() {
                    TyKind::Con(con, _) => self
                        .checked
                        .tables
                        .impls
                        .get(&(*trait_id, *con))
                        .and_then(|imp| imp.method(*method)),
                    TyKind::Var(_)
                    | TyKind::Param(_)
                    | TyKind::Array(_)
                    | TyKind::Tuple(_)
                    | TyKind::Fn(..)
                    | TyKind::Unit
                    | TyKind::Ctx(..)
                    | TyKind::SelfTy
                    | TyKind::Error => None,
                };
                if let Some(callee) = resolved_callee {
                    if Some(callee) == self.fid {
                        self.check_recursive_call(callee, &targs, expr.span, ps);
                    } else if let Some(caller) = self
                        .fid
                        .filter(|&caller| self.cycles.same_cycle(caller, callee))
                    {
                        self.check_mutual_recursive_call(caller, callee, &targs, expr.span, ps);
                    }
                } else if self.fid.is_some_and(|caller| {
                    self.cycles
                        .trait_method_in_same_cycle(caller, *trait_id, *method)
                }) {
                    self.fail(
                        expr.span,
                        "unverified recursive call measure via trait dispatch".to_string(),
                        &ps.state,
                        None,
                    );
                }
                let res = if let (Some(op), Some(prim), [lt, rt]) = (
                    sym_eval::trait_arith_op(*trait_id),
                    sym_eval::int_prim_of(self.checked, &expr.ty),
                    targs.as_slice(),
                ) {
                    self.verify_int_binop(op, prim, lt.clone(), rt.clone(), expr.span, ps)
                } else {
                    self.fresh_var()
                };
                self.last_call_pre_crash = Some(ps.crash.clone());
                if let Some(fs_op) = self.fs_write_trait_op(*trait_id, *method) {
                    self.apply_fs_op(fs_op, &targs, &res, ps);
                } else if self.checked.fs_module.is_some() & (*trait_id != TraitId::ALLOCATOR) {
                    let generics = self
                        .fid
                        .map(|f| self.checked.tables.fn_info(f).generics.as_ref())
                        .unwrap_or(&[]);
                    let trait_is_eff = self.checked.tables.trait_(*trait_id).is_effect;
                    let arg_may_write = args.iter().any(|a| {
                        self.checked.tables.is_effect_carrying(&a.ty, generics)
                            | self.checked.tables.may_carry_effect(&a.ty, generics)
                            | buri_kernel::verify_core::crash_call_marks_unknown_dirty(
                                ps.crash.has_dirty_closure,
                                crate::sym_eval::ty_contains_fn(&self.checked.tables, a.ty),
                            )
                    });
                    if trait_is_eff | arg_may_write {
                        ps.crash.mark_unknown_dirty();
                    }
                }
                res
            }
            ExprKind::Intrinsic { args, .. } => {
                for a in args {
                    let _ = self.verify_expr(a, subst, ps);
                }
                self.fresh_var()
            }
            ExprKind::Try { base, kind } => {
                self.last_call_pre_crash = None;
                let base_t = self.verify_expr(base, subst, ps);
                let post_arg_crash = self.last_call_pre_crash.take();
                let err_uses_pre_crash = match &base.kind {
                    ExprKind::CallFn { func, args } => match self.fs_fn_op(func.id) {
                        Some(op) => matches!(
                            op,
                            FsOp::WriteArg(_) | FsOp::RenameArgs(_, _) | FsOp::WriteAtomic(_)
                        ),
                        None => {
                            let generics = self
                                .fid
                                .map(|f| self.checked.tables.fn_info(f).generics.as_ref())
                                .unwrap_or(&[]);
                            let passes_dirty_closure =
                                buri_kernel::verify_core::crash_call_marks_unknown_dirty(
                                    ps.crash.has_dirty_closure,
                                    args.iter().any(|a| {
                                        crate::sym_eval::ty_contains_fn(&self.checked.tables, a.ty)
                                    }),
                                );
                            let may_hof_write =
                                passes_dirty_closure | self.args_may_hof_write(args, generics);
                            !may_hof_write
                                && self.fn_may_have_fs_write(func.id).then(|| {
                                    let mut visiting = HashSet::new();
                                    self.summarize_crash_effect(func.id, &mut visiting)
                                        .may_dirty_on_err
                                        .is_empty()
                                }) == Some(true)
                        }
                    },
                    ExprKind::CallTrait {
                        trait_id, method, ..
                    } => matches!(
                        self.fs_write_trait_op(*trait_id, *method),
                        Some(FsOp::WriteArg(_) | FsOp::RenameArgs(_, _))
                    ),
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
                    | ExprKind::CallValue { .. }
                    | ExprKind::CallFunc { .. }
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
                    | ExprKind::And { .. }
                    | ExprKind::Or { .. }
                    | ExprKind::Try { .. }
                    | ExprKind::Forall(_)
                    | ExprKind::Old(_)
                    | ExprKind::Loop { .. }
                    | ExprKind::Continue { .. }
                    | ExprKind::Closure { .. }
                    | ExprKind::Prim { .. }
                    | ExprKind::Unary { .. }
                    | ExprKind::Template { .. }
                    | ExprKind::CtxLit { .. }
                    | ExprKind::CtxGet { .. }
                    | ExprKind::CtxCall { .. }
                    | ExprKind::Intrinsic { .. }
                    | ExprKind::Error => false,
                };
                if let Some((fid, fc)) = self.active_ensures.clone() {
                    let mut early_ps = ps.clone();
                    if let (true, Some(pre)) = (err_uses_pre_crash, post_arg_crash) {
                        let unknown_dirty = ps.crash.unknown_dirty;
                        early_ps.crash = pre;
                        early_ps.crash.unknown_dirty |= unknown_dirty;
                    }
                    let early_ret = match kind {
                        typed::OptionOrResult::Option => {
                            let none = self.app(
                                AppKey::EnumVariant(
                                    TyConId::OPTION,
                                    VariantId::NONE.index() as u32,
                                ),
                                vec![],
                            );
                            self.assume_enum_ctor(
                                TyConId::OPTION,
                                VariantId::NONE,
                                &none,
                                &[],
                                &mut early_ps,
                            );
                            none
                        }
                        typed::OptionOrResult::Result => {
                            let err_v = self.fresh_var();
                            let err = self.app(
                                AppKey::EnumVariant(TyConId::RESULT, VariantId::ERR.index() as u32),
                                vec![err_v.clone()],
                            );
                            self.assume_enum_ctor(
                                TyConId::RESULT,
                                VariantId::ERR,
                                &err,
                                std::slice::from_ref(&err_v),
                                &mut early_ps,
                            );
                            err
                        }
                    };
                    early_ps
                        .state
                        .assume(Fact::Eq(base_t.clone(), early_ret.clone()));
                    self.check_ensures(fid, &early_ret, &mut early_ps, &fc);
                }
                let res = self.fresh_var();
                if *kind == typed::OptionOrResult::Result {
                    self.assume_enum_ctor(
                        TyConId::RESULT,
                        VariantId::OK,
                        &base_t,
                        std::slice::from_ref(&res),
                        ps,
                    );
                    ps.crash.discharge_sync_ok(&base_t, &ps.state);
                }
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
                let info = self.checked.tables.fn_info(callee.id);
                if info.is_lemma {
                    let cname = info.name.clone();
                    self.fail(
                        expr.span,
                        format!(
                            "cannot use proof-only lemma `{cname}` as a first-class function value"
                        ),
                        &ps.state,
                        None,
                    );
                } else if info.has_requires {
                    let cname = info.name.clone();
                    self.fail(
                        expr.span,
                        format!(
                            "precondition of `{cname}` (cannot pass a function with `requires` as a value)"
                        ),
                        &ps.state,
                        None,
                    );
                }
                if self.fs_fn_op(callee.id).is_some() | self.fn_may_have_fs_write(callee.id) {
                    ps.crash.has_dirty_closure = true;
                }
                self.fresh_var()
            }
            ExprKind::CtxLit { bindings, .. } => {
                for (_, e) in bindings {
                    let _ = self.verify_expr(e, subst, ps);
                }
                self.fresh_var()
            }
            ExprKind::CtxGet { base, .. } => {
                let _ = self.verify_expr(base, subst, ps);
                self.fresh_var()
            }
            ExprKind::CtxCall { .. } => {
                for _ in self.checked.fs_module.iter() {
                    ps.crash.mark_unknown_dirty();
                }
                self.fresh_var()
            }
            ExprKind::Float(_)
            | ExprKind::FuncRef(_)
            | ExprKind::CallFunc { .. }
            | ExprKind::Forall(_)
            | ExprKind::Old(_)
            | ExprKind::Loop { .. }
            | ExprKind::Continue { .. }
            | ExprKind::Closure { .. }
            | ExprKind::Error => self.fresh_var(),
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
                } else {
                    self.unsafe_divs.insert(span);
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
            PrimOp::BitAnd
            | PrimOp::BitOr
            | PrimOp::BitXor
            | PrimOp::Eq
            | PrimOp::Ne
            | PrimOp::Lt
            | PrimOp::Le
            | PrimOp::Gt
            | PrimOp::Ge => self.fresh_var(),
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
                let ce = self.find_ce_for_bool_expr(&clause.expr, &isub, ps);
                self.fail_with_ce(
                    span,
                    format!("invariant of struct `{sname}`"),
                    &ps.state,
                    None,
                    ce,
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
                self.verify_return_block(fid, stmts, tail.as_deref(), subst, ps, fc, 3);
            }
            ExprKind::If { cond, then, else_ } => {
                let cond_t = self.verify_expr(cond, subst, ps);
                let mut s_then = ps.clone();
                let mut sub_then = subst.clone();
                self.assume_bool(cond, true, &sub_then, &mut s_then);
                self.assume_cond_term(&cond_t, true, &mut s_then);
                if !s_then.state.is_unreachable() {
                    self.verify_return_expr(fid, then, &mut sub_then, &mut s_then, fc);
                }
                let mut s_else = ps.clone();
                let mut sub_else = subst.clone();
                self.assume_bool(cond, false, &sub_else, &mut s_else);
                self.assume_cond_term(&cond_t, false, &mut s_else);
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
                        for () in (!arm_ps.state.is_unreachable()).then_some(()).into_iter() {
                            let _ = self.verify_expr(g, &mut arm_sub, &mut arm_ps);
                            ps.crash = ps.crash.join(&arm_ps.crash);
                            self.assume_bool(g, true, &arm_sub, &mut arm_ps);
                        }
                    }
                    if arm_ps.state.is_unreachable() {
                        continue;
                    }
                    self.verify_return_expr(fid, &arm.body, &mut arm_sub, &mut arm_ps, fc);
                }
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
            | ExprKind::Lambda { .. }
            | ExprKind::And { .. }
            | ExprKind::Or { .. }
            | ExprKind::Try { .. }
            | ExprKind::Forall(_)
            | ExprKind::Old(_)
            | ExprKind::Loop { .. }
            | ExprKind::Continue { .. }
            | ExprKind::Closure { .. }
            | ExprKind::Prim { .. }
            | ExprKind::Unary { .. }
            | ExprKind::Template { .. }
            | ExprKind::CtxLit { .. }
            | ExprKind::CtxGet { .. }
            | ExprKind::CtxCall { .. }
            | ExprKind::Intrinsic { .. }
            | ExprKind::Error => {
                let res = self.verify_expr(expr, subst, ps);
                self.check_ensures(fid, &res, ps, fc);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn verify_return_block(
        &mut self,
        fid: FnId,
        stmts: &[Stmt],
        tail: Option<&Expr>,
        subst: &mut HashMap<LocalId, Term>,
        ps: &mut PathState,
        fc: &typed::FnContracts,
        let_split_budget: usize,
    ) {
        for (i, s) in stmts.iter().enumerate() {
            // Split path-sensitively across `let pat = match (...) { ... }` or
            // `let pat = if (...) { ... } else { ... }` when budget permits, so
            // collection updates computed via `match` preserve exact branch facts.
            if let Some(next_budget) = let_split_budget.checked_sub(1) {
                let rest = stmts.get(i.saturating_add(1)..).unwrap_or(&[]);
                match s {
                    Stmt::Let {
                        pattern,
                        value:
                            Expr {
                                kind: ExprKind::Match { scrutinee, arms },
                                ..
                            },
                        ..
                    } if arms.len() <= 4 => {
                        let scrut_t = self.verify_expr(scrutinee, subst, ps);
                        for arm in arms {
                            let mut arm_ps = ps.clone();
                            let mut arm_sub = subst.clone();
                            self.assume_pattern(&arm.pattern, &scrut_t, &mut arm_sub, &mut arm_ps);
                            if let Some(g) = &arm.guard {
                                for () in (!arm_ps.state.is_unreachable()).then_some(()).into_iter()
                                {
                                    let _ = self.verify_expr(g, &mut arm_sub, &mut arm_ps);
                                    ps.crash = ps.crash.join(&arm_ps.crash);
                                    self.assume_bool(g, true, &arm_sub, &mut arm_ps);
                                }
                            }
                            if arm_ps.state.is_unreachable() {
                                continue;
                            }
                            let val_t = self.verify_expr(&arm.body, &mut arm_sub, &mut arm_ps);
                            self.assume_pattern(pattern, &val_t, &mut arm_sub, &mut arm_ps);
                            self.verify_return_block(
                                fid,
                                rest,
                                tail,
                                &mut arm_sub,
                                &mut arm_ps,
                                fc,
                                next_budget,
                            );
                        }
                        return;
                    }
                    Stmt::Let {
                        pattern,
                        value:
                            Expr {
                                kind: ExprKind::If { cond, then, else_ },
                                ..
                            },
                        ..
                    } => {
                        let cond_t = self.verify_expr(cond, subst, ps);
                        let mut s_then = ps.clone();
                        let mut sub_then = subst.clone();
                        self.assume_bool(cond, true, &sub_then, &mut s_then);
                        self.assume_cond_term(&cond_t, true, &mut s_then);
                        if !s_then.state.is_unreachable() {
                            let t_then = self.verify_expr(then, &mut sub_then, &mut s_then);
                            self.assume_pattern(pattern, &t_then, &mut sub_then, &mut s_then);
                            self.verify_return_block(
                                fid,
                                rest,
                                tail,
                                &mut sub_then,
                                &mut s_then,
                                fc,
                                next_budget,
                            );
                        }
                        let mut s_else = ps.clone();
                        let mut sub_else = subst.clone();
                        self.assume_bool(cond, false, &sub_else, &mut s_else);
                        self.assume_cond_term(&cond_t, false, &mut s_else);
                        if !s_else.state.is_unreachable() {
                            let t_else = self.verify_expr(else_, &mut sub_else, &mut s_else);
                            self.assume_pattern(pattern, &t_else, &mut sub_else, &mut s_else);
                            self.verify_return_block(
                                fid,
                                rest,
                                tail,
                                &mut sub_else,
                                &mut s_else,
                                fc,
                                next_budget,
                            );
                        }
                        return;
                    }
                    Stmt::Let { .. } | Stmt::Expr(_) => {}
                }
            }
            self.verify_stmt(s, subst, ps);
        }
        if let Some(t) = tail {
            self.verify_return_expr(fid, t, subst, ps, fc);
        } else {
            let res = self.fresh_var();
            self.check_ensures(fid, &res, ps, fc);
        }
    }

    fn assume_cond_term(&mut self, cond_t: &Term, truth: bool, ps: &mut PathState) {
        if let Term::App(id, args) = cond_t {
            if let [res_t] = args.as_slice() {
                let ok_id = self.app_id(AppKey::ResultIsOk);
                let err_id = self.app_id(AppKey::ResultIsErr);
                let is_ok = if *id == ok_id {
                    Some(truth)
                } else if *id == err_id {
                    Some(!truth)
                } else {
                    None
                };
                match is_ok {
                    Some(true) => {
                        let v = self.fresh_var();
                        self.assume_enum_ctor(
                            TyConId::RESULT,
                            VariantId::OK,
                            res_t,
                            std::slice::from_ref(&v),
                            ps,
                        );
                        ps.crash.discharge_sync_ok(res_t, &ps.state);
                    }
                    Some(false) => {
                        let e = self.fresh_var();
                        self.assume_enum_ctor(
                            TyConId::RESULT,
                            VariantId::ERR,
                            res_t,
                            std::slice::from_ref(&e),
                            ps,
                        );
                    }
                    None => {}
                }
            }
        }
    }

    fn apply_fs_op(&mut self, op: FsOp, arg_terms: &[Term], res: &Term, ps: &mut PathState) {
        match op {
            FsOp::WriteArg(idx) => {
                for path_t in arg_terms.iter().skip(idx).take(1) {
                    ps.crash.mark_dirty(path_t.clone());
                }
            }
            FsOp::RenameArgs(src_idx, dst_idx) => {
                for path_t in arg_terms.iter().skip(src_idx).take(1) {
                    ps.crash.mark_dirty(path_t.clone());
                }
                for path_t in arg_terms.iter().skip(dst_idx).take(1) {
                    ps.crash.mark_dirty(path_t.clone());
                }
            }
            FsOp::WriteUnknown => {
                ps.crash.mark_unknown_dirty();
            }
            FsOp::SyncArg(idx) => {
                for path_t in arg_terms.iter().skip(idx).take(1) {
                    ps.crash.record_sync(res.clone(), path_t.clone());
                }
            }
            FsOp::WriteAtomic(idx) => {
                // `core/fs.writeAtomic` only syncs the parent directory when
                // `path.parent()` is `.Some(dir)`, and that sync can still fail
                // after `renameFile` and return `.Err`. Always mark `path` dirty,
                // and only record a pending sync tied to the returned `Result`
                // when `path.parent()` is proved `.Some(_)`.
                for path_t in arg_terms.iter().skip(idx).take(1) {
                    ps.crash.mark_dirty(path_t.clone());
                    let parent_t = self.app(AppKey::PathParent, vec![path_t.clone()]);
                    let parent_is_some =
                        matches!(self.known_option_payload(&parent_t, ps), Some(Some(_)));
                    if buri_kernel::verify_core::crash_write_atomic_records_pending_sync(
                        parent_is_some,
                    ) {
                        ps.crash.record_sync(res.clone(), path_t.clone());
                    }
                }
            }
        }
    }

    fn record_call_crash_effect(
        &mut self,
        callee: FnId,
        args: &[Expr],
        arg_terms: &[Term],
        res: &Term,
        ps: &mut PathState,
    ) {
        if let Some(op) = self.fs_fn_op(callee) {
            self.apply_fs_op(op, arg_terms, res, ps);
            return;
        }
        if self.checked.fs_module.is_none() {
            return;
        }
        let generics = self
            .fid
            .map(|f| self.checked.tables.fn_info(f).generics.as_ref())
            .unwrap_or(&[]);
        let passes_dirty_closure = buri_kernel::verify_core::crash_call_marks_unknown_dirty(
            ps.crash.has_dirty_closure,
            args.iter()
                .any(|a| crate::sym_eval::ty_contains_fn(&self.checked.tables, a.ty)),
        );
        if passes_dirty_closure
            || (!self.fn_may_have_fs_write(callee) && self.args_may_hof_write(args, generics))
        {
            ps.crash.mark_unknown_dirty();
            return;
        }
        if !self.fn_may_have_fs_write(callee) {
            return;
        }
        let mut visiting = HashSet::new();
        let summary = self.summarize_crash_effect(callee, &mut visiting);

        for target in &summary.may_dirty_on_err_or_discard {
            match target {
                SummaryTarget::Param(idx) => {
                    for path_t in arg_terms.iter().skip(*idx).take(1) {
                        ps.crash.mark_dirty(path_t.clone());
                    }
                }
                SummaryTarget::Unknown => ps.crash.mark_unknown_dirty(),
            }
        }
        if buri_kernel::verify_core::crash_summary_may_dirty_unknown(
            summary.may_dirty_on_ok.contains(&SummaryTarget::Unknown),
            false,
        ) {
            ps.crash.mark_unknown_dirty();
        }
        for &idx in &summary.must_sync_on_ok {
            for path_t in arg_terms.iter().skip(idx).take(1) {
                ps.crash.record_sync(res.clone(), path_t.clone());
            }
        }
    }

    fn summarize_crash_effect(&mut self, fid: FnId, visiting: &mut HashSet<FnId>) -> CrashSummary {
        self.unfolded_fns.insert(fid);
        if let Some(cached) = self.crash_summaries.get(&fid) {
            return cached.clone();
        }
        if !visiting.insert(fid) {
            // Recursive or mutually-recursive FileSystemWrite callee: conservative top.
            return CrashSummary::unknown_dirty();
        }
        let summary = self.checked.bodies.get(&fid).cloned().map_or_else(
            CrashSummary::unknown_dirty,
            |body| {
                let mut st = SummaryState::default();
                for (i, &local) in body.params.iter().enumerate() {
                    st.locals.insert(local, SummaryVal::Param(i));
                }
                let mut dirty_on_err = HashSet::new();
                let ret_val =
                    self.summarize_expr(&body.expr, fid, &mut st, &mut dirty_on_err, visiting);

                let mut summary = CrashSummary::default();
                summary
                    .may_dirty_on_err
                    .extend(dirty_on_err.iter().copied());
                if buri_kernel::verify_core::crash_summary_err_is_dirty(
                    ret_val == SummaryVal::FreshWrite,
                    !st.dirty.is_empty(),
                ) {
                    summary.may_dirty_on_err.extend(st.dirty.iter().copied());
                }
                summary.may_dirty_on_err_or_discard.extend(dirty_on_err);
                summary
                    .may_dirty_on_err_or_discard
                    .extend(st.dirty.iter().copied());
                summary.may_dirty_on_ok.extend(st.dirty.iter().copied());
                summary
                    .must_sync_on_ok
                    .extend(st.must_synced.iter().copied());
                if let SummaryVal::SyncResult(p) = ret_val {
                    summary.may_dirty_on_ok.remove(&SummaryTarget::Param(p));
                    summary.must_sync_on_ok.insert(p);
                }
                for target in &summary.may_dirty_on_ok {
                    if let SummaryTarget::Param(p) = target {
                        summary.must_sync_on_ok.remove(p);
                    }
                }
                summary
            },
        );
        visiting.remove(&fid);
        self.crash_summaries.insert(fid, summary.clone());
        summary
    }

    fn summarize_fs_op(
        op: FsOp,
        arg_vals: &[SummaryVal],
        st: &mut SummaryState,
        dirty_on_err: &mut HashSet<SummaryTarget>,
    ) -> SummaryVal {
        match op {
            FsOp::WriteArg(idx) | FsOp::WriteAtomic(idx) => {
                // Any ALREADY dirty path before this write may be left torn if this write fails.
                dirty_on_err.extend(st.dirty.iter().copied());
                let target = match arg_vals.get(idx) {
                    Some(SummaryVal::Param(p)) => SummaryTarget::Param(*p),
                    _ => SummaryTarget::Unknown,
                };
                st.mark_dirty(target);
                SummaryVal::FreshWrite
            }
            FsOp::RenameArgs(src_idx, dst_idx) => {
                dirty_on_err.extend(st.dirty.iter().copied());
                for idx in [src_idx, dst_idx] {
                    let target = match arg_vals.get(idx) {
                        Some(SummaryVal::Param(p)) => SummaryTarget::Param(*p),
                        _ => SummaryTarget::Unknown,
                    };
                    st.mark_dirty(target);
                }
                SummaryVal::FreshWrite
            }
            FsOp::WriteUnknown => {
                st.mark_dirty(SummaryTarget::Unknown);
                dirty_on_err.insert(SummaryTarget::Unknown);
                SummaryVal::Other
            }
            FsOp::SyncArg(idx) => match arg_vals.get(idx) {
                Some(SummaryVal::Param(p)) => SummaryVal::SyncResult(*p),
                _ => SummaryVal::Other,
            },
        }
    }

    fn summarize_expr(
        &mut self,
        expr: &Expr,
        cur_fn: FnId,
        st: &mut SummaryState,
        dirty_on_err: &mut HashSet<SummaryTarget>,
        visiting: &mut HashSet<FnId>,
    ) -> SummaryVal {
        match &expr.kind {
            ExprKind::Local(l) => st.locals.get(l).copied().unwrap_or(SummaryVal::Other),
            ExprKind::Block { stmts, tail } => {
                for s in stmts {
                    match s {
                        Stmt::Let { pattern, value, .. } => {
                            let v = self.summarize_expr(value, cur_fn, st, dirty_on_err, visiting);
                            if let PatKind::Bind { local, sub: None } = &pattern.kind {
                                st.locals.insert(*local, v);
                            }
                        }
                        Stmt::Expr(e) => {
                            let _ = self.summarize_expr(e, cur_fn, st, dirty_on_err, visiting);
                        }
                    }
                }
                match tail {
                    Some(t) => self.summarize_expr(t, cur_fn, st, dirty_on_err, visiting),
                    None => SummaryVal::Other,
                }
            }
            ExprKind::If { cond, then, else_ } => {
                let _ = self.summarize_expr(cond, cur_fn, st, dirty_on_err, visiting);
                let mut s_then = st.clone();
                let v_then = self.summarize_expr(then, cur_fn, &mut s_then, dirty_on_err, visiting);
                let mut s_else = st.clone();
                let v_else =
                    self.summarize_expr(else_, cur_fn, &mut s_else, dirty_on_err, visiting);
                *st = s_then.join(&s_else);
                if v_then == v_else {
                    v_then
                } else {
                    SummaryVal::Other
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                let scrut_v = self.summarize_expr(scrutinee, cur_fn, st, dirty_on_err, visiting);
                let mut joined_st: Option<SummaryState> = None;
                let mut joined_val: Option<SummaryVal> = None;
                for arm in arms {
                    let mut arm_st = st.clone();
                    if let (SummaryVal::SyncResult(p), PatKind::Variant { con, variant, .. }) =
                        (scrut_v, &arm.pattern.kind)
                    {
                        if (*con == TyConId::RESULT) & (*variant == VariantId::OK) {
                            arm_st.mark_synced_param(p);
                        }
                    }
                    if let Some(g) = &arm.guard {
                        let _ = self.summarize_expr(g, cur_fn, &mut arm_st, dirty_on_err, visiting);
                        *st = st.join(&arm_st);
                    }
                    let arm_v =
                        self.summarize_expr(&arm.body, cur_fn, &mut arm_st, dirty_on_err, visiting);
                    joined_st = Some(match joined_st {
                        None => arm_st,
                        Some(acc) => acc.join(&arm_st),
                    });
                    joined_val = Some(match joined_val {
                        None => arm_v,
                        Some(prev) if prev == arm_v => prev,
                        Some(_) => SummaryVal::Other,
                    });
                }
                let prev = std::mem::take(st);
                *st = joined_st.unwrap_or(prev);
                joined_val.unwrap_or(SummaryVal::Other)
            }
            ExprKind::And { lhs, rhs } | ExprKind::Or { lhs, rhs } => {
                let _ = self.summarize_expr(lhs, cur_fn, st, dirty_on_err, visiting);
                let mut s_rhs = st.clone();
                let _ = self.summarize_expr(rhs, cur_fn, &mut s_rhs, dirty_on_err, visiting);
                *st = st.join(&s_rhs);
                SummaryVal::Other
            }
            ExprKind::Try { base, kind } => {
                let v = self.summarize_expr(base, cur_fn, st, dirty_on_err, visiting);
                dirty_on_err.extend(st.dirty.iter().copied());
                if let (typed::OptionOrResult::Result, SummaryVal::SyncResult(p)) = (kind, v) {
                    st.mark_synced_param(p);
                }
                SummaryVal::Other
            }
            ExprKind::CallFn { func, args } => {
                let mut arg_vals = Vec::with_capacity(args.len());
                for a in args {
                    arg_vals.push(self.summarize_expr(a, cur_fn, st, dirty_on_err, visiting));
                }
                if let Some(op) = self.fs_fn_op(func.id) {
                    return Self::summarize_fs_op(op, &arg_vals, st, dirty_on_err);
                }
                let generics = self.checked.tables.fn_info(cur_fn).generics.clone();
                let passes_dirty_closure = buri_kernel::verify_core::crash_call_marks_unknown_dirty(
                    st.has_dirty_closure,
                    args.iter()
                        .any(|a| crate::sym_eval::ty_contains_fn(&self.checked.tables, a.ty)),
                );
                if passes_dirty_closure
                    || (!self.fn_may_have_fs_write(func.id)
                        && self.args_may_hof_write(args, &generics))
                {
                    st.mark_dirty(SummaryTarget::Unknown);
                    dirty_on_err.insert(SummaryTarget::Unknown);
                    return SummaryVal::Other;
                }
                if !self.fn_may_have_fs_write(func.id) {
                    return SummaryVal::Other;
                }
                let sub = self.summarize_crash_effect(func.id, visiting);
                for target in &sub.may_dirty_on_err_or_discard {
                    let mapped = match target {
                        SummaryTarget::Param(idx) => match arg_vals.get(*idx) {
                            Some(SummaryVal::Param(p)) => SummaryTarget::Param(*p),
                            _ => SummaryTarget::Unknown,
                        },
                        SummaryTarget::Unknown => SummaryTarget::Unknown,
                    };
                    st.mark_dirty(mapped);
                    dirty_on_err.insert(mapped);
                }
                if sub.may_dirty_on_ok.contains(&SummaryTarget::Unknown) {
                    st.mark_dirty(SummaryTarget::Unknown);
                    dirty_on_err.insert(SummaryTarget::Unknown);
                }
                let mut synced_param = None;
                for &idx in &sub.must_sync_on_ok {
                    if let Some(SummaryVal::Param(p)) = arg_vals.get(idx) {
                        synced_param.get_or_insert(*p);
                    }
                }
                match synced_param {
                    Some(p) => SummaryVal::SyncResult(p),
                    None => SummaryVal::Other,
                }
            }
            ExprKind::CallTrait {
                trait_id,
                method,
                args,
                ..
            } => {
                let mut arg_vals = Vec::with_capacity(args.len());
                for a in args {
                    arg_vals.push(self.summarize_expr(a, cur_fn, st, dirty_on_err, visiting));
                }
                if let Some(op) = self.fs_write_trait_op(*trait_id, *method) {
                    return Self::summarize_fs_op(op, &arg_vals, st, dirty_on_err);
                }
                for () in (self.checked.fs_module.is_some() & (*trait_id != TraitId::ALLOCATOR))
                    .then_some(())
                    .into_iter()
                {
                    let generics = self.checked.tables.fn_info(cur_fn).generics.clone();
                    let trait_is_eff = self.checked.tables.trait_(*trait_id).is_effect;
                    let arg_may_write = args.iter().any(|a| {
                        self.checked.tables.is_effect_carrying(&a.ty, &generics)
                            | self.checked.tables.may_carry_effect(&a.ty, &generics)
                            | buri_kernel::verify_core::crash_call_marks_unknown_dirty(
                                st.has_dirty_closure,
                                crate::sym_eval::ty_contains_fn(&self.checked.tables, a.ty),
                            )
                    });
                    for () in (trait_is_eff | arg_may_write).then_some(()).into_iter() {
                        st.mark_dirty(SummaryTarget::Unknown);
                        dirty_on_err.insert(SummaryTarget::Unknown);
                    }
                }
                SummaryVal::Other
            }
            ExprKind::CallValue { callee, args } => {
                let _ = self.summarize_expr(callee, cur_fn, st, dirty_on_err, visiting);
                let generics = self.checked.tables.fn_info(cur_fn).generics.clone();
                let mut may_write = buri_kernel::verify_core::crash_call_marks_unknown_dirty(
                    st.has_dirty_closure,
                    true,
                ) | self
                    .checked
                    .tables
                    .is_effect_carrying(&callee.ty, &generics)
                    | self.checked.tables.may_carry_effect(&callee.ty, &generics);
                for a in args {
                    let _ = self.summarize_expr(a, cur_fn, st, dirty_on_err, visiting);
                    may_write |= self.checked.tables.is_effect_carrying(&a.ty, &generics)
                        | self.checked.tables.may_carry_effect(&a.ty, &generics);
                }
                if may_write {
                    st.mark_dirty(SummaryTarget::Unknown);
                    dirty_on_err.insert(SummaryTarget::Unknown);
                }
                SummaryVal::Other
            }
            ExprKind::Prim { args, .. } => {
                for a in args.iter() {
                    let _ = self.summarize_expr(a, cur_fn, st, dirty_on_err, visiting);
                }
                SummaryVal::Other
            }
            ExprKind::Unary { arg, .. }
            | ExprKind::Field { base: arg, .. }
            | ExprKind::TupleIndex { base: arg, .. } => {
                let _ = self.summarize_expr(arg, cur_fn, st, dirty_on_err, visiting);
                SummaryVal::Other
            }
            ExprKind::Index { base, index, .. } => {
                let _ = self.summarize_expr(base, cur_fn, st, dirty_on_err, visiting);
                let _ = self.summarize_expr(index, cur_fn, st, dirty_on_err, visiting);
                SummaryVal::Other
            }
            ExprKind::StructLit { fields, .. }
            | ExprKind::EnumLit { args: fields, .. }
            | ExprKind::Tuple(fields)
            | ExprKind::Array { elems: fields, .. }
            | ExprKind::Intrinsic { args: fields, .. } => {
                for f in fields {
                    let _ = self.summarize_expr(f, cur_fn, st, dirty_on_err, visiting);
                }
                SummaryVal::Other
            }
            ExprKind::StructUpdate { base, updates, .. } => {
                let _ = self.summarize_expr(base, cur_fn, st, dirty_on_err, visiting);
                for (_, u) in updates {
                    let _ = self.summarize_expr(u, cur_fn, st, dirty_on_err, visiting);
                }
                SummaryVal::Other
            }
            ExprKind::Template { parts } => {
                for p in parts {
                    if let typed::TemplatePart::Hole(h)
                    | typed::TemplatePart::Shown { value: h, .. } = p
                    {
                        let _ = self.summarize_expr(h, cur_fn, st, dirty_on_err, visiting);
                    }
                }
                SummaryVal::Other
            }
            ExprKind::CtxLit { bindings, .. } => {
                for (_, e) in bindings {
                    let _ = self.summarize_expr(e, cur_fn, st, dirty_on_err, visiting);
                }
                SummaryVal::Other
            }
            ExprKind::Lambda { body, .. } => {
                let mut l_st = SummaryState {
                    has_dirty_closure: st.has_dirty_closure,
                    ..SummaryState::default()
                };
                let mut l_err = HashSet::new();
                let _ = self.summarize_expr(body, cur_fn, &mut l_st, &mut l_err, visiting);
                st.has_dirty_closure |= buri_kernel::verify_core::crash_lambda_taints_closure(
                    l_st.ever_dirty | (!l_err.is_empty()),
                    l_st.has_dirty_closure,
                );
                SummaryVal::Other
            }
            ExprKind::CtxCall { .. } => {
                for _ in self.checked.fs_module.iter() {
                    st.mark_dirty(SummaryTarget::Unknown);
                    dirty_on_err.insert(SummaryTarget::Unknown);
                }
                SummaryVal::Other
            }
            ExprKind::FnRef(callee) => {
                if self.fs_fn_op(callee.id).is_some() | self.fn_may_have_fs_write(callee.id) {
                    st.has_dirty_closure = true;
                }
                SummaryVal::Other
            }
            ExprKind::Int(..)
            | ExprKind::Float(_)
            | ExprKind::Str(_)
            | ExprKind::Char(_)
            | ExprKind::Bool(_)
            | ExprKind::Unit
            | ExprKind::Const(_)
            | ExprKind::FuncRef(_)
            | ExprKind::CallFunc { .. }
            | ExprKind::Forall(_)
            | ExprKind::Old(_)
            | ExprKind::Loop { .. }
            | ExprKind::Continue { .. }
            | ExprKind::Closure { .. }
            | ExprKind::CtxGet { .. }
            | ExprKind::Error => SummaryVal::Other,
        }
    }

    fn return_is_proved_err(&self, result_term: &Term, ps: &PathState) -> bool {
        ps.enum_tags.iter().any(|(t, (con, variant, _))| {
            ((*con == TyConId::RESULT) & (*variant == VariantId::ERR))
                && ps
                    .state
                    .prove(&Fact::Eq(t.clone(), result_term.clone()))
                    .is_some()
        })
    }

    fn check_ensures(
        &mut self,
        fid: FnId,
        result_term: &Term,
        ps: &mut PathState,
        fc: &typed::FnContracts,
    ) {
        self.name_term(result_term, "return".to_string());
        let mut csub = HashMap::new();
        let mut old_sub = HashMap::new();
        for (cl, pt) in fc.params.iter().zip(self.param_terms.iter()) {
            csub.insert(*cl, pt.clone());
            old_sub.insert(*cl, pt.clone());
        }
        csub.extend(fc.ret_local.map(|rl| (rl, result_term.clone())));
        let saved = self.contract_locals.replace(fc.locals.clone());
        let saved_old = self.old_subst.replace(old_sub);
        for ens in &fc.ensures {
            if !self.prove_bool_expr(&ens.expr, &csub, ps) {
                let fname = self.checked.tables.fn_info(fid).name.clone();
                let ce = self.find_ce_for_bool_expr(&ens.expr, &csub, ps);
                self.fail_with_ce(
                    ens.span,
                    format!("postcondition (`ensures`) of `{fname}`"),
                    &ps.state,
                    Some(result_term),
                    ce,
                );
            }
        }
        for oc in &fc.on_crash {
            let ret_is_result = self.ty_is_result(&self.checked.tables.fn_info(fid).ret);
            let ret_kind = if !ret_is_result {
                buri_kernel::verify_core::CrashReturnKind::NonResult
            } else if self.return_is_proved_err(result_term, ps) {
                buri_kernel::verify_core::CrashReturnKind::ResultErr
            } else {
                buri_kernel::verify_core::CrashReturnKind::ResultOkOrUnknown
            };
            let (dirty_count, unknown_dirty) = match ret_kind {
                buri_kernel::verify_core::CrashReturnKind::ResultErr => (
                    ps.crash.unattempted_dirty_count(&ps.state),
                    ps.crash.unknown_dirty,
                ),
                buri_kernel::verify_core::CrashReturnKind::NonResult
                | buri_kernel::verify_core::CrashReturnKind::ResultOkOrUnknown => {
                    let mut crash_for_ok = ps.crash.clone();
                    if ret_kind == buri_kernel::verify_core::CrashReturnKind::ResultOkOrUnknown {
                        crash_for_ok.discharge_sync_ok(result_term, &ps.state);
                    }
                    (crash_for_ok.dirty.len(), crash_for_ok.unknown_dirty)
                }
            };
            let durable_ok = buri_kernel::verify_core::crash_return_durable_ok(
                ret_kind,
                dirty_count,
                unknown_dirty,
            );
            if !durable_ok || !self.prove_bool_expr(&oc.expr, &csub, ps) {
                let fname = self.checked.tables.fn_info(fid).name.clone();
                let msg = if !durable_ok {
                    format!(
                        "`onCrash` durability of `{fname}`: unsynced filesystem write may be lost or partial on crash"
                    )
                } else {
                    format!("`onCrash` obligation of `{fname}`")
                };
                self.fail(oc.span, msg, &ps.state, Some(result_term));
            }
        }
        self.old_subst = saved_old;
        self.contract_locals = saved;

        for tr_info in self.active_transitions.clone() {
            let sname = self.checked.tables.tycon(tr_info.con).name.clone();
            self.with_extracted_ret_struct(&tr_info.extract, result_term, ps, &mut |v, val, p| {
                v.check_struct_transitions_any(&tr_info.invs, &tr_info.prev_terms, val, p, &sname);
            });
        }
        for nmt in self.nested_map_transitions.clone() {
            self.with_extracted_ret_struct(&nmt.extract, result_term, ps, &mut |v, val, p| {
                v.check_nested_map_transitions(
                    nmt.container_con,
                    nmt.field_id,
                    nmt.val_con,
                    &nmt.val_invs,
                    &nmt.prev_containers,
                    val,
                    p,
                );
            });
        }
    }

    fn with_extracted_ret_struct(
        &mut self,
        steps: &[RetExtractStep],
        result_term: &Term,
        ps: &mut PathState,
        check: &mut impl FnMut(&mut Self, &Term, &mut PathState),
    ) {
        let Some((&first, rest)) = steps.split_first() else {
            check(self, result_term, ps);
            return;
        };
        match first {
            RetExtractStep::ResultOk => {
                if !self.return_is_proved_err(result_term, ps) {
                    let known_ok = ps
                        .enum_tags
                        .iter()
                        .find(|(t, (con, var, _))| {
                            (*con == TyConId::RESULT)
                                & (*var == VariantId::OK)
                                & ps.state
                                    .prove(&Fact::Eq((*t).clone(), result_term.clone()))
                                    .is_some()
                        })
                        .and_then(|(_, (_, _, payloads))| payloads.first().cloned());
                    match known_ok {
                        Some(ok_val) => self.with_extracted_ret_struct(rest, &ok_val, ps, check),
                        None => {
                            let mut ok_ps = ps.clone();
                            let ok_val = self.fresh_var();
                            self.assume_enum_ctor(
                                TyConId::RESULT,
                                VariantId::OK,
                                result_term,
                                std::slice::from_ref(&ok_val),
                                &mut ok_ps,
                            );
                            for () in (!ok_ps.state.is_unreachable()).then_some(()).into_iter() {
                                self.with_extracted_ret_struct(rest, &ok_val, &mut ok_ps, check);
                            }
                        }
                    }
                }
            }
            RetExtractStep::OptionSome => match self.known_option_payload(result_term, ps) {
                Some(None) => {}
                Some(Some(some_val)) => self.with_extracted_ret_struct(rest, &some_val, ps, check),
                None => {
                    let mut some_ps = ps.clone();
                    let some_val = self.fresh_var();
                    self.assume_enum_ctor(
                        TyConId::OPTION,
                        VariantId::SOME,
                        result_term,
                        std::slice::from_ref(&some_val),
                        &mut some_ps,
                    );
                    for () in (!some_ps.state.is_unreachable()).then_some(()).into_iter() {
                        self.with_extracted_ret_struct(rest, &some_val, &mut some_ps, check);
                    }
                }
            },
            RetExtractStep::TupleElem(idx) => {
                let elem_val = match result_term {
                    Term::App(cid, args) => {
                        let is_ctor = *cid == self.app_id(AppKey::TupleCtor(args.len() as u32));
                        is_ctor
                            .then(|| args.get(idx).cloned())
                            .flatten()
                            .unwrap_or_else(|| {
                                self.app(AppKey::TupleIndex(idx as u32), vec![result_term.clone()])
                            })
                    }
                    Term::Const(_)
                    | Term::Var(_)
                    | Term::Add(..)
                    | Term::Sub(..)
                    | Term::Mul(..)
                    | Term::TDiv(..) => {
                        self.app(AppKey::TupleIndex(idx as u32), vec![result_term.clone()])
                    }
                };
                self.with_extracted_ret_struct(rest, &elem_val, ps, check);
            }
        }
    }

    fn check_struct_transitions_any(
        &mut self,
        invs: &typed::StructInvariants,
        prev_terms: &[Term],
        new_val: &Term,
        ps: &mut PathState,
        context: &str,
    ) {
        if let [single] = prev_terms {
            self.check_struct_transitions(invs, single, new_val, ps, context);
            return;
        }
        let mut sub = HashMap::new();
        sub.insert(invs.self_local, new_val.clone());
        let saved_locals = self.contract_locals.replace(invs.locals.clone());
        let any_ok = prev_terms.iter().any(|old_val| {
            let mut old_sub = HashMap::new();
            old_sub.insert(invs.self_local, old_val.clone());
            let saved_old = self.old_subst.replace(old_sub);
            let mut probe_ps = ps.clone();
            let ok = invs
                .transitions
                .iter()
                .all(|tr| self.prove_bool_expr(&tr.expr, &sub, &mut probe_ps));
            self.old_subst = saved_old;
            ok
        });
        self.contract_locals = saved_locals;
        if !any_ok {
            for first_prev in prev_terms.first().into_iter() {
                self.check_struct_transitions(invs, first_prev, new_val, ps, context);
            }
        }
    }

    fn check_struct_transitions(
        &mut self,
        invs: &typed::StructInvariants,
        old_val: &Term,
        new_val: &Term,
        ps: &mut PathState,
        context: &str,
    ) {
        let mut sub = HashMap::new();
        sub.insert(invs.self_local, new_val.clone());
        let mut old_sub = HashMap::new();
        old_sub.insert(invs.self_local, old_val.clone());
        let saved_locals = self.contract_locals.replace(invs.locals.clone());
        let saved_old = self.old_subst.replace(old_sub);
        for tr in &invs.transitions {
            if !self.prove_bool_expr(&tr.expr, &sub, ps) {
                let ce = self.find_ce_for_bool_expr(&tr.expr, &sub, ps);
                self.fail_with_ce(
                    tr.span,
                    format!("transition of `{context}`"),
                    &ps.state,
                    Some(new_val),
                    ce,
                );
            }
        }
        self.old_subst = saved_old;
        self.contract_locals = saved_locals;
    }

    #[expect(
        clippy::match_bool,
        reason = "match avoids branch-coverage counters on cycle/bodyless guard"
    )]
    fn assume_call_transitions(
        &mut self,
        callee: FnId,
        arg_terms: &[Term],
        res: &Term,
        ps: &mut PathState,
    ) {
        match buri_kernel::verify_core::can_assume_callee_transitions(
            self.checked.bodies.contains_key(&callee),
            self.callee_in_unmeasured_cycle(callee),
            self.callee_in_same_cycle(callee),
        ) {
            false => return,
            true => {}
        }
        let info = self.checked.tables.fn_info(callee);
        let TyKind::Con(ret_con, _) = info.ret.kind() else {
            return;
        };
        let Some(invs) = self.checked.struct_invariants.get(ret_con).cloned() else {
            return;
        };
        let matching: Vec<Term> = info
            .params
            .iter()
            .zip(arg_terms.iter())
            .filter(|(p, _)| matches!(p.ty.kind(), TyKind::Con(pc, _) if pc == ret_con))
            .map(|(_, at)| at.clone())
            .collect();
        let [prev] = matching.as_slice() else {
            return;
        };
        let mut sub = HashMap::new();
        sub.insert(invs.self_local, res.clone());
        let mut old_sub = HashMap::new();
        old_sub.insert(invs.self_local, prev.clone());
        let saved_old = self.old_subst.replace(old_sub);
        for tr in &invs.transitions {
            self.assume_bool(&tr.expr, true, &sub, ps);
        }
        self.old_subst = saved_old;
    }

    #[allow(clippy::too_many_arguments)]
    fn check_nested_map_transitions(
        &mut self,
        container_con: TyConId,
        field_id: FieldId,
        val_con: TyConId,
        val_invs: &typed::StructInvariants,
        prev_containers: &[Term],
        result_container: &Term,
        ps: &mut PathState,
    ) {
        let old_maps: Vec<Term> = prev_containers
            .iter()
            .map(|pc| self.app(AppKey::Field(container_con, field_id), vec![pc.clone()]))
            .collect();
        let new_map = self.app(
            AppKey::Field(container_con, field_id),
            vec![result_container.clone()],
        );
        let mut cur = new_map;
        let mut inserts: Vec<(Term, Term)> = Vec::new();
        let mut seen_keys: HashSet<Term> = HashSet::new();
        let mut matched_old_map: Option<Term> = None;
        let mut base_verified = false;
        loop {
            if let Some(om) = old_maps.iter().find(|om| {
                ps.state
                    .prove(&Fact::Eq(cur.clone(), (*om).clone()))
                    .is_some()
            }) {
                matched_old_map = Some(om.clone());
                base_verified = true;
                break;
            }
            let def = ps.map_defs.get(&cur).cloned().or_else(|| {
                ps.state
                    .eq_class(&cur)
                    .into_iter()
                    .find_map(|eq| ps.map_defs.get(&eq).cloned())
            });
            match def {
                Some(MapDef::Insert {
                    base,
                    key,
                    value,
                    structural_eq: _,
                }) => {
                    if seen_keys.insert(key.clone()) {
                        inserts.push((key, value));
                    }
                    cur = base;
                }
                Some(MapDef::Remove { base, .. }) => {
                    cur = base;
                }
                Some(MapDef::Empty) => {
                    base_verified = true;
                    break;
                }
                None => break,
            }
        }
        let val_name = self.checked.tables.tycon(val_con).name.clone();
        if !base_verified {
            for tr in &val_invs.transitions {
                self.fail(
                    tr.span,
                    format!(
                        "transition of `{val_name}`: cannot verify nested map base preserves transitions for unmodified keys"
                    ),
                    &ps.state,
                    Some(result_container),
                );
            }
        }
        let check_maps: &[Term] = match &matched_old_map {
            Some(om) => std::slice::from_ref(om),
            None => &old_maps,
        };
        for (key, new_val) in inserts {
            for old_map in check_maps {
                let old_has = self.app(AppKey::MapHas, vec![old_map.clone(), key.clone()]);
                if ps.state.prove(&Fact::BoolFalse(old_has)).is_some() {
                    continue;
                }
                let old_get = self.app(AppKey::MapGet, vec![old_map.clone(), key.clone()]);
                let old_val = ps
                    .enum_tags
                    .get(&old_get)
                    .and_then(|(_, _, payloads)| payloads.first().cloned())
                    .or_else(|| {
                        ps.state.eq_class(&old_get).into_iter().find_map(|eq| {
                            ps.enum_tags
                                .get(&eq)
                                .and_then(|(_, _, payloads)| payloads.first().cloned())
                        })
                    })
                    .unwrap_or_else(|| self.fresh_var());
                self.check_struct_transitions(val_invs, &old_val, &new_val, ps, &val_name);
            }
        }
    }

    fn term_in_int_range(prim: Prim, term: &Term, state: &State) -> bool {
        sym_eval::int_prim_range(prim).is_some_and(|(min_v, max_v)| {
            state
                .prove(&Fact::Le(Term::Const(min_v), term.clone()))
                .is_some()
                & state
                    .prove(&Fact::Le(term.clone(), Term::Const(max_v)))
                    .is_some()
        })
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
        if Self::term_in_int_range(prim, term, state) {
            self.out.no_overflow.insert(span);
        } else {
            self.may_overflow.insert(span);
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
        let Some(rec) = &fc.recurses else {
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

        // Unfold pure measure calls on current arguments (e.g. `shapeCount(xs)`).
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
        self.unfold_pure_call(&cur_m, ps);

        // Standalone well-founded `recurses (m decreases)` on a `lemma`:
        // prove `0 <= next_m < cur_m`.
        let Some(term_cl) = &fc.terminates else {
            let nonneg_goal = Fact::Le(Term::Const(0), next_m.clone());
            if ps.state.prove(&nonneg_goal).is_none() {
                let ce = self.find_ce_for_fact(&nonneg_goal, ps);
                self.fail_with_ce(
                    span,
                    "`recurses` measure stays non-negative (`>= 0`)".to_string(),
                    &ps.state,
                    Some(&next_m),
                    ce,
                );
            }
            let dec_goal = Fact::Lt(next_m, cur_m.clone());
            if ps.state.prove(&dec_goal).is_none() {
                let ce = self.find_ce_for_fact(&dec_goal, ps);
                self.fail_with_ce(
                    span,
                    "`recurses` measure strictly decreases".to_string(),
                    &ps.state,
                    Some(&cur_m),
                    ce,
                );
            }
            return;
        };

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
        let step_goal = match rec.dir {
            RecurseDir::Increases => Fact::Lt(cur_m.clone(), next_m.clone()),
            RecurseDir::Decreases => Fact::Lt(next_m.clone(), cur_m.clone()),
        };
        if ps.state.prove(&step_goal).is_none() {
            let dir_word = match rec.dir {
                RecurseDir::Increases => "increases",
                RecurseDir::Decreases => "decreases",
            };
            let ce = self.find_ce_for_fact(&step_goal, ps);
            self.fail_with_ce(
                span,
                format!("`recurses` measure strictly {dir_word}"),
                &ps.state,
                Some(&cur_m),
                ce,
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
            | ExprKind::And { .. }
            | ExprKind::Or { .. }
            | ExprKind::Try { .. }
            | ExprKind::Forall(_)
            | ExprKind::Old(_)
            | ExprKind::Loop { .. }
            | ExprKind::Continue { .. }
            | ExprKind::Closure { .. }
            | ExprKind::Prim { .. }
            | ExprKind::Unary { .. }
            | ExprKind::Template { .. }
            | ExprKind::CtxLit { .. }
            | ExprKind::CtxGet { .. }
            | ExprKind::CtxCall { .. }
            | ExprKind::Intrinsic { .. }
            | ExprKind::Error => false,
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

    /// Check well-founded mutual recursion (`0 <= next_m < cur_m`) between two
    /// members of the same cyclic lemma SCC.
    fn check_mutual_recursive_call(
        &mut self,
        caller: FnId,
        callee: FnId,
        arg_terms: &[Term],
        span: Span,
        ps: &mut PathState,
    ) {
        let dec_rec = |fid: FnId| {
            self.checked.fn_contracts.get(&fid).and_then(|fc| {
                fc.recurses
                    .as_ref()
                    .filter(|r| r.dir == RecurseDir::Decreases)
                    .map(|r| (fc.clone(), r.clone()))
            })
        };
        let (Some((caller_fc, caller_rec)), Some((callee_fc, callee_rec))) =
            (dec_rec(caller), dec_rec(callee))
        else {
            self.fail(
                span,
                "mutual recursion requires a `decreases` measure on both caller and callee"
                    .to_string(),
                &ps.state,
                None,
            );
            return;
        };
        let mut cur_sub = HashMap::new();
        for (cl, pt) in caller_fc.params.iter().zip(self.param_terms.iter()) {
            cur_sub.insert(*cl, pt.clone());
        }
        let mut next_sub = HashMap::new();
        for (pl, at) in callee_fc.params.iter().zip(arg_terms.iter()) {
            next_sub.insert(*pl, at.clone());
        }
        let (Some(cur_m), Some(next_m)) = (
            self.expr_to_term(&caller_rec.expr, &cur_sub, ps),
            self.expr_to_term(&callee_rec.expr, &next_sub, ps),
        ) else {
            self.fail(
                span,
                "mutual lemma recursion measure progress".to_string(),
                &ps.state,
                None,
            );
            return;
        };
        self.unfold_pure_call(&cur_m, ps);
        if ps
            .state
            .prove(&Fact::Le(Term::Const(0), next_m.clone()))
            .is_none()
        {
            self.fail(
                span,
                "mutual lemma `recurses` measure stays non-negative (`>= 0`)".to_string(),
                &ps.state,
                Some(&next_m),
            );
        }
        if ps.state.prove(&Fact::Lt(next_m, cur_m.clone())).is_none() {
            let cname = self.checked.tables.fn_info(callee).name.clone();
            self.fail(
                span,
                format!("mutual lemma call to `{cname}` strictly decreases `recurses` measure"),
                &ps.state,
                Some(&cur_m),
            );
        }
    }
}

fn mark_option_pair_coverage(pat: &typed::Pattern, covered: &mut [bool; 4]) {
    let PatKind::Tuple(elems) = &pat.kind else {
        return;
    };
    let opt_match = |p: &typed::Pattern| -> Option<[bool; 2]> {
        match &p.kind {
            PatKind::Wild | PatKind::Bind { sub: None, .. } => Some([true, true]),
            PatKind::Variant {
                variant, fields, ..
            } => {
                if *variant == VariantId::NONE {
                    Some([true, false])
                } else {
                    fields
                        .iter()
                        .all(|f| {
                            matches!(
                                f.pattern.kind,
                                PatKind::Wild | PatKind::Bind { sub: None, .. }
                            )
                        })
                        .then_some([false, true])
                }
            }
            PatKind::Bind { .. }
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
            | PatKind::Error => None,
        }
    };
    let (Some([a0, a1]), Some([b0, b1])) = (
        elems.first().and_then(opt_match),
        elems.get(1).and_then(opt_match),
    ) else {
        return;
    };
    let [c0, c1, c2, c3] = covered;
    *c0 |= a0 & b0;
    *c1 |= a0 & b1;
    *c2 |= a1 & b0;
    *c3 |= a1 & b1;
}

/// Classify whether a contract predicate can execute at runtime in bounded
/// tests (`Executable`) or must be treated as proof-only (`ProofOnly`, e.g.
/// unbounded `forall` or `ghost` field reads).
pub(crate) fn classify_executability(
    checked: &Checked,
    expr: &Expr,
) -> crate::report::Executability {
    if is_proof_only_expr(checked, expr) {
        crate::report::Executability::ProofOnly
    } else {
        crate::report::Executability::Executable
    }
}

fn is_proof_only_expr(checked: &Checked, expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Forall(_) => true,
        ExprKind::Field { base, index } => {
            let is_ghost = matches!(base.ty.kind(), TyKind::Con(con, _) if matches!(
                &checked.tables.tycon(*con).def,
                TyDef::Struct { fields, .. } if fields.get(*index).ghost
            ));
            is_ghost || is_proof_only_expr(checked, base)
        }
        ExprKind::Unary { arg, .. }
        | ExprKind::Old(arg)
        | ExprKind::TupleIndex { base: arg, .. } => is_proof_only_expr(checked, arg),
        ExprKind::Prim { args, .. } => args.iter().any(|a| is_proof_only_expr(checked, a)),
        ExprKind::CallFn { args, .. } | ExprKind::CallTrait { args, .. } => {
            args.iter().any(|a| is_proof_only_expr(checked, a))
        }
        ExprKind::And { lhs, rhs } | ExprKind::Or { lhs, rhs } => {
            [lhs, rhs].iter().any(|e| is_proof_only_expr(checked, e))
        }
        ExprKind::If { cond, then, else_ } => [cond, then, else_]
            .iter()
            .any(|e| is_proof_only_expr(checked, e)),
        ExprKind::Block { tail, .. } => tail
            .as_deref()
            .is_some_and(|t| is_proof_only_expr(checked, t)),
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
        | ExprKind::CallValue { .. }
        | ExprKind::CallFunc { .. }
        | ExprKind::StructLit { .. }
        | ExprKind::StructUpdate { .. }
        | ExprKind::EnumLit { .. }
        | ExprKind::Tuple(_)
        | ExprKind::Array { .. }
        | ExprKind::Index { .. }
        | ExprKind::Match { .. }
        | ExprKind::Lambda { .. }
        | ExprKind::Try { .. }
        | ExprKind::Loop { .. }
        | ExprKind::Continue { .. }
        | ExprKind::Closure { .. }
        | ExprKind::Template { .. }
        | ExprKind::CtxLit { .. }
        | ExprKind::CtxGet { .. }
        | ExprKind::CtxCall { .. }
        | ExprKind::Intrinsic { .. }
        | ExprKind::Error => false,
    }
}

fn collect_unextractable_transition_cons(
    tables: &buri_semantics::compiler::semantics::types::Tables,
    ty: Ty,
    targets: &HashSet<TyConId>,
    seen: &mut HashSet<TyConId>,
    out: &mut Vec<TyConId>,
) {
    if targets.is_empty() {
        return;
    }
    match ty.kind() {
        TyKind::Array(elem) => {
            collect_unextractable_transition_cons(tables, *elem, targets, seen, out);
        }
        TyKind::Tuple(elems) => {
            for elem in elems.iter() {
                collect_unextractable_transition_cons(tables, *elem, targets, seen, out);
            }
        }
        TyKind::Con(con, args) => {
            if targets.contains(con) {
                out.push(*con);
            }
            for arg in args.iter() {
                collect_unextractable_transition_cons(tables, *arg, targets, seen, out);
            }
            if seen.insert(*con) {
                match &tables.tycon(*con).def {
                    TyDef::Prim(_) => {}
                    TyDef::Struct { fields, .. } => {
                        for f in fields.iter() {
                            collect_unextractable_transition_cons(tables, f.ty, targets, seen, out);
                        }
                    }
                    TyDef::Enum { variants } => {
                        for v in variants.iter() {
                            for f in v.fields.iter() {
                                collect_unextractable_transition_cons(
                                    tables, f.ty, targets, seen, out,
                                );
                            }
                        }
                    }
                }
            }
        }
        TyKind::Fn(params, ret) => {
            for p in params.iter() {
                collect_unextractable_transition_cons(tables, *p, targets, seen, out);
            }
            collect_unextractable_transition_cons(tables, *ret, targets, seen, out);
        }
        TyKind::Var(_)
        | TyKind::Param(_)
        | TyKind::Unit
        | TyKind::Ctx(..)
        | TyKind::SelfTy
        | TyKind::Error => {}
    }
}

fn collect_ret_structs(
    tables: &buri_semantics::compiler::semantics::types::Tables,
    ty: Ty,
    targets: &HashSet<TyConId>,
    path: &mut Vec<RetExtractStep>,
    out: &mut Vec<(TyConId, Vec<RetExtractStep>)>,
    unextractable: &mut Vec<TyConId>,
) {
    match ty.kind() {
        TyKind::Con(con, args) => {
            if *con == TyConId::RESULT {
                for ok_ty in args.first().into_iter() {
                    path.push(RetExtractStep::ResultOk);
                    collect_ret_structs(tables, *ok_ty, targets, path, out, unextractable);
                    path.pop();
                }
                for err_ty in args.get(1).into_iter() {
                    collect_unextractable_transition_cons(
                        tables,
                        *err_ty,
                        targets,
                        &mut HashSet::new(),
                        unextractable,
                    );
                }
            } else if *con == TyConId::OPTION {
                for some_ty in args.first().into_iter() {
                    path.push(RetExtractStep::OptionSome);
                    collect_ret_structs(tables, *some_ty, targets, path, out, unextractable);
                    path.pop();
                }
            } else {
                out.push((*con, path.clone()));
                if !targets.contains(con) {
                    collect_unextractable_transition_cons(
                        tables,
                        ty,
                        targets,
                        &mut HashSet::new(),
                        unextractable,
                    );
                } else if targets.len() > 1 {
                    let mut other_targets = targets.clone();
                    other_targets.remove(con);
                    collect_unextractable_transition_cons(
                        tables,
                        ty,
                        &other_targets,
                        &mut HashSet::new(),
                        unextractable,
                    );
                }
            }
        }
        TyKind::Tuple(elems) => {
            for (idx, elem_ty) in elems.iter().enumerate() {
                path.push(RetExtractStep::TupleElem(idx));
                collect_ret_structs(tables, *elem_ty, targets, path, out, unextractable);
                path.pop();
            }
        }
        TyKind::Array(elem) => {
            collect_unextractable_transition_cons(
                tables,
                *elem,
                targets,
                &mut HashSet::new(),
                unextractable,
            );
        }
        TyKind::Fn(..) => {
            collect_unextractable_transition_cons(
                tables,
                ty,
                targets,
                &mut HashSet::new(),
                unextractable,
            );
        }
        TyKind::Var(_)
        | TyKind::Param(_)
        | TyKind::Unit
        | TyKind::Ctx(..)
        | TyKind::SelfTy
        | TyKind::Error => {}
    }
}

/// Verify one function body against its contracts and obligations.
pub fn verify_fn(
    checked: &Checked,
    fid: FnId,
    body: &typed::Body,
    cycles: &LemmaCycles,
) -> (
    VerifiedFn,
    Vec<Diagnostic>,
    Vec<crate::report::ObligationRecord>,
    HashSet<FnId>,
) {
    let mut v = FnVerifier::new(checked, cycles, Some(fid), &body.locals);
    let mut ps = PathState::new();
    let mut subst: HashMap<LocalId, Term> = HashMap::new();

    // Reject circular lemma dependencies lacking a well-founded `recurses` measure.
    if let Some(d) = cycles.check_fn_measure(checked, fid) {
        v.diags.push(d);
        v.diag_counterexamples.push(None);
    }

    // Proof-only lemmas cannot depend on runtime effects (other than `Allocator`).
    let fn_info = checked.tables.fn_info(fid);
    if fn_info.is_lemma && !v.is_pure_or_alloc_only(fid) {
        let fname = fn_info.name.clone();
        v.fail(
            fn_info.span,
            format!("lemma `{fname}` cannot require runtime effects"),
            &ps.state,
            None,
        );
    }

    // Bind function parameters and assume struct invariants, integer width bounds,
    // & non-negative lengths.
    for &p in &body.params {
        let pt = v.fresh_var();
        let pinfo = body.locals.get(p);
        let pty = pinfo.ty;
        v.name_term(&pt, pinfo.name.to_string());
        v.param_terms.push(pt.clone());
        v.param_tys.push(pty);
        subst.insert(p, pt.clone());
        v.assume_struct_invariants(&pty, &pt, &mut ps);
        if let Some((min_v, max_v)) =
            sym_eval::int_prim_of(checked, &pty).and_then(sym_eval::int_prim_range)
        {
            ps.state.assume(Fact::Le(Term::Const(min_v), pt.clone()));
            ps.state.assume(Fact::Le(pt.clone(), Term::Const(max_v)));
        }
        if sym_eval::is_list_or_str(checked, &pty) {
            let len = v.app(AppKey::ArrayLen, vec![pt]);
            ps.state.assume(Fact::Le(Term::Const(0), len.clone()));
            ps.state
                .assume(Fact::Le(len, Term::Const(i64::MAX as i128)));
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
            if !fc.requires.is_empty() {
                v.assumptions.insert(format!("requires:{}", fn_info.name));
            }
            if let Some(first_req) = fc.requires.first() {
                if ps.state.is_contradictory() || crate::smt::is_linear_unsat(&ps.state.env) {
                    let fname = checked.tables.fn_info(fid).name.clone();
                    v.fail(
                        first_req.span,
                        format!("vacuous precondition (`requires` of `{fname}` are contradictory)"),
                        &ps.state,
                        None,
                    );
                }
            }
        }
    }

    // Detect direct or arbitrarily nested (`Result<_, E>`, `Option<_>`,
    // `(..., _, ...)`) struct `transition` obligations and nested `Map<K, V>`
    // container fields whose values carry `transition` clauses. If a
    // transition-bearing parameter struct appears inside an un-extractable
    // return container (e.g. `[S]`, `Wrap { s: S }`, `Result<_, S>`), fail
    // closed instead of silently skipping the transition check.
    let transition_param_cons: HashSet<TyConId> = v
        .param_tys
        .iter()
        .filter_map(|pty| match pty.kind() {
            TyKind::Con(con, _) => {
                let has_direct = checked
                    .struct_invariants
                    .get(con)
                    .is_some_and(|invs| !invs.transitions.is_empty());
                let has_nested_map = match &checked.tables.tycon(*con).def {
                    TyDef::Struct { fields, .. } => fields.iter().any(|fdef| {
                        matches!(
                            fdef.ty.kind(),
                            TyKind::Con(mc, [_, vt])
                                if checked.map_module == Some(checked.tables.tycon(*mc).module)
                                    && matches!(
                                        vt.kind(),
                                        TyKind::Con(vc, _)
                                            if checked
                                                .struct_invariants
                                                .get(vc)
                                                .is_some_and(|invs| !invs.transitions.is_empty())
                                    )
                        )
                    }),
                    TyDef::Prim(_) | TyDef::Enum { .. } => false,
                };
                (has_direct | has_nested_map).then_some(*con)
            }
            TyKind::Var(_)
            | TyKind::Param(_)
            | TyKind::Array(_)
            | TyKind::Tuple(_)
            | TyKind::Fn(..)
            | TyKind::Unit
            | TyKind::Ctx(..)
            | TyKind::SelfTy
            | TyKind::Error => None,
        })
        .collect();

    let ret_ty = fn_info.ret;
    let mut ret_structs: Vec<(TyConId, Vec<RetExtractStep>)> = Vec::new();
    let mut unextractable: Vec<TyConId> = Vec::new();
    collect_ret_structs(
        &checked.tables,
        ret_ty,
        &transition_param_cons,
        &mut Vec::new(),
        &mut ret_structs,
        &mut unextractable,
    );
    let mut reported_unextractable = HashSet::new();
    for con in unextractable {
        if reported_unextractable.insert(con) {
            let sname = checked.tables.tycon(con).name.clone();
            v.fail(
                fn_info.span,
                format!("transition of `{sname}` inside unextractable return container"),
                &ps.state,
                None,
            );
        }
    }

    for (ret_con, extract) in ret_structs {
        let matching_params: Vec<Term> = v
            .param_terms
            .iter()
            .zip(v.param_tys.iter())
            .filter(|(_, pty)| matches!(pty.kind(), TyKind::Con(pc, _) if *pc == ret_con))
            .map(|(pt, _)| pt.clone())
            .collect();
        if !matching_params.is_empty() {
            if let Some(invs) = checked
                .struct_invariants
                .get(&ret_con)
                .filter(|invs| !invs.transitions.is_empty())
            {
                v.active_transitions.push(ActiveTransition {
                    con: ret_con,
                    extract: extract.clone(),
                    prev_terms: matching_params.clone(),
                    invs: std::sync::Arc::clone(invs),
                });
            }
            if let TyDef::Struct { fields, .. } = &checked.tables.tycon(ret_con).def {
                for (i, fdef) in fields.iter().enumerate() {
                    let fid_idx = FieldId::declared(i);
                    if let TyKind::Con(mc, [_, vt]) = fdef.ty.kind() {
                        if checked.map_module == Some(checked.tables.tycon(*mc).module) {
                            if let TyKind::Con(vc, _) = vt.kind() {
                                if let Some(val_invs) = checked
                                    .struct_invariants
                                    .get(vc)
                                    .filter(|invs| !invs.transitions.is_empty())
                                {
                                    v.nested_map_transitions.push(NestedMapTransition {
                                        container_con: ret_con,
                                        extract: extract.clone(),
                                        field_id: fid_idx,
                                        val_con: *vc,
                                        val_invs: std::sync::Arc::clone(val_invs),
                                        prev_containers: matching_params.clone(),
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Walk and verify the function body (checking `ensures` and struct
    // `transition` rules branch-sensitively across tail branches).
    let needs_return_check = contracts
        .as_ref()
        .is_some_and(|fc| !fc.ensures.is_empty() || !fc.on_crash.is_empty())
        || !v.active_transitions.is_empty()
        || !v.nested_map_transitions.is_empty();
    if needs_return_check {
        let fc = contracts
            .clone()
            .unwrap_or_else(|| std::sync::Arc::new(typed::FnContracts::default()));
        v.active_ensures = Some((fid, std::sync::Arc::clone(&fc)));
        v.verify_return_expr(fid, &body.expr, &mut subst, &mut ps, &fc);
    } else {
        let _ = v.verify_expr(&body.expr, &mut subst, &mut ps);
    }
    v.finalize_verified_spans();
    if v.diags.is_empty() && v.active_transitions.is_empty() && v.nested_map_transitions.is_empty()
    {
        v.out.vc_certified = crate::vc_bridge::certify_fn(checked, fid, body, &v.out);
    }

    let fn_assumptions: Vec<String> = v.assumptions.iter().cloned().collect();
    let mut obligations = Vec::new();
    let item = fn_info.name.clone();
    let mut consumed_diag = vec![false; v.diags.len()];
    let mut consume_matching = |pred: &dyn Fn(&Diagnostic) -> bool| -> (bool, Option<String>) {
        let mut matched = false;
        let mut ce = None;
        for ((d, consumed), diag_ce) in v
            .diags
            .iter()
            .zip(&mut consumed_diag)
            .zip(&v.diag_counterexamples)
        {
            if pred(d) {
                matched = true;
                *consumed = true;
                if ce.is_none() {
                    ce = diag_ce.clone();
                }
            }
        }
        (matched, ce)
    };
    for tr_info in &v.active_transitions {
        for (idx, tr) in tr_info.invs.transitions.iter().enumerate() {
            let tr_span = tr.span;
            let (failed, ce) = consume_matching(&|d| d.span == tr_span);
            obligations.push(crate::report::ObligationRecord {
                item: item.clone(),
                kind: "transition",
                label: idx.saturating_add(1).to_string(),
                engine: "native",
                status: if failed {
                    crate::report::ObligationStatus::Refuted
                } else {
                    crate::report::ObligationStatus::Proved
                },
                executability: classify_executability(checked, &tr.expr),
                span: tr.span,
                counterexample: failed.then_some(ce).flatten(),
                assumptions: fn_assumptions.clone(),
            });
        }
    }
    if let Some(fc) = &contracts {
        for (idx, ens) in fc.ensures.iter().enumerate() {
            let label = ens
                .name
                .clone()
                .unwrap_or_else(|| idx.saturating_add(1).to_string());
            let ens_span = ens.span;
            let (failed, ce) = consume_matching(&|d| d.span == ens_span);
            obligations.push(crate::report::ObligationRecord {
                item: item.clone(),
                kind: "ensures",
                label,
                engine: "native",
                status: if failed {
                    crate::report::ObligationStatus::Refuted
                } else {
                    crate::report::ObligationStatus::Proved
                },
                executability: classify_executability(checked, &ens.expr),
                span: ens.span,
                counterexample: failed.then_some(ce).flatten(),
                assumptions: fn_assumptions.clone(),
            });
        }
        for (idx, oc) in fc.on_crash.iter().enumerate() {
            let label = oc
                .name
                .clone()
                .unwrap_or_else(|| idx.saturating_add(1).to_string());
            let oc_span = oc.span;
            let (failed, ce) = consume_matching(&|d| d.span == oc_span);
            obligations.push(crate::report::ObligationRecord {
                item: item.clone(),
                kind: "onCrash",
                label,
                engine: "native",
                status: if failed {
                    crate::report::ObligationStatus::Refuted
                } else {
                    crate::report::ObligationStatus::Proved
                },
                executability: classify_executability(checked, &oc.expr),
                span: oc.span,
                counterexample: failed.then_some(ce).flatten(),
                assumptions: fn_assumptions.clone(),
            });
        }
        if let Some(rec) = &fc.recurses {
            let label = rec.name.clone().unwrap_or_else(|| "1".to_string());
            let (failed, ce) = consume_matching(&|d| d.message.contains("measure"));
            obligations.push(crate::report::ObligationRecord {
                item: item.clone(),
                kind: "decreases",
                label,
                engine: "native",
                status: if failed {
                    crate::report::ObligationStatus::Refuted
                } else {
                    crate::report::ObligationStatus::Proved
                },
                executability: crate::report::Executability::Executable,
                span: rec.span,
                counterexample: failed.then_some(ce).flatten(),
                assumptions: fn_assumptions.clone(),
            });
        }
    }
    // Emit a refuted obligation for EVERY remaining failing check (struct
    // invariants, callee preconditions, vacuous preconditions, nested
    // transitions, etc.) at its exact source span, even when other named
    // obligations on this function passed.
    let mut body_idx: usize = 0;
    for (i, d) in v.diags.iter().enumerate() {
        if consumed_diag.get(i).copied().unwrap_or(false) {
            continue;
        }
        body_idx = body_idx.saturating_add(1);
        obligations.push(crate::report::ObligationRecord {
            item: item.clone(),
            kind: "body",
            label: body_idx.to_string(),
            engine: "native",
            status: crate::report::ObligationStatus::Refuted,
            executability: crate::report::Executability::Executable,
            span: d.span,
            counterexample: v.diag_counterexamples.get(i).cloned().flatten(),
            assumptions: fn_assumptions.clone(),
        });
    }
    if obligations.is_empty() {
        obligations.push(crate::report::ObligationRecord {
            item,
            kind: "body",
            label: "1".to_string(),
            engine: "native",
            status: crate::report::ObligationStatus::Proved,
            executability: crate::report::Executability::Executable,
            span: fn_info.span,
            counterexample: None,
            assumptions: fn_assumptions,
        });
    }

    (v.out, v.diags, obligations, v.unfolded_fns)
}

fn is_irrefutable_pat(pat: &typed::Pattern) -> bool {
    match &pat.kind {
        PatKind::Wild | PatKind::Unit => true,
        PatKind::Bind { sub: None, .. } => true,
        PatKind::Bind {
            sub: Some(inner), ..
        } => is_irrefutable_pat(inner),
        PatKind::Tuple(elems) => elems.iter().all(is_irrefutable_pat),
        PatKind::Struct { fields, .. } => fields.iter().all(|f| is_irrefutable_pat(&f.pattern)),
        PatKind::Int(..)
        | PatKind::Float(_)
        | PatKind::Number { .. }
        | PatKind::Str(_)
        | PatKind::Char(_)
        | PatKind::Bool(_)
        | PatKind::Variant { .. }
        | PatKind::Array { .. }
        | PatKind::Or(_)
        | PatKind::Error => false,
    }
}

fn combine_dnf(lhs: &[Vec<Fact>], rhs: &[Vec<Fact>]) -> Vec<Vec<Fact>> {
    let mut out = Vec::new();
    for l in lhs {
        for r in rhs {
            if out.len() >= 8 {
                return out;
            }
            let mut merged = l.clone();
            merged.extend(r.iter().cloned());
            out.push(merged);
        }
    }
    out
}

/// Verify one module-level `let` constant initializer against its obligations.
pub fn verify_const(
    checked: &Checked,
    expr: &Expr,
    locals: &typed::Locals,
    cycles: &LemmaCycles,
) -> (VerifiedFn, Vec<Diagnostic>) {
    let mut v = FnVerifier::new(checked, cycles, None, locals);
    let mut ps = PathState::new();
    let mut subst: HashMap<LocalId, Term> = HashMap::new();
    let _ = v.verify_expr(expr, &mut subst, &mut ps);
    v.finalize_verified_spans();
    (v.out, v.diags)
}
