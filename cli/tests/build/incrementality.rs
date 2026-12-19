//! What the cache may and may not do.
//!
//! These are the tests that interleave edits with rebuilds, so they are Rust
//! rather than manifests: a repository case runs commands against one tree,
//! and the claims here are about what changes *between* two states of it.
//!
//! The incrementality table under "What incrementality looks like" in
//! `buri docs build/hermeticity` is written in terms of *which actions run*,
//! which nothing could observe from outside the toolchain until `--explain`. These read that transcript. Keys are
//! compared between two states of one tree and never recorded, because a key
//! includes the toolchain version and would move on every release.
use crate::harness::hang::Capped;
use crate::harness::*;

use std::collections::BTreeMap;

/// The `--explain` transcript as a map from `"<action> <label>"` to its key,
/// so a test can ask what changed rather than diffing whole output.
///
/// ```text
/// keyed  compile //lib/money js 2d04ba5dd12a
/// run    link //cmd/web js da7d2503ec1c
/// ```
fn keys(run: &Run) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in run.stdout.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        // status, action, label, platform, key
        if f.len() == 5 && matches!(f[0], "run" | "cached" | "keyed") {
            out.insert(format!("{} {}", f[1], f[2]), f[4].to_string());
        }
    }
    assert!(
        !out.is_empty(),
        "no --explain lines in:\n{}",
        indent(&run.all())
    );
    out
}

/// What `--explain` said about one action, as `run` / `cached` / `keyed`.
fn status(run: &Run, action_and_label: &str) -> String {
    for line in run.stdout.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() == 5 && format!("{} {}", f[1], f[2]) == action_and_label {
            return f[0].to_string();
        }
    }
    panic!("no `{action_and_label}` line in:\n{}", indent(&run.all()));
}

/// A program printing `answer=<n>`, so a stale artifact is caught by what it
/// computes rather than by whether some file was rewritten.
fn program(answer: i32) -> String {
    format!(
        r#"
from "platform/effect" import {{ Allocator, Stdout }};
from "node" import {{ NodeHost }};
from "core/io" import * as io;

fn answer(): Int {{ {answer} }}

export fn main(host: NodeHost): Result<(), Str> {{
  let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};
  let _ = io.println(ctx, "answer=${{answer()}}").ignore();
  .Ok(())
}}
"#
    )
}

/// The same program, for a native output.
fn native_program(answer: i32) -> String {
    program(answer)
        .replace(
            "from \"node\" import { NodeHost };",
            "from \"native\" import { NativeHost };",
        )
        .replace("host: NodeHost", "host: NativeHost")
}

/// A content-keyed cache must not be able to hold a wrong answer. This builds,
/// edits a source, rebuilds, and checks the program's *behaviour* changed —
/// not merely that some file was rewritten.
#[test]
fn the_cache_cannot_serve_a_stale_answer() {
    let scratch = Scratch::repo("cache-check");
    scratch.binary_package("cmd/c", &program(1));

    scratch.run(&["build", "//cmd/c"]).ok();
    assert_eq!(scratch.exec_js("cmd/c").stdout, "answer=1\n");

    // A second build with no edit must be served from the cache.
    scratch.run(&["build", "//cmd/c"]).says("cached");
    assert_eq!(scratch.exec_js("cmd/c").stdout, "answer=1\n");

    // An edit must invalidate it.
    scratch.write("cmd/c/main.buri", &program(2));
    scratch.run(&["build", "//cmd/c"]).silent_about("cached");
    assert_eq!(
        scratch.exec_js("cmd/c").stdout,
        "answer=2\n",
        "the cache served a stale artifact"
    );

    // And going back must hit the entry the first build left.
    scratch.write("cmd/c/main.buri", &program(1));
    scratch.run(&["build", "//cmd/c"]).says("cached");
    assert_eq!(scratch.exec_js("cmd/c").stdout, "answer=1\n");
    eprintln!("cache: invalidates on edit, hits on revert, never stale");
}

/// An import of a file no rule lists is refused with `unused-source` on every
/// run, edited or not, and once the rule lists it the build answers from its
/// current bytes.
#[test]
fn an_import_no_rule_lists_is_refused_every_run() {
    let scratch = Scratch::repo("cache-unlisted");
    let main = program(0).replace("fn answer(): Int { 0 }", "").replace(
        "from \"core/io\"",
        "from \"//cmd/c/helper.buri\" import { answer };\nfrom \"core/io\"",
    );
    scratch.binary_package("cmd/c", &main);
    scratch.write("cmd/c/helper.buri", "export fn answer(): Int { 1 }\n");

    for n in [1, 1, 2] {
        scratch.write(
            "cmd/c/helper.buri",
            &format!("export fn answer(): Int {{ {n} }}\n"),
        );
        scratch
            .run(&["build", "//cmd/c"])
            .exits(1)
            .says("[unused-source]")
            .silent_about("cached");
    }

    let build = std::fs::read_to_string(scratch.path("cmd/c/BUILD.buri")).unwrap();
    scratch.write(
        "cmd/c/BUILD.buri",
        &build.replacen("binary {", "binary {\n  sources: [\"helper.buri\"]", 1),
    );
    scratch.run(&["build", "//cmd/c"]).ok();
    assert_eq!(
        scratch.exec_js("cmd/c").stdout,
        "answer=2\n",
        "the cache served a stale artifact"
    );
}

/// The same, for a native output, whose record is read before the front end.
#[test]
fn a_native_import_no_rule_lists_is_refused_every_run() {
    let host = if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    };
    let scratch = Scratch::repo("cache-unlisted-native");
    scratch.write(
        "cmd/c/BUILD.buri",
        &format!(
            "binary {{\n  outputs: [{{ platform: \"native\", variant: \"{host}-{arch}\" }}]\n}}\n"
        ),
    );
    let main = native_program(0)
        .replace("fn answer(): Int { 0 }", "")
        .replace(
            "from \"core/io\"",
            "from \"//cmd/c/helper.buri\" import { answer };\nfrom \"core/io\"",
        );
    scratch.write("cmd/c/main.buri", &main);
    scratch.write("cmd/c/helper.buri", "export fn answer(): Int { 1 }\n");
    let exe = scratch
        .root
        .join(format!(".buri/out/native/{host}-{arch}/cmd/c/c"));
    let answer = || {
        let out = std::process::Command::new(&exe)
            .capped_output()
            .expect("the artifact runs");
        String::from_utf8_lossy(&out.stdout).to_string()
    };

    for n in [1, 1, 2] {
        scratch.write(
            "cmd/c/helper.buri",
            &format!("export fn answer(): Int {{ {n} }}\n"),
        );
        scratch
            .run(&["build", "//cmd/c"])
            .exits(1)
            .says("[unused-source]")
            .silent_about("cached");
    }

    scratch.write(
        "cmd/c/BUILD.buri",
        &format!(
            "binary {{\n  sources: [\"helper.buri\"]\n  outputs: [{{ platform: \"native\", variant: \"{host}-{arch}\" }}]\n}}\n"
        ),
    );
    scratch.run(&["build", "//cmd/c"]).ok();
    assert_eq!(answer(), "answer=2\n", "the cache served a stale artifact");
}

/// A suite reaching a module no rule lists is refused with `unused-source` on
/// every run, whatever the module says: no verdict is recorded for it to serve
/// stale.
#[test]
fn a_suite_reaching_a_module_no_rule_lists_is_refused_every_run() {
    let scratch = Scratch::repo("suite-unlisted");
    scratch.write(
        "lib/a/BUILD.buri",
        "library {\n  test { sources: [\"test/a.buri\"] }\n}\n",
    );
    scratch.write(
        "lib/a/lib.buri",
        "from \"//lib/a/helper.buri\" import { one };\nexport fn get(): Int { one() }\n",
    );
    scratch.write(
        "lib/a/test/a.buri",
        "from \"//lib/a\" import { get };\nfrom \"core/testing/assert\" import * as assert;\n\n\
         test \"get\" {\n  assert.equal(get(), 1);\n}\n",
    );
    let helper = |n: i32| {
        scratch.write(
            "lib/a/helper.buri",
            &format!("export fn one(): Int {{ {n} }}\n"),
        )
    };
    for n in [2, 1, 1, 2] {
        helper(n);
        scratch
            .run(&["test", "//lib/a"])
            .exits(1)
            .says("[unused-source]")
            .silent_about("cached");
    }
}

/// A suite that imports a library it doesn't declare is refused with
/// `missing-dependency` on every run, whatever that library says: no verdict
/// is recorded for it to serve stale.
#[test]
fn a_suite_reaching_a_library_it_does_not_declare_is_refused_every_run() {
    let scratch = Scratch::repo("suite-undeclared");
    scratch.write(
        "lib/b/BUILD.buri",
        "library {\n  visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write(
        "lib/a/BUILD.buri",
        "library {\n  test { sources: [\"test/a.buri\"] }\n}\n",
    );
    scratch.write("lib/a/lib.buri", "export fn unused(): Int { 0 }\n");
    scratch.write(
        "lib/a/test/a.buri",
        "from \"//lib/b\" import { one };\nfrom \"core/testing/assert\" import * as assert;\n\n\
         test \"one\" {\n  assert.equal(one(), 1);\n}\n",
    );
    let library = |n: i32| {
        scratch.write(
            "lib/b/lib.buri",
            &format!("export fn one(): Int {{ {n} }}\n"),
        )
    };
    for n in [2, 1, 1, 2] {
        library(n);
        scratch
            .run(&["test", "//lib/a"])
            .exits(1)
            .says("lib/a/test/a.buri imports //lib/b, which is not in dependencies [missing-dependency]")
            .silent_about("cached");
    }
}

/// A tool's program is keyed on its rule's sources, and a module in its
/// package that no rule lists is part of the program too.
#[test]
fn a_tool_reaching_a_module_no_rule_lists_is_built_again() {
    let scratch = generated_repository("tool-unlisted");
    scratch.edit(
        "tools/gen/tool.buri",
        "from \"//lib/factor\" import { factor };",
        "from \"//lib/factor\" import { factor };\nfrom \"//tools/gen/extra.buri\" import { extra };",
    );
    scratch.edit("tools/gen/tool.buri", "* factor()", "* factor() + extra()");
    scratch.write("tools/gen/extra.buri", "export fn extra(): Int { 0 }\n");
    scratch.run(&["run", "//cmd/app"]).ok().says("width=6");
    scratch.write("tools/gen/extra.buri", "export fn extra(): Int { 1 }\n");
    scratch.run(&["run", "//cmd/app"]).ok().says("width=7");
    scratch.run(&["run", "//cmd/app"]).ok().says("width=7");
}

/// `buri build` of a library checks it, and a check that passed may be
/// remembered. An edit to its entry point, to another of its sources, or to a
/// dependency's must still be checked.
#[test]
fn a_remembered_library_check_cannot_hide_an_error() {
    let scratch = Scratch::repo("library-check");
    let public = "  visibility: [\"//visibility:public\"]\n";
    scratch.write("lib/a/BUILD.buri", &format!("library {{\n{public}}}\n"));
    scratch.write("lib/a/lib.buri", "export fn f(x: Int): Int { x }\n");
    scratch.write(
        "lib/b/BUILD.buri",
        &format!(
            "library {{\n  sources: [\"hidden.buri\"]\n  dependencies: [\"//lib/a\"]\n{public}}}\n"
        ),
    );
    scratch.write(
        "lib/b/lib.buri",
        "from \"//lib/a\" import { f };\nfrom \"//lib/b/hidden.buri\" import { h };\nexport fn g(): Int { f(1) + h() }\n",
    );
    scratch.write("lib/b/hidden.buri", "export fn h(): Int { 2 }\n");
    scratch.run(&["build", "//lib/b"]).ok();
    scratch.run(&["build", "//lib/b"]).ok();

    // The dependency's signature moves under the call.
    scratch.write("lib/a/lib.buri", "export fn f(x: Str): Int { 0 }\n");
    scratch.run(&["build", "//lib/b"]).exits(1);
    scratch.write("lib/a/lib.buri", "export fn f(x: Int): Int { x }\n");
    scratch.run(&["build", "//lib/b"]).ok();

    // Another of its sources stops type-checking.
    scratch.write("lib/b/hidden.buri", "export fn h(): Int { \"two\" }\n");
    scratch.run(&["build", "//lib/b"]).exits(1);
    scratch.run(&["build", "//lib/b"]).exits(1);
    scratch.write("lib/b/hidden.buri", "export fn h(): Int { 2 }\n");
    scratch.run(&["build", "//lib/b"]).ok();

    // And its own source.
    scratch.write("lib/b/lib.buri", "export fn g(): Int { \"one\" }\n");
    scratch.run(&["build", "//lib/b"]).exits(1);
}

/// A rebuilt `buri` — a new binary at the same version — must not be served the
/// previous build's artifacts. The key folds the running executable's hash, and
/// a `.buri/cache/.toolchain` marker records it, so a build whose marker names a
/// different toolchain wipes the cache and redoes the work instead of trusting
/// an entry another binary wrote. The stale marker stands in for that rebuild.
#[test]
fn a_rebuilt_toolchain_does_not_serve_the_previous_build() {
    let scratch = Scratch::repo("toolchain-change");
    scratch.binary_package("cmd/c", &program(1));

    scratch.run(&["build", "//cmd/c"]).ok();
    assert_eq!(scratch.exec_js("cmd/c").stdout, "answer=1\n");
    scratch.run(&["build", "//cmd/c"]).says("cached");

    // A different binary last wrote here. The next build must find its entries
    // gone and redo them rather than serve what the previous toolchain left.
    scratch.write(".buri/cache/.toolchain", "a-different-toolchain");
    scratch.run(&["build", "//cmd/c"]).silent_about("cached");
    assert_eq!(scratch.exec_js("cmd/c").stdout, "answer=1\n");

    // And now the cache belongs to this toolchain again, so an unedited rebuild
    // is served from it.
    scratch.run(&["build", "//cmd/c"]).says("cached");
    eprintln!("toolchain change: wipes the cache, then caches again");
}

/// A build that waited for another process to claim the cache doesn't empty it
/// again.
///
/// Two `buri` processes opening one cache for the first time both find it isn't
/// this toolchain's. One takes `.buri/cache/.lock` and marks the cache as this
/// toolchain's. The other waits for the lock, finds the mark, and keeps what
/// the first one built (#248). Here the test plays the first process.
#[test]
fn a_build_that_waited_for_the_cache_lock_keeps_the_cache() {
    let scratch = Scratch::repo("toolchain-lock-wait");
    scratch.binary_package("cmd/c", &program(1));
    let version = scratch.run(&["version", "--verbose"]);
    let identity = version
        .stdout
        .lines()
        .find_map(|l| l.strip_prefix("this executable: "))
        .unwrap_or_else(|| {
            panic!(
                "`buri version --verbose` names no executable:\n{}",
                version.all()
            )
        })
        .to_string();

    scratch.write(".buri/cache/.lock", "");
    scratch.write(".buri/cache/kept", "an entry the first process built");
    std::thread::scope(|scope| {
        let build = scope.spawn(|| scratch.run(&["build", "//cmd/c"]));
        // Long enough for the build to be waiting, well short of its 10 s patience.
        std::thread::sleep(std::time::Duration::from_secs(3));
        scratch.write(".buri/cache/.toolchain", &identity);
        std::fs::remove_file(scratch.path(".buri/cache/.lock")).unwrap();
        build.join().unwrap().ok();
    });
    assert!(
        scratch.path(".buri/cache/kept").exists(),
        "a build that waited for the cache lock emptied the cache again"
    );
}

/// Keys are over content, not timestamps. Rewriting a file with the bytes it
/// already held is what checking a branch out and back looks like to the
/// filesystem, and it must rebuild nothing.
#[test]
fn rewriting_a_file_with_its_own_bytes_rebuilds_nothing() {
    let scratch = Scratch::repo("cache-touch");
    scratch.binary_package("cmd/c", &program(7));
    scratch.run(&["build", "//cmd/c"]).ok();

    let source = scratch.read("cmd/c/main.buri");
    scratch.write("cmd/c/main.buri", &source);
    scratch.run(&["build", "//cmd/c"]).says("cached");

    // And `--force` is the way past it, so the cache is an optimisation rather
    // than something a user cannot get out from under.
    scratch
        .run(&["build", "//cmd/c", "--force"])
        .ok()
        .silent_about("cached");
    eprintln!("cache: keyed on content, and --force overrides it");
}

// ---------------------------------------------------------------------------
// Which actions an edit reaches
// ---------------------------------------------------------------------------

/// The rows of `buri docs build/hermeticity`'s incrementality table that this
/// toolchain can currently answer: an edit reaches the target it is in and the
/// binary above it, and nothing sideways.
///
/// The worked monorepo rather than a toy, because "the sibling did not change"
/// is only evidence when there is a sibling that could have.
#[test]
fn an_edit_reaches_its_own_target_and_the_link_above_it() {
    let example = Scratch::copy_of("explain-edit", &example_repo());
    let before = keys(example.run(&["build", "//cmd/web", "--explain"]).ok());

    // A body edit inside //lib/money, in a module //lib/ledger does not name.
    example.edit(
        "lib/money/cents.buri",
        "let whole = magnitude / 100;",
        "let whole = (magnitude) / 100;",
    );
    let after = keys(example.run(&["build", "//cmd/web", "--explain"]).ok());

    assert_ne!(
        before["compile //lib/money"], after["compile //lib/money"],
        "editing //lib/money did not change its own key"
    );
    assert_ne!(
        before["link //cmd/web"], after["link //cmd/web"],
        "editing a library did not change the artifact that links it"
    );
    // The two that must not move. //lib/ledger depends on //lib/money and
    // //cmd/web contains the edit's transitive dependent, and neither of their
    // *own* sources changed.
    assert_eq!(
        before["compile //lib/ledger"], after["compile //lib/ledger"],
        "editing //lib/money changed //lib/ledger's key, which its sources did not earn"
    );
    assert_eq!(
        before["compile //cmd/web"], after["compile //cmd/web"],
        "editing //lib/money changed //cmd/web's own key"
    );
}

/// Tags are policy, not input. Adding one changes what may be built, never
/// what is built, so nothing recompiles. `build/cache.rs::tags_are_not_in_the_key`
/// asserts this from the inside; this asserts it through the CLI.
#[test]
fn adding_a_tag_recompiles_nothing() {
    let example = Scratch::copy_of("explain-tag", &example_repo());
    let before = keys(example.run(&["build", "//cmd/web", "--explain"]).ok());

    example.edit(
        "lib/money/BUILD.buri",
        "  visibility: [\"//visibility:public\"]",
        "  tags: [\"stable\"]\n  visibility: [\"//visibility:public\"]",
    );
    let run = example.run(&["build", "//cmd/web", "--explain"]);
    run.ok();

    assert_eq!(before, keys(&run), "adding a tag moved a key");
    assert_eq!(
        status(&run, "link //cmd/web"),
        "cached",
        "adding a tag caused a relink:\n{}",
        indent(&run.all())
    );
}

