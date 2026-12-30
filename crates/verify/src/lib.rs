#![deny(clippy::wildcard_enum_match_arm)]

//! Static contract verifier and certificate checker for Buri.
//!
//! Runs polymorphically over [`Checked`](buri_semantics::compiler::semantics::resolve::Checked)
//! before monomorphization, verifying every function whose `needs_verify` bit
//! is set in parallel. Every discharged obligation is double-checked by
//! [`cert::check`], whose soundness is proved in `formal/Buri/Verify/Cert.lean`.

pub mod cache;
pub mod cert;
mod cycles;
mod domain;
mod extract;
pub mod lean_export;
mod refinement;
pub mod report;
mod smt;
mod sym_eval;
pub mod vc_bridge;

use std::collections::{HashMap, HashSet};

use buri_diagnostics::diagnostics::{Diagnostic, Diagnostics, FileId, Span};
use buri_diagnostics::parallel;
use buri_semantics::compiler::semantics::resolve::Checked;
use buri_semantics::compiler::semantics::types::{ConstId, FnId};

/// Certificate-validated optimization facts for one function or constant.
#[derive(Clone, Default, Debug)]
pub struct VerifiedFn {
    /// Call spans of `core/list.at` whose bounds (`0 <= i < len`) passed `cert::check`.
    pub unchecked_at: HashSet<Span>,
    /// Integer `/` or `%` spans whose non-zero divisor (`rhs != 0`) passed `cert::check`.
    pub safe_divs: HashSet<Span>,
    /// Integer `+`, `-`, `*` spans whose bounds stay within the type's range.
    pub no_overflow: HashSet<Span>,
    /// True when the function and its elision spans were independently certified
    /// by the Lean-4-proved `buri_kernel::verify_vc::vc_check_program` kernel.
    pub vc_certified: bool,
}

/// Verified facts across all checked functions and constants in a compilation.
#[derive(Clone, Default, Debug)]
pub struct VerifiedProgram {
    pub fns: HashMap<FnId, VerifiedFn>,
    pub consts: HashMap<ConstId, VerifiedFn>,
    pub report: report::VerificationReport,
}

impl VerifiedProgram {
    pub fn unchecked_at_spans(&self) -> HashSet<Span> {
        let mut out = HashSet::new();
        for vf in self.fns.values().chain(self.consts.values()) {
            out.extend(vf.unchecked_at.iter().copied());
        }
        out.remove(&Span::NONE);
        out
    }

    pub fn safe_div_spans(&self) -> HashSet<Span> {
        let mut out = HashSet::new();
        for vf in self.fns.values().chain(self.consts.values()) {
            out.extend(vf.safe_divs.iter().copied());
        }
        out.remove(&Span::NONE);
        out
    }

    pub fn no_overflow_spans(&self) -> HashSet<Span> {
        let mut out = HashSet::new();
        for vf in self.fns.values().chain(self.consts.values()) {
            out.extend(vf.no_overflow.iter().copied());
        }
        out.remove(&Span::NONE);
        out
    }
}

/// True when `fid` is a bodyless runtime intrinsic from `core/list` or
/// `core/str` whose `ensures` contract is enforced by the runtime itself.
pub(crate) fn is_trusted_bodyless_ensures(checked: &Checked, fid: FnId) -> bool {
    let m = Some(checked.tables.fn_info(fid).module);
    [checked.list_module, checked.str_module].contains(&m)
}

