//! **Every JavaScript file `buri` writes for a test must parse.**
//!
//! From 9e7b49750 until 9e8db4441 a release worker's `fetch.mjs` put an
//! `await` in a function that wasn't `async`. node refused to load it, and no
//! test noticed for a month: the tests that built it never ran it.
//!
//! So `Scratch` checks its directory when it drops. One `node` process parses
//! every `.js` and `.mjs` file under `.buri/out` as a module, without running
//! it. A file that doesn't parse fails the test, with node's own message.
//!
//! node is pinned in `.node-version` and is in the flake's dev shell. Without
//! it the check fails, never passes quietly, as `ci::missing` does.

// Each test binary that includes this file uses a subset of it.
#![allow(dead_code)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Parses every `.js` and `.mjs` file under `root/.buri/out`, and panics
/// naming each one that does not parse. Files elsewhere are the test's own
/// sources, and some of them are written not to parse.
pub fn assert_parses(root: &Path) {
    let mut files = Vec::new();
    collect(&root.join(".buri/out"), &mut files);
    if files.is_empty() {
        return;
    }
    let failures = parse(&files);
    assert!(
        failures.is_empty(),
        "buri wrote JavaScript that does not parse:\n\n{failures}"
    );
}

/// The `.js` and `.mjs` files under `dir`. Symlinked directories are not
/// followed: nothing `buri` writes there is one.
fn collect(dir: &Path, into: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            collect(&path, into);
        } else if path.extension().is_some_and(|e| e == "js" || e == "mjs") {
            into.push(path);
        }
    }
}

/// Reads paths, one a line, and parses each as a module without running it.
/// Prints each path that fails and why, a tab between them.
const SCRIPT: &str = r#"
const { readFileSync } = require("node:fs");
const vm = require("node:vm");
for (const path of readFileSync(0, "utf8").split("\n")) {
  if (!path) continue;
  try { new vm.SourceTextModule(readFileSync(path, "utf8"), { identifier: path }); }
  catch (e) { console.log(`${path}\t${e}`); }
}
"#;

/// What node says about each file in `files` that does not parse, or nothing.
fn parse(files: &[PathBuf]) -> String {
    let mut child = Command::new("node")
        .args([
            "--no-warnings",
            "--experimental-vm-modules",
            "--input-type=commonjs",
            "-e",
            SCRIPT,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| {
            panic!(
                "`node` did not start ({e}), so the JavaScript this test wrote can't be checked. \
                 `.node-version` pins the one to install, and the flake's dev shell has it."
            )
        });
    let list: String = files.iter().map(|f| format!("{}\n", f.display())).collect();
    let mut stdin = child.stdin.take().expect("stdin is piped");
    // A thread, so a long list can't fill the pipe while node fills stdout.
    let writer = std::thread::spawn(move || stdin.write_all(list.as_bytes()));
    let out = child.wait_with_output().expect("node runs");
    writer
        .join()
        .expect("the writer thread")
        .expect("the file list reaches node");
    assert!(
        out.status.success(),
        "node could not check the emitted JavaScript:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // For a syntax error, `--check` adds the line and a caret. It runs only
    // for a file that failed, so a passing test still costs one process.
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|line| {
            let (path, why) = line.split_once('\t').unwrap_or((line, ""));
            let said = Command::new("node")
                .arg("--check")
                .arg(path)
                .output()
                .map(|o| String::from_utf8_lossy(&o.stderr).trim().to_string())
                .unwrap_or_default();
            format!("{path}\n{why}\n{said}\n")
        })
        .collect::<Vec<_>>()
        .join("\n")
}
