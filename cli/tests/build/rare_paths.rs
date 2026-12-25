//! The build's rarer paths, driven as a user reaches them: files no rule
//! names open in the editor, a test dependency on a platform, a dependency
//! cycle, a suite naming a backend twice, a source that stops being UTF-8
//! between two analyses, a build file that is not UTF-8, a package directory
//! `lint` can't list, packages whose `BUILD.buri` is a link or sits in a
//! directory that can't be listed, a `buri run` with no
//! JavaScript runtime, a damaged record of a link's unlisted reads, a runner
//! kept under a fresh `BURI_HOME`, a platform asset read as a schema, a
//! `platform` rule outside `//platform/`, `format` on a `testing` surface, and
//! the generator paths a contract, a missing schema or a tool nobody declared
//! takes; and the language server's sweep of a deeply nested file, a sweep
//! that lands while the server sits idle, and one that lands on a repository
//! that no longer opens.
use crate::harness::hang::CappedChild;
use crate::harness::*;

const PLATFORM: &str =
    "platform {\n    entry {\n        name: \"e\"\n        backend: JS\n    }\n}\n";

const NODE_MAIN: &str =
    "from \"node\" import { NodeHost };\n\nexport fn main(_host: NodeHost): Result<(), Str> {\n    .Ok(())\n}\n";

const ONE: &str = "export fn one(): Int {\n    1\n}\n";

const SUITE: &str =
    "from \"//lib/a\" import { one };\nfrom \"core/testing/assert\" import * as assert;\n\n\
                     test \"one\" {\n    assert.equal(one(), 1);\n}\n";

const INITIALIZE: &str = r#"{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"rootUri": "file://<scratch>"}}"#;
const INITIALIZED: &str = r#"{"jsonrpc": "2.0", "method": "initialized", "params": {}}"#;
const SHUTDOWN: &str = r#"{"jsonrpc": "2.0", "id": 9, "method": "shutdown"}"#;
const EXIT: &str = r#"{"jsonrpc": "2.0", "method": "exit"}"#;

/// One JSON-RPC message with its `Content-Length` framing, `<scratch>` being
/// the repository.
fn frame(scratch: &Scratch, line: &str) -> Vec<u8> {
    let line = line.replace("<scratch>", &scratch.root.display().to_string());
    format!("Content-Length: {}\r\n\r\n{line}", line.len()).into_bytes()
}

/// A whole session, written at once.
fn session(scratch: &Scratch, lines: &[String]) -> Vec<u8> {
    lines.iter().flat_map(|line| frame(scratch, line)).collect()
}

/// `text` as a JSON string, quotes included.
fn quoted(text: &str) -> String {
    format!(
        "\"{}\"",
        text.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
    )
}

fn did_open(scratch: &Scratch, rel: &str) -> String {
    format!(
        r#"{{"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {{"textDocument": {{"uri": "file://<scratch>/{rel}", "languageId": "buri", "version": 1, "text": {}}}}}}}"#,
        quoted(&scratch.read(rel))
    )
}

fn did_change(scratch: &Scratch, rel: &str) -> String {
    format!(
        r#"{{"jsonrpc": "2.0", "method": "textDocument/didChange", "params": {{"textDocument": {{"uri": "file://<scratch>/{rel}", "version": 2}}, "contentChanges": [{{"text": {}}}]}}}}"#,
        quoted(&scratch.read(rel))
    )
}

/// What the server publishes for a file it has nothing to say about.
fn nothing_for(scratch: &Scratch, rel: &str) -> String {
    format!(
        r#"{{"diagnostics":[],"uri":"file://{}/{rel}"}}"#,
        scratch.root.display()
    )
}

/// An open unlisted `.buri` file — including an entry point name like
/// `lib.buri` or `main.buri` in a package without that rule — is still
/// analyzed by the language server and reports both its own type errors and
/// `unused-source` (or `undeclared-testing-surface` for `testing/`).
#[test]
fn an_entry_point_s_name_in_a_package_without_its_rule_is_checked() {
    let scratch = Scratch::repo("rare-unnamed-entry-points");
    scratch.write("cmd/b/BUILD.buri", JS_BINARY);
    scratch.write("cmd/b/main.buri", NODE_MAIN);
    scratch.write("cmd/t/BUILD.buri", JS_BINARY);
    scratch.write("cmd/t/main.buri", NODE_MAIN);
    scratch.write("lib/a/BUILD.buri", "library {\n}\n");
    scratch.write("lib/a/lib.buri", ONE);
    let wrong = [
        "cmd/b/lib.buri",
        "cmd/b/tool.buri",
        "cmd/t/testing/lib.buri",
        "lib/a/main.buri",
    ];
    for rel in wrong {
        scratch.write(rel, "export fn wrong(): Int {\n    \"not an Int\"\n}\n");
    }
    let mut lines = vec![INITIALIZE.to_string(), INITIALIZED.to_string()];
    lines.extend(wrong.iter().map(|rel| did_open(&scratch, rel)));
    lines.extend([SHUTDOWN.to_string(), EXIT.to_string()]);
    let run = scratch.run_with_stdin(&["lsp"], &session(&scratch, &lines));
    run.ok()
        .says("//cmd/t has a testing/ directory and no `testing` block");
    for rel in wrong {
        assert!(
            !run.stdout.contains(&nothing_for(&scratch, rel)),
            "{rel} should report its type error:\n{}",
            run.stdout
        );
    }
    run.says("type-mismatch");
    run.says("unused-source");
}

/// A platform is a known dependency label but no library, so a suite that
/// names one in `test.dependencies` reaches nothing more and still runs. A
/// `testing` label whose package isn't there says so.
#[test]
fn a_test_dependency_on_a_platform_reaches_no_library() {
    let scratch = Scratch::repo("rare-platform-test-dependency");
    scratch.write("platform/p/BUILD.buri", PLATFORM);
    scratch.write(
        "lib/a/BUILD.buri",
        "library {\n    test {\n        sources: [\"test/a.buri\"]\n        dependencies: [\"//platform/p\"]\n        \
         backends: [JS]\n    }\n}\n",
    );
    scratch.write("lib/a/lib.buri", ONE);
    scratch.write("lib/a/test/a.buri", SUITE);
    scratch
        .run(&["test", "//lib/a"])
        .ok()
        .says("1 passed, 0 failed");
    scratch.edit(
        "lib/a/BUILD.buri",
        "library {\n",
        "library {\n    dependencies: [\"//lib/zz/testing\"]\n",
    );
    scratch
        .run(&["build", "//lib/a"])
        .exits(1)
        .says("`//lib/zz/testing` names no library [unknown-dependency]")
        .says("no package is at `lib/zz/testing`");
}

/// Two libraries depending on each other are an error: `build`, `test` and
/// `lint` each name the cycle once.
#[test]
fn a_dependency_cycle_is_an_error_everywhere() {
    let scratch = Scratch::repo("rare-cycle");
    for (me, other) in [("c1", "c2"), ("c2", "c1")] {
        scratch.write(
            &format!("lib/{me}/BUILD.buri"),
            &format!("library {{\n    dependencies: [\"//lib/{other}\"]\n    visibility: [\"//...\"]\n}}\n"),
        );
        scratch.write(&format!("lib/{me}/lib.buri"), ONE);
    }
    for command in ["build", "test", "lint"] {
        scratch
            .run(&[command, "//lib/c1"])
            .exits(1)
            .says("error: //lib/c1 and //lib/c2 depend on each other [circular-dependency]")
            .says_once("[circular-dependency]");
    }
}