/// Verify every function and module-level constant in `checked` whose
/// `needs_verify` flag is set, emitting diagnostics in deterministic id order.
pub fn verify_all(checked: &Checked, diags: &mut Diagnostics) -> VerifiedProgram {
    let fids: Vec<(FnId, &buri_semantics::compiler::semantics::typed::Body)> = checked
        .bodies
        .iter()
        .filter(|(_, body)| body.needs_verify)
        .map(|(fid, body)| (fid, body.as_ref()))
        .collect();
    let mut bodyless_ensures: Vec<(
        FnId,
        &buri_semantics::compiler::semantics::typed::FnContracts,
    )> = checked
        .fn_contracts
        .iter()
        .filter(|(fid, fc)| {
            (!checked.bodies.contains_key(fid))
                & (!fc.ensures.is_empty())
                & (!is_trusted_bodyless_ensures(checked, *fid))
        })
        .map(|(fid, fc)| (fid, fc.as_ref()))
        .collect();
    bodyless_ensures.sort_by_key(|(fid, _)| fid.index());
    let cids: Vec<ConstId> = checked
        .consts
        .keys()
        .filter(|&cid| checked.tables.const_(cid).needs_verify)
        .collect();
    let rids: Vec<usize> = (0..checked.refinements.len()).collect();
    verify_items(checked, &fids, &bodyless_ensures, &cids, &rids, None, diags)
}

/// Verify only functions and constants declared in `files`.
pub fn verify_files(
    checked: &Checked,
    files: &[FileId],
    diags: &mut Diagnostics,
) -> VerifiedProgram {
    verify_files_with_cache(checked, files, None, diags)
}

/// Verify only functions and constants declared in `files`, reusing modular
/// per-function entries from `cache` when provided.
pub fn verify_files_with_cache(
    checked: &Checked,
    files: &[FileId],
    cache: Option<&cache::VerifyCache>,
    diags: &mut Diagnostics,
) -> VerifiedProgram {
    let file_set: HashSet<FileId> = files.iter().copied().collect();
    let fids: Vec<(FnId, &buri_semantics::compiler::semantics::typed::Body)> = checked
        .bodies
        .iter()
        .filter(|(fid, body)| {
            body.needs_verify && file_set.contains(&checked.tables.fn_info(*fid).span.file)
        })
        .map(|(fid, body)| (fid, body.as_ref()))
        .collect();
    let mut bodyless_ensures: Vec<(
        FnId,
        &buri_semantics::compiler::semantics::typed::FnContracts,
    )> = checked
        .fn_contracts
        .iter()
        .filter(|(fid, fc)| {
            (!checked.bodies.contains_key(fid))
                & (!fc.ensures.is_empty())
                & (!is_trusted_bodyless_ensures(checked, *fid))
                && file_set.contains(&checked.tables.fn_info(*fid).span.file)
        })
        .map(|(fid, fc)| (fid, fc.as_ref()))
        .collect();
    bodyless_ensures.sort_by_key(|(fid, _)| fid.index());
    let cids: Vec<ConstId> = checked
        .consts
        .keys()
        .filter(|&cid| {
            let info = checked.tables.const_(cid);
            info.needs_verify && file_set.contains(&info.span.file)
        })
        .collect();
    let rids: Vec<usize> = checked
        .refinements
        .iter()
        .enumerate()
        .filter(|(_, r)| file_set.contains(&r.span.file))
        .map(|(i, _)| i)
        .collect();
    verify_items(
        checked,
        &fids,
        &bodyless_ensures,
        &cids,
        &rids,
        cache,
        diags,
    )
}

