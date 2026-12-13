//! `--merge` and `--raise` as CI runs them: shards from three platforms in, a
//! verdict, a baseline and each platform's lcov out.

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    reason = "test code: a helper that unwraps fails on the line that broke"
)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const X86: &str = "x86_64-unknown-linux-gnu";
const ARM: &str = "aarch64-unknown-linux-gnu";
const MAC: &str = "aarch64-apple-darwin";
const LEXER: &str = "crates/syntax/src/lexer.rs";
const LINK: &str = "cli/src/build/link.rs";

/// A workspace with a `coverage/` directory and the shards CI downloaded.
struct Repo {
    root: PathBuf,
}

impl Repo {
    /// Under a root named for this process: CI's cache restores `target/tmp`'s
    /// directories with old times, and `cli/tests/harness/sweep.rs`, running in
    /// a binary beside this one, takes an old directory whole. A shared
    /// `merge/` was taken mid-test that way.
    fn new(name: &str) -> Repo {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("merge-{}", std::process::id()))
            .join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("coverage")).unwrap();
        std::fs::create_dir_all(root.join("shards")).unwrap();
        std::fs::write(root.join("Cargo.lock"), "").unwrap();
        Repo { root }
    }

    fn baseline(&self, text: &str) {
        std::fs::write(self.root.join("coverage/compiler-branches.txt"), text).unwrap();
    }

    /// One shard's artifact, as `--shard` writes it.
    fn shard(&self, host: &str, which: &str, coverage: &str) {
        let dir = self
            .root
            .join("shards")
            .join(format!("coverage-shard-{host}-{}", which.replace('/', "-")));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("shard"), format!("{host} {which}\n")).unwrap();
        std::fs::write(dir.join("coverage.txt"), coverage).unwrap();
    }

    /// Every platform's one shard.
    fn everywhere(&self, x86: &str, arm: &str, mac: &str) {
        self.shard(X86, "1/1", x86);
        self.shard(ARM, "1/1", arm);
        self.shard(MAC, "1/1", mac);
    }

    fn run(&self, arg: &str) -> Output {
        Command::new(env!("CARGO_BIN_EXE_buri-compiler-coverage"))
            .arg(arg)
            .current_dir(&self.root)
            .output()
            .unwrap()
    }

    fn merge(&self) -> Output {
        self.run("--merge=shards")
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.root.join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
    }
}

/// A file as a shard measured it: lines as `(line, hits)`, and branches as
/// `(line, column, side, taken)`, each the condition at that place in one
/// function, its true side 0 and its false side 1.
fn file(path: &str, lines: &[(u32, u64)], branches: &[(u32, u32, u32, u64)]) -> String {
    folded(path, 0, lines, branches)
}

/// `file`, with `folded` sides that are constant and so never count.
fn folded(
    path: &str,
    folded: u64,
    lines: &[(u32, u64)],
    branches: &[(u32, u32, u32, u64)],
) -> String {
    let mut out = format!("file {folded} {path}\n");
    for (line, hits) in lines {
        out.push_str(&format!("line {line} {hits}\n"));
    }
    for (line, column, side, taken) in branches {
        out.push_str(&format!(
            "branch 1 1 {line} {column} {line} {} 0 {side} {taken}\n",
            column + 4
        ));
    }
    out
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

fn passed(out: &Output) -> String {
    assert!(out.status.success(), "{}\n{}", stdout(out), stderr(out));
    stdout(out)
}

fn failed(out: &Output) -> String {
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}\n{}",
        stdout(out),
        stderr(out)
    );
    format!("{}{}", stdout(out), stderr(out))
}

const THREE: &str =
    "hosts aarch64-apple-darwin aarch64-unknown-linux-gnu x86_64-unknown-linux-gnu\n";

#[test]
fn a_branch_counts_as_covered_if_any_platform_took_it() {
    let repo = Repo::new("any_platform");
    let one_side =
        |taken: (u64, u64)| file(LEXER, &[(3, 1)], &[(3, 0, 0, taken.0), (3, 0, 1, taken.1)]);
    repo.everywhere(&one_side((1, 0)), &one_side((1, 0)), &one_side((0, 1)));
    let out = passed(&repo.merge());
    assert!(
        out.contains(
            "merged from aarch64-apple-darwin, aarch64-unknown-linux-gnu, x86_64-unknown-linux-gnu"
        ),
        "{out}"
    );

    let measured = repo.read("target/coverage/compiler-branches.txt");
    assert!(measured.starts_with("# "), "{measured}");
    assert!(measured.contains(THREE), "{measured}");
    assert!(measured.contains("\nuntested 0 of 2\n"), "{measured}");
    assert!(
        measured.contains("\narea crates/syntax 0 of 2\n"),
        "{measured}"
    );
    assert!(
        measured.contains("\n0 of 2 crates/syntax/src/lexer.rs\n"),
        "{measured}"
    );
}

