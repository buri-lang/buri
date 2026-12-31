//! Structured verification obligations and machine-readable JSON reporting.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use buri_diagnostics::diagnostics::{json_str_into, Span};

/// Verification outcome for one obligation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ObligationStatus {
    Proved,
    Refuted,
}

impl ObligationStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ObligationStatus::Proved => "proved",
            ObligationStatus::Refuted => "refuted",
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
    /// represented by a [`ObligationStatus::Refuted`] record in this report.
    pub fn all_diagnostics_represented(
        &self,
        diags: &[buri_diagnostics::diagnostics::Diagnostic],
    ) -> bool {
        diags.iter().all(|d| {
            self.obligations.iter().any(|o| {
                (o.status == ObligationStatus::Refuted)
                    & ((o.span == d.span)
                        | ((o.kind == "decreases") & d.message.contains("measure")))
            })
        })
    }

    /// Format a deterministic JSON report sorted by obligation identity and location.
    pub fn to_json(&self, resolve_span: impl Fn(Span) -> (String, usize, usize)) -> String {
        let mut rows: Vec<(String, &ObligationRecord, String, usize, usize)> = self
            .obligations
            .iter()
            .map(|o| {
                let (file, line, col) = resolve_span(o.span);
                let id = format!("{}::{}::{}::{}", file, o.item, o.kind, o.label);
                (id, o, file, line, col)
            })
            .collect();
        rows.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.3.cmp(&b.3))
                .then_with(|| a.4.cmp(&b.4))
        });

        let mut out = String::from("{\"obligations\":[");
        for (i, (id, o, file, line, col)) in rows.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"id\":");
            json_str_into(&mut out, id);
            out.push_str(",\"engine\":");
            json_str_into(&mut out, o.engine);
            out.push_str(",\"status\":");
            json_str_into(&mut out, o.status.as_str());
            out.push_str(",\"executability\":");
            json_str_into(&mut out, o.executability.as_str());
            out.push_str(",\"file\":");
            json_str_into(&mut out, file);
            let _ = write!(out, ",\"line\":{line},\"column\":{col}");
            if let Some(ce) = &o.counterexample {
                out.push_str(",\"counterexample\":");
                json_str_into(&mut out, ce);
            }
            match o.assumptions.is_empty() {
                false => {
                    out.push_str(",\"assumptions\":[");
                    for (j, a) in o.assumptions.iter().enumerate() {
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
    }
}