/// A suite naming one backend twice is refused, as every other list's
/// duplicate is.
#[test]
fn a_backend_named_twice_is_an_error() {
    let scratch = Scratch::repo("rare-backend-twice");
    scratch.write("lib/a/BUILD.buri", "library {\n    test {\n        sources: [\"test/a.buri\"]\n        backends: [JS, JS]\n    }\n}\n");
    scratch.write("lib/a/lib.buri", ONE);
    scratch.write("lib/a/test/a.buri", SUITE);
    scratch
        .run(&["test", "//lib/a"])
        .exits(1)
        .says("error: `JS` is listed twice in `backends` [duplicate-list-entry]")
        .says("first listed here");
}

/// A library's `platforms` and `tags` name each entry once too.
#[test]
fn a_rule_list_entry_named_twice_is_an_error() {
    let scratch = Scratch::repo("rare-list-twice");
    scratch.write(
        "lib/a/BUILD.buri",
        "library {\n    platforms: [\"node\", \"node\"]\n}\n",
    );
    scratch.write("lib/a/lib.buri", ONE);
    scratch
        .run(&["build", "//lib/a"])
        .exits(1)
        .says("error: `node` is listed twice in `platforms` [duplicate-list-entry]");
    scratch.write(
        "lib/a/BUILD.buri",
        "library {\n    tags: [\"fast\", \"fast\"]\n}\n",
    );
    scratch
        .run(&["build", "//lib/a"])
        .says("error: `fast` is listed twice in `tags` [duplicate-list-entry]");
}

/// A `main.buri` beside only a library is a file nothing builds, and so is a
/// `lib.buri` beside only a binary.
#[test]
fn an_entry_point_s_name_without_its_rule_is_an_unused_source() {
    let scratch = Scratch::repo("rare-entry-without-rule");
    scratch.write("lib/a/BUILD.buri", "library {\n}\n");
    scratch.write("lib/a/lib.buri", ONE);
    scratch.write("lib/a/main.buri", ONE);
    scratch.write("cmd/b/BUILD.buri", JS_BINARY);
    scratch.write("cmd/b/main.buri", NODE_MAIN);
    scratch.write("cmd/b/lib.buri", ONE);
    scratch
        .run(&["build", "//lib/a"])
        .exits(1)
        .says("error: lib/a/main.buri belongs to no library or binary, so nothing builds it [unused-source]");
    scratch
        .run(&["build", "//cmd/b"])
        .exits(1)
        .says("error: cmd/b/lib.buri belongs to no library or binary, so nothing builds it [unused-source]");
}

