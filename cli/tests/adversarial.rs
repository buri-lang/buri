//! Hostile input, and the promise that none of it crashes the toolchain.
//!
//! The rule the lint set in `Cargo.toml` pins is that **no input may panic the
//! compiler**. A malformed source file, build file, schema, flag, or
//! language-server message must produce a diagnostic and a clean exit — never a
//! Rust panic, never a stack overflow, never a process killed by a signal.
//!
//! Every case here crashed the toolchain when it was written, or is one step
//! away from a case that did. They go through the *binary*, not the library,
//! because the binary is what a user runs and because the stack the toolchain
//! runs on is the binary's (`STACK` in `main.rs`) rather than a test thread's.
//!
//! The assertion is deliberately weak about *what* the toolchain says and
//! strong about *how* it stops: an exit status it chose, no `panicked at`, no
//! stack overflow. What a particular diagnostic reads like belongs in the
//! reject corpus, where it can be checked exactly.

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
mod harness;
use harness::*;

/// Asserts the toolchain stopped the way a program stops, rather than the way
/// one dies.
///
/// `Run::code` is `-1` when the process was killed by a signal, which is what a
/// stack overflow and an allocation failure look like from outside.
fn survived(run: &Run, what: &str) {
    let all = run.all();
    assert!(
        run.code >= 0,
        "{what}: the toolchain was killed by a signal rather than exiting:\n{}",
        indent(&all)
    );
    assert!(
        !all.contains("panicked at"),
        "{what}: the toolchain panicked:\n{}",
        indent(&all)
    );
    assert!(
        !all.contains("overflowed its stack") && !all.contains("stack overflow"),
        "{what}: the toolchain overflowed its stack:\n{}",
        indent(&all)
    );
    assert!(
        !all.contains("internal compiler error"),
        "{what}: an invariant the toolchain claims cannot be broken by input was broken by \
         input, which makes it a bug in the claim:\n{}",
        indent(&all)
    );
}

/// A repository with one JavaScript binary at `//app`, whose `main.buri` the
/// caller is about to replace with something hostile.
fn app(name: &str) -> Scratch {
    let s = Scratch::repo(name);
    s.binary_package("app", "from \"node\" import { NodeHost };\n\nexport fn main(host: NodeHost): Result<(), Str> {\n  .Ok(())\n}\n");
    s
}

// ---------------------------------------------------------------------------
// Source text
// ---------------------------------------------------------------------------

/// The lexer read the *byte* after a character it did not recognise, and every
/// character outside ASCII is more than one byte — so `let x = 5 × 3;`, or a
/// non-breaking space a word processor left behind, panicked with "byte index
/// is not a char boundary". A stray `×` is not exotic input.
#[test]
fn a_character_outside_ascii_is_a_diagnostic_rather_than_a_panic() {
    let s = app("adversarial-non-ascii");
    for (what, text) in [
        ("a multiplication sign", "from \"node\" import { NodeHost };\n\nexport fn main(host: NodeHost): Result<(), Str> {\n  let x = 5 × 3;\n  .Ok(())\n}\n"),
        ("an emoji", "from \"node\" import { NodeHost };\n\nexport fn main(host: NodeHost): Result<(), Str> {\n  🙂\n  .Ok(())\n}\n"),
        ("a non-breaking space", "from \"node\" import { NodeHost };\n\nexport fn main(host: NodeHost): Result<(), Str> {\n\u{a0} .Ok(())\n}\n"),
        ("a NUL byte", "from \"node\" import { NodeHost };\n\nexport fn main(host: NodeHost): Result<(), Str> {\n\u{0}  .Ok(())\n}\n"),
        ("a right-to-left mark", "from \"node\" import { NodeHost };\n\nexport fn main(host: NodeHost): Result<(), Str> {\n  \u{200f}.Ok(())\n}\n"),
    ] {
        s.write("app/main.buri", text);
        let run = s.run(&["build", "//app"]);
        survived(&run, what);
        run.exits(1).says("unexpected character");
    }
}

/// The code point is spelled out because the two characters most likely to
/// reach that diagnostic — a non-breaking space and a zero-width space — are
/// invisible, and "unexpected character ` `" is not a message anyone can act
/// on.
#[test]
fn an_invisible_character_is_named_by_its_code_point() {
    let s = app("adversarial-invisible");
    s.write("app/main.buri", "from \"node\" import { NodeHost };\n\nexport fn main(host: NodeHost): Result<(), Str> {\n\u{a0} .Ok(())\n}\n");
    s.run(&["build", "//app"]).exits(1).says("U+00A0");
}

/// A file that is not UTF-8 at all is refused by name, rather than by
/// `read_to_string` unwrapping somewhere.
#[test]
fn a_source_file_that_is_not_utf8_is_refused() {
    let s = app("adversarial-not-utf8");
    std::fs::write(s.path("app/main.buri"), b"from \"node\" import { NodeHost };\n\nexport fn main(host: NodeHost): Result<(), Str> {\n\xff\xfe\n}\n")
        .unwrap();
    let run = s.run(&["build", "//app"]);
    survived(&run, "invalid UTF-8 in a source file");
    run.exits(1).says("app/main.buri");
}