// The toolchain is part of every key, because an artifact built by a different
// compiler is a different artifact (`buri docs build/hermeticity`) — and there
// is no test for it here any more. There used to be: `REPO.buri` pinned a toolchain by
// `sha256`, the pin went into the key, and moving it between *unpinned* and
// *pinned to this executable* was a change of toolchain identity a live
// repository could be walked through. The pin was removed, so a repository has
// nothing left to say about which compiler builds it, and the key's toolchain
// identity is `arguments::VERSION` — a constant compiled into the binary under
// test, which cannot be moved without a second binary to move it to.
//
// What survives is `cache::tests::the_toolchain_version_is_in_every_key`, which
// rebuilds the key field by field and fails if the version stops entering it.
// That is the honest boundary: the property is about the key's composition, and
// a test that drives one binary can only ever observe one version of it.

/// A test suite's sources reach the suite and nothing else. This is the row
/// the design is proudest of: editing a test may not cost a rebuild of the
/// thing under test (`buri docs build/hermeticity`).
#[test]
fn editing_a_test_source_reaches_only_its_suite() {
    let example = Scratch::copy_of("explain-test-edit", &example_repo());
    let before = keys(example.run(&["build", "//cmd/web", "--explain"]).ok());
    let suite_before = keys(example.run(&["test", "//lib/money", "--explain"]).ok());

    example.edit("lib/money/test/cents.buri", "test \"", "test \"x ");
    let run = example.run(&["build", "//cmd/web", "--explain"]);
    run.ok();

    assert_eq!(
        before,
        keys(&run),
        "editing a test source changed a production key"
    );
    // The positive half: the suite's own key did move, so the test above is
    // about where the edit stopped rather than about an edit that did nothing.
    let suite_after = keys(example.run(&["test", "//lib/money", "--explain"]).ok());
    assert_ne!(
        suite_before["test //lib/money"], suite_after["test //lib/money"],
        "editing a test source did not change its own suite's key"
    );
    assert_eq!(
        status(&run, "link //cmd/web"),
        "cached",
        "editing a test source forced a relink:\n{}",
        indent(&run.all())
    );
}

/// `--force` is the way past the cache, so it is an optimisation rather than
/// something a user cannot get out from under.
#[test]
fn force_turns_every_hit_into_a_run() {
    let example = Scratch::copy_of("explain-force", &example_repo());
    example.run(&["build", "//cmd/web", "--explain"]).ok();

    let cached = example.run(&["build", "//cmd/web", "--explain"]);
    assert_eq!(status(&cached, "link //cmd/web"), "cached");

    let forced = example.run(&["build", "//cmd/web", "--explain", "--force"]);
    forced.ok();
    assert_eq!(
        status(&forced, "link //cmd/web"),
        "run",
        "--force was served from the cache:\n{}",
        indent(&forced.all())
    );
}

/// A test suite is an ordinary action, so the whole of the table applies to it:
/// unchanged inputs are served from the cache, `--force` goes around it, and an
/// edit to any input the suite has invalidates it (TESTING.md:392-395).
///
/// Read off `--explain` rather than off the summary line, because the summary
/// says how many *tests* were cached and this is a claim about the *action* —
/// a suite that quietly stopped running would satisfy the summary and not this.
#[test]
fn a_test_suite_is_cached_and_force_re_runs_it() {
    let example = Scratch::copy_of("explain-test-cache", &example_repo());

    let first = example.run(&["test", "//lib/money", "--explain"]);
    first.ok();
    assert_eq!(status(&first, "test //lib/money"), "run");

    let again = example.run(&["test", "//lib/money", "--explain"]);
    again.ok();
    assert_eq!(
        status(&again, "test //lib/money"),
        "cached",
        "an unchanged suite re-ran:\n{}",
        indent(&again.all())
    );
    // The count in the summary is the same fact in the words a person reads.
    assert!(
        again.stdout.contains("cached)"),
        "a cached suite did not say so in its summary:\n{}",
        indent(&again.all())
    );

    let forced = example.run(&["test", "//lib/money", "--explain", "--force"]);
    forced.ok();
    assert_eq!(
        status(&forced, "test //lib/money"),
        "run",
        "--force was served from the cache:\n{}",
        indent(&forced.all())
    );

    // Still cached afterwards: `--force` goes around the entry rather than
    // through it.
    let after = example.run(&["test", "//lib/money", "--explain"]);
    after.ok();
    assert_eq!(status(&after, "test //lib/money"), "cached");

    // A whitespace edit changes nothing the compiler sees, so the verdict stands.
    example.edit("lib/money/cents.buri", "fn fromCents", "fn  fromCents");
    let spaced = example.run(&["test", "//lib/money", "--explain"]);
    spaced.ok();
    assert_eq!(
        status(&spaced, "test //lib/money"),
        "cached",
        "a whitespace edit re-ran the suite:\n{}",
        indent(&spaced.all())
    );

    // And the negative twin, from each of the two directions a suite's key can
    // move: the code under test, and the suite's own source.
    example.edit(
        "lib/money/cents.buri",
        "let whole = magnitude / 100;",
        "let whole = (magnitude) / 100;",
    );
    let edited = example.run(&["test", "//lib/money", "--explain"]);
    edited.ok();
    assert_eq!(
        status(&edited, "test //lib/money"),
        "run",
        "editing the library under test did not uncache its suite:\n{}",
        indent(&edited.all())
    );

    example.run(&["test", "//lib/money", "--explain"]).ok();
    example.edit("lib/money/test/cents.buri", "test \"", "test \"x ");
    let retested = example.run(&["test", "//lib/money", "--explain"]);
    retested.ok();
    assert_eq!(
        status(&retested, "test //lib/money"),
        "run",
        "editing a test source did not uncache its own suite:\n{}",
        indent(&retested.all())
    );
}

/// The third direction a suite's key can move: a library the *test* code
/// depends on.
///
/// `test { dependencies }` is deliberately not part of the production closure —
/// a test dependency is not a dependency of the thing being shipped, so it must
/// not drag its tags into the tag closure — and
/// `test_key` walked the production closure. So the helper's sources were
/// compiled into the suite and hashed into nothing, and editing one served the
/// previous verdict for a suite whose code had changed. That is the worst
/// failure a cache has: not slow, wrong.
///
/// The assertion is on behaviour rather than on the transcript. A helper that
/// starts answering something else must turn a passing suite red, because a
/// `run` line with a stale verdict behind it would satisfy a test that only
/// read `--explain`.
#[test]
fn editing_a_test_only_dependency_re_runs_the_suite() {
    let scratch = Scratch::repo("test-dep-key");
    scratch.write(
        "lib/helper/BUILD.buri",
        "library {\n    sources: [\"h.buri\"]\n    visibility: [\"//...\"]\n}\n",
    );
    scratch.write(
        "lib/helper/lib.buri",
        "from \"//lib/helper/h.buri\" export { double };\n",
    );
    scratch.write(
        "lib/helper/h.buri",
        "export fn double(n: I64): I64 { n * 2 }\n",
    );
    scratch.write(
        "lib/subject/BUILD.buri",
        "library {\n    sources: [\"x.buri\"]\n\n    test {\n        sources: \
         [\"test/x.buri\"]\n        dependencies: [\"//lib/helper\"]\n    }\n}\n",
    );
    scratch.write(
        "lib/subject/lib.buri",
        "from \"//lib/subject/x.buri\" export { triple };\n",
    );
    scratch.write(
        "lib/subject/x.buri",
        "export fn triple(n: I64): I64 { n * 3 }\n",
    );
    scratch.write(
        "lib/subject/test/x.buri",
        "from \"//lib/subject\" import { triple };\nfrom \"//lib/helper\" import { double };\n\
         from \"core/testing/assert\" import * as assert;\n\ntest \"triple against double\" {\n  \
         assert.equal(triple(2), double(3));\n}\n",
    );

    let first = scratch.run(&["test", "//lib/subject", "--explain"]);
    first.ok();
    assert_eq!(status(&first, "test //lib/subject"), "run");
    assert_eq!(
        status(
            &scratch.run(&["test", "//lib/subject", "--explain"]),
            "test //lib/subject"
        ),
        "cached"
    );

    // `double` now answers something else, so `triple(2) == double(3)` is
    // false. A suite served from the cache would still say it passed.
    scratch.write(
        "lib/helper/h.buri",
        "export fn double(n: I64): I64 { n * 5 }\n",
    );
    let edited = scratch.run(&["test", "//lib/subject", "--explain"]);
    assert_eq!(
        status(&edited, "test //lib/subject"),
        "run",
        "editing a test-only dependency did not uncache the suite:\n{}",
        indent(&edited.all())
    );
    edited.exits(1);
    assert_eq!(
        edited.tests_passed(),
        0,
        "the cache served a verdict for code that had changed:\n{}",
        indent(&edited.all())
    );

    // That the watch set holds the same file is `build/watch.rs`'s to assert, beside
    // the rest of the declared set: `watch::inputs` mirrors this key, and the
    // two enumerations are checked where the enumeration is.
}

/// Two suites over one shared library both run again when it changes, and
/// both stay cached when only one of them is edited.
///
/// A run works out each library's share of a key once and gives it to every
/// suite that reaches the library, so an edit to it has to reach all of them,
/// and an edit to one suite's own library only that one.
#[test]
fn editing_a_shared_library_re_runs_every_suite_that_reaches_it() {
    let scratch = Scratch::repo("shared-dep-key");
    scratch.write(
        "lib/base/BUILD.buri",
        "library {\n    sources: [\"b.buri\"]\n    visibility: [\"//...\"]\n}\n",
    );
    scratch.write(
        "lib/base/lib.buri",
        "from \"//lib/base/b.buri\" export { unit };\n",
    );
    scratch.write("lib/base/b.buri", "export fn unit(): I64 { 1 }\n");
    for (name, factor) in [("a", 2), ("b", 3)] {
        scratch.write(
            &format!("lib/{name}/BUILD.buri"),
            "library {\n    dependencies: [\"//lib/base\"]\n\n    test {\n        \
             sources: [\"test/t.buri\"]\n    }\n}\n",
        );
        scratch.write(
            &format!("lib/{name}/lib.buri"),
            &format!(
                "from \"//lib/base\" import {{ unit }};\n\n\
                 export fn scaled(): I64 {{ unit() * {factor} }}\n"
            ),
        );
        scratch.write(
            &format!("lib/{name}/test/t.buri"),
            &format!(
                "from \"//lib/{name}\" import {{ scaled }};\n\
                 from \"core/testing/assert\" import * as assert;\n\n\
                 test \"scaled\" {{\n  assert.equal(scaled(), {factor});\n}}\n"
            ),
        );
    }

    let first = scratch.run(&["test", "//...", "--explain"]);
    first.ok();
    assert_eq!(first.tests_passed(), 2, "{}", indent(&first.all()));

    // Only `//lib/a`'s own code moves, to the same answer.
    scratch.write(
        "lib/a/lib.buri",
        "from \"//lib/base\" import { unit };\n\nexport fn scaled(): I64 { unit() + unit() }\n",
    );
    let one = scratch.run(&["test", "//...", "--explain"]);
    one.ok();
    assert_eq!(
        status(&one, "test //lib/a"),
        "run",
        "{}",
        indent(&one.all())
    );
    assert_eq!(
        status(&one, "test //lib/b"),
        "cached",
        "editing //lib/a re-ran a suite with no path to it:\n{}",
        indent(&one.all())
    );

    // `unit` now answers 2, so neither suite's assertion holds. A suite served
    // from the cache would still say it passed.
    scratch.write("lib/base/b.buri", "export fn unit(): I64 { 2 }\n");
    let both = scratch.run(&["test", "//...", "--explain"]);
    both.exits(1);
    assert_eq!(
        status(&both, "test //lib/a"),
        "run",
        "{}",
        indent(&both.all())
    );
    assert_eq!(
        status(&both, "test //lib/b"),
        "run",
        "{}",
        indent(&both.all())
    );
    assert_eq!(
        both.tests_passed(),
        0,
        "the cache served a verdict for code that had changed:\n{}",
        indent(&both.all())
    );
}

/// A suite that says `tasks().anyOrder()` is cached, and its report is the same
/// report twice.
///
/// This is D-10's decision as a test. `anyOrder()` has to pick *an* order, and
/// where it picked a fresh one per run the whole scheme would come apart: the
/// entire test record is what `Cache::put` stores, so a suite that passed under
/// one order would be remembered as passing and never re-run under another —
/// the failure a cache has that is not slow but wrong. The seed is therefore
/// derived from the suite's own action key (`commands/test.rs`'s `seed_of`), and
/// both halves of that claim are here:
///
///   * the **passing** suite is served from the cache on the second run, so
///     nothing about naming an order made its verdict unrepeatable; and
///   * the **failing** suite prints the same report, line for line, on two runs
///     of an unchanged tree — the same order, and the same `seed(...)` to replay
///     it with. A clock or a generator in that position would make these two
///     transcripts differ.
///
/// Two suites because only a clean run is cached (`may_cache`), and both claims
/// are about the same mechanism: which order the runner handed the double.
#[test]
fn an_unchanged_program_schedules_the_same_way_twice_and_is_cached() {
    let scratch = Scratch::repo("task-order-seed");
    scratch.write(
        "lib/fan/BUILD.buri",
        "library {\n    sources: [\"fan.buri\"]\n    visibility: [\"//...\"]\n\n    test {\n        \
         sources: [\"test/fan.buri\"]\n    }\n}\n",
    );
    scratch.write(
        "lib/fan/lib.buri",
        "from \"//lib/fan/fan.buri\" export { labelled };\n",
    );
    scratch.write(
        "lib/fan/fan.buri",
        "from \"platform/effect\" import { Allocator, Tasks };\n\
         from \"core/tasks\" import * as tasks;\n\n\
         export fn labelled<C: Allocator + Tasks>(ctx: C, items: [Int]): [Int] {\n  \
         tasks.parallel(ctx, items, fn(_c, i, item) => i * 100 + item)\n}\n",
    );
    let preamble = "from \"platform/effect\" import { Allocator, Tasks };\n\
         from \"core/testing/assert\" import * as assert;\n\
         from \"platform/effect/testing\" import { alloc, tasks };\n\
         from \"//lib/fan\" import { labelled };\n\n";
    // Passes whichever order the runner names: the results are the items'.
    scratch.write(
        "lib/fan/test/fan.buri",
        &format!(
            "{preamble}test \"the results do not depend on the order\" {{\n  \
             let scheduler = tasks().anyOrder();\n  \
             let ctx = context {{ Allocator: alloc(), Tasks: scheduler }};\n  \
             assert.equal(labelled(ctx, [1, 2, 3]), [1, 102, 203]);\n}}\n"
        ),
    );
    // Fails whichever order the runner names, and the report says which.
    scratch.write(
        "lib/wobble/BUILD.buri",
        "library {\n    sources: [\"w.buri\"]\n\n    test {\n        sources: \
         [\"test/w.buri\"]\n        dependencies: [\"//lib/fan\"]\n    }\n}\n",
    );
    scratch.write(
        "lib/wobble/lib.buri",
        "from \"//lib/wobble/w.buri\" export { nothing };\n",
    );
    scratch.write("lib/wobble/w.buri", "export fn nothing(): Int { 0 }\n");
    scratch.write(
        "lib/wobble/test/w.buri",
        &format!(
            "{preamble}test \"a failing block names the order it ran in\" {{\n  \
             let scheduler = tasks().anyOrder();\n  \
             let ctx = context {{ Allocator: alloc(), Tasks: scheduler }};\n  \
             assert.equal(labelled(ctx, [1, 2, 3]), [0, 0, 0]);\n}}\n"
        ),
    );

    let first = scratch.run(&["test", "//...", "--explain"]);
    first.exits(1);
    assert_eq!(status(&first, "test //lib/fan"), "run");
    let report = failures(&first);
    assert!(
        report
            .iter()
            .any(|l| l.contains("replay it with `tasks().seed(")),
        "a failure under anyOrder did not name a seed:\n{}",
        indent(&first.all())
    );

    let again = scratch.run(&["test", "//...", "--explain"]);
    again.exits(1);
    assert_eq!(
        status(&again, "test //lib/fan"),
        "cached",
        "an unchanged suite that names an order was re-run:\n{}",
        indent(&again.all())
    );
    assert_eq!(
        failures(&again),
        report,
        "two runs of an unchanged program scheduled it differently:\n{}",
        indent(&again.all())
    );
}

