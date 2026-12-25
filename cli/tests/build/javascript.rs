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
/// `undefined` literals, and preserve exact semantics.
#[test]
fn release_minification_merges_isomorphic_pairs_and_compresses() {
    let scratch = Scratch::repo("release-minify-pairs");
    scratch.binary_package(
        "cmd/pairs",
        r#"from "platform/effect" import { Allocator, Stdout };
from "node" import { NodeHost };
from "core/io" import * as io;

fn evenA(n: Int): Bool {
    if (n == 0) { true } else { oddA(n - 1) }
}
fn oddA(n: Int): Bool {
    if (n == 0) { false } else { evenA(n - 1) }
}

fn oddB(k: Int): Bool {
    if (k == 0) { false } else { evenB(k - 1) }
}
fn evenB(k: Int): Bool {
    if (k == 0) { true } else { oddB(k - 1) }
}

fn alpha1(x: Int): Int {
    let a = x + 1;
    a * 2
}
fn alpha2(y: Int): Int {
    let b = y + 1;
    b * 2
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
    let n = "abcd".length();
    let e1 = evenA(n);
    let e2 = evenB(n);
    let s = alpha1(n) + alpha2(n);
    let p = match (pick(0)) {
        .None => 0,
        .Some(v) => v,
    };
    let _ = io.println(ctx, "${e1} ${e2} ${s} ${p}").ignore();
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
        "true true 20 0\n",
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
