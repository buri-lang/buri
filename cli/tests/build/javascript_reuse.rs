//! A JavaScript program whose generated code an edit left as it was isn't
//! minified and printed again: the build takes the text it rendered before
//! from the cache. An edit that changes what a program prints renders it
//! again.
use crate::harness::hang::Capped;
use crate::harness::*;

/// A library with two functions: `used`, which the programs call, and `spare`,
/// which none does.
fn library(used: i32, spare: i32) -> String {
    format!(
        "export fn used(): Int {{\n    {used}\n}}\n\n\
         export fn other(): Int {{\n    100\n}}\n\n\
         export fn spare(): Int {{\n    {spare}\n}}\n"
    )
}

/// A `node` program over `//lib/shared` printing `call`.
fn program(call: &str) -> String {
    format!(
        "from \"platform/effect\" import {{ Allocator, Stdout }};\n\
         from \"node\" import {{ NodeHost }};\n\
         from \"core/io\" import * as io;\n\
         from \"//lib/shared\" import {{ other, used }};\n\n\
         export fn main(host: NodeHost): Result<(), Str> {{\n    \
         let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};\n    \
         let _ = io.println(ctx, \"answer=${{{call}}}\").ignore();\n    \
         .Ok(())\n}}\n"
    )
}

/// `//cmd/a` printing `used()` and `//cmd/b` printing `other()`, both over
/// `//lib/shared`.
fn repo(name: &str) -> Scratch {
    let scratch = Scratch::repo(name);
    scratch.write(
        "lib/shared/BUILD.buri",
        "library {\n    visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write("lib/shared/lib.buri", &library(1, 10));
    for (dir, call) in [("cmd/a", "used()"), ("cmd/b", "other()")] {
        scratch.write(
            &format!("{dir}/BUILD.buri"),
            "binary {\n    dependencies: [\"//lib/shared\"]\n\n    outputs: [{ platform: \"node\" }]\n}\n",
        );
        scratch.write(&format!("{dir}/main.buri"), &program(call));
    }
    scratch
}

/// The count `work` reads in a `BURI_PROFILE` report.
fn work_count(run: &Run, work: &str) -> u64 {
    let all = run.all();
    let count = all
        .lines()
        .find_map(|l| l.strip_prefix(work)?.strip_prefix(' '))
        .unwrap_or_else(|| panic!("no `{work}` in:\n{}", indent(&all)));
    count.trim().parse().unwrap()
}

/// `buri build //...`, profiled, and how many programs it rendered and reused.
fn built(scratch: &Scratch) -> (u64, u64) {
    let run = scratch.run_with_env(&["build", "//..."], &[("BURI_PROFILE", "1")]);
    run.ok();
    (
        work_count(&run, "javascript programs rendered"),
        work_count(&run, "javascript programs reused"),
    )
}

/// **An edit no program reaches renders no JavaScript again.** Both programs
/// depend on the edited library, so both are built again, and both come out
/// byte for byte as they were.
#[test]
fn an_edit_no_program_reaches_renders_no_javascript_again() {
    let scratch = repo("javascript-reuse-unreached");
    assert_eq!(built(&scratch), (2, 0), "a cold build renders each program");
    let before = [
        std::fs::read(scratch.artifact("cmd/a")).unwrap(),
        std::fs::read(scratch.artifact("cmd/b")).unwrap(),
    ];

    scratch.write("lib/shared/lib.buri", &library(1, 11));
    assert_eq!(
        built(&scratch),
        (0, 2),
        "an edit to a function no program calls renders no program"
    );
    let after = [
        std::fs::read(scratch.artifact("cmd/a")).unwrap(),
        std::fs::read(scratch.artifact("cmd/b")).unwrap(),
    ];
    assert!(before == after, "a reused program's bytes moved");
    scratch.exec_js("cmd/a").ok().says("answer=1");
    scratch.exec_js("cmd/b").ok().says("answer=100");
}

/// **An edit a program reaches renders that program again, and only it.**
#[test]
fn an_edit_a_program_reaches_renders_that_program_again() {
    let scratch = repo("javascript-reuse-reached");
    built(&scratch);
    let b = std::fs::read(scratch.artifact("cmd/b")).unwrap();

    scratch.write("lib/shared/lib.buri", &library(2, 10));
    assert_eq!(
        built(&scratch),
        (1, 1),
        "only the program calling the edited function renders"
    );
    assert_eq!(scratch.exec_js("cmd/a").stdout, "answer=2\n");
    assert!(
        std::fs::read(scratch.artifact("cmd/b")).unwrap() == b,
        "the program the edit doesn't reach moved"
    );
    scratch.exec_js("cmd/b").ok().says("answer=100");
}

/// A program whose `main` overflows in `next`, written `above` the program.
fn overflowing(above: &str) -> String {
    format!(
        "{above}from \"platform/effect\" import {{ Allocator, Stdout }};\n\
         from \"node\" import {{ NodeHost }};\n\
         from \"core/io\" import * as io;\n\n\
         fn next(a: Int): Int {{ a + 1 }}\n\n\
         export fn main(host: NodeHost): Result<(), Str> {{\n    \
         let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};\n    \
         let _ = io.println(ctx, \"${{next(9223372036854775807)}}\").ignore();\n    \
         .Ok(())\n}}\n"
    )
}

/// **An edit that moves a check moves the place its abort names.** A line
/// above the program leaves its generated code as it was, and the place is
/// still the program's to print.
#[test]
fn an_edit_that_moves_a_check_moves_the_place_its_abort_names() {
    let scratch = Scratch::repo("javascript-reuse-moved-check");
    scratch.binary_package("cmd/c", &overflowing(""));
    scratch.run(&["build", "//cmd/c"]).ok();
    let run = scratch.exec_js("cmd/c");
    assert_eq!(
        (run.code, run.stderr.as_str()),
        (70, "abort: integer overflow\n  at cmd/c/main.buri:5:24\n")
    );

    scratch.write("cmd/c/main.buri", &overflowing("\n"));
    let run = scratch.run_with_env(&["build", "//cmd/c"], &[("BURI_PROFILE", "1")]);
    run.ok();
    assert_eq!(work_count(&run, "javascript programs rendered"), 1);
    let run = scratch.exec_js("cmd/c");
    assert_eq!(
        (run.code, run.stderr.as_str()),
        (70, "abort: integer overflow\n  at cmd/c/main.buri:6:24\n")
    );
}

/// A worker over `//lib/shared` answering `used()`, on a repository platform
/// whose `js` file the build bundles the program into.
fn worker(name: &str) -> Scratch {
    let scratch = Scratch::repo(name);
    scratch.write(
        "lib/shared/BUILD.buri",
        "library {\n    visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write("lib/shared/lib.buri", &library(1, 10));
    scratch.write(
        "platform/server/BUILD.buri",
        "platform {\n    entry {\n        name: \"fetch\"\n        backend: JS\n        js: \"fetch.mjs\"\n    }\n}\n",
    );
    scratch.write(
        "platform/server/platform.buri",
        "from \"platform/effect\" import { Request, Response };\n\
         from \"node\" import { NodeHost };\n\n\
         export fn fetch(host: NodeHost, request: Request): Response;\n",
    );
    scratch.write(
        "platform/server/fetch.mjs",
        "import { fetch } from \"buri:program\";\n\
         export default { fetch(request) { return fetch(request); } };\n",
    );
    scratch.write(
        "cmd/site/BUILD.buri",
        "binary {\n    dependencies: [\"//lib/shared\"]\n\n    outputs: [{ platform: \"//platform/server\" }]\n}\n",
    );
    scratch.write(
        "cmd/site/main.buri",
        "from \"core/net/http\" import * as http;\n\
         from \"platform/effect\" import { Request, Response };\n\
         from \"node\" import { NodeHost };\n\
         from \"core/str\" import * as str;\n\
         from \"//lib/shared\" import { used };\n\n\
         export fn fetch(host: NodeHost, request: Request): Response {\n    \
         http.text(host.alloc, str.format(host.alloc, \"answer=${used()}\"))\n}\n",
    );
    scratch.write(
        "drive.mjs",
        "import worker from \"./.buri/out/platform/server/cmd/site/fetch.mjs\";\n\
         const answer = await worker.fetch(new Request(\"https://example.com/\"));\n\
         console.log(await answer.text());\n",
    );
    scratch
}

/// What the worker `buri build` wrote answers.
fn answers(scratch: &Scratch) -> String {
    let out = std::process::Command::new(js_runtime())
        .arg(scratch.path("drive.mjs"))
        .current_dir(&scratch.root)
        .capped_output()
        .unwrap();
    assert!(
        out.status.success(),
        "the worker failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// **A program bundled into its platform's `js` file is reused too**, and an
/// edit that reaches it renders it again.
#[test]
fn a_program_bundled_into_a_js_file_is_reused_and_rendered_again() {
    let scratch = worker("javascript-reuse-bundled");
    assert_eq!(built(&scratch), (1, 0));
    let module = scratch.path(".buri/out/platform/server/cmd/site/fetch.mjs");
    let before = std::fs::read(&module).unwrap();

    scratch.write("lib/shared/lib.buri", &library(1, 11));
    assert_eq!(
        built(&scratch),
        (0, 1),
        "an unreached edit rendered the worker"
    );
    assert!(
        std::fs::read(&module).unwrap() == before,
        "a reused worker's bytes moved"
    );
    assert_eq!(answers(&scratch), "answer=1\n");

    scratch.write("lib/shared/lib.buri", &library(2, 11));
    assert_eq!(built(&scratch), (1, 0), "a reaching edit reused the worker");
    assert_eq!(answers(&scratch), "answer=2\n");
}
