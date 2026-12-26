//! The JavaScript backend's corners: repositories whose programs reach the
//! parts of the generator and the minifier no other suite reaches through
//! `buri`.
//!
//! A test bundle skips the minifier, so each case runs its programs with
//! `buri run`, once in debug and once with `--release`, which also mangles.
//! See `harness/case.rs` for the format.
//!
//! ```text
//! BURI_BLESS=1 cargo test -p buri --test build javascript::   # record the goldens
//! ```
use crate::harness::hang::Capped;
use crate::harness::*;

#[test]
fn the_javascript_backend() {
    run_corpus(
        &tests_dir().join("repositories/javascript"),
        "javascript",
        1,
    );
}

/// What the driver prints: one `status body` line per call to the entry.
const DRIVE: &str = r#"
import handle from "./.buri/out/platform/batch/cmd/batch/handle.mjs";
const r = (path) => new Request(`https://batch.example${path}`);
for (const [batch, extra, sizes] of [
  [[r("/a"), r("/b")], r("/c"), [1n, 2n, 3n]],
  [[], undefined, []],
  [[r("/only")], null, [40n]],
]) {
  const response = await handle(batch, extra, sizes);
  console.log(`${response.status} ${await response.text()}`);
}
"#;

/// `repositories/javascript/crossing_arguments`: the entry reads each request
/// in a list and an optional one, whether that is absent as `undefined` or as
/// `null`, takes numbers that are bigints on the caller's side, and reaches
/// the file system from inside the artifact.
#[test]
fn an_entry_reads_its_arguments_across_the_boundary() {
    let scratch = Scratch::copy_of(
        "js-crossing",
        &tests_dir().join("repositories/javascript/crossing_arguments/repo"),
    );
    scratch.run(&["build", "//cmd/batch"]).ok();
    scratch.write("drive.mjs", DRIVE);
    let out = std::process::Command::new(js_runtime())
        .arg(scratch.path("drive.mjs"))
        .current_dir(&scratch.root)
        .capped_output()
        .unwrap();
    assert!(
        out.status.success(),
        "the entry failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "200 /a,/b /c 6 true\n200  none 0 true\n200 /only none 40 true\n"
    );
}

/// A module in `.buri/out` that doesn't parse fails the test that left it,
/// though the test never runs it. Files outside `.buri/out` are the test's own.
#[test]
#[should_panic(expected = "does not parse")]
fn emitted_javascript_that_does_not_parse_fails_the_test() {
    let scratch = Scratch::repo("unparsed-module");
    scratch.write("platform/broken.mjs", "function f() { await 1 }\n");
    scratch.write(
        ".buri/out/node/cmd/app/app.mjs",
        "function f() { await 1 }\n",
    );
}

#[test]
fn javascript_outside_the_output_is_not_checked() {
    let scratch = Scratch::repo("unparsed-source");
    scratch.write("platform/broken.mjs", "function f() { await 1 }\n");
    scratch.write(
        ".buri/out/node/cmd/app/app.mjs",
        "export const x = await 1;\n",
    );
}

