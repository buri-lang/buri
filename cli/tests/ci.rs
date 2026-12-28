//! **The build this toolchain was built by is the one it says it was.**
//!
//! This file is two halves. The first reads `.github/workflows/ci.yml` and holds
//! it to the handful of promises the suite makes about it. The second is the set
//! of assertions that used to be shell scripts under `.github/scripts/` — the
//! liveness gates — rewritten as tests, so that they run on a contributor's
//! machine as well as on a runner and so that a workflow step is one `cargo`
//! invocation rather than a call into half a thousand lines of bash.
//!
//! ## The workflow's half
//!
//! * **The deferrals.** Three tests in `build/repositories.rs` assert
//!   time, are meaningless in a debug profile, and are run by the
//!   `language-server-budget` job instead of by the `test` matrix.
//!   `ci::deferred_to` names that job in a string. A string naming a job that
//!   has been renamed is a skip wearing a deferral's clothes.
//! * **No step runs a script from this repository, and no invocation asks for
//!   part of the suite.** Both are the same rule from two sides: what CI runs
//!   has to be a thing a contributor can run, and what it runs has to be all of
//!   it.
//! * **The ignore list.** `.github/known-skips.txt` is every `#[ignore]` in the
//!   tree with the defect that removes it. This file holds the tree to that
//!   list exactly — a new `#[ignore]` fails here, on every machine, before it
//!   ever reaches a runner, and a row whose test is gone fails here too.
//!
//! ## The liveness gates
//!
//! `cli/build.rs` DEGRADES rather than breaks. A host whose `cc` cannot compile
//! the generated C gets an empty stencil library; a host with no musl `rust-std`
//! gets a runtime archive built against the wrong libc; a dependency tree that
//! will not resolve gets an empty archive. In every one of those states the
//! suite still runs, every guarded test returns early, and `cargo test` exits
//! zero having proved nothing. Bytes on disk are the only thing that can tell
//! that apart from a real run, and the tests at the bottom of this file are what
//! read them, on every machine: the flake's dev shell has every tool these
//! bytes need.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::arithmetic_side_effects,
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "test code. The lint set in `Cargo.toml` pins a promise about the \
              toolchain — that no input panics it — and a harness that reads \
              the workflow is not the toolchain."
)]

use crate::hang::{Capped, CappedChild};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

fn workflow() -> String {
    let path = repo_root().join(".github/workflows/ci.yml");
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{} cannot be read: {e}", path.display()))
}

/// Every `.rs` file in the repository, minus the build outputs.
///
/// "The repository" is git's answer — tracked files, plus untracked ones git
/// would not ignore — because the working tree holds whole *copies* of the
/// tree that are not it: agent worktrees under `.claude/`, the Nix input
/// cache under `.direnv/`, the grammar checkout Zed writes under
/// `editors/zed/grammars/`. Each is ignored by git, each holds `.rs` files,
/// and a walk that read them reported their `#[ignore]`s as this tree's.
/// Where git cannot answer, a plain walk stands in, skipping the build
/// outputs and everything hidden.
fn rust_sources() -> Vec<PathBuf> {
    let root = repo_root();
    let mut out = listed_by_git(&root).unwrap_or_else(|| walked(&root));
    out.sort();
    out
}

fn listed_by_git(root: &Path) -> Option<Vec<PathBuf>> {
    let output = std::process::Command::new("git")
        .args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            "*.rs",
        ])
        .current_dir(root)
        .capped_output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let listed = String::from_utf8(output.stdout).ok()?;
    // `--cached` still lists a file deleted from disk but not yet from the
    // index; what is read below has to exist.
    Some(
        listed
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(|p| root.join(p))
            .filter(|p| p.is_file())
            .collect(),
    )
}

fn walked(root: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if path.is_dir() {
                if name == "target" || name == "node_modules" || name.starts_with('.') {
                    continue;
                }
                walk(&path, out);
            } else if name.ends_with(".rs") {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, &mut out);
    out
}

/// The part of a line that is code, with a `//` comment cut off.
///
/// Crude on purpose — a `//` inside a string literal would take the rest of the
/// line with it — and correct for what it is used for, which is deciding
/// whether an `ignore` on a line is an attribute or prose about one. This file
/// itself is full of the latter.
fn code(line: &str) -> &str {
    match line.find("//") {
        Some(at) => &line[..at],
        None => line,
    }
}

/// The double-quoted string literals on a line, in order.
fn strings(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '"' {
            continue;
        }
        let mut s = String::new();
        while let Some(c) = chars.next() {
            match c {
                '\\' => {
                    chars.next();
                }
                '"' => break,
                _ => s.push(c),
            }
        }
        out.push(s);
    }
    out
}

// ---------------------------------------------------------------------------
// The ignore list
// ---------------------------------------------------------------------------

/// `<path>::<test>` for every row of `.github/known-skips.txt`, with its reason.
fn signed_for() -> BTreeMap<String, String> {
    let path = repo_root().join(".github/known-skips.txt");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{} cannot be read: {e}", path.display()));
    let mut out = BTreeMap::new();
    for line in text.lines() {
        if line.is_empty() || line.starts_with('#') || line.starts_with(char::is_whitespace) {
            continue;
        }
        let (name, why) = line.split_once(" — ").unwrap_or_else(|| {
            panic!("a row of known-skips.txt has no ` — <why>`, and a skip with no reason is a skip nobody will remove:\n  {line}")
        });
        assert!(
            why.trim().len() > 40,
            "the reason for {name} is a phrase, and a row in that file has to say what fixing it means:\n  {why}"
        );
        out.insert(name.trim().to_string(), why.trim().to_string());
    }
    out
}

/// The attribute this file is looking for, spelled in two halves.
///
/// Not a coincidence and not cleverness: this file is itself a `.rs` file under
/// the root it walks, so a literal of the whole attribute in here would be
/// found by the scan below and reported as an ignored test in a file that has
/// none. Assembling it at run time is the difference between a scanner and a
/// scanner that finds itself.
const IGNORE: &str = "ignore";

/// Whether an attribute's text names the `ignore` attribute, as a word.
///
/// `#[cfg_attr(not(unix), ignore = "…")]` is the same skip with a condition on
/// it, and `#[allow(clippy::…)]` on a line that happens to contain the letters
/// is not — so the match is on a word rather than on a substring.
fn names_ignore(attribute: &str) -> bool {
    let bytes = attribute.as_bytes();
    let mut from = 0;
    while let Some(at) = attribute[from..].find(IGNORE) {
        let start = from + at;
        let end = start + IGNORE.len();
        let before = start.checked_sub(1).map(|i| bytes[i]);
        let after = bytes.get(end).copied();
        let boundary = |c: Option<u8>| !c.is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_');
        if boundary(before) && boundary(after) {
            return true;
        }
        from = end;
    }
    false
}

/// Whether an attribute marks a test this host cannot run:
/// `#[cfg_attr(not(<target_os or target_arch>), ignore = "not run here: <why>")]`.
///
/// Such a test runs on the hosts that can answer it, and every other host's
/// suite summary lists it as skipped, so it never counts as a pass.
fn not_run_here(attribute: &str) -> bool {
    // Read without whitespace, so one rustfmt splits over lines still counts.
    let a: String = attribute.chars().filter(|c| !c.is_whitespace()).collect();
    a.starts_with("#[cfg_attr(not(")
        && (a.contains("target_os") || a.contains("target_arch"))
        && a.contains("ignore=\"notrunhere:")
}

/// Every `ignore` attribute in the tree, as `<repo-relative path>::<test name>`,
/// except the [`not_run_here`] ones.
///
/// An attribute is read whole, across however many lines it spans, and matched
/// as a word — so `#[cfg_attr(…, ignore = "…")]` counts and a `let gitignore =`
/// does not.
fn ignored_in_tree() -> BTreeMap<String, PathBuf> {
    let root = repo_root();
    let mut out = BTreeMap::new();
    for path in rust_sources() {
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let mut i = 0;
        while i < lines.len() {
            let start = i;
            let first = code(lines[i]);
            if !first.trim_start().starts_with("#[") {
                i += 1;
                continue;
            }
            // Read the attribute to its closing bracket: the strings inside it
            // are prose and can hold anything, so the depth is counted over
            // brackets outside quotes.
            let mut attribute = String::new();
            let mut depth = 0i32;
            // `quoted` and `escaped` are carried ACROSS lines, because a Rust
            // string literal is: `#[ignore = "…\` runs on to the next line, and
            // a per-line reset reads the closing quote of such a string as an
            // opening one — which leaves the depth counter waiting for a
            // bracket that has already gone by. Found by this test failing on
            // the two multi-line attributes it was written to find.
            let mut quoted = false;
            let mut escaped = false;
            loop {
                let line = code(lines[i]);
                for c in line.chars() {
                    match c {
                        _ if escaped => escaped = false,
                        '\\' if quoted => escaped = true,
                        '"' => quoted = !quoted,
                        '[' if !quoted => depth += 1,
                        ']' if !quoted => depth -= 1,
                        _ => {}
                    }
                }
                attribute.push_str(line);
                attribute.push(' ');
                i += 1;
                if depth <= 0 || i >= lines.len() {
                    break;
                }
            }
            if !names_ignore(&attribute) || not_run_here(&attribute) {
                continue;
            }
            let name = lines[i.saturating_sub(1)..]
                .iter()
                .find_map(|l| {
                    let l = code(l).trim_start();
                    let rest = l.strip_prefix("fn ")?;
                    Some(rest.split('(').next().unwrap_or(rest).trim().to_string())
                })
                .unwrap_or_else(|| {
                    panic!(
                        "{}:{}: an `{IGNORE}` attribute with no `fn` under it",
                        path.display(),
                        start + 1
                    )
                });
            let rel = path
                .strip_prefix(&root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.insert(format!("{rel}::{name}"), path.clone());
        }
    }
    out
}

/// The tree's `#[ignore]`s are exactly the rows of `.github/known-skips.txt`.
///
/// Both directions, and the second one matters as much as the first: a row for
/// a test that has been fixed is a file that has stopped being the list it
/// claims to be, and the next person to read it learns to skim it.
#[test]
fn the_only_ignored_tests_are_the_ones_named_here() {
    let signed = signed_for();
    let found = ignored_in_tree();

    let unsigned: Vec<&String> = found.keys().filter(|k| !signed.contains_key(*k)).collect();
    assert!(
        unsigned.is_empty(),
        "these tests are `#[ignore]`d and .github/known-skips.txt does not name them:\n  {}\n\n\
         A skipped test costs what an enabled one costs to compile and proves nothing. The \
         dispositions are: fix it; mark it `not run here` on the hosts that genuinely cannot \
         answer it (`not_run_here` has the spelling); or delete it, if the behaviour it asserts \
         is no longer wanted. If it is red because the compiler is missing a behaviour it is \
         supposed to have, and that is a slice of its own, add a row to that file naming the slice.",
        unsigned.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("\n  ")
    );

    let stale: Vec<&String> = signed.keys().filter(|k| !found.contains_key(*k)).collect();
    assert!(
        stale.is_empty(),
        "these rows of .github/known-skips.txt name a test that is no longer ignored (or no \
         longer there):\n  {}\n\nDelete the row — the defect it names is fixed.",
        stale
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join("\n  ")
    );

    for (name, why) in &signed {
        println!("signed-for skip: {name}\n  {why}");
    }
}

// ---------------------------------------------------------------------------
// The workflow
// ---------------------------------------------------------------------------

/// The jobs of `ci.yml`, as `name -> the whole of its text`.
///
/// Split on indentation rather than parsed: a job is a key at two spaces under
/// `jobs:`, and nothing else in this file is. A YAML parser would be a
/// dependency, and the bar in `Cargo.toml` is what it is.
fn jobs(text: &str) -> BTreeMap<String, String> {
    let Some(at) = text.find("\njobs:\n") else {
        panic!("ci.yml has no `jobs:`")
    };
    let body = &text[at + "\njobs:\n".len()..];
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    let mut current: Option<String> = None;
    for line in body.lines() {
        let is_key = line.starts_with("  ")
            && !line.starts_with("   ")
            && line.trim_end().ends_with(':')
            && !line.trim_start().starts_with('#');
        if is_key {
            current = Some(line.trim().trim_end_matches(':').to_string());
        }
        if let Some(name) = &current {
            out.entry(name.clone()).or_default().push_str(line);
            out.get_mut(name).unwrap().push('\n');
        }
    }
    out
}

/// **No `run:` step invokes a script file from this repository.**
///
/// This workflow used to call eight scripts under `.github/scripts/`, one of
/// them twenty-eight kilobytes of bash, and that was the shape of the problem
/// rather than an implementation detail of it: a check written in shell runs on
/// a runner and nowhere else, so the thing a contributor can reproduce and the
/// thing that decides whether a commit is green drift apart. Every one of those
/// checks was reading bytes a Rust test could read directly, and they are the
/// tests at the bottom of this file now.
///
/// The one exception is named rather than pattern-matched. `check.sh` in the two
/// `editors/tree-sitter-*` directories is the grammar's own test runner — a
/// contributor runs it by hand, it lives beside the grammar it checks, and it is
/// not CI machinery — so the `test` job's `tree-sitter` step calls it exactly
/// as a person would.
#[test]
fn no_step_runs_a_script_from_the_repository() {
    let text = workflow();
    let mut offenders: Vec<String> = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        // `.sh` as the end of a file name: `.shared` is not a script, and a
        // plain substring test would say it was.
        let names_a_script = line.match_indices(".sh").any(|(at, _)| {
            let after = line[at + ".sh".len()..].chars().next();
            !after.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        });
        if !names_a_script || line.contains("./check.sh") {
            continue;
        }
        offenders.push(format!("{}: {line}", i + 1));
    }
    assert!(
        offenders.is_empty(),
        "{} step(s) in ci.yml call a script from this repository:\n  {}\n\nA check written in \
         shell runs on a runner and nowhere else. Every one of the eight that used to be here was \
         reading bytes — a stencil library's size, an archive's symbol table, an ELF header — and \
         the tests at the bottom of this file read the same bytes on every machine. Write it \
         there, and let the step be `cargo test`.",
        offenders.len(),
        offenders.join("\n  ")
    );
    let scripts = repo_root().join(".github").join("scripts");
    assert!(
        !scripts.exists(),
        "{} is back. The assertions that lived there are tests in this file; a second copy in \
         bash is a second answer to the same question, and only one of the two runs on a laptop.",
        scripts.display()
    );
}

/// **No invocation in the workflow asks for part of the suite.**
///
/// The shell gate this replaces summed the `filtered out` column off every
/// `test result:` line, because a stray name filter or a `--skip` on a step's
/// command line removes tests from a run that still exits zero. The same fact is
/// legible in the workflow itself: a `--skip` is a deliberate subtraction, and
/// there is no longer a job that needs one.
///
/// The count at the bottom is the guard on the guard. This works by recognising
/// the invocations that ask for everything, and a shape it stops recognising is
/// a job it silently stops checking — which is the failure this whole file
/// exists to refuse.
#[test]
fn nothing_in_the_workflow_asks_for_part_of_the_suite() {
    let text = workflow();
    let skipping: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| line.contains("--skip "))
        .collect();
    assert!(
        skipping.is_empty(),
        "these lines in ci.yml pass `--skip`:\n  {}\nA `--skip` removes tests from a run that \
         still exits zero. If a test must not run in a job, it is a deferral — `ci::deferred_to`, \
         which names the job that does run it and is held to it below — and not a flag on a \
         command line.",
        skipping.join("\n  ")
    );
    // `cargo test -p buri` with no name filter after it asks for everything.
    // The `test` matrix asks for that set with its binaries started together
    // rather than queued — cargo is asked which test executables exist and
    // every one of them is run — and `the_suite_is_asked_for_as_a_whole`
    // below is what holds that to being a derivation rather than a list.
    let whole = text
        .lines()
        .map(str::trim)
        .filter(|line| line.contains("cargo test -p buri") && !line.contains("--test "))
        .count();
    assert!(
        whole >= 2,
        "only {whole} invocation(s) in ci.yml ask for `cargo test -p buri` unfiltered, and there \
         are more than that — the `test` matrix's `--no-run` derivation and its doctests. Either the workflow stopped running the suite, or the command has changed \
         shape and this test has stopped seeing it."
    );
    println!("{whole} unfiltered `cargo test -p buri` invocation(s), and no `--skip` anywhere");
}

