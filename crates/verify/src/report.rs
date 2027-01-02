//! Structured verification obligations and machine-readable JSON reporting.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use buri_diagnostics::diagnostics::{json_str_into, Diagnostic, Diagnostics, FileId, Span};

use crate::ir::VerificationProgram;

/// Verification outcome for one obligation.
///
/// Only [`ObligationStatus::Proved`] satisfies a required obligation; every
/// other status fails closed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ObligationStatus {
    /// Obligation discharged by the verifier / certificate checker / Lean kernel.
    Proved,
    /// Concrete counterexample or falsifying violation found.
    Refuted,
    /// Verifier could not prove or concretely refute (e.g. budget/timeout/incomplete solver/missing Lean).
    Unknown,
    /// Verification encountered an explicitly unsupported construct.
    Unsupported,
}

impl ObligationStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ObligationStatus::Proved => "proved",
            ObligationStatus::Refuted => "refuted",
            ObligationStatus::Unknown => "unknown",
            ObligationStatus::Unsupported => "unsupported",
        }
    }

    pub fn is_proved(self) -> bool {
        matches!(self, ObligationStatus::Proved)
    }

    /// Combine two path outcomes for the same obligation fail-closed:
    /// `Refuted` > `Unknown` > `Unsupported` > `Proved`.
    pub fn merge(self, other: ObligationStatus) -> ObligationStatus {
        match (self, other) {
            (ObligationStatus::Refuted, _) | (_, ObligationStatus::Refuted) => {
                ObligationStatus::Refuted
            }
            (ObligationStatus::Unknown, _) | (_, ObligationStatus::Unknown) => {
                ObligationStatus::Unknown
            }
            (ObligationStatus::Unsupported, _) | (_, ObligationStatus::Unsupported) => {
                ObligationStatus::Unsupported
            }
            (ObligationStatus::Proved, ObligationStatus::Proved) => ObligationStatus::Proved,
        }
    }
}

/// Whether a contract predicate can execute at runtime in bounded tests.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Executability {
    Executable,
    ProofOnly,
}

impl Executability {
    pub fn as_str(self) -> &'static str {
        match self {
            Executability::Executable => "executable",
            Executability::ProofOnly => "proof_only",
        }
    }
}

/// One checked verification obligation with a stable identity.
#[derive(Clone, Debug)]
pub struct ObligationRecord {
    pub item: String,
    pub kind: &'static str,
    pub label: String,
    pub engine: &'static str,
    pub status: ObligationStatus,
    pub executability: Executability,
    pub span: Span,
    pub counterexample: Option<String>,
    pub assumptions: Vec<String>,
}

/// Outcome of a `--lean` audit run, explicitly separating export from verification.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LeanAuditStatus {
    Verified,
    LeanUnavailable,
    Failed,
}

impl LeanAuditStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            LeanAuditStatus::Verified => "verified",
            LeanAuditStatus::LeanUnavailable => "lean_unavailable",
            LeanAuditStatus::Failed => "failed",
        }
    }
}

/// One declaration audited by `Audit.lean`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LeanAuditDeclaration {
    pub package: String,
    pub name: String,
    pub kind: &'static str,
    pub status: ObligationStatus,
}

/// One Lean source file (generated or handwritten) hashed during `--lean` audit.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LeanAuditSource {
    pub package: String,
    pub path: String,
    pub sha256: String,
}

/// Complete manifest of checked Lean declarations and source hashes.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LeanAuditReport {
    pub status: LeanAuditStatus,
    pub declarations: Vec<LeanAuditDeclaration>,
    pub sources: Vec<LeanAuditSource>,
}

/// Standardized telemetry emitted by bounded model checking / exploration runs.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct BoundedTelemetry {
    pub explored_states: u64,
    pub explored_edges: u64,
    pub explored_actions: u64,
    pub limit_hit: bool,
    pub reachable_faults: Vec<String>,
    pub unreachable_faults: Vec<String>,
    pub minimized_trace: Vec<String>,
    pub projected_states: Option<u64>,
    pub full_states: Option<u64>,
}

/// Stratified top-level evidence counts for a [`VerificationReport`].
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct StratifiedSummary {
    pub proved: usize,
    pub inductively_proved: usize,
    pub bounded: usize,
    pub refuted: usize,
    pub unknown: usize,
    pub unsupported: usize,
    pub skipped: usize,
}

/// One expected obligation independently derived from [`VerificationProgram`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ExpectedObligation {
    pub item: String,
    pub kind: &'static str,
    pub span: Span,
}