/// A sum of 2,000 terms is 2,000 nested overflow checks, deeper than V8's
/// parser goes. The module still loads under node and adds them up.
#[test]
fn a_sum_of_two_thousand_terms_runs() {
    let scratch = Scratch::repo("long-sum");
    scratch.binary_package(
        "cmd/sum",
        &format!(
            "from \"platform/effect\" import {{ Allocator, Stdout }};\n\
             from \"node\" import {{ NodeHost }};\n\
             from \"core/io\" import * as io;\n\n\
             fn sum(k: Int): Int {{\n    {}\n}}\n\n\
             export fn main(host: NodeHost): Result<(), Str> {{\n    \
             let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};\n    \
             let k = \"u\".repeat(ctx, 2).length();\n    \
             let _ = io.println(ctx, \"${{sum(k)}}\").ignore();\n    \
             .Ok(())\n}}\n",
            vec!["k"; 2000].join(" + ")
        ),
    );
    for args in [
        &["build", "//cmd/sum"][..],
        &["build", "--release", "//cmd/sum"],
    ] {
        scratch.run(args).ok();
        let out = std::process::Command::new("node")
            .arg(scratch.artifact("cmd/sum"))
            .capped_output()
            .expect("node runs");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "4000\n",
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// Release builds merge alpha-equivalent functions and isomorphic mutually
/// recursive function pairs (regardless of declaration order), hoist repeated
/// `undefined` literals, handle cyclic type descriptors, and preserve exact
/// semantics.
#[test]
fn release_minification_merges_isomorphic_pairs_and_compresses() {
    let scratch = Scratch::repo("release-minify-pairs");
    scratch.binary_package(
        "cmd/pairs",
        r#"from "platform/effect" import { Allocator, Stdout };
from "node" import { NodeHost };
from "core/io" import * as io;

enum Tree {
    Leaf,
    Node([Tree]),
}
derive Equal, Show for Tree;

fn pingA(n: Float): Float {
    if (n <= 0.0) { 0.0 } else { 1.0 + pongA(n - 1.0) }
}
fn pongA(n: Float): Float {
    if (n <= 0.0) { 0.0 } else { 2.0 + pingA(n - 1.0) }
}

fn pongB(k: Float): Float {
    if (k <= 0.0) { 0.0 } else { 2.0 + pingB(k - 1.0) }
}
fn pingB(k: Float): Float {
    if (k <= 0.0) { 0.0 } else { 1.0 + pongB(k - 1.0) }
}

fn pingC(m: Float): Float {
    if (m <= 0.0) { 0.0 } else { 1.0 + pongC(m - 1.0) }
}
fn pongC(m: Float): Float {
    if (m <= 0.0) { 0.0 } else { 2.0 + pingC(m - 1.0) }
}

fn alpha1(x: Float): Float {
    if (x <= 0.0) {
        0.0
    } else {
        let a = x - 1.0;
        a + alpha1(a)
    }
}
fn alpha2(y: Float): Float {
    if (y <= 0.0) {
        0.0
    } else {
        let b = y - 1.0;
        b + alpha2(b)
    }
}

fn pick(v: Int): Option<Int> {
    match (v) {
        0 => .None,
        1 => .None,
        2 => .None,
        3 => .None,
        _ => .Some(v),
    }
}

export fn main(host: NodeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
    let n = 4.0;
    let e1 = pingA(n);
    let e2 = pongB(n);
    let e3 = pingC(n);
    let s = alpha1(n) + alpha2(n);
    let p = match (pick(0)) {
        .None => 0,
        .Some(v) => v,
    };
    let t: Tree = .Node([.Leaf]);
    let eq = t == .Node([.Leaf]);
    let _ = io.println(ctx, "${e1} ${e2} ${e3} ${s} ${p} ${eq} ${t}").ignore();
    .Ok(())
}
"#,
    );
    scratch.run(&["build", "--release", "//cmd/pairs"]).ok();
    let out = std::process::Command::new(js_runtime())
        .arg(scratch.artifact("cmd/pairs"))
        .capped_output()
        .expect("js runtime runs");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "6.0 6.0 6.0 12.0 0 true .Node([.Leaf])\n",
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A program with enough distinct top-level functions that the short-name
/// counter passes reserved two-letter JS keywords (`if`, `of`) still parses
/// and runs cleanly under `--release`.
#[test]
fn mangling_skips_reserved_words_for_many_globals() {
    let scratch = Scratch::repo("mangle-reserved");
    let mut defs = String::new();
    let mut calls = Vec::new();
    for k in 0..350 {
        defs.push_str(&format!(
            "fn f{k}(x: Float): Float {{ if (x <= 0.0) {{ {k}.0 }} else {{ f{k}(x - 1.0) + 1.0 }} }}\n"
        ));
        calls.push(format!("f{k}(1.0)"));
    }
    scratch.binary_package(
        "cmd/many",
        &format!(
            "from \"platform/effect\" import {{ Allocator, Stdout }};\n\
             from \"node\" import {{ NodeHost }};\n\
             from \"core/io\" import * as io;\n\n\
             {defs}\n\
             export fn main(host: NodeHost): Result<(), Str> {{\n    \
             let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};\n    \
             let total = {};\n    \
             let _ = io.println(ctx, \"${{total}}\").ignore();\n    \
             .Ok(())\n}}\n",
            calls.join(" + ")
        ),
    );
    scratch.run(&["build", "--release", "//cmd/many"]).ok();
    let out = std::process::Command::new(js_runtime())
        .arg(scratch.artifact("cmd/many"))
        .capped_output()
        .expect("js runtime runs");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "61425.0\n",
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