/// The `run:` block of the step that runs the suite with its binaries
/// overlapped, from its `- name:` to the next step at the same indentation.
fn overlapped_step(text: &str, name: &str) -> String {
    let marker = format!("- name: {name}");
    let Some(at) = text.find(&marker) else {
        panic!(
            "ci.yml has no step called `{name}`. That step is where a job runs the whole suite; \
             a workflow without it is one whose job runs no tests, or one where the step was \
             renamed and this file stopped reading it."
        )
    };
    let body = &text[at..];
    let mut out = String::new();
    for (i, line) in body.lines().enumerate() {
        if i > 0 && line.starts_with("      - ") {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// The test domains, as the directory says they are: a `.rs` file directly
/// under `cli/tests/` or a directory holding a `main.rs`.
fn domains() -> Vec<String> {
    let tests = repo_root().join("cli").join("tests");
    let mut domains: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(&tests).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if entry.path().is_file() {
            if let Some(stem) = name.strip_suffix(".rs") {
                domains.push(stem.to_string());
            }
        } else if entry.path().join("main.rs").exists() {
            domains.push(name);
        }
    }
    assert!(
        domains.len() >= 10,
        "only {} test binaries were found under {}, and there have been more than ten since \
         `vectors` landed — this test is asserting nothing",
        domains.len(),
        tests.display()
    );
    domains
}

/// **The suite's set of binaries is cargo's answer, never a list.**
///
/// `cargo test` runs the test binaries one at a time, and on a four-core runner
/// that is the whole of a `test` leg's wall clock: measured on run
/// 33981313436's arm64 leg, 145 s of compiling and 280 s of running them in a
/// queue. So the workflow asks for the build, then starts the binaries together.
///
/// The obvious way to write that is to list the domains in the workflow and run
/// one `cargo test --test <name>` per group. That way is wrong for a reason no
/// timing can show: the day somebody adds `cli/tests/effects/main.rs`, a list
/// runs fifteen binaries, reports a green run, and nothing anywhere says the
/// sixteenth was never asked for. So the set is asked of cargo — every artifact
/// whose **profile** says `test` — which is the set `cargo test -p buri` would
/// have run, by construction rather than by maintenance.
///
/// This is what stops that being quietly undone. Four properties, all about the
/// step rather than about the suite: it asks cargo, it reads the profile's flag
/// and not the target's, it actually RUNS what it derived, and it names no
/// domain of its own, except one.
///
/// The exception is the longest unit, which the step starts first and wider
/// than the rest. It is named only to schedule it: the step takes it out of the
/// derived set and runs it on its own, so it is still run and still waited for.
/// One name is a scheduling hint. Two would be the start of a list, which is
/// why the count is capped at one.
#[test]
fn the_suite_is_asked_for_as_a_whole() {
    let text = workflow();
    let step = overlapped_step(&text, "The suite, with its binaries overlapped");

    assert!(
        step.contains("--no-run --message-format=json"),
        "the overlapped step no longer asks cargo which test executables exist. The set has to be \
         derived — `cargo test -p buri --no-run --message-format=json…` — because a set that is \
         written down is a set that goes stale on the day a domain is added, and a suite that \
         quietly stops running one of its binaries is exactly the green this repository \
         refuses.\n--- the step ---\n{step}"
    );
    assert!(
        step.contains(".profile.test"),
        "the overlapped step no longer selects on the artifact's PROFILE. Cargo marks the plain \
         `buri` binary testable in its *target* object whether or not the artifact is a libtest \
         harness, so a filter on the target's flag runs the CLI with `--test-threads` as its \
         subcommand. The profile's `test` flag is the one that means \
         harness.\n--- the step ---\n{step}"
    );
    assert!(
        step.contains("xargs") && step.contains("--test-threads"),
        "the overlapped step derives the set and never runs it. `--no-run` builds the binaries \
         and stops; something has to start them.\n--- the step ---\n{step}"
    );
    assert!(
        step.contains("--doc"),
        "the overlapped step does not ask for the doctests. They are the one unit cargo cannot \
         hand over as an executable, so they are absent from the derivation above — there are \
         zero of them today, and this is what stops the first one written from being silently \
         dropped.\n--- the step ---\n{step}"
    );

    // The domains, as the directory says they are: a `.rs` file directly under
    // `cli/tests/` or a directory holding a `main.rs`. If any of their names
    // reaches the step, the derivation has been replaced by a list wearing its
    // clothes.
    let domains = domains();
    // The scheduling hint, as the step writes it: the executable's name up to
    // cargo's hash. At most one, and the one that is named is still run and
    // waited for.
    let scheduled: Vec<&String> = domains
        .iter()
        .filter(|d| step.contains(&format!("/{d}-[0-9a-f]")))
        .collect();
    assert!(
        scheduled.len() <= 1,
        "the overlapped step picks out {scheduled:?} by name. One unit may be named, to start \
         the longest first. More than one is a hand-written list of \
         domains.\n--- the step ---\n{step}"
    );
    if !scheduled.is_empty() {
        assert!(
            step.contains("\"$slowest\" --test-threads") && step.contains("wait \"$first\""),
            "the overlapped step names {scheduled:?} and takes it out of the derived set, but \
             no longer runs it on its own and waits for it. A unit taken out of the queue has to \
             be run somewhere else, or the step drops it.\n--- the step ---\n{step}"
        );
    }
    for domain in &domains {
        let named = format!("--test {domain}");
        assert!(
            !step.contains(&named),
            "the overlapped step names `{named}`. The whole point of it is that it does not know \
             which binaries exist: it asks cargo and runs all of them. A `--test` argument in \
             there is a list, and the next domain added is the one it will not \
             have.\n--- the step ---\n{step}"
        );
    }
    println!(
        "{} domain(s), none of them named by the overlapped step",
        domains.len()
    );
}

/// Every job declares `timeout-minutes`.
///
/// It is the outer bound on everything: a step that deadlocks, a runner that
/// loses its network, a test the per-invocation cap in `harness/hang.rs` does
/// not cover. Without it GitHub's own six-hour default applies, and a wedged
/// job holds a runner for a working day before anybody is told.
///
/// Nine of nine carry one today and nothing said so — the tenth job, added
/// tomorrow, would have been the one without. Asserted at four spaces of
/// indentation, which is where a job's own keys live: a `timeout-minutes` on a
/// *step* is a different promise and would not bound the job around it.
#[test]
fn every_job_declares_a_timeout() {
    let text = workflow();
    let mut missing: Vec<String> = Vec::new();
    let mut found = 0;
    for (name, body) in jobs(&text) {
        let declared = body
            .lines()
            .find(|line| line.starts_with("    timeout-minutes:") && !line.starts_with("     "));
        let Some(line) = declared else {
            missing.push(format!("{name}: no `timeout-minutes:`"));
            continue;
        };
        let value = line.split(':').nth(1).unwrap_or("").trim();
        match value.parse::<u32>() {
            Ok(minutes) if minutes > 0 => found += 1,
            _ => missing.push(format!(
                "{name}: `timeout-minutes: {value}` is not a number of minutes"
            )),
        }
    }
    assert!(
        missing.is_empty(),
        "{} job(s) in ci.yml are bounded by nothing but GitHub's six-hour default. A job that \
         wedges then holds a runner for a working day and reports nothing anyone can act on. Add \
         `timeout-minutes:` beside `runs-on:`.\n  {}",
        missing.len(),
        missing.join("\n  ")
    );
    assert!(
        found >= 9,
        "only {found} job(s) were found to check, and ci.yml had nine when this was written — \
         the splitter above has stopped seeing jobs and this test is asserting nothing"
    );
    println!("{found} job(s), each with a `timeout-minutes` of its own");
}

/// The released `buri` keeps the build settings its speed was measured with:
/// fat LTO, one codegen unit, `panic = "abort"`, and a profile-guided build of
/// every nightly target. Linux trains and builds in one job. macOS trains in
/// three shards on an instrumented compiler a job of its own builds, because
/// long jobs lost the free runner, and its build merges the shards' profiles.
#[test]
fn the_release_build_keeps_its_measured_settings() {
    let read = |path: &str| std::fs::read_to_string(repo_root().join(path)).unwrap();
    let manifest = read("Cargo.toml");
    let release: Vec<&str> = manifest
        .lines()
        .skip_while(|l| *l != "[profile.release]")
        .skip(1)
        .take_while(|l| !l.starts_with('['))
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .filter(|l| !l.is_empty())
        .collect();
    let mut want = [
        "opt-level = 3",
        "lto = true",
        "codegen-units = 1",
        "panic = \"abort\"",
    ];
    want.sort_unstable();
    let mut have = release.clone();
    have.sort_unstable();
    assert_eq!(have, want, "Cargo.toml's [profile.release] changed");

    let nightly = read(".github/workflows/nightly.yml");
    let musl = read(".github/musl.sh");
    let steps: Vec<&str> = nightly
        .lines()
        .chain(musl.lines())
        .map(str::trim)
        .filter(|l| !l.starts_with('#'))
        .collect();
    let plain: Vec<&&str> = steps
        .iter()
        .filter(|l| l.contains("cargo build") && !l.contains("--release"))
        .collect();
    assert!(
        plain.is_empty(),
        "nightly.yml builds `buri` without the release profile: {plain:?}"
    );
    let pgo: Vec<&str> = steps
        .iter()
        .copied()
        .filter(|l| l.contains("sh .github/pgo.sh"))
        .collect();
    assert_eq!(
        pgo,
        [
            "run: sh .github/pgo.sh aarch64-apple-darwin instrument",
            "run: sh .github/pgo.sh aarch64-apple-darwin train ${{ matrix.shard }}/3",
            "sh .github/pgo.sh aarch64-apple-darwin use \\",
            "PATH=\"$PWD/$out:$PATH\" sh .github/pgo.sh \"$target\"",
        ],
        "every nightly build goes through `.github/pgo.sh`: macOS instruments in \
         `pgo-instrument`, trains in three `pgo-train` shards and builds with their profiles, \
         and Linux does it all in Alpine (`.github/musl.sh`)"
    );

    let jobs = jobs(&nightly);
    let instrument = &jobs["pgo-instrument"];
    assert!(
        instrument.contains("runs-on: macos-latest")
            && instrument.contains("name: buri-instrumented-aarch64-apple-darwin")
            && instrument.contains("path: target/pgo/buri-instrumented\n"),
        "nightly.yml's `pgo-instrument` job uploads the instrumented compiler:\n{instrument}"
    );
    let train = &jobs["pgo-train"];
    assert!(
        train.contains("runs-on: macos-latest")
            && train.contains("needs: [version, pgo-instrument]")
            && train.contains("shard: [1, 2, 3]\n")
            && train.contains("name: buri-instrumented-aarch64-apple-darwin")
            && train.contains("name: profdata-aarch64-apple-darwin-${{ matrix.shard }}")
            && train.contains("path: target/pgo/buri.profdata"),
        "nightly.yml's `pgo-train` shards train on macOS, shards 1 to 3 of 3, and each \
         uploads its profile:\n{train}"
    );
    let build = &jobs["build-macos"];
    let merged: Vec<String> = (1..=3)
        .map(|k| format!("target/pgo/shards/profdata-aarch64-apple-darwin-{k}/buri.profdata"))
        .collect();
    assert!(
        build.contains("needs: [version, pgo-train]")
            && build.contains("pattern: profdata-aarch64-apple-darwin-*")
            && build.contains("path: target/pgo/shards\n")
            && merged.iter().all(|path| build.contains(path.as_str())),
        "nightly.yml's macOS build merges the profiles of all three `pgo-train` shards:\n{build}"
    );
    assert!(
        jobs["publish"].contains("needs: [version, build, build-macos]\n"),
        "nightly.yml publishes only after every build:\n{}",
        jobs["publish"]
    );
}

/// The nightly's PGO training runs its suites no wider than the machine.
///
/// Each suite run apart opens a pool of cases as wide as the machine, and six
/// at once starved the 3-core macOS runner until it lost its connection (run
/// 42387323533). One shared run name gives them one pool, and `xargs` starts
/// at most a core's worth of suites.
#[test]
fn the_pgo_training_runs_no_wider_than_the_machine() {
    let script = std::fs::read_to_string(repo_root().join(".github/pgo.sh")).unwrap();
    let training: Vec<&str> = script
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#') && l.contains("xargs"))
        .collect();
    assert_eq!(training.len(), 1, "pgo.sh starts its suites in one `xargs`");
    let line = training[0];
    assert!(
        line.contains("NEXTEST_RUN_ID="),
        "pgo.sh's suites each open their own pool; give them one run name: {line}"
    );
    assert!(
        line.contains("-P \"$cores\"") && script.contains("cores=$(getconf _NPROCESSORS_ONLN)"),
        "pgo.sh starts more suites at once than the machine has cores: {line}"
    );
}

/// The nightly's PGO training has the tools the `test` matrix has, says how
/// its suites did, and fails the build when one of its tests fails.
///
/// Its suites' output is dropped, so a test that failed for a missing tool
/// showed nowhere, and the profile covered less: run 43287290664 trained
/// without bun, node, the Linux target or the ELF tools. One action installs
/// them for macOS, and the training prints its passed and failed counts. The
/// Linux legs train in Alpine, where the action can't run, and trained with
/// 600 tests failing until `.github/musl.sh` installed the same tools and
/// stopped building as root.
#[test]
fn the_pgo_training_has_the_test_jobs_tools() {
    let read = |path: &str| std::fs::read_to_string(repo_root().join(path)).unwrap();
    let tools = "uses: ./.github/actions/test-tools";
    let test = &jobs(&read(".github/workflows/ci.yml"))["test"];
    assert!(test.contains(tools), "ci.yml's `test` job has no `{tools}`");
    let train = &jobs(&read(".github/workflows/nightly.yml"))["pgo-train"];
    assert!(
        train.contains(tools),
        "nightly.yml's `pgo-train` lacks the `test` job's tools; add `{tools}`:\n{train}"
    );
    let script = read(".github/pgo.sh");
    assert!(
        script.contains("training: %d passed, %d failed"),
        "pgo.sh no longer prints how its training suites did"
    );
    assert!(
        script.contains("exit n[\"failed;\"] + crashed > 0"),
        "pgo.sh no longer fails when a training test fails"
    );
    let build = &jobs(&read(".github/workflows/nightly.yml"))["build"];
    assert!(
        build.contains("alpine:3.23 sh .github/musl.sh"),
        "nightly.yml's Linux `build` no longer runs `.github/musl.sh` in pinned Alpine 3.23:\n{build}"
    );
    assert!(
        !build.contains("alpine:edge"),
        "nightly.yml's Linux `build` must not use rolling `alpine:edge` (GCC/LLVM LTO drift):\n{build}"
    );
    let musl = read(".github/musl.sh");
    for tool in [
        ".node-version",
        ".bun-version",
        "mold",
        "procps-ng",
        "util-linux-misc",
        "rustup target add x86_64-unknown-linux-musl",
        "rustup target add aarch64-unknown-linux-musl",
        "su-exec builder",
        "PATH=\"$PWD/$out:$PATH\" sh .github/pgo.sh",
    ] {
        assert!(
            musl.contains(tool),
            "`.github/musl.sh` no longer gives the training `{tool}`"
        );
    }
}

/// The nightly's PGO training names its pooled profile, and every test that
/// runs a copy of `buri` gives the copy files of its own beside that pool.
///
/// Each run of the instrumented `buri` merges into one pooled file. A copy
/// without a build id lays its profile out otherwise, and its first merge left
/// the pool unreadable: run 43611982203 failed with `no profile can be merged`.
/// The tests that copy `buri` move the copy to files of its own only when
/// `LLVM_PROFILE_FILE` names the pool, so the training must name it.
#[test]
fn the_pgo_training_keeps_copies_of_buri_out_of_its_pool() {
    let script = std::fs::read_to_string(repo_root().join(".github/pgo.sh")).unwrap();
    let training = script
        .lines()
        .map(str::trim)
        .find(|l| !l.starts_with('#') && l.contains("xargs"))
        .expect("pgo.sh starts its suites in one `xargs`");
    assert!(
        training.contains("LLVM_PROFILE_FILE=\"$work/raw/default_%m.profraw\""),
        "pgo.sh's suites don't name the pool their `buri` merges into: {training}"
    );
    let copying: Vec<PathBuf> = walked(&repo_root().join("cli/tests"))
        .into_iter()
        .filter(|path| {
            let source = std::fs::read_to_string(path).unwrap_or_default();
            let copies = [
                "fs::read(buri())",
                "fs::read(&buri())",
                "fs::copy(buri()",
                "fs::copy(&buri()",
            ]
            .iter()
            .any(|copy| source.contains(copy));
            copies && !source.contains("LLVM_PROFILE_FILE")
        })
        .collect();
    assert!(
        copying.is_empty(),
        "these tests run a copy of `buri` that writes into the pooled profile; give it \
         `%m_no_build_id_%p.profraw` beside `LLVM_PROFILE_FILE`, as build_driver.rs does: \
         {copying:?}"
    );
}

/// The local runner's config only schedules tests: it never kills, retries or
/// filters one.
///
/// CI runs `cargo test`, which never reads `.config/nextest.toml`. So a
/// `terminate-after` there is a cap CI doesn't enforce (the real one is
/// `cli/tests/harness/hang.rs`), and a retry or a default filter would make a
/// local green mean less than a CI green.
///
/// Assembled rather than written, because this file is one of the files the
/// other tests here walk.
#[test]
fn the_runner_config_never_kills_retries_or_filters_a_test() {
    let runner = format!("next{}", "est");
    let config = repo_root().join(".config").join(format!("{runner}.toml"));
    let text = std::fs::read_to_string(&config).unwrap_or_default();
    let settings: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    for forbidden in ["terminate-after", "default-filter"] {
        assert!(
            !settings.iter().any(|l| l.contains(forbidden)),
            "{} sets `{forbidden}`. CI's `cargo test` never reads that file, so the local run would \
             kill or skip what CI runs. The hang cap is `cli/tests/harness/hang.rs`.",
            config.display()
        );
    }
    for line in settings.iter().filter(|l| l.contains("retries")) {
        assert_eq!(
            line.replace(' ', ""),
            "retries=0",
            "{} retries a failing test. A test that passes on its second try is flaky, and \
             flaky tests get fixed, not rerun.",
            config.display()
        );
    }
    let workflow = workflow();
    assert!(
        !workflow.contains(&runner),
        "ci.yml invokes `{runner}`. CI runs `cargo test` with its binaries overlapped, and the \
         tests in this file hold that step's rules about what counts as the whole suite."
    );
}

/// **No more macOS jobs than a free account runs at once.**
///
/// GitHub's free plan runs at most five macOS jobs at a time. A sixth waits for
/// one of them to finish, so the run gets longer while each job's own time
/// says nothing about it. A job runs on macOS either by name or through a
/// matrix `include` row whose `os` is macOS, and a matrix multiplies it by
/// the length of each of its list dimensions. The nightly is held to the same
/// count, since its macOS training runs in three shards beside other jobs.
#[test]
fn the_workflow_runs_at_most_five_macos_jobs() {
    let nightly = repo_root().join(".github/workflows/nightly.yml");
    let nightly = std::fs::read_to_string(&nightly).unwrap();
    for (file, text) in [("ci.yml", workflow()), ("nightly.yml", nightly)] {
        let (total, counted) = macos_jobs(&text);
        assert!(
            total <= 5,
            "{file} runs {total} macOS jobs, and a free account runs five at once:\n  {}",
            counted.join("\n  ")
        );
        assert!(
            total >= 2,
            "only {total} macOS job(s) were counted in {file}, and each has had at least two; \
             the reading below has stopped seeing them:\n  {}",
            counted.join("\n  ")
        );
        println!("{file}: {total} macOS job(s): {}", counted.join(", "));
    }
}

/// **Each coverage platform builds and runs its whole suite in its own jobs.**
///
/// A platform was a build job plus three or four shard jobs, each paying its
/// own setup and artifact download. Now each job builds and runs `--measure`
/// itself. A platform may split into parts, `--measure=<i>/<n>`, when one job
/// would be the run's longest; its rows must then hold every part once.
#[test]
fn each_coverage_platform_builds_and_measures_in_its_own_jobs() {
    let text = workflow();
    let coverage_jobs: Vec<(String, String)> = jobs(&text)
        .into_iter()
        .filter(|(_, body)| {
            body.contains("buri-compiler-coverage -- --build")
                || body.contains("steps: *coverage-steps")
        })
        .collect();
    assert!(
        !coverage_jobs.is_empty() && coverage_jobs.len() <= 2,
        "expected 1-2 coverage jobs (primary + optional secondary), found {}: {:?}",
        coverage_jobs.len(),
        coverage_jobs.iter().map(|(n, _)| n).collect::<Vec<_>>()
    );
    for (name, body) in &coverage_jobs {
        assert!(
            body.contains("buri-compiler-coverage -- --measure")
                || body.contains("steps: *coverage-steps"),
            "ci.yml's `{name}` job builds the coverage gate's `buri` and doesn't run `--measure` \
             itself, so another job has to download the build"
        );
    }
    assert!(
        !text.contains("--shard") && !text.contains("--partition"),
        "ci.yml splits a coverage platform's tests some other way than `--measure=<i>/<n>`"
    );
    let mut parts: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (_, body) in &coverage_jobs {
        for row in body
            .lines()
            .filter_map(|l| l.trim().strip_prefix("- { platform: "))
        {
            let platform = row.split(',').next().unwrap().trim().to_string();
            let part = row
                .split_once("part: ")
                .map(|(_, rest)| {
                    rest.split(',')
                        .next()
                        .unwrap()
                        .trim_end_matches([' ', '}'])
                        .trim_matches('"')
                })
                .filter(|p| !p.is_empty())
                .unwrap_or("1/1")
                .to_string();
            parts.entry(platform).or_default().push(part);
        }
    }
    for (platform, got) in &parts {
        let count = got.len();
        let want: Vec<String> = (1..=count).map(|i| format!("{i}/{count}")).collect();
        assert_eq!(
            got, &want,
            "ci.yml's coverage rows for {platform} don't hold each part once"
        );
    }
    let baseline =
        std::fs::read_to_string(repo_root().join("coverage/compiler-branches.txt")).unwrap();
    let hosts = baseline
        .lines()
        .find_map(|line| line.strip_prefix("hosts "))
        .expect("compiler-branches.txt names its hosts")
        .split_whitespace()
        .count();
    assert_eq!(
        parts.len(),
        hosts,
        "ci.yml's coverage jobs measure {:?}, and compiler-branches.txt merges {hosts} host(s)",
        parts.keys().collect::<Vec<_>>()
    );
}

/// How many macOS jobs a workflow runs, and how many each of its jobs adds.
fn macos_jobs(text: &str) -> (usize, Vec<String>) {
    let mut counted: Vec<String> = Vec::new();
    let mut total = 0;
    for (name, body) in jobs(text) {
        let runs_on = body
            .lines()
            .find_map(|line| line.strip_prefix("    runs-on: "))
            .unwrap_or("")
            .trim();
        let dimensions: Vec<usize> = body
            .lines()
            .filter(|line| line.starts_with("        ") && !line.starts_with("         "))
            .filter_map(|line| line.split_once(": [").map(|(_, list)| list))
            .map(|list| list.trim_end_matches(']').split(',').count())
            .collect();
        let jobs = if runs_on.starts_with("macos") {
            dimensions.iter().product()
        } else if runs_on == "${{ matrix.os }}" {
            let rows = body
                .lines()
                .filter(|line| line.trim_start().starts_with("- {") && line.contains("os: macos"))
                .count();
            assert!(
                rows == 0 || dimensions.is_empty(),
                "the `{name}` job runs on macOS through an `include` row of a matrix that also has \
                 list dimensions, and this test cannot tell how many jobs that makes"
            );
            rows
        } else {
            0
        };
        if jobs > 0 {
            counted.push(format!("{name}: {jobs}"));
            total += jobs;
        }
    }
    (total, counted)
}

/// Every file under `.github/` a workflow runs: the workflows and the
/// composite actions, with their text.
fn workflow_files() -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    let mut dirs = vec![repo_root().join(".github")];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "yml" || e == "yaml") {
                let text = std::fs::read_to_string(&path).unwrap();
                out.push((path, text));
            }
        }
    }
    out.sort();
    out
}

