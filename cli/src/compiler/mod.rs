//! The compiler, one directory per stage.
//!
//! A module's source travels in one direction and never comes back:
//!
//! ```text
//! parsing  ->  semantics  ->  middle  ->  backend
//!  tree         typed         typed       JavaScript, and later a native object
//! ```
//!
//! `parsing` is a sibling of this module rather than a stage inside it,
//! because the formatter and the linter read a syntax tree without ever
//! reaching a type. Everything from `semantics` on is the compiler's alone.
//!
//! The four files here are the parts that are about a compilation rather than
//! about a stage of one: `modules` decides which files are in it, `driver`
//! runs the front end over them, `standard_library` supplies the modules every
//! compilation gets without asking, and `snapshot` checks those once per process
//! so that the next compilation does not.

pub mod backend;
pub mod driver;
pub mod modules;
pub mod snapshot;
pub use buri_middle::compiler::middle;
pub use buri_semantics::compiler::{semantics, standard_library};
pub use buri_verify as verify;

#[cfg(test)]
pub(crate) mod tests;
