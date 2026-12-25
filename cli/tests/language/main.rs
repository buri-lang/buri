//! **What the language does**, on the backend that defines it.
//!
//! One binary, one module per suite. Everything here runs on the JavaScript
//! backend, which is the reference: `native/` asks whether the other backends
//! agree, and `native/agreement.rs` is the bridge between the two. The corpus
//! says so itself — `conformance/lib/*/BUILD.buri` declares
//! `test { platforms: [JS] }` — because a suite that names no platform runs
//! natively now, and a reference that moved with the default would not be one.
//!
//! | Module | Corpus | Question |
//! |---|---|---|
//! | [`conformance`] | `conformance/`, `reject/`, `crash/` | Does a program mean what SPEC says, and is a program that must not compile refused with the diagnostic recorded beside it? |
//! | [`standard_library`] | `core/*` | Does the standard library typecheck against itself? |
//! | [`corpus`] | every `.buri` in the repository | Does everything meant to compile parse, does every build file read, **is every source already what `buri format` writes**, is formatting a fixed point, is the tree-sitter grammar generated? |
//! | [`coverage_builtins`] | `core/*` signatures, `coverage::BUILTINS` | Is every stdlib function that picks a path for its caller counted as a branch under `--coverage`, or said not to be? |
//! | [`golden_javascript`] | `golden_javascript/` | What does the backend *compile to*, construct by construct? |
//! | [`lexing`] | scratch programs | Does the lexer read a word, an integer and a comment whole, at the edges of its fast paths, each punctuator as itself, and a character as its scalar value? |
//! | [`named_types`] | scratch programs | Does each built-in name and each alias in an annotation mean its type, and does a body minting thousands of type variables check? |
//! | [`parsing`] | scratch programs | Does the parser read operands, types, bindings and literals as written, spend its nesting and chain budgets the same at their limits, and read a file denser than it sets room aside for? |
//! | [`js_lookups`] | two generated programs | Do the standard library's Unicode lookups answer as `unicodedata` does while building no `BigInt` per digit and checking each table, and each string a scan reads, for astral scalars once? |
//! | [`js_streams`] | four generated programs | Does everything a program printed reach the stream, whichever of the three ways it ended and whether the stream is a pipe or a file? |
//! | [`js_words`] | two generated programs | Do rotates, shifts, byte reversals and bit counts of a word answer exactly while doing no `BigInt` arithmetic, and converting no literal count? |
//! | [`js_wrapping`] | one generated program | Does a loop of 32-bit wrapping arithmetic give the low bits of the exact answer with `BigInt` taken away? |
//! | [`pages`] | pages built for `web` | Does a mounted page show, hide and move what the headless double says it does, when a browser drives it? |
//! | [`round_trip`] | `conformance/`, `example/`'s generated modules | Does `core/buri/ast`'s `parse` read back what the compiler reads — the whole corpus rewritten by `parse` then `print`, and run — and is printing a fixed point? |
//! | [`scoped_bodies`] | `repositories/lsp/*/repo`, `example/` | Does an analysis that checks one file's bodies answer what a whole-closure one answers, for that file? |
//! | [`sharing`] | `runtime.js`, five generated programs | Is a list this backend did not allocate never written to, is growing one in a loop linear — beside another field as well as alone — and are `core/buri/ast`'s printer and lexer linear because of it? |
//! | [`symbols`] | `example/`, `repositories/testing/*/repo` | Does every function a program will define have a mangled symbol of its own, and does every JavaScript module declare each name once, so that node loads it? |
//!
//! [`debug_suite`] is not a suite: it holds the one run of the unmodified
//! conformance corpus that three of the tests above share. Nor is [`grammar`]:
//! it is the generator that [`corpus`] runs to check the tree-sitter grammar.
//!
//! ```text
//! cargo test -p buri --test language                       # all ten
//! cargo test -p buri --test language conformance::         # one of them
//! ```

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::arithmetic_side_effects,
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "test code. The lint set in `Cargo.toml` pins a promise about the \
              toolchain — that no input panics it — and a harness that drives \
              the toolchain is not the toolchain. A test that unwraps fails on \
              the line that broke, which is what a test is for, and threading \
              `?` through an assertion buys nothing. `clippy.toml` exempts \
              `#[test]` functions already; this covers the helpers around them."
)]

#[macro_use]
#[path = "../harness/mod.rs"]
mod harness;

mod built_in_names;
mod conformance;
mod corpus;
mod coverage_builtins;
mod debug_suite;
mod golden_javascript;
mod grammar;
mod js_lookups;
mod js_streams;
mod js_words;
mod js_wrapping;
mod lexing;
mod named_types;
mod page_base_url;
mod page_clipboard;
mod page_focus;
mod page_observers;
mod page_output;
mod page_pin_containing_box;
mod page_pointer_capture;
mod page_resume_skip;
mod page_served_contexts;
mod page_table_children;
mod page_targets;
mod page_texts;
mod page_time_zone;
mod page_window_scroll;
mod pages;
mod parsing;
mod round_trip;
mod scoped_bodies;
mod sharing;
mod standard_library;
mod symbols;