/// A JSON file a generator lists is checked as it's typed, even when the
/// generator names a tool nobody declared, which the server reports on the
/// build file instead.
#[test]
fn a_file_listed_for_an_unknown_tool_is_still_checked_as_it_is_typed() {
    let scratch = Scratch::repo("rare-unknown-tool-input");
    scratch.write("lib/x/BUILD.buri", "library {\n    generators: [\n        { tool: \"//nope\", inputs: [\"data.json\"] },\n    ]\n}\n");
    scratch.write("lib/x/data.json", "{ \"side\": 2 }\n");
    scratch.write("lib/x/lib.buri", ONE);
    let lines = [
        INITIALIZE.to_string(),
        INITIALIZED.to_string(),
        did_open(&scratch, "lib/x/data.json"),
        did_change(&scratch, "lib/x/data.json"),
        SHUTDOWN.to_string(),
        EXIT.to_string(),
    ];
    scratch
        .run_with_stdin(&["lsp"], &session(&scratch, &lines))
        .ok()
        .says("`//nope` names no tool")
        .says(r#""code":"json-missing-schema""#);
}

/// A repository language can't be generated by `json`. The editor says so on
/// `REPO.buri`, even while a tool's contract still asks for it.
#[test]
fn the_editor_names_a_language_generated_by_json() {
    let scratch = Scratch::copy_of(
        "rare-json-generate",
        &tests_dir().join("repositories/tools/contract_errors/repo"),
    );
    scratch.write(
        "REPO.buri",
        "language {\n    name: \"conf\"\n    extensions: [\".conf\"]\n    check: \"json\"\n    generate: \"json\"\n}\n",
    );
    scratch.write(
        "tools/b/BUILD.buri",
        "tool {\n    generate {\n        accepts: [\n            { language: \"conf\", type_schema: \"b.schema.json\" },\n        ]\n    }\n}\n",
    );
    let lines = [
        INITIALIZE.to_string(),
        INITIALIZED.to_string(),
        did_open(&scratch, "tools/b/tool.buri"),
        SHUTDOWN.to_string(),
        EXIT.to_string(),
    ];
    scratch
        .run_with_stdin(&["lsp"], &session(&scratch, &lines))
        .ok()
        .says("REPO.buri: `json` makes types for the JSON languages alone, so it can't be `conf`'s `generate`");
}

/// A file the `json` tool reads first, with no contract, and a contract tool
/// reads after is checked against its own `$schema`, which has to be there.
#[test]
fn a_file_read_by_json_and_by_a_contract_needs_its_own_schema() {
    let scratch = Scratch::copy_of(
        "rare-json-then-contract",
        &tests_dir().join("repositories/tools/contract_errors/repo"),
    );
    scratch.write(
        "lib/x/BUILD.buri",
        "library {\n    generators: [\n        { tool: \"json\", inputs: [\"config.json\"] },\n        \
         { tool: \"//tools/a\", inputs: [\"config.json\"] },\n    ]\n}\n",
    );
    scratch
        .run(&["build", "//lib/x"])
        .exits(1)
        .says("this file has no `\"$schema\"` [json-missing-schema]");
    scratch.write(
        "lib/x/config.json",
        "{ \"$schema\": \"//schemas/names.schema.json\", \"names\": [\"a\", \"b\"] }\n",
    );
    scratch.run(&["build", "//lib/x"]).ok();
}

/// `gen` in a package with both rules places a new file by which entry point
/// imports it. An import of the other entry point, of the file itself or of a
/// file that isn't there places nothing, and an entry point missing from disk
/// reaches nothing.
#[test]
fn gen_places_a_file_past_imports_that_reach_nothing() {
    let scratch = Scratch::repo("rare-gen-reach");
    scratch.write("app/p1/BUILD.buri", "library {\n}\n\nbinary {\n}\n");
    scratch.write(
        "app/p1/main.buri",
        "from \"//app/p1/lib.buri\" import { one };\nfrom \"//app/p1/main.buri\" import { main };\n\
         from \"//app/p1/gone.buri\" import { two };\nfrom \"//app/p1/helper.buri\" import { three };\n\n\
         export fn main() {}\n",
    );
    scratch.write("app/p1/lib.buri", ONE);
    scratch.write("app/p1/helper.buri", "export fn three(): Int {\n    3\n}\n");
    scratch.write("app/p2/BUILD.buri", "library {\n}\n\nbinary {\n}\n");
    scratch.write("app/p2/main.buri", "export fn main() {}\n");
    scratch.write("app/p2/h.buri", "export fn h(): Int {\n    3\n}\n");
    scratch
        .run(&["gen", "//app/..."])
        .exits(1)
        .says("+ binary.sources: helper.buri")
        .says("h.buri is reachable from neither `lib.buri` nor `main.buri`");
    assert_eq!(
        scratch.read("app/p1/BUILD.buri"),
        "library {}\n\nbinary {\n    sources: [\"helper.buri\"]\n}\n"
    );
}

/// A language server the test talks to one message at a time, so a change
/// on disk lands between two answers rather than wherever the scheduler puts
/// it.
struct Server {
    child: std::process::Child,
    input: Option<std::process::ChildStdin>,
    output: std::process::ChildStdout,
    read: String,
}

impl Server {
    fn start(scratch: &Scratch) -> Server {
        let mut child = buri_command()
            .args(["lsp", "--color=never"])
            .env("BURI_LSP_ANALYSIS", "synchronous")
            .current_dir(&scratch.root)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("the buri binary runs");
        let input = child.stdin.take();
        let output = child.stdout.take().expect("stdout is piped");
        Server {
            child,
            input,
            output,
            read: String::new(),
        }
    }

    fn send(&mut self, scratch: &Scratch, line: &str) {
        use std::io::Write as _;
        self.input
            .as_mut()
            .unwrap()
            .write_all(&frame(scratch, line))
            .unwrap();
    }

    /// Reads up to the response to request `id`.
    fn answer(&mut self, id: u32) {
        self.read_until(&format!("\"id\":{id},"));
    }

    /// Reads up to the first message holding `want`.
    fn read_until(&mut self, want: &str) {
        use std::io::Read as _;
        loop {
            let mut header = Vec::new();
            let mut byte = [0u8; 1];
            while !header.ends_with(b"\r\n\r\n") {
                assert_eq!(
                    self.output.read(&mut byte).unwrap(),
                    1,
                    "the server stopped before saying {want}"
                );
                header.push(byte[0]);
            }
            let header = String::from_utf8(header).unwrap();
            let length: usize = header
                .trim()
                .trim_start_matches("Content-Length:")
                .trim()
                .parse()
                .unwrap();
            let mut body = vec![0u8; length];
            self.output.read_exact(&mut body).unwrap();
            let body = String::from_utf8(body).unwrap();
            self.read.push_str(&body);
            if body.contains(want) {
                return;
            }
        }
    }

    /// Closes the session and answers everything the server said.
    fn finish(mut self) -> Run {
        use std::io::Read as _;
        drop(self.input.take());
        let mut rest = String::new();
        self.output.read_to_string(&mut rest).unwrap();
        let status = self.child.capped_wait().unwrap();
        Run {
            code: status.code().unwrap_or(-1),
            signal: std::os::unix::process::ExitStatusExt::signal(&status),
            stdout: format!("{}{rest}", self.read),
            stderr: String::new(),
            what: String::from("buri lsp"),
        }
    }
}

/// A source the last analysis read that stops being UTF-8 before the next is
/// read again from scratch, and the next analysis says it can't be read.
#[test]
fn a_source_that_stops_being_utf_8_between_analyses_is_reported() {
    let scratch = Scratch::repo("rare-not-utf-8");
    scratch.write(
        "lib/a/BUILD.buri",
        "library {\n    sources: [\"b.buri\"]\n}\n",
    );
    scratch.write(
        "lib/a/lib.buri",
        "from \"//lib/a/b.buri\" import { two };\n\nexport fn one(): Int {\n    two()\n}\n",
    );
    scratch.write("lib/a/b.buri", "export fn two(): Int {\n    2\n}\n");
    let save = r#"{"jsonrpc": "2.0", "method": "textDocument/didSave", "params": {"textDocument": {"uri": "file://<scratch>/lib/a/lib.buri"}}}"#;
    let symbols = |id: u32| {
        format!(
            r#"{{"jsonrpc": "2.0", "id": {id}, "method": "textDocument/documentSymbol", "params": {{"textDocument": {{"uri": "file://<scratch>/lib/a/lib.buri"}}}}}}"#
        )
    };
    let mut server = Server::start(&scratch);
    for line in [
        INITIALIZE.to_string(),
        INITIALIZED.to_string(),
        did_open(&scratch, "lib/a/lib.buri"),
        symbols(2),
    ] {
        server.send(&scratch, &line);
    }
    server.answer(2);
    std::fs::write(
        scratch.path("lib/a/b.buri"),
        b"export fn two(): Int {\n    \xff\n}\n",
    )
    .unwrap();
    for line in [save.to_string(), symbols(3)] {
        server.send(&scratch, &line);
    }
    server.answer(3);
    server.send(&scratch, SHUTDOWN);
    server.send(&scratch, EXIT);
    server
        .finish()
        .ok()
        .says("cannot read lib/a/b.buri: stream did not contain valid UTF-8");
}

/// A link's record keeps the digest of each module no rule lists, which a
/// dependency's package can hold. A record damaged there is a miss: the link
/// runs again and the program still runs.
#[test]
fn a_damaged_record_of_unlisted_reads_links_again() {
    let scratch = Scratch::repo("rare-damaged-reads");
    scratch.write(
        "cmd/b/BUILD.buri",
        &JS_BINARY.replacen("binary {", "binary {\n    dependencies: [\"//lib/l\"]", 1),
    );
    scratch.write(
        "cmd/b/main.buri",
        "from \"node\" import { NodeHost };\nfrom \"//lib/l\" import { one };\n\n\
         export fn main(_host: NodeHost): Result<(), Str> {\n    let _ = one();\n    .Ok(())\n}\n",
    );
    scratch.write(
        "lib/l/BUILD.buri",
        "library {\n    visibility: [\"//...\"]\n}\n",
    );
    scratch.write(
        "lib/l/lib.buri",
        "from \"//lib/l/extra.buri\" import { extra };\n\nexport fn one(): Int {\n    extra()\n}\n",
    );
    scratch.write("lib/l/extra.buri", "export fn extra(): Int {\n    1\n}\n");
    scratch.run(&["build", "//cmd/b"]).ok();
    scratch
        .run(&["build", "--explain", "//cmd/b"])
        .ok()
        .says("cached link //cmd/b node");
    let mut damaged = 0;
    for dir in std::fs::read_dir(scratch.path(".buri/cache"))
        .unwrap()
        .flatten()
    {
        let Ok(entries) = std::fs::read_dir(dir.path()) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(bytes) = std::fs::read(entry.path()) else {
                continue;
            };
            let Some(at) = bytes.windows(17).position(|w| w == b"lib/l/extra.buri\t") else {
                continue;
            };
            let mut bytes = bytes;
            bytes[at + 16] = b' ';
            std::fs::write(entry.path(), bytes).unwrap();
            damaged += 1;
        }
    }
    assert!(
        damaged > 0,
        "no record of the unlisted read was found to damage"
    );
    scratch
        .run(&["build", "--explain", "//cmd/b"])
        .ok()
        .says("run    link //cmd/b node");
    scratch.exec_js("cmd/b").ok();
}

