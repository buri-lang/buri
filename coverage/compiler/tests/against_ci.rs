//! `--against-ci` on a measured shard: the other platforms' shards come from a
//! `gh` that hands out the newest run's whose coverage passed, and the diff
//! from that run's commit moves their lines. Runs 8 and 7 are main's, of its
//! one commit. Run 8 is the newest, and its coverage failed unless a test
//! says it passed; run 7's passed.

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test code: a helper that unwraps fails on the line that broke"
)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const X86: &str = "x86_64-unknown-linux-gnu";
const ARM: &str = "aarch64-unknown-linux-gnu";
const MAC: &str = "aarch64-apple-darwin";
const LINK: &str = "cli/src/build/link.rs";

/// A checkout whose one commit CI's runs measured.
struct Repo {
    root: PathBuf,
}

impl Repo {
    fn new(name: &str) -> Repo {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("against-ci-{}", std::process::id()))
            .join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("cli/src/build")).unwrap();
        std::fs::create_dir_all(root.join("coverage")).unwrap();
        std::fs::write(root.join("Cargo.lock"), "").unwrap();
        let source: String = (1..=10).map(|n| format!("line {n}\n")).collect();
        std::fs::write(root.join(LINK), source).unwrap();
        // Line 3's `if` took its true side on Linux and its false side on
        // macOS; line 5's took both on Linux alone.
        std::fs::write(
            root.join("coverage/compiler-branches.txt"),
            format!(
                "hosts {MAC} {ARM} {X86}\nuntested 0 of 4\narea cli/build 0 of 4\n0 of 4 {LINK}\n"
            ),
        )
        .unwrap();
        let repo = Repo { root };
        repo.git(&["init", "-q"]);
        repo.git(&["add", "."]);
        repo.git(&["commit", "-qm", "green"]);
        let commit = String::from_utf8(repo.git(&["rev-parse", "HEAD"]).stdout).unwrap();
        repo.shard("green", X86, &[(3, 1, 0), (5, 1, 1)], 1);
        repo.shard("green", ARM, &[(3, 1, 0), (5, 1, 1)], 1);
        repo.shard("green", MAC, &[(3, 0, 1), (5, 0, 0)], 1);
        let gh = repo.root.join("bin/gh");
        std::fs::create_dir_all(gh.parent().unwrap()).unwrap();
        let green = repo.root.join("green");
        std::fs::write(
            repo.root.join("runs"),
            format!("8 {c} main\n7 {c} main\n", c = commit.trim()),
        )
        .unwrap();
        std::fs::write(
            &gh,
            format!(
                "#!/bin/sh\ncase \"$2\" in\n  list) case \" $* \" in *\" --branch main \"*) grep ' main$' runs ;; *) cat runs ;; esac | cut -d' ' -f1,2 ;;\n  view) if [ \"$3\" = 7 ] || [ -e passed-$3 ]; then echo success; else echo failure; fi ;;\n  download) cp -R {}/. \"$7\" ;;\nesac\n",
                green.display(),
            ),
        )
        .unwrap();
        let mut mode = std::fs::metadata(&gh).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut mode, 0o755);
        std::fs::set_permissions(&gh, mode).unwrap();
        repo
    }

    /// A completed CI run `id` of `commit`, on `branch`, newer than the rest.
    fn ci_run(&self, id: u32, commit: &str, branch: &str) {
        let runs = self.root.join("runs");
        let older = std::fs::read_to_string(&runs).unwrap();
        std::fs::write(runs, format!("{id} {commit} {branch}\n{older}")).unwrap();
    }

    /// A commit adding `file` on `HEAD`; `HEAD` moves to it when `checked_out`.
    fn commit(&self, file: &str, checked_out: bool) -> String {
        std::fs::write(self.root.join(file), file).unwrap();
        self.git(&["add", file]);
        let tree = String::from_utf8(self.git(&["write-tree"]).stdout).unwrap();
        let out = self.git(&["commit-tree", tree.trim(), "-p", "HEAD", "-m", file]);
        let commit = String::from_utf8(out.stdout).unwrap().trim().to_string();
        let to = if checked_out { commit.as_str() } else { "HEAD" };
        self.git(&["reset", "-q", to]);
        commit
    }

    fn git(&self, args: &[&str]) -> Output {
        let out = Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(&self.root)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        out
    }

    /// `host`'s one shard in `dir`, of `link.rs`'s `if`s: `(line, true side
    /// taken, false side taken)`, in a function that starts on `starts`.
    fn shard(&self, dir: &str, host: &str, ifs: &[(u32, u64, u64)], starts: u32) {
        let dir = self.root.join(dir).join(format!("coverage-shard-{host}-1"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("shard"), format!("{host} 1/1\n")).unwrap();
        let mut coverage = format!("file 0 {LINK}\n");
        for &(line, yes, no) in ifs {
            for (side, taken) in [(0, yes), (1, no)] {
                coverage.push_str(&format!(
                    "branch {starts} 1 {line} 4 {line} 8 0 {side} {taken}\n"
                ));
            }
        }
        std::fs::write(dir.join("coverage.txt"), coverage).unwrap();
    }

    /// Two lines written above the rest, as the change under test.
    fn insert_two_lines(&self) {
        let path = self.root.join(LINK);
        let source = std::fs::read_to_string(&path).unwrap();
        std::fs::write(path, format!("new 1\nnew 2\n{source}")).unwrap();
    }

    /// `--against-ci` with this host's shard, `ifs` as `shard` takes them.
    fn against_ci(&self, ifs: &[(u32, u64, u64)]) -> Output {
        let _ = std::fs::remove_dir_all(self.root.join("here"));
        self.shard("here", MAC, ifs, 3);
        self.gate("here/coverage-shard-aarch64-apple-darwin-1")
    }

    /// `--against-ci` with this host's shard and an aarch64 Linux one.
    fn against_ci_with_linux(&self, mac: &[(u32, u64, u64)], linux: &[(u32, u64, u64)]) -> Output {
        let _ = std::fs::remove_dir_all(self.root.join("here"));
        self.shard("here", MAC, mac, 3);
        self.shard("here", ARM, linux, 3);
        self.gate("here")
    }

    /// Rewrites `link.rs`'s line `line <at>` as `text`.
    fn change_line(&self, at: u32, text: &str) {
        let path = self.root.join(LINK);
        let source = std::fs::read_to_string(&path).unwrap();
        let changed = source.replace(&format!("line {at}\n"), &format!("{text}\n"));
        std::fs::write(path, changed).unwrap();
    }

    fn gate(&self, shards: &str) -> Output {
        let path = format!(
            "{}:{}",
            self.root.join("bin").display(),
            std::env::var("PATH").unwrap()
        );
        Command::new(env!("CARGO_BIN_EXE_buri-compiler-coverage"))
            .arg(format!("--against-ci={}", self.root.join(shards).display()))
            .env("PATH", path)
            .current_dir(&self.root)
            .output()
            .unwrap()
    }
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn the_other_platforms_counts_move_with_the_lines_and_still_count() {
    let repo = Repo::new("moved");
    repo.insert_two_lines();
    // Lines 3 and 5 are 5 and 7 now.
    let out = repo.against_ci(&[(5, 0, 1), (7, 0, 0)]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("against CI run 7, of "),
        "{}",
        text(&out)
    );
    assert!(
        text(&out).contains("untested branches: 0 of 4 in the baseline, 0 of 4 now"),
        "{}",
        text(&out)
    );
}

#[test]
fn deleting_a_tested_branch_passes() {
    let repo = Repo::new("deleted");
    // Line 5's `if`, whose sides Linux took, goes.
    let path = repo.root.join(LINK);
    let source = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, source.replace("line 5\n", "")).unwrap();
    let out = repo.against_ci(&[(3, 0, 1)]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("untested branches: 0 of 4 in the baseline, 0 of 2 now"),
        "{}",
        text(&out)
    );
}