#[test]
fn an_empty_source_file_is_a_diagnostic() {
    let s = app("adversarial-empty");
    s.write("app/main.buri", "");
    let run = s.run(&["build", "//app"]);
    survived(&run, "a zero-length source file");
    run.exits(1);
}

/// Every way of leaving a construct open at the end of the file, in one file,
/// because each one is a place where a scanner runs off the end.
#[test]
fn everything_left_unterminated_is_a_diagnostic() {
    let s = app("adversarial-unterminated");
    for (what, text) in [
        ("a string", "from \"node\" import { NodeHost };\n\nexport fn main(host: NodeHost): Result<(), Str> {\n  let s = \"abc\n"),
        ("a character", "from \"node\" import { NodeHost };\n\nexport fn main(host: NodeHost): Result<(), Str> {\n  let c = 'a\n"),
        ("a block comment", "from \"node\" import { NodeHost };\n\nexport fn main(host: NodeHost): Result<(), Str> {\n  /* open\n"),
        ("a template hole", "from \"node\" import { NodeHost };\n\nexport fn main(host: NodeHost): Result<(), Str> {\n  let s = \"a${\n"),
        ("a unicode escape", "from \"node\" import { NodeHost };\n\nexport fn main(host: NodeHost): Result<(), Str> {\n  let s = \"\\u{1F60\n"),
        ("a block", "from \"node\" import { NodeHost };\n\nexport fn main(host: NodeHost): Result<(), Str> {\n  let x = 1;\n"),
    ] {
        s.write("app/main.buri", text);
        let run = s.run(&["build", "//app"]);
        survived(&run, what);
        run.exits(1);
    }
}

// ---------------------------------------------------------------------------
// Depth: the shapes that are a tree deeper than they look
// ---------------------------------------------------------------------------

/// The parser bounds how deep the grammar may nest a production inside itself,
/// because every stage after it walks the tree by recursion. Ten thousand of
/// anything is a diagnostic rather than a stack overflow.
#[test]
fn nesting_deeper_than_the_limit_is_a_diagnostic() {
    let s = app("adversarial-nesting");
    let n = 10_000;
    for (what, text) in [
        ("parentheses", format!("from \"node\" import {{ NodeHost }};\n\nexport fn main(host: NodeHost): Result<(), Str> {{\n  let x = {}1{};\n  .Ok(())\n}}\n", "(".repeat(n), ")".repeat(n))),
        ("array literals", format!("from \"node\" import {{ NodeHost }};\n\nexport fn main(host: NodeHost): Result<(), Str> {{\n  let x = {}1{};\n  .Ok(())\n}}\n", "[".repeat(n), "]".repeat(n))),
        ("blocks", format!("from \"node\" import {{ NodeHost }};\n\nexport fn main(host: NodeHost): Result<(), Str> {{\n  let x = {}1{};\n  .Ok(())\n}}\n", "{".repeat(n), "}".repeat(n))),
        ("type arguments", format!("from \"node\" import {{ NodeHost }};\n\nexport fn main(host: NodeHost): Result<(), Str> {{\n  let x: {}I32{} = list.empty();\n  .Ok(())\n}}\n", "List<".repeat(n), ">".repeat(n))),
        ("template holes", format!("from \"node\" import {{ NodeHost }};\n\nexport fn main(host: NodeHost): Result<(), Str> {{\n  let x = {}1{};\n  .Ok(())\n}}\n", "\"a${".repeat(n), "}b\"".repeat(n))),
        ("array patterns", format!("from \"node\" import {{ NodeHost }};\n\nexport fn main(host: NodeHost): Result<(), Str> {{\n  let x = match ([1]) {{ {}a{} => 1, _ => 0 }};\n  .Ok(())\n}}\n", "[".repeat(n), "]".repeat(n))),
        ("lambdas", format!("from \"node\" import {{ NodeHost }};\n\nexport fn main(host: NodeHost): Result<(), Str> {{\n  let x = {}1;\n  .Ok(())\n}}\n", "fn(a) => ".repeat(n))),
    ] {
        s.write("app/main.buri", &text);
        let run = s.run(&["build", "//app"]);
        survived(&run, what);
        run.exits(1).says("nests too deeply");
    }
}