#[test]
fn a_branch_one_platform_compiles_counts_once() {
    let repo = Repo::new("one_platform");
    let shared = file(LINK, &[(1, 1)], &[(1, 0, 0, 1), (1, 0, 1, 1)]);
    // The Mach-O writer's `if`, which only macOS compiles, took one side.
    let mac = file(
        LINK,
        &[(1, 1), (9, 1)],
        &[(1, 0, 0, 1), (1, 0, 1, 1), (9, 0, 0, 1), (9, 0, 1, 0)],
    );
    repo.everywhere(&shared, &shared, &mac);
    passed(&repo.merge());
    let measured = repo.read("target/coverage/compiler-branches.txt");
    assert!(measured.contains("\narea cli/build 1 of 4\n"), "{measured}");
}

#[test]
fn a_folded_side_never_counts() {
    let repo = Repo::new("folded");
    // `while true`'s false side is constant, so it's folded.
    let shard = folded(
        LEXER,
        1,
        &[(5, 1)],
        &[(5, 0, 0, 3), (5, 0, 1, 0), (6, 0, 0, 1), (6, 0, 1, 1)],
    );
    repo.everywhere(&shard, &shard, &shard);
    passed(&repo.merge());
    let measured = repo.read("target/coverage/compiler-branches.txt");
    assert!(
        measured.contains("\n0 of 3 crates/syntax/src/lexer.rs\n"),
        "{measured}"
    );
}

#[test]
fn lines_count_as_covered_if_any_platform_ran_them() {
    let repo = Repo::new("lines");
    let ran = |hits: u64| file(LEXER, &[(1, 1), (2, hits)], &[]);
    repo.everywhere(&ran(0), &ran(0), &ran(4));
    let out = passed(&repo.merge());
    let row = out
        .lines()
        .find(|l| l.starts_with("crates/syntax "))
        .unwrap_or_else(|| panic!("{out}"));
    assert!(row.contains("2/2"), "{row}");
}