fn verify_items(
    checked: &Checked,
    fids: &[(FnId, &buri_semantics::compiler::semantics::typed::Body)],
    bodyless_ensures: &[(
        FnId,
        &buri_semantics::compiler::semantics::typed::FnContracts,
    )],
    cids: &[ConstId],
    rids: &[usize],
    cache: Option<&cache::VerifyCache>,
    diags: &mut Diagnostics,
) -> VerifiedProgram {
    let cycles = cycles::LemmaCycles::analyze(checked);
    let fn_results = parallel::map(fids.len(), |i| {
        let &(fid, body) = fids.get(i)?;
        if let Some(c) = cache {
            if let Some(obligations) = c.lookup(checked, fid, body, &cycles) {
                return Some((fid, (VerifiedFn::default(), Vec::new(), obligations)));
            }
        }
        let (vf, fn_diags, fn_obligations, unfolded) =
            extract::verify_fn(checked, fid, body, &cycles);
        if fn_diags.is_empty() {
            if let Some(c) = cache {
                c.store(checked, fid, body, &cycles, &unfolded, &fn_obligations);
            }
        }
        Some((fid, (vf, fn_diags, fn_obligations)))
    });
    let mut program = VerifiedProgram::default();
    for (fid, (vf, fn_diags, fn_obligations)) in fn_results.into_iter().flatten() {
        program.report.obligations.extend(fn_obligations);
        debug_assert!(
            program.report.all_diagnostics_represented(&fn_diags),
            "every emitted verification diagnostic must be represented in VerificationReport"
        );
        diags.items.extend(fn_diags);
        program.fns.insert(fid, vf);
    }
    for &(fid, fc) in bodyless_ensures {
        let info = checked.tables.fn_info(fid);
        for (idx, ens) in fc.ensures.iter().enumerate() {
            let label = ens
                .name
                .clone()
                .unwrap_or_else(|| idx.saturating_add(1).to_string());
            let mut d = Diagnostic::templated("verification-failed", ens.span);
            d.bind(
                "obligation",
                format!("postcondition of bodyless function `{}`", info.name),
            );
            diags.items.push(d);
            program.report.obligations.push(report::ObligationRecord {
                item: info.name.clone(),
                kind: "ensures",
                label,
                engine: "native",
                status: report::ObligationStatus::Refuted,
                executability: report::Executability::ProofOnly,
                span: ens.span,
                counterexample: None,
                assumptions: Vec::new(),
            });
        }
    }
    let const_results = parallel::map(cids.len(), |i| {
        let &cid = cids.get(i)?;
        let expr = checked.consts.get(&cid)?;
        let locals = checked.const_locals.get(&cid)?;
        Some((cid, extract::verify_const(checked, expr, locals, &cycles)))
    });
    for (cid, (vf, const_diags)) in const_results.into_iter().flatten() {
        diags.items.extend(const_diags);
        program.consts.insert(cid, vf);
    }
    let ref_results = parallel::map(rids.len(), |i| {
        let &rid = rids.get(i)?;
        let r = checked.refinements.get(rid)?;
        Some((
            r.name.clone(),
            refinement::verify_refinement(checked, r, &cycles),
        ))
    });
    for (ref_name, ref_diags) in ref_results.into_iter().flatten() {
        for (idx, d) in ref_diags.iter().enumerate() {
            program.report.obligations.push(report::ObligationRecord {
                item: ref_name.clone(),
                kind: "refinement",
                label: idx.saturating_add(1).to_string(),
                engine: "native",
                status: report::ObligationStatus::Refuted,
                executability: report::Executability::ProofOnly,
                span: d.span,
                counterexample: None,
                assumptions: Vec::new(),
            });
        }
        diags.items.extend(ref_diags);
    }
    program
}

#[cfg(test)]
mod tests {
    use crate::cert::{self, Fact, Proof, Term};
    use crate::domain::State;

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

    #[test]
    fn domain_proves_inverse_affine_equality_with_certificate() {
        // res_len == xs_len + 1 => res_len - 1 == xs_len
        let mut s = State::new();
        let xs_len = Term::App(1, vec![Term::Var(0)]);
        let res_len = Term::App(1, vec![Term::Var(1)]);
        s.assume(Fact::Eq(
            res_len.clone(),
            Term::add(xs_len.clone(), Term::Const(1)),
        ));
        let goal = Fact::Eq(Term::sub(res_len, Term::Const(1)), xs_len);
        assert!(
            s.prove(&goal).is_some(),
            "should prove res_len - 1 == xs_len"
        );
    }

