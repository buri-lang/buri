//! What an edit that changes no behaviour may cost the edit-build-test loop.
//!
//! Each test edits a source under a native program or a test suite, then reads
//! what the next `buri build` or `buri test` did off its `BURI_PROFILE=1`
//! counts: modules loaded, bodies lowered, objects compiled, suites built and
//! reused. Counts, not times, so no load can move them.
use crate::harness::hang::Capped;
use crate::harness::*;

/// The count on a `BURI_PROFILE=1` report's `<work> <n>` line.
fn count(run: &Run, work: &str) -> u64 {
    let report = run.all();
    let count = report
        .lines()
        .find_map(|l| l.strip_prefix(work)?.strip_prefix(' '))
        .unwrap_or_else(|| panic!("no `{work}` in:\n{}", indent(&report)));
    count.trim().parse().unwrap()
}

/// The bytes of program text the keys of `run` lexed a source for: none at
/// all when the report has no such line.
fn keyed(run: &Run) -> u64 {
    let report = run.all();
    report
        .lines()
        .find_map(|l| l.strip_prefix("program bytes keyed ")?.trim().parse().ok())
        .unwrap_or(0)
}

/// This machine's `variant` for a native output.
fn host_variant() -> String {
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
    format!("{os}-{arch}")
}

/// `//lib/base`'s source: a documented `base()` answering 20, then `above`
/// lines before a `bump` whose add overflows.
fn base(doc: &str, above: &str, after: &str) -> String {
    format!(
        "/// {doc}\nexport fn base(): Int {{\n    20{after}\n}}\n{above}\n\
         export fn bump(a: Int): Int {{ a + 1 }}\n"
    )
}

/// A repository with `//lib/base`, its suite, a suite of `//lib/user` over
/// it, a native binary `//cmd/app` printing `base()` and `user()` and then
/// overflowing in `bump`, and `//cmd/web`, the same under Node.
fn repo(name: &str) -> Scratch {
    let scratch = Scratch::repo(name);
    scratch.write(
        "lib/base/BUILD.buri",
        "library {\n    visibility: [\"//...\"]\n    test {\n        sources: [\"test/base.buri\"]\n    }\n}\n",
    );
    scratch.write("lib/base/lib.buri", &base("Where values start.", "", ""));
    scratch.write(
        "lib/base/test/base.buri",
        "from \"//lib/base\" import { base };\nfrom \"core/testing/assert\" import * as assert;\n\n\
         test \"base\" {\n    assert.equal(base(), 20);\n}\n",
    );
    scratch.write(
        "lib/user/BUILD.buri",
        "library {\n    visibility: [\"//...\"]\n    dependencies: [\"//lib/base\"]\n    test {\n        sources: [\"test/user.buri\"]\n    }\n}\n",
    );
    scratch.write(
        "lib/user/lib.buri",
        "from \"//lib/base\" import { base };\n\nexport fn user(): Int { base() + 1 }\n",
    );
    scratch.write(
        "lib/user/test/user.buri",
        "from \"//lib/user\" import { user };\nfrom \"core/testing/assert\" import * as assert;\n\n\
         test \"user\" {\n    assert.equal(user(), 21);\n}\n",
    );
    scratch.write(
        "cmd/app/BUILD.buri",
        &format!(
            "binary {{\n    dependencies: [\"//lib/base\", \"//lib/user\"]\n    outputs: [\n        \
             {{ platform: \"native\", variant: \"{}\" }},\n    ]\n}}\n",
            host_variant()
        ),
    );
    scratch.write(
        "cmd/app/main.buri",
        "from \"platform/effect\" import { Allocator, Stdout };\n\
         from \"native\" import { NativeHost };\n\
         from \"core/io\" import * as io;\n\
         from \"//lib/base\" import { base, bump };\n\
         from \"//lib/user\" import { user };\n\n\
         export fn main(host: NativeHost): Result<(), Str> {\n    \
         let ctx = context { Allocator: host.alloc, Stdout: host.stdout };\n    \
         let _ = io.println(ctx, \"${base()}\").ignore();\n    \
         let _ = io.println(ctx, \"${user()}\").ignore();\n    \
         let _ = io.println(ctx, \"${bump(9223372036854775807)}\").ignore();\n    \
         .Ok(())\n}\n",
    );
    scratch.write(
        "cmd/web/BUILD.buri",
        "binary {\n    dependencies: [\"//lib/base\", \"//lib/user\"]\n    outputs: [{ platform: \"node\" }]\n}\n",
    );
    scratch.write(
        "cmd/web/main.buri",
        "from \"platform/effect\" import { Allocator, Stdout };\n\
         from \"node\" import { NodeHost };\n\
         from \"core/io\" import * as io;\n\
         from \"//lib/base\" import { base, bump };\n\
         from \"//lib/user\" import { user };\n\n\
         export fn main(host: NodeHost): Result<(), Str> {\n    \
         let ctx = context { Allocator: host.alloc, Stdout: host.stdout };\n    \
         let _ = io.println(ctx, \"${base()}\").ignore();\n    \
         let _ = io.println(ctx, \"${user()}\").ignore();\n    \
         let _ = io.println(ctx, \"${bump(9223372036854775807)}\").ignore();\n    \
         .Ok(())\n}\n",
    );
    scratch
}

