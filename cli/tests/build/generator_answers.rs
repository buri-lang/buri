//! How a build reads a tool's answer: however its JSON is spelled, and with
//! the same words as before where it is not an answer.
//!
//! ```text
//! cargo test -p buri --test build generator_answers::
//! ```

use crate::harness::{indent, Run, Scratch};

const TOOL: &str = r#"from "core/tool" import { Generated, GenerateRequest };
from "platform/effect" import { Allocator };

export fn generate<C: Allocator>(ctx: C, request: GenerateRequest<Str>): Generated {
    Generated { modules: [], diagnostics: [], needs: [] }
}
"#;

/// A repository whose `//lib/wire` has one module, `alpha`, generated from
/// `alpha.txt` by a shell script that answers with `answer.json`.
fn answering(name: &str) -> Scratch {
    let scratch = Scratch::repo(name);
    scratch.write("tools/gen/BUILD.buri", "tool {\n    generate {}\n}\n");
    scratch.write("tools/gen/tool.buri", TOOL);
    scratch.write(
        "lib/wire/BUILD.buri",
        "library {\n    generators: [\n        { tool: \"//tools/gen\", inputs: [\"alpha.txt\"] },\n    ]\n}\n",
    );
    scratch.write("lib/wire/alpha.txt", "alpha is one\n");
    scratch.write(
        "lib/wire/lib.buri",
        "from \"//lib/wire/alpha\" export { alpha };\n",
    );
    scratch.replace_the_tool(
        "//lib/wire",
        &format!(
            "#!/bin/sh\nwhile read -r line; do printf '%s\\n' \"$line\" > '{}'; cat '{}'; done\n",
            scratch.path("asked.txt").display(),
            scratch.path("answer.json").display()
        ),
    );
    scratch
}

/// The answer that makes `alpha` a `Str` where its type says `Int`, with an
/// anchor from the `"x"` to the word `one` of `alpha.txt`.
const ANSWER: &str = r#"{"modules":[{"name":"alpha","text":"export let alpha: Int = \"x\";\n","anchors":[{"start":24,"end":27,"file":"lib/wire/alpha.txt","span":{"start":9,"end":12}}]}],"diagnostics":[],"needs":[]}"#;

/// The editor's finding on `alpha.txt`, at `one`.
const AT_ONE: &str = r#"{"items":[{"code":"type-mismatch","message":"expected `Int`, found `Str`","range":{"end":{"character":12,"line":0},"start":{"character":9,"line":0}},"severity":1,"source":"buri"}],"kind":"full","resultId":"1"}"#;

/// Builds `//lib/wire` with `answer` as the tool's answer, after an edit to
/// the input that keeps `one` where it was, so the build asks again.
fn build_answering(scratch: &Scratch, answer: &str, round: usize) -> Run {
    scratch.write("answer.json", &format!("{answer}\n"));
    scratch.write(
        "lib/wire/alpha.txt",
        &format!("alpha is one{}\n", "\n".repeat(round)),
    );
    scratch.run_with_env(&["build", "//lib/wire"], &[("BURI_PROFILE", "1")])
}

/// What the editor says about `alpha.txt`.
fn finding_in_the_input(scratch: &Scratch) -> String {
    let run = scratch.run_with_stdin(
        &["lsp"],
        &session(
            scratch,
            &[r#"{"jsonrpc": "2.0", "id": 2, "method": "textDocument/diagnostic", "params": {"textDocument": {"uri": "file://<scratch>/lib/wire/alpha.txt"}}}"#],
        ),
    );
    run.ok();
    let head = "{\"id\":2,\"jsonrpc\":\"2.0\",\"result\":";
    let at = run
        .stdout
        .find(head)
        .unwrap_or_else(|| panic!("no reply 2:\n{}", indent(&run.all())));
    let rest = &run.stdout[at + head.len()..];
    let end = rest.find("Content-Length").unwrap_or(rest.len());
    rest[..end]
        .strip_suffix('}')
        .unwrap_or(&rest[..end])
        .to_string()
}

/// The count `BURI_PROFILE` gives `name`, as in `tool processes 1`.
fn counted(run: &Run, name: &str) -> u64 {
    let all = run.all();
    all.lines()
        .find_map(|l| l.strip_prefix(&format!("{name} "))?.trim().parse().ok())
        .unwrap_or_else(|| panic!("no `{name}` count in\n{}", indent(&all)))
}

/// **An answer reads alike however its JSON is spelled.** Fields in any
/// order, whitespace between tokens, fields no answer has, escapes in its
/// strings: the editor's finding lands on the word the anchor names each time.
/// An answer naming a field twice is read by its last, as JSON readers do.
#[test]
fn an_answer_reads_alike_however_its_json_is_spelled() {
    let scratch = answering("answers-spelled");
    let spellings = [
        ANSWER.to_string(),
        r#" { "needs" : [ ] , "extra" : { "a" : [ 1 , 2.5 , null , true ] } ,
            "modules" : [ { "anchors" : [ { "span" : { "end" : 12 , "x" : 0 , "start" : 9 } , "file" : "lib\/wire\/alpha.txt" ,
            "note" : "\u00e9" , "end" : 27 , "start" : 24 } ] , "seen" : false , "text" : "export let alpha: Int = \u0022x\u0022;\n" ,
            "name" : "alpha" } ] , "diagnostics" : [ ] } "#
            .replace('\n', " "),
        ANSWER.replace(
            r#""anchors":["#,
            r#""anchors":[{"start":0,"end":6,"file":"lib/wire/alpha.txt","span":{"start":0,"end":5}}],"anchors":["#,
        ),
        ANSWER.replace(
            r#""anchors":["#,
            r#""anchors":[{"start":0,"end":6,"file":"lib/wire/alpha.txt","span":{"start":0,"end":5}},"#,
        ),
        ANSWER.replace("lib/wire/alpha.txt", r"lib\/wire\/alpha.txt"),
        ANSWER.replace("}}]}]", "}} ]}]"),
        ANSWER.replace(
            r#"{"modules":["#,
            r#"{"modules":[{"name":"alpha","text":"export let alpha: Int = 1;\n","anchors":[]}],"modules":["#,
        ),
    ];
    for (round, answer) in spellings.iter().enumerate() {
        build_answering(&scratch, answer, round + 1)
            .exits(1)
            .says("error: expected `Int`, found `Str` [type-mismatch]");
        assert_eq!(finding_in_the_input(&scratch), AT_ONE, "answer:\n{answer}");
    }
}