/// Independently enumerate expected top-level obligations from the lowered
/// [`VerificationProgram`] so [`VerificationReport::reconcile_inventory`] can
/// fail closed if any obligation was silently skipped.
pub fn expected_obligations(
    program: &VerificationProgram,
    files: Option<&[FileId]>,
) -> Vec<ExpectedObligation> {
    let mut expected = Vec::new();
    for func in program.functions.values() {
        match func.needs_verification {
            true => {}
            false => continue,
        }
        match files {
            Some(fs) => match fs.contains(&func.span.file) {
                true => {}
                false => continue,
            },
            None => {}
        }
        match (func.is_trait_implementation, func.requires.is_empty()) {
            (true, false) => continue,
            _ => {}
        }
        match (&func.body, func.is_stdlib) {
            (None, true) => continue,
            _ => {}
        }
        for ens in &func.ensures {
            expected.push(ExpectedObligation {
                item: func.name.clone(),
                kind: "ensures",
                span: ens.span,
            });
        }
        for oc in &func.on_crash {
            expected.push(ExpectedObligation {
                item: func.name.clone(),
                kind: "onCrash",
                span: oc.span,
            });
        }
        match (&func.recurses, &func.body) {
            (Some(rec), Some(body)) => match expr_calls_self(body, func.id) {
                true => expected.push(ExpectedObligation {
                    item: func.name.clone(),
                    kind: "decreases",
                    span: rec.span,
                }),
                false => {}
            },
            _ => {}
        }
    }
    for refinement in &program.refinements {
        match files {
            Some(fs) => match fs.contains(&refinement.span.file) {
                true => {}
                false => continue,
            },
            None => {}
        }
        for ob in &refinement.obligations {
            expected.push(ExpectedObligation {
                item: refinement.name.clone(),
                kind: "refinement",
                span: ob.span,
            });
        }
    }
    expected
}

/// Aggregated verification report across all checked targets.
#[derive(Clone, Default, Debug)]
pub struct VerificationReport {
    pub obligations: Vec<ObligationRecord>,
    pub lean_audit: Option<LeanAuditReport>,
    pub bounded_telemetry: Option<BoundedTelemetry>,
    pub skipped_items: usize,
}

fn record_summary_status(
    summary: &mut StratifiedSummary,
    engine: &str,
    kind: &str,
    status: ObligationStatus,
) {
    match status {
        ObligationStatus::Proved => match (engine, kind) {
            ("bounded", _) => summary.bounded = summary.bounded.saturating_add(1),
            ("lean", _) | (_, "decreases") => {
                summary.inductively_proved = summary.inductively_proved.saturating_add(1);
            }
            _ => summary.proved = summary.proved.saturating_add(1),
        },
        ObligationStatus::Refuted => summary.refuted = summary.refuted.saturating_add(1),
        ObligationStatus::Unknown => summary.unknown = summary.unknown.saturating_add(1),
        ObligationStatus::Unsupported => {
            summary.unsupported = summary.unsupported.saturating_add(1);
        }
    }
}