/// Runs `//cmd/app`'s executable: its exit code and its standard error.
fn app(scratch: &Scratch) -> (i32, String) {
    let exe = scratch.path(&format!(".buri/out/native/{}/cmd/app/app", host_variant()));
    let out = std::process::Command::new(&exe)
        .output()
        .unwrap_or_else(|e| panic!("{} runs: {e}", exe.display()));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "20\n21\n");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// **Editing a `///` line re-runs no suite and builds none.** No program
/// reads a doc comment, so neither the library's own suite nor the one above
/// it can tell, whether a line's text changes or a line is added. An edit to
/// what `base()` answers re-runs both.
#[test]
fn editing_a_doc_comment_re_runs_no_suite() {
    let scratch = repo("edit-loop-doc-tests");
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::edit_loop", &why);
        return;
    }
    let profiled = |scratch: &Scratch| {
        let run = scratch.run_with_env(&["test", "//lib/..."], &[("BURI_PROFILE", "1")]);
        run.ok();
        assert_eq!(run.tests_passed(), 2, "{}", indent(&run.all()));
        run
    };
    profiled(&scratch);

    scratch.write(
        "lib/base/lib.buri",
        &base(
            "Where every value starts, and has since the first build.",
            "",
            "",
        ),
    );
    let run = profiled(&scratch);
    assert_eq!(
        (count(&run, "suites built"), count(&run, "suites reused")),
        (0, 2),
        "a doc comment edit re-ran a suite:\n{}",
        indent(&run.all())
    );
    assert_eq!(count(&run, "test processes"), 0, "{}", indent(&run.all()));

    scratch.write(
        "lib/base/lib.buri",
        &base("Where values start.\n/// A second line.", "", ""),
    );
    let run = profiled(&scratch);
    assert_eq!(
        (count(&run, "suites built"), count(&run, "suites reused")),
        (0, 2),
        "an added doc line re-ran a suite:\n{}",
        indent(&run.all())
    );

    scratch.write(
        "lib/base/lib.buri",
        &base("Where values start.", "", " - 0"),
    );
    let run = profiled(&scratch);
    assert_eq!(count(&run, "suites built"), 2, "{}", indent(&run.all()));
}

/// **An edit to a comment's text, a doc line's or the blanks after a line
/// lowers nothing in the next build.** The program is the same, and so is
/// every place an abort in it names, so the build takes the executable it
/// made before. An edit that moves the overflowing add to the next line
/// moves the place its abort names, so that build makes the executable again.
/// The first build files the executable for that from its own parse, and
/// lexes no source a second time to do it.
#[test]
fn a_comment_or_trailing_blank_edit_lowers_nothing() {
    let scratch = repo("edit-loop-comment-build");
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::edit_loop", &why);
        return;
    }
    let build = |scratch: &Scratch| {
        let run = scratch.run_with_env(&["build", "//cmd/app"], &[("BURI_PROFILE", "1")]);
        run.ok();
        run
    };
    let cold = build(&scratch);
    assert!(count(&cold, "function bodies lowered") > 0);
    assert_eq!(
        keyed(&cold),
        0,
        "a first build lexed a source for its keys:\n{}",
        indent(&cold.all())
    );
    let aborted = (
        70,
        "abort: integer overflow\n  at lib/base/lib.buri:6:31\n".to_string(),
    );
    assert_eq!(app(&scratch), aborted);

    for (what, source) in [
        (
            "a doc comment",
            base(
                "Where every value starts, and has since the first build.",
                "",
                "",
            ),
        ),
        (
            "a trailing comment",
            base("Where values start.", "", " // twenty"),
        ),
        ("trailing blanks", base("Where values start.", "", "   ")),
    ] {
        scratch.write("lib/base/lib.buri", &source);
        let run = build(&scratch);
        assert_eq!(
            (
                count(&run, "function bodies lowered"),
                count(&run, "objects compiled"),
                count(&run, "links"),
            ),
            (0, 0, 0),
            "an edit to {what} built:\n{}",
            indent(&run.all())
        );
        assert_eq!(app(&scratch), aborted, "after an edit to {what}");
    }

    scratch.write(
        "lib/base/lib.buri",
        &base("Where values start.", "\n// The add that overflows.", ""),
    );
    let run = build(&scratch);
    assert!(
        count(&run, "function bodies lowered") > 0,
        "{}",
        indent(&run.all())
    );
    assert_eq!(
        app(&scratch),
        (
            70,
            "abort: integer overflow\n  at lib/base/lib.buri:7:31\n".to_string()
        )
    );
}

