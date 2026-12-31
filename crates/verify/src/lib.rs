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

/// Verify only functions and constants declared in `files`.
pub fn verify_files(
    checked: &Checked,
    files: &[FileId],
    diagnostics: &mut Diagnostics,
) -> report::VerificationReport {
    let program = lower::lower_program(checked);
    verifier::verify_program(&program, checked, Some(files), diagnostics)
}

/// Dev-only cached verification of `files`. Never use for `--release` gating.
pub fn verify_files_cached(
    checked: &Checked,
    files: &[FileId],
    cache: &mut cache::VerifyCache,
    diagnostics: &mut Diagnostics,
) -> report::VerificationReport {
    let program = lower::lower_program(checked);
    verifier::verify_program_with_cache(&program, checked, Some(files), Some(cache), diagnostics)
}