    #[test]
    fn domain_proves_congruence_and_disequality_substitution() {
        let mut s = State::new();
        let m1 = Term::Var(1);
        let m2 = Term::Var(2);
        let k1 = Term::Var(3);
        let k2 = Term::Var(4);
        let v = Term::Var(5);
        let get1 = Term::App(10, vec![m1.clone(), k1.clone()]);
        let get2 = Term::App(10, vec![m2.clone(), k2.clone()]);
        let some_v = Term::App(11, vec![v]);
        s.assume(Fact::Eq(m1, m2));
        s.assume(Fact::Eq(k1.clone(), k2.clone()));
        s.assume(Fact::Eq(get1, some_v.clone()));
        assert!(
            s.prove(&Fact::Eq(get2, some_v)).is_some(),
            "congruence across equality chain should be certificate-checked"
        );

        let k3 = Term::Var(6);
        s.assume(Fact::Ne(k1, k3.clone()));
        assert!(
            s.prove(&Fact::Ne(k2, k3)).is_some(),
            "disequality should transfer across equality"
        );
    }

    #[test]
    fn domain_detects_transitive_eq_ne_and_bool_contradictions() {
        let mut s = State::new();
        let a = Term::Var(1);
        let b = Term::Var(2);
        let c = Term::Var(3);
        s.assume(Fact::Eq(a.clone(), b.clone()));
        s.assume(Fact::Eq(b, c.clone()));
        s.assume(Fact::Ne(a, c));
        assert!(s.is_unreachable(), "a == b == c && a != c is unreachable");

        let mut sb = State::new();
        let p1 = Term::App(20, vec![Term::Var(1), Term::Var(2)]);
        let p2 = Term::App(20, vec![Term::Var(3), Term::Var(2)]);
        sb.assume(Fact::BoolTrue(p1.clone()));
        sb.assume(Fact::BoolFalse(p2.clone()));
        sb.assume(Fact::Eq(p1, p2));
        assert!(
            sb.is_unreachable(),
            "BoolTrue(p1) && BoolFalse(p2) && p1 == p2 is unreachable"
        );
    }

    #[test]
    fn domain_proves_ne_across_equality_and_sub_nonneg() {
        let mut s = State::new();
        let head = Term::Var(0);
        let id = Term::Var(1);
        let target = Term::Var(2);
        let idx = Term::Var(3);
        let len = Term::Var(4);
        s.assume(Fact::Eq(head.clone(), id.clone()));
        s.assume(Fact::Ne(id, target.clone()));
        assert!(s.prove(&Fact::Ne(head, target)).is_some());

        s.assume(Fact::Lt(idx.clone(), len.clone()));
        let rem = Term::sub(len, Term::add(idx, Term::Const(1)));
        assert!(s.prove(&Fact::Le(Term::Const(0), rem)).is_some());
    }

    #[test]
    fn domain_proves_congruence_through_equality_classes() {
        let mut s = State::new();
        let x = Term::Var(0);
        let y = Term::Var(1);
        let z = Term::Var(2);
        let fx = Term::App(3, vec![x.clone()]);
        let fy = Term::App(3, vec![y.clone()]);
        s.assume(Fact::Eq(x, y));
        s.assume(Fact::Eq(z.clone(), fy));
        assert!(s.prove(&Fact::Eq(fx, z)).is_some());
    }

    #[test]
    fn domain_proves_nested_reverse_index_identity_with_certificate() {
        // len_tail == len_front - 1, j1 == len_tail - 1 - i, j2 == len_front - 1 - j1
        // => j2 == i + 1 (used in two-list queue dequeue refinement)
        let mut s = State::new();
        let len_front = Term::Var(1);
        let len_tail = Term::Var(2);
        let i = Term::Var(3);
        let j1 = Term::Var(4);
        let j2 = Term::Var(5);
        s.assume(Fact::Eq(
            len_tail.clone(),
            Term::sub(len_front.clone(), Term::Const(1)),
        ));
        s.assume(Fact::Eq(
            j1.clone(),
            Term::sub(Term::sub(len_tail, Term::Const(1)), i.clone()),
        ));
        s.assume(Fact::Eq(
            j2.clone(),
            Term::sub(Term::sub(len_front, Term::Const(1)), j1),
        ));
        let p = s.prove(&Fact::Eq(j2, Term::add(i, Term::Const(1))));
        assert!(p.is_some(), "should prove j2 == i + 1 with certificate");
    }

