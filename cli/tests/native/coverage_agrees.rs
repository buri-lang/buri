//! Coverage never changes what a program does: the conformance corpus under
//! `buri test --coverage` and `--coverage=mcdc` gives every test the verdict
//! it gets without coverage, on each backend. LLVM's run is
//! `llvm::coverage_changes_no_verdict_under_release`.
//!
//! The stdlib MC/DC gate (`coverage/stdlib`) runs the corpus under
//! `--coverage=mcdc` and stops on a failure, but it probes the standard library
//! too, never runs plain `--coverage`, and isn't a test. #297 was an `if` that
//! `--coverage` sent down the wrong side natively; this is the net for the
//! next one. The corpus holds that case in `semantics/conditions.buri`.

use crate::shared::copy_tree as copy;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

/// Each coverage mode, against the run without one.
const MODES: [&[&str]; 3] = [&[], &["--coverage"], &["--coverage=mcdc"]];

/// A copy of the corpus at `name`, with every package the native set can build
/// moved to the native backends when `native`.
fn corpus(name: &str, native: bool) -> crate::sweep::Owned {
    let repo = crate::sweep::owned("native-coverage-agrees", name);
    copy(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/conformance"),
        &repo,
    );
    if native {
        let javascript_only = crate::conformance::javascript_only_packages();
        for package in std::fs::read_dir(repo.join("lib")).unwrap() {
            let package = package.unwrap();
            if javascript_only.contains(package.file_name().to_str().unwrap()) {
                continue;
            }
            let build = package.path().join("BUILD.buri");
            let text = std::fs::read_to_string(&build).unwrap();
            std::fs::write(&build, text.replace("backends: [JS]", "backends: [NATIVE]")).unwrap();
        }
    }
    repo
}

/// What `buri test //... --verbose` said about each test, without times or
/// the coverage report: its exit status, each package's header, each test's
/// line and anything a failure printed, sorted, and the summary.
fn verdicts(
    repo: &Path,
    flags: &[&str],
    coverage: &[&str],
    under_memcheck: bool,
) -> (i32, Vec<String>, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_buri"));
    cmd.current_dir(repo)
        .args(["test", "//...", "--verbose"])
        .args(flags)
        .args(coverage);
    if !under_memcheck {
        cmd.env_remove("BURI_MEMCHECK");
    }
    let ran = crate::shared::ran_command(&mut cmd);
    let mut lines = Vec::new();
    let mut summary = None;
    for line in ran.stdout.lines() {
        if line.contains(" passed, ") && line.contains(" failed, ") {
            summary = Some(line.rsplit_once(" (").map_or(line, |(s, _)| s).to_string());
            break;
        }
        let fields: Vec<&str> = line
            .split("  ")
            .map(str::trim)
            .filter(|f| !f.is_empty())
            .collect();
        if line.starts_with("//") {
            // label, backend, how many tests; then times.
            lines.push(
                fields
                    .iter()
                    .take(3)
                    .copied()
                    .collect::<Vec<_>>()
                    .join("  "),
            );
        } else if line.starts_with("  ok ") || line.starts_with("  FAIL ") {
            // verdict, file, name; then a time.
            lines.push(fields[..fields.len().saturating_sub(1)].join("  "));
        } else if !line.is_empty() && !line.starts_with("shared build") {
            lines.push(line.to_string());
        }
    }
    lines.sort();
    let summary = summary.unwrap_or_else(|| {
        panic!(
            "{coverage:?} {flags:?} printed no summary:\n{}\n{}",
            ran.stdout, ran.stderr
        )
    });
    (ran.status, lines, summary)
}

/// The corpus on one backend, in each mode, each in a copy of its own.
pub(crate) fn agrees(backend: &str, native: bool, flags: &[&str]) {
    let plain = verdicts(
        &corpus(&format!("{backend}-plain"), native),
        flags,
        MODES[0],
        true,
    );
    assert!(
        plain.0 == 0,
        "{backend}: the corpus fails without coverage: {}",
        plain.2
    );
    for mode in &MODES[1..] {
        check_mode(backend, native, flags, &plain, mode);
    }
}

fn check_mode(
    backend: &str,
    native: bool,
    flags: &[&str],
    plain: &(i32, Vec<String>, String),
    mode: &[&str],
) {
    let name = format!(
        "{backend}{}",
        mode[0].trim_start_matches('-').replace('=', "-")
    );
    let covered = verdicts(&corpus(&name, native), flags, mode, true);
    let (was, now): (BTreeSet<&String>, BTreeSet<&String>) =
        (plain.1.iter().collect(), covered.1.iter().collect());
    let differs: Vec<String> = was
        .symmetric_difference(&now)
        .map(|l| format!("{} {l}", if now.contains(l) { "+" } else { "-" }))
        .collect();
    assert!(
        covered == *plain,
        "{backend}: {mode:?} changed what the corpus does.\nwithout: {}\nwith:    {}\n{}",
        plain.2,
        covered.2,
        differs.join("\n")
    );
}

fn stencil_plain(label: &str, under_memcheck: bool) -> (i32, Vec<String>, String) {
    let plain = verdicts(&corpus(label, true), &[], MODES[0], under_memcheck);
    assert!(
        plain.0 == 0,
        "stencil: the corpus fails without coverage: {}",
        plain.2
    );
    plain
}

#[test]
fn coverage_changes_no_verdict_on_javascript() {
    agrees("javascript", false, &["--output=js"]);
}

#[test]
fn coverage_changes_no_verdict_on_stencil_plain() {
    if !crate::stencil::supported() {
        return;
    }
    let _ = stencil_plain("stencil-plain", true);
}

#[test]
fn coverage_changes_no_verdict_on_stencil_branch() {
    if !crate::stencil::supported() {
        return;
    }
    let plain = stencil_plain("stencil-branch-plain", false);
    check_mode("stencil", true, &[], &plain, MODES[1]);
}

#[test]
fn coverage_changes_no_verdict_on_stencil_mcdc() {
    if !crate::stencil::supported() {
        return;
    }
    let plain = stencil_plain("stencil-mcdc-plain", false);
    check_mode("stencil", true, &[], &plain, MODES[2]);
}
