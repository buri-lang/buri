//! Structured verification obligations and machine-readable JSON reporting.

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
}

/// Aggregated verification report across all checked targets.
#[derive(Clone, Default, Debug)]
pub struct VerificationReport {
    pub obligations: Vec<ObligationRecord>,
}

impl VerificationReport {
    pub fn extend(&mut self, other: VerificationReport) {
        self.obligations.extend(other.obligations);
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
            out.push('}');
        }
        out.push_str("],\"assumptions\":[]}\n");
        out
    }
}