/// **No workflow files an issue.**
///
/// A failure fails its run, and every landing waits for main's runs to pass,
/// so an issue for it says nothing the red run did not. Memcheck and the
/// races workflow filed one per error until 2026-11-17.
#[test]
fn no_workflow_files_an_issue() {
    let files = workflow_files();
    let mut found = Vec::new();
    for (path, text) in &files {
        for (n, line) in text.lines().enumerate() {
            let code = line.split('#').next().unwrap_or("");
            if [
                "issues: write",
                "gh issue create",
                "gh issue comment",
                "issues.create",
            ]
            .iter()
            .any(|f| code.contains(f))
            {
                found.push(format!("{}:{}: {}", path.display(), n + 1, line.trim()));
            }
        }
    }
    assert!(
        found.is_empty(),
        "these lines file issues; fail the job instead:\n  {}",
        found.join("\n  ")
    );
    assert!(
        files.len() >= 4,
        "only {} workflow file(s) were read",
        files.len()
    );
}

/// **A Valgrind error fails its job.**
///
/// `valgrind report` exits 1 when memcheck or helgrind found an error, and
/// prints each one in the log and the job's summary. Each Valgrind job runs
/// it after every other step, whatever they did, and nothing turns its
/// failure into a pass.
#[test]
fn a_valgrind_error_fails_its_job() {
    for (file, job, dir) in [
        ("memcheck.yml", "memcheck", "$BURI_MEMCHECK"),
        ("memcheck.yml", "races", "$BURI_HELGRIND"),
    ] {
        let text =
            std::fs::read_to_string(repo_root().join(".github/workflows").join(file)).unwrap();
        for (n, line) in text.lines().enumerate() {
            let code = line.split('#').next().unwrap_or("");
            assert!(
                !code.contains("continue-on-error") && !code.contains("|| true"),
                "{file}:{}: `{}` lets a failure pass",
                n + 1,
                line.trim()
            );
        }
        let jobs = jobs(&text);
        let body = jobs
            .get(job)
            .unwrap_or_else(|| panic!("{file} has no `{job}` job"));
        let report = body
            .split("\n      - ")
            .find(|step| step.starts_with("name: Report\n"))
            .unwrap_or_else(|| panic!("{file}'s `{job}` job has no step named `Report`"));
        assert!(
            report.contains("\n        if: always()\n"),
            "{file}'s `{job}` runs `Report` only when the steps before it passed:\n{report}"
        );
        assert!(
            report.contains(&format!("valgrind report \"{dir}\"")),
            "{file}'s `{job}` `Report` does not run `valgrind report \"{dir}\"`:\n{report}"
        );
        // `tested` runs before the others and reads no artifact.
        assert_eq!(
            jobs.keys().filter(|name| *name != "tested").count(),
            3,
            "{file}'s jobs are {:?}; a job after the runs that reads their artifacts is how \
             issues used to be filed",
            jobs.keys().collect::<Vec<_>>()
        );
    }
}

/// **A push to main of a tree a pull request already passed checks nothing again.**
///
/// Main moves only by fast-forwarding to a `land/*` pull request that passed,
/// so in `ci.yml` and `memcheck.yml` every job waits for
/// `tested` and is skipped when it found that tree's passing run. A job that
/// waits for another is skipped with it. A new job without either would run
/// the whole check again on every landing. The two jobs that run only for
/// such a tree, ci.yml's `cache` and `tools`, check nothing: they save main's
/// caches.
#[test]
fn every_job_is_skipped_for_a_tree_that_already_passed() {
    let guard = "    needs: tested\n    if: needs.tested.outputs.skip != 'true'\n";
    let only_then = "    needs: tested\n    if: needs.tested.outputs.skip == 'true'\n";
    for file in ["ci.yml", "memcheck.yml"] {
        let text =
            std::fs::read_to_string(repo_root().join(".github/workflows").join(file)).unwrap();
        let jobs = jobs(&text);
        let tested = jobs
            .get("tested")
            .unwrap_or_else(|| panic!("{file} has no `tested` job"));
        assert!(
            tested.contains("event=pull_request&status=success")
                && tested.contains("head_commit.tree_id"),
            "{file}'s `tested` job no longer looks for a passing pull request run of the tree:\n\
             {tested}"
        );
        for (name, body) in &jobs {
            if name == "tested" {
                continue;
            }
            let needs_tested = body
                .lines()
                .any(|l| l.starts_with("    needs: ") && l.contains("tested"));
            let guarded = needs_tested
                && body.lines().any(|l| {
                    l.starts_with("    if: ") && l.contains("needs.tested.outputs.skip != 'true'")
                });
            let waits = body
                .lines()
                .any(|l| l.starts_with("    needs: ") && !l.contains("tested"));
            let saves_only = file == "ci.yml"
                && (name == "cache" || name == "tools")
                && body.contains(only_then);
            assert!(
                guarded || waits || saves_only,
                "{file}'s `{name}` job runs on every push to main even when its tree already \
                 passed. Add, under its key:\n{guard}"
            );
        }
    }
}

/// **Main's build caches make room before they are saved.**
///
/// The three build caches are about 6.5 GB of the repository's 10 GB. Saved
/// while main's older ones were still there, they took it past 10 GB on every
/// landing, and GitHub evicted the other caches.
#[test]
fn main_build_caches_make_room_before_they_are_saved() {
    let jobs = jobs(&workflow());
    let cache = &jobs["cache"];
    let delete = cache.find("gh cache delete");
    let save = cache.find("actions/cache/save");
    assert!(
        matches!((delete, save), (Some(d), Some(s)) if d < s),
        "ci.yml's `cache` job saves a build cache before it deletes main's older ones:\n{cache}"
    );
}

/// **Main's caches fit in GitHub's 10 GB with room to spare.**
///
/// Past 10 GB, GitHub evicts the least recently used caches. rust-cache's
/// twenty dependency caches came to about 2.7 GB on top of the 4.7 GB of build
/// caches, and once the old caches.yml saved them, GitHub evicted the protobuf runner
/// with them. Every landing then built the runner again, 468 s in run
/// 50438144583. sccache in the build cache compiles the dependencies too, so
/// rust-cache saved no time there (233 compile requests in that run with no
/// rust-cache, 279 in run 50217860589 with it).
///
/// Each cache a workflow saves is listed below with its size as of
/// 2026-12-18. A new one fails this test until it is listed here, and the
/// total must stay at 8 GB or less, which leaves 2 GB for a pull request
/// that saves before main has the cache.
#[test]
fn main_caches_fit_in_githubs_ten_gigabytes() {
    // (key prefix, MB for all of that cache's keys together)
    let budget: [(&str, u32); 7] = [
        // Linux-X64 2190, Linux-ARM64 1930, macOS-ARM64 600.
        ("buri-build-", 4750),
        // Lean `.lake` build caches for `formal/` and `crates/kernel/proofs/lean/`
        // (Linux-X64; update after the first main save measures it).
        ("lean-lake-", 200),
        ("proto-conformance-runner-", 16),
        // The nightly's lld, on three targets.
        ("linker-", 131),
        ("v0-rust-nightly-", 99),
        // The bun and Nix installers, one key for each of the three runners.
        ("bun-", 131),
        ("determinatesystem-nix-installer-", 129),
    ];
    let total: u32 = budget.iter().map(|(_, mb)| mb).sum();
    assert!(
        total <= 8000,
        "main's caches add up to {total} MB, over the 8 GB budget"
    );
    // Actions that only restore, or keep their cache on the runner's disk.
    let readers = [
        "actions/cache/restore@",
        "./.github/actions/build-cache",
        "mozilla-actions/sccache-action@",
    ];
    let mut found = 0;
    for (path, text) in workflow_files() {
        let lines: Vec<&str> = text.lines().collect();
        for (at, line) in lines.iter().enumerate() {
            let Some(action) = line.trim().trim_start_matches("- ").strip_prefix("uses: ") else {
                continue;
            };
            let param = |name: &str| {
                lines[at + 1..]
                    .iter()
                    .take(8)
                    .find_map(|l| l.trim().strip_prefix(name))
                    .map(|v| v.split("${{").next().unwrap().trim().to_string())
                    .unwrap_or_else(|| panic!("{}: `{action}` has no `{name}`", path.display()))
            };
            let key = if action.starts_with("actions/cache@")
                || action.starts_with("actions/cache/save@")
            {
                param("key: ")
            } else if action.starts_with("Swatinem/rust-cache@") {
                format!("v0-rust-{}", param("shared-key: "))
            } else if action.starts_with("oven-sh/setup-bun@") {
                "bun-".to_string()
            } else if action.starts_with("DeterminateSystems/nix-installer-action@") {
                "determinatesystem-nix-installer-".to_string()
            } else if action.contains("cache") && !readers.iter().any(|r| action.starts_with(r)) {
                panic!(
                    "{}: `{action}` looks like it caches; add what it saves to this test's \
                     budget, or add it to the readers if it saves nothing",
                    path.display()
                )
            } else {
                continue;
            };
            found += 1;
            assert!(
                budget.iter().any(|(prefix, _)| key.starts_with(prefix)),
                "{}: `{action}` saves a cache keyed `{key}…`, which isn't in the budget. List it \
                 there with its size; the total must stay at 8 GB or less.",
                path.display()
            );
        }
    }
    assert!(
        found >= 10,
        "only {found} cache-saving step(s) were found, and there were more when this was \
         written; the reading above has stopped seeing them"
    );
}

/// **Main saves the caches pull requests restore.**
///
/// A job that misses the bun or Nix installer's cache, or the protobuf
/// runner's, saves it. A pull request's save is its own, which no other pull
/// request can read, and it counts against the 10 GB all the same: about
/// 260 MB a landing while main had none. So when main moves, ci.yml's `tools`
/// job saves on each runner the ones main lacks.
#[test]
fn main_saves_the_tool_caches() {
    let only_then = "    needs: tested\n    if: needs.tested.outputs.skip == 'true'\n";
    let tools = jobs(&workflow())
        .remove("tools")
        .unwrap_or_else(|| panic!("ci.yml has no `tools` job"));
    assert!(
        tools.contains(only_then),
        "ci.yml's `tools` job runs on more than a push to main:\n{tools}"
    );
    for want in [
        "uses: oven-sh/setup-bun@",
        "uses: DeterminateSystems/nix-installer-action@",
        "uses: ./.github/actions/conformance-runner",
        "os: ubuntu-24.04 ",
        "os: ubuntu-24.04-arm ",
        "os: macos-26 ",
    ] {
        assert!(
            tools.contains(want),
            "ci.yml's `tools` job lacks `{want}`:\n{tools}"
        );
    }
}

/// **The `lean` job takes Lean from the flake.**
///
/// It downloaded elan from github.com whenever GitHub's 10 GB limit had
/// evicted the toolchain cache, and runs 50425399853 and 50431521562 failed
/// on that download. cache.nixos.org serves the flake's `packages.lean`.
#[test]
fn the_lean_job_takes_lean_from_the_flake() {
    let jobs = jobs(&workflow());
    let lean = &jobs["lean"];
    assert!(
        lean.contains("nix build .#lean"),
        "ci.yml's `lean` job no longer builds the flake's `packages.lean`:\n{lean}"
    );
    for fetch in ["curl", "wget", "elan"] {
        assert!(
            !lean.contains(fetch),
            "ci.yml's `lean` job mentions `{fetch}`; take Lean from the flake instead:\n{lean}"
        );
    }
}

/// **The `lean` job reuses `.lake` across runs, and main saves it.**
///
/// Rebuilding `formal/` and all Hax-extracted `BuriKernel` proofs from scratch
/// re-checks every unchanged module on every run. `lean` restores `.lake` from
/// main's cache before building, uploads it on a pull request miss so `cache`
/// saves it when the tree lands on main, and saves directly only on main.
#[test]
fn the_lean_job_reuses_the_lake_cache() {
    let jobs = jobs(&workflow());
    let lean = &jobs["lean"];
    let lean_code: String = lean
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    let restore = lean_code.find("uses: actions/cache/restore@");
    let build = lean_code.find("lake build");
    assert!(
        matches!((restore, build), (Some(r), Some(b)) if r < b),
        "ci.yml's `lean` job does not restore `.lake` before `lake build`:\n{lean}"
    );
    for want in [
        "formal/.lake",
        "crates/kernel/proofs/lean/.lake",
        "key: lean-lake-Linux-X64-",
        "restore-keys: lean-lake-Linux-X64-",
        "name: buri-lean-lake",
    ] {
        assert!(
            lean.contains(want),
            "ci.yml's `lean` job lacks `{want}`:\n{lean}"
        );
    }
    let cache = &jobs["cache"];
    let lean_stage = cache
        .find("name: Stage Lean .lake")
        .unwrap_or_else(|| panic!("ci.yml's `cache` job does not stage Lean `.lake`:\n{cache}"));
    let lean_section = &cache[lean_stage..];
    let delete = lean_section.find("gh cache delete");
    let save = lean_section.find("actions/cache/save");
    assert!(
        matches!((delete, save), (Some(d), Some(s)) if d < s),
        "ci.yml's `cache` job saves Lean `.lake` before deleting older ones:\n{lean_section}"
    );
    assert!(
        cache.contains("buri-lean-lake") && lean_section.contains("key: lean-lake-Linux-X64-"),
        "ci.yml's `cache` job does not download and save `buri-lean-lake`:\n{cache}"
    );
}