/// **An answer's modules are read straight from its text.** None of an
/// answer's anchors becomes a JSON value first; only an answer that is not
/// the usual shape, here one naming a module's `anchors` twice, is read that
/// way.
#[test]
fn an_answer_s_anchors_are_read_without_a_json_value() {
    let scratch = answering("answers-read-straight");
    let run = build_answering(&scratch, ANSWER, 1);
    assert_eq!(counted(&run, "anchors read as JSON values"), 0);
    let twice = ANSWER.replace(r#""anchors":["#, r#""anchors":[],"anchors":["#);
    let run = build_answering(&scratch, &twice, 2);
    assert_eq!(counted(&run, "anchors read as JSON values"), 1);
}

/// **A build reads no anchor written the way tools write them.** Only the
/// editor asks where generated text came from, so an answer's anchors, written
/// compactly with their fields in order, wait until it does; anchors spelled
/// any other way are read with their answer.
#[test]
fn a_build_leaves_an_answer_s_anchors_unread() {
    let scratch = answering("answers-anchors-unread");
    let run = build_answering(&scratch, ANSWER, 1);
    assert_eq!(counted(&run, "anchors read"), 0);
    let spaced = ANSWER.replace(r#""anchors":["#, r#""anchors":[ "#);
    let run = build_answering(&scratch, &spaced, 2);
    assert_eq!(counted(&run, "anchors read"), 1);
}

/// **An answer that is not one says so in the words it always did.** An
/// offset with a fraction, a module with no `text`, a list that is not a
/// list, a line that is not JSON, a line that stops inside a string.
#[test]
fn an_answer_that_is_not_one_says_what_is_wrong() {
    let scratch = answering("answers-wrong");
    let wrong = [
        (
            ANSWER.replace(r#""start":24"#, r#""start":24.0"#),
            "an anchor has no `start`",
        ),
        (
            ANSWER.replace(r#""start":9"#, r#""start":-9"#),
            "an anchor has no `span`",
        ),
        (
            ANSWER.replace(r#""text":"export let alpha: Int = \"x\";\n","#, ""),
            "a module has no `text`",
        ),
        (
            ANSWER
                .replace(r#""anchors":[{"#, r#""anchors":{"#)
                .replace("}}]}]", "}}}]"),
            "`anchors` is not a list",
        ),
        (
            ANSWER.replace(r#""needs":[]}"#, r#""needs":[],}"#),
            "the tool's answer is not JSON",
        ),
        (
            ANSWER[..ANSWER.find("Int").unwrap()].to_string(),
            "the tool's answer is not JSON",
        ),
    ];
    for (round, (answer, says)) in wrong.iter().enumerate() {
        build_answering(&scratch, answer, round + 1)
            .exits(1)
            .says(says)
            .silent_about("[type-mismatch]");
    }
}

/// **A request carries an input as it is.** Quotes, a backslash, a tab, a
/// control character and text past ASCII reach the tool escaped, and only
/// those.
#[test]
fn a_request_carries_an_input_with_its_escapes() {
    let scratch = answering("answers-request");
    scratch.write("answer.json", &format!("{ANSWER}\n"));
    scratch.write(
        "lib/wire/alpha.txt",
        "alpha is one \"q\" \\ \t \u{1} é / done\n",
    );
    scratch.run(&["build", "//lib/wire"]).exits(1);
    let asked = scratch.read("asked.txt");
    assert!(
        asked.contains(r#""alpha is one \"q\" \\ \t \u0001 é / done\n""#),
        "the input did not reach the tool as it is:\n{}",
        indent(&asked)
    );
}

/// Frames one JSON-RPC message per line, `<scratch>` being the repository,
/// between an `initialize` and a `shutdown`.
fn session(scratch: &Scratch, lines: &[&str]) -> Vec<u8> {
    let mut all = vec![
        r#"{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"rootUri": "file://<scratch>"}}"#,
        r#"{"jsonrpc": "2.0", "method": "initialized", "params": {}}"#,
    ];
    all.extend(lines);
    all.extend([
        r#"{"jsonrpc": "2.0", "id": 99, "method": "shutdown"}"#,
        r#"{"jsonrpc": "2.0", "method": "exit"}"#,
    ]);
    let mut out = Vec::new();
    for line in all {
        let line = line.replace("<scratch>", &scratch.root.display().to_string());
        out.extend_from_slice(format!("Content-Length: {}\r\n\r\n{line}", line.len()).as_bytes());
    }
    out
}
