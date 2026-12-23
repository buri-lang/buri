//! Static contract verifier and certificate checker for Buri.
//!
//! Runs polymorphically over [`Checked`](buri_semantics::compiler::semantics::resolve::Checked)
//! before monomorphization, verifying every function whose `needs_verify` bit
//! is set in parallel. Every discharged obligation is double-checked by
//! [`cert::check`], whose soundness is proved in `formal/Buri/Verify/Cert.lean`.

pub mod cert;
mod domain;
mod extract;

use std::collections::{HashMap, HashSet};

use buri_diagnostics::diagnostics::{Diagnostics, FileId, Span};
use buri_diagnostics::parallel;
use buri_semantics::compiler::semantics::resolve::Checked;
use buri_semantics::compiler::semantics::types::FnId;

/// Certificate-validated optimization facts for one function.
#[derive(Clone, Default, Debug)]
pub struct VerifiedFn {
    /// Call spans of `core/list.at` whose bounds (`0 <= i < len`) passed `cert::check`.
    pub unchecked_at: HashSet<Span>,
    /// Integer `/` or `%` spans whose non-zero divisor (`rhs != 0`) passed `cert::check`.
    pub safe_divs: HashSet<Span>,
    /// Integer `+`, `-`, `*` spans whose bounds stay within the type's range.
    pub no_overflow: HashSet<Span>,
    /// Match arm spans proved unreachable by a contradiction certificate.
    pub dead_arms: HashSet<Span>,
}

/// Verified facts across all checked functions in a compilation.
#[derive(Clone, Default, Debug)]
pub struct VerifiedProgram {
    pub fns: HashMap<FnId, VerifiedFn>,
}

impl VerifiedProgram {
    pub fn unchecked_at_spans(&self) -> HashSet<Span> {
        let mut out = HashSet::new();
        for vf in self.fns.values() {
            out.extend(vf.unchecked_at.iter().copied());
        }
        out
    }

    pub fn safe_div_spans(&self) -> HashSet<Span> {
        let mut out = HashSet::new();
        for vf in self.fns.values() {
            out.extend(vf.safe_divs.iter().copied());
        }
        out
    }

    pub fn no_overflow_spans(&self) -> HashSet<Span> {
        let mut out = HashSet::new();
        for vf in self.fns.values() {
            out.extend(vf.no_overflow.iter().copied());
        }
        out
    }
}

/// Verify every function in `checked` whose `needs_verify` flag is set,
/// emitting diagnostics in deterministic `FnId` order.
pub fn verify_all(checked: &Checked, diags: &mut Diagnostics) -> VerifiedProgram {
    let fids: Vec<FnId> = checked
        .bodies
        .iter()
        .filter(|(_, body)| body.needs_verify)
        .map(|(fid, _)| fid)
        .collect();
    verify_fids(checked, &fids, diags)
}

/// Verify only functions declared in `files` (for single-file LSP checks).
pub fn verify_files(
    checked: &Checked,
    files: &[FileId],
    diags: &mut Diagnostics,
) -> VerifiedProgram {
    let fids: Vec<FnId> = checked
        .bodies
        .iter()
        .filter(|(fid, body)| {
            body.needs_verify && files.contains(&checked.tables.fn_info(*fid).span.file)
        })
        .map(|(fid, _)| fid)
        .collect();
    verify_fids(checked, &fids, diags)
}

fn verify_fids(checked: &Checked, fids: &[FnId], diags: &mut Diagnostics) -> VerifiedProgram {
    let results = parallel::map(fids.len(), |i| {
        let &fid = fids.get(i)?;
        Some((fid, extract::verify_fn(checked, fid)))
    });
    let mut program = VerifiedProgram::default();
    for (fid, (vf, fn_diags)) in results.into_iter().flatten() {
        for d in fn_diags {
            diags.items.push(d);
        }
        if !vf.unchecked_at.is_empty()
            || !vf.safe_divs.is_empty()
            || !vf.no_overflow.is_empty()
            || !vf.dead_arms.is_empty()
        {
            program.fns.insert(fid, vf);
        }
    }
    program
}

#[cfg(test)]
mod tests {
    use crate::cert::{self, sexpr, Fact, Proof, Term};
    use crate::domain::State;

    #[test]
    fn lean_cert_vectors_agree_with_rust_checker() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../formal/vectors/cert.txt");
        let text = std::fs::read_to_string(&path).expect("read formal/vectors/cert.txt");
        let vectors = sexpr::parse_vectors(&text).expect("parse cert vectors");
        assert!(vectors.len() >= 90, "expected >= 90 cert vectors");
        for v in &vectors {
            let got = cert::check(&v.env, &v.proof);
            match &v.verdict {
                sexpr::Verdict::Ok(expected) => {
                    assert_eq!(
                        got.as_ref(),
                        Some(expected),
                        "vector #{} ({}) disagreed on OK verdict",
                        v.id,
                        v.name
                    );
                }
                sexpr::Verdict::Err => {
                    assert_eq!(
                        got, None,
                        "vector #{} ({}) should have been rejected",
                        v.id, v.name
                    );
                }
            }
        }
    }

    #[test]
    fn domain_proves_binary_search_midpoint_with_certificate() {
        // lo < hi, hi <= len, mid == lo + (hi - lo) / 2 => lo <= mid < len
        let mut s = State::new();
        let lo = Term::Var(0);
        let hi = Term::Var(1);
        let len = Term::Var(2);
        let mid = Term::Var(3);
        s.assume(Fact::Le(Term::Const(0), lo.clone()));
        s.assume(Fact::Lt(lo.clone(), hi.clone()));
        s.assume(Fact::Le(hi.clone(), len.clone()));
        let mid_expr = Term::add(
            lo.clone(),
            Term::tdiv(Term::sub(hi.clone(), lo.clone()), Term::Const(2)),
        );
        s.assume(Fact::Eq(mid.clone(), mid_expr));

        let p_lo = s.prove(&Fact::Le(Term::Const(0), mid.clone()));
        assert!(p_lo.is_some(), "should prove 0 <= mid");
        let p_hi = s.prove(&Fact::Lt(mid.clone(), len.clone()));
        assert!(p_hi.is_some(), "should prove mid < len");
        let p_hi_strict = s.prove(&Fact::Lt(mid, hi));
        assert!(p_hi_strict.is_some(), "should prove mid < hi");
    }

    #[test]
    fn domain_rejects_unproved_bounds() {
        let mut s = State::new();
        let i = Term::Var(0);
        let len = Term::Var(1);
        s.assume(Fact::Le(Term::Const(0), i.clone()));
        s.assume(Fact::Le(i.clone(), len.clone())); // <= instead of <
        assert!(s.prove(&Fact::Lt(i, len)).is_none());
    }

    #[test]
    fn domain_proves_opaque_predicate_equality() {
        let mut s = State::new();
        let raw = Term::Var(0);
        let copy = Term::Var(1);
        let pred_raw = Term::App(7, vec![raw.clone()]);
        let pred_copy = Term::App(7, vec![copy.clone()]);
        s.assume(Fact::BoolTrue(pred_raw));
        s.assume(Fact::Eq(copy, raw));
        assert!(s.prove(&Fact::BoolTrue(pred_copy)).is_some());
    }

    #[test]
    fn cert_rejects_tampered_proof() {
        let env = vec![Fact::Le(Term::Var(0), Term::Var(1))];
        let bogus = Proof::LeSuccToLt(Box::new(Proof::Given(0)));
        assert!(cert::check(&env, &bogus).is_none());
    }
}