/// A suite whose verdict can't be reused but whose runner can starts the
/// runner already on disk, under a `BURI_HOME` that has never kept it: no new
/// executable is launched.
#[test]
fn a_runner_restored_under_a_fresh_home_is_no_new_executable() {
    if let Some(why) = ci::native_host_gap() {
        ci::missing("build::rare_paths", &why);
        return;
    }
    let scratch = Scratch::repo("rare-fresh-home");
    scratch.write(
        "lib/a/BUILD.buri",
        "library {\n    test {\n        sources: [\"test/a.buri\"]\n    }\n}\n",
    );
    scratch.write("lib/a/lib.buri", ONE);
    scratch.write("lib/a/test/a.buri", SUITE);
    let first = scratch.path(".home-first").display().to_string();
    let second = scratch.path(".home-second").display().to_string();
    scratch
        .run_with_env(
            &["test", "//lib/a"],
            &[("BURI_PROFILE", "1"), ("BURI_HOME", first.as_str()), LINKED],
        )
        .ok()
        .says("new executables launched 1");
    // A golden is in the verdict's key and not in the build's.
    scratch.write("lib/a/test/__snapshots__/unused.png", "not a picture\n");
    scratch
        .run_with_env(
            &["test", "//lib/a"],
            &[
                ("BURI_PROFILE", "1"),
                ("BURI_HOME", second.as_str()),
                LINKED,
            ],
        )
        .ok()
        .says("1 passed, 0 failed")
        .says("suites restored 1")
        .says("new executables launched 0");
}

/// A binary's generator input can name a schema its platform ships as an
/// asset. The asset is copied beside the artifacts, and an edit to it reaches
/// the next build.
#[test]
fn a_generator_input_s_schema_can_be_its_platform_s_asset() {
    let scratch = Scratch::copy_of(
        "rare-schema-asset",
        &tests_dir().join("repositories/custom-platforms/platform_rules/repo"),
    );
    scratch.edit(
        "platform/pair/BUILD.buri",
        "platform {\n",
        "platform {\n    assets: [\"s.schema.json\"]\n",
    );
    scratch.write(
        "platform/pair/s.schema.json",
        "{\n    \"$schema\": \"https://json-schema.org/draft/2020-12/schema\",\n    \"title\": \"S\",\n    \
         \"type\": \"object\",\n    \"properties\": { \"$schema\": { \"type\": \"string\" }, \"side\": { \"type\": \"integer\" } }\n}\n",
    );
    scratch.edit(
        "cmd/app/BUILD.buri",
        "binary {\n",
        "binary {\n    generators: [\n        { tool: \"json\", inputs: [\"d.json\"] },\n    ]\n",
    );
    scratch.write(
        "cmd/app/d.json",
        "{ \"$schema\": \"//platform/pair/s.schema.json\", \"side\": 2 }\n",
    );
    let copied = ".buri/out/platform/pair/cmd/app/s.schema.json";
    scratch.run(&["build", "//cmd/app"]).ok();
    assert!(scratch.read(copied).contains("\"title\": \"S\""));
    scratch.edit(
        "platform/pair/s.schema.json",
        "\"title\": \"S\"",
        "\"title\": \"Side\"",
    );
    scratch.run(&["build", "//cmd/app"]).ok();
    assert!(scratch.read(copied).contains("\"title\": \"Side\""));
}

/// A `platform` rule outside `//platform/` is misplaced, and an output naming
/// it names no platform.
#[test]
fn a_platform_rule_outside_platform_is_misplaced() {
    let scratch = Scratch::repo("rare-platform-outside");
    scratch.write("lib/p/BUILD.buri", PLATFORM);
    scratch.write(
        "cmd/x/BUILD.buri",
        "binary {\n    outputs: [{ platform: \"//lib/p\" }]\n}\n",
    );
    scratch.write("cmd/x/main.buri", NODE_MAIN);
    scratch
        .run(&["build", "//..."])
        .exits(1)
        .says("//lib/p declares a `platform` rule outside //platform/ [misplaced-rule]")
        .says("`//lib/p` is not a platform [unknown-platform]");
}

/// `buri format` on a label formats the library's `testing` surface too.
#[test]
fn format_on_a_label_reaches_the_testing_surface() {
    let scratch = Scratch::repo("rare-format-testing");
    scratch.write("lib/c/BUILD.buri", "library {\n    testing {\n    }\n}\n");
    scratch.write("lib/c/lib.buri", ONE);
    scratch.write("lib/c/testing/lib.buri", "export fn fake(): Int {   2 }\n");
    scratch
        .run(&["format", "//lib/c"])
        .ok()
        .says("formatted lib/c/testing/lib.buri");
    assert_eq!(
        scratch.read("lib/c/testing/lib.buri"),
        "export fn fake(): Int {\n    2\n}\n"
    );
}

/// A schema a generator lists and nobody wrote is reported once, as the
/// generator's input, and not again as the module an import names.
#[test]
fn a_listed_schema_that_is_not_there_is_reported_once() {
    let scratch = Scratch::repo("rare-missing-proto");
    scratch.write(
        "lib/g/BUILD.buri",
        "library {\n    generators: [\n        { tool: \"proto\", inputs: [\"s.proto\"] },\n    ]\n}\n",
    );
    scratch.write(
        "lib/g/lib.buri",
        "from \"//lib/g/s.proto\" import { S };\n\nexport fn f(): Int {\n    1\n}\n",
    );
    scratch
        .run(&["build", "//lib/g"])
        .exits(1)
        .says("s.proto does not exist [unknown-source]")
        .silent_about("[unknown-module]");
}

/// **A build file or a `REPO.buri` that can't be read is refused by name**,
/// rather than with the operating system's sentence and no file in it.
#[test]
fn a_build_file_that_cannot_be_read_is_named() {
    let scratch = Scratch::repo("rare-unreadable-build-file");
    scratch.write("lib/a/BUILD.buri", "library {}\n");
    scratch.write("lib/a/lib.buri", "export fn one(): Int { 1 }\n");
    scratch.write("lib/bad/lib.buri", "export fn two(): Int { 2 }\n");
    std::fs::write(scratch.path("lib/bad/BUILD.buri"), b"library {}\n\xff\n").unwrap();
    scratch
        .run(&["build", "//lib/a"])
        .exits(2)
        .says("cannot read lib/bad/BUILD.buri: stream did not contain valid UTF-8");

    std::fs::remove_dir_all(scratch.path("lib/bad")).unwrap();
    std::fs::write(scratch.path("REPO.buri"), b"\xff\n").unwrap();
    scratch
        .run(&["build", "//lib/a"])
        .exits(2)
        .says("cannot read REPO.buri: stream did not contain valid UTF-8");
}

/// A directory in a package that can't be listed holds no source `lint` can
/// name: the stray file in it draws `unused-source` only once it can be read.
#[test]
fn a_directory_lint_cannot_list_holds_no_unused_source() {
    let scratch = Scratch::repo("rare-unlistable-directory");
    scratch.write("lib/a/BUILD.buri", "library {}\n");
    scratch.write("lib/a/lib.buri", "export fn one(): Int { 1 }\n");
    scratch.write("lib/a/private/stray.buri", "export fn two(): Int { 2 }\n");
    let private = scratch.path("lib/a/private");
    let closed = restrict(&private, 0o000);
    let run = scratch.run(&["lint", "//lib/a"]);
    drop(closed);
    run.exits(0).silent_about("unused-source");
    scratch
        .run(&["lint", "//lib/a"])
        .exits(1)
        .says("lib/a/private/stray.buri")
        .says("[unused-source]");
}