/// A `<` in expression position is either type arguments or a comparison, and
/// telling them apart means looking ahead for the `>` that would close the
/// list. The look is bounded (`MAX_TYPE_ARG_LOOKAHEAD`), which is what keeps a
/// file that is nothing but `<` linear rather than quadratic — and what makes
/// nesting past the bound a comparison, and so a diagnostic, rather than a
/// type-argument list deeper than the parser's stack.
#[test]
fn type_arguments_in_an_expression_do_not_look_ahead_forever() {
    let s = app("adversarial-type-args");
    for (what, text) in [
        // No `>` anywhere: every one of these is a comparison, and the scan
        // for a `>` must not walk to the end of the file at each `<`.
        (
            "unclosed type arguments",
            format!(
                "from \"node\" import {{ NodeHost }};\n\nexport fn main(host: NodeHost): Result<(), Str> {{\n  let x = {}b;\n  .Ok(())\n}}\n",
                "a<".repeat(20_000)
            ),
        ),
        // Closed, and far deeper than the look: read as a comparison, which
        // is a chain, which is a sentence rather than a stack overflow.
        (
            "type arguments nested past the look",
            format!(
                "from \"node\" import {{ NodeHost }};\n\nexport fn main(host: NodeHost): Result<(), Str> {{\n  let x = {}b{}(c);\n  .Ok(())\n}}\n",
                "a<".repeat(5_000),
                ">".repeat(5_000)
            ),
        ),
    ] {
        s.write("app/main.buri", &text);
        let run = s.run(&["build", "//app"]);
        survived(&run, what);
        run.exits(1);
    }
}

/// A prefix operator's operand is another unary expression, which is the one
/// place the grammar recursed without spending the nesting budget: a hundred
/// thousand `!`s overflowed the stack while parsing.
#[test]
fn a_prefix_operator_chain_is_bounded() {
    let s = app("adversarial-prefix");
    for op in ["!", "-", "~"] {
        let text = format!(
            "from \"node\" import {{ NodeHost }};\n\nexport fn main(host: NodeHost): Result<(), Str> {{\n  let x = {}1;\n  .Ok(())\n}}\n",
            op.repeat(100_000)
        );
        s.write("app/main.buri", &text);
        let run = s.run(&["build", "//app"]);
        survived(&run, &format!("a chain of `{op}`"));
        run.exits(1);
    }
}

/// `a + b + c`, `x.f().g()` and `if … else if …` are flat to a reader and one
/// node deep per link in the tree. The parser builds them with a loop, so its
/// own stack was never the problem; the stack of every pass that walks what it
/// built was. A hundred thousand links is a diagnostic.
#[test]
fn a_chain_longer_than_the_limit_is_a_diagnostic() {
    let s = app("adversarial-chains");
    let n = 100_000;
    for (what, text) in [
        ("binary operators", format!("from \"node\" import {{ NodeHost }};\n\nexport fn main(host: NodeHost): Result<(), Str> {{\n  let x = 1{};\n  .Ok(())\n}}\n", " + 1".repeat(n))),
        ("logical operators", format!("from \"node\" import {{ NodeHost }};\n\nexport fn main(host: NodeHost): Result<(), Str> {{\n  let x = true{};\n  .Ok(())\n}}\n", " && true".repeat(n))),
        ("method calls", format!("from \"node\" import {{ NodeHost }};\n\nexport fn main(host: NodeHost): Result<(), Str> {{\n  let x = 1{};\n  .Ok(())\n}}\n", ".abs()".repeat(n))),
    ] {
        s.write("app/main.buri", &text);
        let run = s.run(&["build", "//app"]);
        survived(&run, what);
        run.exits(1).says("this chain is too long");
    }
}

/// An `else if` chain is the shape a *generated* decoder has — one per protobuf
/// field — so the budget it spends has to be large enough for a schema nobody
/// would call pathological. A thousand of them compiles; a hundred thousand is
/// a diagnostic. Both of those used to be a stack overflow.
#[test]
fn an_else_if_chain_compiles_at_the_size_generated_code_reaches() {
    let s = app("adversarial-else-if");
    let ok: String = (0..1_000)
        .map(|i| format!("if (x == {i}) {{ {i} }} else "))
        .collect();
    s.write(
        "app/main.buri",
        &format!(
            "from \"node\" import {{ NodeHost }};\nfn pick(x: I32): I32 {{\n  {ok}{{ -1 }}\n}}\n\
             export fn main(host: NodeHost): Result<(), Str> {{\n  let _ = pick(1);\n  .Ok(())\n}}\n"
        ),
    );
    let run = s.run(&["build", "//app"]);
    survived(&run, "a thousand `else if`s");
    run.ok();
}

/// A protobuf message with a field per line generates one `else if` per field,
/// so a large schema is a deep tree in a file nobody wrote. Five hundred fields
/// overflowed the stack; two thousand now build.
#[test]
fn a_protobuf_schema_with_many_fields_builds() {
    let s = wide_schema_repo("adversarial-proto", 2_000);
    let run = s.run(&["build", "//lib/big"]);
    survived(&run, "a schema with two thousand fields");
    run.ok();
}