/// **The nightly packages a build tree it can't write to.**
///
/// The Linux legs built in a container as root, so `target/` belonged to root
/// and the runner's user packaged it. Nightlies 48435738890 to 49049283824
/// staged the archive under `target/<target>/` and failed with `Permission
/// denied`. This runs the action's `package` step against a read-only tree and
/// reads the archive it writes.
#[test]
fn the_nightly_packages_a_build_tree_it_cannot_write_to() {
    use std::os::unix::fs::PermissionsExt;
    let action =
        std::fs::read_to_string(repo_root().join(".github/actions/release-tarball/action.yml"))
            .unwrap();
    let step = action
        .split("\n    - ")
        .find(|step| step.starts_with("name: package\n"))
        .expect("the release-tarball action has no step named `package`");
    let script: String = step
        .split_once("run: |\n")
        .expect("the `package` step has no `run: |` block")
        .1
        .lines()
        .map(|l| l.strip_prefix("        ").unwrap_or(l))
        .collect::<Vec<_>>()
        .join("\n")
        .replace("${{ inputs.version }}", "0.0.1")
        .replace("${{ inputs.target }}", "some-target");

    let dir = std::env::temp_dir().join(format!("buri-ci-package-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let release = dir.join("target/some-target/release");
    std::fs::create_dir_all(release.join("libexec")).unwrap();
    std::fs::write(release.join("buri"), "buri").unwrap();
    std::fs::write(release.join("libexec/ld.lld"), "lld").unwrap();
    let locked = ["target", "target/some-target", "target/some-target/release"];
    let lock = |mode: u32| {
        for path in locked {
            let path = dir.join(path);
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        }
    };
    lock(0o555);
    let out = std::process::Command::new("bash")
        .args(["-c", &script])
        .current_dir(&dir)
        .env("GITHUB_OUTPUT", dir.join("output"))
        .output()
        .unwrap();
    let listed = std::process::Command::new("tar")
        .args(["-tzf", "buri-0.0.1-some-target.tar.gz"])
        .current_dir(&dir)
        .output()
        .unwrap();
    lock(0o755);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "the `package` step fails on a build tree it can't write to:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let listed = String::from_utf8_lossy(&listed.stdout);
    let mut entries: Vec<&str> = listed.lines().filter(|l| !l.ends_with('/')).collect();
    entries.sort_unstable();
    assert_eq!(
        entries,
        ["bin/buri", "libexec/buri/ld.lld"],
        "the archive holds: {listed}"
    );
}

/// **The nightly refuses to publish while main's Memcheck is red.**
///
/// Its memcheck and helgrind jobs are as much main's checks as `ci.yml`, so
/// the step that reads main's CI reads both.
#[test]
fn the_nightly_refuses_while_any_check_on_main_is_red() {
    let nightly =
        std::fs::read_to_string(repo_root().join(".github/workflows/nightly.yml")).unwrap();
    let step = nightly
        .split("\n      - ")
        .find(|step| step.starts_with("name: Refuse to release while main CI is red\n"))
        .expect("nightly.yml has no step named `Refuse to release while main CI is red`");
    assert!(
        step.contains("for workflow in ci.yml memcheck.yml; do")
            && step.contains("--workflow=\"$workflow\"")
            && step.contains("if [ \"$conclusion\" != \"success\" ]; then"),
        "nightly.yml's gate does not refuse when ci.yml or memcheck.yml is red on main:\n{step}"
    );
}

/// **Every memcheck run is in exactly one shard.**
///
/// `memcheck.yml` builds its test binaries once per architecture, and each
/// shard runs a list of runs: one `cargo test` invocation each, as the run's
/// `case` arm spells it. Each architecture's lists are balanced by hand on
/// its measured times. Moving a run between them must not drop it from every
/// shard of an architecture or put it in two. A run no list names is a set of
/// tests memcheck stopped checking, and one named twice is twice the runner
/// time. The architectures run the runtime's tests differently, which the
/// workflow says why: x86_64 as `runtime`, and arm64 as `runtime-no-paint`
/// and `paint-unoptimized`.
#[test]
fn every_memcheck_run_is_in_exactly_one_shard() {
    let path = repo_root().join(".github/workflows/memcheck.yml");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{} cannot be read: {e}", path.display()));
    // `- { arch: arm64, shard: backends, runs: backends agreement }`, as
    // architecture -> shard -> runs.
    let mut arches: BTreeMap<String, BTreeMap<String, Vec<String>>> = BTreeMap::new();
    let job = text
        .split("\n  memcheck:\n")
        .nth(1)
        .unwrap_or_else(|| panic!("memcheck.yml has no `memcheck` job"));
    for line in job.lines() {
        let Some(row) = line
            .trim()
            .strip_prefix("- { arch: ")
            .and_then(|r| r.strip_suffix(" }"))
        else {
            continue;
        };
        let parsed = row.split_once(", shard: ").and_then(|(arch, rest)| {
            let (shard, runs) = rest.split_once(", runs: ")?;
            Some((arch, shard, runs))
        });
        let Some((arch, shard, runs)) = parsed else {
            panic!("memcheck.yml's matrix row `{line}` is not `- {{ arch: _, shard: _, runs: _ }}`")
        };
        let previous = arches.entry(arch.to_string()).or_default().insert(
            shard.to_string(),
            runs.split_whitespace().map(str::to_string).collect(),
        );
        assert!(
            previous.is_none(),
            "memcheck.yml has two `{shard}` shards on {arch}"
        );
    }
    assert!(
        arches.keys().eq(["arm64", "x86_64"]),
        "memcheck.yml's matrix rows name the architectures {:?}, and there were arm64 and \
         x86_64 when this was written; the reading above has stopped seeing them",
        arches.keys().collect::<Vec<_>>()
    );
    // The `case` arms of the step that starts the runs: `llvm-debug | llvm-release)`.
    let step = text
        .split("- name: The runs")
        .nth(1)
        .and_then(|rest| rest.split("\n      - ").next())
        .unwrap_or_else(|| panic!("memcheck.yml has no step named `The runs`"));
    let mut arms: Vec<String> = Vec::new();
    for line in step.lines() {
        let line = line.trim();
        let Some((head, _)) = line.split_once(')') else {
            continue;
        };
        let names: Vec<&str> = head.split('|').map(str::trim).collect();
        if names.iter().all(|n| {
            !n.is_empty()
                && n.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        }) {
            arms.extend(names.iter().map(|n| n.to_string()));
        }
    }
    assert!(
        arms.len() >= 8,
        "only {} run(s) were read from memcheck.yml's `case`, and there were eight when this was \
         written; the reading above has stopped seeing them: {arms:?}",
        arms.len()
    );
    let mut shards = 0;
    for (arch, lists) in &arches {
        for run in &arms {
            let holders: Vec<&String> = lists
                .iter()
                .filter(|(_, runs)| runs.contains(run))
                .map(|(shard, _)| shard)
                .collect();
            let others: &[&str] = if arch == "arm64" {
                &["runtime"]
            } else {
                &["runtime-no-paint", "paint-unoptimized"]
            };
            let want = usize::from(!others.contains(&run.as_str()));
            assert!(
                holders.len() == want,
                "memcheck.yml's run `{run}` is in {} {arch} shard(s), {holders:?}; it belongs \
                 to {want}",
                holders.len()
            );
        }
        for (shard, runs) in lists {
            for run in runs {
                assert!(
                    arms.contains(run),
                    "memcheck.yml's {arch} shard `{shard}` lists `{run}`, which no `case` arm runs"
                );
            }
        }
        shards += lists.len();
    }
    println!(
        "{} memcheck run(s) over {shards} shard(s) on {} architectures",
        arms.len(),
        arches.len()
    );
}

/// **Each memcheck test is in one run.**
///
/// `modules` runs the native suite less what it skips, and every other run of
/// the suite picks tests by name. libtest matches both as substrings. A test
/// two runs pick runs twice on the shards' time, and a test `modules` skips
/// that no run picks isn't checked at all. So each name a run picks must
/// contain one `modules` skips, each skip must be picked, no two runs' picks
/// may overlap, and a module's name may not end another's, as `trims::` would
/// pick `list_trims::`. The conformance runs pick the same test on purpose,
/// each built another way, and memcheck runs no test `float_parity`,
/// `differential` or `cross` hold, for the workflow's reasons.
#[test]
fn no_memcheck_run_repeats_a_test_modules_runs() {
    let path = repo_root().join(".github/workflows/memcheck.yml");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{} cannot be read: {e}", path.display()));
    let body = text
        .split("            case $r in\n")
        .nth(1)
        .and_then(|rest| rest.split("            esac\n").next())
        .unwrap_or_else(|| panic!("memcheck.yml has no `case $r in` ... `esac`"));
    // Each arm on one line, comments dropped: `name) run "$r" cli "$native" a:: b:: ;;`.
    let arms: String = body
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n")
        .replace("\\\n", " ");
    // (run, pick, whether the run sets the conformance build)
    let mut picks: Vec<(String, String, bool)> = Vec::new();
    let mut skips: Vec<String> = Vec::new();
    for arm in arms.split(";;") {
        let Some((name, command)) = arm.split_once(')') else {
            continue;
        };
        let Some((env, args)) = command.split_once("\"$native\"") else {
            continue;
        };
        let conformance = env.contains("BURI_CONFORMANCE_BUILD=");
        let name = name.trim().to_string();
        let mut args = args.split_whitespace();
        while let Some(arg) = args.next() {
            if arg == "--skip" {
                assert!(
                    name == "modules",
                    "memcheck.yml's run `{name}` skips tests; only `modules` should"
                );
                skips.extend(args.next().map(str::to_string));
            } else {
                assert!(
                    name != "modules",
                    "memcheck.yml's `modules` picks `{arg}`; it runs all it does not skip"
                );
                picks.push((name.clone(), arg.to_string(), conformance));
            }
        }
    }
    assert!(
        skips.len() >= 9 && picks.len() >= 8,
        "only {} skip(s) and {} pick(s) were read from memcheck.yml's runs, and there were \
         ten and eight when this was written; the reading above has stopped seeing them",
        skips.len(),
        picks.len()
    );
    for (run, pick, _) in &picks {
        assert!(
            skips.iter().any(|skip| pick.contains(skip.as_str())),
            "memcheck.yml's run `{run}` picks `{pick}`, and `modules` runs it too: skip it there"
        );
    }
    let unchecked = ["float_parity::", "differential::", "cross::"];
    for skip in &skips {
        assert!(
            unchecked.contains(&skip.as_str())
                || picks
                    .iter()
                    .any(|(_, pick, _)| pick.contains(skip.as_str())),
            "memcheck.yml's `modules` skips `{skip}`, and no run picks it: those tests run nowhere"
        );
    }
    for (i, (run, pick, conformance)) in picks.iter().enumerate() {
        for (other, theirs, both) in &picks[i + 1..] {
            assert!(
                !(pick.contains(theirs.as_str()) || theirs.contains(pick.as_str()))
                    || (*conformance && *both),
                "memcheck.yml's runs `{run}` and `{other}` both pick `{pick}` and `{theirs}`, \
                 so their tests run twice"
            );
        }
    }
    let main = repo_root().join("cli/tests/native/main.rs");
    let main = std::fs::read_to_string(&main)
        .unwrap_or_else(|e| panic!("{} cannot be read: {e}", main.display()));
    let modules: Vec<&str> = main
        .lines()
        .filter_map(|l| l.strip_prefix("mod ")?.strip_suffix(';'))
        .collect();
    assert!(
        modules.len() >= 100,
        "only {} module(s) were read from cli/tests/native/main.rs, and there were 127 when \
         this was written; the reading above has stopped seeing them",
        modules.len()
    );
    for filter in skips.iter().chain(picks.iter().map(|(_, pick, _)| pick)) {
        let Some(module) = filter.strip_suffix("::") else {
            continue;
        };
        for other in &modules {
            assert!(
                *other == module || !other.ends_with(module),
                "memcheck.yml's `{filter}` also matches the native module `{other}`"
            );
        }
    }
    println!("{} pick(s), {} skip(s)", picks.len(), skips.len());
}

/// **Memcheck's test binaries never read the cargo registry at run time.**
///
/// `memcheck.yml` builds the native suite and the runtime's unit tests in one
/// job and runs them in another, which has the checkout but not `~/.cargo`. A
/// test that needs a dependency's source reads it at compile time instead, the
/// way `runtime-tests/build.rs` hands `tls.rs` graviola's `cpu.rs`.
#[test]
fn memcheck_binaries_do_not_read_the_cargo_registry() {
    let root = repo_root();
    let mut found = Vec::new();
    for path in rust_sources() {
        let relative = path.strip_prefix(&root).unwrap_or(&path);
        if !(relative.starts_with("cli/runtime") || relative.starts_with("cli/tests/native")) {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        for (number, line) in text.lines().enumerate() {
            let line = code(line);
            if line.contains("CARGO_HOME") || line.contains("registry/src") {
                found.push(format!("{}:{}", relative.display(), number + 1));
            }
        }
    }
    assert!(
        found.is_empty(),
        "these lines look for the cargo registry, which memcheck's shards do not have: {found:?}"
    );
}

/// **No build script looks for a dependency's source in the cargo registry.**
///
/// Cargo can take a crate from elsewhere: `nix build` vendors every crate into
/// the store, and `CARGO_HOME` there has no `registry/src`. A build script that
/// needs a dependency's source asks cargo where it is, the way
/// `runtime-tests/build.rs` asks `cargo metadata` for graviola's.
#[test]
fn build_scripts_do_not_assume_the_cargo_registry() {
    let root = repo_root();
    let mut found = Vec::new();
    for path in rust_sources() {
        if path.file_name().is_none_or(|name| name != "build.rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        for (number, line) in text.lines().enumerate() {
            if code(line).contains("registry/src") {
                let relative = path.strip_prefix(&root).unwrap_or(&path);
                found.push(format!("{}:{}", relative.display(), number + 1));
            }
        }
    }
    assert!(
        found.is_empty(),
        "these build scripts look for a crate under the cargo registry, which a vendored \
         build does not have: {found:?}"
    );
}

/// **The protobuf conformance runner is cached under its derivation's path.**
///
/// Building it was most of the `proto-conformance` job, now a step of the
/// `test` job's x86_64 leg. The `.drv` path
/// hashes every input of the build, so it changes exactly when the runner
/// could. A key made of anything else, like a hash of `flake.lock` or
/// `flake.nix`, either misses on edits that can't change the runner or hits
/// on a stale one.
#[test]
fn the_conformance_runner_is_cached_by_its_derivation() {
    let body =
        std::fs::read_to_string(repo_root().join(".github/actions/conformance-runner/action.yml"))
            .unwrap();
    assert!(
        body.contains("nix eval --raw .#conformance-runner.drvPath"),
        "the conformance-runner action no longer reads the runner's derivation path"
    );
    let keys: Vec<&str> = body
        .lines()
        .filter_map(|line| line.trim().strip_prefix("key: "))
        .collect();
    assert!(
        !keys.is_empty()
            && keys
                .iter()
                .all(|key| *key == "proto-conformance-runner-${{ steps.runner.outputs.drv }}"),
        "the conformance-runner action's cache keys are {keys:?}; the runner's must be its \
         derivation path and nothing else"
    );
}

/// **Every job that tests `buri` with the runner's own cargo builds it with a
/// native backend.** A generator's tool is compiled for the machine it runs
/// on, so a toolchain without that machine's stencils can't build a
/// repository with a generator in it. `cli/build.rs` writes empty stencils
/// when `CC` is gcc, and a job left on the runner's default then fails every
/// such build with `tool-failed`, as the `protobuf conformance` and `language
/// server budget` jobs did in run 42495427054. A job in a `nix develop` shell
/// gets the shell's clang, so only a step without one is read here.
#[test]
fn every_job_testing_buri_outside_nix_builds_a_native_backend() {
    let text = workflow();
    let mut checked = 0;
    for (name, body) in jobs(&text) {
        let tests_buri = body.lines().map(code).any(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            let cargo = words
                .windows(2)
                .any(|w| w[0] == "cargo" && (w[1] == "test" || w[1] == "bench"));
            cargo && words.windows(2).any(|w| w == ["-p", "buri"]) && !line.contains("nix develop")
        });
        if !tests_buri {
            continue;
        }
        checked += 1;
        assert!(
            body.lines().any(|l| code(l).trim() == "CC: clang"),
            "the `{name}` job tests `buri` without `CC: clang`, so its toolchain has no stencils \
             and every generator's tool fails to build. Set `CC: clang` in the job's `env:`."
        );
        assert!(
            body.contains("rustup target add") && body.contains("-unknown-linux-musl"),
            "the `{name}` job tests `buri` without the musl standard library, so the runtime a \
             tool links against is built for glibc. Install it as the `test` job does."
        );
    }
    assert!(
        checked >= 3,
        "only {checked} job(s) were found testing `buri` outside a `nix develop` shell, and there \
         were three when this was written; the reading above has stopped seeing them"
    );
}

/// **The build cache is one per architecture, not one per job.**
///
/// Each job used to cache its own `target/*/build` for the fat-LTO runtime
/// archive in it: 100-500 MB a copy, about ten copies an architecture, which
/// filled GitHub's 10 GB cap. `cli/build.rs` keeps each archive by stamp in
/// `~/.buri/toolchain-build/runtime`, and sccache keeps the compiled workspace
/// crates, so every job that builds `buri` restores that one cache before its
/// first build and uploads what it used after its last, and ci.yml's `cache`
/// job saves those, one key an architecture, when main moves.
#[test]
fn the_build_cache_is_one_per_architecture() {
    let mut keeping = 0;
    for file in ["ci.yml", "memcheck.yml"] {
        let text =
            std::fs::read_to_string(repo_root().join(".github/workflows").join(file)).unwrap();
        for (name, body) in jobs(&text) {
            assert!(
                !body.lines().any(|line| {
                    // Cargo's own build directories, not an artifact like
                    // `target/coverage/build`.
                    let line = line.trim().trim_start_matches("path:").trim();
                    line.starts_with("target/")
                        && ["/*/build", "/debug/build", "/release/build"]
                            .iter()
                            .any(|end| line.ends_with(end))
                }),
                "{file}'s `{name}` job caches a `build/` directory of its own; restore \
                 .github/actions/build-cache instead"
            );
            let builds = body.lines().map(code).any(|line| {
                let words: Vec<&str> = line.split_whitespace().collect();
                words.windows(2).any(|w| {
                    w[0] == "cargo" && ["test", "build", "bench", "clippy", "run"].contains(&w[1])
                }) && !line.contains("--no-default-features")
                    && !line.contains("buri-compiler-coverage -- --merge")
            });
            let restore = body.find("step: restore");
            let keep = body.find("step: keep");
            if !builds {
                continue;
            }
            keeping += 1;
            assert!(
                restore.is_some_and(|r| keep.is_some_and(|k| r < k)),
                "{file}'s `{name}` job builds without restoring the build cache before its first \
                 build and keeping it after its last:\n  - uses: \
                 ./.github/actions/build-cache\n    with:\n      step: restore"
            );
        }
    }
    assert!(
        keeping >= 10,
        "only {keeping} job(s) were found building `buri`, and there were ten when this was \
         written; the reading above has stopped seeing them"
    );
    let text = workflow();
    let cache = jobs(&text)
        .remove("cache")
        .unwrap_or_else(|| panic!("ci.yml has no `cache` job"));
    for arch in ["Linux-X64", "Linux-ARM64", "macOS-ARM64"] {
        assert!(
            cache.contains(&format!("key: buri-build-{arch}-${{{{ github.sha }}}}")),
            "ci.yml's `cache` job doesn't save the {arch} build cache"
        );
    }
}

/// **A pull request saves no cache.**
///
/// A pull request's cache is its own, which no other pull request can read,
/// and it counts against GitHub's 10 GB cap all the same, so it pushes main's
/// out. Every cache in CI and Memcheck is saved on main only: by
/// rust-cache's `save-if`, by an `actions/cache/save` step whose `if:` names
/// main, or by ci.yml's `cache` job, which runs only on main.
#[test]
fn a_pull_request_saves_no_cache() {
    for (path, text) in workflow_files() {
        if !path.ends_with("action.yml") {
            continue;
        }
        let lines: Vec<&str> = text.lines().collect();
        for (at, line) in lines.iter().enumerate() {
            let line = line.trim().trim_start_matches("- ");
            assert!(
                !line.starts_with("uses: actions/cache@"),
                "{} uses actions/cache, which saves on a pull request's miss",
                path.display()
            );
            if line.starts_with("uses: actions/cache/save@") {
                assert!(
                    lines[..at]
                        .last()
                        .is_some_and(|l| l.contains("github.ref == 'refs/heads/main'")),
                    "{} saves a cache on a pull request",
                    path.display()
                );
            }
        }
    }
    for file in ["ci.yml", "memcheck.yml"] {
        let text =
            std::fs::read_to_string(repo_root().join(".github/workflows").join(file)).unwrap();
        for (name, body) in jobs(&text) {
            let lines: Vec<&str> = body.lines().collect();
            for (at, line) in lines.iter().enumerate() {
                let line = line.trim().trim_start_matches("- ");
                assert!(
                    !line.starts_with("uses: actions/cache@"),
                    "{file}'s `{name}` job uses actions/cache, which saves on a pull request's \
                     miss; restore with actions/cache/restore and save on main only"
                );
                if line.starts_with("uses: Swatinem/rust-cache@") {
                    assert!(
                        lines[at..]
                            .iter()
                            .take(4)
                            .any(|l| l.trim() == "save-if: ${{ github.ref == 'refs/heads/main' }}"),
                        "{file}'s `{name}` job's rust-cache saves on a pull request"
                    );
                }
                if line.starts_with("uses: actions/cache/save@") && name != "cache" {
                    assert!(
                        lines[..at]
                            .last()
                            .is_some_and(|l| l.contains("if: github.ref == 'refs/heads/main'")),
                        "{file}'s `{name}` job saves a cache on a pull request"
                    );
                }
            }
        }
    }
}

/// **The coverage jobs download the local test runner; they never build it.**
///
/// Every coverage job enters the flake's `coverage` shell, and no binary cache
/// holds a runner the flake builds itself. Built from source, it was the
/// slowest step of the slowest job: eight minutes of the macOS shard and four
/// of every Linux one (run 42361847351). So the flake fetches the release
/// tarball, at a version `.config/` still accepts.
///
/// Assembled rather than written, for the reason the test above gives.
#[test]
fn the_flake_downloads_the_test_runner_at_an_accepted_version() {
    let runner = format!("next{}", "est");
    let flake = std::fs::read_to_string(repo_root().join("flake.nix")).unwrap();
    let marker = format!("cargoN{} =", &runner[1..]);
    let at = flake
        .find(&marker)
        .unwrap_or_else(|| panic!("flake.nix no longer defines `{marker}`; this test reads it"));
    let block = &flake[at..at + flake[at..].find("\n\n").unwrap_or(flake.len() - at)];
    assert!(
        block.contains("fetchurl") && !block.contains("buildRustPackage"),
        "flake.nix builds the test runner instead of fetching its release binary. That build \
         runs in every coverage job, eight minutes on macOS.\n--- the block ---\n{block}"
    );
    let triple = |text: &str| -> Vec<u32> {
        text.split('.')
            .map(|part| part.trim_matches(|c: char| !c.is_ascii_digit()))
            .map(|part| part.parse().unwrap())
            .collect()
    };
    let quoted_after = |text: &str, key: &str| -> String {
        let rest = &text[text.find(key).unwrap_or_else(|| panic!("no `{key}`")) + key.len()..];
        rest.split('"').nth(1).unwrap().to_string()
    };
    let fetched = triple(&quoted_after(block, "version ="));
    let config =
        std::fs::read_to_string(repo_root().join(".config").join(format!("{runner}.toml")))
            .unwrap();
    let required = triple(&quoted_after(&config, "required ="));
    assert!(
        fetched >= required,
        "flake.nix fetches {runner} {fetched:?}, older than the {required:?} .config/ requires"
    );
}

/// **No dev shell stops clang building the x86-64 stencils on arm64.**
///
/// `NIX_CC_WRAPPER_SUPPRESS_TARGET_WARNING` makes the clang wrapper put the
/// host's `-march` ahead of every `--target=`. On arm64, clang then refuses
/// `armv8-a` for x86-64, and the build writes an empty x86-64 stencil library.
/// The `perf` shell set it, and Memcheck builds in that shell, so every
/// cross-emission test failed on arm64 there (#337 to #340) while CI's own
/// shell passed them.
#[test]
fn no_dev_shell_suppresses_the_clang_wrappers_target_warning() {
    let flake = std::fs::read_to_string(repo_root().join("flake.nix")).unwrap();
    let setting: Vec<&str> = flake
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .filter(|line| line.contains("NIX_CC_WRAPPER_SUPPRESS_TARGET_WARNING"))
        .collect();
    assert!(
        setting.is_empty(),
        "flake.nix sets NIX_CC_WRAPPER_SUPPRESS_TARGET_WARNING, which leaves an arm64 build \
         with no x86-64 stencils:\n{}",
        setting.join("\n")
    );
}

/// **The cap can tell a child that is working from one that is stuck.**
///
/// The discriminator itself, asked of two real processes and nothing else. A
/// shell spinning in userspace must read as runnable and a `sleep` must not —
/// on any machine, at any load, because being queued for a core is not a
/// quantity. That is the fact the cap rests on, and asserting it directly is
/// what stops the two cases below from resting on how much processor time a
/// loaded machine happened to hand out.
///
/// It reads a *tree*: the `sh` in front of each of these execs its command, so
/// what is being read is the one process, and
/// `the_hang_cap_kills_a_tree_that_is_only_sleeping` is the case with a
/// generation under it.
///
/// Both waits are bounded and generous. Neither is a timing assertion — a
/// spinner that is not runnable within a minute of being spawned is a broken
/// reading, not a slow machine.
#[test]
fn the_reading_tells_a_spinning_child_from_a_sleeping_one() {
    use std::time::{Duration, Instant};

    let mut spinner = silently("while :; do :; done");
    let mut sleeper = silently("sleep 600");
    let (spinning, sleeping) = (spinner.id(), sleeper.id());

    let runnable = |pid: u32, want: bool| {
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            let look = hang::look(pid).expect("this host reports what a process is doing");
            if look.runnable == want {
                return look;
            }
            assert!(
                Instant::now() < until,
                "a minute of asking and `{pid}` never read as runnable = {want}: the hang cap \
                 has nothing to tell a busy tree from a stuck one by"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let busy = runnable(spinning, true);
    let idle = runnable(sleeping, false);

    let _ = spinner.kill();
    let _ = spinner.capped_wait();
    let _ = sleeper.kill();
    let _ = sleeper.capped_wait();
    println!("a spinner reads {busy:?}; a sleeper reads {idle:?}");
}

/// **A process is working when any of its threads is**, not only its first.
///
/// A compiler that hands its work to a pool and joins it is asleep on its main
/// thread for the whole build. Linux's `/proc/<pid>/stat` letter is that main
/// thread's alone, so a reading that stopped there called such a process
/// stuck, however hard its pool was spinning.
///
/// The child is this test binary run again with [`SPIN_OFF_MAIN`] set: one
/// thread spinning and the main one asleep. It says when both are in place,
/// and from then on every reading must say runnable. Twenty in a row, because
/// a main thread that has only just printed may not be asleep yet; the
/// spinner is runnable at every instant, so the count is not a timing guess.
#[test]
fn the_reading_counts_every_thread_of_a_process() {
    use std::io::BufRead;
    use std::time::Duration;

    if std::env::var_os(SPIN_OFF_MAIN).is_some() {
        std::thread::spawn(|| loop {
            std::hint::spin_loop();
        });
        println!("{SPIN_OFF_MAIN}");
        std::thread::sleep(Duration::from_secs(600));
        return;
    }
    let mut child = std::process::Command::new(std::env::current_exe().expect("this test's path"))
        .args([
            "--exact",
            "the_reading_counts_every_thread_of_a_process",
            "--test-threads=1",
            "--nocapture",
        ])
        .env(SPIN_OFF_MAIN, "1")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("this test can run itself");
    let pid = child.id();
    let mut lines = std::io::BufReader::new(child.stdout.take().expect("piped")).lines();
    // `contains`: libtest has already written `test <name> ... ` on this line.
    let ready = lines.any(|line| line.is_ok_and(|l| l.contains(SPIN_OFF_MAIN)));
    let looks: Vec<_> = (0..20)
        .map(|_| {
            std::thread::sleep(Duration::from_millis(20));
            hang::look(pid).expect("this host reports what a process is doing")
        })
        .collect();
    let _ = child.kill();
    let _ = child.capped_wait();
    assert!(ready, "the child never said its spinner was running");
    assert!(
        looks.iter().all(|look| look.runnable),
        "a process with a spinning thread and a sleeping main one read as not runnable: \
         {looks:?}. The hang cap would call a compiler joining its own pool stuck."
    );
}

/// What tells [`the_reading_counts_every_thread_of_a_process`]'s run of itself
/// that it is the child.
const SPIN_OFF_MAIN: &str = "BURI_TEST_SPIN_OFF_MAIN";

/// **A child that is working is not killed for being quiet**, however little of
/// the machine it is getting.
///
/// What a `buri build` of a fifty-thousand-arm match looks like from outside,
/// and what run 34121595426's arm64 leg killed at five minutes for being quiet.
/// The work is a **grandchild's** — the shape of every build in this suite,
/// where `buri` waits on `bun`, on `cc` or on a linker — and both pipes are
/// closed, so silence is the whole of what the cap can see.
///
/// **Deterministic under any load**, which the first version of this was not:
/// it spun with `yes`, whose writes this machine can block, and it asked the
/// cap to notice processor time, which a starved or lagging reading may report
/// as none. A shell looping in userspace is runnable at every instant it
/// exists, and runnable is the half of the rule that is not a quantity.
#[test]
fn the_hang_cap_leaves_a_busy_child_alone() {
    use std::time::{Duration, Instant};

    let cap = Duration::from_secs(1);
    let started = Instant::now();
    let mut child = silently("while :; do :; done & busy=$!; sleep 2; kill $busy; wait");
    let status = hang::wait_capped(&mut child, "a busy grandchild", cap);

    assert!(
        status.success(),
        "the shell holding the busy grandchild failed on its own: {status}"
    );
    let ran = started.elapsed();
    assert!(
        ran > cap,
        "the child stopped after {ran:?}, inside one cap period, so the cap was never reached and \
         this test asserted nothing about it"
    );
    println!("a busy, silent tree survived {ran:?} of a {cap:?} cap");
}

/// **And a tree that is only sleeping is still killed.**
///
/// The other side of the case above, and the one that stops the tree walk from
/// making everything unkillable: the same two generations, with the grandchild
/// asleep instead of working. Nothing here is runnable and nothing spends
/// anything, which is the whole of what "stuck" means to this cap.
///
/// `hang.rs`'s own `the_cap_fires_and_names_what_it_killed` is the one-process
/// version. This is the one that would still pass if the walk stopped at the
/// child, and fail if a sleeping *tree* were mistaken for a busy one.
#[test]
fn the_hang_cap_kills_a_tree_that_is_only_sleeping() {
    use std::time::Duration;

    let cap = Duration::from_secs(1);
    let mut child = silently("sleep 600 & wait");
    let id = child.id();
    let fired = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        hang::wait_capped(&mut child, "a sleeping tree", cap)
    }));

    let panic = fired.expect_err("a tree that sleeps for ten minutes outlives a one-second cap");
    let said = panic
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| panic.downcast_ref::<&str>().copied())
        .unwrap_or("");
    assert!(
        said.contains("the hang cap fired") && said.contains("a sleeping tree"),
        "the cap fired and did not say what it killed: {said:?}"
    );
    assert!(
        said.contains("the_hang_cap_kills_a_tree_that_is_only_sleeping"),
        "the cap fired and did not name the test it fired in: {said:?}"
    );
    let alive = std::process::Command::new("kill")
        .args(["-0", &id.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .capped_status()
        .expect("`kill` is on PATH");
    assert!(
        !alive.success(),
        "the cap fired and left process {id} running"
    );
}

/// **And a tree that never stops working is killed by the ceiling.**
///
/// The rule above cannot reach this one, and says so: a program looping for
/// ever is runnable at every look, which is precisely what the cap reads as
/// working. So every wait carries a ceiling on processor time, and `fuzz.rs`
/// passes a tighter one, since "this input loops" is a finding it records. This
/// is that ceiling, fired at a real spinning process.
///
/// **Bounded by construction rather than by hope.** The shell counts to five
/// million and stops, which is about six seconds of processor time on this
/// machine and cannot be less: a ceiling that never fired would be a `watch`
/// that returns `Ok` and a failing assertion here, never a test that hangs. And
/// the ceiling is two hundred milliseconds against a spinner that cannot finish
/// without spending thirty times that, so which way this goes is not a race —
/// on a starved machine the loop simply takes longer to spend the same work.
#[test]
fn the_hang_cap_kills_a_runaway_that_spins() {
    use std::time::{Duration, Instant};

    let started = Instant::now();
    let mut child = silently("i=0; while [ \"$i\" -lt 5000000 ]; do i=$((i+1)); done");
    let id = child.id();
    let bounds = hang::Bounds {
        work: Duration::from_millis(200),
        ..hang::Bounds::idle(Duration::from_secs(60))
    };
    let killed = match hang::watch(&mut child, "a runaway", bounds) {
        Err(killed) => killed,
        Ok(status) => panic!(
            "the shell counted to five million and exited {status} in {:?}, so the ceiling never \
             fired: a program that only ever works is one nothing here would stop",
            started.elapsed()
        ),
    };

    let said = killed.verdict();
    assert!(
        said.contains("processor time") && said.contains("a runaway"),
        "the ceiling fired and did not say what it killed or on what evidence: {said:?}"
    );
    assert!(
        said.contains("past a ceiling of"),
        "a runaway was reported as something other than a runaway, which sends its reader \
         looking for a deadlock in a program that was spinning: {said:?}"
    );
    let alive = std::process::Command::new("kill")
        .args(["-0", &id.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .capped_status()
        .expect("`kill` is on PATH");
    assert!(
        !alive.success(),
        "the ceiling fired and left process {id} running"
    );
    println!("a runaway was killed after {:?}: {said}", started.elapsed());
}

/// **A test whose child spins fails by name, and nothing of the child is left.**
///
/// The grandchild spins for ever, so a kill that stopped at the child would
/// leave it burning a core. The child's own loop is bounded, so a ceiling that
/// never fired is a failed assertion here rather than a hung test.
#[test]
fn a_test_whose_child_spins_fails_naming_itself_and_kills_the_tree() {
    use std::io::BufRead as _;
    use std::time::Duration;

    let spin = r#"i=0; while [ "$i" -lt 5000000 ]; do i=$((i+1)); done"#;
    let mut child = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("(while :; do :; done) & echo $!; {spin}"))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("`sh` is on PATH");
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.take().expect("piped"))
        .read_line(&mut line)
        .expect("the shell names its grandchild");
    let grandchild: u32 = line.trim().parse().expect("a pid");
    let _cleanup = Killing(grandchild);
    let id = child.id();

    let bounds = hang::Bounds {
        work: Duration::from_millis(200),
        ..hang::Bounds::idle(Duration::from_secs(60))
    };
    let said = panicked(|| hang::wait_within(&mut child, "sh spinning", bounds));

    for what in [
        "a_test_whose_child_spins_fails_naming_itself_and_kills_the_tree",
        "`sh spinning`",
        "so it was killed after",
        "processor time",
    ] {
        assert!(said.contains(what), "the report lacks {what:?}: {said}");
    }
    gone(id);
    gone(grandchild);
}

/// **And a test whose child swells fails the same way**, before it takes the
/// machine with it. The shell doubles a string to 64 MiB and then holds it.
#[test]
fn a_test_whose_child_swells_fails_naming_itself() {
    use std::time::Duration;

    let mut child = silently(
        // The `:` after `sleep` keeps the shell, and its string, from being
        // replaced by `sleep`.
        r#"s=x; i=0; while [ "$i" -lt 26 ]; do s="$s$s"; i=$((i+1)); done; sleep 600; :"#,
    );
    let id = child.id();
    let bounds = hang::Bounds {
        memory: 32 << 20,
        ..hang::Bounds::idle(Duration::from_secs(60))
    };
    let said = panicked(|| hang::wait_within(&mut child, "sh swelling", bounds));

    for what in [
        "a_test_whose_child_swells_fails_naming_itself",
        "`sh swelling`",
        "so it was killed after",
        "past a ceiling of 32 MiB",
    ] {
        assert!(said.contains(what), "the report lacks {what:?}: {said}");
    }
    gone(id);
}

/// **A child that prints for ever is a swelling one too**: what it prints is
/// held here, while the child itself stays small and runnable. The work
/// ceiling only bounds the run if the memory ceiling never fires.
#[test]
fn a_test_whose_child_prints_for_ever_fails_naming_itself() {
    use std::time::Duration;

    let mut cmd = std::process::Command::new("yes");
    cmd.arg("a line nothing reads");
    let bounds = hang::Bounds {
        memory: 32 << 20,
        work: Duration::from_secs(5),
        ..hang::Bounds::idle(Duration::from_secs(60))
    };
    let said = panicked(|| hang::output_within(cmd, "yes printing", bounds));
    for what in [
        "a_test_whose_child_prints_for_ever_fails_naming_itself",
        "`yes printing`",
        "past a ceiling of 32 MiB",
    ] {
        assert!(said.contains(what), "the report lacks {what:?}: {said}");
    }
}

/// **A killed test binary's report names the test it was running**, from the
/// last lines it printed. Memcheck runs the runtime's tests as one program, so
/// the program's name alone doesn't say which test hung.
#[test]
fn a_killed_test_binary_names_the_test_it_was_running() {
    use std::time::Duration;

    let mut cmd = std::process::Command::new("sh");
    cmd.arg("-c")
        .arg("echo 'test rt::waits_for_ever ... '; sleep 600; :");
    let said = panicked(|| hang::capped_output(cmd, "a test binary", Duration::from_secs(1)));
    for what in ["`a test binary`", "test rt::waits_for_ever ..."] {
        assert!(said.contains(what), "the report lacks {what:?}: {said}");
    }
}

/// **Memory a tree shares is counted once.** A forked child shares its
/// parent's pages until one of them writes, and every process mapping one
/// binary shares its code. A build with 96 tools running at once held about
/// 1 GiB, but adding up what each process had resident counted each shared
/// page once per process and said 5 GiB, so the build was killed for a ceiling
/// it never reached. Here the shell builds a 64 MiB string and forks four
/// subshells that hold it, so a sum that counted it per process would say five
/// times what the shell held alone.
#[test]
fn memory_a_tree_shares_is_counted_once() {
    use std::io::{BufRead as _, Write as _};

    let mut child = std::process::Command::new("sh")
        .arg("-c")
        // Fd 3 is the input, since a child started with `&` reads nothing
        // otherwise. The `:` keeps each subshell, and its copy of the string,
        // from being replaced by `read`. Every process ends with the input.
        .arg(
            r#"s=x; i=0; while [ "$i" -lt 26 ]; do s="$s$s"; i=$((i+1)); done
            exec 3<&0; echo built; read _
            for i in 1 2 3 4; do (read _ <&3; :) & done; echo forked; read _; wait"#,
        )
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("`sh` is on PATH");
    let id = child.id();
    let mut lines = std::io::BufReader::new(child.stdout.take().expect("piped")).lines();
    let mut next = |want: &str| {
        let line = lines.next().and_then(Result::ok);
        assert_eq!(line.as_deref(), Some(want), "the shell stopped early");
    };
    let mut input = child.stdin.take().expect("piped");
    let look = || hang::look(id).expect("this host reports what a process holds");

    next("built");
    let alone = look();
    writeln!(input).expect("the shell reads its input");
    next("forked");
    let forked = look();
    drop(input);
    child
        .capped_wait()
        .expect("the shell exits once its input ends");

    assert!(
        alone.memory >= 64 << 20,
        "the shell held {} MiB, less than its own string",
        alone.memory >> 20
    );
    assert!(
        forked.memory < alone.memory * 2,
        "the shell held {} MiB alone and its tree {} MiB once it had forked four subshells \
         sharing those pages, so shared pages were counted once per process",
        alone.memory >> 20,
        forked.memory >> 20
    );
}

/// Kills its pid when dropped, so a failed assertion leaves no spinner behind.
struct Killing(u32);

impl Drop for Killing {
    fn drop(&mut self) {
        let _ = std::process::Command::new("kill")
            .args(["-9", &self.0.to_string()])
            .stderr(std::process::Stdio::null())
            .capped_status();
    }
}

/// What `run` panicked with. Fails if it returned.
fn panicked<T: std::fmt::Debug>(run: impl FnOnce() -> T) -> String {
    let fired = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
    let panic = fired.expect_err("the child finished on its own, so no ceiling fired");
    panic
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_default()
}

/// Asserts `pid` is gone. A killed orphan is reaped by `init` in its own time,
/// so this asks until it is, for as long as a minute.
fn gone(pid: u32) {
    use std::time::{Duration, Instant};
    let until = Instant::now() + Duration::from_secs(60);
    let alive = || {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .capped_status()
            .is_ok_and(|s| s.success())
    };
    while alive() {
        assert!(Instant::now() < until, "process {pid} outlived its kill");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// One shell running `script`, with both pipes closed.
fn silently(script: &str) -> std::process::Child {
    std::process::Command::new("sh")
        .arg("-c")
        .arg(script)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("`sh` is on PATH")
}

/// The packages of the workspace, as `directory -> package name`.
///
/// Two files rather than one: the root manifest says which directories are
/// members, and each member's own manifest says what its package is called.
/// The distinction is the whole point of this — `cli/`'s package is `buri`, and
/// a reader who assumed the directory was the name would look for a
/// `-p cli` that never existed.
fn workspace_members() -> BTreeMap<String, String> {
    let root = repo_root();
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let after = manifest.split("members = [").nth(1).unwrap_or_else(|| {
        panic!("the root Cargo.toml has no `members = [` — the workspace has been restructured")
    });
    let list = after.split(']').next().unwrap_or("");
    // A member is a directory or, for `crates/*`, every directory under one.
    let mut dirs = Vec::new();
    for dir in list.split(',') {
        let dir = dir.trim().trim_matches('"');
        match dir.strip_suffix("/*") {
            Some(parent) => {
                let mut under: Vec<String> = std::fs::read_dir(root.join(parent))
                    .unwrap_or_else(|e| panic!("{parent}/ cannot be read: {e}"))
                    .flatten()
                    .filter(|e| e.path().join("Cargo.toml").is_file())
                    .map(|e| format!("{parent}/{}", e.file_name().to_string_lossy()))
                    .collect();
                under.sort();
                dirs.extend(under);
            }
            None if dir.is_empty() => {}
            None => dirs.push(dir.to_string()),
        }
    }
    let mut out = BTreeMap::new();
    for dir in &dirs {
        let dir = dir.as_str();
        let path = root.join(dir).join("Cargo.toml");
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("{} cannot be read: {e}", path.display()));
        // `name` under `[package]`, and not the one under `[lib]` — which in
        // `website/Cargo.toml` says the same thing and in another member might
        // not.
        let mut section = "";
        let mut name = None;
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                section = line;
            } else if section == "[package]" && line.starts_with("name") {
                name = strings(line).into_iter().next();
                break;
            }
        }
        let name = name.unwrap_or_else(|| panic!("{} names no package", path.display()));
        out.insert(dir.to_string(), name);
    }
    out
}

/// Every member of the workspace is tested by some job.
///
/// `website` was not, for as long as it had existed: `members = ["cli",
/// "website"]`, every `cargo test` in the workflow was `-p buri`, and its
/// forty-one tests ran nowhere. The mechanisms that exist to catch a test that
/// does not run were blind to it — they carry no `#[ignore]`, so the scan above
/// sees nothing, and no runner assumption of theirs was broken, so nothing
/// panicked. Those ask "was a test skipped"; this asks the question underneath
/// it, which is whether the suite was ever asked for at all.
#[test]
fn every_workspace_member_is_tested_by_a_job() {
    let text = workflow();
    let members = workspace_members();
    assert!(
        members.len() >= 2,
        "only {} workspace member(s) were parsed out of the root manifest, and there have been \
         two since `website` was added — this test is asserting nothing",
        members.len()
    );
    let mut untested = Vec::new();
    for (dir, package) in &members {
        // The whole word, not the prefix: `-p website` must not be satisfied by
        // a `-p websites`, and a package whose name is another's prefix is the
        // day a substring test would report a member as covered by the job that
        // covers its neighbour.
        //
        // Any `-p` of a `cargo test` command counts, because one command asks
        // for every crate of the toolchain at once.
        let covered = text
            .lines()
            .filter(|line| line.contains("cargo test "))
            .any(|line| {
                line.split_whitespace()
                    .collect::<Vec<_>>()
                    .windows(2)
                    .any(|w| w == ["-p", package.as_str()])
            });
        if !covered {
            untested.push(format!("{dir}/ (package `{package}`)"));
        }
    }
    assert!(
        untested.is_empty(),
        "{} workspace member(s) are in `members` and in no `cargo test` in ci.yml, so their tests \
         run on no job:\n  {}\nA package nothing asks for is a package where every test is \
         skipped, and the `#[ignore]` scan above cannot see it — there is nothing for it to find.",
        untested.len(),
        untested.join("\n  ")
    );
    println!(
        "{} workspace member(s), each asked for by a job",
        members.len()
    );
}

/// Every `ci::deferred_to` names a job that is in the workflow and still asks
/// for the tests that defer to it.
///
/// A deferral is the one skip this repository allows on a runner, and it is
/// allowed *because* the assertion is made elsewhere in the same workflow. The
/// day the job is renamed or deleted, the deferral is a plain skip and the only
/// thing that would have noticed is this.
#[test]
fn every_deferral_names_a_job_that_still_asks_for_it() {
    // Memcheck's workflow runs this suite too, under `BURI_MEMCHECK`.
    let memcheck = repo_root().join(".github/workflows/memcheck.yml");
    let text = workflow() + &std::fs::read_to_string(memcheck).unwrap();
    let names: Vec<&str> = text
        .lines()
        .filter_map(|line| line.trim().strip_prefix("name: "))
        .map(str::trim)
        .collect();

    // Assembled rather than written, for the reason `IGNORE` is: this file is
    // one of the files walked below.
    let needle = format!("ci::deferred{}(", "_to");

    let mut found = 0;
    for path in rust_sources() {
        let source = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = source.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            if !code(line).contains(&needle) {
                continue;
            }
            // The first two string literals from the call onwards: the domain,
            // then the job.
            let mut literals = Vec::new();
            for l in &lines[i..] {
                literals.extend(strings(code(l)));
                if literals.len() >= 2 {
                    break;
                }
            }
            assert!(
                literals.len() >= 2,
                "{}:{}: a `ci::deferred_to` with no job name in it",
                path.display(),
                i + 1
            );
            let job = &literals[1];
            assert!(
                names.iter().any(|n| n == job),
                "{}:{} defers to a job called `{job}` and ci.yml has no job with that name. A \
                 deferral whose job is gone is a test that runs nowhere. The names in the \
                 workflow are:\n  {}",
                path.display(),
                i + 1,
                names.join("\n  ")
            );
            found += 1;
        }
    }
    assert!(
        found > 0,
        "no `ci::deferred_to` was found; this test would have asserted nothing"
    );
    println!("{found} deferral(s), each naming a job that is in the workflow");
}

