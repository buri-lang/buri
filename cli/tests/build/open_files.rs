//! Many files open at once in `buri lsp`, the way an editor restores a
//! workspace's tabs: every one is published and answered, and the server's
//! memory grows with what it keeps for each, not with the work of opening it.
//!
//! The memory is the process's peak resident size as the system counts it,
//! read when the server exits, so no row depends on how fast the machine is.

use crate::harness::*;
use std::sync::OnceLock;

/// How many files the full session opens.
const FILES: usize = 200;

/// Library `i` of a chain where each library calls the one before it and the
/// one at half its number.
fn library(i: usize) -> (String, String) {
    let deps: Vec<usize> = [i.wrapping_sub(1), i / 2]
        .into_iter()
        .filter(|&j| j < i)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let quoted: Vec<String> = deps.iter().map(|j| format!("\"//lib/m{j}\"")).collect();
    let build = if deps.is_empty() {
        "library {\n    visibility: [\"//visibility:public\"]\n}\n".to_string()
    } else {
        format!(
            "library {{\n    dependencies: [{}]\n    visibility: [\"//visibility:public\"]\n}}\n",
            quoted.join(", ")
        )
    };
    let mut source: String = deps
        .iter()
        .map(|j| format!("from \"//lib/m{j}\" import {{ f{j}_0 }};\n"))
        .collect();
    source.push('\n');
    let calls: Vec<String> = deps.iter().map(|j| format!("f{j}_0(x)")).collect();
    let call = if calls.is_empty() {
        "x".to_string()
    } else {
        calls.join(" + ")
    };
    for k in 0..3 {
        source.push_str(&format!(
            "/// Number {k}.\nexport fn f{i}_{k}(x: I64): I64 {{\n    let a = x * {};\n    let b = [a, a + 1, a + 2];\n    match (b.get(1)) {{\n        .Some(y) => y + {call},\n        .None => a,\n    }}\n}}\n\n",
            k + 1
        ));
    }
    (build, source)
}

/// What one session answered, and the most memory the server held.
struct Session {
    out: String,
    peak_bytes: u64,
}

/// Opens the first `files` libraries one after another, asks for a hover on
/// the last one's call into the one before it, and ends the session.
fn session(name: &str, files: usize) -> Session {
    let scratch = Scratch::repo(name);
    let root = scratch.root.display().to_string();
    let mut messages = vec![
        format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"rootUri":"file://{root}","capabilities":{{}}}}}}"#
        ),
        r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#.to_string(),
    ];
    for i in 0..files {
        let (build, source) = library(i);
        scratch.write(&format!("lib/m{i}/BUILD.buri"), &build);
        let path = scratch.write(&format!("lib/m{i}/lib.buri"), &source);
        let uri = buri::json::Value::str(format!("file://{}", path.display())).to_string();
        let text = buri::json::Value::str(source).to_string();
        messages.push(format!(
            r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":{uri},"languageId":"buri","version":1,"text":{text}}}}}}}"#
        ));
    }
    // On the first call in the last file's first function.
    let last = files - 1;
    let source = library(last).1;
    let call_line = source.lines().position(|l| l.contains(".Some(y)")).unwrap();
    let call_column = source
        .lines()
        .nth(call_line)
        .unwrap()
        .find(" + f")
        .map_or(0, |c| c + 4);
    let uri = format!("file://{root}/lib/m{last}/lib.buri");
    messages.push(format!(
        r#"{{"jsonrpc":"2.0","id":2,"method":"textDocument/hover","params":{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":{call_line},"character":{call_column}}}}}}}"#
    ));
    messages.push(r#"{"jsonrpc":"2.0","id":3,"method":"shutdown"}"#.to_string());
    messages.push(r#"{"jsonrpc":"2.0","method":"exit"}"#.to_string());
    let mut input = Vec::new();
    for m in &messages {
        input.extend_from_slice(format!("Content-Length: {}\r\n\r\n{m}", m.len()).as_bytes());
    }

    let mut child = buri_command()
        .arg("lsp")
        .env("BURI_LSP_ANALYSIS", "synchronous")
        .current_dir(&scratch.root)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("the language server did not start");
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || {
        use std::io::Write as _;
        // The server may end the session before reading all of it, if it
        // fails; the read below is what reports that.
        let _ = stdin.write_all(&input);
    });
    let mut out = String::new();
    {
        use std::io::Read as _;
        child
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut out)
            .unwrap();
    }
    writer.join().unwrap();
    let (status, peak_bytes) = waited(child);
    assert_eq!(status, 0, "the server ended the session badly:\n{out}");
    Session { out, peak_bytes }
}

