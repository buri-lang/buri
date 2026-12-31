//! Structured verification obligations and machine-readable JSON reporting.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use buri_diagnostics::diagnostics::{json_str_into, Span};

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

/// Aggregated verification report across all checked targets.
#[derive(Clone, Default, Debug)]
pub struct VerificationReport {
    pub obligations: Vec<ObligationRecord>,
    pub lean_audit: Option<LeanAuditReport>,
}

impl VerificationReport {
    pub fn extend(&mut self, other: VerificationReport) {
        self.obligations.extend(other.obligations);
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

    /// Returns `true` iff any obligation in this report is not `Proved`.
    pub fn has_unproved(&self) -> bool {
        self.obligations.iter().any(|o| !o.status.is_proved())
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
            let id = format!("{}::{}::{}::{}", file, o.item, o.kind, o.label);
            grouped.entry((id, file, line, col)).or_default().push(o);
        }

        let mut out = String::from("{\"obligations\":[");
        for (i, ((id, file, line, col), records)) in grouped.iter().enumerate() {
            match i > 0 {
                true => out.push(','),
                false => {}
            }
            let first = records[0];
            let aggregate_status = records
                .iter()
                .fold(ObligationStatus::Proved, |acc, r| acc.merge(r.status));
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
        out.push_str("],\"assumptions\":[");
        for (i, a) in all_assumptions.iter().enumerate() {
            match i > 0 {
                true => out.push(','),
                false => {}
            }
            json_str_into(&mut out, a);
        }
        out.push(']');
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
            json.matches("\"id\":\"probe.buri::advance::contract::ensures\"")
                .count(),
            1,
            "mixed branches must aggregate into one top-level ID:\n{json}"
        );
        assert!(
            json.contains("\"status\":\"refuted\"")
                && json.contains("\"id\":\"probe.buri::advance::contract::ensures#path:0\"")
                && json.contains("\"id\":\"probe.buri::advance::contract::ensures#path:1\"")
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
}