impl VerificationReport {
    /// Compute stratified top-level evidence counts across merged obligations
    /// (so a refuted/unknown obligation with multiple paths never inflates `proved`).
    pub fn stratified_summary(&self) -> StratifiedSummary {
        type ObligationKey<'a> = (FileId, &'a str, &'static str, &'a str, u32);
        let mut grouped: BTreeMap<ObligationKey<'_>, (&'static str, ObligationStatus)> =
            BTreeMap::new();
        for o in &self.obligations {
            let key = (
                o.span.file,
                o.item.as_str(),
                o.kind,
                o.label.as_str(),
                o.span.start,
            );
            grouped
                .entry(key)
                .and_modify(|(_, st)| *st = st.merge(o.status))
                .or_insert((o.engine, o.status));
        }
        let mut s = StratifiedSummary {
            skipped: self.skipped_items,
            ..StratifiedSummary::default()
        };
        for ((_, _, kind, _, _), (engine, status)) in grouped {
            record_summary_status(&mut s, engine, kind, status);
        }
        s
    }

    pub fn extend(&mut self, other: VerificationReport) {
        self.obligations.extend(other.obligations);
        self.skipped_items = self.skipped_items.saturating_add(other.skipped_items);
        match (&mut self.bounded_telemetry, other.bounded_telemetry) {
            (None, Some(bt)) => self.bounded_telemetry = Some(bt),
            (Some(a), Some(b)) => {
                a.explored_states = a.explored_states.saturating_add(b.explored_states);
                a.explored_edges = a.explored_edges.saturating_add(b.explored_edges);
                a.explored_actions = a.explored_actions.saturating_add(b.explored_actions);
                a.limit_hit |= b.limit_hit;
                let mut reach: BTreeSet<String> = a.reachable_faults.drain(..).collect();
                reach.extend(b.reachable_faults);
                let mut unreach: BTreeSet<String> = a.unreachable_faults.drain(..).collect();
                unreach.extend(b.unreachable_faults);
                unreach.retain(|f| !reach.contains(f));
                a.reachable_faults = reach.into_iter().collect();
                a.unreachable_faults = unreach.into_iter().collect();
                a.projected_states = match (a.projected_states, b.projected_states) {
                    (Some(x), Some(y)) => Some(x.saturating_add(y)),
                    (Some(x), None) | (None, Some(x)) => Some(x),
                    (None, None) => None,
                };
                a.full_states = match (a.full_states, b.full_states) {
                    (Some(x), Some(y)) => Some(x.saturating_add(y)),
                    (Some(x), None) | (None, Some(x)) => Some(x),
                    (None, None) => None,
                };
                match (a.minimized_trace.is_empty(), b.minimized_trace.is_empty()) {
                    (true, false) => a.minimized_trace = b.minimized_trace,
                    _ => {}
                }
            }
            (_, None) => {}
        }
        if let Some(other_lean) = other.lean_audit {
            match &mut self.lean_audit {
                None => self.lean_audit = Some(other_lean),
                Some(existing) => {
                    existing.status = match (existing.status, other_lean.status) {
                        (LeanAuditStatus::Failed, _) | (_, LeanAuditStatus::Failed) => {
                            LeanAuditStatus::Failed
                        }
                        (LeanAuditStatus::LeanUnavailable, _)
                        | (_, LeanAuditStatus::LeanUnavailable) => LeanAuditStatus::LeanUnavailable,
                        (LeanAuditStatus::Verified, LeanAuditStatus::Verified) => {
                            LeanAuditStatus::Verified
                        }
                    };
                    existing.declarations.extend(other_lean.declarations);
                    existing.sources.extend(other_lean.sources);
                }
            }
        }
    }

    /// Returns `true` iff every emitted failure diagnostic in `diags` is
    /// represented by a non-`Proved` record in this report.
    pub fn all_diagnostics_represented(
        &self,
        diags: &[buri_diagnostics::diagnostics::Diagnostic],
    ) -> bool {
        diags.iter().all(|d| {
            self.obligations.iter().any(|o| {
                (!o.status.is_proved())
                    & ((o.span == d.span)
                        | ((o.kind == "decreases") & d.message.contains("measure")))
            })
        })
    }

    /// Returns `true` iff any obligation in this report is not `Proved` or any
    /// bounded fault scenario was flagged unreachable.
    pub fn has_unproved(&self) -> bool {
        let any_unproved = self.obligations.iter().any(|o| !o.status.is_proved());
        match any_unproved {
            true => true,
            false => self
                .bounded_telemetry
                .as_ref()
                .is_some_and(|bt| !bt.unreachable_faults.is_empty()),
        }
    }

    /// Reconcile emitted obligation records against the independently derived
    /// [`ExpectedObligation`] inventory. Any missing obligation fails closed
    /// with an `Unknown` status and a `verification-failed` diagnostic.
    pub fn reconcile_inventory(
        &mut self,
        expected: &[ExpectedObligation],
        diagnostics: &mut Diagnostics,
    ) {
        for exp in expected {
            let covered = self.obligations.iter().any(|o| {
                (o.span == exp.span)
                    | ((exp.kind == "decreases")
                        & (o.item == exp.item)
                        & ((o.kind == "decreases") | o.label.contains("termination measure")))
                    | ((exp.kind == "refinement") & (o.item == exp.item) & !o.status.is_proved())
            });
            match covered {
                true => {}
                false => {
                    let msg = format!(
                        "internal verification error: missing {} obligation for `{}`",
                        exp.kind, exp.item
                    );
                    diagnostics.push(
                        Diagnostic::error(exp.span, msg.clone()).with_code("verification-failed"),
                    );
                    self.obligations.push(ObligationRecord {
                        item: exp.item.clone(),
                        kind: exp.kind,
                        label: msg,
                        engine: "inventory",
                        status: ObligationStatus::Unknown,
                        executability: Executability::ProofOnly,
                        span: exp.span,
                        counterexample: None,
                        assumptions: Vec::new(),
                    });
                }
            }
        }
    }

    /// Format a deterministic JSON report sorted by obligation identity and location.
    ///
    /// Multiple branch outcomes sharing the same `(id, file, line, column)` are
    /// aggregated into one top-level entry with a deterministic fail-closed status
    /// and distinct per-path entries under `"paths"`.
    pub fn to_json(&self, resolve_span: impl Fn(Span) -> (String, usize, usize)) -> String {
        let mut grouped: BTreeMap<(String, String, usize, usize), Vec<&ObligationRecord>> =
            BTreeMap::new();
        for o in &self.obligations {
            let (file, line, col) = resolve_span(o.span);
            let id = format!(
                "{}::{}::{}::{}@{}:{}",
                file, o.item, o.kind, o.label, line, col
            );
            grouped.entry((id, file, line, col)).or_default().push(o);
        }

        let mut out = String::from("{\"obligations\":[");
        let mut summary = StratifiedSummary {
            skipped: self.skipped_items,
            ..StratifiedSummary::default()
        };
        for (i, ((id, file, line, col), records)) in grouped.iter().enumerate() {
            match i > 0 {
                true => out.push(','),
                false => {}
            }
            let first = records[0];
            let aggregate_status = records
                .iter()
                .fold(ObligationStatus::Proved, |acc, r| acc.merge(r.status));
            record_summary_status(&mut summary, first.engine, first.kind, aggregate_status);
            let first_ce = records.iter().find_map(|r| r.counterexample.as_deref());
            let assumptions: BTreeSet<&str> = records
                .iter()
                .flat_map(|r| r.assumptions.iter().map(String::as_str))
                .collect();

            out.push_str("{\"id\":");
            json_str_into(&mut out, id);
            out.push_str(",\"engine\":");
            json_str_into(&mut out, first.engine);
            out.push_str(",\"status\":");
            json_str_into(&mut out, aggregate_status.as_str());
            out.push_str(",\"executability\":");
            json_str_into(&mut out, first.executability.as_str());
            out.push_str(",\"file\":");
            json_str_into(&mut out, file);
            let _ = write!(out, ",\"line\":{line},\"column\":{col}");
            match first_ce {
                Some(ce) => {
                    out.push_str(",\"counterexample\":");
                    json_str_into(&mut out, ce);
                }
                None => {}
            }
            match assumptions.is_empty() {
                false => {
                    out.push_str(",\"assumptions\":[");
                    for (j, a) in assumptions.iter().enumerate() {
                        match j > 0 {
                            true => out.push(','),
                            false => {}
                        }
                        json_str_into(&mut out, a);
                    }
                    out.push(']');
                }
                true => {}
            }
            match records.len() > 1 {
                true => {
                    out.push_str(",\"paths\":[");
                    for (p_idx, r) in records.iter().enumerate() {
                        match p_idx > 0 {
                            true => out.push(','),
                            false => {}
                        }
                        let path_id = format!("{id}#path:{p_idx}");
                        out.push_str("{\"id\":");
                        json_str_into(&mut out, &path_id);
                        out.push_str(",\"status\":");
                        json_str_into(&mut out, r.status.as_str());
                        match &r.counterexample {
                            Some(ce) => {
                                out.push_str(",\"counterexample\":");
                                json_str_into(&mut out, ce);
                            }
                            None => {}
                        }
                        match r.assumptions.is_empty() {
                            false => {
                                out.push_str(",\"assumptions\":[");
                                for (a_idx, a) in r.assumptions.iter().enumerate() {
                                    match a_idx > 0 {
                                        true => out.push(','),
                                        false => {}
                                    }
                                    json_str_into(&mut out, a);
                                }
                                out.push(']');
                            }
                            true => {}
                        }
                        out.push('}');
                    }
                    out.push(']');
                }
                false => {}
            }
            out.push('}');
        }
        let all_assumptions: BTreeSet<&str> = self
            .obligations
            .iter()
            .flat_map(|o| o.assumptions.iter().map(String::as_str))
            .collect();
        let _ = write!(
            out,
            "],\"summary\":{{\"proved\":{},\"inductively_proved\":{},\"bounded\":{},\"refuted\":{},\"unknown\":{},\"unsupported\":{},\"skipped\":{}}},\"assumptions\":[",
            summary.proved,
            summary.inductively_proved,
            summary.bounded,
            summary.refuted,
            summary.unknown,
            summary.unsupported,
            summary.skipped,
        );
        for (i, a) in all_assumptions.iter().enumerate() {
            match i > 0 {
                true => out.push(','),
                false => {}
            }
            json_str_into(&mut out, a);
        }
        out.push(']');
        match &self.bounded_telemetry {
            Some(bt) => {
                let _ = write!(
                    out,
                    ",\"bounded_telemetry\":{{\"explored_states\":{},\"explored_edges\":{},\"explored_actions\":{},\"limit_hit\":{},\"reachable_faults\":[",
                    bt.explored_states, bt.explored_edges, bt.explored_actions, bt.limit_hit,
                );
                for (i, f) in bt.reachable_faults.iter().enumerate() {
                    match i > 0 {
                        true => out.push(','),
                        false => {}
                    }
                    json_str_into(&mut out, f);
                }
                out.push_str("],\"unreachable_faults\":[");
                for (i, f) in bt.unreachable_faults.iter().enumerate() {
                    match i > 0 {
                        true => out.push(','),
                        false => {}
                    }
                    json_str_into(&mut out, f);
                }
                out.push_str("],\"minimized_trace\":[");
                for (i, step) in bt.minimized_trace.iter().enumerate() {
                    match i > 0 {
                        true => out.push(','),
                        false => {}
                    }
                    json_str_into(&mut out, step);
                }
                out.push(']');
                match (bt.projected_states, bt.full_states) {
                    (Some(proj), Some(full)) => {
                        let _ = write!(out, ",\"projected_states\":{proj},\"full_states\":{full}");
                    }
                    _ => {}
                }
                out.push('}');
            }
            None => {}
        }
        if let Some(lean) = &self.lean_audit {
            let mut decls = lean.declarations.clone();
            decls.sort_by(|a, b| {
                a.package
                    .cmp(&b.package)
                    .then_with(|| a.name.cmp(&b.name))
                    .then_with(|| a.kind.cmp(b.kind))
            });
            decls.dedup();
            let mut sources = lean.sources.clone();
            sources.sort_by(|a, b| {
                a.package
                    .cmp(&b.package)
                    .then_with(|| a.path.cmp(&b.path))
                    .then_with(|| a.sha256.cmp(&b.sha256))
            });
            sources.dedup();
            out.push_str(",\"lean_audit\":{\"status\":");
            json_str_into(&mut out, lean.status.as_str());
            out.push_str(",\"declarations\":[");
            for (i, d) in decls.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str("{\"package\":");
                json_str_into(&mut out, &d.package);
                out.push_str(",\"name\":");
                json_str_into(&mut out, &d.name);
                out.push_str(",\"kind\":");
                json_str_into(&mut out, d.kind);
                out.push_str(",\"status\":");
                json_str_into(&mut out, d.status.as_str());
                out.push('}');
            }
            out.push_str("],\"sources\":[");
            for (i, s) in sources.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str("{\"package\":");
                json_str_into(&mut out, &s.package);
                out.push_str(",\"path\":");
                json_str_into(&mut out, &s.path);
                out.push_str(",\"sha256\":");
                json_str_into(&mut out, &s.sha256);
                out.push('}');
            }
            out.push_str("]}");
        }
        out.push_str("}\n");
        out
    }
}