/// The report lines of a run: every `FAIL` and everything indented under it, in
/// order. The elapsed time in the summary is not one of them.
fn failures(run: &Run) -> Vec<String> {
    run.stdout
        .lines()
        .skip_while(|l| !l.starts_with("FAIL "))
        .take_while(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

/// `--filter` is the mode that must not be served from the cache: it runs a
/// different subset, and the verdicts of a subset are not the suite's. A cache
/// hit would be a silent wrong answer.
///
/// `--accept` used to be the second half of this. It wrote to the source tree,
/// which is why it could not be served either; it rewrote the golden files a
/// suite declared in `test { data }`, and both are retired.
///
/// **The count a cached run is compared against is the first run's, and never a
/// `--force` run's.** The last claim here needs one number: what a whole,
/// unfiltered run of this tree reports. `first` is that number — uncached by
/// construction, since nothing has run in the copy yet — and it has already been
/// paid for. Asking a `--force` run for it instead adds a fifth invocation that
/// re-emits fourteen codegen units and drives `cc` through a full native link:
/// the most environment-dependent work in this file, done for an answer already
/// on hand. That is not a hypothetical. A `--force` run whose link fails prints
/// `0 passed, 0 failed, 0 skipped, 1 failed to compile` and exits 1, so the
/// count came back `0` and this assertion fired — accusing the *cache* of
/// serving a partial record, quoting the whole run's transcript, which is
/// blameless, and never showing the link error that actually happened. It
/// failed exactly that way once on a loaded machine and passed on every rerun;
/// the scratch tree it left behind held the whole suite's record in the cache,
/// both link entries, and `test-runner` still holding the filtered binary,
/// which is the state a fifth invocation that never finished its link leaves.
/// A run whose exit status nothing checks, read for a number, is the shape to
/// keep out of this file.
#[test]
fn a_filtered_run_never_comes_from_the_cache() {
    let example = Scratch::copy_of("explain-test-modes", &example_repo());
    let first = example.run(&["test", "//lib/store", "--explain"]);
    first.ok();
    assert_eq!(status(&first, "test //lib/store"), "run");

    let second = example.run(&["test", "//lib/store", "--explain"]);
    second.ok();
    assert_eq!(status(&second, "test //lib/store"), "cached");

    let filtered = example.run(&["test", "//lib/store", "--explain", "--filter=golden"]);
    filtered.ok();
    assert_eq!(
        status(&filtered, "test //lib/store"),
        "run",
        "a filtered run was served from the cache:\n{}",
        indent(&filtered.all())
    );
    // What gives the comparison below its teeth: the subset is smaller than the
    // suite, so a poisoned entry is a *different number* rather than the same
    // one arrived at twice. A filter that stopped matching a subset would leave
    // that assertion true whatever the cache did, and would fail here instead.
    assert!(
        filtered.tests_passed() < first.tests_passed(),
        "`--filter=golden` no longer selects a proper subset, so a partial \
         record would be indistinguishable from the suite's:\n{}",
        indent(&filtered.all())
    );

    // A filtered run must not leave its partial result behind for the next
    // whole one to find.
    let whole = example.run(&["test", "//lib/store", "--explain"]);
    whole.ok();
    assert_eq!(status(&whole, "test //lib/store"), "cached");
    assert_eq!(
        whole.tests_passed(),
        first.tests_passed(),
        "a filtered run poisoned the cache with a partial result:\n{}",
        indent(&whole.all())
    );
}

/// A suite `--filter` leaves no test in isn't compiled, so a library that
/// doesn't check is skipped rather than reported. A test source that doesn't
/// parse still is: its names can't be read without the parse.
#[test]
fn a_filter_skips_a_suite_it_leaves_no_test_in_without_compiling_it() {
    let scratch = Scratch::repo("filter-unbuilt");
    for (name, body) in [("good", "1"), ("broken", "\"not a number\"")] {
        scratch.write(
            &format!("lib/{name}/BUILD.buri"),
            &format!(
                "library {{\n    test {{\n        sources: [\"test/{name}.buri\"]\n    }}\n}}\n"
            ),
        );
        scratch.write(
            &format!("lib/{name}/lib.buri"),
            &format!("export fn one(): Int {{\n    {body}\n}}\n"),
        );
        scratch.write(
            &format!("lib/{name}/test/{name}.buri"),
            &format!(
                "from \"//lib/{name}\" import {{ one }};\nfrom \"core/testing/assert\" import * as assert;\n\n\
                 test \"{name} is one\" {{\n    assert.equal(one(), 1);\n}}\n"
            ),
        );
    }
    for extra in [&[][..], &["--output=js"][..]] {
        let args: Vec<&str> = ["test", "//...", "--filter=good"]
            .iter()
            .chain(extra)
            .copied()
            .collect();
        let run = scratch.run(&args);
        run.ok()
            .says("1 passed, 0 failed, 1 skipped")
            .silent_about("error");
    }
    scratch.edit(
        "lib/broken/test/broken.buri",
        "test \"broken",
        "test broken \"",
    );
    scratch
        .run(&["test", "//...", "--filter=good"])
        .exits(1)
        .says("error");
}

/// A JavaScript suite run again from its cached build leaves a bundle that
/// already holds the right bytes alone, and rewrites one that doesn't.
#[test]
fn a_rerun_bundle_is_left_alone_only_when_it_holds_the_same_bytes() {
    let scratch = Scratch::repo("bundle-left-alone");
    scratch.write(
        "lib/n/BUILD.buri",
        "library {\n    test {\n        sources: [\"test/n.buri\"]\n    }\n}\n",
    );
    scratch.write("lib/n/lib.buri", "export fn one(): Int {\n    1\n}\n");
    scratch.write(
        "lib/n/test/n.buri",
        "from \"//lib/n\" import { one };\nfrom \"core/testing/assert\" import * as assert;\n\n\
         test \"one is one\" {\n    assert.equal(one(), 1);\n}\n",
    );
    let args = ["test", "//lib/n", "--output=js", "--filter=one"];
    scratch.run(&args).ok();
    let bundle = scratch.path(".buri/out/node/lib/n/test-library.mjs");
    let written = std::fs::metadata(&bundle).unwrap().modified().unwrap();
    scratch.run(&args).ok().says("1 passed");
    assert_eq!(
        std::fs::metadata(&bundle).unwrap().modified().unwrap(),
        written,
        "an identical bundle was rewritten"
    );

    std::fs::write(&bundle, "throw new Error(\"stale\");\n").unwrap();
    scratch.run(&args).ok().says("1 passed");
}

/// A failing suite runs again from its cached runner on every pass, beside a
/// suite whose edits link new runners. Each pass runs each suite's own code:
/// the failure stays reported, and each edit's verdict is the edit's.
#[test]
fn a_failing_suite_and_an_edited_one_each_run_their_own_runner() {
    let scratch = Scratch::repo("failing-beside-edits");
    for s in ["e", "f"] {
        scratch.write(
            &format!("lib/{s}/BUILD.buri"),
            &format!("library {{\n    test {{\n        sources: [\"test/{s}.buri\"]\n    }}\n}}\n"),
        );
        scratch.write(
            &format!("lib/{s}/lib.buri"),
            "export fn same(k: Int): Int {\n    k\n}\n",
        );
    }
    let asserting = |s: &str, k: u32, want: u32| {
        scratch.write(
            &format!("lib/{s}/test/{s}.buri"),
            &format!(
                "from \"//lib/{s}\" import {{ same }};\nfrom \"core/testing/assert\" import * as assert;\n\n\
                 test \"{s} holds\" {{\n    assert.equal(same({k}), {want});\n}}\n"
            ),
        );
    };
    asserting("f", 0, 1);
    // A runner per suite, as a repository too large for one has.
    let env = [("BURI_TEST_BATCH_BYTES", "1")];
    for (k, want) in [(0, 0), (1, 1), (2, 3), (3, 3)] {
        asserting("e", k, want);
        let run = scratch.run_with_env(&["test", "//..."], &env);
        run.exits(1).says("FAIL //lib/f");
        let e_fails = run.stdout.contains("FAIL //lib/e");
        assert_eq!(
            e_fails,
            k != want,
            "edit {k} of //lib/e reported the wrong verdict:\n{}",
            indent(&run.all())
        );
    }
}

/// Failing suites that share runners with passing ones run again from those
/// runners while their runner-mates are edited, start failing and pass again,
/// and while `--filter` runs pick one test. Each pass reports each suite's
/// failure as its code is now.
#[test]
fn failing_suites_beside_edited_runner_mates_each_report_their_own_code() {
    let scratch = Scratch::repo("failing-runner-mates");
    scratch.write(
        "REPO.buri",
        "tag {\n  name: \"server\"\n  doc: \"runs on infrastructure we operate\"\n  \
         forbids { tags: [\"client\"] }\n}\n\n\
         tag {\n  name: \"client\"\n  doc: \"ships to a user's machine\"\n}\n",
    );
    let asserting = |s: &str, k: u32, want: u32| {
        scratch.write(
            &format!("lib/{s}/test/{s}.buri"),
            &format!(
                "from \"//lib/{s}\" import {{ same }};\nfrom \"core/testing/assert\" import * as assert;\n\n\
                 test \"{s} holds\" {{\n    assert.equal(same({k}), {want});\n}}\n"
            ),
        );
    };
    // Two runners, `server` and `client`, each with a failing suite after its first.
    let mut now = std::collections::BTreeMap::new();
    let suites = [
        ("a", "server", 0, 0),
        ("d", "server", 10, 11),
        ("e", "server", 0, 0),
    ]
    .into_iter()
    .chain([("b", "client", 0, 0), ("c", "client", 20, 21)]);
    for (s, tag, k, want) in suites {
        scratch.write(
            &format!("lib/{s}/BUILD.buri"),
            &format!(
                "library {{\n    tags: [\"{tag}\"]\n    test {{\n        sources: [\"test/{s}.buri\"]\n    }}\n}}\n"
            ),
        );
        scratch.write(
            &format!("lib/{s}/lib.buri"),
            "export fn same(k: Int): Int {\n    k\n}\n",
        );
        asserting(s, k, want);
        now.insert(s, (k, want));
    }
    // Each failing suite says so, with the value its code now computes.
    let holds =
        |run: &Run, now: &std::collections::BTreeMap<&str, (u32, u32)>, filter: Option<&str>| {
            for (s, &(k, want)) in now {
                let ran = filter.is_none_or(|f| f == *s);
                let fails = run.stdout.contains(&format!("FAIL //lib/{s} "));
                assert_eq!(
                    fails,
                    ran && k != want,
                    "//lib/{s} got the wrong verdict:\n{}",
                    indent(&run.all())
                );
                if fails {
                    run.says(&format!("lib/{s}/test/{s}.buri:5:5"))
                        .says(&format!("actual:   {k}\n"));
                }
            }
        };
    let all = ["test", "//..."];
    let edits = [("e", 1, 1), ("e", 2, 2), ("e", 3, 4), ("e", 4, 4)]
        .into_iter()
        .chain([("b", 5, 6), ("b", 7, 7), ("c", 21, 21), ("c", 22, 23)]);
    for (s, k, want) in edits {
        holds(scratch.run(&all).exits(1), &now, None);
        asserting(s, k, want);
        now.insert(s, (k, want));
        holds(scratch.run(&all).exits(1), &now, None);
    }
    for _ in 0..2 {
        holds(
            scratch.run(&["test", "//...", "--filter=d holds"]).exits(1),
            &now,
            Some("d"),
        );
    }
    holds(scratch.run(&all).exits(1), &now, None);
    for (s, k, want, exit) in [
        ("c", 23, 23, 1),
        ("d", 11, 11, 0),
        ("e", 5, 5, 0),
        ("a", 6, 7, 1),
    ] {
        asserting(s, k, want);
        now.insert(s, (k, want));
        holds(scratch.run(&all).exits(exit), &now, None);
    }
}

// ---------------------------------------------------------------------------
// The native row
// ---------------------------------------------------------------------------

/// The `codegen` row of the incrementality table: a native build emits one
/// object per codegen unit, an edit re-emits the unit it landed in, the
/// siblings come out of the cache, and the link runs again because one of its
/// inputs moved.
///
/// One test with two halves, because the honest boundary moves: until a native
/// backend is compiled into this toolchain there is no `codegen` action to
/// watch, and the thing that *is* true — that a native output is refused, in
/// exactly the words `repositories/cli/output_selection` pins — is what a test
/// can hold the toolchain to. When a backend lands, the same invocation starts
/// producing the transcript and the second half takes over, so this does not
/// have to be rewritten to become the test it is meant to be.
///
/// The claim itself is proved *now*, below the CLI, in `tests/native/link.rs`:
/// `editing_one_unit_re_emits_exactly_that_unit` drives the same
/// `codegen_units` path this transcript reports, with objects a C compiler
/// made. What is missing here is the wiring, not the behaviour.
#[test]
fn a_native_build_re_emits_the_unit_an_edit_landed_in() {
    let host = if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    };
    let scratch = Scratch::repo("explain-native");
    scratch.write(
        "cmd/c/BUILD.buri",
        &format!(
            "binary {{\n  outputs: [{{ platform: \"native\", variant: \"{host}-{arch}\" }}]\n}}\n"
        ),
    );
    scratch.write("cmd/c/main.buri", &native_program(1));

    let selector = "--output=native".to_string();
    let first = scratch.run(&["build", "//cmd/c", &selector, "--explain"]);
    if first.all().contains("backend is not implemented") {
        // The half that holds until the CLI is wired to a native backend:
        // refused, and refused in the words the repository case pins — a
        // toolchain that started half-building a native artifact would fail
        // here rather than in a golden file nobody reran.
        first.exits(1);
        assert!(
            first
                .stderr
                .contains(&format!("the {host} backend is not implemented")),
            "a native output was refused in words nothing pins:\n{}",
            indent(&first.all())
        );
        assert!(
            !first.stdout.contains("codegen"),
            "a toolchain with no native backend reported a codegen action:\n{}",
            indent(&first.all())
        );
        return;
    }

    first.ok();
    let units: Vec<String> = first
        .stdout
        .lines()
        .filter(|l| l.split_whitespace().nth(1) == Some("codegen"))
        .map(|l| l.to_string())
        .collect();
    assert!(
        !units.is_empty(),
        "a native build reported no codegen action:\n{}",
        indent(&first.all())
    );

    // Nothing edited: every unit is served from the cache and the link is
    // skipped entirely, which is the case a watch loop hits on every keystroke
    // inside a comment.
    let again = scratch.run(&["build", "//cmd/c", &selector, "--explain"]);
    again.ok();
    for line in again
        .stdout
        .lines()
        .filter(|l| l.split_whitespace().nth(1) == Some("codegen"))
    {
        assert!(
            line.starts_with("cached"),
            "an unchanged unit was re-emitted:\n{}",
            indent(&again.all())
        );
    }
    assert_eq!(status(&again, "link //cmd/c"), "cached");

    // One module edited. Exactly one unit re-emits, and the link runs again
    // because the ordered list of unit keys is what the link key is made of.
    scratch.write("cmd/c/main.buri", &native_program(2));
    let edited = scratch.run(&["build", "//cmd/c", &selector, "--explain"]);
    edited.ok();
    let ran = edited
        .stdout
        .lines()
        .filter(|l| l.split_whitespace().nth(1) == Some("codegen"))
        .filter(|l| l.starts_with("run"))
        .count();
    assert_eq!(
        ran,
        1,
        "an edit reached {ran} units rather than one:\n{}",
        indent(&edited.all())
    );
    assert_eq!(status(&edited, "link //cmd/c"), "run");
}

/// `//libs/state`'s re-export, unchanged across the shape edit.
const SHAPE_STATE_LIB: &str = "from \"//libs/state/held.buri\" export { Held, newHeld, open };\n";

/// `//libs/state`'s struct, two fields — the **before** of buri-lang/buri#196.
const SHAPE_HELD_TWO_FIELDS: &str = r#"from "platform/effect" import { Allocator };
from "core/orderedmap" import * as ordmap;
from "core/orderedmap" import { OrderedMap };

export struct Held {
    open: OrderedMap<Int, Str>,
    seen: OrderedMap<Int, Str>,
}

export fn newHeld(): Held {
    Held { open: ordmap.empty<Int, Str>(), seen: ordmap.empty<Int, Str>() }
}

export fn open<C: Allocator>(ctx: C, held: Held, id: Int): (Held, Int) {
    let next = Held {
        ..held,
        open: held.open.insert(ctx, id, "open"),
        seen: held.seen.insert(ctx, id, "seen"),
    };
    (next, next.open.length() + next.seen.length())
}
"#;

/// The same struct with `seen` dropped — the **after**. One field, so the copy
/// walk the backend sizes from the layout copies fewer bytes.
const SHAPE_HELD_ONE_FIELD: &str = r#"from "platform/effect" import { Allocator };
from "core/orderedmap" import * as ordmap;
from "core/orderedmap" import { OrderedMap };

export struct Held {
    open: OrderedMap<Int, Str>,
}

export fn newHeld(): Held {
    Held { open: ordmap.empty<Int, Str>() }
}

export fn open<C: Allocator>(ctx: C, held: Held, id: Int): (Held, Int) {
    let next = Held { ..held, open: held.open.insert(ctx, id, "open") };
    (next, next.open.length())
}
"#;

/// `//apps/app`: the struct behind a `core/actor` mailbox, which is what makes
/// the backend emit the copy walk this bug served stale.
const SHAPE_APP_MAIN: &str = r#"from "core/actor" import * as actor;
from "core/actor" import { Actor, Stepped };
from "platform/effect" import { Allocator, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;
from "//libs/state" import { Held, newHeld, open };

enum Note {
    Opened(Int),
}

fn holder<C: Allocator>(): Actor<C, Held, Note, Int> {
    Actor {
        state: newHeld(),
        step: fn(c, held, note) => {
            match (note) {
                .Opened(id) => {
                    let (next, count) = open(c, held, id);
                    Stepped { state: next, answer: count }
                },
            }
        },
        onStop: .None,
    }
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
        Tasks: host.tasks,
    };
    let mailbox = actor.start(ctx, holder());
    let count = mailbox.sendMessage(ctx, .Opened(1)).withDefault(-1);
    let _ = io.println(ctx, "open ${count}").ignore();
    let _ = mailbox.stop(ctx).ignore();
    .Ok(())
}
"#;

/// buri-lang/buri#196: an incremental rebuild after a **dependency's** struct
/// changes shape must behave exactly like a cold one.
///
/// The struct is held behind a `core/actor` mailbox, which is what makes the
/// backend generate a copy walk for it — a per-type helper sized from the
/// struct's layout and emitted into `core/alloc`'s object, where `copyOut` is.
/// That object's `codegen` key is content-addressed on the unit's lowered IR
/// and the layout of every type it names. But `alloc.copyOut`'s signature is
/// erased to `[Carried<T>]` (a list, `{ ptr, len }` whatever `T` is), so neither
/// the IR nor a one-level layout of the type the unit names moved when the
/// struct lost a field — the key stayed put, the incremental build served the
/// old copy walk, and the binary copied the wrong number of bytes and corrupted
/// the heap. A cold `--force` build re-emitted the walk and was correct.
///
/// So this is a behaviour test and nothing else: the incrementally rebuilt
/// binary must print the new answer, exit clean, and pass the runtime's heap
/// check — the same three the cold build passes. It asserts nothing about which
/// unit was rebuilt, because a user cannot see that and the fix must be free to
/// move it.
#[test]
fn an_incremental_rebuild_after_a_dependency_struct_changes_shape_is_not_miscompiled() {
    let os = if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    };
    let host = format!("\"native\", variant: \"{os}-{arch}\"");
    let scratch = Scratch::repo("shape-change");

    scratch.write(
        "libs/state/BUILD.buri",
        "library {\n  sources: [\"held.buri\", \"lib.buri\"]\n  \
         visibility: [\"//apps/...\"]\n}\n",
    );
    scratch.write("libs/state/lib.buri", SHAPE_STATE_LIB);
    scratch.write("libs/state/held.buri", SHAPE_HELD_TWO_FIELDS);
    scratch.write(
        "apps/app/BUILD.buri",
        &format!(
            "binary {{\n  dependencies: [\"//libs/state\"]\n  \
             outputs: [{{ platform: {host} }}]\n}}\n"
        ),
    );
    scratch.write("apps/app/main.buri", SHAPE_APP_MAIN);

    // The cold build, run under the heap report. If it never reaches the native
    // runtime — no backend compiled in, no runtime archive, no linker — there is
    // no binary to miscompile and nothing this test can ask; that is a host's
    // answer. On a host that has all three it is the program's failure, and
    // `ci::native_program_failed` panics on it.
    let cold = scratch.run_with_env(&["run", "//apps/app"], &[("BURI_RT_HEAP_REPORT", "1")]);
    if !cold.all().contains("buri heap check:") {
        crate::harness::ci::native_program_failed(
            "build::incrementality",
            "`buri run //apps/app` never reached the native runtime, so there was no \
             shape-change rebuild to check",
            &indent(&cold.all()),
        );
        return;
    }
    cold.ok().says("open 2").says("buri heap check: ok (");

    // Drop a field, then rebuild and run WITHOUT `--force`. The one that fails
    // before the fix: same answer shape, one fewer field, and the incremental
    // binary aborts in libmalloc at exit (or segfaults in the copy walk).
    scratch.write("libs/state/held.buri", SHAPE_HELD_ONE_FIELD);
    let incremental = scratch.run_with_env(&["run", "//apps/app"], &[("BURI_RT_HEAP_REPORT", "1")]);
    incremental
        .ok()
        .says("open 1")
        .says("buri heap check: ok (");
}