    #[test]
    fn domain_proves_enqueue_branch_contradictions() {
        // Reproduce enqueue:
        // len_f >= 0, len_b >= 0
        // len_fr1 == len_f, len_bp == len_b + 1, len_lhs == len_fr1 + len_bp
        // len_fr2 == len_f, len_c2 == len_fr2 + len_b, len_rhs == len_c2 + 1
        // 0 <= i < len_lhs
        let mut s = State::new();
        let len_f = Term::App(1, vec![Term::Var(1)]);
        let len_b = Term::App(1, vec![Term::Var(2)]);
        let len_fr1 = Term::App(1, vec![Term::Var(3)]);
        let len_bp = Term::App(1, vec![Term::Var(4)]);
        let len_lhs = Term::App(1, vec![Term::Var(5)]);
        let len_fr2 = Term::App(1, vec![Term::Var(6)]);
        let len_c2 = Term::App(1, vec![Term::Var(7)]);
        let len_rhs = Term::App(1, vec![Term::Var(8)]);
        let i = Term::Var(9);
        s.assume(Fact::Le(Term::Const(0), len_f.clone()));
        s.assume(Fact::Le(Term::Const(0), len_b.clone()));
        s.assume(Fact::Eq(len_fr1.clone(), len_f.clone()));
        s.assume(Fact::Eq(
            len_bp.clone(),
            Term::add(len_b.clone(), Term::Const(1)),
        ));
        s.assume(Fact::Eq(
            len_lhs.clone(),
            Term::add(len_fr1.clone(), len_bp),
        ));
        s.assume(Fact::Eq(len_fr2.clone(), len_f));
        s.assume(Fact::Eq(
            len_c2.clone(),
            Term::add(len_fr2.clone(), len_b.clone()),
        ));
        s.assume(Fact::Eq(
            len_rhs.clone(),
            Term::add(len_c2.clone(), Term::Const(1)),
        ));
        s.assume(Fact::Le(Term::Const(0), i.clone()));
        s.assume(Fact::Lt(i.clone(), len_lhs.clone()));

        // 1. Lengths equal
        assert!(
            s.prove(&Fact::Eq(len_lhs, len_rhs)).is_some(),
            "len_lhs == len_rhs"
        );

        // 2. Branch i < len_fr1 && i == len_c2 is contradictory
        let mut b1 = s.clone();
        b1.assume(Fact::Lt(i.clone(), len_fr1.clone()));
        b1.assume(Fact::Eq(i.clone(), len_c2.clone()));
        assert!(
            b1.is_contradictory(),
            "i < len_fr1 && i == len_c2 must be contradictory"
        );

        // 3. Branch i >= len_fr1, j == i - len_fr1, j < len_b, i == len_c2 is contradictory
        let mut b2 = s.clone();
        let j = Term::Var(10);
        b2.assume(Fact::Le(len_fr1.clone(), i.clone()));
        b2.assume(Fact::Eq(j.clone(), Term::sub(i.clone(), len_fr1.clone())));
        b2.assume(Fact::Lt(j.clone(), len_b.clone()));
        b2.assume(Fact::Eq(i.clone(), len_c2.clone()));
        assert!(
            b2.is_contradictory(),
            "j < len_b && i == len_c2 must be contradictory"
        );

        // 4. Branch i >= len_fr1, j == i - len_fr1, j == len_b, i < len_c2 is contradictory
        let mut b3 = s;
        b3.assume(Fact::Le(len_fr1.clone(), i.clone()));
        b3.assume(Fact::Eq(j.clone(), Term::sub(i.clone(), len_fr1)));
        b3.assume(Fact::Eq(j, len_b));
        b3.assume(Fact::Lt(i, len_c2));
        assert!(
            b3.is_contradictory(),
            "j == len_b && i < len_c2 must be contradictory"
        );
    }
}