/// A `BUILD.buri` that links to a file makes a package, and one that links to
/// nothing does not. A directory that can't be listed is a package when its
/// `BUILD.buri` can still be read.
#[test]
fn packages_are_found_through_links_and_unlistable_directories() {
    let scratch = Scratch::repo("rare-package-links");
    scratch.write("lib/a/BUILD.buri", "library {}\n");
    scratch.write("lib/a/lib.buri", ONE);
    scratch.write("shared/linked.txt", "library {}\n");
    scratch.write("lib/linked/lib.buri", ONE);
    std::os::unix::fs::symlink(
        "../../shared/linked.txt",
        scratch.path("lib/linked/BUILD.buri"),
    )
    .unwrap();
    std::fs::create_dir_all(scratch.path("lib/dangling")).unwrap();
    std::os::unix::fs::symlink("nowhere", scratch.path("lib/dangling/BUILD.buri")).unwrap();
    scratch.write("lib/hidden/BUILD.buri", "library {}\n");
    scratch.write("lib/hidden/lib.buri", ONE);
    let hidden = restrict(&scratch.path("lib/hidden"), 0o311);
    scratch.run(&["build", "//..."]).exits(0);
    scratch.run(&["build", "//lib/linked"]).exits(0);
    scratch.run(&["build", "//lib/hidden"]).exits(0);
    scratch
        .run(&["build", "//lib/dangling"])
        .exits(2)
        .says("lib/dangling has no BUILD.buri");
    drop(hidden);
}

/// A `REPO.buri` linked to a file makes its directory a repository of its own,
/// whose packages the repository around it doesn't reach, and a directory
/// named `REPO.buri` makes nothing one.
#[test]
fn a_nested_repository_is_a_repo_buri_file_even_through_a_link() {
    let scratch = Scratch::repo("rare-nested-roots");
    scratch.write("lib/b/BUILD.buri", "library {}\n");
    scratch.write("lib/b/lib.buri", ONE);
    scratch.write("lib/b/REPO.buri/notes.txt", "Not a repository.\n");
    scratch.write("shared/repo.txt", "");
    scratch.write("inner/BUILD.buri", "library {}\n");
    scratch.write("inner/lib.buri", ONE);
    std::os::unix::fs::symlink("../shared/repo.txt", scratch.path("inner/REPO.buri")).unwrap();
    scratch.run(&["build", "//..."]).exits(0);
    scratch.run(&["build", "//lib/b"]).exits(0);
    scratch
        .run(&["build", "//inner"])
        .exits(2)
        .says("inner is a repository of its own");
}

/// `buri run` of a JavaScript output where no runtime can be started says it
/// could not start the artifact and what it needs to.
#[test]
fn a_run_with_no_javascript_runtime_says_what_it_needs() {
    let scratch = Scratch::copy_of(
        "rare-run-no-runtime",
        &tests_dir().join("repositories/cli/run_passthrough/repo"),
    );
    scratch
        .run_with_env(&["run", "//cmd/echo"], &[("BURI_JS", "/nonexistent/bun")])
        .exits(2)
        .says("error: cannot execute the artifact")
        .says("`buri run` needs a JavaScript runtime; install bun, or set BURI_JS");
}

/// A suite that lists a source that isn't there, or an entry point, is told
/// so, whichever rule it is the suite of, and the sources it did list
/// still load.
#[test]
fn a_suite_listing_a_source_that_is_not_there_is_refused_in_every_rule() {
    let scratch = Scratch::repo("rare-suite-sources");
    scratch.write(
        "lib/l/BUILD.buri",
        "library {\n    test {\n        sources: [\"missing.buri\"]\n    }\n}\n",
    );
    scratch.write("lib/l/lib.buri", ONE);
    scratch.write(
        "cmd/b/BUILD.buri",
        "binary {\n    outputs: [{ platform: \"node\" }]\n\n    test {\n        sources: [\"missing.buri\"]\n    }\n}\n",
    );
    scratch.write("cmd/b/main.buri", NODE_MAIN);
    scratch.write(
        "tools/t/BUILD.buri",
        "tool {\n    generate {}\n\n    test {\n        sources: [\"missing.buri\"]\n    }\n}\n",
    );
    scratch.write(
        "tools/t/tool.buri",
        "from \"core/tool\" import { Generated, GenerateRequest };\nfrom \"platform/effect\" import { Allocator };\n\nexport fn generate<C: Allocator>(ctx: C, request: GenerateRequest<Str>): Generated {\n    Generated { modules: [], diagnostics: [], needs: [] }\n}\n",
    );
    for package in ["lib/l", "cmd/b", "tools/t"] {
        scratch
            .run(&["test", &format!("//{package}")])
            .exits(1)
            .says("missing.buri does not exist [unknown-source]");
    }
}

/// A `testing/` directory with a build file of its own is a package of its
/// own, and the library beside it is not told to declare it.
#[test]
fn a_testing_directory_that_is_a_package_is_not_the_librarys_surface() {
    let scratch = Scratch::repo("rare-testing-package");
    scratch.write("lib/a/BUILD.buri", "library {}\n");
    scratch.write("lib/a/lib.buri", ONE);
    scratch.write("lib/a/testing/BUILD.buri", "library {}\n");
    scratch.write("lib/a/testing/lib.buri", ONE);
    scratch.run(&["build", "//lib/a"]).ok();
}

/// A file nested as deep as the parser allows is swept like any other.
///
/// The sweep compiles every target on a thread of its own, and every stage
/// after parsing walks the tree by recursion. That thread had the platform's
/// default stack rather than the one `buri lint` runs on, so a chain of `else
/// if`s the command line lints overflowed it and took the server down.
#[test]
fn a_deeply_nested_file_is_swept_like_the_command_line_lints_it() {
    let scratch = Scratch::repo("rare-deep-sweep");
    let chain: String = (0..2_000)
        .map(|i| format!("if (x == {i}) {{ {i} }} else "))
        .collect();
    scratch.write("lib/deep/BUILD.buri", "library {\n}\n");
    scratch.write(
        "lib/deep/lib.buri",
        &format!("export fn pick(x: I32): I32 {{\n    {chain}{{ -1 }}\n}}\n"),
    );
    scratch.run(&["lint", "//lib/deep"]).ok();
    let pull = r#"{"jsonrpc": "2.0", "id": 2, "method": "workspace/diagnostic", "params": {"previousResultIds": []}}"#;
    scratch
        .run_with_stdin(
            &["lsp"],
            &session(
                &scratch,
                &[INITIALIZE.to_string(), INITIALIZED.to_string(), pull.to_string(), SHUTDOWN.to_string(), EXIT.to_string()],
            ),
        )
        .ok()
        .says(&format!(
            r#"{{"items":[],"kind":"full","resultId":"2","uri":"file://{}/lib/deep/lib.buri","version":null}}"#,
            scratch.root.display()
        ));
}

