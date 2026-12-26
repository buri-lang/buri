#![forbid(unsafe_code)]

//! Pure, zero-dependency verification kernels extracted to Lean 4 via Hax.

pub mod asm_arm64;
pub mod cert;
pub mod consteval;
pub mod crossing;
pub mod decision;
pub mod exhaustiveness;
pub mod graph;
pub mod hashing;
pub mod layout;
pub mod llvm_attrs;
pub mod rc_ir;