/// The same schema, with the JavaScript runtime given a quarter of a megabyte
/// of stack instead of the several it usually has.
///
/// **The generator that reads a `.proto` is a Buri program, so a schema's size
/// must not be a stack depth in it.** It was: the printer in `core/buri/ast`
/// recursed into the `else` of a chain, two frames a field, so two thousand
/// fields wanted a megabyte of stack — and the host with the least of it lost.
/// CI's arm64 Linux leg answered "the generator produced no response" for a
/// schema every other host built.
///
/// The count and the cap are a pair: the old shape needed four times this to
/// print two thousand fields, and the walk that replaced it needs no more for
/// two thousand than for two.
#[test]
fn a_protobuf_schema_builds_on_a_small_stack() {
    let s = wide_schema_repo("adversarial-proto-stack", 2_000);
    let Some(shim) = small_stack_runtime(SMALL_STACK) else {
        ci::missing(
            "adversarial",
            "the JavaScript runtime is neither bun nor node on PATH, so its stack cannot be capped",
        );
        return;
    };
    let run = s.run_with_env(&["build", "//lib/big"], &[("BURI_JS", &shim)]);
    survived(
        &run,
        "a schema with two thousand fields on a quarter-megabyte stack",
    );
    run.ok();
}

/// A repository of one library whose only source is a `.proto` of `fields`
/// `int32`s, handed to the generator this toolchain ships.
fn wide_schema_repo(name: &str, fields: usize) -> Scratch {
    let s = Scratch::repo(name);
    s.write(
        "lib/big/BUILD.buri",
        "library {\n  generators: [{ tool: \"proto\", inputs: [\"big.proto\"] }]\n}\n",
    );
    s.write(
        "lib/big/lib.buri",
        "from \"//lib/big/big.proto\" export { M };\n",
    );
    let lines: String = (0..fields)
        .map(|i| format!("  int32 f{i} = {};\n", i + 1))
        .collect();
    s.write(
        "lib/big/big.proto",
        &format!("edition = \"2026\";\n\npackage big.v1;\n\nmessage M {{\n{lines}}}\n"),
    );
    s
}

/// The stack a generator has to answer any schema in.
const SMALL_STACK: usize = 256 * 1024;

/// A shim for the JavaScript runtime that caps its stack, as an absolute path
/// for `BURI_JS`.
///
/// A wrapper script rather than a flag, because the build spawns a generator
/// with an environment it built itself — `build::spawn::command` clears the
/// inherited one — so a cap has to travel inside the program rather than
/// around it. `bun` takes one from JavaScriptCore's own knob and `node` has a
/// flag; the real runtime is named by absolute path, because the shim runs
/// with no `PATH` to look it up on.
fn small_stack_runtime(bytes: usize) -> Option<String> {
    let runtime = js_runtime();
    let real = which(&runtime)?;
    let body = match runtime.as_str() {
        "bun" => format!("BUN_JSC_maxPerThreadStackUsage={bytes} exec {real} \"$@\"\n"),
        "node" => format!("exec {real} --stack-size={} \"$@\"\n", bytes / 1024),
        _other => return None,
    };
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("small-stack-{runtime}-{}.sh", std::process::id()));
    write_executable(&path, format!("#!/bin/sh\n{body}"));
    Some(path.display().to_string())
}

/// `bun` -> `/usr/local/bin/bun`, the way `build::spawn::resolve` does it.
fn which(program: &str) -> Option<String> {
    if program.contains(std::path::MAIN_SEPARATOR) {
        return Some(program.to_string());
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(program))
        .find(|p| p.is_file())
        .map(|p| p.display().to_string())
}

/// One arm per variant of a wide enum: flat source, but the JavaScript backend
/// makes it an `else if` chain one link per arm that `minify` walks by
/// recursion before `switches` flattens it — so the arm count is stack, in a
/// pass no parser bound covers. Fifty thousand arms go through JavaScript
/// alone: the shape is that backend's, and native emission of the same program
/// is a minute of work for no more coverage of it.
#[test]
fn a_match_with_an_arm_per_variant_builds() {
    let s = Scratch::repo("adversarial-wide-match");
    for (arms, native) in [(10_000usize, true), (50_000, false)] {
        s.write("app/BUILD.buri", &wide_match_build_file(native));
        s.write("app/main.buri", &wide_match_source(arms));
        let run = s.run(&["build", "//app"]);
        survived(&run, &format!("a match with {arms} arms"));
        run.ok();
    }
}

/// A binary that emits JavaScript, and the host's native platform beside it.
fn wide_match_build_file(native: bool) -> String {
    let os = if cfg!(target_os = "macos") {
        Some("macos")
    } else if cfg!(target_os = "linux") {
        Some("linux")
    } else {
        None
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    };
    match os.filter(|_| native) {
        Some(os) => format!(
            "binary {{\n  outputs: [{{ platform: \"node\" }}, {{ platform: \"native\", variant: \"{os}-{arch}\", entries: [{{ name: \"main\", function: \"mainNative\" }}] }}]\n}}\n"
        ),
        None => JS_BINARY.to_string(),
    }
}