#[test]
fn a_side_this_host_stops_taking_fails_and_is_named() {
    let repo = Repo::new("stopped");
    repo.insert_two_lines();
    let out = repo.against_ci(&[(5, 0, 0), (7, 0, 0)]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(
        text(&out).contains("No test takes these 1 branch side(s), which CI run 7 took."),
        "{}",
        text(&out)
    );
    assert!(
        text(&out).contains("can do that too):\n  cli/src/build/link.rs:5:4, the false side\n"),
        "{}",
        text(&out)
    );
}

#[test]
fn the_newest_run_whose_coverage_passed_is_the_one_taken() {
    let repo = Repo::new("newest");
    let out = repo.against_ci(&[(3, 0, 1), (5, 0, 0)]);
    assert!(
        text(&out).contains("against CI run 7, of "),
        "{}",
        text(&out)
    );
    // A run another job failed in still has its coverage.
    std::fs::write(repo.root.join("passed-8"), "").unwrap();
    let out = repo.against_ci(&[(3, 0, 1), (5, 0, 0)]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("against CI run 8, of "),
        "{}",
        text(&out)
    );
}

#[test]
fn the_pull_request_run_of_mains_tree_is_taken_when_mains_own_run_skipped_coverage() {
    let repo = Repo::new("pull-request");
    let abandoned = repo.commit("abandoned", false);
    let landed = repo.commit("landed", true);
    // Main's run of `landed` skipped coverage: its pull request run had
    // passed that tree. A pull request that never landed passed after it.
    repo.ci_run(9, &landed, "land/landed");
    repo.ci_run(10, &landed, "main");
    repo.ci_run(11, &abandoned, "land/abandoned");
    std::fs::write(repo.root.join("passed-9"), "").unwrap();
    std::fs::write(repo.root.join("passed-11"), "").unwrap();
    let out = repo.against_ci(&[(3, 0, 1), (5, 0, 0)]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains(&format!("against CI run 9, of {landed}")),
        "{}",
        text(&out)
    );
}

#[test]
fn a_changed_side_no_test_here_takes_fails_in_a_file_every_platform_builds_alike() {
    let repo = Repo::new("changed-side-everywhere");
    repo.change_line(5, "line 5, changed");
    let out = repo.against_ci(&[(3, 0, 1), (5, 1, 0)]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(!text(&out).contains("Linux alone"), "{}", text(&out));
    assert!(
        text(&out).contains("lines changed since ")
            && text(&out).contains(":\n  cli/src/build/link.rs:5:4, the false side\n"),
        "{}",
        text(&out)
    );
}

#[test]
fn a_failure_no_linux_shard_could_mend_fails_beside_a_line_built_on_linux_alone() {
    let repo = Repo::new("changed-side-and-linux-file");
    repo.change_line(5, "line 5, changed");
    let only = "crates/js/src/only_linux.rs";
    let path = repo.root.join(only);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "#[cfg(target_os = \"linux\")]\nfn only_linux() {}\n").unwrap();
    repo.git(&["add", only]);
    let out = repo.against_ci(&[(3, 0, 1), (5, 1, 0)]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(
        text(&out).contains(
            "crates/js/src/only_linux.rs:2, built on no platform here\n\n\
             Even if an aarch64 Linux shard took every side above, more branches would be \
             untested, so this fails here."
        ),
        "{}",
        text(&out)
    );
}

#[test]
fn a_changed_side_outside_a_platform_cfg_fails_in_a_file_with_one() {
    let repo = Repo::new("changed-side-beside-cfg");
    repo.change_line(5, "fn plain() { if ready() { go() } }");
    repo.change_line(8, "#[cfg(target_os = \"linux\")]");
    repo.change_line(9, "fn on_linux() { if ready() { go() } }");
    let out = repo.against_ci(&[(3, 0, 1), (5, 1, 0)]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(
        text(&out).contains(":\n  cli/src/build/link.rs:5:4, the false side\n"),
        "{}",
        text(&out)
    );
}

#[test]
fn a_changed_side_no_test_here_takes_waits_for_a_linux_shard() {
    let repo = Repo::new("changed-side");
    repo.change_line(4, "#[cfg(target_os = \"linux\")]");
    repo.change_line(5, "fn on_linux() { if ready() { go() } }");
    let out = repo.against_ci(&[(3, 0, 1), (5, 1, 0)]);
    assert_eq!(out.status.code(), Some(3), "{}", text(&out));
    assert!(
        text(&out)
            .contains("\n  cli/src/build/link.rs:5, column 4: no test here takes the false side\n"),
        "{}",
        text(&out)
    );
    // Linux takes it, so it counts; Linux doesn't either, so it's untaken.
    let out = repo.against_ci_with_linux(&[(3, 0, 1), (5, 1, 0)], &[(3, 1, 0), (5, 0, 1)]);
    assert!(out.status.success(), "{}", text(&out));
    let out = repo.against_ci_with_linux(&[(3, 0, 1), (5, 1, 0)], &[(3, 1, 0), (5, 1, 0)]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(
        text(&out).contains("More branches are untested"),
        "{}",
        text(&out)
    );
}

#[test]
fn a_line_built_on_linux_alone_waits_for_a_linux_shard() {
    let repo = Repo::new("linux-only");
    let path = repo.root.join(LINK);
    let source = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        format!("{source}#[cfg(target_os = \"linux\")]\nfn only_linux() {{}}\n"),
    )
    .unwrap();
    // This host doesn't build lines 11 and 12, so alone it would pass.
    let out = repo.against_ci(&[(3, 0, 1), (5, 0, 0)]);
    assert_eq!(out.status.code(), Some(3), "{}", text(&out));
    assert!(
        text(&out).contains(
            ":\n  cli/src/build/link.rs:11, built on no platform here\
             \n  cli/src/build/link.rs:12, built on no platform here\n"
        ),
        "{}",
        text(&out)
    );
    let linux = [(3, 1, 0), (5, 1, 1), (12, 1, 0)];
    let out = repo.against_ci_with_linux(&[(3, 0, 1), (5, 0, 0)], &linux);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    assert!(
        text(&out).contains("0 of 4 in the baseline, 1 of 6 now"),
        "{}",
        text(&out)
    );
    let linux = [(3, 1, 0), (5, 1, 1), (12, 1, 1)];
    let out = repo.against_ci_with_linux(&[(3, 0, 1), (5, 0, 0)], &linux);
    assert!(out.status.success(), "{}", text(&out));
}

#[test]
fn a_change_this_host_measures_needs_no_linux_shard() {
    let repo = Repo::new("measured-here");
    repo.change_line(5, "line 5, changed");
    let out = repo.against_ci(&[(3, 0, 1), (5, 1, 1)]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(!text(&out).contains("Linux alone"), "{}", text(&out));
}

#[test]
fn a_change_to_a_file_no_compiler_builds_needs_no_linux_shard() {
    let repo = Repo::new("not-rust");
    for file in [
        "crates/js/src/runtime.js",
        "crates/stdlib/src/sources/ui_node.buri",
        "crates/docs/src/docs/format.md",
    ] {
        let path = repo.root.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "a line\n").unwrap();
        repo.git(&["add", file]);
    }
    let out = repo.against_ci(&[(3, 0, 1), (5, 0, 0)]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(!text(&out).contains("Linux alone"), "{}", text(&out));
}