// ---------------------------------------------------------------------------
// The liveness gates
//
// Everything below used to be a shell script under `.github/scripts/`, run as a
// workflow step against the files `cli/build.rs` had just written. They read the
// same bytes here — through the constants the toolchain embeds them in, which is
// the same emptiness `stencil::AVAILABLE` and `runtime_native::AVAILABLE` are
// computed from — so the question "did this toolchain build for real" is asked
// by the suite rather than beside it.
//
// They hold on every machine. Every tool these bytes need is in the flake's
// dev shell, so an empty library is a broken setup wherever it shows up.
// ---------------------------------------------------------------------------

#[path = "harness/mod.rs"]
mod harness;
use harness::hang;

#[path = "harness/stencil_host.rs"]
#[allow(dead_code)]
mod stencil_host;

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[path = "harness/refused_port.rs"]
#[allow(dead_code)]
mod refused_port;

#[path = "harness/tests.rs"]
mod harness_tests;

/// Every tool the workflow installs is on `PATH`.
///
/// Asserted rather than assumed, and asserted *from inside the suite* so that it
/// is the tests' own claim. A missing tool otherwise presents as a test that
/// returned early or as a link failure inside a suite three steps later, and
/// both read as "green" or as "a compiler bug" rather than as "the runner
/// changed". `cli/tests/native/stencil.rs::cross_tools` is the reason the llvm
/// three are in the list.
#[test]
fn every_tool_the_workflow_assumes_is_on_path() {
    let mut needed = vec![
        "cc",
        "clang",
        "node",
        "bun",
        "ld.lld",
        "llvm-nm",
        "llvm-objdump",
        "llvm-readelf",
    ];
    if cfg!(target_os = "linux") {
        needed.extend(["mold", "readelf"]);
    }
    if cfg!(target_os = "macos") {
        needed.extend(["ld64.lld", "ld64.lld-resident"]);
    }
    let missing: Vec<&str> = needed
        .into_iter()
        .filter(|tool| {
            std::process::Command::new(tool)
                .arg("--version")
                .capped_output()
                .is_ok_and(|out| out.status.success())
                .eq(&false)
        })
        .collect();
    assert!(
        missing.is_empty(),
        "these tools are not on PATH: {}\n\nEvery job that runs this suite installs them (the \
         `test` matrix's apt step and `.github/actions/test-tools`).",
        missing.join(", ")
    );
}

