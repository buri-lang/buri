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