/// An enum of `arms` variants and a match that covers every one of them.
fn wide_match_source(arms: usize) -> String {
    let mut s = String::from(
        "from \"native\" import { NativeHost };\nfrom \"node\" import { NodeHost };\n\nexport enum Wide {\n",
    );
    for i in 0..arms {
        s.push_str(&format!("  V{i}(I32),\n"));
    }
    s.push_str("}\n\nfn classify(w: Wide): I32 {\n  match (w) {\n");
    for i in 0..arms {
        s.push_str(&format!("    .V{i}(n) => n + {i},\n"));
    }
    s.push_str("  }\n}\n\nexport fn main(host: NodeHost): Result<(), Str> {\n  run()\n}\n\n");
    s.push_str("export fn mainNative(host: NativeHost): Result<(), Str> {\n  run()\n}\n\n");
    s.push_str("fn run(): Result<(), Str> {\n");
    s.push_str("  if (classify(.V0(1)) == 0) { .Err(\"zero\") } else { .Ok(()) }\n}\n");
    s
}

// ---------------------------------------------------------------------------
// Volume
// ---------------------------------------------------------------------------

/// A diagnostic used to print the whole line it points at. A generated or
/// minified file is *one* line, so forty thousand errors in a two-megabyte line
/// wrote seventy gigabytes to the terminal — a failure that takes the machine
/// with it rather than only the build. A long line is now a window around the
/// caret.
#[test]
fn diagnostics_in_one_enormous_line_do_not_fill_the_disk() {
    let s = app("adversarial-one-line");
    let chain: String = (0..20_000)
        .map(|i| format!("if (x == {i}) {{ {i} }} else "))
        .collect();
    s.write(
        "app/main.buri",
        &format!(
            "from \"node\" import {{ NodeHost }};\nfn pick(x: I32): I32 {{ {chain}{{ -1 }} }}\n\
             export fn main(host: NodeHost): Result<(), Str> {{\n  let _ = pick(1);\n  .Ok(())\n}}\n"
        ),
    );
    let run = s.run(&["build", "//app"]);
    survived(&run, "many errors in one very long line");
    let printed = run.all().len();
    // The source is about half a megabyte on one line. Printing it once per
    // diagnostic would be gigabytes; a window is a few hundred bytes each.
    assert!(
        printed < 64 * 1024 * 1024,
        "the diagnostics for one long line came to {printed} bytes"
    );
}

/// The lexer and the parser both hold literals whose text is unbounded, and the
/// integer paths parse into fixed-width types.
#[test]
fn absurd_literals_are_diagnostics() {
    let s = app("adversarial-literals");
    for (what, value, says) in [
        (
            "four hundred digits",
            "9".repeat(400),
            "does not fit in 128 bits [integer-too-wide]",
        ),
        (
            "a hexadecimal of the same size",
            format!("0x{}", "f".repeat(400)),
            "does not fit in 128 bits [integer-too-wide]",
        ),
        (
            "a binary of the same size",
            format!("0b{}", "1".repeat(4000)),
            "does not fit in 128 bits [integer-too-wide]",
        ),
        (
            "an exponent that overflows",
            "1e999999".to_string(),
            "`1e999999` is too large for any float type [float-too-large]",
        ),
        (
            "a huge tuple index",
            format!("(1, 2).{}", "9".repeat(30)),
            "is not a tuple index [invalid-tuple-index]",
        ),
    ] {
        s.write(
            "app/main.buri",
            &format!("from \"node\" import {{ NodeHost }};\n\nexport fn main(host: NodeHost): Result<(), Str> {{\n  let x = {value};\n  .Ok(())\n}}\n"),
        );
        let run = s.run(&["build", "//app"]);
        survived(&run, what);
        run.exits(1).says(says);
    }
}

/// A token holds a literal's index in three bytes, so a literal after sixteen
/// million others is found another way. Its value is still the one written.
#[test]
fn a_literal_after_sixteen_million_others_keeps_its_value() {
    let s = app("adversarial-many-literals");
    let many = "1 ".repeat(1 << 24);
    s.write(
        "app/main.buri",
        &format!("{many}\nfn wide(): U8 {{\n  300\n}}\n"),
    );
    let run = s.run(&["build", "//app"]);
    survived(&run, "sixteen million literals");
    run.exits(1).says("300 is not representable in `U8`");
}

// ---------------------------------------------------------------------------
// Build files and schemas
// ---------------------------------------------------------------------------

#[test]
fn a_hostile_build_file_is_a_diagnostic() {
    let s = app("adversarial-build-file");
    for (what, text) in [
        (
            "nested braces",
            format!("{}{}", "binary {".repeat(10_000), "}".repeat(10_000)),
        ),
        (
            "nested lists",
            format!(
                "binary {{ outputs: {}{} }}",
                "[".repeat(10_000),
                "]".repeat(10_000)
            ),
        ),
        (
            "an unterminated string",
            "binary {\n  name: \"open\n".to_string(),
        ),
        (
            "a number nothing holds",
            "binary {\n  timeout_seconds: 999999999999999999999999\n}\n".to_string(),
        ),
        (
            "a character outside ASCII",
            "binary {\n  × \n}\n".to_string(),
        ),
        ("nothing at all", String::new()),
    ] {
        s.write("app/BUILD.buri", &text);
        let run = s.run(&["build", "//app"]);
        survived(&run, what);
    }
}