/// A suite that names a native platform is compiled and run as a native
/// binary, and its verdict is cached on the same key a JavaScript run uses.
///
/// Two halves, for the same reason as the test above: on a toolchain that
/// cannot produce a binary for this host — no backend compiled in, no runtime
/// archive, no linker — the refusal is what is true, and it is the refusal
/// `repositories/testing/suite_platforms` pins. The platform is the *host's*,
/// because there is no cross-compilation and a suite naming the other one is
/// refused whichever machine this is.
#[test]
fn a_suite_naming_the_host_platform_runs_natively() {
    let scratch = Scratch::repo("native-suite");
    scratch.write(
        "lib/n/BUILD.buri",
        "library {\n  test {\n    sources: [\"test/n.buri\"]\n    backends: [NATIVE]\n  }\n}\n",
    );
    scratch.write("lib/n/lib.buri", "export fn answer(): Int { 21 }\n");
    scratch.write(
        "lib/n/test/n.buri",
        "from \"//lib/n\" import { answer };\n\
         from \"core/testing/assert\" import * as assert;\n\
         \ntest \"answers\" {\n  assert.equal(answer(), 21);\n}\n",
    );

    let first = scratch.run(&["test", "//lib/n", "--explain"]);
    if first.all().contains("backend is not implemented") {
        first.exits(1);
        assert!(
            first.stderr.contains("test-run-unavailable"),
            "a native suite was refused in words nothing pins:\n{}",
            indent(&first.all())
        );
        return;
    }
    first.ok();
    assert_eq!(
        first.tests_passed(),
        1,
        "a native suite ran no tests:\n{}",
        indent(&first.all())
    );
    // The objects and the link are the build's actions, reported under the
    // platform the suite named rather than under `js`.
    assert!(
        first
            .stdout
            .lines()
            .any(|l| l.split_whitespace().nth(1) == Some("codegen")),
        "a native suite reported no codegen action:\n{}",
        indent(&first.all())
    );

    // The verdict cache is in front of all of it: nothing is compiled, linked
    // or executed a second time.
    let again = scratch.run(&["test", "//lib/n", "--explain"]);
    again.ok();
    assert_eq!(status(&again, "test //lib/n"), "cached");
    assert!(
        !again.stdout.contains("codegen"),
        "a cached suite still ran codegen:\n{}",
        indent(&again.all())
    );

    // And a failing test is a failing run: the process aborts, and the runner
    // reports the failure rather than the exit status.
    scratch.write("lib/n/lib.buri", "export fn answer(): Int { 22 }\n");
    let failed = scratch.run(&["test", "//lib/n"]);
    failed.exits(1);
    assert!(
        failed.all().contains("assert.equal failed"),
        "a native assertion failure did not name itself:\n{}",
        indent(&failed.all())
    );
}

// ---------------------------------------------------------------------------
// Which backend a suite that names none runs on
// ---------------------------------------------------------------------------
//
// Here rather than in a recorded repository case because the answer depends on
// the machine and on how this binary was built — a golden would have to be one
// of `macos`, `linux` or `js` and would be wrong on two hosts out of three —
// and because `--explain`'s rows already name the platform every action ran
// for, which is the evidence the question needs.

/// The default, in both directions at once: **natively, or a refusal naming
/// what is missing**. Never JavaScript.
///
/// Written as an equivalence rather than as a bare assertion that it went
/// native, for the reason `driver.rs`'s host-platform test gives: a toolchain
/// built with `--no-default-features`, a host outside macOS and Linux, and a
/// machine with no C toolchain cannot produce a binary at all, and a test
/// asserting the happy answer would pass for the wrong reason on the machine
/// where it matters. What is asserted on *every* machine is the half that has
/// no second answer — the suite did not run on JavaScript.
///
/// It used to have a third branch: a fall back to JavaScript with a `note:` on
/// standard error. That is what this test now exists to forbid
/// (buri-lang/buri#4).
#[test]
fn a_suite_naming_no_platform_runs_natively() {
    let scratch = Scratch::repo("default-backend");
    scratch.write(
        "lib/n/BUILD.buri",
        "library {\n  test {\n    sources: [\"test/n.buri\"]\n  }\n}\n",
    );
    scratch.write("lib/n/lib.buri", "export fn answer(): Int { 21 }\n");
    scratch.write(
        "lib/n/test/n.buri",
        "from \"//lib/n\" import { answer };\n\
         from \"core/testing/assert\" import * as assert;\n\
         \ntest \"answers\" {\n  assert.equal(answer(), 21);\n}\n",
    );

    let run = scratch.run(&["test", "//lib/n", "--explain"]);
    if run.stderr.contains("test-run-unavailable") {
        // A toolchain that cannot build for its own host. The refusal is the
        // whole answer: nothing ran, and in particular nothing ran on
        // JavaScript.
        run.exits(1);
        assert_eq!(
            run.tests_passed(),
            0,
            "a refused suite still ran:\n{}",
            indent(&run.all())
        );
        return;
    }
    run.ok();
    assert_eq!(
        run.tests_passed(),
        1,
        "the default backend ran no tests:\n{}",
        indent(&run.all())
    );
    assert_ne!(
        platform_of(&run, "test //lib/n"),
        "node",
        "a suite that named no platform was routed to javascript:\n{}",
        indent(&run.all())
    );
    assert!(
        run.stdout
            .lines()
            .any(|l| l.split_whitespace().nth(1) == Some("codegen")),
        "a suite reported a native platform and no codegen action:\n{}",
        indent(&run.all())
    );
    assert!(
        !run.stderr.contains("runs on javascript"),
        "a native run explained itself as a fallback:\n{}",
        indent(&run.all())
    );

    // `--output=js` is the escape hatch, and it is not a fallback: nothing is
    // explained, because nothing gave way.
    let js = scratch.run(&["test", "//lib/n", "--explain", "--force", "--output=js"]);
    js.ok();
    assert_eq!(platform_of(&js, "test //lib/n"), "node");
    assert!(
        !js.stderr.contains("runs on javascript"),
        "an asked-for JavaScript run was reported as a fallback:\n{}",
        indent(&js.all())
    );

    // The other escape hatch, written in the build file rather than on the
    // command line: a suite that says where it belongs runs there, and says
    // nothing about a fallback either.
    scratch.write(
        "lib/n/BUILD.buri",
        "library {\n  test {\n    sources: [\"test/n.buri\"]\n    backends: [JS]\n  }\n}\n",
    );
    let declared = scratch.run(&["test", "//lib/n", "--explain"]);
    declared.ok();
    assert_eq!(platform_of(&declared, "test //lib/n"), "node");
    assert_eq!(
        declared.tests_passed(),
        1,
        "a declared JS suite ran no tests:\n{}",
        indent(&declared.all())
    );
    assert!(
        !declared.stderr.contains("runs on javascript"),
        "a declared JavaScript run was reported as a fallback:\n{}",
        indent(&declared.all())
    );

    // And nothing else sends a suite to JavaScript. `test { data }` did — it
    // was the one build-file field that overruled the invocation — and it is
    // retired, so what the flags and the build file say is the whole of the
    // answer.
}

/// `--release` names a profile, and a profile this toolchain cannot serve is
/// **refused** rather than quietly handed to another backend.
///
/// This is the case the old fallback hid best. `backend-llvm` is off by
/// default, so on an ordinary toolchain `buri test --release` compiled nothing,
/// ran the suite on JavaScript, and reported it as passing — a release run that
/// was not a release run, with the only trace of that in a `note:` on standard
/// error. The profile is why `native_ready` takes the flags rather than
/// pinning `Debug`: the release profile routes to LLVM, and a toolchain without
/// it must say so.
///
/// An equivalence, because a toolchain *built* with `backend-llvm` runs this
/// natively and is right to. What holds on both is that it is never JavaScript.
#[test]
fn a_release_run_this_toolchain_cannot_produce_is_refused() {
    let scratch = Scratch::repo("release-backend");
    scratch.write(
        "lib/n/BUILD.buri",
        "library {\n  test {\n    sources: [\"test/n.buri\"]\n  }\n}\n",
    );
    scratch.write("lib/n/lib.buri", "export fn answer(): Int { 21 }\n");
    scratch.write(
        "lib/n/test/n.buri",
        "from \"//lib/n\" import { answer };\n\
         from \"core/testing/assert\" import * as assert;\n\
         \ntest \"answers\" {\n  assert.equal(answer(), 21);\n}\n",
    );

    let run = scratch.run(&["test", "//lib/n", "--release", "--explain"]);
    if run.stderr.contains("test-run-unavailable") {
        run.exits(1);
        assert_eq!(
            run.tests_passed(),
            0,
            "a refused release run still reported a passing test:\n{}",
            indent(&run.all())
        );
        assert!(
            run.stderr.contains("in the release profile"),
            "the refusal did not say which profile was asked for:\n{}",
            indent(&run.all())
        );
        // The fix is somebody saying where the suite runs, not the runner
        // deciding for them.
        assert!(
            run.stderr.contains("--output=js") && run.stderr.contains("backends: [JS]"),
            "the refusal did not say what to do about it:\n{}",
            indent(&run.all())
        );
        return;
    }
    run.ok();
    assert_ne!(
        platform_of(&run, "test //lib/n"),
        "node",
        "a release run was served by the javascript backend:\n{}",
        indent(&run.all())
    );
}

/// A suite the native backend cannot compile is **refused**, and naming a
/// platform is what un-refuses it.
///
/// It used to be rerouted onto JavaScript with a note on stderr, which is how a
/// named gap becomes a wrong answer: the suite passes, on a backend nobody
/// chose, and the note goes into a stream a passing run's reader does not read
/// (buri-lang/buri#4). `ui_node.mount` is the gap here because it mounts on a
/// live page and a native build has no document — if that ever changes, this
/// test fails by passing the first run, which is the right way round.
#[test]
fn a_suite_the_native_backend_cannot_compile_is_refused() {
    let scratch = Scratch::repo("native-gap");
    scratch.write(
        "lib/g/BUILD.buri",
        "library {\n  test {\n    sources: [\"test/g.buri\"]\n  }\n}\n",
    );
    scratch.write("lib/g/lib.buri", "export fn nothing(): Int { 0 }\n");
    scratch.write(
        "lib/g/test/g.buri",
        "from \"platform/effect\" import { Ui };\n\
         from \"platform/effect/testing\" import { headless };\n\
         from \"ui/node\" import * as ui;\n\
         \ntest \"mounts\" {\n\
         \x20 let ctx = context { Ui: headless() };\n\
         \x20 let _ = ui.mount(ctx, ui.text({ content: .Const(\"x\") }), []).ignore();\n}\n",
    );

    let run = scratch.run(&["test", "//lib/g"]);
    run.exits(1);
    // On a host this toolchain cannot build a binary for, the refusal is the
    // earlier one — there is no program to ask about a gap, because there is no
    // backend to ask it of. Either way the suite did not run somewhere else.
    if run.stderr.contains("test-run-unavailable") {
        return;
    }
    assert!(
        run.stderr
            .contains("a native build has no document for `ui_node.mount`"),
        "a native gap did not refuse the suite:\n{}",
        indent(&run.all())
    );
    assert!(
        run.stderr.contains("backends: [JS]"),
        "the refusal did not say what to do about it:\n{}",
        indent(&run.all())
    );
    assert!(
        !run.stderr.contains("runs on javascript —"),
        "a native gap still rerouted the suite:\n{}",
        indent(&run.all())
    );

    // The suite says where it belongs, and then it runs there.
    scratch.write(
        "lib/g/BUILD.buri",
        "library {\n  test {\n    sources: [\"test/g.buri\"]\n    backends: [JS]\n  }\n}\n",
    );
    let named = scratch.run(&["test", "//lib/g"]);
    named.ok();
    assert_eq!(
        named.tests_passed(),
        1,
        "the named platform ran no tests:\n{}",
        indent(&named.all())
    );
}

/// The platform an `--explain` row names, which is its fourth field.
fn platform_of(run: &Run, action_and_label: &str) -> String {
    for line in run.stdout.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() == 5 && format!("{} {}", f[1], f[2]) == action_and_label {
            return f[3].to_string();
        }
    }
    panic!("no `{action_and_label}` line in:\n{}", indent(&run.all()));
}

// ---------------------------------------------------------------------------
// What the key is made of
// ---------------------------------------------------------------------------
//
// `build/cache.rs` asserts these on the `KeyBuilder`, where "the platform is in
// the key" is a statement about the key. What follows asserts them through the
// CLI, where it is a statement about a repository — the two are different
// claims, and a builder that composed correctly while `action_key` forgot to
// call it would satisfy only the first.

/// Rule identity — the label, the rule kind, and the ordered source paths — is
/// in the key alongside the contents. Renaming a source moves the key although
/// not one byte the compiler reads has changed, which is what "paths are in the
/// key" means when you can watch it.
///
/// A source nothing imports, so that the rename is *only* a rename: renaming a
/// module something imports means editing the import too, and then the contents
/// moved and the test proves nothing.
#[test]
fn renaming_a_source_moves_the_key_though_the_bytes_did_not() {
    let scratch = Scratch::repo("explain-rule-identity");
    scratch.write(
        "cmd/c/BUILD.buri",
        "binary {\n  sources: [\"extra.buri\"]\n  outputs: [{ platform: \"node\" }]\n}\n",
    );
    scratch.write("cmd/c/main.buri", &program(3));
    scratch.write("cmd/c/extra.buri", "export fn spare(): Int { 1 }\n");
    let before = keys(scratch.run(&["build", "//cmd/c", "--explain"]).ok());

    let source = scratch.read("cmd/c/extra.buri");
    scratch.write("cmd/c/spare.buri", &source);
    std::fs::remove_file(scratch.path("cmd/c/extra.buri")).expect("removing the old name");
    scratch.edit("cmd/c/BUILD.buri", "\"extra.buri\"", "\"spare.buri\"");

    let run = scratch.run(&["build", "//cmd/c", "--explain"]);
    run.ok();
    let after = keys(&run);
    assert_ne!(
        before["compile //cmd/c"], after["compile //cmd/c"],
        "renaming a source left the key alone, so a rule's identity is not in it"
    );
    assert_eq!(
        status(&run, "link //cmd/c"),
        "run",
        "a renamed source was served from the cache:\n{}",
        indent(&run.all())
    );
}

/// "Dependencies enter as keys, not contents."
///
/// Observable from outside as this: a dependency's key and its dependent's key
/// move together, and the dependent's *own* contribution does not move at all.
/// The `compile` line for a closure member is that member's own identity and
/// sources and nothing from below it, so an edit downstairs that moved a
/// dependent's `compile` key would mean contents were leaking upward.
#[test]
fn a_dependency_reaches_its_dependent_as_a_key_and_not_as_contents() {
    let example = Scratch::copy_of("explain-dep-keys", &example_repo());
    let before = keys(example.run(&["build", "//cmd/web", "--explain"]).ok());

    example.edit(
        "lib/money/cents.buri",
        "let whole = magnitude / 100;",
        "let whole = (magnitude) / 100;",
    );
    let after = keys(example.run(&["build", "//cmd/web", "--explain"]).ok());

    // The dependency moved, and the artifact that links it moved with it.
    assert_ne!(before["compile //lib/money"], after["compile //lib/money"]);
    assert_ne!(before["link //cmd/web"], after["link //cmd/web"]);
    // And every dependent's own contribution stayed exactly where it was —
    // which is only possible if what entered the link key was //lib/money's
    // key rather than //lib/money's bytes.
    for member in ["compile //lib/ledger", "compile //cmd/web"] {
        assert_eq!(
            before[member], after[member],
            "{member} moved on an edit to a dependency, so contents are entering keys"
        );
    }
}

/// A suite's key is built on the key of the code under test — `test_key` folds
/// the target's whole `action_key` in through `dependency` — so an edit to the
/// code moves the suite, and an edit to a package on nobody's path to it does
/// not.
///
/// Two separate repositories rather than two targets in one, because the
/// example monorepo is a connected graph on purpose: every library in it is
/// reachable from something, which is what makes it a good corpus for the
/// positive claims and a useless one for "nothing here can see that".
#[test]
fn a_suite_is_keyed_on_the_key_of_what_it_tests() {
    let scratch = Scratch::repo("explain-suite-keys");
    let library = |answer: i32| {
        format!("from \"//lib/n/inner.buri\" export {{ answer }};\nfrom \"//lib/n/inner.buri\" import {{ answer }};\n\nexport fn twice(): Int {{ answer() * {answer} }}\n")
    };
    scratch.write(
        "lib/n/BUILD.buri",
        "library {\n  sources: [\"inner.buri\"]\n  test { sources: [\"test/n.buri\"] }\n}\n",
    );
    scratch.write("lib/n/lib.buri", &library(2));
    scratch.write("lib/n/inner.buri", "export fn answer(): Int { 21 }\n");
    scratch.write(
        "lib/n/test/n.buri",
        "from \"//lib/n\" import { twice };\nfrom \"core/testing/assert\" import * as assert;\n\ntest \"twice\" {\n  assert.equal(twice(), 42);\n}\n",
    );
    // An unrelated package: nothing depends on it and it depends on nothing.
    scratch.write(
        "lib/m/BUILD.buri",
        "library {\n  test { sources: [\"test/m.buri\"] }\n}\n",
    );
    scratch.write("lib/m/lib.buri", "export fn one(): Int { 1 }\n");
    scratch.write(
        "lib/m/test/m.buri",
        "from \"//lib/m\" import { one };\nfrom \"core/testing/assert\" import * as assert;\n\ntest \"one\" {\n  assert.equal(one(), 1);\n}\n",
    );

    let n_before = keys(scratch.run(&["test", "//lib/n", "--explain"]).ok());
    let m_before = keys(scratch.run(&["test", "//lib/m", "--explain"]).ok());

    // An edit to the code under test, in a module the suite never names. It
    // computes the same answer, so the suite still passes and what is being
    // watched is the key rather than the verdict.
    scratch.write("lib/n/inner.buri", "export fn answer(): Int { 20 + 1 }\n");

    let n_after = keys(scratch.run(&["test", "//lib/n", "--explain"]).ok());
    let m_after = keys(scratch.run(&["test", "//lib/m", "--explain"]).ok());

    assert_ne!(
        n_before["test //lib/n"], n_after["test //lib/n"],
        "editing the code under test left its suite's key alone"
    );
    assert_eq!(
        m_before["test //lib/m"], m_after["test //lib/m"],
        "editing //lib/n moved a suite with no path to it"
    );
}

// ---------------------------------------------------------------------------
// One binary for several suites
// ---------------------------------------------------------------------------
//
// A small suite's cost is a `cc` invocation and a first execution of a file the
// operating system has never run, both of them per *binary*. So the suites that
// name no platform are compiled into one binary per tag-compatible batch
// (`commands/test.rs::run_batches`, and TAGS.md "One binary for several
// suites"). What follows is the two halves of that being an optimisation and
// nothing else: the batching is real, and the cache is still per suite.

/// A helper that writes a package with one suite of one passing test, tagged as
/// asked.
fn suite_package(scratch: &Scratch, name: &str, tags: &str) {
    scratch.write(
        &format!("lib/{name}/BUILD.buri"),
        &format!("library {{\n{tags}  test {{ sources: [\"test/{name}.buri\"] }}\n}}\n"),
    );
    scratch.write(
        &format!("lib/{name}/lib.buri"),
        "export fn one(): Int { 1 }\n",
    );
    scratch.write(
        &format!("lib/{name}/test/{name}.buri"),
        &format!(
            "from \"//lib/{name}\" import {{ one }};\n\
             from \"core/testing/assert\" import * as assert;\n\
             \ntest \"one\" {{\n  assert.equal(one(), 1);\n}}\n"
        ),
    );
}