fn expr_calls_self(
    expr: &crate::ir::VerificationExpression,
    target: buri_semantics::compiler::semantics::types::FnId,
) -> bool {
    use crate::ir::{VerificationCallee, VerificationExpressionKind};
    match &expr.kind {
        VerificationExpressionKind::Call { callee, arguments } => {
            let direct_hit = match callee {
                VerificationCallee::Direct { function, .. } => *function == target,
                VerificationCallee::Known { .. }
                | VerificationCallee::Trait { .. }
                | VerificationCallee::RefinementProject
                | VerificationCallee::Opaque { .. } => false,
            };
            match direct_hit {
                true => true,
                false => arguments.iter().any(|a| expr_calls_self(a, target)),
            }
        }
        VerificationExpressionKind::Let { value, body, .. } => {
            match expr_calls_self(value, target) {
                true => true,
                false => expr_calls_self(body, target),
            }
        }
        VerificationExpressionKind::If {
            condition,
            then_branch,
            else_branch,
        } => match expr_calls_self(condition, target) {
            true => true,
            false => match expr_calls_self(then_branch, target) {
                true => true,
                false => expr_calls_self(else_branch, target),
            },
        },
        VerificationExpressionKind::Match { scrutinee, arms } => {
            match expr_calls_self(scrutinee, target) {
                true => true,
                false => arms.iter().any(|arm| {
                    match arm
                        .guard
                        .as_ref()
                        .is_some_and(|g| expr_calls_self(g, target))
                    {
                        true => true,
                        false => expr_calls_self(&arm.body, target),
                    }
                }),
            }
        }
        VerificationExpressionKind::And { left, right }
        | VerificationExpressionKind::Or { left, right } => match expr_calls_self(left, target) {
            true => true,
            false => expr_calls_self(right, target),
        },
        VerificationExpressionKind::Unary { operand, .. }
        | VerificationExpressionKind::Field { base: operand, .. }
        | VerificationExpressionKind::TupleIndex { base: operand, .. }
        | VerificationExpressionKind::Try { base: operand, .. }
        | VerificationExpressionKind::Old(operand)
        | VerificationExpressionKind::Lambda { body: operand, .. } => {
            expr_calls_self(operand, target)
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
        } => arguments.iter().any(|a| expr_calls_self(a, target)),
        VerificationExpressionKind::Index { base, index, .. } => {
            match expr_calls_self(base, target) {
                true => true,
                false => expr_calls_self(index, target),
            }
        }
        VerificationExpressionKind::Forall {
            condition, body, ..
        } => match condition
            .as_ref()
            .is_some_and(|c| expr_calls_self(c, target))
        {
            true => true,
            false => expr_calls_self(body, target),
        },
        VerificationExpressionKind::Literal(_)
        | VerificationExpressionKind::Variable(_)
        | VerificationExpressionKind::Constant(_)
        | VerificationExpressionKind::FunctionReference { .. }
        | VerificationExpressionKind::Unsupported { .. } => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use buri_diagnostics::diagnostics::{Diagnostic, FileId};

    #[test]
    fn report_invariant_checks_diagnostic_representation() {
        let span = Span::new(FileId(0), 10, 20);
        let other_span = Span::new(FileId(0), 30, 40);
        let diag = Diagnostic::error(span, "postcondition failed");
        let measure_diag = Diagnostic::error(other_span, "termination measure did not decrease");

        let mut report = VerificationReport::default();
        assert!(report.all_diagnostics_represented(&[]));
        assert!(!report.all_diagnostics_represented(std::slice::from_ref(&diag)));

        report.obligations.push(ObligationRecord {
            item: "f".to_string(),
            kind: "ensures",
            label: "1".to_string(),
            engine: "native",
            status: ObligationStatus::Refuted,
            executability: Executability::Executable,
            span,
            counterexample: None,
            assumptions: Vec::new(),
        });
        assert!(report.all_diagnostics_represented(std::slice::from_ref(&diag)));
        assert!(!report.all_diagnostics_represented(&[diag.clone(), measure_diag.clone()]));

        report.obligations.push(ObligationRecord {
            item: "f".to_string(),
            kind: "decreases",
            label: "1".to_string(),
            engine: "native",
            status: ObligationStatus::Refuted,
            executability: Executability::Executable,
            span,
            counterexample: None,
            assumptions: vec!["requires:f".to_string()],
        });
        assert!(report.all_diagnostics_represented(&[diag, measure_diag]));
        let json = report.to_json(|_| ("a.buri".to_string(), 1, 1));
        assert!(json.contains("\"assumptions\":[\"requires:f\"]"));
        assert!(report.has_unproved());
    }

    #[test]
    fn four_state_obligation_statuses_fail_closed_unless_proved() {
        let span = Span::new(FileId(0), 1, 5);
        assert_eq!(ObligationStatus::Proved.as_str(), "proved");
        assert_eq!(ObligationStatus::Refuted.as_str(), "refuted");
        assert_eq!(ObligationStatus::Unknown.as_str(), "unknown");
        assert_eq!(ObligationStatus::Unsupported.as_str(), "unsupported");

        assert!(ObligationStatus::Proved.is_proved());
        assert!(!ObligationStatus::Refuted.is_proved());
        assert!(!ObligationStatus::Unknown.is_proved());
        assert!(!ObligationStatus::Unsupported.is_proved());

        for status in [
            ObligationStatus::Refuted,
            ObligationStatus::Unknown,
            ObligationStatus::Unsupported,
        ] {
            let mut r = VerificationReport::default();
            r.obligations.push(ObligationRecord {
                item: "g".to_string(),
                kind: "contract",
                label: "c".to_string(),
                engine: "builtin",
                status,
                executability: Executability::Executable,
                span,
                counterexample: None,
                assumptions: Vec::new(),
            });
            assert!(r.has_unproved(), "{status:?} must fail closed");
            let json = r.to_json(|_| ("a.buri".to_string(), 1, 1));
            assert!(json.contains(&format!("\"status\":\"{}\"", status.as_str())));
        }
    }

    #[test]
    fn mixed_branch_outcomes_aggregate_fail_closed_with_distinct_path_ids() {
        let span = Span::new(FileId(0), 10, 20);
        let mut r = VerificationReport::default();
        // Branch 0 passes, Branch 1 fails with a counterexample — aggregate MUST be `refuted`
        // and emitted as a single top-level entry with distinct `#path:0` and `#path:1` entries.
        r.obligations.push(ObligationRecord {
            item: "advance".to_string(),
            kind: "contract",
            label: "ensures".to_string(),
            engine: "builtin",
            status: ObligationStatus::Proved,
            executability: Executability::Executable,
            span,
            counterexample: None,
            assumptions: Vec::new(),
        });
        r.obligations.push(ObligationRecord {
            item: "advance".to_string(),
            kind: "contract",
            label: "ensures".to_string(),
            engine: "builtin",
            status: ObligationStatus::Refuted,
            executability: Executability::Executable,
            span,
            counterexample: Some("n = 9".to_string()),
            assumptions: Vec::new(),
        });
        let json = r.to_json(|_| ("probe.buri".to_string(), 5, 1));
        assert_eq!(
            json.matches("\"id\":\"probe.buri::advance::contract::ensures@5:1\"")
                .count(),
            1,
            "mixed branches must aggregate into one top-level ID:\n{json}"
        );
        assert!(
            json.contains("\"status\":\"refuted\"")
                && json.contains("\"id\":\"probe.buri::advance::contract::ensures@5:1#path:0\"")
                && json.contains("\"id\":\"probe.buri::advance::contract::ensures@5:1#path:1\"")
                && json.contains("\"counterexample\":\"n = 9\""),
            "expected aggregate refuted + distinct path IDs:\n{json}"
        );

        assert_eq!(
            ObligationStatus::Proved.merge(ObligationStatus::Unknown),
            ObligationStatus::Unknown
        );
        assert_eq!(
            ObligationStatus::Unknown.merge(ObligationStatus::Unsupported),
            ObligationStatus::Unknown
        );
        assert_eq!(
            ObligationStatus::Unsupported.merge(ObligationStatus::Proved),
            ObligationStatus::Unsupported
        );
        assert_eq!(
            ObligationStatus::Unknown.merge(ObligationStatus::Refuted),
            ObligationStatus::Refuted
        );
    }

    #[test]
    fn reconcile_inventory_fails_closed_on_missing_obligation() {
        let span = Span::new(FileId(0), 10, 20);
        let expected = vec![ExpectedObligation {
            item: "missing_fn".to_string(),
            kind: "ensures",
            span,
        }];
        let mut report = VerificationReport::default();
        let mut diags = Diagnostics::new();
        report.reconcile_inventory(&expected, &mut diags);
        assert!(diags.has_errors());
        assert!(report.has_unproved());
        assert_eq!(report.obligations.len(), 1);
        assert_eq!(report.obligations[0].status, ObligationStatus::Unknown);
    }

    #[test]
    fn stratified_summary_per_path_assumptions_and_bounded_telemetry_serialize() {
        let span = Span::new(FileId(0), 1, 5);
        let mut report = VerificationReport {
            obligations: vec![
                ObligationRecord {
                    item: "f".to_string(),
                    kind: "ensures",
                    label: "ensures[0]".to_string(),
                    engine: "solver",
                    status: ObligationStatus::Proved,
                    executability: Executability::Executable,
                    span,
                    counterexample: None,
                    assumptions: vec!["a1".to_string()],
                },
                ObligationRecord {
                    item: "f".to_string(),
                    kind: "ensures",
                    label: "ensures[0]".to_string(),
                    engine: "solver",
                    status: ObligationStatus::Proved,
                    executability: Executability::Executable,
                    span,
                    counterexample: None,
                    assumptions: vec!["a2".to_string()],
                },
                ObligationRecord {
                    item: "g".to_string(),
                    kind: "lean_theorem",
                    label: "BuriModel.g".to_string(),
                    engine: "lean",
                    status: ObligationStatus::Proved,
                    executability: Executability::ProofOnly,
                    span,
                    counterexample: None,
                    assumptions: Vec::new(),
                },
                ObligationRecord {
                    item: "h".to_string(),
                    kind: "bounded_check",
                    label: "depth_8".to_string(),
                    engine: "bounded",
                    status: ObligationStatus::Proved,
                    executability: Executability::Executable,
                    span,
                    counterexample: None,
                    assumptions: Vec::new(),
                },
                ObligationRecord {
                    item: "k".to_string(),
                    kind: "ensures",
                    label: "bad".to_string(),
                    engine: "solver",
                    status: ObligationStatus::Refuted,
                    executability: Executability::Executable,
                    span,
                    counterexample: Some("x = 0".to_string()),
                    assumptions: Vec::new(),
                },
                ObligationRecord {
                    item: "m".to_string(),
                    kind: "ensures",
                    label: "unk".to_string(),
                    engine: "solver",
                    status: ObligationStatus::Unknown,
                    executability: Executability::Executable,
                    span,
                    counterexample: None,
                    assumptions: Vec::new(),
                },
                ObligationRecord {
                    item: "u".to_string(),
                    kind: "ensures",
                    label: "unsup".to_string(),
                    engine: "solver",
                    status: ObligationStatus::Unsupported,
                    executability: Executability::ProofOnly,
                    span,
                    counterexample: None,
                    assumptions: Vec::new(),
                },
            ],
            lean_audit: None,
            bounded_telemetry: Some(BoundedTelemetry {
                explored_states: 120,
                explored_edges: 340,
                explored_actions: 5,
                limit_hit: false,
                reachable_faults: vec!["disk_full".to_string()],
                unreachable_faults: vec!["split_brain".to_string()],
                minimized_trace: vec!["init".to_string(), "crash".to_string()],
                projected_states: Some(42),
                full_states: Some(120),
            }),
            skipped_items: 2,
        };
        let extra = VerificationReport {
            obligations: Vec::new(),
            lean_audit: None,
            bounded_telemetry: Some(BoundedTelemetry {
                explored_states: 10,
                explored_edges: 20,
                explored_actions: 1,
                limit_hit: true,
                reachable_faults: Vec::new(),
                unreachable_faults: Vec::new(),
                minimized_trace: Vec::new(),
                projected_states: None,
                full_states: None,
            }),
            skipped_items: 1,
        };
        report.extend(extra);
        let json = report.to_json(|_| ("probe.buri".to_string(), 1, 1));
        assert!(
            json.contains("\"summary\":{\"proved\":1,\"inductively_proved\":1,\"bounded\":1,\"refuted\":1,\"unknown\":1,\"unsupported\":1,\"skipped\":3}"),
            "expected stratified 7-bucket summary (merged by obligation ID):\n{json}"
        );
        assert!(
            report.has_unproved(),
            "report with non-proved obligations must fail closed"
        );
        // Directly verify that an all-Proved report still fails closed when
        // bounded_telemetry reports unreachable fault scenarios.
        let mut all_proved_with_fault = VerificationReport {
            obligations: vec![ObligationRecord {
                item: "ok".to_string(),
                kind: "ensures",
                label: "ensures[0]".to_string(),
                engine: "solver",
                status: ObligationStatus::Proved,
                executability: Executability::Executable,
                span,
                counterexample: None,
                assumptions: Vec::new(),
            }],
            lean_audit: None,
            bounded_telemetry: Some(BoundedTelemetry {
                unreachable_faults: vec!["partition".to_string()],
                ..BoundedTelemetry::default()
            }),
            skipped_items: 0,
        };
        assert!(
            all_proved_with_fault.has_unproved(),
            "unreachable fault scenarios must cause has_unproved() to fail closed even when all obligations are Proved"
        );
        all_proved_with_fault.bounded_telemetry = None;
        assert!(!all_proved_with_fault.has_unproved());
        assert!(
            json.contains("\"paths\":[{\"id\":\"probe.buri::f::ensures::ensures[0]@1:1#path:0\",\"status\":\"proved\",\"assumptions\":[\"a1\"]},{\"id\":\"probe.buri::f::ensures::ensures[0]@1:1#path:1\",\"status\":\"proved\",\"assumptions\":[\"a2\"]}]"),
            "expected per-path assumptions preserved on ID merge:\n{json}"
        );
        assert!(
            json.contains("\"explored_states\":130,\"explored_edges\":360,\"explored_actions\":6,\"limit_hit\":true")
                && json.contains("\"reachable_faults\":[\"disk_full\"]")
                && json.contains("\"unreachable_faults\":[\"split_brain\"]")
                && json.contains("\"minimized_trace\":[\"init\",\"crash\"]")
                && json.contains("\"projected_states\":42,\"full_states\":120"),
            "expected bounded telemetry fields in JSON:\n{json}"
        );

        // Regression test: summary counts in `to_json` must match the serialized
        // `"obligations"` list 1-for-1 even when records share `(file, line, col)`
        // with different `span.end` (e.g. `a + b` vs `(a + b) + c`) or different
        // `FileId`s resolving to the same file path.
        let merged_report = VerificationReport {
            obligations: vec![
                ObligationRecord {
                    item: "add3".to_string(),
                    kind: "contract",
                    label: "arithmetic overflow check".to_string(),
                    engine: "builtin",
                    status: ObligationStatus::Proved,
                    executability: Executability::Executable,
                    span: Span::new(FileId(0), 10, 15),
                    counterexample: None,
                    assumptions: Vec::new(),
                },
                ObligationRecord {
                    item: "add3".to_string(),
                    kind: "contract",
                    label: "arithmetic overflow check".to_string(),
                    engine: "builtin",
                    status: ObligationStatus::Refuted,
                    executability: Executability::Executable,
                    span: Span::new(FileId(0), 10, 19),
                    counterexample: Some("a = 1".to_string()),
                    assumptions: Vec::new(),
                },
                ObligationRecord {
                    item: "dup".to_string(),
                    kind: "contract",
                    label: "ensures[0]".to_string(),
                    engine: "builtin",
                    status: ObligationStatus::Proved,
                    executability: Executability::Executable,
                    span: Span::new(FileId(0), 30, 40),
                    counterexample: None,
                    assumptions: Vec::new(),
                },
                ObligationRecord {
                    item: "dup".to_string(),
                    kind: "contract",
                    label: "ensures[0]".to_string(),
                    engine: "builtin",
                    status: ObligationStatus::Proved,
                    executability: Executability::Executable,
                    span: Span::new(FileId(1), 30, 40),
                    counterexample: None,
                    assumptions: Vec::new(),
                },
            ],
            lean_audit: None,
            bounded_telemetry: None,
            skipped_items: 0,
        };
        let merged_json = merged_report.to_json(|s| ("a.buri".to_string(), 1, s.start as usize));
        assert!(
            merged_json.contains("\"summary\":{\"proved\":1,\"inductively_proved\":0,\"bounded\":0,\"refuted\":1,\"unknown\":0,\"unsupported\":0,\"skipped\":0}"),
            "summary counts must match merged JSON obligations list (1 proved + 1 refuted, not 2 proved + 1 refuted):\n{merged_json}"
        );
    }
}