/// **The suite runs the node CI installs.** node 22 and 24 round some floats
/// differently, so a local run on another node can pass what CI fails.
/// `.node-version` names it; CI's `actions/setup-node` and the flake's dev
/// shell both read it.
#[test]
fn node_is_the_version_the_repository_names() {
    let named = std::fs::read_to_string(repo_root().join(".node-version")).unwrap();
    let out = std::process::Command::new("node")
        .arg("--version")
        .capped_output()
        .expect("node is on PATH");
    let version = String::from_utf8_lossy(&out.stdout);
    assert!(
        version.trim() == format!("v{}", named.trim()),
        "node is {}, but `.node-version` names {}",
        version.trim(),
        named.trim()
    );
}

/// **The stencil libraries this toolchain was built with are not empty.**
///
/// The failure this catches is SILENT. `cli/build.rs` degrades rather than
/// breaks: a host whose `cc` cannot compile the generated C gets an empty
/// library, `stencil::available_for` reads the emptiness, and every test in
/// `cli/tests/native/stencil.rs` opens with `if !supported() { return; }`. Such
/// a runner runs the whole suite, reports every test as passed, and proves
/// nothing. `cargo test`'s exit status cannot tell that apart from a real green
/// run; this can, because availability is literally `!blob(t).is_empty()`.
///
/// The *reverse* degrade is asserted too. A Linux host cannot build the
/// `macos-arm64` library — `cli/build.rs` gates that target on an
/// `aarch64-apple-darwin` TARGET — so on Linux that blob must be empty. An
/// assertion that only ever said "present" would not notice a build script that
/// started writing every target unconditionally.
#[test]
fn the_stencil_libraries_are_real() {
    use buri::compiler::backend::stencil::{self, abi::StencilTarget};

    // Both Linux libraries are cross-compilable from any clang, so both are
    // required on every host — that is what makes `linux-arm64` a container port
    // rather than a second backend.
    for target in [StencilTarget::LinuxArm64, StencilTarget::LinuxX86_64] {
        assert!(
            stencil::available_for(target),
            "the `{target:?}` stencil library is empty, so every test guarded on availability \
             returns early and the suite passes vacuously. `cli/build.rs` writes an empty library \
             when its `cc` cannot produce that target's objects: check that `CC` is clang and \
             that this clang can cross-compile."
        );
    }
    let macos = stencil::available_for(StencilTarget::MacosArm64);
    if cfg!(target_os = "macos") {
        assert!(
            macos,
            "the `macos-arm64` stencil library is empty on a macOS host, which is the host that \
             builds it. Nothing native can run here."
        );
    } else {
        assert!(
            !macos,
            "the `macos-arm64` stencil library is NOT empty on a host that is not macOS. \
             `cli/build.rs` gates that target on an `aarch64-apple-darwin` TARGET, so either the \
             gate moved or these are not the bytes they claim to be."
        );
    }
    // Through a binding, because `AVAILABLE` is a `const` and an `assert!` on
    // one is a lint about a check the compiler could have made — which this is
    // not: the constant is computed from bytes `cli/build.rs` wrote, so its
    // value is a fact about the build and not about the source.
    let runnable: bool = stencil::AVAILABLE;
    assert!(
        runnable,
        "this host's own stencil library is empty (or, on x86-64, `asm.rs` has no entry point for \
         it), so nothing in the native suite can build a runnable program."
    );
}

/// The symbols in the runtime archive, as `nm` reports them.
///
/// The archive is bytes in this binary rather than a file, so it is written back
/// out for `nm` to read. `nm` and not a substring search over the archive: a
/// search would match a path or a piece of prose that happens to carry a crate's
/// name, and the assertion below turns on a crate being *absent*, which is
/// exactly where a false positive would be a red run about nothing.
///
/// **The member-name headers are dropped, and that is not tidying.** `nm` prints
/// `<member>.o:` before each member's symbols, and since the runtime went to
/// thin LTO every crate is a member of its own — so `quinn` appears in the
/// output of an archive that carries no quinn *symbol*, and every crate the
/// assertions below want present is present by filename whether its code
/// survived or not. Both halves of the test would then be reading a directory
/// listing. A symbol line never ends in a colon; a header always does.
fn archive_symbols() -> String {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ci-archive");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(buri::compiler::backend::runtime_native::ARCHIVE_NAME);
    std::fs::write(&path, buri::compiler::backend::runtime_native::ARCHIVE).unwrap();
    for tool in ["nm", "llvm-nm"] {
        let Ok(out) = std::process::Command::new(tool).arg(&path).capped_output() else {
            continue;
        };
        let text = String::from_utf8_lossy(&out.stdout);
        let symbols = text
            .lines()
            .filter(|line| !line.trim_end().ends_with(':'))
            .collect::<Vec<_>>()
            .join("\n");
        if !symbols.trim().is_empty() {
            return symbols;
        }
    }
    panic!(
        "neither `nm` nor `llvm-nm` produced a symbol table for {}, so the assertions about what \
         the runtime archive carries would pass having read nothing.",
        path.display()
    );
}