/// Every `--explain` row for one action, as `<status> <label>`.
fn rows(run: &Run, action: &str) -> Vec<String> {
    run.stdout
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<&str>>())
        .filter(|f| f.len() == 5 && f[1] == action)
        .map(|f| format!("{} {}", f[0], f[2]))
        .collect()
}

/// Suites that may share a binary do, and suites whose tags forbid each other
/// do not.
///
/// The predicate is `check_tags`' own, applied to the union: a batch is one
/// artifact, and two tags that forbid each other may not both be in one. So a
/// repository with an untagged pair and a `server` suite links them together —
/// `server` forbids nothing they carry — and the `client` suite is a second
/// artifact, which is exactly what it would have been without the tags being
/// consulted at all.
///
/// Two halves, as the tests above have: a toolchain that cannot build a binary
/// for this host runs every suite on JavaScript, where there is no link to
/// count.
#[test]
fn suites_share_a_binary_only_where_their_tags_allow_it() {
    let scratch = Scratch::repo("batch-tags");
    scratch.write(
        "REPO.buri",
        "tag {\n  name: \"server\"\n  doc: \"runs on infrastructure we operate\"\n  \
         forbids { tags: [\"client\"] }\n}\n\n\
         tag {\n  name: \"client\"\n  doc: \"ships to a user's machine\"\n}\n",
    );
    suite_package(&scratch, "a", "");
    suite_package(&scratch, "b", "");
    suite_package(&scratch, "c", "  tags: [\"server\"]\n");
    suite_package(&scratch, "d", "  tags: [\"client\"]\n");

    let run = scratch.run(&["test", "//...", "--explain"]);
    if run.stderr.contains("test-run-unavailable") {
        // This toolchain cannot build for its own host, so there is no batch to
        // look at — and what a suite gets is the refusal rather than a run
        // somewhere else.
        run.exits(1);
        return;
    }
    run.ok();
    assert_eq!(
        run.tests_passed(),
        4,
        "a batched run lost a test:\n{}",
        indent(&run.all())
    );
    // Every suite is still its own `test` action, batched or not — that is the
    // cache statement, and it is per suite whatever produced the verdict.
    assert_eq!(
        rows(&run, "test").len(),
        4,
        "a suite lost its own action:\n{}",
        indent(&run.all())
    );

    let links = rows(&run, "link");
    assert!(
        !links.is_empty(),
        "a native pass linked nothing:\n{}",
        indent(&run.all())
    );
    let shared = links
        .iter()
        .find(|l| l.contains("//lib/a") && l.contains("//lib/b") && l.contains("//lib/c"))
        .unwrap_or_else(|| {
            panic!(
                "three compatible suites did not share a binary:\n{}",
                indent(&run.all())
            )
        });
    assert!(
        !shared.contains("//lib/d"),
        "a `client` suite was linked with a `server` one:\n{}",
        indent(&run.all())
    );
    assert_eq!(
        links.len(),
        2,
        "four suites took {} links rather than two:\n{}",
        links.len(),
        indent(&run.all())
    );
}

/// A batch is an execution strategy, not a cache key.
///
/// Two suites that ran in one binary have two verdicts under two keys, and an
/// edit that reaches one of them re-runs one of them. The second run is where
/// the claim is: if batching had merged anything, editing `//lib/a` would have
/// invalidated `//lib/b` as well — and if the batch had cached under its own
/// key, neither would have been served at all.
#[test]
fn a_batched_verdict_is_cached_and_invalidated_one_suite_at_a_time() {
    let scratch = Scratch::repo("batch-cache");
    suite_package(&scratch, "a", "");
    suite_package(&scratch, "b", "");

    let first = scratch.run(&["test", "//...", "--explain"]);
    first.ok();
    assert_eq!(first.tests_passed(), 2);
    assert_eq!(status(&first, "test //lib/a"), "run");
    assert_eq!(status(&first, "test //lib/b"), "run");

    let again = scratch.run(&["test", "//...", "--explain"]);
    again.ok();
    assert_eq!(
        (
            status(&again, "test //lib/a"),
            status(&again, "test //lib/b")
        ),
        ("cached".to_string(), "cached".to_string()),
        "a verdict produced in a batch was not served from its suite's key:\n{}",
        indent(&again.all())
    );

    scratch.write("lib/a/lib.buri", "export fn one(): Int { 3 - 2 }\n");
    let edited = scratch.run(&["test", "//...", "--explain"]);
    edited.ok();
    assert_eq!(edited.tests_passed(), 2);
    assert_eq!(
        (
            status(&edited, "test //lib/a"),
            status(&edited, "test //lib/b")
        ),
        ("run".to_string(), "cached".to_string()),
        "an edit to one suite reached the other's verdict:\n{}",
        indent(&edited.all())
    );
}

/// A failure in one suite of a batch does not cost another suite its report.
///
/// The whole of the isolation argument, and the thing a binary per suite was
/// buying: a failed assertion is an abort, so the process the batch runs in
/// stops — and the runner resumes at the block after the one that aborted, so
/// every other block still reports. Written against three suites so that the
/// failing one is in the middle: a report that only covered what came *before*
/// the abort would pass a two-suite version of this.
#[test]
fn one_suites_failure_leaves_the_others_reported() {
    let scratch = Scratch::repo("batch-isolation");
    suite_package(&scratch, "a", "");
    suite_package(&scratch, "b", "");
    suite_package(&scratch, "c", "");
    scratch.write("lib/b/lib.buri", "export fn one(): Int { 2 }\n");

    let run = scratch.run(&["test", "//...", "--explain"]);
    run.exits(1);
    assert_eq!(
        run.tests_passed(),
        2,
        "a failure in one suite took another suite's verdict with it:\n{}",
        indent(&run.all())
    );
    assert!(
        run.stdout.contains("FAIL //lib/b") && run.stdout.contains("assert.equal failed"),
        "the failing suite was not named:\n{}",
        indent(&run.all())
    );
    for label in ["//lib/a", "//lib/c"] {
        assert!(
            !run.stdout.contains(&format!("FAIL {label}")),
            "{label} was reported as failing:\n{}",
            indent(&run.all())
        );
    }
    // And the two that passed are cacheable on their own: a suite's verdict is
    // its own whatever its neighbour did.
    let again = scratch.run(&["test", "//...", "--explain"]);
    again.exits(1);
    assert_eq!(
        (
            status(&again, "test //lib/a"),
            status(&again, "test //lib/b"),
            status(&again, "test //lib/c")
        ),
        (
            "cached".to_string(),
            "run".to_string(),
            "cached".to_string()
        ),
        "a failing suite's neighbours were not cached, or the failure was:\n{}",
        indent(&again.all())
    );
}