/// In an editor's schedule a sweep publishes when it lands, with no request
/// waiting for it: the server is sitting idle at its input, and the worker
/// wakes it.
///
/// Deterministic without a clock: the only thing that publishes the error is
/// the landed sweep, and the test reads until it arrives.
#[test]
fn a_sweep_publishes_when_it_lands_on_an_idle_server() {
    let scratch = Scratch::repo("rare-idle-sweep");
    scratch.write("lib/a/BUILD.buri", "library {\n}\n");
    scratch.write("lib/a/lib.buri", ONE);
    scratch.write(
        "lib/b/BUILD.buri",
        "library {\n    dependencies: [\"//lib/a\"]\n}\n",
    );
    scratch.write(
        "lib/b/lib.buri",
        "from \"//lib/a\" import { one };\n\nexport fn two(): Int {\n    one() + 1\n}\n",
    );
    let initialize = r#"{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"rootUri": "file://<scratch>", "initializationOptions": {"analysis": "asynchronous"}}}"#;
    let pull = |id: u32| {
        format!(
            r#"{{"jsonrpc": "2.0", "id": {id}, "method": "workspace/diagnostic", "params": {{"previousResultIds": []}}}}"#
        )
    };
    let mut server = Server::start(&scratch);
    for line in [
        initialize.to_string(),
        INITIALIZED.to_string(),
        did_open(&scratch, "lib/a/lib.buri"),
        pull(2),
    ] {
        server.send(&scratch, &line);
    }
    server.answer(2);
    // `one` renamed: `lib/b/lib.buri`, which nobody has open, no longer
    // compiles, and only a sweep reaches it.
    scratch.write("lib/a/lib.buri", "export fn won(): Int {\n    1\n}\n");
    for line in [did_change(&scratch, "lib/a/lib.buri"), pull(3)] {
        server.send(&scratch, &line);
    }
    server.answer(3);
    server.read_until("`one`");
    server.send(&scratch, SHUTDOWN);
    server.send(&scratch, EXIT);
    server.finish().ok();
}