/// **The runtime archive is real, is the right size, and carries what it says.**
///
/// The other blob `cli/build.rs` writes, and it degrades the same way the
/// stencil libraries do — an empty archive on a host with no runtime, and, since
/// the `net` feature, on a dependency tree that cannot be resolved. An empty one
/// makes every native test return early and the suite pass vacuously.
///
/// Five claims beyond emptiness, each of which has been wrong once:
///
/// * **The libc.** On Linux the archive is built for `<arch>-unknown-linux-musl`
///   so that every artifact `buri build` links is a static-PIE musl executable
///   that runs on any Linux. When the musl `rust-std` is missing `cli/build.rs`
///   falls back to the host's gnu triple, and the resulting compiler produces
///   artifacts that run on the build machine and on nothing older — a break
///   that fails for users and for nobody in CI.
/// * **The size.** Every `buri` binary carries these bytes, and the `net-h3`
///   archive is held to the same number for the reason the budget states.
/// * **The networking crates.** `net` is what links the reactor and the TLS
///   client; an archive that carries neither has an `https://` that fails at run
///   time and a suite that never noticed. `aws_lc` is the tripwire and is
///   forbidden on every leg and every feature set: it was never a dependency, so
///   a second cryptography implementation appearing in every binary means
///   `quinn`'s own defaults — `rustls-aws-lc-rs` and `platform-verifier` —
///   turned themselves back on past the `rustls-ring` `manifest.toml` asks for.
/// * **`quinn`, whose side of the line the FEATURE and the PLATFORM decide
///   together**, and which is the one claim here that has been re-measured
///   rather than merely restated. It is what `net-h3` brings in, so with the
///   feature off it must be absent on every host — the crate is not in the tree
///   at all. With the feature on, what happens next is the linker's:
///
///   * On **macOS**, LTO drops it whole — thin still does, which was measured
///     when the profile changed. Nothing but `net.rs`'s `size_of` names it, so
///     the h3 archive carries no `quinn` symbol: with cargo and rustc 1.91.1
///     it is 10 030 832 bytes against the `net` one's 10 026 288, a QUIC
///     implementation for 4 544 bytes. What thin LTO did change is that every
///     crate is now an archive *member* of its own, which is why
///     [`archive_symbols`] drops the member-name headers before anything here
///     reads them.
///   * On **Linux**, it does not. The ELF archive keeps quinn's symbol names,
///     which is what turned the first h3 CI leg red against an assertion ported
///     from a shell script that had only ever been true on Darwin.
///
///   Both directions are asserted on both platforms, because either of them
///   changing is a fact worth a red X: the day the Linux archive stops carrying
///   quinn is the day LTO started dropping it there too, and the day macOS
///   starts carrying it is the day something first CALLED into it — which is
///   the slice the size budget below is waiting for.
/// * **The entropy door.** With `crypto` the archive exports
///   `buri_rt_host_entropy_bytes`; without it, the compile-time refusal fires
///   instead. A toolchain in the third state — a feature file saying `crypto`
///   and no symbol — refuses nothing and fails at the system linker.
#[test]
fn the_runtime_archive_is_real() {
    use buri::build::musl::Libc;
    use buri::compiler::backend::runtime_native as rt;

    assert!(
        !rt::ARCHIVE.is_empty(),
        "libburi_rt.a is empty, so this toolchain has no native runtime: every native test \
         returns early and the suite passes vacuously. `cli/build.rs` writes an empty archive on \
         an unsupported host and on a dependency tree it cannot resolve, and the build log carries \
         a `cargo:warning` saying which."
    );

    // Measured, not guessed, and re-measured in the commit that moves either.
    //
    // **`net-h3` is held to the SAME number, and that is a measured claim rather
    // than an omission.** A separate, larger h3 budget would be a number with
    // nothing behind it, and it would hide exactly the growth this one catches:
    // on macOS the h3 archive is 10 030 832 bytes against the `net` one's
    // 10 026 288 — a QUIC implementation for 4 544 bytes, because nothing but
    // `net.rs`'s `size_of` names it. That pair was taken with cargo and rustc
    // 1.91.1, which is why both sit below the totals in the next paragraph: a
    // 1.93 archive carries a much larger `compiler_builtins`. On Linux, where
    // quinn's symbols do survive, the h3 archive is still inside the number
    // below. The slice that first CALLS into quinn is the one that comes back
    // here and moves it.
    //
    // **Both numbers moved for the painter, and the macOS one is the measured
    // total.** `cli/runtime/paint.rs` links `taffy`, `cosmic-text` and
    // `tiny-skia` and bundles three Roboto faces, and on
    // aarch64-apple-darwin the archive went from 9 147 720 bytes to
    // 12 221 408 — **+3 073 688**, of which 135 740 is the fonts and the rest
    // is code, three quarters of it `cosmic-text`'s shaping stack and Unicode
    // tables. 12.5 MiB is the re-statement, and the archive stands at
    // 12 286 768 — `core/tasks`'s six scope entries, the shadow blur, and the
    // reactive graph's deferred bodies and its exit walk — which leaves 6.3 %
    // of the margin. This slice cost 14 680 bytes of that, measured against
    // 12 272 088 before it: a few hundred lines of `Vec` walking, three
    // integer blur passes, and no new dependency.
    //
    // **Then thin LTO moved both numbers again, and the macOS one is
    // measured.** `cli/runtime/manifest.toml`'s `[profile.release]` was
    // `lto = "fat"` until the painter made that one serial process most of a
    // toolchain install; the profile block there argues the change and carries
    // the timings. Thin optimizes across the same whole program — every claim
    // below about what the archive does and does not carry was re-checked and
    // still holds — but it internalizes and merges less, so the archive grows:
    // on aarch64-apple-darwin, the same tree and the same rustc, 12 285 120
    // bytes became **14 509 536**, +2 224 416. 15 MiB is the re-statement and
    // leaves 7.7 % of the margin.
    //
    // **The Linux number is a measured delta on an earlier measured base, and
    // that is weaker than the line above.** No macOS host can link `ring`'s C
    // for musl, so the whole archive cannot be built here. What can be, and
    // was, is the painter's own cost on `aarch64-unknown-linux-musl` with the
    // networking off: 9 562 484 bytes without `paint` against 13 944 290 with
    // it, so **+4 381 806** — 1.43x the Darwin delta, which is ELF's price for
    // the same code. On the 13 688 588 the last Linux measurement left
    // (in the container, plus F7's WebSockets) that is
    // about 18.1 MB, and 19 MiB was the re-statement. The next slice to touch
    // this owes the container a real total.
    // **The filesystem's four new operations, the environment's three and a
    // child process cost 289 032 bytes**, measured on aarch64-apple-darwin at
    // the same flags: 12 286 712 before and 12 575 744 after, with the archive
    // this toolchain ships standing at 12 575 816. Almost none of it is the
    // Buri-facing code — it is `std::process::Command` and
    // `std::fs::canonicalize` arriving with their `OsString` and formatting
    // machinery, which nothing in the runtime reached before. That leaves 4.1 %
    // of the macOS margin. The Linux number is unmeasured for the same reason
    // as above and is scaled from the Darwin delta at ELF's 1.43x, which is
    // about 414 KB against 19 MiB.
    //
    // **Thin LTO moved the Linux number the same derived way, and the ratio
    // under it IS measured.** The same `net`-off cross-build to
    // `aarch64-unknown-linux-musl`, under both settings: 13 996 800 bytes fat
    // against 15 692 388 thin, so **1.12x** — smaller than Darwin's 1.18x for
    // the same change. On the 18.1 MB above that is about 20.3 MB. 22 MiB is
    // the re-statement and the margin is wider than this file usually allows,
    // deliberately: the base is an estimate rather than a measurement, and the
    // largest total consistent with the 19 MiB budget having been green is
    // 19.9 MB, which the same ratio takes to 22.3 MB. A container measurement
    // replaces the whole paragraph with one number.
    //
    // **And CI measured it.** With the filesystem, process and clock rows in
    // and thin LTO on, the Linux legs built 23 143 926 bytes on arm64 and
    // 23 218 810 bytes on x86_64 with `net-h3` (run 34160576351), 75 KB over
    // the estimate. 24 MiB is the re-statement, from a measurement this time,
    // and leaves 7.7 % of the margin — the same headroom the macOS line keeps.
    // **The native renderer (#53) is the biggest single addition since the
    // painter.** `platform/effect/testing`'s `render`/`Rendered.*` gained a native
    // implementation — the element document (`cli/runtime/document.rs`), the
    // reconciler and event dispatch (`render.rs`), and the closure trampolines
    // in `ui.rs` — so a program that only paints now also carries a second
    // renderer's worth of runtime. On aarch64-apple-darwin the archive this
    // toolchain ships went from 12 575 816 to **15 772 784**, +3 196 968. 17 MiB
    // is the re-statement and leaves 11.5 % of the margin, a little wider than
    // this file's usual 7.7 % because the painter-fidelity work beside it is
    // still adding to the same runtime. The Linux number is unmeasured here for
    // the reason the paragraphs above give (no macOS host links musl `ring`) and
    // is scaled from the Darwin delta at ELF's 1.43x — about +4.57 MB on the
    // ~23.2 MB the last container measured, so ~27.8 MB. 29 MiB is the derived
    // re-statement; a container measurement replaces it with one number.
    //
    // **Post-quantum TLS (#225) moved the provider from `ring` to `graviola`**,
    // and `ring` stayed for `core/crypto`, so the archive carries both. On
    // aarch64-apple-darwin it went from 17 467 736 to **18 945 968**,
    // +1 478 232, over the 17 MiB line. 19.5 MiB is the re-statement and leaves
    // 7.3 % of the margin. Linux was measured this time, by cross-building the
    // runtime package from macOS with musl's headers: x86_64 went from
    // 25 172 732 to 27 100 292 and aarch64 from 25 282 874 to 26 868 252.
    //
    // **And `ring` came back as TLS's provider on CPUs `graviola` cannot run
    // on.** Measured the same way: +232 bytes on aarch64-apple-darwin, +411 862
    // on x86_64 musl (27 508 858) and +415 268 on aarch64 musl (27 281 056).
    // Linux stays under 29 MiB, which therefore does not move. A hello world
    // does not grow: it reaches neither provider.
    let budget = if cfg!(target_os = "macos") {
        20_447_232
    } else {
        30_408_704
    };
    assert!(
        rt::ARCHIVE.len() <= budget,
        "libburi_rt.a is {} bytes, over the {budget}-byte budget for this platform. Every buri \
         binary carries these bytes. Find out what grew — the usual answer is a dependency whose \
         code now reaches the archive, or a native library a crate compiled in — then fix it, or \
         re-measure and re-state the budget here.",
        rt::ARCHIVE.len()
    );

    if cfg!(target_os = "linux") {
        assert!(
            matches!(rt::libc(), Libc::MuslBaked | Libc::MuslSystem),
            "libburi_rt.a was built against {:?}, not musl. Executables this toolchain links will \
             depend on this machine's glibc and will not run on a Linux with an older one — which \
             fails for users and for nobody in CI. `cli/build.rs` falls back to the host triple \
             when the musl standard library is missing: the job that built this needs \
             `rustup target add $(uname -m)-unknown-linux-musl` before its first cargo build.",
            rt::libc()
        );
    } else {
        assert_eq!(
            rt::libc(),
            Libc::Absent,
            "libburi_rt.a names a Linux libc on a host where there is no Linux libc to name, so \
             the sidecar belongs to a different build than the archive beside it."
        );
    }

    assert!(
        !rt::h3() || rt::net(),
        "the archive declares `net-h3` without `net`, and the manifest makes net-h3 imply net. \
         Either `cli/build.rs` wrote a state cargo cannot produce, or the feature file belongs to \
         a different archive."
    );

    let symbols = archive_symbols().to_lowercase();
    let carries = |crate_name: &str| symbols.contains(crate_name);
    if rt::net() {
        for wanted in [
            "tokio",
            "rustls",
            "graviola",
            "ring_core",
            "hyper",
            "tungstenite",
        ] {
            assert!(
                carries(wanted),
                "libburi_rt.a carries no symbol from `{wanted}`, and it was built with the \
                 runtime's `net` feature, which is what links the reactor, the TLS client, HTTP/2 \
                 and WebSockets. An archive in this state has an `https://` or a suspending host \
                 call that fails at run time and a suite that never noticed."
            );
        }
    } else {
        for unwanted in ["tokio", "hyper", "rustls", "tungstenite", "graviola"] {
            assert!(
                !carries(unwanted),
                "libburi_rt.a was built without `net` and carries symbols from `{unwanted}`."
            );
        }
    }

    // `quinn`, in whichever of the four states this archive is in. The doc
    // comment argues each; the table is here so that a reader of the failure
    // sees all four at once rather than the one that fired.
    let quinn_expected = rt::h3() && cfg!(target_os = "linux");
    assert_eq!(
        carries("quinn"),
        quinn_expected,
        "libburi_rt.a {} symbols from `quinn`, and on {} with `net-h3` {} it should {}.\n\
         \n\
         The four states, all measured:\n  \
           net-h3 off, any host  — absent: the crate is not in the tree at all.\n  \
           net-h3 on,  macOS     — absent: nothing but `net.rs`'s `size_of` names it, so LTO \
         drops it whole and the archive grows 4 544 bytes.\n  \
           net-h3 on,  Linux     — present: the ELF archive keeps its symbol names.\n\
         \n\
         An unexpected PRESENT with the feature off means a crate was added to \
         cli/runtime/manifest.toml without an argument for it. An unexpected present on macOS \
         means something first CALLED into quinn, which is the slice that also re-measures the \
         size budget above. An unexpected ABSENT on Linux means LTO started dropping it \
         there too, which is good news and a stale assertion: re-measure and move this line.",
        if carries("quinn") {
            "carries"
        } else {
            "carries no"
        },
        std::env::consts::OS,
        if rt::h3() { "on" } else { "off" },
        if quinn_expected {
            "carry them"
        } else {
            "carry none"
        },
    );

    // `aws_lc` is on the absent list on EVERY leg and every feature set, and it
    // was never a dependency: a second cryptography implementation appearing is
    // a feature that turned itself on somewhere and doubled the crypto in every
    // binary this compiler produces. `quinn` is precisely the crate that would
    // do it, which is why this is asserted hardest on the leg that has it.
    assert!(
        !carries("aws_lc"),
        "libburi_rt.a carries symbols from `aws_lc`, and nothing in the runtime is supposed to \
         reach it — it has never been a dependency. `quinn`'s own defaults are \
         `rustls-aws-lc-rs` and `platform-verifier`, and `cli/runtime/manifest.toml` turns both \
         off and asks for `rustls-ring`; this is what says so when those defaults next change. A \
         binary with two cryptography implementations in it is the thing being refused."
    );

    let entropy = carries("buri_rt_host_entropy_bytes");
    assert_eq!(
        entropy,
        rt::crypto(),
        "the archive's `crypto` feature says {} and its `buri_rt_host_entropy_bytes` door says \
         {entropy}. With the feature and no door, every program that calls `crypto.randomBytes` \
         fails at the system linker while the compile-time refusal that exists for exactly this \
         case stays quiet; with the door and no feature, the toolchain refuses `Entropy` while \
         carrying the body it refused.",
        rt::crypto()
    );
}

/// **The published `buri` crate carries the native runtime's sources.**
///
/// `cli/build.rs` compiles `cli/runtime/` into `libburi_rt.a` at toolchain-build
/// time, so a registry tarball without those files is a `cargo install buri`
/// that fails in the build script with nothing to compile. That is exactly what
/// happened once: the runtime became a cargo package, and `cargo package` skips
/// any subdirectory of a package that holds a `Cargo.toml` — unconditionally,
/// ahead of `include`/`exclude` — so the whole directory silently stopped
/// shipping. Nothing said so, because a checkout still builds.
///
/// The fix is that the runtime's manifest is `manifest.toml` and its lockfile is
/// `manifest.lock`, neither named the way cargo would name it. This is the
/// assertion that the fix holds.
///
/// `--list` rather than a real `cargo package`: the tarball is not wanted, only
/// its file list, and building it would compile the whole toolchain a second
/// time. `--allow-dirty` because this runs on a tree with uncommitted work in it
/// as often as not, and the claim is about the manifest's rules rather than
/// about the index.
#[test]
fn the_published_crate_ships_the_runtime() {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| String::from("cargo"));
    let out = std::process::Command::new(cargo)
        .args(["package", "-p", "buri", "--list", "--allow-dirty"])
        .current_dir(repo_root())
        .capped_output()
        .expect("cargo could not be run");
    assert!(
        out.status.success(),
        "`cargo package -p buri --list` failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let listed = String::from_utf8_lossy(&out.stdout);
    let files: Vec<&str> = listed.lines().map(str::trim).collect();

    // Named one by one rather than counted, because `cli/runtime/switch.rs`
    // reaches each `.s` file through `include_str!` at compile time: one missing
    // from the tarball is not a smaller archive, it is a `cargo install buri`
    // that fails in the build script with "couldn't read".
    for name in [
        "lib.rs",
        "archive.rs",
        "manifest.toml",
        "core.toml",
        "painter.rs",
        "paint.toml",
        "sealer.rs",
        "crypto.toml",
        "manifest.lock",
        "switch_macos_arm64.s",
        "switch_linux_arm64.s",
        "switch_linux_x86_64.s",
        // And the three faces `paint.rs` reaches through `include_bytes!`, for
        // the same reason and with the same failure: a snapshot suite has no
        // fonts, so a toolchain installed from a tarball would fail here rather
        // than paint badly.
        "fonts/Roboto-Regular.ttf",
        "fonts/Roboto-Bold.ttf",
        "fonts/Roboto-Italic.ttf",
    ] {
        let wanted = format!("runtime/{name}");
        assert!(
            files.contains(&wanted.as_str()),
            "{wanted} is not in the published buri crate. A `cargo install` from a registry \
             tarball would fail in cli/build.rs with no runtime to compile. The usual cause is a \
             `Cargo.toml` that has appeared under `cli/` — cargo package skips the directory that \
             holds one."
        );
    }

    // A floor rather than an equality, so that adding a runtime source is not a
    // CI failure, and not merely `> 0`, so that shipping one file out of
    // nineteen is not a pass. Raising it with each new source keeps it tight.
    let sources = files
        .iter()
        .filter(|f| f.starts_with("runtime/") && f.ends_with(".rs"))
        .count();
    assert!(
        sources >= 19,
        "the published buri crate carries {sources} runtime sources; cli/runtime holds more than \
         that, so cargo package is dropping some of them."
    );
    println!("the published buri crate carries {sources} runtime sources and both manifests");
}