/// What a run printed about the code, without the `--explain` rows and the
/// summary line, whose time moves between two runs of one tree.
fn report(run: &Run) -> String {
    run.stdout
        .lines()
        .filter(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let explained = f.len() == 5 && matches!(f[0], "run" | "cached" | "keyed");
            !explained && !l.contains(" passed, ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A failing suite runs every time and is built once.
///
/// A failure is never served from the cache, so the second run has to run the
/// suite and report the failure again. What it doesn't have to do is build the
/// same binary again: `--explain` says the build was cached, and nothing was
/// generated or linked.
///
/// A comment edit above the test builds nothing either, and the failure is
/// reported at the line its assertion moved to.
#[test]
fn a_failing_suite_runs_again_without_being_built_again() {
    let scratch = Scratch::repo("rerun-failing");
    suite_package(&scratch, "a", "");
    scratch.write("lib/a/lib.buri", "export fn one(): Int { 2 }\n");

    let first = scratch.run(&["test", "//lib/a", "--explain"]);
    if first.stderr.contains("test-run-unavailable") {
        first.exits(1);
        return;
    }
    first.exits(1);
    assert_eq!(
        status(&first, "build //lib/a"),
        "run",
        "{}",
        indent(&first.all())
    );
    assert!(
        report(&first).contains("FAIL //lib/a"),
        "{}",
        indent(&first.all())
    );

    let again = scratch.run(&["test", "//lib/a", "--explain"]);
    again.exits(1);
    assert_eq!(
        (
            status(&again, "test //lib/a"),
            status(&again, "build //lib/a")
        ),
        ("run".to_string(), "cached".to_string()),
        "a failing suite was not run again from the binary it already had:\n{}",
        indent(&again.all())
    );
    assert!(
        rows(&again, "link").is_empty() && rows(&again, "codegen").is_empty(),
        "an unedited failing suite was built again:\n{}",
        indent(&again.all())
    );
    assert_eq!(
        report(&again),
        report(&first),
        "the failure read differently the second time"
    );

    let source = scratch.read("lib/a/test/a.buri");
    scratch.write("lib/a/test/a.buri", &format!("// The one test.\n{source}"));
    let commented = scratch.run(&["test", "//lib/a", "--explain"]);
    commented.exits(1);
    assert_eq!(
        status(&commented, "build //lib/a"),
        "cached",
        "{}",
        indent(&commented.all())
    );
    assert!(
        rows(&commented, "link").is_empty() && rows(&commented, "codegen").is_empty(),
        "a comment edit built the failing suite again:\n{}",
        indent(&commented.all())
    );
    assert!(
        report(&commented).contains("--> lib/a/test/a.buri:6:"),
        "the failure is not reported at the line the assertion moved to:\n{}",
        indent(&commented.all())
    );

    scratch.write("lib/a/lib.buri", "export fn one(): Int { 1 }\n");
    let fixed = scratch.run(&["test", "//lib/a", "--explain"]);
    fixed.ok();
    assert_eq!(fixed.tests_passed(), 1, "{}", indent(&fixed.all()));
    assert_eq!(
        status(&fixed, "build //lib/a"),
        "run",
        "{}",
        indent(&fixed.all())
    );

    // And a passing suite is what it always was: a cached verdict, and no
    // build to look up at all.
    let passing = scratch.run(&["test", "//lib/a", "--explain"]);
    passing.ok();
    assert_eq!(
        status(&passing, "test //lib/a"),
        "cached",
        "{}",
        indent(&passing.all())
    );
    assert!(
        rows(&passing, "build").is_empty(),
        "{}",
        indent(&passing.all())
    );
}

/// A library file that isn't UTF-8 fails each suite that imports it with one
/// error, and the next run, building nothing, reports the same thing.
#[test]
fn an_unreadable_library_file_fails_its_suite_once_and_the_same_way_again() {
    let scratch = Scratch::repo("unreadable-library");
    suite_package(&scratch, "a", "");
    suite_package(&scratch, "b", "");
    let lib = scratch.write("lib/a/lib.buri", "");
    std::fs::write(&lib, b"export fn one(): Int { 1 \xff }\n").unwrap();

    let first = scratch.run(&["test"]);
    first.exits(1);
    assert_eq!(
        first
            .stderr
            .matches("cannot read lib/a/lib.buri: stream did not contain valid UTF-8")
            .count(),
        1,
        "{}",
        indent(&first.all())
    );
    assert!(
        first
            .stdout
            .contains("1 passed, 0 failed, 0 skipped, 1 failed to compile"),
        "{}",
        indent(&first.all())
    );

    let again = scratch.run(&["test", "--explain"]);
    again.exits(1);
    assert_eq!(
        status(&again, "build //lib/a"),
        "cached",
        "{}",
        indent(&again.all())
    );
    assert_eq!(again.stderr, first.stderr, "{}", indent(&again.all()));
}

/// A suite that doesn't compile says the same thing the second time, without
/// being checked again, and an edit checks it again.
#[test]
fn a_suite_that_does_not_compile_says_so_again_without_being_checked() {
    let scratch = Scratch::repo("rerun-uncompiled");
    suite_package(&scratch, "a", "");
    scratch.write("lib/a/lib.buri", "export fn one(): Int { missing() }\n");

    let first = scratch.run(&["test", "//lib/a", "--explain"]);
    first.exits(1);
    assert_eq!(
        status(&first, "build //lib/a"),
        "run",
        "{}",
        indent(&first.all())
    );
    assert!(first.stderr.contains("missing"), "{}", indent(&first.all()));
    assert!(
        first.stdout.contains("1 failed to compile"),
        "{}",
        indent(&first.all())
    );

    let again = scratch.run(&["test", "//lib/a", "--explain"]);
    again.exits(1);
    assert_eq!(
        status(&again, "build //lib/a"),
        "cached",
        "a suite that did not compile was checked again:\n{}",
        indent(&again.all())
    );
    assert_eq!(
        again.stderr, first.stderr,
        "the errors read differently the second time"
    );
    assert!(
        again.stdout.contains("1 failed to compile"),
        "{}",
        indent(&again.all())
    );

    scratch.write("lib/a/lib.buri", "export fn one(): Int { absent() }\n");
    let edited = scratch.run(&["test", "//lib/a", "--explain"]);
    edited.exits(1);
    assert_eq!(
        status(&edited, "build //lib/a"),
        "run",
        "{}",
        indent(&edited.all())
    );
    assert!(
        edited.stderr.contains("absent") && !edited.stderr.contains("missing"),
        "the edit was not checked:\n{}",
        indent(&edited.all())
    );
}

/// Deleting the comment between a name and a stray token leaves the program
/// the same, so the suite keeps its key. The fix the recorded error carried
/// began inside that comment, so the record is not served: the suite is checked
/// again, and the error names the token's new column.
#[test]
fn a_refusal_whose_fix_began_in_a_deleted_comment_is_checked_again() {
    let scratch = Scratch::repo("refusal-gap-deleted");
    suite_package(&scratch, "a", "");
    scratch.write(
        "lib/a/lib.buri",
        "export fn one(): Int { 1 }\n\nexport fn two(): Int { one /* c */ @() }\n",
    );
    let first = scratch.run(&["test", "//lib/a", "--explain"]);
    first.exits(1).says("lib/a/lib.buri:3:36");

    scratch.write(
        "lib/a/lib.buri",
        "export fn one(): Int { 1 }\n\nexport fn two(): Int { one@() }\n",
    );
    let edited = scratch.run(&["test", "//lib/a", "--explain"]);
    edited.exits(1).says("lib/a/lib.buri:3:27");
    assert_eq!(
        status(&edited, "build //lib/a"),
        "run",
        "{}",
        indent(&edited.all())
    );

    let again = scratch.run(&["test", "//lib/a", "--explain"]);
    again.exits(1);
    assert_eq!(
        status(&again, "build //lib/a"),
        "cached",
        "{}",
        indent(&again.all())
    );
    assert_eq!(again.stderr, edited.stderr, "{}", indent(&again.all()));
}

/// An error whose fix begins in a comment above the file's first token is
/// served from the record while that comment stays, and checked again once it
/// changes.
#[test]
fn a_refusal_whose_fix_began_before_the_first_token_follows_the_comment_above_it() {
    let scratch = Scratch::repo("refusal-before-first-token");
    suite_package(&scratch, "a", "");
    scratch.write("lib/a/lib.buri", "/* c */ @\nexport fn one(): Int { 1 }\n");
    let first = scratch.run(&["test", "//lib/a", "--explain"]);
    first.exits(1).says("lib/a/lib.buri:1:9");

    let again = scratch.run(&["test", "//lib/a", "--explain"]);
    again.exits(1);
    assert_eq!(
        status(&again, "build //lib/a"),
        "cached",
        "{}",
        indent(&again.all())
    );
    assert_eq!(again.stderr, first.stderr, "{}", indent(&again.all()));

    scratch.write("lib/a/lib.buri", "/* cc */ @\nexport fn one(): Int { 1 }\n");
    let edited = scratch.run(&["test", "//lib/a", "--explain"]);
    edited.exits(1).says("lib/a/lib.buri:1:10");
    assert_eq!(
        status(&edited, "build //lib/a"),
        "run",
        "{}",
        indent(&edited.all())
    );
}

/// Failing suites that shared a binary run in it again, and an edit to one of
/// them builds that one alone.
///
/// The passing suite in the batch has a cached verdict, so it is neither run
/// nor looked up.
#[test]
fn failing_suites_that_shared_a_binary_run_in_it_again() {
    let scratch = Scratch::repo("rerun-batch");
    for name in ["a", "b", "c"] {
        suite_package(&scratch, name, "");
    }
    scratch.write("lib/a/lib.buri", "export fn one(): Int { 2 }\n");
    scratch.write("lib/b/lib.buri", "export fn one(): Int { 3 }\n");

    let first = scratch.run(&["test", "//...", "--explain"]);
    if first.stderr.contains("test-run-unavailable") {
        first.exits(1);
        return;
    }
    first.exits(1);
    assert_eq!(rows(&first, "link").len(), 1, "{}", indent(&first.all()));

    let again = scratch.run(&["test", "//...", "--explain"]);
    again.exits(1);
    assert_eq!(
        (
            status(&again, "build //lib/a"),
            status(&again, "build //lib/b")
        ),
        ("cached".to_string(), "cached".to_string()),
        "{}",
        indent(&again.all())
    );
    assert_eq!(
        (
            status(&again, "test //lib/a"),
            status(&again, "test //lib/b"),
            status(&again, "test //lib/c")
        ),
        ("run".to_string(), "run".to_string(), "cached".to_string()),
        "{}",
        indent(&again.all())
    );
    assert!(rows(&again, "link").is_empty(), "{}", indent(&again.all()));
    assert_eq!(again.tests_passed(), 1, "{}", indent(&again.all()));
    assert_eq!(
        report(&again),
        report(&first),
        "the failures read differently the second time"
    );

    scratch.write("lib/a/lib.buri", "export fn one(): Int { 1 }\n");
    let edited = scratch.run(&["test", "//...", "--explain"]);
    edited.exits(1);
    assert_eq!(
        (
            status(&edited, "build //lib/a"),
            status(&edited, "build //lib/b")
        ),
        ("run".to_string(), "cached".to_string()),
        "{}",
        indent(&edited.all())
    );
    assert_eq!(edited.tests_passed(), 2, "{}", indent(&edited.all()));
    assert!(
        edited.stdout.contains("FAIL //lib/b") && !edited.stdout.contains("FAIL //lib/a"),
        "{}",
        indent(&edited.all())
    );
}

/// A failing JavaScript suite runs every time and is emitted once.
///
/// The second run has to run the suite and report the failure again, from the
/// bundle the first run emitted: `--explain` says the build was cached. An
/// edit builds it again, and the failure it reports is the edited one.
#[test]
fn a_failing_javascript_suite_runs_again_without_being_built_again() {
    let scratch = Scratch::repo("rerun-failing-js");
    suite_package(&scratch, "a", "");
    scratch.write(
        "lib/a/BUILD.buri",
        "library {\n  test {\n    sources: [\"test/a.buri\"]\n    backends: [JS]\n  }\n}\n",
    );
    scratch.write("lib/a/lib.buri", "export fn one(): Int { 2 }\n");

    let first = scratch.run(&["test", "//lib/a", "--explain"]);
    first.exits(1);
    assert_eq!(
        status(&first, "build //lib/a"),
        "run",
        "{}",
        indent(&first.all())
    );
    assert!(
        report(&first).contains("FAIL //lib/a"),
        "{}",
        indent(&first.all())
    );

    let again = scratch.run(&["test", "//lib/a", "--explain"]);
    again.exits(1);
    assert_eq!(
        (
            status(&again, "test //lib/a"),
            status(&again, "build //lib/a")
        ),
        ("run".to_string(), "cached".to_string()),
        "a failing suite was not run again from the bundle it already had:\n{}",
        indent(&again.all())
    );
    assert_eq!(
        report(&again),
        report(&first),
        "the failure read differently the second time"
    );

    scratch.write("lib/a/lib.buri", "export fn one(): Int { 3 }\n");
    let edited = scratch.run(&["test", "//lib/a", "--explain"]);
    edited.exits(1);
    assert_eq!(
        status(&edited, "build //lib/a"),
        "run",
        "{}",
        indent(&edited.all())
    );
    let actual = |run: &Run| {
        run.stdout.lines().find_map(|l| {
            l.trim()
                .strip_prefix("actual:")
                .map(|v| v.trim().to_string())
        })
    };
    assert_eq!(
        actual(&first).as_deref(),
        Some("2"),
        "{}",
        indent(&first.all())
    );
    assert_eq!(
        actual(&edited).as_deref(),
        Some("3"),
        "the edit was not built:\n{}",
        indent(&edited.all())
    );

    scratch.write("lib/a/lib.buri", "export fn one(): Int { 1 }\n");
    let fixed = scratch.run(&["test", "//lib/a", "--explain"]);
    fixed.ok();
    assert_eq!(fixed.tests_passed(), 1, "{}", indent(&fixed.all()));
    assert_eq!(
        status(&fixed, "build //lib/a"),
        "run",
        "{}",
        indent(&fixed.all())
    );

    // And a passing suite is what it always was: a cached verdict, and no
    // build to look up at all.
    let passing = scratch.run(&["test", "//lib/a", "--explain"]);
    passing.ok();
    assert_eq!(
        status(&passing, "test //lib/a"),
        "cached",
        "{}",
        indent(&passing.all())
    );
    assert!(
        rows(&passing, "build").is_empty(),
        "{}",
        indent(&passing.all())
    );
}

/// A package whose one suite paints a picture and compares it with the golden
/// in the package's own `test/__snapshots__`, which `buri test --update`
/// records.
fn painting_package(scratch: &Scratch, name: &str) {
    scratch.write(
        &format!("lib/{name}/BUILD.buri"),
        &format!("library {{\n  sources: []\n  test {{ sources: [\"test/{name}.buri\"] }}\n}}\n"),
    );
    scratch.write(
        &format!("lib/{name}/lib.buri"),
        "// The package is its suite and nothing else.\n",
    );
    scratch.write(
        &format!("lib/{name}/test/{name}.buri"),
        &format!(
            "from \"platform/effect\" import {{ Allocator, Ui }};\n\
             from \"platform/effect/testing\" import {{ alloc, headless, snapshot }};\n\
             from \"ui/node\" import * as ui;\n\
             \ntest \"the panel\" {{\n  \
               let ctx = context {{ Allocator: alloc(), Ui: headless() }};\n  \
               snapshot(\n    ctx,\n    \"panel\",\n    \
                 ui.text({{ content: .Const(\"{name}\"), headingLevel: .None, styles: .Some([]) }}),\n    \
                 .Hover,\n    [],\n  );\n}}\n"
        ),
    );
}

/// Suites share a binary wherever they paint.
///
/// Each suite runs in processes of its own, each handed that suite's snapshot
/// directory, so four suites, two of them painting into two packages, are one
/// binary and their shared code is compiled once. They used to be two, one
/// per painting package, and before that four, because one painting suite in
/// a batch sent every suite in it back to be compiled, linked and run on its
/// own.
///
/// The recording run is the one that links, and each golden lands in its own
/// package. The comparing run after it runs the same binary, because a golden
/// decides what a run does and not what it builds. Then an edit to one
/// package's picture fails only that suite.
#[test]
fn suites_that_paint_into_two_packages_share_a_binary() {
    let scratch = Scratch::repo("batch-paints");
    suite_package(&scratch, "a", "");
    suite_package(&scratch, "b", "");
    painting_package(&scratch, "one");
    painting_package(&scratch, "two");

    let recorded = scratch.run(&["test", "//...", "--update", "--explain"]);
    if recorded.stderr.contains("native-run-not-available") {
        recorded.exits(1);
        return;
    }
    recorded.ok();
    for name in ["one", "two"] {
        assert!(
            scratch
                .path(&format!("lib/{name}/test/__snapshots__/panel.png"))
                .is_file(),
            "//lib/{name} did not record its golden in its own package:\n{}",
            indent(&recorded.all())
        );
    }

    let links = rows(&recorded, "link");
    assert_eq!(
        links.len(),
        1,
        "four suites, two of them painting into two packages, took {} links rather than one:\n{}",
        links.len(),
        indent(&recorded.all())
    );

    let run = scratch.run(&["test", "//...", "--explain"]);
    run.ok();
    assert_eq!(
        run.tests_passed(),
        4,
        "a batched run lost a test:\n{}",
        indent(&run.all())
    );
    assert!(
        rows(&run, "link").is_empty(),
        "the goldens rebuilt a binary:\n{}",
        indent(&run.all())
    );

    scratch.edit(
        "lib/two/test/two.buri",
        ".Const(\"two\")",
        ".Const(\"three\")",
    );
    let edited = scratch.run(&["test", "//...", "--explain"]);
    edited.exits(1);
    assert!(
        edited.stdout.contains("FAIL //lib/two") && !edited.stdout.contains("FAIL //lib/one"),
        "an edit to one package's picture was not reported against that package alone:\n{}",
        indent(&edited.all())
    );
}

/// A batch whose code would not fit in one binary is split into several.
///
/// macOS cannot load an executable of about two gigabytes, so a batch that
/// grew that large failed every test in it. `BURI_TEST_BATCH_BYTES` is the most
/// code one batched binary may hold, and setting it lower than any one suite
/// needs leaves every suite a binary of its own. Each still passes, and each
/// is still its own `test` action.
#[test]
fn a_batch_too_large_for_one_binary_is_split() {
    let scratch = Scratch::repo("batch-split");
    suite_package(&scratch, "a", "");
    suite_package(&scratch, "b", "");
    suite_package(&scratch, "c", "");

    let run = scratch.run_with_env(
        &["test", "//...", "--explain"],
        &[("BURI_TEST_BATCH_BYTES", "1")],
    );
    if run.stderr.contains("native-run-not-available") {
        run.exits(1);
        return;
    }
    run.ok();
    assert_eq!(
        run.tests_passed(),
        3,
        "a split batch lost a test:\n{}",
        indent(&run.all())
    );
    assert_eq!(
        rows(&run, "test").len(),
        3,
        "a suite lost its own action:\n{}",
        indent(&run.all())
    );
    let links = rows(&run, "link");
    assert_eq!(
        links.len(),
        3,
        "three suites each too large to share took {} links rather than three:\n{}",
        links.len(),
        indent(&run.all())
    );

    // And under the default, the same three share one.
    let shared = Scratch::repo("batch-unsplit");
    suite_package(&shared, "a", "");
    suite_package(&shared, "b", "");
    suite_package(&shared, "c", "");
    let run = shared.run(&["test", "//...", "--explain"]);
    run.ok();
    assert_eq!(
        rows(&run, "link").len(),
        1,
        "three small suites did not share:\n{}",
        indent(&run.all())
    );
}

/// A test binary that cannot start is one failure, and is started once.
///
/// A binary the operating system refuses to load — macOS does this to one of
/// about two gigabytes, saying `Library not loaded: libSystem.B.dylib` — never
/// reaches its first test. The runner used to read that as the first test
/// dying, start the binary again at the second, and so on: a suite of three
/// tests was three launches and three failures, and a batch of a thousand was
/// a thousand. The report is now one failure against the suite, quoting what
/// the loader said, from one launch.
///
/// The binary is made unloadable by a C driver that links the real one and then
/// replaces it with a script that says what the loader says and aborts, and
/// counts its own launches in a file. It refuses `-###`, so the link runs
/// through it instead of calling the linker directly.
///
/// The driver forwards to the `CC` this suite was given, not to `cc`. On Linux
/// `cc` is often a gcc, which cannot take `--target=`, so the link would fall
/// back to the machine's `musl-gcc` and fail on a libgcc built for glibc.
#[cfg(unix)]
#[test]
fn a_test_binary_that_cannot_start_is_reported_once() {
    let real_cc = std::env::var("CC").unwrap_or_else(|_| String::from("cc"));
    let scratch = Scratch::repo("binary-cannot-start");
    scratch.write(
        "lib/a/BUILD.buri",
        "library {\n  test { sources: [\"test/a.buri\"] }\n}\n",
    );
    scratch.write("lib/a/lib.buri", "export fn one(): Int { 1 }\n");
    scratch.write(
        "lib/a/test/a.buri",
        "from \"//lib/a\" import { one };\n\
         from \"core/testing/assert\" import * as assert;\n\
         \ntest \"first\" { assert.equal(one(), 1); }\n\
         test \"second\" { assert.equal(one(), 1); }\n\
         test \"third\" { assert.equal(one(), 1); }\n",
    );
    let launches = scratch.path("launches");
    let driver = scratch.write_executable(
        "fake-cc",
        &format!(
            "#!/bin/sh\n\
             case \"$1\" in -###) exit 1 ;; esac\n\
             '{real_cc}' \"$@\" || exit $?\n\
             prev=\"\"\n\
             for a in \"$@\"; do\n  \
               if [ \"$prev\" = \"-o\" ] && [ \"$a\" = \"artifact\" ]; then\n    \
                 printf '#!/bin/sh\\necho launched >> {launches}\\n\
echo \"dyld[1]: Library not loaded: /usr/lib/libSystem.B.dylib\" >&2\\nkill -ABRT $$\\n' > artifact\n    \
                 chmod +x artifact\n  \
               fi\n  \
               prev=\"$a\"\n\
             done\n",
            launches = launches.display()
        ),
    );

    let run = scratch.run_with_env(
        &["test", "//lib/a"],
        &[
            &[("CC", driver.display().to_string().as_str()), LINKED][..],
            A_LINKER,
        ]
        .concat(),
    );
    if run.stderr.contains("native-run-not-available") {
        run.exits(1);
        return;
    }
    run.exits(1);
    run.says("could not start").says("Library not loaded");
    assert_eq!(
        run.all().matches("Library not loaded").count(),
        1,
        "one binary that could not start was reported more than once:\n{}",
        indent(&run.all())
    );
    let launched = std::fs::read_to_string(&launches).unwrap_or_default();
    assert_eq!(
        launched.lines().count(),
        1,
        "a binary that could not start was started {} times:\n{}",
        launched.lines().count(),
        indent(&run.all())
    );
}

/// The bytes under `dir` that are in no other file: the size of every file with
/// one name, so a hard link to a cache entry costs nothing.
#[cfg(unix)]
fn unshared_bytes(dir: &std::path::Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    let mut total = 0;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).unwrap();
        if meta.is_dir() {
            total += unshared_bytes(&path);
        } else if meta.nlink() == 1 {
            total += meta.len();
        }
    }
    total
}

/// A link directory holds no copy of what the cache already holds, and a
/// toolchain's link directories go when its cache entries do.
///
/// Every link used to write its own copy of the sixteen-megabyte runtime
/// archive and of every object into `.buri/link/<key>`, and nothing ever
/// removed one: a cold `buri test` of a repository of 82 suites wrote about
/// ten gigabytes, and one such repository's `.buri/link` reached 41 GB. The
/// objects and the archive are hard links to cache entries now, and the cache
/// drops the link directories with everything else when the toolchain changes.
#[cfg(unix)]
#[test]
fn a_link_directory_costs_no_more_disk_than_the_cache() {
    let scratch = Scratch::repo("link-directory-disk");
    suite_package(&scratch, "a", "");
    suite_package(&scratch, "b", "");

    let run = scratch.run_with_env(&["test", "//..."], &[LINKED]);
    if run.stderr.contains("native-run-not-available") {
        run.exits(1);
        return;
    }
    run.ok();
    let link = scratch.path(".buri/link");
    assert!(
        link.is_dir(),
        "a native run linked nothing:\n{}",
        indent(&run.all())
    );
    let unshared = unshared_bytes(&link);
    assert!(
        unshared < 64 * 1024,
        "the link directories hold {unshared} bytes the cache does not already hold"
    );

    // A directory a different toolchain left behind.
    scratch.write(
        ".buri/link/0000-left-by-another-toolchain/libburi_rt.a",
        "stale",
    );
    scratch.write(".buri/cache/.toolchain", "another toolchain");
    let again = scratch.run_with_env(&["test", "//..."], &[LINKED]);
    again.ok();
    assert_eq!(again.tests_passed(), 2);
    assert!(
        !scratch
            .path(".buri/link/0000-left-by-another-toolchain")
            .exists(),
        "a link directory outlived the toolchain that made it"
    );
}

// ---------------------------------------------------------------------------
// `buri lint`
// ---------------------------------------------------------------------------

/// A library package: the build file, the surface, and one source module.
fn library_package(scratch: &Scratch, path: &str, exports: &str, deps: &str, source: &str) {
    scratch.write(
        &format!("{path}/BUILD.buri"),
        &format!(
            "library {{\n    sources: [\"unit.buri\"]\n{deps}    visibility: [\"//visibility:public\"]\n}}\n"
        ),
    );
    scratch.write(
        &format!("{path}/lib.buri"),
        &format!("from \"//{path}/unit.buri\" export {{ {exports} }};\n"),
    );
    scratch.write(&format!("{path}/unit.buri"), source);
}

/// Three libraries: a leaf, a dependent of it, and a stranger to both.
fn three_libraries(name: &str) -> Scratch {
    let scratch = Scratch::repo(name);
    library_package(
        &scratch,
        "lib/money",
        "cents",
        "",
        "export fn cents(): I64 { 1 }\n",
    );
    library_package(
        &scratch,
        "lib/ledger",
        "total",
        "    dependencies: [\"//lib/money\"]\n",
        "from \"//lib/money\" import { cents };\n\nexport fn total(): I64 { cents() }\n",
    );
    library_package(
        &scratch,
        "lib/kit",
        "one",
        "",
        "export fn one(): I64 { 1 }\n",
    );
    scratch
}

/// The lint records are per target and keyed on the build graph, so a second
/// run over an untouched tree analyses nothing, and an edit reaches exactly the
/// targets whose closure holds the file that moved.
#[test]
fn a_lint_re_analyses_only_the_targets_an_edit_can_reach() {
    let scratch = three_libraries("lint-incremental");

    let first = scratch.run(&["lint", "//...", "--explain"]);
    first.ok();
    for label in ["//lib/money", "//lib/ledger", "//lib/kit"] {
        assert_eq!(
            status(&first, &format!("lint {label}")),
            "run",
            "{label} came from nowhere"
        );
    }

    let again = scratch.run(&["lint", "//...", "--explain"]);
    again.ok();
    for label in ["//lib/money", "//lib/ledger", "//lib/kit"] {
        assert_eq!(
            status(&again, &format!("lint {label}")),
            "cached",
            "{label} was analysed twice"
        );
    }

    scratch.write("lib/money/unit.buri", "export fn cents(): I64 { 2 }\n");
    let after = scratch.run(&["lint", "//...", "--explain"]);
    after.ok();
    assert_eq!(
        (
            status(&after, "lint //lib/money"),
            status(&after, "lint //lib/ledger"),
            status(&after, "lint //lib/kit")
        ),
        ("run".to_string(), "run".to_string(), "cached".to_string()),
        "the edit did not reach exactly the closures that hold it:\n{}",
        indent(&after.all())
    );

    // The key names *which* target under *which* graph; what a source edit
    // moves is the closure inside the record, so one target keeps one entry
    // however many times its sources are edited.
    assert_eq!(keys(&first), keys(&after), "a source edit moved a lint key");
    eprintln!("lint: incremental across invocations, one record per target");
}

/// `buri clean` drops the records with the rest of the cache: the run after it
/// is a cold one.
#[test]
fn clean_drops_the_lint_records() {
    let scratch = three_libraries("lint-clean");
    scratch.run(&["lint", "//..."]).ok();
    scratch
        .run(&["lint", "//...", "--explain"])
        .ok()
        .says("cached lint");

    scratch.run(&["clean"]).ok();
    assert!(
        !scratch.path(".buri/cache").exists(),
        "clean left the cache behind"
    );

    // And the run after it re-analyses everything, which is what makes the
    // directory being gone mean the records are.
    scratch
        .run(&["lint", "//...", "--explain"])
        .ok()
        .silent_about("cached lint");
}

/// A record this binary cannot read is a miss.
///
/// A record another toolchain wrote is unreachable rather than misread — its
/// key holds that toolchain's version, and this one never computes it — so what
/// is left to prove is that reaching a record which is not the shape this
/// version writes ends in re-analysis rather than in a wrong answer or a panic.
#[test]
fn a_lint_record_this_toolchain_cannot_read_is_a_miss() {
    let scratch = three_libraries("lint-garbled");
    scratch.write(
        "lib/kit/unit.buri",
        "from \"core/list\" import * as list;\n\nexport fn one(): I64 { 1 }\n",
    );
    let cold = scratch.run(&["lint", "//..."]);
    cold.exits(1).says("unused-import");

    let mut records = Vec::new();
    cache_files(&scratch.path(".buri/cache"), &mut records);
    assert!(!records.is_empty(), "the lint run wrote no records");
    for record in &records {
        std::fs::write(record, b"not a record any version of this format wrote").unwrap();
    }

    let warm = scratch.run(&["lint", "//..."]);
    assert_eq!(
        (warm.code, warm.stderr.clone()),
        (cold.code, cold.stderr.clone()),
        "an unreadable record changed what the command said"
    );
}

/// A lint of one target keeps what the last lint found for the others: the
/// run after it analyses none of them again.
#[test]
fn a_lint_of_one_target_keeps_the_others_records() {
    let scratch = three_libraries("lint-one-target");
    scratch.run(&["lint", "//..."]).ok();
    scratch.write("lib/kit/unit.buri", "export fn one(): I64 { 2 }\n");
    scratch.write("lib/money/unit.buri", "export fn cents(): I64 { 2 }\n");
    let one = scratch.run(&["lint", "//lib/kit", "--explain"]);
    one.ok();
    assert_eq!(status(&one, "lint //lib/kit"), "run");

    let all = scratch.run(&["lint", "//...", "--explain"]);
    all.ok();
    assert_eq!(
        (
            status(&all, "lint //lib/kit"),
            status(&all, "lint //lib/money"),
            status(&all, "lint //lib/ledger")
        ),
        ("cached".to_string(), "run".to_string(), "run".to_string()),
        "a lint of one target lost or kept the wrong records:\n{}",
        indent(&all.all())
    );
    let again = scratch.run(&["lint", "//...", "--explain"]);
    again.ok();
    for label in ["//lib/money", "//lib/ledger", "//lib/kit"] {
        assert_eq!(status(&again, &format!("lint {label}")), "cached");
    }
}

/// A record cut short or garbled, as a crash or a full disk leaves it, is a
/// miss: whatever is left of it, the warm run says what the cold one did.
#[test]
fn a_lint_record_cut_short_or_garbled_is_a_miss() {
    let scratch = three_libraries("lint-torn");
    scratch.write(
        "lib/kit/unit.buri",
        "from \"core/list\" import * as list;\n\nexport fn one(): I64 { 1 }\n",
    );
    let cold = scratch.run(&["lint", "//..."]);
    cold.exits(1).says("unused-import");

    let mut records = Vec::new();
    cache_files(&scratch.path(".buri/cache"), &mut records);
    assert!(!records.is_empty(), "the lint run wrote no records");
    let written: Vec<Vec<u8>> = records.iter().map(|r| std::fs::read(r).unwrap()).collect();
    for damage in ["cut in half", "one byte short", "one bit flipped"] {
        for (record, bytes) in records.iter().zip(&written) {
            let mut bytes = bytes.clone();
            let middle = bytes.len() / 2;
            match damage {
                "cut in half" => bytes.truncate(middle),
                "one byte short" => bytes.truncate(bytes.len() - 1),
                _ => bytes[middle] ^= 0x10,
            }
            std::fs::write(record, &bytes).unwrap();
        }
        let warm = scratch.run(&["lint", "//..."]);
        assert_eq!(
            (warm.code, warm.stderr.clone()),
            (cold.code, cold.stderr.clone()),
            "a record {damage} changed what the command said"
        );
    }
}

fn cache_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.is_dir() {
            cache_files(&path, out);
        } else if path
            .file_name()
            .is_some_and(|n| !n.to_string_lossy().starts_with('.'))
        {
            out.push(path);
        }
    }
}

