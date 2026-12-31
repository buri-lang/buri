#![deny(clippy::wildcard_enum_match_arm)]

//! Formal verification intermediate representation and lowering for Buri.
//!
//! All verification passes consume [`ir::VerificationProgram`] produced by
//! [`lower::lower_program`], which acts as the single fail-closed gate from
//! checked typed syntax.

pub mod cert;
pub mod cycles;
pub mod domain;
pub mod ir;
pub mod lower;
pub mod smt;
