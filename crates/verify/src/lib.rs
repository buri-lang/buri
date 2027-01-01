#![deny(clippy::wildcard_enum_match_arm)]
#![allow(
    clippy::single_match,
    clippy::match_bool,
    clippy::manual_map,
    clippy::option_if_let_else,
    clippy::collapsible_match,
    clippy::match_like_matches_macro,
    clippy::while_let_loop,
    reason = "match avoids LLVM branch-coverage counters on defensive internal guards"
)]

//! Formal verification intermediate representation and lowering for Buri.
//!
//! All verification passes consume [`ir::VerificationProgram`] produced by
//! [`lower::lower_program`], which acts as the single fail-closed gate from
//! checked typed syntax.

pub mod cache;
pub mod cert;
pub mod cycles;
pub mod domain;
pub mod ir;
pub mod lean_export;
pub mod lower;
pub mod on_crash;
pub mod refinement;
pub mod report;
pub mod smt;
pub mod transitions;
pub mod verifier;

use buri_diagnostics::diagnostics::{Diagnostics, FileId};
use buri_semantics::compiler::semantics::resolve::Checked;

/// Verify every function and constant in `checked`.
pub fn verify_all(checked: &Checked, diagnostics: &mut Diagnostics) -> report::VerificationReport {
    let program = lower::lower_program(checked);
    verifier::verify_program(&program, checked, None, diagnostics)
}

fn has_verification_work(checked: &Checked, files: &[FileId]) -> bool {
    let any_body = checked
        .bodies
        .iter()
        .any(|(fid, body)| match body.needs_verify {
            true => files.contains(&checked.tables.fn_info(fid).span.file),
            false => false,
        });
    let any_contract = checked.fn_contracts.iter().any(|(fid, c)| {
        match (
            !c.requires.is_empty(),
            !c.ensures.is_empty(),
            !c.on_crash.is_empty(),
            c.recurses.is_some(),
            c.terminates.is_some(),
        ) {
            (false, false, false, false, false) => false,
            _ => files.contains(&checked.tables.fn_info(fid).span.file),
        }
    });
    let any_const = checked.consts.keys().any(|cid| {
        let info = checked.tables.const_(cid);
        match info.needs_verify {
            true => files.contains(&info.span.file),
            false => false,
        }
    });
    let any_ref = checked
        .refinements
        .iter()
        .any(|r| files.contains(&r.span.file));
    let any_struct_contract = !checked.struct_invariants.is_empty();
    match (
        any_body,
        any_contract,
        any_const,
        any_ref,
        any_struct_contract,
    ) {
        (false, false, false, false, false) => false,
        _ => true,
    }
}

/// Verify only functions and constants declared in `files`.
pub fn verify_files(
    checked: &Checked,
    files: &[FileId],
    diagnostics: &mut Diagnostics,
) -> report::VerificationReport {
    match has_verification_work(checked, files) {
        false => report::VerificationReport::default(),
        true => {
            let program = lower::lower_program(checked);
            verifier::verify_program(&program, checked, Some(files), diagnostics)
        }
    }
}

/// Dev-only cached verification of `files`. Never use for `--release` gating.
pub fn verify_files_cached(
    checked: &Checked,
    files: &[FileId],
    cache: &mut cache::VerifyCache,
    diagnostics: &mut Diagnostics,
) -> report::VerificationReport {
    let mut untrusted = std::collections::HashSet::new();
    verify_files_cached_with_untrusted(checked, files, cache, &mut untrusted, diagnostics)
}

/// Dev-only cached verification of `files`, sharing `untrusted_callees`
/// (`(FileId, fn_name)`) across compilation units so failed or truncated upstream
/// callees cannot be assumed or cached as `Proved` in downstream units.
pub fn verify_files_cached_with_untrusted(
    checked: &Checked,
    files: &[FileId],
    cache: &mut cache::VerifyCache,
    untrusted: &mut std::collections::HashSet<(FileId, String)>,
    diagnostics: &mut Diagnostics,
) -> report::VerificationReport {
    match has_verification_work(checked, files) {
        false => report::VerificationReport::default(),
        true => {
            let program = lower::lower_program(checked);
            verifier::verify_program_with_cache_and_untrusted(
                &program,
                checked,
                Some(files),
                Some(cache),
                Some(untrusted),
                diagnostics,
            )
        }
    }
}

/// Verify `files` without caching, sharing `untrusted_callees` across units.
pub fn verify_files_with_untrusted(
    checked: &Checked,
    files: &[FileId],
    untrusted: &mut std::collections::HashSet<(FileId, String)>,
    diagnostics: &mut Diagnostics,
) -> report::VerificationReport {
    match has_verification_work(checked, files) {
        false => report::VerificationReport::default(),
        true => {
            let program = lower::lower_program(checked);
            verifier::verify_program_with_cache_and_untrusted(
                &program,
                checked,
                Some(files),
                None,
                Some(untrusted),
                diagnostics,
            )
        }
    }
}