/// A sweep that lands after its repository stopped opening says nothing about
/// it.
///
/// The worker reads the files a sweep was handed with, and `REPO.buri` was
/// open in the editor then. Closed, the copy on disk is what the server
/// reads, and that is not UTF-8: nothing in the repository can be analysed,
/// so the type error the sweep found is not published.
#[test]
fn a_sweep_landing_on_a_repository_that_no_longer_opens_is_not_published() {
    let scratch = Scratch::repo("rare-sweep-unopened");
    scratch.write("lib/a/BUILD.buri", "library {\n}\n");
    scratch.write("lib/a/lib.buri", ONE);
    let initialize = r#"{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"rootUri": "file://<scratch>", "initializationOptions": {"analysis": "deferred"}}}"#;
    let pull = |id: u32| {
        format!(
            r#"{{"jsonrpc": "2.0", "id": {id}, "method": "workspace/diagnostic", "params": {{"previousResultIds": []}}}}"#
        )
    };
    let close = r#"{"jsonrpc": "2.0", "method": "textDocument/didClose", "params": {"textDocument": {"uri": "file://<scratch>/REPO.buri"}}}"#;
    let wait = r#"{"jsonrpc": "2.0", "id": 4, "method": "buri/awaitAnalysis", "params": {}}"#;
    let mut server = Server::start(&scratch);
    for line in [
        initialize.to_string(),
        INITIALIZED.to_string(),
        did_open(&scratch, "REPO.buri"),
        did_open(&scratch, "lib/a/lib.buri"),
        pull(2),
    ] {
        server.send(&scratch, &line);
    }
    server.answer(2);
    let mut broken = scratch.read("REPO.buri").into_bytes();
    broken.extend_from_slice(b"# \xff\n");
    std::fs::write(scratch.path("REPO.buri"), broken).unwrap();
    scratch.write("lib/a/lib.buri", "export fn one(): Int {\n    \"one\"\n}\n");
    for line in [did_change(&scratch, "lib/a/lib.buri"), pull(3)] {
        server.send(&scratch, &line);
    }
    server.answer(3);
    server.send(&scratch, close);
    server.send(&scratch, wait);
    server.answer(4);
    server.send(&scratch, SHUTDOWN);
    server.send(&scratch, EXIT);
    server
        .finish()
        .ok()
        .says("this repository will not open")
        .says(r#""swept":2"#)
        .silent_about("found `Str`");
}

/// CLI and compiler corner paths: unknown command with `--`, empty native test
/// suite, typed `self` followed by another parameter, wrong argument count on a
/// second trait in a module, and an effect method inside a contract within an
/// effect implementation.
#[test]
fn cli_and_compiler_corner_paths() {
    let scratch = Scratch::repo("rare-cli-compiler-corners");

    // Unknown command followed by `--` reports the unknown command rather than
    // rejecting `--`.
    scratch.run(&["bogus", "--"]).exits(2).says("bogus");

    // A test source with zero `test` items compiles and reports 0 tests cleanly.
    scratch.write(
        "lib/empty_suite/BUILD.buri",
        "library {\n    test {\n        sources: [\"test/empty.buri\"]\n    }\n}\n",
    );
    scratch.write("lib/empty_suite/lib.buri", ONE);
    scratch.write(
        "lib/empty_suite/test/empty.buri",
        "fn helper(): Int {\n    1\n}\n",
    );
    scratch.run(&["test", "//lib/empty_suite"]).ok();

    // Typed `self` followed by a comma and another parameter recovers cleanly.
    scratch.write("lib/typed_self/BUILD.buri", "library {\n}\n");
    scratch.write(
        "lib/typed_self/lib.buri",
        "struct Box { x: Int }\nimpl Box {\n    fn area(self: 1, scale: Int): Int {\n        self.x * scale\n    }\n}\n",
    );
    scratch
        .run(&["build", "//lib/typed_self"])
        .exits(1)
        .says("typed-self");

    // Wrong argument count on a method of the second trait in a module.
    scratch.write("lib/second_trait/BUILD.buri", "library {\n}\n");
    scratch.write(
        "lib/second_trait/lib.buri",
        "trait First {\n    fn a(self): Int;\n}\ntrait Second {\n    fn m(self, x: Int): Int;\n}\nexport fn bad<T: Second>(v: T): Int {\n    v.m()\n}\n",
    );
    scratch
        .run(&["build", "//lib/second_trait"])
        .exits(1)
        .says("argument-count");

    // Calling a bound effect method inside a `requires` contract within an
    // effect package triggers `effect-in-contract` via `check_contract_trait_purity`.
    scratch.write("platform/effect/ping/BUILD.buri", "library {\n}\n");
    scratch.write(
        "platform/effect/ping/lib.buri",
        "export effect Ping {\n    fn ping(self): Int;\n}\nexport fn check<P: Ping>(p: P): Int\n    requires (p.ping() > 0)\n{\n    p.ping()\n}\n",
    );
    scratch
        .run(&["build", "//platform/effect/ping"])
        .exits(1)
        .says("effect-in-contract");
}

/// Language-server corner paths: derive implementations, effect hover,
/// build-file semantic tokens (comments, bool/ident, escapes, range), nested
/// and empty-callee dot-completions, match scrutinee vs arm dot-completions,
/// unplaceable and whitespace-only code actions, empty-rule unlisted files,
/// repo-root stray files, invalid JSON-RPC params, and broken `REPO.buri` pull
/// diagnostics (with and without `relatedDocumentSupport`).
#[test]
fn lsp_corner_paths() {
    let scratch = Scratch::repo("rare-lsp-corners");
    scratch.write(
        "lib/a/BUILD.buri",
        "library {\n    sources: [\"other.buri\"]\n}\n",
    );
    scratch.write(
        "lib/a/other.buri",
        "export fn other_file(): Int {\n    1\n}\n",
    );
    scratch.write(
        "lib/a/lib.buri",
        concat!(
            "from \"core/equal\" import { Equal };\n", // 0
            "from \"core/hash\" import { Hash };\n",   // 1
            "export struct Foo {\n",                   // 2
            "    export x: Int,\n",                    // 3
            "}\n",                                     // 4
            "derive Equal, Hash for Foo;\n",           // 5
            "export struct Bar {\n",                   // 6
            "    export y: Int,\n",                    // 7
            "}\n",                                     // 8
            "derive Equal for Bar;\n",                 // 9
            "export effect Clock {\n",                 // 10
            "    fn now(self): Int;\n",                // 11
            "}\n",                                     // 12
            "export enum Color {\n",                   // 13
            "    Red,\n",                              // 14
            "    Blue,\n",                             // 15
            "}\n",                                     // 16
            "fn take(n: Int, c: Color): Int {\n",      // 17
            "    0\n",                                 // 18
            "}\n",                                     // 19
            "fn id(x: Int): Int {\n",                  // 20
            "    x\n",                                 // 21
            "}\n",                                     // 22
            "export fn comp_match(c: Color): Int {\n", // 23
            "    match (c) {\n",                       // 24
            "        .Red => 0,\n",                    // 25
            "        .Blue => 1,\n",                   // 26
            "    }\n",                                 // 27
            "}\n",                                     // 28
            "export fn comp_scrut(): Int {\n",         // 29
            "    match (id(.x)) {\n",                  // 30
            "        0 => 0,\n",                       // 31
            "        _ => 1,\n",                       // 32
            "    }\n",                                 // 33
            "}\n",                                     // 34
            "export fn comp(c: Color): Int {\n",       // 35
            "    let _ = take(id(1), .);\n",           // 36
            "    let _ = ((.));\n",                    // 37
            "    let _ = [.];\n",                      // 38
            "    let _: Color = .;\n",                 // 39
            "    0\n",                                 // 40
            "}\n",                                     // 41
        ),
    );
    // Duplicate source in BUILD.buri: `buri gen` deduplicates it with an empty
    // diff summary, exercising the fallback code-action title.
    scratch.write(
        "lib/fmt/BUILD.buri",
        "library {\n    sources: [\"a.buri\", \"a.buri\"]\n}\n",
    );
    scratch.write("lib/fmt/lib.buri", ONE);
    scratch.write("lib/fmt/a.buri", "export fn a(): Int {\n    1\n}\n");
    // Dual library+binary package with an unreachable orphan `.buri` file.
    scratch.write("lib/both/BUILD.buri", "library {\n}\n\nbinary {\n}\n");
    scratch.write("lib/both/lib.buri", ONE);
    scratch.write("lib/both/main.buri", NODE_MAIN);
    scratch.write(
        "lib/both/orphan.buri",
        "export fn orphan(): Int {\n    1\n}\n",
    );
    // Stray `.buri` files at repo root outside any package.
    scratch.write("stray.buri", ONE);
    scratch.write("stray2.buri", ONE);

    let build_tokens_text = "# header comment\nlibrary {\n    # inner\n    flag: true\n    other: false\n    kind: JS\n    note: \"a\\\"b\"\n}\n";
    let open_build = format!(
        r#"{{"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {{"textDocument": {{"uri": "file://<scratch>/lib/a/BUILD.buri", "languageId": "buri", "version": 1, "text": {}}}}}}}"#,
        quoted(build_tokens_text)
    );
    let lines = vec![
        INITIALIZE.to_string(),
        INITIALIZED.to_string(),
        did_open(&scratch, "lib/a/lib.buri"),
        did_open(&scratch, "lib/fmt/BUILD.buri"),
        did_open(&scratch, "lib/both/orphan.buri"),
        // 0. Closed repo-root stray files BEFORE any target-None analysis is cached:
        //    hover hits `!closure.contains(&path)`, empty-prefix completion hits `lexical("")`,
        //    diagnostic caches `(root, None)` without `stray2.buri`, and documentLink on
        //    `stray2.buri` hits missing `session.map` entry in `links::imports`.
        r#"{"jsonrpc": "2.0", "id": 23, "method": "textDocument/hover", "params": {"textDocument": {"uri": "file://<scratch>/stray.buri"}, "position": {"line": 0, "character": 11}}}"#.to_string(),
        r#"{"jsonrpc": "2.0", "id": 29, "method": "textDocument/completion", "params": {"textDocument": {"uri": "file://<scratch>/stray.buri"}, "position": {"line": 1, "character": 0}}}"#.to_string(),
        r#"{"jsonrpc": "2.0", "id": 31, "method": "textDocument/diagnostic", "params": {"textDocument": {"uri": "file://<scratch>/stray.buri"}}}"#.to_string(),
        r#"{"jsonrpc": "2.0", "id": 24, "method": "textDocument/documentLink", "params": {"textDocument": {"uri": "file://<scratch>/stray2.buri"}}}"#.to_string(),
        // 1. textDocument/implementation on Foo (line 2, col 15) and Equal (line 5, col 8).
        r#"{"jsonrpc": "2.0", "id": 10, "method": "textDocument/implementation", "params": {"textDocument": {"uri": "file://<scratch>/lib/a/lib.buri"}, "position": {"line": 2, "character": 15}}}"#.to_string(),
        r#"{"jsonrpc": "2.0", "id": 11, "method": "textDocument/implementation", "params": {"textDocument": {"uri": "file://<scratch>/lib/a/lib.buri"}, "position": {"line": 5, "character": 8}}}"#.to_string(),
        // 2. textDocument/hover on `effect Clock` (line 10, col 15).
        r#"{"jsonrpc": "2.0", "id": 12, "method": "textDocument/hover", "params": {"textDocument": {"uri": "file://<scratch>/lib/a/lib.buri"}, "position": {"line": 10, "character": 15}}}"#.to_string(),
        // 3. Completions (while `lib/a/BUILD.buri` is still valid with `sources: ["other.buri"]`):
        //    nested call arg, empty callee, bracket `[.]`, annotated enum, match scrutinee, match arm.
        r#"{"jsonrpc": "2.0", "id": 15, "method": "textDocument/completion", "params": {"textDocument": {"uri": "file://<scratch>/lib/a/lib.buri"}, "position": {"line": 36, "character": 25}}}"#.to_string(),
        r#"{"jsonrpc": "2.0", "id": 16, "method": "textDocument/completion", "params": {"textDocument": {"uri": "file://<scratch>/lib/a/lib.buri"}, "position": {"line": 37, "character": 15}}}"#.to_string(),
        r#"{"jsonrpc": "2.0", "id": 30, "method": "textDocument/completion", "params": {"textDocument": {"uri": "file://<scratch>/lib/a/lib.buri"}, "position": {"line": 38, "character": 14}}}"#.to_string(),
        r#"{"jsonrpc": "2.0", "id": 17, "method": "textDocument/completion", "params": {"textDocument": {"uri": "file://<scratch>/lib/a/lib.buri"}, "position": {"line": 39, "character": 20}}}"#.to_string(),
        // Inside `match (id(.x))` scrutinee (before scrutinee.span.end) and inside `match (c)` arm `.Red` (after scrutinee.span.end).
        r#"{"jsonrpc": "2.0", "id": 18, "method": "textDocument/completion", "params": {"textDocument": {"uri": "file://<scratch>/lib/a/lib.buri"}, "position": {"line": 30, "character": 15}}}"#.to_string(),
        r#"{"jsonrpc": "2.0", "id": 19, "method": "textDocument/completion", "params": {"textDocument": {"uri": "file://<scratch>/lib/a/lib.buri"}, "position": {"line": 25, "character": 9}}}"#.to_string(),
        // 4. Open modified BUILD.buri for semanticTokens/full and semanticTokens/range (narrow slice).
        open_build,
        r#"{"jsonrpc": "2.0", "id": 13, "method": "textDocument/semanticTokens/full", "params": {"textDocument": {"uri": "file://<scratch>/lib/a/BUILD.buri"}}}"#.to_string(),
        r#"{"jsonrpc": "2.0", "id": 14, "method": "textDocument/semanticTokens/range", "params": {"textDocument": {"uri": "file://<scratch>/lib/a/BUILD.buri"}, "range": {"start": {"line": 3, "character": 0}, "end": {"line": 4, "character": 15}}}}"#.to_string(),
        // 5. Code action on duplicate-source BUILD.buri with empty gen summary.
        r#"{"jsonrpc": "2.0", "id": 20, "method": "textDocument/codeAction", "params": {"textDocument": {"uri": "file://<scratch>/lib/fmt/BUILD.buri"}, "range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 30}}, "context": {"diagnostics": [{"code": "duplicate-source", "message": "duplicate", "range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 30}}}]}}}"#.to_string(),
        // 6. Code action on unplaceable orphan in dual library+binary package.
        r#"{"jsonrpc": "2.0", "id": 21, "method": "textDocument/codeAction", "params": {"textDocument": {"uri": "file://<scratch>/lib/both/orphan.buri"}, "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}, "context": {"diagnostics": [{"code": "unused-source", "message": "unused", "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}}]}}}"#.to_string(),
        // 8. Invalid JSON-RPC params (-32602) & empty file-op notifications.
        r#"{"jsonrpc": "2.0", "id": 25, "method": "textDocument/codeAction", "params": {}}"#.to_string(),
        r#"{"jsonrpc": "2.0", "id": 26, "method": "textDocument/codeAction", "params": {"textDocument": {"uri": "file://<scratch>/lib/a/lib.buri"}}}"#.to_string(),
        r#"{"jsonrpc": "2.0", "id": 27, "method": "textDocument/codeAction", "params": {"textDocument": {"uri": "file://<scratch>/lib/a/lib.buri"}, "range": {"start": {"line": 0, "character": 0}}}}"#.to_string(),
        r#"{"jsonrpc": "2.0", "id": 28, "method": "textDocument/selectionRange", "params": {"textDocument": {"uri": "file://<scratch>/lib/a/lib.buri"}}}"#.to_string(),
        r#"{"jsonrpc": "2.0", "method": "workspace/didDeleteFiles", "params": {}}"#.to_string(),
        r#"{"jsonrpc": "2.0", "method": "workspace/didRenameFiles", "params": {}}"#.to_string(),
        SHUTDOWN.to_string(),
        EXIT.to_string(),
    ];
    let run = scratch.run_with_stdin(&["lsp"], &session(&scratch, &lines));
    run.ok()
        .says(r#""character":23,"line":5"#)
        .says(r#""character":17,"line":9"#)
        .says(r#""id":29,"jsonrpc":"2.0","result":[]"#)
        .says("effect Clock")
        .says("write BUILD.buri as `buri gen` would")
        .says("-32602");

    // Package with empty BUILD.buri (target == None) + open unlisted `.buri`.
    let empty_pkg = Scratch::repo("rare-lsp-empty-pkg");
    empty_pkg.write("lib/empty/BUILD.buri", "\n");
    empty_pkg.write("lib/empty/extra.buri", ONE);
    let empty_lines = vec![
        INITIALIZE.to_string(),
        INITIALIZED.to_string(),
        did_open(&empty_pkg, "lib/empty/extra.buri"),
        r#"{"jsonrpc": "2.0", "id": 2, "method": "textDocument/hover", "params": {"textDocument": {"uri": "file://<scratch>/lib/empty/extra.buri"}, "position": {"line": 0, "character": 11}}}"#.to_string(),
        SHUTDOWN.to_string(),
        EXIT.to_string(),
    ];
    empty_pkg
        .run_with_stdin(&["lsp"], &session(&empty_pkg, &empty_lines))
        .ok()
        .says("fn one(): Int");

    // Unreadable (non-UTF-8) REPO.buri triggers `load_error` in pull
    // diagnostics (with and without relatedDocumentSupport) and lexical
    // fallback completion with an empty prefix.
    let broken = Scratch::repo("rare-lsp-broken-repo");
    std::fs::write(broken.path("REPO.buri"), b"# \xff\n").unwrap();
    broken.write("lib/a/BUILD.buri", "library {\n}\n");
    broken.write("lib/a/lib.buri", "export fn one(): Int {\n    1\n}\n");

    let init_related = r#"{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"rootUri": "file://<scratch>", "capabilities": {"textDocument": {"diagnostic": {"relatedDocumentSupport": true}}}}}"#;
    let related_lines = vec![
        init_related.to_string(),
        INITIALIZED.to_string(),
        did_open(&broken, "lib/a/lib.buri"),
        r#"{"jsonrpc": "2.0", "id": 2, "method": "textDocument/diagnostic", "params": {"textDocument": {"uri": "file://<scratch>/lib/a/lib.buri"}}}"#.to_string(),
        r#"{"jsonrpc": "2.0", "id": 3, "method": "textDocument/diagnostic", "params": {"textDocument": {"uri": "file://<scratch>/REPO.buri"}}}"#.to_string(),
        r#"{"jsonrpc": "2.0", "id": 4, "method": "workspace/diagnostic", "params": {"previousResultIds": []}}"#.to_string(),
        // Empty-prefix completion when analysis cannot load -> lexical("") early return.
        r#"{"jsonrpc": "2.0", "id": 5, "method": "textDocument/completion", "params": {"textDocument": {"uri": "file://<scratch>/lib/a/lib.buri"}, "position": {"line": 1, "character": 0}}}"#.to_string(),
        SHUTDOWN.to_string(),
        EXIT.to_string(),
    ];
    broken
        .run_with_stdin(&["lsp"], &session(&broken, &related_lines))
        .ok()
        .says("relatedDocuments")
        .says("REPO.buri");

    let plain_lines = vec![
        INITIALIZE.to_string(),
        INITIALIZED.to_string(),
        did_open(&broken, "lib/a/lib.buri"),
        r#"{"jsonrpc": "2.0", "id": 2, "method": "textDocument/diagnostic", "params": {"textDocument": {"uri": "file://<scratch>/lib/a/lib.buri"}}}"#.to_string(),
        SHUTDOWN.to_string(),
        EXIT.to_string(),
    ];
    broken
        .run_with_stdin(&["lsp"], &session(&broken, &plain_lines))
        .ok()
        .says("REPO.buri");
}