/// **An output this host can't build costs nothing once it has been refused.**
/// A Mac's runtime for Linux has no networking, so a plain build skips a
/// server's Linux output with a warning. The next build of the same sources
/// loads no module for it, and a build after an edit refuses it without
/// lowering a body.
#[test]
#[cfg_attr(not(target_os = "macos"), ignore = "not run here: needs a macOS host")]
fn a_skipped_output_is_refused_without_lowering() {
    let scratch = Scratch::repo("edit-loop-skipped-output");
    scratch.write(
        "cmd/server/BUILD.buri",
        "binary {\n    outputs: [{ platform: \"native\", variant: \"linux-x86_64\" }]\n}\n",
    );
    let main = |port: u32| {
        format!(
            "from \"core/net/http\" import * as http;\n\
             from \"core/net/server\" import * as server;\n\
             from \"native\" import {{ NativeHost }};\n\
             from \"platform/effect\" import {{ Allocator, Listen, Tasks }};\n\n\
             export fn main(host: NativeHost): Result<(), Str> {{\n    \
             let ctx = context {{ Allocator: host.alloc, Listen: host.listen, Tasks: host.tasks }};\n    \
             let plan = server.Server {{\n        port: {port},\n        \
             onRequest: fn(c, request) => http.text(c, request.path()),\n        \
             requestLimit: .Some(1),\n        idleTimeout: .None,\n    }};\n    \
             match (server.bind(ctx, plan)) {{\n        \
             .Err(e) => .Err(server.errorText(e)),\n        \
             .Ok(listener) => server.run(ctx, listener, plan).mapErr(server.errorText).map(fn(_ok) => ()),\n    \
             }}\n}}\n"
        )
    };
    scratch.write("cmd/server/main.buri", &main(0));
    let build = |scratch: &Scratch| {
        let run = scratch.run_with_env(&["build", "//cmd/server"], &[("BURI_PROFILE", "1")]);
        run.ok();
        assert!(
            run.stderr.contains("[output-unavailable]"),
            "{}",
            indent(&run.all())
        );
        run
    };
    build(&scratch);

    let run = build(&scratch);
    assert_eq!(
        (
            count(&run, "modules loaded"),
            count(&run, "function bodies lowered")
        ),
        (0, 0),
        "a no-change build built the skipped output:\n{}",
        indent(&run.all())
    );

    scratch.write("cmd/server/main.buri", &main(1));
    let run = build(&scratch);
    assert!(count(&run, "modules loaded") > 0, "{}", indent(&run.all()));
    assert_eq!(
        count(&run, "function bodies lowered"),
        0,
        "{}",
        indent(&run.all())
    );
}

/// Runs `//cmd/web`'s module under Node: its exit code and its standard error.
fn web(scratch: &Scratch) -> (i32, String) {
    let out = std::process::Command::new("node")
        .arg(scratch.artifact("cmd/web"))
        .capped_output()
        .expect("node runs");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "20\n21\n");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// **The same edits rebuild no JavaScript.** A module names a place in its
/// source by line and column too, so the build takes the module it wrote
/// before, and writes it again once the overflowing add moves a line down.
/// The first build lexes no source a second time for that either.
#[test]
fn a_comment_or_trailing_blank_edit_rebuilds_no_javascript() {
    let scratch = repo("edit-loop-comment-javascript");
    let build = |scratch: &Scratch| {
        let run = scratch.run_with_env(&["build", "//cmd/web"], &[("BURI_PROFILE", "1")]);
        run.ok();
        run
    };
    let cold = build(&scratch);
    assert_eq!(
        keyed(&cold),
        0,
        "a first build lexed a source for its keys:\n{}",
        indent(&cold.all())
    );
    let aborted = web(&scratch);
    assert!(aborted.1.contains("lib/base/lib.buri:6:31"), "{aborted:?}");

    for (what, source) in [
        ("a doc comment", base("Where every value starts.", "", "")),
        (
            "a trailing comment",
            base("Where values start.", "", " // twenty"),
        ),
        ("trailing blanks", base("Where values start.", "", "   ")),
    ] {
        scratch.write("lib/base/lib.buri", &source);
        let run = build(&scratch);
        assert_eq!(
            (
                count(&run, "modules loaded"),
                count(&run, "function bodies lowered"),
            ),
            (0, 0),
            "an edit to {what} built:\n{}",
            indent(&run.all())
        );
        assert_eq!(web(&scratch), aborted, "after an edit to {what}");
    }

    scratch.write(
        "lib/base/lib.buri",
        &base("Where values start.", "\n// The add that overflows.", ""),
    );
    let run = build(&scratch);
    assert!(count(&run, "modules loaded") > 0, "{}", indent(&run.all()));
    let moved = web(&scratch);
    assert!(moved.1.contains("lib/base/lib.buri:7:31"), "{moved:?}");
}