#[test]
fn a_build_file_that_is_a_directory_is_a_diagnostic() {
    let s = app("adversarial-build-dir");
    std::fs::remove_file(s.path("app/BUILD.buri")).unwrap();
    std::fs::create_dir(s.path("app/BUILD.buri")).unwrap();
    let run = s.run(&["build", "//app"]);
    survived(&run, "a BUILD.buri that is a directory");
    assert!(
        run.code != 0,
        "a directory named BUILD.buri built successfully"
    );
}

#[test]
fn a_repo_file_that_is_a_directory_is_a_diagnostic() {
    let s = app("adversarial-repo-dir");
    std::fs::remove_file(s.path("REPO.buri")).unwrap();
    std::fs::create_dir(s.path("REPO.buri")).unwrap();
    let run = s.run(&["build", "//app"]);
    survived(&run, "a REPO.buri that is a directory");
    assert!(
        run.code != 0,
        "a directory named REPO.buri built successfully"
    );
}

#[test]
fn a_source_file_that_is_a_directory_is_a_diagnostic() {
    let s = app("adversarial-source-dir");
    std::fs::remove_file(s.path("app/main.buri")).unwrap();
    std::fs::create_dir(s.path("app/main.buri")).unwrap();
    let run = s.run(&["build", "//app"]);
    survived(&run, "a main.buri that is a directory");
    assert!(
        run.code != 0,
        "a directory named main.buri built successfully"
    );
}

/// A hostile schema is a diagnostic. One test per schema, each in a repository
/// of its own, because each is a `std/proto` build and seven of them one after
/// another were the longest test in the suite.
fn a_hostile_schema_is_a_diagnostic(what: &str, text: &str) {
    let s = Scratch::repo("adversarial-schema");
    s.write(
        "lib/bad/BUILD.buri",
        "library {\n  generators: [{ tool: \"proto\", inputs: [\"bad.proto\"] }]\n}\n",
    );
    s.write(
        "lib/bad/lib.buri",
        "from \"//lib/bad/bad.proto\" export { M };\n",
    );
    s.write("lib/bad/bad.proto", text);
    let run = s.run(&["build", "//lib/bad"]);
    survived(&run, what);
}

#[test]
fn a_hostile_schema_of_nested_messages_is_a_diagnostic() {
    a_hostile_schema_is_a_diagnostic(
        "nested messages",
        &format!(
            "edition = \"2026\";\npackage p;\n{}{}",
            "message M {".repeat(10_000),
            "}".repeat(10_000)
        ),
    );
}

#[test]
fn a_hostile_schema_with_a_field_number_nothing_holds_is_a_diagnostic() {
    a_hostile_schema_is_a_diagnostic(
        "a field number nothing holds",
        "edition = \"2026\";\npackage p;\nmessage M { int32 a = 999999999999999999999; }\n",
    );
}

#[test]
fn a_hostile_schema_with_a_negative_field_number_is_a_diagnostic() {
    a_hostile_schema_is_a_diagnostic(
        "a negative field number",
        "edition = \"2026\";\npackage p;\nmessage M { int32 a = -1; }\n",
    );
}

#[test]
fn a_hostile_schema_escaping_a_character_outside_ascii_is_a_diagnostic() {
    a_hostile_schema_is_a_diagnostic(
        "an escape of a character outside ASCII",
        "edition = \"2026\";\npackage p;\nmessage M { string s = 1 [default = \"\\é\"]; }\n",
    );
}

#[test]
fn a_hostile_schema_with_a_message_that_contains_itself_is_a_diagnostic() {
    a_hostile_schema_is_a_diagnostic(
        "a message that contains itself",
        "edition = \"2026\";\npackage p;\nmessage M { M m = 1; }\n",
    );
}

#[test]
fn a_hostile_schema_that_imports_itself_is_a_diagnostic() {
    a_hostile_schema_is_a_diagnostic(
        "a file that imports itself",
        "edition = \"2026\";\nimport \"lib/bad/bad.proto\";\npackage p;\nmessage M { int32 a = 1; }\n",
    );
}

#[test]
fn an_empty_schema_is_a_diagnostic() {
    a_hostile_schema_is_a_diagnostic("nothing at all", "");
}

// ---------------------------------------------------------------------------
// The command line
// ---------------------------------------------------------------------------