/// Waits for `child` and reads the most memory it held, in bytes.
fn waited(child: std::process::Child) -> (i32, u64) {
    #[repr(C)]
    struct Usage {
        user_time: [i64; 2],
        system_time: [i64; 2],
        max_resident: i64,
        rest: [i64; 13],
    }
    unsafe extern "C" {
        fn wait4(pid: i32, status: *mut i32, options: i32, usage: *mut Usage) -> i32;
    }
    let pid = child.id() as i32;
    let mut status = 0;
    // SAFETY: an all-zero `rusage` is a valid one, and `wait4` writes no more
    // than its size; the child is ours and not yet waited for.
    let mut usage: Usage = unsafe { std::mem::zeroed() };
    let waited = unsafe { wait4(pid, &mut status, 0, &mut usage) };
    assert_eq!(waited, pid, "the server could not be waited for");
    // Linux counts kibibytes, macOS bytes.
    let unit = if cfg!(target_os = "macos") { 1 } else { 1024 };
    let code = if status & 0x7f == 0 {
        (status >> 8) & 0xff
    } else {
        -1
    };
    (code, usage.max_resident as u64 * unit)
}

/// The full session, run once for every row that reads it.
fn full() -> &'static Session {
    static FULL: OnceLock<Session> = OnceLock::new();
    FULL.get_or_init(|| session("open-files-full", FILES))
}

/// The `publishDiagnostics` messages the session sent, by file.
fn published(out: &str) -> std::collections::BTreeMap<String, usize> {
    let mut found = std::collections::BTreeMap::new();
    for body in out
        .split("Content-Length: ")
        .filter_map(|m| m.split_once("\r\n\r\n"))
    {
        let message = buri::json::parse(body.1).expect("the server wrote JSON");
        if message.get("method").and_then(|v| v.as_str()) != Some("textDocument/publishDiagnostics")
        {
            continue;
        }
        let uri = message
            .at("params.uri")
            .and_then(|v| v.as_str())
            .unwrap()
            .to_string();
        let count = message
            .at("params.diagnostics")
            .and_then(|v| v.as_array())
            .unwrap()
            .len();
        *found.entry(uri).or_insert(0) += count;
    }
    found
}

/// **Every file of two hundred open at once is published, with nothing to
/// report, and a question about the last one is answered.**
#[test]
fn every_one_of_many_open_files_is_published_and_answered() {
    let full = full();
    let published = published(&full.out);
    assert_eq!(published.len(), FILES, "one publish for each open file");
    for (uri, findings) in &published {
        assert_eq!(*findings, 0, "{uri} has findings");
    }
    let hover = full
        .out
        .split("Content-Length: ")
        .filter_map(|m| m.split_once("\r\n\r\n"))
        .map(|(_, body)| buri::json::parse(body).expect("the server wrote JSON"))
        .find(|m| m.get("id").and_then(|v| v.as_u32()) == Some(2))
        .expect("the hover was answered");
    let shown = hover
        .at("result.contents.value")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    // The libraries a file calls come in order, and half its number is first.
    let callee = (FILES - 1) / 2;
    assert!(
        shown.contains(&format!("fn f{callee}_0(x: I64): I64")),
        "the hover shows the function it is on: {}",
        hover.to_string()
    );
}

/// **Two hundred open files take the server's peak memory up by less than
/// 80 MB over one open file.** What the server keeps for a file this size is
/// well under 100 KB; the rest is the work of analysing it, which should be
/// given back once that is done. When what each open kept sat among the pages
/// of the work that made it, those pages could never be given back, and the
/// same session grew by 110 MB.
#[test]
fn many_open_files_hold_memory_for_what_they_keep_not_for_opening_them() {
    let one = session("open-files-one", 1);
    let full = full();
    let grew = full.peak_bytes.saturating_sub(one.peak_bytes);
    eprintln!(
        "peak {} MB for one file, {} MB for {FILES}",
        one.peak_bytes >> 20,
        full.peak_bytes >> 20
    );
    assert!(
        grew < 80 << 20,
        "{FILES} open files took the peak up by {} MB",
        grew >> 20
    );
}
