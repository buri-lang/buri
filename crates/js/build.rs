//! Splits and strips `runtime.js` once, here, rather than in every process
//! that emits JavaScript. `generate::runtime_declarations` reads the results.
#![allow(
    clippy::print_stderr,
    reason = "a build script's standard error is its diagnostic channel"
)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

#[path = "src/compiler/backend/js/runtime_text.rs"]
mod runtime_text;

fn main() {
    let dir = "src/compiler/backend/js";
    println!("cargo::rerun-if-changed={dir}/runtime.js");
    println!("cargo::rerun-if-changed={dir}/runtime_text.rs");
    let src = std::fs::read_to_string(format!("{dir}/runtime.js"))
        .unwrap_or_else(|e| fail(&format!("reading runtime.js: {e}")));
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap_or_else(|_| fail("no OUT_DIR")));

    // `(name, written start, written end, stripped start, stripped end)`.
    let mut stripped = String::new();
    let mut decls = String::from("&[\n");
    for (name, at) in runtime_text::declaration_ranges(&src) {
        let from = stripped.len();
        stripped.push_str(&runtime_text::strip(
            src.get(at.clone()).unwrap_or_default(),
        ));
        let to = stripped.len();
        let _ = writeln!(decls, "({name:?}, {}, {}, {from}, {to}),", at.start, at.end);
    }
    decls.push(']');

    let mut names = String::from("&[\n");
    for name in runtime_text::declared_names(&src) {
        let _ = writeln!(names, "{name:?},");
    }
    names.push(']');

    write(&out.join("runtime.stripped.js"), &stripped);
    write(&out.join("runtime_decls.rs"), &decls);
    write(&out.join("runtime_names.rs"), &names);
}

/// Writes only a changed file, so an unchanged runtime rebuilds nothing.
fn write(path: &Path, text: &str) {
    if std::fs::read_to_string(path).ok().as_deref() != Some(text) {
        std::fs::write(path, text)
            .unwrap_or_else(|e| fail(&format!("writing {}: {e}", path.display())));
    }
}

fn fail(message: &str) -> ! {
    eprintln!("error: {message}");
    std::process::exit(1)
}