/// Argument handling is the first thing a user's bytes reach, and the one place
/// where "there is no next argument" is a thing to check rather than to assume.
#[test]
fn a_hostile_command_line_is_a_usage_error() {
    let s = app("adversarial-argv");
    let long = "/".repeat(100_000);
    let cases: Vec<Vec<&str>> = vec![
        vec![""],
        vec!["build", ""],
        vec!["build", "//"],
        vec!["build", "///"],
        vec!["build", "...."],
        vec!["build", "//..."],
        vec!["build", &long],
        vec!["build", "--error-format"],
        vec!["build", "--error-format="],
        vec!["build", "--error-format=nonsense"],
        vec!["build", "--"],
        vec!["build", "--nope"],
        vec!["build", "-"],
        vec!["query"],
        vec!["query", "deps"],
        vec!["query", "deps", ""],
        vec!["query", "path"],
        vec!["query", "path", "//app"],
        vec!["docs", ""],
        vec!["docs", "error"],
        vec!["docs", "error", ""],
        vec!["run"],
        vec!["test", "--filter"],
        vec!["gen", ""],
        vec!["lint", "--fix", ""],
        vec!["format", ""],
    ];
    for argv in cases {
        let run = s.run(&argv);
        survived(&run, &format!("`buri {}`", argv.join(" ")));
        if argv != ["build", "//..."] && argv != ["docs", "error"] && argv != ["run"] {
            assert_ne!(
                run.code,
                0,
                "`buri {}` succeeded unexpectedly\nstdout:\n{}\nstderr:\n{}",
                argv.join(" "),
                run.stdout,
                run.stderr
            );
        }
    }
}

// ---------------------------------------------------------------------------
// The language server
// ---------------------------------------------------------------------------

/// The framing read the declared length into a buffer it allocated first, so
/// `Content-Length: 18446744073709551615` aborted the process on the allocation
/// before a byte of the body arrived. A header is a number someone else wrote.
#[test]
fn an_absurd_content_length_is_refused_rather_than_allocated() {
    let s = app("adversarial-lsp-framing");
    for header in [
        "18446744073709551615",
        "999999999999999999999999",
        "1099511627776",
        "-1",
        "abc",
        "",
    ] {
        let message = format!("Content-Length: {header}\r\n\r\n{{}}");
        let run = s.run_with_stdin(&["lsp"], message.as_bytes());
        survived(&run, &format!("Content-Length: {header}"));
    }
}