#[test]
fn every_shard_of_every_platform_must_be_there() {
    let repo = Repo::new("missing_shard");
    let shard = file(LEXER, &[(1, 1)], &[]);
    repo.shard(X86, "1/2", &shard);
    repo.shard(ARM, "1/1", &shard);
    repo.shard(MAC, "1/1", &shard);
    let out = repo.merge();
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("x86_64-unknown-linux-gnu is missing shard [2] of 2"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn a_platform_the_baseline_has_must_be_there() {
    let repo = Repo::new("missing_platform");
    repo.baseline(&format!("{THREE}untested 0 of 1\n"));
    let shard = file(LEXER, &[(1, 1)], &[(1, 0, 0, 1)]);
    repo.shard(X86, "1/1", &shard);
    repo.shard(ARM, "1/1", &shard);
    let out = failed(&repo.merge());
    assert!(
        out.contains(
            "The baseline merges aarch64-apple-darwin, and this run has no shard from it."
        ),
        "{out}"
    );
}

#[test]
fn a_new_untested_branch_fails_and_names_its_area() {
    let repo = Repo::new("gain");
    repo.baseline(&format!(
        "{THREE}untested 0 of 2\narea crates/syntax 0 of 2\n0 of 2 crates/syntax/src/lexer.rs\n"
    ));
    let half = file(LEXER, &[(3, 1)], &[(3, 0, 0, 1), (3, 0, 1, 0)]);
    repo.everywhere(&half, &half, &half);
    let out = failed(&repo.merge());
    assert!(
        out.contains("More branches are untested:\n  the total: 0 of 2 -> 1 of 2"),
        "{out}"
    );
    assert!(out.contains("crates/syntax: 0 of 2 -> 1 of 2"), "{out}");
}

#[test]
fn deleting_tested_branches_passes_and_the_ratchet_keeps_the_count() {
    let repo = Repo::new("delete");
    let all = file(
        LEXER,
        &[(3, 1), (5, 1)],
        &[(3, 0, 0, 1), (3, 0, 1, 0), (5, 0, 0, 1), (5, 0, 1, 1)],
    );
    repo.everywhere(&all, &all, &all);
    passed(&repo.merge());
    passed(&repo.run("--raise"));
    // Line 5's `if`, both of whose sides a test took, is deleted: 75% to 50%.
    let left = file(LEXER, &[(3, 1)], &[(3, 0, 0, 1), (3, 0, 1, 0)]);
    repo.everywhere(&left, &left, &left);
    let out = passed(&repo.merge());
    assert!(
        out.contains("untested branches: 1 of 4 in the baseline, 1 of 2 now"),
        "{out}"
    );
    let out = passed(&repo.run("--raise"));
    assert!(
        out.contains(
            "neither the total nor an area has fewer untested branches; the baseline stays"
        ),
        "{out}"
    );
}

#[test]
fn fewer_untested_branches_are_named_and_the_ratchet_commits_them() {
    let repo = Repo::new("fewer_untested");
    let half = file(LEXER, &[(3, 1)], &[(3, 0, 0, 1), (3, 0, 1, 0)]);
    let both = file(LEXER, &[(3, 1)], &[(3, 0, 0, 1), (3, 0, 1, 1)]);
    repo.everywhere(&half, &half, &half);
    passed(&repo.merge());
    passed(&repo.run("--raise"));
    assert!(repo
        .read("coverage/compiler-branches.txt")
        .contains("\narea crates/syntax 1 of 2\n"));

    repo.everywhere(&half, &both, &half);
    let out = passed(&repo.merge());
    assert!(
        out.contains("Fewer branches are untested: the total, crates/syntax."),
        "{out}"
    );

    let out = passed(&repo.run("--raise"));
    assert!(
        out.contains("lowered the baseline of the total, crates/syntax\n"),
        "{out}"
    );
    let checked_in = repo.read("coverage/compiler-branches.txt");
    assert!(
        checked_in.contains("\narea crates/syntax 0 of 2\n"),
        "{checked_in}"
    );
    assert_eq!(
        repo.read("coverage/compiler.txt"),
        repo.read("target/coverage/compiler.txt")
    );
}

#[test]
fn the_ratchet_reads_a_measurement_of_covered_counts() {
    let repo = Repo::new("covered_counts");
    repo.baseline(&format!(
        "{THREE}untested 1 of 2\narea crates/syntax 1 of 2\n1 of 2 crates/syntax/src/lexer.rs\n"
    ));
    // What CI's coverage job wrote before the gate counted untested branches.
    let both = file(LEXER, &[(3, 1)], &[(3, 0, 0, 1), (3, 0, 1, 1)]);
    repo.everywhere(&both, &both, &both);
    passed(&repo.merge());
    std::fs::write(
        repo.root.join("target/coverage/compiler-branches.txt"),
        format!("{THREE}total 2 2 100.00%\narea crates/syntax 2 2 100.00%\n2 2 {LEXER}\n"),
    )
    .unwrap();
    let out = passed(&repo.run("--raise"));
    assert!(
        out.contains("lowered the baseline of the total, crates/syntax\n"),
        "{out}"
    );
    let checked_in = repo.read("coverage/compiler-branches.txt");
    assert!(checked_in.contains("\nuntested 0 of 2\n"), "{checked_in}");
}

/// The baseline before this gate merged platforms: x86_64 Linux's alone.
const OLD: &str = "host x86_64-unknown-linux-gnu\nuntested 1 of 2\narea crates/syntax 1 of 2\n\
                   1 of 2 crates/syntax/src/lexer.rs\n";

#[test]
fn a_baseline_of_fewer_platforms_is_held_to_those_platforms_alone() {
    let repo = Repo::new("fewer");
    repo.baseline(OLD);
    let x86 = |taken: u64| file(LEXER, &[(3, 1)], &[(3, 0, 0, 1), (3, 0, 1, taken)]);
    let none = file(LEXER, &[(3, 1)], &[(3, 0, 0, 0), (3, 0, 1, 0)]);

    // Only macOS took the false side: merged it's 2/2, but x86_64 alone is still 1/2.
    repo.everywhere(&x86(0), &none, &x86(1));
    let out = passed(&repo.merge());
    assert!(
        out.contains("The baseline is x86_64-unknown-linux-gnu's alone, so this run's x86_64-unknown-linux-gnu alone was compared with it."),
        "{out}"
    );
    assert!(
        out.contains("untested branches: 1 of 2 in the baseline, 1 of 2 now"),
        "{out}"
    );

    // On main, the ratchet's first run writes the merged baseline outright.
    let out = passed(&repo.run("--raise"));
    assert!(out.contains("replaced the baseline to merge aarch64-apple-darwin, aarch64-unknown-linux-gnu, x86_64-unknown-linux-gnu"), "{out}");
    let checked_in = repo.read("coverage/compiler-branches.txt");
    assert!(checked_in.contains(THREE), "{checked_in}");
    assert!(checked_in.contains("\nuntested 0 of 2\n"), "{checked_in}");
    assert!(!checked_in.contains("\nhost "), "{checked_in}");
}

#[test]
fn a_baseline_of_fewer_platforms_still_fails_a_fall_on_them() {
    let repo = Repo::new("fewer_fall");
    repo.baseline(OLD);
    let none = file(LEXER, &[(3, 1)], &[(3, 0, 0, 0), (3, 0, 1, 0)]);
    let both = file(LEXER, &[(3, 1)], &[(3, 0, 0, 1), (3, 0, 1, 1)]);
    repo.everywhere(&none, &both, &both);
    let out = failed(&repo.merge());
    assert!(out.contains("crates/syntax: 1 of 2 -> 2 of 2"), "{out}");
}

#[test]
fn the_ratchet_never_takes_a_run_of_fewer_platforms() {
    let repo = Repo::new("ratchet_fewer");
    let shard = file(LEXER, &[(3, 1)], &[(3, 0, 0, 1), (3, 0, 1, 1)]);
    repo.shard(X86, "1/1", &shard);
    passed(&repo.merge());
    repo.baseline(&format!(
        "{THREE}untested 1 of 2\narea crates/syntax 1 of 2\n"
    ));
    let out = passed(&repo.run("--raise"));
    assert!(out.contains("this run has no shard from aarch64-apple-darwin, aarch64-unknown-linux-gnu; the baseline stays"), "{out}");
    assert!(repo
        .read("coverage/compiler-branches.txt")
        .contains("untested 1 of 2"));
}

#[test]
fn each_platforms_lcov_merges_its_shards() {
    let repo = Repo::new("lcov");
    repo.shard(
        X86,
        "1/2",
        &file(LEXER, &[(1, 2), (2, 0)], &[(2, 0, 0, 1), (2, 0, 1, 0)]),
    );
    repo.shard(
        X86,
        "2/2",
        &file(LEXER, &[(1, 0), (2, 3)], &[(2, 0, 0, 0), (2, 0, 1, 5)]),
    );
    let other = file(LEXER, &[(1, 0), (2, 0)], &[(2, 0, 0, 0), (2, 0, 1, 0)]);
    repo.shard(ARM, "1/1", &other);
    repo.shard(MAC, "1/1", &other);
    passed(&repo.merge());
    assert_eq!(
        repo.read(&format!("target/coverage/lcov/{X86}.lcov")),
        format!("SF:{LEXER}\nDA:1,2\nDA:2,3\nLF:2\nLH:2\nBRDA:2,0,0,1\nBRDA:2,0,1,5\nBRF:2\nBRH:2\nend_of_record\n")
    );
    assert_eq!(
        repo.read(&format!("target/coverage/lcov/{MAC}.lcov")),
        format!("SF:{LEXER}\nDA:1,0\nDA:2,0\nLF:2\nLH:0\nBRDA:2,0,0,0\nBRDA:2,0,1,0\nBRF:2\nBRH:0\nend_of_record\n")
    );
}

#[test]
fn the_merged_lcov_has_what_any_platform_took() {
    let repo = Repo::new("merged_lcov");
    let x86 = file(
        LEXER,
        &[(1, 2), (2, 0)],
        &[(2, 0, 0, 1), (2, 0, 1, 0), (3, 0, 0, 0), (3, 0, 1, 0)],
    );
    let mac = file(
        LEXER,
        &[(1, 0), (2, 3)],
        &[(2, 0, 0, 0), (2, 0, 1, 5), (3, 0, 0, 0), (3, 0, 1, 0)],
    );
    repo.everywhere(&x86, &x86, &mac);
    passed(&repo.merge());
    assert_eq!(
        repo.read("target/coverage/lcov/merged.lcov"),
        format!(
            "SF:{LEXER}\nDA:1,4\nDA:2,3\nLF:2\nLH:2\nBRDA:2,0,0,2\nBRDA:2,0,1,5\nBRDA:3,0,0,0\nBRDA:3,0,1,0\n\
             BRF:4\nBRH:2\nend_of_record\n"
        )
    );
}

#[test]
fn a_file_in_no_area_fails() {
    let repo = Repo::new("unmapped");
    let shard = file("crates/new/src/lib.rs", &[(1, 1)], &[]);
    repo.everywhere(&shard, &shard, &shard);
    let out = failed(&repo.merge());
    assert!(out.contains("these files are in no coverage area"), "{out}");
    assert!(out.contains("crates/new/src/lib.rs"), "{out}");
}