/// `REPO.buri`'s `fail_on_finding` reaches a finding that came out of a record.
///
/// Promotion happens once, over the assembled report, rather than per target —
/// so a cached warning is promoted by the code that would have promoted a fresh
/// one. This is the test that says so out loud, because it is the one place a
/// per-target cache could plausibly have skipped a repository-wide rule.
#[test]
fn fail_on_finding_reaches_a_cached_finding() {
    let scratch = three_libraries("lint-promote");
    scratch.write("REPO.buri", "lint {\n    fail_on_finding: true\n}\n");
    scratch.write(
        "lib/kit/unit.buri",
        "from \"core/list\" import * as list;\n\nexport fn one(): I64 { 1 }\n",
    );

    let cold = scratch.run(&["lint", "//..."]);
    cold.exits(1).says("error: `list` is imported but not used");

    let warm = scratch.run(&["lint", "//...", "--explain"]);
    warm.exits(1);
    assert_eq!(
        status(&warm, "lint //lib/kit"),
        "cached",
        "the finding was not a cached one"
    );
    assert_eq!(
        warm.stderr, cold.stderr,
        "a cached finding was not promoted"
    );
}

// ---------------------------------------------------------------------------
// A generator's key
// ---------------------------------------------------------------------------

/// A repository whose generated code depends on three separate things.
///
/// `//tools/gen` writes one `export let` whose value is the number in its input
/// times a constant it imports from `//lib/factor`. So the generated module
/// moves when the input moves, when the tool's own source moves, and when the
/// *tool's dependency* moves — three edits reaching one artifact by three
/// routes. `//lib/other` is on none of them.
fn generated_repository(name: &str) -> Scratch {
    let scratch = Scratch::repo(name);
    scratch.write(
        "lib/factor/BUILD.buri",
        "library {\n    visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write("lib/factor/lib.buri", "export fn factor(): Int { 2 }\n");
    scratch.write(
        "tools/gen/BUILD.buri",
        "tool {\n    dependencies: [\"//lib/factor\"]\n\n    generate {}\n}\n",
    );
    scratch.write("tools/gen/tool.buri", GENERATOR);
    scratch.write(
        "lib/wire/BUILD.buri",
        "library {\n    generators: [{ tool: \"//tools/gen\", inputs: [\"units.txt\"] }]\n\n    \
         visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write("lib/wire/units.txt", "3\n");
    scratch.write(
        "lib/wire/lib.buri",
        "from \"//lib/wire/units\" export { width };\n",
    );
    scratch.write(
        "lib/other/BUILD.buri",
        "library {\n    visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write("lib/other/lib.buri", "export fn unrelated(): Int { 1 }\n");
    scratch.write(
        "cmd/app/BUILD.buri",
        "binary {\n    dependencies: [\"//lib/other\", \"//lib/wire\"]\n\n    \
         outputs: [{ platform: \"node\" }]\n}\n",
    );
    scratch.write(
        "cmd/app/main.buri",
        "from \"platform/effect\" import { Allocator, Stdout };\n\
         from \"node\" import { NodeHost };\n\
         from \"core/io\" import * as io;\n\
         from \"//lib/other\" import { unrelated };\n\
         from \"//lib/wire\" import { width };\n\n\
         export fn main(host: NodeHost): Result<(), Str> {\n  \
         let ctx = context { Allocator: host.alloc, Stdout: host.stdout };\n  \
         let _ = io.println(ctx, \"width=${width * unrelated()}\").ignore();\n  \
         .Ok(())\n\
         }\n",
    );
    scratch
}

/// The tool [`generated_repository`] runs: the input's number times the
/// constant `//lib/factor` exports.
const GENERATOR: &str = r#"from "core/buri/ast" import * as ast;
from "platform/effect" import { Allocator };
from "core/str" import * as str;
from "core/tool" import { Generated, GenerateRequest };
from "//lib/factor" import { factor };

export fn generate<C: Allocator>(ctx: C, request: GenerateRequest<Str>): Generated {
  let text = request.inputs.get(0).map(fn(i) => i.value).withDefault("0");
  let n = text.trim().toInt().withDefault(0) * factor();
  let source = str.format(ctx, "export let width: Int = ${n};\n");
  let modules = match (ast.parse(ctx, "", source)) {
    .Ok(parsed) => [("units", parsed)],
    .Err(_) => [],
  };
  Generated { modules: modules, diagnostics: [], needs: [] }
}
"#;

/// The programs the build has compiled tools to, one file per program key.
fn tool_programs(scratch: &Scratch) -> Vec<std::path::PathBuf> {
    let Ok(entries) = std::fs::read_dir(scratch.path(".buri/out/tools")) else {
        return Vec::new();
    };
    let mut out: Vec<std::path::PathBuf> =
        entries.filter_map(Result::ok).map(|e| e.path()).collect();
    out.sort();
    out
}

/// **Three routes to one generated module, and each edit takes exactly one.**
///
/// `generate`'s key is the tool plus the inputs. The tool is a *target*, so
/// "the tool" is its whole closure — and the half that is easy to leave out is
/// the tool's own dependency, which no file of the declaring rule mentions. An
/// edit there that did not move the key would serve a generated module written
/// by a program that no longer exists.
///
/// Each half has its negative twin, because a key that moves on everything
/// proves as little as one that moves on nothing. And every step ends with what
/// the program *prints*, so a key that moved without the artifact following it
/// fails here rather than looking right.
#[test]
fn a_generate_key_moves_with_the_input_the_tool_and_the_tools_own_dependency() {
    let scratch = generated_repository("explain-generate-keys");
    scratch.run(&["run", "//cmd/app"]).ok().says("width=6");
    let before = keys(scratch.run(&["build", "//...", "--explain"]).ok());

    // A library on no path to the generator. Its own compile moves; nothing
    // about generation does.
    scratch.edit("lib/other/lib.buri", "{ 1 }", "{ 1 + 0 }");
    let after = keys(scratch.run(&["build", "//...", "--explain"]).ok());
    assert_ne!(before["compile //lib/other"], after["compile //lib/other"]);
    assert_eq!(
        before["generate //lib/wire"], after["generate //lib/wire"],
        "an edit to a library the tool does not use re-ran the generator"
    );
    let tools = tool_programs(&scratch);
    assert_eq!(tools.len(), 1, "one tool, compiled once: {tools:?}");

    // The input. Generation moves; the tool does not.
    let before = after;
    scratch.write("lib/wire/units.txt", "5\n");
    let after = keys(scratch.run(&["build", "//...", "--explain"]).ok());
    assert_ne!(
        before["generate //lib/wire"], after["generate //lib/wire"],
        "editing an input did not move the generate key"
    );
    assert_eq!(
        tool_programs(&scratch),
        tools,
        "editing an input rebuilt the tool"
    );
    scratch.run(&["run", "//cmd/app"]).ok().says("width=10");

    // The tool's own source. Both move, and no source of `//lib/wire` was
    // touched.
    let before = after;
    scratch.edit("tools/gen/tool.buri", "* factor()", "* factor() + 1");
    let after = keys(scratch.run(&["build", "//...", "--explain"]).ok());
    assert_ne!(
        tool_programs(&scratch),
        tools,
        "editing the tool did not rebuild it"
    );
    assert_ne!(
        before["generate //lib/wire"], after["generate //lib/wire"],
        "editing the tool did not move the generate key"
    );
    scratch.run(&["run", "//cmd/app"]).ok().says("width=11");

    // The tool's *dependency*, which is the half a key built from the tool's
    // own bytes would miss.
    let before = after;
    scratch.edit("lib/factor/lib.buri", "{ 2 }", "{ 3 }");
    let after = keys(scratch.run(&["build", "//...", "--explain"]).ok());
    assert_ne!(
        before["generate //lib/wire"], after["generate //lib/wire"],
        "editing a library the tool is built from did not move the generate key"
    );
    scratch.run(&["run", "//cmd/app"]).ok().says("width=16");
}

// ---------------------------------------------------------------------------
// Byte-identical across the four edit classes
// ---------------------------------------------------------------------------

/// The base a `middle::rc` / `lower` change is measured against: a program with
/// a type, a helper the caller hands a value it keeps, and a `main` that prints
/// what the helper computes — enough that the whole-program ownership analysis
/// and the per-function lowering both have work to do.
fn edit_base() -> &'static str {
    r#"from "platform/effect" import { Allocator, Stdout };
from "node" import { NodeHost };
from "core/io" import * as io;

struct Point { x: Int, y: Int }

fn scale(p: Point, k: Int): Int { p.x * k + p.y }

fn answer(): Int { scale(Point { x: 3, y: 4 }, 2) }

export fn main(host: NodeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, "answer=${answer()}").ignore();
  .Ok(())
}
"#
}

/// Seeds the cache with `before`, applies `after`, and asserts the artifact an
/// incremental build produces is the artifact a full `--force` rebuild does.
///
/// The claim these tests share — the one a redundant whole-program pass removed
/// or a parallel loop reordered would break — is that the two are
/// **byte-identical**. `--force` re-runs every action from cold, so its
/// artifact is the ground truth; the incremental one has to match it exactly,
/// edit for edit. See `blog/dev-mode-compilation-speed.md`, finding 5.
fn incremental_vs_force(name: &str, before: &str, after: &str) {
    assert_ne!(
        before, after,
        "{name}: the edit changed nothing, so it proves nothing"
    );

    let scratch = Scratch::repo(name);
    scratch.binary_package("cmd/app", before);
    scratch.run(&["build", "//cmd/app"]).ok();

    scratch.write("cmd/app/main.buri", after);
    scratch.run(&["build", "//cmd/app"]).ok();
    let incremental =
        std::fs::read(scratch.artifact("cmd/app")).expect("the incremental build left an artifact");

    scratch.run(&["build", "//cmd/app", "--force"]).ok();
    let forced =
        std::fs::read(scratch.artifact("cmd/app")).expect("the --force build left an artifact");

    assert_eq!(
        incremental, forced,
        "{name}: the incrementally rebuilt artifact is not byte-identical to a --force rebuild"
    );
    assert!(!incremental.is_empty(), "{name}: the artifact is empty");
}

/// A function-body edit: the same signatures, one expression changed. The unit
/// it lands in re-emits; everything else is served from the cache, and the
/// result is the artifact a cold build would have produced.
#[test]
fn a_function_body_edit_rebuilds_to_the_force_artifact() {
    let after = edit_base().replace("p.x * k + p.y", "p.x * k - p.y");
    incremental_vs_force("edit-body", edit_base(), &after);
}

/// An added function, reached from `answer`, so it is not dead-code-eliminated.
/// A new declaration shifts nothing a content-addressed cache keys on that the
/// force build does not shift too.
#[test]
fn an_added_function_rebuilds_to_the_force_artifact() {
    let after = edit_base().replace(
        "fn answer(): Int { scale(Point { x: 3, y: 4 }, 2) }",
        "fn twice(n: Int): Int { n + n }\n\n\
         fn answer(): Int { scale(Point { x: 3, y: 4 }, 2) + twice(5) }",
    );
    incremental_vs_force("edit-add-fn", edit_base(), &after);
}

/// An added type, constructed and read, so it reaches the type table the
/// lowering interns. The interner meets it wherever the function order puts it,
/// and the force build has to intern it in the same place.
#[test]
fn an_added_type_rebuilds_to_the_force_artifact() {
    let after = edit_base().replace(
        "fn answer(): Int { scale(Point { x: 3, y: 4 }, 2) }",
        "struct Tag { id: Int }\n\n\
         fn answer(): Int { let t = Tag { id: 7 }; scale(Point { x: 3, y: 4 }, 2) + t.id }",
    );
    incremental_vs_force("edit-add-type", edit_base(), &after);
}

/// A signature edit: a parameter added to `scale`, and its one call site
/// updated. The ownership row and the lowered signature both move, and the
/// incremental artifact has to be the force build's.
#[test]
fn a_signature_edit_rebuilds_to_the_force_artifact() {
    let after = edit_base()
        .replace(
            "fn scale(p: Point, k: Int): Int { p.x * k + p.y }",
            "fn scale(p: Point, k: Int, b: Int): Int { p.x * k + p.y + b }",
        )
        .replace(
            "scale(Point { x: 3, y: 4 }, 2)",
            "scale(Point { x: 3, y: 4 }, 2, 1)",
        );
    incremental_vs_force("edit-signature", edit_base(), &after);
}

// ---------------------------------------------------------------------------
// A test binary's own two cache correctness holes
// ---------------------------------------------------------------------------

/// Removing a `test` from a suite must relink the binary from scratch, never
/// serve a stale object whose entry still calls a test that no longer exists.
///
/// A test binary has no `main`: the backend synthesises an entry — the program
/// entry point and one `test$N` door per test — and emits the whole of it into
/// the unit that holds the *first* test's function. That unit's `codegen` key
/// was a hash of the functions it rendered, and the entry is not one of them, so
/// removing a test whose function lives in *another* unit left the entry unit's
/// key unchanged. The cache served its stale object, and the link failed on the
/// `test$N` of the test that was gone — and kept failing, `--force` included,
/// until `buri clean` (buri-lang/buri#175).
///
/// Two test sources, so the entry and the removed test are in different units,
/// which is the whole of what the bug needs. The assertion is behaviour: the
/// re-run links and passes on a plain `buri test`, with one fewer test and no
/// `buri clean` between them.
#[test]
fn removing_a_test_relinks_the_binary() {
    let scratch = Scratch::repo("removed-test-relink");
    scratch.write(
        "lib/suite/BUILD.buri",
        "library {\n    sources: [\"s.buri\"]\n\n    test {\n        sources: \
         [\"test/alpha.buri\", \"test/beta.buri\"]\n    }\n}\n",
    );
    scratch.write(
        "lib/suite/lib.buri",
        "from \"//lib/suite/s.buri\" export { two };\n",
    );
    scratch.write("lib/suite/s.buri", "export fn two(): I64 { 2 }\n");
    // The entry lands in this source's unit, because it holds the first test.
    scratch.write(
        "lib/suite/test/alpha.buri",
        "from \"//lib/suite\" import { two };\n\
         from \"core/testing/assert\" import * as assert;\n\n\
         test \"alpha one\" { assert.equal(two(), 2); }\n",
    );
    let beta = |extra: &str| {
        format!(
            "from \"//lib/suite\" import {{ two }};\n\
             from \"core/testing/assert\" import * as assert;\n\n\
             test \"beta one\" {{ assert.equal(two() + two(), 4); }}\n{extra}"
        )
    };
    scratch.write(
        "lib/suite/test/beta.buri",
        &beta("test \"beta two\" { assert.equal(two() * two(), 4); }\n"),
    );

    let first = scratch.run(&["test", "//lib/suite"]);
    first.ok();
    assert_eq!(
        first.tests_passed(),
        3,
        "the suite did not run:\n{}",
        indent(&first.all())
    );

    // The removed test's function is in `beta.buri`; `alpha.buri`'s own
    // functions do not change, so its object — the one carrying the entry — was
    // served from the cache and its entry still called the gone test's `test$N`.
    scratch.write("lib/suite/test/beta.buri", &beta(""));
    let again = scratch.run(&["test", "//lib/suite"]);
    again.ok();
    assert_eq!(
        again.tests_passed(),
        2,
        "removing a test left a stale object linked, or failed to relink:\n{}",
        indent(&again.all())
    );
}

/// `--update` records goldens; a comparing run must never be served the verdict
/// a recording run left, because a recording run compared nothing.
///
/// `--update` paints each snapshot and writes it as the golden instead of
/// comparing, so it always "passes": the verdict proves a file was written, not
/// that the golden on disk is what a comparing run would paint now. It shared a
/// cache key with a comparing run, so the pass it wrote stood in for a
/// comparison — a plain `buri test` after an `--update` was served that verdict
/// and never looked at the goldens (buri-lang/buri#174). The action key now
/// carries the flag, so a recording run and a comparing run are cached apart and
/// neither is served the other's.
///
/// The proof is behaviour: record the goldens with nothing cached before them —
/// so the only thing that could populate a comparing run's key is this recording
/// run, if it shared one — then replace a golden on disk with bytes the suite
/// does not paint. The next plain `buri test` must catch the mismatch rather
/// than report the recording run's pass.
#[test]
fn a_comparing_run_is_not_served_an_update_runs_verdict() {
    let source = tests_dir().join("repositories/ui/sweep_layout_box/repo");
    let scratch = Scratch::copy_of("update-not-a-comparison", &source);

    scratch.run(&["test", "//lib/scenes", "--update"]).ok();

    // A golden that no longer matches what the suite paints: `box-width` is a
    // different picture from `box-padding`.
    let snapshots = "lib/scenes/test/__snapshots__";
    std::fs::copy(
        scratch.path(&format!("{snapshots}/box-width.png")),
        scratch.path(&format!("{snapshots}/box-padding.png")),
    )
    .expect("overwriting a golden with a different one");

    let compared = scratch.run(&["test", "//lib/scenes"]);
    compared.exits(1);
    assert!(
        compared.tests_passed() < 7,
        "a comparing run was served the recording run's verdict and never \
         compared against the goldens on disk:\n{}",
        indent(&compared.all())
    );
}

/// A suite's verdict depends on the goldens it compares against, so a cached
/// pass must not outlive an edit to one.
///
/// The goldens in a package's `test/__snapshots__` were in no key: editing or
/// deleting one left the suite's key where it was, and the next plain run was
/// served the pass from before the edit. Each step below changes only the
/// golden on disk and checks that the suite runs again, and that its verdict is
/// the one the golden now gives. A file that is not a golden changes nothing.
#[test]
fn a_cached_pass_does_not_outlive_an_edit_to_its_golden() {
    let scratch = Scratch::repo("golden-in-test-key");
    painting_package(&scratch, "pic");
    // Paints a different word, so its golden is a picture `//lib/pic` does
    // not paint.
    painting_package(&scratch, "decoy");

    let recorded = scratch.run(&["test", "//...", "--update"]);
    if recorded.stderr.contains("native-run-not-available") {
        recorded.exits(1);
        return;
    }
    recorded.ok();
    let golden = "lib/pic/test/__snapshots__/panel.png";
    let original = std::fs::read(scratch.path(golden)).expect("the recorded golden");

    scratch.run(&["test", "//lib/pic"]).ok();
    let warm = scratch.run(&["test", "//lib/pic", "--explain"]);
    warm.ok();
    assert_eq!(
        status(&warm, "test //lib/pic"),
        "cached",
        "{}",
        indent(&warm.all())
    );

    // Not goldens: a note beside them, and a file elsewhere in the package.
    scratch.write("lib/pic/test/__snapshots__/NOTES.txt", "not a golden\n");
    scratch.write("lib/pic/NOTES.txt", "not a golden either\n");
    let unrelated = scratch.run(&["test", "//lib/pic", "--explain"]);
    unrelated.ok();
    assert_eq!(
        status(&unrelated, "test //lib/pic"),
        "cached",
        "a file that is not a golden re-ran the suite:\n{}",
        indent(&unrelated.all())
    );

    // Edited: the golden now holds a different picture.
    std::fs::copy(
        scratch.path("lib/decoy/test/__snapshots__/panel.png"),
        scratch.path(golden),
    )
    .expect("overwriting the golden");
    let edited = scratch.run(&["test", "//lib/pic", "--explain"]);
    assert_eq!(
        status(&edited, "test //lib/pic"),
        "run",
        "an edited golden was served a cached verdict:\n{}",
        indent(&edited.all())
    );
    edited.exits(1);
    assert!(
        edited.all().contains("the snapshot \"panel\" changed"),
        "the edited golden did not fail the suite:\n{}",
        indent(&edited.all())
    );

    // Restored, so the suite passes and is cached again.
    std::fs::write(scratch.path(golden), &original).expect("restoring the golden");
    scratch.run(&["test", "//lib/pic"]).ok();

    // Deleted: there is nothing to compare against.
    std::fs::remove_file(scratch.path(golden)).expect("deleting the golden");
    let deleted = scratch.run(&["test", "//lib/pic", "--explain"]);
    assert_eq!(
        status(&deleted, "test //lib/pic"),
        "run",
        "a deleted golden was served a cached verdict:\n{}",
        indent(&deleted.all())
    );
    deleted.exits(1);
    assert!(
        deleted.all().contains("no snapshot for \"panel\""),
        "the deleted golden did not fail the suite:\n{}",
        indent(&deleted.all())
    );

    // Added back: the suite compares against it and passes.
    std::fs::write(scratch.path(golden), &original).expect("adding the golden");
    let added = scratch.run(&["test", "//lib/pic"]);
    added.ok();
    assert_eq!(added.tests_passed(), 1, "{}", indent(&added.all()));
}

/// A plain `buri test` must never serve a cached pass over content that
/// currently fails — the worst thing a cache can be is not slow but wrong.
///
/// The window this guards is the one an agent spends iterating on a suite: a
/// batched suite (`test.sources` with several files in one binary) is edited
/// over and over, and a plain `buri test` is the gate between edits. A stale
/// verdict served there reports green while the suite has already regressed
/// (buri-lang/buri#185).
///
/// The assertion is on behaviour, never on the transcript: after every
/// falsifying edit a plain run — no `--force` — must exit non-zero, from each
/// of the directions a suite's key can move. A `run` line with a stale verdict
/// behind it would satisfy a test that only read `--explain`.
///
/// Two shapes of "batched", because both were named in the report: several
/// files in one suite's `test.sources`, and several sibling suites the CLI
/// links into one binary for a `//...` run.
#[test]
fn a_plain_run_never_serves_a_cached_pass_over_failing_content() {
    // --- One suite, several files in its `test.sources`. ---
    let s = Scratch::repo("batched-suite-staleness");
    s.write(
        "lib/formula/BUILD.buri",
        "library {\n    sources: [\"math.buri\"]\n    visibility: [\"//...\"]\n\n    test {\n        sources: [\"test/structure.buri\", \"test/autocomplete.buri\", \"test/editor.buri\"]\n    }\n}\n",
    );
    s.write(
        "lib/formula/lib.buri",
        "from \"//lib/formula/math.buri\" export { addOne, double, square, negate, half };\n",
    );
    s.write(
        "lib/formula/math.buri",
        "export fn addOne(x: I64): I64 { x + 1 }\nexport fn double(x: I64): I64 { x * 2 }\n\
         export fn square(x: I64): I64 { x * x }\nexport fn negate(x: I64): I64 { 0 - x }\n\
         export fn half(x: I64): I64 { x / 2 }\n",
    );
    s.write(
        "lib/formula/test/structure.buri",
        "from \"core/testing/assert\" import * as assert;\nfrom \"//lib/formula\" import { addOne, double };\n\n\
         test \"adds one to zero\" { assert.equal(addOne(0), 1); }\n\
         test \"doubles three\" { assert.equal(double(3), 6); }\n\
         test \"adds one to five\" { assert.equal(addOne(5), 6); }\n",
    );
    s.write(
        "lib/formula/test/autocomplete.buri",
        "from \"core/testing/assert\" import * as assert;\nfrom \"//lib/formula\" import { square, negate };\n\n\
         test \"squares four\" { assert.equal(square(4), 16); }\n\
         test \"negates zero\" { assert.equal(negate(0), 0); }\n",
    );
    s.write(
        "lib/formula/test/editor.buri",
        "from \"core/testing/assert\" import * as assert;\nfrom \"//lib/formula\" import { half };\n\n\
         test \"halves ten\" { assert.equal(half(10), 5); }\n",
    );

    // Green, and cached on the repeat — the state the report started from.
    s.run(&["test", "//lib/formula"]).ok();
    let cached = s.run(&["test", "//lib/formula"]);
    cached.ok();
    assert!(
        cached.stdout.contains("cached)"),
        "an unchanged batched suite did not report as cached:\n{}",
        indent(&cached.all())
    );

    // A falsifying edit to each file in turn, reverted between, so the run that
    // catches it is a plain one served over a cache that held green a moment
    // before.
    for (file, from, to) in [
        (
            "lib/formula/test/editor.buri",
            "assert.equal(half(10), 5)",
            "assert.equal(half(10), 6)",
        ),
        (
            "lib/formula/test/structure.buri",
            "assert.equal(addOne(5), 6)",
            "assert.equal(addOne(5), 7)",
        ),
        (
            "lib/formula/test/autocomplete.buri",
            "assert.equal(square(4), 16)",
            "assert.equal(square(4), 17)",
        ),
    ] {
        s.edit(file, from, to);
        let run = s.run(&["test", "//lib/formula"]);
        run.exits(1);
        assert!(
            run.tests_passed() < 6,
            "a plain run served a stale pass over a failing edit to {file}:\n{}",
            indent(&run.all())
        );
        s.edit(file, to, from);
        s.run(&["test", "//lib/formula"]).ok();
    }

    // And the other direction: the library under test starts answering
    // something else, with no test file touched at all.
    s.write(
        "lib/formula/math.buri",
        "export fn addOne(x: I64): I64 { x + 2 }\nexport fn double(x: I64): I64 { x * 2 }\n\
         export fn square(x: I64): I64 { x * x }\nexport fn negate(x: I64): I64 { 0 - x }\n\
         export fn half(x: I64): I64 { x / 2 }\n",
    );
    s.run(&["test", "//lib/formula"]).exits(1);

    // --- Several sibling suites the CLI batches into one binary for `//...`. ---
    let b = Scratch::repo("batched-siblings-staleness");
    for pkg in ["one", "two"] {
        b.write(
            &format!("lib/{pkg}/BUILD.buri"),
            "library {\n    sources: [\"m.buri\"]\n    visibility: [\"//...\"]\n\n    test {\n        \
             sources: [\"test/t.buri\"]\n    }\n}\n",
        );
        b.write(
            &format!("lib/{pkg}/lib.buri"),
            &format!("from \"//lib/{pkg}/m.buri\" export {{ f }};\n"),
        );
        b.write(
            &format!("lib/{pkg}/m.buri"),
            "export fn f(x: I64): I64 { x + 1 }\n",
        );
        b.write(
            &format!("lib/{pkg}/test/t.buri"),
            &format!(
                "from \"core/testing/assert\" import * as assert;\nfrom \"//lib/{pkg}\" import {{ f }};\n\n\
                 test \"f adds one {pkg}\" {{ assert.equal(f(1), 2); }}\n\
                 test \"f adds one again {pkg}\" {{ assert.equal(f(2), 3); }}\n"
            ),
        );
    }
    b.run(&["test", "//..."]).ok();
    b.run(&["test", "//..."]).ok();
    // Falsify one batched member's test source, and the other member's library.
    b.edit(
        "lib/one/test/t.buri",
        "assert.equal(f(1), 2)",
        "assert.equal(f(1), 99)",
    );
    b.run(&["test", "//..."]).exits(1);
    b.write("lib/two/m.buri", "export fn f(x: I64): I64 { x + 5 }\n");
    b.run(&["test", "//..."]).exits(1);
}

/// A `--filter`ed test run must run, not trip an internal compiler error.
///
/// Narrowing a `buri test` gate with `--filter` is how an agent iterates on one
/// failing case, so a toolchain that crashes on the filtered compilation path
/// blocks the workflow with a bug of its own rather than with the code under
/// test (buri-lang/buri#186). The reported crash was a duplicate `Str.compare`
/// symbol in a suite that derives `Ordered` over a `Str` field — `Str.compare`
/// being reached both inherently and through the derived conformance — under a
/// filter that keeps only some of the suite's tests. The program legitimately
/// held several `Str.compare` intrinsic functions under one symbol (one per
/// suite in the batch), which `one_symbol_per_function` excludes because an
/// intrinsic defines nothing; dead-code elimination then turned the copies the
/// filter left unreached into `Unbuilt` abort bodies, and two of those under
/// one symbol tripped the check. A dropped function now has no body at all,
/// so the check leaves it out, and `dce`'s
/// `two_dropped_copies_of_one_intrinsic_do_not_share_a_symbol` is the
/// unit-level guard on the same fix.
///
/// The assertion is user-visible: every filtered shape reports a test summary
/// and none prints "internal compiler error". Both batch shapes the report
/// named are exercised — several files in one suite's `test.sources`, and
/// several sibling suites the CLI links into one binary for `//...` — each
/// with and without `--force`, since the crash was reported for the filter
/// alone as well as for `--force --filter`.
#[test]
fn a_filtered_run_over_a_derived_ordered_suite_runs_rather_than_ices() {
    let s = Scratch::repo("filtered-derive-run");
    // Two sibling packages, each deriving Ordered over a Str field and each
    // using Str.compare inherently as well, so `//...` batches them.
    for pkg in ["alpha", "beta"] {
        s.write(
            &format!("lib/{pkg}/BUILD.buri"),
            "library {\n    sources: [\"math.buri\"]\n    visibility: [\"//...\"]\n\n    test {\n        \
             sources: [\"test/a.buri\", \"test/b.buri\"]\n    }\n}\n",
        );
        s.write(
            &format!("lib/{pkg}/lib.buri"),
            &format!("from \"//lib/{pkg}/math.buri\" export {{ Row, mk }};\n"),
        );
        s.write(
            &format!("lib/{pkg}/math.buri"),
            "from \"core/order\" import { Order };\n\nexport struct Row { rank: Int, label: Str }\n\
             derive Equal, Ordered for Row;\n\nexport fn mk(rank: Int, label: Str): Row { Row { rank: rank, label: label } }\n",
        );
        s.write(
            &format!("lib/{pkg}/test/a.buri"),
            &format!(
                "from \"core/testing/assert\" import * as assert;\nfrom \"//lib/{pkg}\" import {{ Row, mk }};\n\
                 from \"core/order\" import {{ Order }};\n\n\
                 test \"inherent labels compare {pkg}\" {{ assert.isTrue(\"a\".compare(\"b\") == Order.Less); }}\n\
                 test \"the closer typed literal {pkg}\" {{ assert.isTrue(mk(1, \"a\").compare(mk(1, \"b\")) == Order.Less); }}\n"
            ),
        );
        s.write(
            &format!("lib/{pkg}/test/b.buri"),
            &format!(
                "from \"core/testing/assert\" import * as assert;\nfrom \"//lib/{pkg}\" import {{ Row, mk }};\n\
                 from \"core/order\" import {{ Order }};\n\n\
                 test \"rows equal {pkg}\" {{ assert.equal(mk(1, \"a\"), mk(1, \"a\")); }}\n\
                 test \"the closer typed cursor {pkg}\" {{ assert.isTrue(mk(2, \"z\").compare(mk(2, \"z\")) == Order.Equal); }}\n"
            ),
        );
    }

    let shapes: &[&[&str]] = &[
        &["test", "//lib/alpha"],
        &["test", "//lib/alpha", "--filter=closer typed"],
        &["test", "//lib/alpha", "--force", "--filter=closer typed"],
        &["test", "//..."],
        &["test", "//...", "--filter=closer typed"],
        &["test", "//...", "--force", "--filter=closer typed"],
    ];
    for shape in shapes {
        let r = s.run(shape);
        assert!(
            !r.all().contains("internal compiler error"),
            "`buri {}` tripped an internal compiler error instead of running:\n{}",
            shape.join(" "),
            indent(&r.all())
        );
        // It ran: a test summary, not a crash. A filter that keeps some tests
        // reports the rest as skipped.
        assert!(
            r.all().contains(" passed, "),
            "`buri {}` produced no test summary:\n{}",
            shape.join(" "),
            indent(&r.all())
        );
    }
}

/// A binary package whose `main` builds a context, with `extra` above it.
fn binary_package(scratch: &Scratch, path: &str, extra: &str) {
    scratch.write(
        &format!("{path}/BUILD.buri"),
        "binary {\n    outputs: [\n        { platform: \"node\" },\n    ]\n}\n",
    );
    scratch.write(
        &format!("{path}/main.buri"),
        &format!(
            "from \"platform/effect\" import {{ Allocator, Stdout }};\n\
             from \"node\" import {{ NodeHost }};\n\
             from \"core/io\" import * as io;\n\n{extra}\
             export fn main(host: NodeHost): Result<(), Str> {{\n    \
             let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};\n    \
             let _ = io.println(ctx, \"hi\").ignore();\n    .Ok(())\n}}\n"
        ),
    );
}

/// Two binaries linted in one run each build their context in their own
/// `main`, which is where a context belongs, and a context built anywhere else
/// is still refused.
#[test]
fn each_binary_in_one_lint_builds_its_context_in_its_own_main() {
    let scratch = Scratch::repo("lint-two-binaries");
    binary_package(&scratch, "cmd/a", "");
    binary_package(
        &scratch,
        "cmd/b",
        "fn helper(host: NodeHost): Int {\n    \
         let ctx = context { Allocator: host.alloc, Stdout: host.stdout };\n    1\n}\n\n",
    );
    let run = scratch.run(&["lint", "//..."]);
    let all = run.all();
    // Where each `misplaced-context` points: the `-->` line under it.
    let lines: Vec<&str> = all.lines().collect();
    let refused: Vec<&str> = lines
        .windows(2)
        .filter(|w| w[0].contains("[misplaced-context]"))
        .filter_map(|w| w[1].trim().strip_prefix("--> "))
        .collect();
    assert_eq!(
        refused,
        ["cmd/b/main.buri:6:15"],
        "only the context built outside `main` is refused:\n{}",
        indent(&all)
    );
}

/// An edit inside a token longer than 127 bytes re-runs the suite that reads
/// it.
#[test]
fn an_edit_inside_a_long_literal_re_runs_its_suite() {
    let scratch = Scratch::repo("explain-long-literal");
    scratch.write(
        "lib/long/BUILD.buri",
        "library {\n    test {\n        sources: [\"test/long.buri\"]\n    }\n}\n",
    );
    let long = "a".repeat(300);
    scratch.write(
        "lib/long/lib.buri",
        &format!("export fn long(): Str {{\n    \"{long}\"\n}}\n"),
    );
    scratch.write(
        "lib/long/test/long.buri",
        &format!(
            "from \"core/testing/assert\" import * as assert;\n\
             from \"//lib/long\" import {{ long }};\n\n\
             test \"long\" {{\n    assert.equal(long(), \"{long}\");\n}}\n"
        ),
    );
    let first = scratch.run(&["test", "//lib/long"]);
    first.ok();
    assert_eq!(first.tests_passed(), 1, "{}", indent(&first.all()));

    scratch.edit("lib/long/lib.buri", "aaaa", "abaa");
    let edited = scratch.run(&["test", "//lib/long", "--explain"]);
    edited.exits(1);
    assert_eq!(status(&edited, "test //lib/long"), "run");
}

/// Two packages may each hold a file at the same path inside them. A suite
/// reaching both sees each one's own code, before and after an edit to one.
#[test]
fn like_named_files_in_two_packages_stay_apart() {
    let scratch = Scratch::repo("like-named-files");
    for (package, deps) in [("a", "    dependencies: [\"//lib/b\"]\n"), ("b", "")] {
        scratch.write(
            &format!("lib/{package}/BUILD.buri"),
            &format!(
                "library {{\n    sources: [\"src/util/m.buri\"]\n{deps}    \
                 visibility: [\"//visibility:public\"]\n\n    \
                 test {{\n        sources: [\"test/t.buri\"]\n    }}\n}}\n"
            ),
        );
        scratch.write(
            &format!("lib/{package}/lib.buri"),
            &format!(
                "from \"//lib/{package}/src/util/m.buri\" import {{ value }};\n\n\
                 export fn {package}(): Int {{\n    value()\n}}\n"
            ),
        );
    }
    let value = |package: &str, n: i32| {
        scratch.write(
            &format!("lib/{package}/src/util/m.buri"),
            &format!("export fn value(): Int {{\n    {n}\n}}\n"),
        )
    };
    scratch.write(
        "lib/a/test/t.buri",
        "from \"core/testing/assert\" import * as assert;\n\
         from \"//lib/a\" import { a };\n\
         from \"//lib/b\" import { b };\n\n\
         test \"t\" {\n    assert.equal(a() * 10 + b(), 12);\n}\n",
    );
    scratch.write(
        "lib/b/test/t.buri",
        "from \"core/testing/assert\" import * as assert;\n\
         from \"//lib/b\" import { b };\n\n\
         test \"t\" {\n    assert.equal(b(), b());\n}\n",
    );
    for (a, b, passes) in [
        (1, 2, true),
        (1, 3, false),
        (1, 2, true),
        (4, 2, false),
        (1, 2, true),
    ] {
        value("a", a);
        value("b", b);
        let run = scratch.run(&["test", "//lib/a"]);
        if passes {
            run.ok();
        } else {
            run.exits(1).silent_about("cached");
        }
    }
}