/// A position is two numbers a client sent. Past the end of the file, past the
/// end of the line, inside a multi-byte character, and the largest number the
/// protocol can spell are all things an editor can ask about.
///
/// This asks only whether the server survived them. What each one *answers* is
/// pinned by the golden session
/// `cli/tests/repositories/lsp/a_position_the_client_made_up`, which drives the
/// same requests — the two are deliberately separate, because a crash and a
/// wrong answer are different failures and a test that mixed them would report
/// one as the other.
#[test]
fn a_position_the_client_made_up_is_answered_rather_than_indexed() {
    let s = app("adversarial-lsp-positions");
    let root = s.root.display().to_string();
    let uri = format!("file://{root}/app/main.buri");
    // `café 🙂` puts a two-byte and a four-byte character on line 3.
    let text = "from \\\"node\\\" import { NodeHost };\\n\\nexport fn main(host: NodeHost): Result<(), Str> {\\n    let s = \\\"café 🙂\\\";\\n    .Ok(())\\n}\\n";
    let mut session = String::new();
    let mut push = |line: &str| {
        session.push_str(&format!("Content-Length: {}\r\n\r\n{line}", line.len()));
    };
    push(&format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"rootUri":"file://{root}"}}}}"#
    ));
    push(r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#);
    push(&format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":"{uri}","languageId":"buri","version":1,"text":"{text}"}}}}}}"#
    ));
    for (id, method, line, character) in [
        (2, "textDocument/hover", "4294967295", "4294967295"),
        (3, "textDocument/hover", "3", "19"),
        (4, "textDocument/hover", "-5", "-9"),
        (5, "textDocument/definition", "999999", "0"),
        (6, "textDocument/completion", "3", "4294967295"),
        (7, "textDocument/hover", "0", "0"),
        // Every other request that takes a position, on the character that
        // splits into a surrogate pair and on a line the file does not have.
        (8, "textDocument/typeDefinition", "3", "4294967295"),
        (9, "textDocument/declaration", "3", "19"),
        (10, "textDocument/documentHighlight", "3", "19"),
        (11, "textDocument/references", "999999", "999999"),
        (12, "textDocument/signatureHelp", "3", "19"),
        (13, "textDocument/signatureHelp", "4294967295", "0"),
        (14, "textDocument/prepareRename", "3", "19"),
    ] {
        push(&format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":{line},"character":{character}}}}}}}"#
        ));
    }
    // A document nobody opened, a URI that is not one, and params of the wrong
    // shape entirely.
    push(
        r#"{"jsonrpc":"2.0","id":20,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///nowhere/x.buri"},"position":{"line":0,"character":0}}}"#,
    );
    push(
        r#"{"jsonrpc":"2.0","id":21,"method":"textDocument/hover","params":{"textDocument":{"uri":"file://%zz%"},"position":{"line":0,"character":0}}}"#,
    );
    push(r#"{"jsonrpc":"2.0","id":22,"method":"textDocument/hover","params":{}}"#);
    push(r#"{"jsonrpc":"2.0","id":23,"method":"textDocument/hover"}"#);
    push(
        r#"{"jsonrpc":"2.0","id":24,"method":"textDocument/hover","params":{"textDocument":{"uri":42},"position":"nope"}}"#,
    );
    push(r#"{"jsonrpc":"2.0","id":25,"method":"nonsense/method","params":{}}"#);
    // The requests whose params are not only a position: a rename with no new
    // name and one with a new name that is not a name, a selection range whose
    // positions are not positions, and a query that is not a string.
    push(&format!(
        r#"{{"jsonrpc":"2.0","id":30,"method":"textDocument/rename","params":{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":0,"character":10}}}}}}"#
    ));
    push(&format!(
        r#"{{"jsonrpc":"2.0","id":31,"method":"textDocument/rename","params":{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":0,"character":10}},"newName":"  "}}}}"#
    ));
    push(&format!(
        r#"{{"jsonrpc":"2.0","id":32,"method":"textDocument/selectionRange","params":{{"textDocument":{{"uri":"{uri}"}},"positions":[1,"x",{{}}]}}}}"#
    ));
    push(&format!(
        r#"{{"jsonrpc":"2.0","id":33,"method":"textDocument/foldingRange","params":{{"textDocument":{{"uri":"{uri}"}}}}}}"#
    ));
    push(r#"{"jsonrpc":"2.0","id":34,"method":"workspace/symbol","params":{"query":7}}"#);
    push(r#"{"jsonrpc":"2.0","id":35,"method":"workspace/symbol","params":{}}"#);
    push(r#"{"jsonrpc":"2.0","id":26,"method":"shutdown"}"#);
    push(r#"{"jsonrpc":"2.0","method":"exit"}"#);

    let run = s.run_with_stdin(&["lsp"], session.as_bytes());
    survived(&run, "a session of made-up positions");
    run.exits(0);
    assert!(
        run.stderr.is_empty(),
        "unexpected LSP stderr:\n{}",
        run.stderr
    );
}

/// The reader is recursive and the text arrives on a socket, so nesting is
/// stack: `[[[[[…` a hundred thousand deep is four bytes of typing.
#[test]
fn a_deeply_nested_message_is_refused_rather_than_recursed() {
    let s = app("adversarial-lsp-nesting");
    for body in [
        format!("{}1{}", "[".repeat(200_000), "]".repeat(200_000)),
        format!("{}1{}", "{\"a\":".repeat(200_000), "}".repeat(200_000)),
        "[".repeat(200_000),
    ] {
        let message = format!("Content-Length: {}\r\n\r\n{body}", body.len());
        let run = s.run_with_stdin(&["lsp"], message.as_bytes());
        survived(&run, "a deeply nested message");
    }
}

/// Bytes that are not a message at all, in the shapes a broken client sends.
#[test]
fn a_malformed_message_does_not_stop_the_server_badly() {
    let s = app("adversarial-lsp-garbage");
    for bytes in [
        b"not a header at all\r\n\r\n{}".to_vec(),
        b"Content-Length: 2\r\n\r\n\xff\xfe".to_vec(),
        b"Content-Length: 5\r\n\r\n{".to_vec(),
        b"\r\n\r\n".to_vec(),
        Vec::new(),
    ] {
        let run = s.run_with_stdin(&["lsp"], &bytes);
        survived(&run, "malformed protocol bytes");
    }
}

/// What a user sees when the toolchain breaks its own invariant: the report and
/// `EX_SOFTWARE`, not a panic.
#[test]
fn an_internal_error_reports_a_toolchain_bug_and_exits_70() {
    let s = app("adversarial-internal-error");
    let run = s.run_with_env(&["build"], &[("BURI_INTERNAL_ERROR_TEST", "1")]);
    assert_eq!(run.code, 70, "{}", indent(&run.all()));
    assert_eq!(
        run.stderr,
        "internal compiler error: BURI_INTERNAL_ERROR_TEST asked for an internal error\n  \
         = this is a bug in the Buri toolchain, not in the code it was given\n  \
         = fix: please report it, with the input that produced it, at\n         \
         https://github.com/buri-lang/buri/issues\n"
    );
}

/// A panic that is not a failed write to stdout keeps Rust's own report and
/// ends `buri` the way a panicking Rust process of its build ends: status 101
/// where it unwinds, and `SIGABRT` where it was built with `panic = "abort"`,
/// as the release build is.
#[test]
fn a_panic_reports_itself_and_ends_as_its_build_does() {
    let s = app("adversarial-panic");
    let run = s.run_with_env(&["build"], &[("BURI_PANIC_TEST", "1")]);
    let aborts = run
        .stderr
        .contains("BURI_PANIC_TEST asked for a panic in build (panic = abort)");
    let unwinds = run
        .stderr
        .contains("BURI_PANIC_TEST asked for a panic in build (panic = unwind)");
    assert!(aborts || unwinds, "{}", indent(&run.all()));
    let ending = if aborts { (-1, Some(6)) } else { (101, None) };
    assert_eq!((run.code, run.signal), ending, "{}", indent(&run.all()));
    assert!(
        !run.stderr.contains("cannot write to stdout"),
        "{}",
        indent(&run.all())
    );
}
