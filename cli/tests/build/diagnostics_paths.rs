//! How the toolchain reports, whatever it is reporting about: messages from
//! an editor in JSON, a source file too big to hold, a mistake on a line too
//! long to print, a mistake beside an unclosed block, and the profile switch.
use crate::harness::*;

/// Each message with the `Content-Length` framing the protocol uses.
fn framed(messages: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    for m in messages {
        out.extend_from_slice(format!("Content-Length: {}\r\n\r\n", m.len()).as_bytes());
        out.extend_from_slice(m.as_bytes());
    }
    out
}

/// The server's replies to requests for a method it doesn't have, each
/// naming the id it was sent back as the server read it.
fn echoed_ids(stdout: &str) -> Vec<String> {
    stdout
        .split("Content-Length")
        .filter(|m| m.contains("is not implemented"))
        .map(|m| {
            let at = m.find("\"id\":").unwrap() + 5;
            let rest = &m[at..];
            rest[..rest.find(",\"jsonrpc\"").unwrap()].to_string()
        })
        .collect()
}

/// A request id comes back as the server read it, so an id is a window on the
/// JSON reader: escapes, surrogate pairs, an unpaired surrogate, numbers too
/// big for an integer, and every literal.
#[test]
fn the_server_reads_every_json_spelling_of_an_id() {
    let scratch = Scratch::repo("diagnostics-json-ids");
    let ids = [
        r#""😀""#,
        r#""\ud83d\ude00""#,
        r#""<\ud800\u0041>""#,
        r#""<\ud800x>""#,
        r#""<\ud800\n>""#,
        r#""é\t\/\b\f\r""#,
        "99999999999999999999",
        "-1.5e2",
        "[true,false,null]",
    ];
    let mut messages = vec![r#"{"id":0,"method":"initialize","params":{}}"#.to_string()];
    for id in ids {
        messages.push(format!(r#"{{"id":{id},"method":"buri/notAMethod"}}"#));
    }
    messages.push(r#"{"id":1,"method":"shutdown"}"#.to_string());
    messages.push(r#"{"method":"exit"}"#.to_string());
    let messages: Vec<&str> = messages.iter().map(String::as_str).collect();
    let run = scratch.run_with_stdin(&["lsp"], &framed(&messages));
    run.ok();
    assert_eq!(
        echoed_ids(&run.stdout),
        [
            "\"😀\"",
            "\"😀\"",
            "\"<\u{fffd}A>\"",
            "\"<\u{fffd}x>\"",
            "\"<\u{fffd}\\n>\"",
            "\"é\\t/\\u0008\\u000c\\r\"",
            "1e20",
            "-150.0",
            "[true,false,null]",
        ]
    );
}

/// An unpaired surrogate is replaced, and the escape after it is still read.
#[test]
fn an_escape_after_an_unpaired_surrogate_is_kept() {
    let scratch = Scratch::repo("diagnostics-json-surrogate");
    let run = scratch.run_with_stdin(
        &["lsp"],
        &framed(&[
            r#"{"id":0,"method":"initialize","params":{}}"#,
            r#"{"id":"<\ud800A>","method":"buri/notAMethod"}"#,
            r#"{"id":1,"method":"shutdown"}"#,
            r#"{"method":"exit"}"#,
        ]),
    );
    run.ok();
    assert_eq!(echoed_ids(&run.stdout), ["\"<\u{fffd}A>\""]);
}

/// A message that isn't JSON is answered with why, and the session goes on.
#[test]
fn a_message_that_is_not_json_says_why() {
    let scratch = Scratch::repo("diagnostics-json-malformed");
    let cases = [
        (r#"{"a":1} x"#, "trailing data at byte 8"),
        (r#"{"a" 1}"#, "expected `:` at byte 5"),
        ("nul", "expected `null` at byte 0"),
        (r#""\q""#, "unknown escape `\\q`"),
        (r#""\u12""#, "a \\u escape needs four digits, at byte 3"),
        (r#""\u123é""#, "a \\u escape needs four digits, at byte 3"),
        (r#""\uzzzz""#, "`zzzz` is not four hex digits, at byte 3"),
        ("[1 2]", "expected `,` or `]` at byte 3"),
        (r#"{"a":1 "b":2}"#, "expected `,` or `}` at byte 7"),
        (r#""abc"#, "a string is never closed"),
        (r#""\"#, "an escape is never completed"),
        ("1e999", "`1e999` is not a finite number"),
    ];
    let mut messages: Vec<&str> = cases.iter().map(|(m, _)| *m).collect();
    messages.push(r#"{"id":1,"method":"shutdown"}"#);
    messages.push(r#"{"method":"exit"}"#);
    let run = scratch.run_with_stdin(&["lsp"], &framed(&messages));
    // `shutdown` before `initialize` is refused, so `exit` comes without a
    // shutdown, which the protocol says exits 1.
    run.exits(1);
    let said: Vec<&str> = run
        .stderr
        .lines()
        .filter_map(|l| l.strip_prefix("buri lsp: unparseable message: "))
        .collect();
    let want: Vec<&str> = cases.iter().map(|(_, why)| *why).collect();
    assert_eq!(said, want);
}

/// A source file over four gigabytes is refused by name, without being read.
/// Sparse, so the test writes no bytes.
#[test]
fn a_source_file_too_big_to_hold_is_refused() {
    let scratch = Scratch::repo("diagnostics-huge-file");
    scratch.write(
        "cmd/app/BUILD.buri",
        "binary {\n    outputs: [{ platform: \"node\" }]\n}\n",
    );
    let file = std::fs::File::create(scratch.path("cmd/app/main.buri")).unwrap();
    file.set_len(5 << 30).unwrap();
    let json = scratch.run_with_env(
        &["build", "//cmd/app", "--error-format=json"],
        &[("BURI_PROFILE", "1")],
    );
    json.exits(1);
    assert_eq!(
        json.stderr.lines().next().unwrap_or_default(),
        r#"{"severity":"error","message":"cannot read cmd/app/main.buri: the file is larger than 4294967295 bytes, which is the most one source file may hold","location":null,"fix":"check the file exists and is readable","notes":[],"related":[]}"#
    );
    let keyed = json
        .stderr
        .lines()
        .find_map(|l| l.strip_prefix("bytes keyed "))
        .expect("a `bytes keyed` count");
    assert!(
        keyed.parse::<u64>().unwrap() < 1 << 20,
        "the build read the file into a key: {keyed} bytes"
    );
}

/// A mistake on a long line of two-byte characters is shown as a window cut
/// between characters, never through one.
#[test]
fn a_long_line_of_wide_characters_is_cut_between_them() {
    let scratch = Scratch::repo("diagnostics-wide-line");
    scratch.write(
        "cmd/app/BUILD.buri",
        "binary {\n    outputs: [{ platform: \"node\" }]\n}\n",
    );
    // The variable's name moves the cut by a byte at a time, so one of these
    // lands each edge of the window inside a character.
    let functions: Vec<String> = (1..=4)
        .map(|n| {
            format!(
                "fn f{n}(): Int {{ let a = \"{}\"; let {}: Int = \"x\"; let c = \"{}\"; 0 }}",
                "é".repeat(150),
                "b".repeat(n),
                "é".repeat(200)
            )
        })
        .collect();
    scratch.write(
        "cmd/app/main.buri",
        &format!("{}\n", functions.join("\n\n")),
    );
    let run = scratch.run(&["build", "//cmd/app"]);
    run.exits(1);
    let shown: Vec<&str> = run
        .stderr
        .lines()
        .filter(|l| l.contains("Int = \"x\""))
        .collect();
    assert_eq!(shown.len(), 4, "{}", run.stderr);
    for line in shown {
        let text = line.split_once(" | ").unwrap().1;
        assert!(text.starts_with("…é") && text.ends_with("é…"), "{line}");
    }
}

/// An empty `BURI_PROFILE` is off, as `0` is.
#[test]
fn an_empty_profile_variable_prints_no_profile() {
    let scratch = Scratch::repo("diagnostics-empty-profile");
    scratch.write(
        "cmd/app/BUILD.buri",
        "binary {\n    outputs: [{ platform: \"node\" }]\n}\n",
    );
    scratch.write(
        "cmd/app/main.buri",
        "from \"node\" import { NodeHost };\n\nexport fn main(host: NodeHost): Result<(), Str> {\n    .Ok(())\n}\n",
    );
    scratch
        .run_with_env(&["build", "//cmd/app"], &[("BURI_PROFILE", "")])
        .ok()
        .silent_about("buri profile");
}

/// A native build's record whose link key was damaged, and that carries no
/// tag to show it, as a filesystem without extended attributes leaves it, is
/// passed over: the build still finds the executable and the program still
/// runs.
#[test]
fn a_damaged_build_record_is_passed_over() {
    let scratch = Scratch::repo("diagnostics-damaged-record");
    scratch.write(
        "cmd/app/BUILD.buri",
        "binary {\n    outputs: [{ platform: \"native\" }]\n}\n",
    );
    scratch.write(
        "cmd/app/main.buri",
        "from \"core/io\" import * as io;\nfrom \"native\" import { NativeHost };\nfrom \"platform/effect\" import { Allocator, Stdout };\n\nexport fn main(host: NativeHost): Result<(), Str> {\n    let ctx = context {\n        Allocator: host.alloc,\n        Stdout: host.stdout,\n    };\n    io.println(ctx, \"native\").mapErr(fn(_e) => \"could not write\")\n}\n",
    );
    scratch.run(&["build", "//cmd/app"]).ok();
    // A record opens with its parts' count and the link key's length.
    let mut damaged = 0;
    for dir in std::fs::read_dir(scratch.path(".buri/cache"))
        .unwrap()
        .flatten()
    {
        let Ok(entries) = std::fs::read_dir(dir.path()) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(text) = std::fs::read_to_string(entry.path()) else {
                continue;
            };
            if let Some(rest) = text.strip_prefix("3\n64\n") {
                std::fs::remove_file(entry.path()).unwrap();
                std::fs::write(entry.path(), format!("3\n63\n{}", &rest[1..])).unwrap();
                damaged += 1;
            }
        }
    }
    assert_eq!(damaged, 1, "no native build record was found to damage");
    scratch.run(&["build", "//cmd/app"]).ok().says("cached");
    scratch.run(&["run", "//cmd/app"]).ok().says("native");
}

/// The formatter keeps a literal's printable characters, wide ones too, and
/// writes an invisible one as an escape.
#[test]
fn a_literal_s_invisible_character_is_written_as_an_escape() {
    let scratch = Scratch::repo("diagnostics-literal-escape");
    scratch.write("lib/a/BUILD.buri", "library {}\n");
    scratch.write(
        "lib/a/lib.buri",
        "export fn f(): Str {\n    \"café \u{200b}\"\n}\n",
    );
    scratch.run(&["format", "lib/a/lib.buri"]).ok();
    assert_eq!(
        scratch.read("lib/a/lib.buri"),
        "export fn f(): Str {\n    \"café \\u{200b}\"\n}\n"
    );
}

/// A block cut off by a `)` is reported once, as unclosed, and a mistake in
/// the same function outside that block is still reported.
#[test]
fn a_mistake_beside_an_unclosed_block_is_still_reported() {
    let scratch = Scratch::repo("diagnostics-beside-unclosed");
    scratch.write("lib/a/BUILD.buri", "library {}\n");
    scratch.write(
        "lib/a/lib.buri",
        "fn id(a: Int): Int {\n    a\n}\n\nexport fn f(): Int {\n    let x: Int = \"s\";\n    let y = id({ 1 );\n    0\n}\n",
    );
    let run = scratch.run(&["build", "//lib/a"]);
    run.exits(1)
        .says("[type-mismatch]")
        .says("lib/a/lib.buri:6:18")
        .says("this block is missing its closing `}`");
}

/// A library and a binary that names one of the library's enums through a
/// namespace import, as `shapes.Shape.X`.
fn shapes_through_a_namespace(name: &str, shapes: &str) -> Scratch {
    let scratch = Scratch::repo(name);
    scratch.write(
        "lib/shapes/BUILD.buri",
        "library {\n  visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write("lib/shapes/lib.buri", shapes);
    scratch.write(
        "cmd/b/BUILD.buri",
        "binary {\n  dependencies: [\"//lib/shapes\"]\n  outputs: [{ platform: \"node\" }]\n}\n",
    );
    scratch.write(
        "cmd/b/main.buri",
        r#"from "node" import { NodeHost };
from "//lib/shapes" import * as shapes;

fn sides(s: shapes.Shape): Int {
  match (s) {
    shapes.Shape.Circle(n) => n,
    shapes.Shape.Square(n) => n,
  }
}

export fn main(host: NodeHost): Result<(), Str> {
  let a = shapes.Shape.Square;
  let b = shapes.Shape.Hexagon(6);
  let c = shapes.Shape.Heptagon { sides: 7 };
  .Ok(())
}
"#,
    );
    scratch
}

/// Which variants an enum missing its `}` declares is the parser's guess, so
/// naming one through a namespace reports nothing: the `}` is the one error.
#[test]
fn an_enum_cut_short_reports_nothing_about_its_variants_through_a_namespace() {
    let scratch = shapes_through_a_namespace(
        "diagnostics-namespaced-cut-short",
        "export enum Shape {\n  Circle(Int),\n\nexport fn area(): Int {\n  1\n}\n",
    );
    scratch
        .run(&["build", "//cmd/b"])
        .exits(1)
        .says_once("error:")
        .says("this `enum` is missing its closing `}`");
}

/// A variant a closed enum doesn't declare, named through a namespace, is an
/// unknown variant, not the enum's name used as a value.
#[test]
fn an_unknown_variant_through_a_namespace_is_an_unknown_variant() {
    let scratch = shapes_through_a_namespace(
        "diagnostics-namespaced-unknown-variant",
        "export enum Shape {\n  Circle(Int),\n  Square(Int),\n}\n",
    );
    scratch
        .run(&["build", "//cmd/b"])
        .exits(1)
        .says_once("`Shape` has no variant `Hexagon` [unknown-variant]")
        .says_once("`Shape` has no variant `Heptagon` [unknown-variant]")
        .silent_about("[type-not-value]")
        .silent_about("[struct-literal-head]");
}