// ---------------------------------------------------------------------------
// The linked Linux image
// ---------------------------------------------------------------------------

/// A little-endian ELF64 image, read for the four properties CI is about.
///
/// A reader rather than `readelf` and a pile of greps, which is what this used
/// to be: the properties below are a fixed offset into a header each, the file
/// is already bytes in hand, and a parse that is thirty lines of arithmetic
/// cannot mis-split a column the way an `awk '{print $(NF-1)}'` can.
struct Image {
    bytes: Vec<u8>,
}

impl Image {
    fn read(path: &Path) -> Self {
        let bytes = std::fs::read(path)
            .unwrap_or_else(|e| panic!("{} cannot be read: {e}", path.display()));
        assert!(
            bytes.len() > 64 && bytes[..4] == *b"\x7fELF" && bytes[4] == 2 && bytes[5] == 1,
            "{} is not a little-endian ELF64 image",
            path.display()
        );
        Self { bytes }
    }

    fn u16(&self, at: usize) -> u64 {
        u64::from(u16::from_le_bytes([self.bytes[at], self.bytes[at + 1]]))
    }

    fn u32(&self, at: usize) -> u64 {
        u64::from(u32::from_le_bytes(
            self.bytes[at..at + 4].try_into().unwrap(),
        ))
    }

    fn u64(&self, at: usize) -> u64 {
        u64::from_le_bytes(self.bytes[at..at + 8].try_into().unwrap())
    }

    /// `(p_type, p_flags)` for every program header.
    fn segments(&self) -> Vec<(u64, u64)> {
        let off = self.u64(32) as usize;
        let size = self.u16(54) as usize;
        (0..self.u16(56) as usize)
            .map(|i| {
                let at = off + i * size;
                (self.u32(at), self.u32(at + 4))
            })
            .collect()
    }

    /// `(name, sh_type, sh_offset, sh_size, sh_link, sh_entsize)` per section.
    fn sections(&self) -> Vec<(String, u64, u64, u64, u64, u64)> {
        let off = self.u64(40) as usize;
        let size = self.u16(58) as usize;
        let count = self.u16(60) as usize;
        let names = off + self.u16(62) as usize * size;
        let names_at = self.u64(names + 24) as usize;
        (0..count)
            .map(|i| {
                let at = off + i * size;
                let name = self.string(names_at + self.u32(at) as usize);
                (
                    name,
                    self.u32(at + 4),
                    self.u64(at + 24),
                    self.u64(at + 32),
                    self.u32(at + 40),
                    self.u64(at + 56),
                )
            })
            .collect()
    }

    fn string(&self, at: usize) -> String {
        let end = self.bytes[at..].iter().position(|b| *b == 0).unwrap_or(0);
        String::from_utf8_lossy(&self.bytes[at..at + end]).to_string()
    }

    /// Whether a symbol of this name is *defined* in the image.
    ///
    /// `st_shndx` of `SHN_UNDEF` is what a collected block looks like from here,
    /// so an undefined symbol of the right name is a failure and not a find.
    fn defines(&self, symbol: &str) -> bool {
        for (_, kind, offset, size, link, entsize) in self.sections() {
            // SHT_SYMTAB, and its `sh_link` names the string table beside it.
            if kind != 2 || entsize == 0 {
                continue;
            }
            let strings = self.sections()[link as usize].2 as usize;
            for i in 0..(size / entsize) as usize {
                let at = offset as usize + i * entsize as usize;
                if self.string(strings + self.u32(at) as usize) == symbol {
                    return self.u16(at + 6) != 0;
                }
            }
        }
        false
    }

    /// Every `DT_NEEDED` entry, by name — the shared objects a loader would have
    /// to find. A hermetic artifact names none.
    fn needed(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (name, _, offset, size, link, entsize) in self.sections() {
            if name != ".dynamic" || entsize == 0 {
                continue;
            }
            let strings = self.sections()[link as usize].2 as usize;
            for i in 0..(size / entsize) as usize {
                let at = offset as usize + i * entsize as usize;
                if self.u64(at) == 1 {
                    out.push(self.string(strings + self.u64(at + 8) as usize));
                }
            }
        }
        out
    }
}

/// **A Linux artifact is a static PIE with a non-executable stack, linked by
/// both linkers, and it runs.**
///
/// Nothing in the build can observe any of this. A glibc-linked binary builds,
/// links, passes the suite, and fails only on somebody else's machine; an
/// executable stack is the ABSENCE of a section, which is invisible in the
/// source; and `--gc-sections` collecting the Buri stack would leave a program
/// that runs until it recurses. So the properties are asserted on the IMAGE.
///
/// **Both linkers.** `build/link.rs::choose` prefers mold on Linux and falls
/// back to lld, and until this repository had Linux runners every ELF byte it
/// emitted had been accepted by exactly one linker. `--gc-sections` and the
/// stack marking are the linker's behaviour and not the emitter's, so each
/// linker's own output is read.
///
/// **And `--check-reproducible`**, driven through the CLI: two builds from two
/// freshly opened sessions with the cache off, into two directories, compared
/// byte for byte. A repository written here rather than one of the checked-in
/// ones, because both native binaries in `cli/tests/example` are refused by the
/// dev build — `//cmd/server` needs `host.HostFileSystem.readFile` and `//tools/report`
/// needs `host.HostEnvironment.arguments`. A small program that only prints is what this
/// needs; a small artifact's bytes are no less reproducible.
#[cfg_attr(not(target_os = "linux"), ignore = "not run here: needs a Linux host")]
#[test]
fn a_linked_linux_artifact_is_a_static_pie_that_runs() {
    use std::process::Command;

    if !buri::compiler::backend::stencil::AVAILABLE {
        panic!(
            "this toolchain has no stencils — `the_stencil_libraries_are_real` says which blob \
             is empty."
        );
    }

    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    };
    let selector = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    };
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("ci-static-pie-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);

    // One repository per invocation: `buri build` writes into the tree it is
    // given, and an artifact found in a directory two builds wrote to is not
    // unambiguously the one this step produced.
    let repo = |name: &str| {
        let dir = root.join(name).join("repo");
        std::fs::create_dir_all(dir.join("cmd/app")).unwrap();
        std::fs::write(dir.join("REPO.buri"), "# a repository with no tags\n").unwrap();
        std::fs::write(
            dir.join("cmd/app/BUILD.buri"),
            format!("binary {{\n    outputs: [\n        {{ platform: \"native\", variant: \"linux-{selector}\" }},\n    ]\n}}\n"),
        )
        .unwrap();
        std::fs::write(
            dir.join("cmd/app/main.buri"),
            "from \"native\" import { NativeHost };\n\
             from \"core/io\" import * as io;\n\
             export fn main(host: NativeHost): Result<(), Str> {\n\
             \x20 match (io.println(host.stdout, \"reproducible\")) {\n\
             \x20   .Ok(_) => .Ok(()),\n\
             \x20   .Err(_) => .Err(\"could not write to standard output\"),\n\
             \x20 }\n\
             }\n",
        )
        .unwrap();
        dir
    };

    let buri = env!("CARGO_BIN_EXE_buri");
    let output = format!("--output=native/linux-{arch}");

    let mut linked = 0;
    for linker in ["mold", "lld"] {
        let driver = if linker == "lld" { "ld.lld" } else { linker };
        assert!(
            Command::new(driver)
                .arg("--version")
                .capped_output()
                .is_ok_and(|o| o.status.success()),
            "`{driver}` is not on PATH"
        );
        linked += 1;
        let dir = repo(linker);
        let out = Command::new(buri)
            .args(["build", "//cmd/app", &output])
            .env("BURI_LINKER", linker)
            .current_dir(&dir)
            .capped_output()
            .unwrap();
        assert!(
            out.status.success(),
            "`buri build` with BURI_LINKER={linker} failed:\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );

        let artifact = executable_under(&dir).unwrap_or_else(|| {
            panic!(
                "BURI_LINKER={linker} left no linked artifact under {}",
                dir.display()
            )
        });
        let image = Image::read(&artifact);

        // ELF type DYN, not EXEC: the artifact is position independent, which is
        // what `-static-pie` asks for and what `-static` alone would not give.
        assert_eq!(
            image.u16(16),
            3,
            "{linker}: the image is not a PIE, so the `-static-pie` link lost half of itself"
        );

        let segments = image.segments();
        // No PT_INTERP. A static PIE self-relocates through musl's `rcrt1.o`
        // before `main`; an INTERP header means the kernel hands the file to a
        // dynamic loader instead, and that loader is exactly what is not
        // guaranteed to exist on the machine the artifact was copied to.
        assert!(
            !segments.iter().any(|(kind, _)| *kind == 3),
            "{linker}: the image has a PT_INTERP header, so it is dynamically loaded"
        );
        assert!(
            image.needed().is_empty(),
            "{linker}: the image still needs shared libraries: {:?}",
            image.needed()
        );

        // One PT_GNU_STACK header, and its flags must not carry PF_X. A missing
        // header is also a failure: the kernel then falls back to the ABI
        // default, which for an executable with no PT_GNU_STACK is an executable
        // stack. `stencil/elf.rs` writes an empty `.note.GNU-stack` into every
        // unit object, and it is the absence of that section that produces this.
        let stack = segments.iter().find(|(kind, _)| *kind == 0x6474_e551);
        let (_, flags) = stack.unwrap_or_else(|| {
            panic!(
                "{linker}: the image has no PT_GNU_STACK header, which is exactly the state an \
                 absent `.note.GNU-stack` produces"
            )
        });
        assert_eq!(
            flags & 1,
            0,
            "{linker}: the stack is EXECUTABLE — `.note.GNU-stack` did not reach the linker"
        );

        // The Buri stack survived `--gc-sections`. The symbol's own `st_size` is
        // zero and that is correct rather than suspicious — `elf.rs` emits the
        // stack as the start of a zero-fill section rather than as a sized
        // object — so the reservation is asserted on the SECTION and only the
        // definedness on the symbol.
        assert!(
            image.defines("buri$stencil$stack"),
            "{linker}: `buri$stencil$stack` is not defined in the linked image — --gc-sections \
             collected the block the stack guard depends on, or the shim stopped naming it"
        );
        let bss = image
            .sections()
            .into_iter()
            .find(|(name, ..)| name == ".bss")
            .unwrap_or_else(|| panic!("{linker}: the image has no .bss at all"));
        assert_eq!(
            bss.1, 8,
            "{linker}: .bss is not NOBITS, so the reservation is bytes on disk"
        );
        assert!(
            bss.3 >= 64 * 1024 * 1024,
            "{linker}: .bss is {} bytes, under the 64 MiB the Buri stack reserves — \
             --gc-sections took the block",
            bss.3
        );

        // And it still runs, linked by this linker, on this machine.
        let ran = Command::new(&artifact).capped_output().unwrap();
        assert_eq!(
            String::from_utf8_lossy(&ran.stdout),
            "reproducible\n",
            "{linker}: the artifact printed the wrong answer"
        );
    }
    assert!(
        linked > 0,
        "neither mold nor ld.lld is installed, so no image was read"
    );

    let dir = repo("reproducible");
    let out = Command::new(buri)
        .args(["build", "//cmd/app", &output, "--check-reproducible"])
        .current_dir(&dir)
        .capped_output()
        .unwrap();
    assert!(
        out.status.success(),
        "`buri build --check-reproducible` failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// The one linked executable under a directory.
///
/// Found by reading rather than by knowing the layout: object files are ELF too,
/// and `e_type` is what separates a relocatable from an image.
fn executable_under(dir: &Path) -> Option<PathBuf> {
    let mut found = None;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(at) = stack.pop() {
        for entry in std::fs::read_dir(&at).ok()?.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            if bytes.len() < 20 || bytes[..4] != *b"\x7fELF" {
                continue;
            }
            // ET_EXEC or ET_DYN; ET_REL (1) is a unit object.
            let kind = u16::from_le_bytes([bytes[16], bytes[17]]);
            if kind == 2 || kind == 3 {
                found = Some(path);
            }
        }
    }
    found
}

/// **A toolchain build reuses the runtime another build compiled, unless
/// something the runtime is compiled from changed.**
///
/// `cli/build.rs` compiles the runtime archive with a cargo of its own, and
/// that build is the critical path of a cold toolchain build. A second checkout,
/// a second profile or a second shell should reuse the archive, so a terminal,
/// a shell or an agent session that differs only in its own variables must not
/// pay for it again. A changed C flag must.
///
/// The script is run the way cargo runs it, from a package of its own, with
/// `BURI_RUNTIME_CARGO` naming a stand-in that records each compile. Each build
/// gets a fresh target directory and the same home, which is how two checkouts
/// on one machine meet.
#[test]
fn a_toolchain_build_reuses_the_runtime_unless_its_inputs_changed() {
    use std::os::unix::fs::PermissionsExt;
    let root = repo_root();
    let fixture = Path::new(env!("CARGO_TARGET_TMPDIR")).join("toolchain-build-reuse");
    let _ = std::fs::remove_dir_all(&fixture);
    let pkg = fixture.join("pkg");
    std::fs::create_dir_all(pkg.join("src")).unwrap();
    std::fs::write(pkg.join("src/lib.rs"), "").unwrap();
    std::fs::copy(root.join("cli/build.rs"), pkg.join("build.rs")).unwrap();
    // The script reads the archive index's and std's modules from where the
    // toolchain keeps them.
    std::fs::create_dir_all(pkg.join("src/build")).unwrap();
    for module in ["members.rs", "std_source.rs"] {
        std::fs::copy(
            root.join("cli/src/build").join(module),
            pkg.join("src/build").join(module),
        )
        .unwrap();
    }
    std::os::unix::fs::symlink(root.join("cli/runtime"), pkg.join("runtime")).unwrap();
    std::fs::write(
        pkg.join("Cargo.toml"),
        format!(
            "[package]\nname = \"toolchain-build\"\nversion = \"0.0.0\"\nedition = \"2021\"\n\n\
             [build-dependencies]\nburi-hash = {{ path = {:?} }}\n\n[workspace]\n",
            root.join("crates/hash")
        ),
    )
    .unwrap();

    // The stand-in answers what the script asks of a cargo: its version, a
    // fetch, and a compile, which it records and answers with an archive where
    // cargo would leave one.
    let log = fixture.join("compiles.log");
    let stand_in = fixture.join("cargo");
    std::fs::write(
        &stand_in,
        format!(
            "#!/bin/sh\n\
             case \"$1\" in\n\
             -V) echo 'cargo 0.0.0 (stand-in)' ;;\n\
             rustc)\n\
             \x20 echo compiled >> '{}'\n\
             \x20 while [ $# -gt 0 ]; do\n\
             \x20   case \"$1\" in --target) target=$2 ;; --target-dir) dir=$2 ;; esac\n\
             \x20   shift\n\
             \x20 done\n\
             \x20 mkdir -p \"$dir/$target/release/deps\"\n\
             \x20 printf runtime > \"$dir/$target/release/deps/libburi_rt.a\" ;;\n\
             esac\n",
            log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&stand_in, std::fs::Permissions::from_mode(0o755)).unwrap();

    // A home of the test's own, so that no archive an earlier build on this
    // machine kept is reused. Cargo and rustup keep the real ones, so that the
    // toolchain running this test is the one that builds.
    let real_home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let cargo_home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| real_home.join(".cargo"));
    let rustup_home = std::env::var_os("RUSTUP_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| real_home.join(".rustup"));
    let home = fixture.join("home");
    std::fs::create_dir_all(&home).unwrap();

    let cargo = std::env::var("CARGO").unwrap_or_else(|_| String::from("cargo"));
    let mut builds = 0;
    // Builds the package in a fresh target directory and answers how many
    // runtime compiles there have been so far.
    let mut build = |args: &[&str], env: &[(&str, &str)]| -> usize {
        builds += 1;
        let out = std::process::Command::new(&cargo)
            .arg("build")
            .arg("--offline")
            .args(args)
            .current_dir(&pkg)
            .env("CARGO_TARGET_DIR", fixture.join(format!("target-{builds}")))
            .env("HOME", &home)
            .env("CARGO_HOME", &cargo_home)
            .env("RUSTUP_HOME", &rustup_home)
            .env("BURI_RUNTIME_CARGO", &stand_in)
            .env("BURI_RUNTIME_NET", "0")
            .env("BURI_RUNTIME_CRYPTO", "0")
            // A compiler wrapper the caller runs under, such as `sccache`,
            // is no part of what this asks. Its server is shared by every
            // build on the machine, and a landing's release build waited on
            // it for five minutes without a processor second.
            .env_remove("RUSTC_WRAPPER")
            .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
            .envs(env.iter().copied())
            .capped_output()
            .expect("cargo could not be run");
        assert!(
            out.status.success(),
            "the toolchain build failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .count()
    };

    assert_eq!(build(&[], &[]), 1, "the first build compiled no runtime");
    assert_eq!(
        build(
            &[],
            &[
                ("PWD", "/elsewhere"),
                ("SHLVL", "7"),
                ("TERM_PROGRAM", "another-terminal"),
                ("WINDOWID", "42"),
                ("AGENT_SESSION_ID", "another-session"),
                // A loader's variable, which cargo also sets for every build
                // script it runs, to a path under the target directory and
                // the profile.
                ("LD_LIBRARY_PATH", "/elsewhere"),
            ],
        ),
        1,
        "a build that differs only in variables the runtime is not compiled from compiled the \
         runtime again"
    );
    assert_eq!(
        build(&["--release"], &[]),
        1,
        "a release build of the toolchain compiled the runtime again, though the runtime is \
         compiled with one profile whichever profile the toolchain is built with"
    );
    assert_eq!(
        build(&[], &[("CFLAGS", "-DBURI_TEST_FLAG")]),
        2,
        "a build with different C flags reused a runtime compiled without them"
    );
}
