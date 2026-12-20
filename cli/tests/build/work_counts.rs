//! What `buri test` does to answer, counted and pinned.
//!
//! An edit-and-rerun spends most of its time in macOS's check of each newly
//! written runner, then in the link. A change that links two runners where one
//! did, or writes an unchanged runner as a new file, is a slowdown no
//! instruction count sees. So these pin the operations themselves, which no
//! load or thread schedule can move: the counts `BURI_PROFILE=1` prints, and
//! the files a run wrote, read off the disk.
//!
//! Each suite holds one test, so each runs in exactly one process.
use crate::harness::*;

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;

/// The counts `BURI_PROFILE=1` prints for a build.
const PROFILED: [&str; 9] = [
    "suites built",
    "suites restored",
    "suites reused",
    "objects compiled",
    "objects restored",
    "links",
    "images linked",
    "new executables launched",
    "test processes",
];

/// Counted off the disk rather than printed. A run that runs a native test
/// also writes `.buri/test-times`, the times the next run is ordered by.
const WRITTEN: &str = "files written";

/// Three suites. `//lib/a` and `//lib/b` share `//lib/shared`; `//lib/c`
/// stands alone.
fn repo(name: &str) -> Scratch {
    let scratch = Scratch::repo(name);
    scratch.write(
        "lib/shared/BUILD.buri",
        "library {\n    visibility: [\"//lib/a\", \"//lib/b\"]\n}\n",
    );
    scratch.write(
        "lib/shared/lib.buri",
        "export fn base(): Int {\n    40\n}\n",
    );
    for s in ["a", "b"] {
        scratch.write(
            &format!("lib/{s}/BUILD.buri"),
            &format!(
                "library {{\n    dependencies: [\"//lib/shared\"]\n    test {{\n        sources: [\"test/{s}.buri\"]\n    }}\n}}\n"
            ),
        );
        scratch.write(
            &format!("lib/{s}/lib.buri"),
            &format!("from \"//lib/shared\" import {{ base }};\n\nexport fn {s}(): Int {{\n    base() + 2\n}}\n"),
        );
    }
    scratch.write(
        "lib/c/BUILD.buri",
        "library {\n    test {\n        sources: [\"test/c.buri\"]\n    }\n}\n",
    );
    scratch.write("lib/c/lib.buri", "export fn c(): Int {\n    42\n}\n");
    for s in ["a", "b", "c"] {
        scratch.write(
            &format!("lib/{s}/test/{s}.buri"),
            &format!(
                "from \"//lib/{s}\" import {{ {s} }};\nfrom \"core/testing/assert\" import * as assert;\n\n\
                 test \"{s} answers\" {{\n    assert.equal({s}(), 42);\n}}\n"
            ),
        );
    }
    scratch
}

/// Every regular file under `root` but the home, by inode, with its modification time and
/// size. By inode, so a directory renamed whole is not its files written again.
fn files(root: &Path) -> HashMap<(u64, u64), (i64, i64, u64)> {
    let mut out = HashMap::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let Ok(meta) = entry.path().symlink_metadata() else {
                continue;
            };
            if meta.is_dir() && entry.file_name() != HOME {
                dirs.push(entry.path());
            } else if meta.is_file() {
                out.insert(
                    (meta.dev(), meta.ino()),
                    (meta.mtime(), meta.mtime_nsec(), meta.len()),
                );
            }
        }
    }
    out
}

/// `"suites built 3, links 1, files written 7"`: each count named, the other
/// profiled counts zero, and files written checked only when named.
fn wanted(spec: &str) -> Vec<(&'static str, u64)> {
    let mut want: Vec<(&'static str, u64)> = PROFILED.iter().map(|&name| (name, 0)).collect();
    for part in spec.split(", ") {
        let (name, n) = part
            .rsplit_once(' ')
            .unwrap_or_else(|| panic!("{part:?} names no count"));
        let n = n
            .parse()
            .unwrap_or_else(|_| panic!("{part:?} is not a count"));
        match want.iter_mut().find(|(known, _)| *known == name) {
            Some((_, slot)) => *slot = n,
            None if name == WRITTEN => want.push((WRITTEN, n)),
            None => panic!("no count is called {name:?}"),
        }
    }
    want
}

/// Runs `buri test <args>` under `BURI_PROFILE=1` and holds what it did to
/// `spec`, naming each count that moved.
fn holds(scratch: &Scratch, scenario: &str, args: &[&str], env: &[(&str, &str)], spec: &str) {
    holds_exiting(scratch, scenario, args, env, 0, spec);
}

/// A `BURI_HOME` of the repository's own, which [`files`] doesn't count: `buri`
/// keeps the runners it has started there (`build/programs.rs`), and a home
/// another test shares would make a first start depend on what ran before.
fn home_of(scratch: &Scratch) -> String {
    scratch.path(HOME).display().to_string()
}

const HOME: &str = ".home";

/// [`holds`], with more of the environment and the exit code it expects.
fn holds_exiting(
    scratch: &Scratch,
    scenario: &str,
    args: &[&str],
    env: &[(&str, &str)],
    exit: i32,
    spec: &str,
) {
    let before = files(&scratch.root);
    let home = home_of(scratch);
    let env: Vec<(&str, &str)> = [("BURI_PROFILE", "1"), ("BURI_HOME", home.as_str())]
        .into_iter()
        .chain(env.iter().copied())
        .collect();
    let run = scratch.run_with_env(args, &env);
    run.exits(exit);
    let after = files(&scratch.root);
    let written = after
        .iter()
        .filter(|(file, now)| before.get(file) != Some(now))
        .count() as u64;
    let count = |name: &str| -> u64 {
        if name == WRITTEN {
            return written;
        }
        let prefix = format!("{name} ");
        let line = run.stderr.lines().find(|l| l.starts_with(&prefix));
        let line = line.unwrap_or_else(|| {
            panic!(
                "{scenario}: the profile has no `{name}` line:\n{}",
                indent(&run.all())
            )
        });
        line[prefix.len()..]
            .trim()
            .parse()
            .unwrap_or_else(|_| panic!("{scenario}: `{line}` is not a count"))
    };
    let moved: Vec<String> = wanted(spec)
        .into_iter()
        .filter_map(|(name, want)| {
            let got = count(name);
            (got != want).then(|| format!("  {name}: {want} -> {got}"))
        })
        .collect();
    assert!(
        moved.is_empty(),
        "{scenario} (`buri {}`) did different work:\n{}\n\n{}",
        args.join(" "),
        moved.join("\n"),
        indent(&run.all())
    );
}

/// The scenarios, in order on one repository. `extra` picks the backend and
/// profile, and `env` is added to each run's; `want` is each scenario's work,
/// as [`wanted`] reads it.
fn scenarios(scratch: &Scratch, extra: &[&str], env: &[(&str, &str)], want: [String; 8]) {
    let args = |given: &[&'static str]| -> Vec<&str> {
        ["test"].iter().chain(given).chain(extra).copied().collect()
    };
    let [cold, rerun, edited_test, edited_shared, filtered, filtered_again, alone, alone_again] =
        want.each_ref().map(String::as_str);
    holds(scratch, "a cold run", &args(&["//..."]), env, cold);
    holds(
        scratch,
        "a rerun with nothing changed",
        &args(&["//..."]),
        env,
        rerun,
    );
    scratch.edit("lib/a/test/a.buri", "a answers", "a still answers");
    holds(
        scratch,
        "a run after editing one test",
        &args(&["//..."]),
        env,
        edited_test,
    );
    scratch.edit("lib/shared/lib.buri", "    40", "    39 + 1");
    holds(
        scratch,
        "a run after editing a library two suites share",
        &args(&["//..."]),
        env,
        edited_shared,
    );
    holds(
        scratch,
        "a filtered run",
        &args(&["//...", "--filter=c answers"]),
        env,
        filtered,
    );
    holds(
        scratch,
        "the same filtered run again",
        &args(&["//...", "--filter=c answers"]),
        env,
        filtered_again,
    );
    scratch.edit("lib/c/test/c.buri", "c answers", "c still answers");
    holds(
        scratch,
        "one edited suite named alone",
        &args(&["//lib/c"]),
        env,
        alone,
    );
    holds(
        scratch,
        "the same suite named alone again",
        &args(&["//lib/c"]),
        env,
        alone_again,
    );
}

/// Whether a run's runner is one of the files it writes. On macOS it is a
/// symbolic link into the store of programs macOS has checked
/// (`build/programs.rs`), which [`files`] doesn't count. Linux checks nothing,
/// so there is no store and the runner is a file.
const KEPT_BY_BYTES: bool = cfg!(target_os = "macos");

/// Whether a debug native suite loads into the test host rather than linking a
/// runner. The host is linked once per home, and each test here has a home of
/// its own, so a cold run links it.
const LOADED: bool = cfg!(all(target_os = "macos", target_arch = "aarch64"));

/// A loaded run links every suite it builds into one image, and starts no new
/// executable after the host.
const LOADED_NATIVE: [&str; 8] = [
    "suites built 3, objects compiled 6, links 1, images linked 1, new executables launched 1, test processes 3",
    "suites reused 3, files written 0",
    "suites built 1, suites reused 2, objects compiled 2, objects restored 2, images linked 1, test processes 1, \
     files written 7",
    "suites built 2, suites reused 1, objects compiled 3, objects restored 2, images linked 1, test processes 2, \
     files written 11",
    "suites built 1, objects compiled 1, objects restored 3, images linked 1, test processes 1, files written 4",
    "suites restored 1, test processes 1, files written 1",
    "suites built 1, objects compiled 1, objects restored 3, images linked 1, test processes 1, files written 6",
    "suites reused 1, files written 0",
];

/// A native run links every suite it builds into one runner. A cold run's
/// files written are left out: on Linux it also writes the musl sysroot. Each
/// passing test a run runs writes its verdict on its own as well, which the
/// JavaScript runs don't keep.
fn native(release: bool, linked: bool) -> [String; 8] {
    if LOADED && !release && !linked {
        return LOADED_NATIVE.map(String::from);
    }
    let runner = u64::from(!KEPT_BY_BYTES);
    // Under LLVM's `-O3`, `//lib/c`'s runner folds to the bytes of a runner an
    // earlier step linked, so on macOS the store already holds it.
    let filtered = u64::from(!(release && KEPT_BY_BYTES));
    let counts: [String; 8] = [
        "suites built 3, objects compiled 6, links 1, new executables launched 1, test processes 3".into(),
        "suites reused 3, files written 0".into(),
        format!(
            "suites built 1, suites reused 2, objects compiled 2, objects restored 2, links 1, \
             new executables launched 1, test processes 1, files written {}",
            8 + runner
        ),
        format!(
            "suites built 2, suites reused 1, objects compiled 3, objects restored 2, links 1, \
             new executables launched 1, test processes 2, files written {}",
            12 + runner
        ),
        format!(
            "suites built 1, objects compiled 1, objects restored 3, links 1, new executables launched {filtered}, \
             test processes 1, files written {}",
            5 + runner
        ),
        "suites restored 1, test processes 1, files written 1".into(),
        // The runner's bytes match the filtered run's, so it isn't a new file.
        "suites built 1, objects compiled 1, objects restored 3, links 1, test processes 1, files written 7".into(),
        "suites reused 1, files written 0".into(),
    ];
    if release {
        counts.map(|line| glued(&line))
    } else {
        counts
    }
}

/// A release link also compiles and writes its program's glue unit, since
/// that unit follows every other unit's key.
fn glued(line: &str) -> String {
    let count = |name: &str| -> Option<u64> {
        let at = line.find(name)? + name.len() + 1;
        line[at..].split(',').next()?.parse().ok()
    };
    let Some(links) = count("links") else {
        return line.to_string();
    };
    let mut line = line.to_string();
    for name in ["objects compiled", "files written"] {
        if let Some(n) = count(name) {
            line = line.replacen(&format!("{name} {n}"), &format!("{name} {}", n + links), 1);
        }
    }
    line
}

/// A JavaScript run builds a bundle per suite and links nothing.
const JAVASCRIPT: [&str; 8] = [
    "suites built 3, test processes 3, files written 7",
    "suites reused 3, files written 0",
    "suites built 1, suites reused 2, test processes 1, files written 2",
    "suites built 2, suites reused 1, test processes 2, files written 4",
    "suites built 1, test processes 1, files written 3",
    "suites restored 1, test processes 1, files written 0",
    "suites built 1, test processes 1, files written 2",
    "suites reused 1, files written 0",
];

/// The default: the stencil backend.
#[test]
fn a_native_test_run_does_the_pinned_work() {
    scenarios(&repo("counted-native"), &[], &[], native(false, false));
}

/// The same, with every suite linking a runner, as each does where the test
/// host can't be had. Elsewhere every debug suite links one, and the test above
/// is this one.
#[cfg_attr(
    not(all(target_os = "macos", target_arch = "aarch64")),
    ignore = "not run here: needs an arm64 macOS host"
)]
#[test]
fn a_native_linked_test_run_does_the_pinned_work() {
    scenarios(
        &repo("counted-native-linked"),
        &[],
        &[LINKED],
        native(false, true),
    );
}

/// LLVM, under `backend-llvm`. A toolchain without it refuses, having built
/// nothing.
#[test]
fn a_native_release_test_run_does_the_pinned_work() {
    let scratch = repo("counted-native-release");
    let first = scratch.run_with_env(&["test", "//lib/c", "--release"], &[("BURI_PROFILE", "1")]);
    if first.stderr.contains("test-run-unavailable") {
        first
            .exits(1)
            .says("\nsuites built 0\n")
            .says("\nlinks 0\n");
        return;
    }
    first.ok();
    std::fs::remove_dir_all(scratch.path(".buri")).unwrap();
    scenarios(&scratch, &["--release"], &[], native(true, false));
}

#[test]
fn a_javascript_test_run_does_the_pinned_work() {
    scenarios(
        &repo("counted-js"),
        &["--output=js"],
        &[],
        JAVASCRIPT.map(String::from),
    );
}

#[test]
fn a_javascript_release_test_run_does_the_pinned_work() {
    scenarios(
        &repo("counted-js-release"),
        &["--output=js", "--release"],
        &[],
        JAVASCRIPT.map(String::from),
    );
}

/// Suite `s`, whose one test asserts `same(k)` is `want`.
fn suite_asserting(scratch: &Scratch, s: &str, k: u32, want: u32) {
    scratch.write(
        &format!("lib/{s}/test/{s}.buri"),
        &format!(
            "from \"//lib/{s}\" import {{ same }};\nfrom \"core/testing/assert\" import * as assert;\n\n\
             test \"{s}\" {{\n    assert.equal(same({k}), {want});\n}}\n"
        ),
    );
}

/// A failing suite's verdict isn't cached, so every run starts its runner
/// again from the cached build. An edit to another suite links that one a
/// runner of its own, and the failing suite's runner stays where it already
/// is rather than being written, and checked by macOS, again.
#[test]
fn a_failing_suites_runner_stays_put_while_another_suite_is_edited() {
    let scratch = Scratch::repo("counted-failing");
    for s in ["e", "f"] {
        scratch.write(
            &format!("lib/{s}/BUILD.buri"),
            &format!("library {{\n    test {{\n        sources: [\"test/{s}.buri\"]\n    }}\n}}\n"),
        );
        scratch.write(
            &format!("lib/{s}/lib.buri"),
            "export fn same(k: Int): Int {\n    k\n}\n",
        );
    }
    suite_asserting(&scratch, "e", 0, 0);
    suite_asserting(&scratch, "f", 0, 1);
    // A runner per suite, so the cold run leaves `//lib/f`'s at its own path.
    let env = [("BURI_TEST_BATCH_BYTES", "1"), LINKED];
    let args = ["test", "//..."];
    // The two runners share three units, which a run emits once.
    holds_exiting(
        &scratch,
        "a cold run",
        &args,
        &env,
        1,
        "suites built 2, objects compiled 5, objects restored 3, links 2, new executables launched 2, \
         test processes 2",
    );
    for k in 1..=3 {
        suite_asserting(&scratch, "e", k, k);
        holds_exiting(
            &scratch,
            &format!("edit {k}"),
            &args,
            &env,
            1,
            "suites built 1, suites restored 1, objects compiled 1, objects restored 3, links 1, \
             new executables launched 1, test processes 2",
        );
    }
}

/// A runner whose bytes an earlier run already started runs from that file, in
/// another repository or after `buri clean`, so macOS doesn't check it again.
/// Linux checks nothing and keeps no store, so there each runner is new.
#[test]
fn a_runner_an_earlier_run_started_is_not_a_new_executable() {
    let first = repo("counted-kept-first");
    let second = repo("counted-kept-second");
    let home = home_of(&first);
    let env = [("BURI_HOME", home.as_str()), LINKED];
    let args = ["test", "//..."];
    let cold = "suites built 3, objects compiled 6, links 1, test processes 3";
    let first_start = format!("{cold}, new executables launched 1");
    let again = if KEPT_BY_BYTES {
        cold
    } else {
        first_start.as_str()
    };
    holds_exiting(&first, "a cold run", &args, &env, 0, &first_start);
    holds_exiting(
        &second,
        "the same tree in another repository",
        &args,
        &env,
        0,
        again,
    );
    first.run(&["clean"]).ok();
    holds_exiting(&first, "a run after buri clean", &args, &env, 0, again);
}

/// Two runners, each with a failing suite that isn't its first: `server`
/// suites `a`, `d` and `e`, then `client` suites `b` and `c`, which may not
/// share one. `d` and `c` fail.
fn two_runners_failing(name: &str) -> Scratch {
    let scratch = Scratch::repo(name);
    scratch.write(
        "REPO.buri",
        "tag {\n  name: \"server\"\n  doc: \"runs on infrastructure we operate\"\n  \
         forbids { tags: [\"client\"] }\n}\n\n\
         tag {\n  name: \"client\"\n  doc: \"ships to a user's machine\"\n}\n",
    );
    let suites = [
        ("a", "server", 0),
        ("d", "server", 1),
        ("e", "server", 0),
        ("b", "client", 0),
        ("c", "client", 1),
    ];
    for (s, tag, want) in suites {
        scratch.write(
            &format!("lib/{s}/BUILD.buri"),
            &format!(
                "library {{\n    tags: [\"{tag}\"]\n    test {{\n        sources: [\"test/{s}.buri\"]\n    }}\n}}\n"
            ),
        );
        scratch.write(
            &format!("lib/{s}/lib.buri"),
            "export fn same(k: Int): Int {\n    k\n}\n",
        );
        suite_asserting(&scratch, s, 0, want);
    }
    scratch
}

/// Each step of [`failing_groups`]: what it changes, then the run.
enum Step {
    Edit(&'static str, u32, u32),
    Run(&'static str, &'static [&'static str]),
}

const ALL: &[&str] = &["//..."];
const FILTERED: &[&str] = &["//...", "--filter=d"];

const FAILING_GROUPS: [Step; 15] = [
    Step::Run("a cold run", ALL),
    Step::Run("a rerun", ALL),
    Step::Edit("e", 1, 1),
    Step::Run("an edit", ALL),
    Step::Edit("e", 2, 2),
    Step::Run("another edit", ALL),
    Step::Edit("e", 3, 4),
    Step::Run("an edit that fails", ALL),
    Step::Run("a rerun with three failing", ALL),
    Step::Edit("e", 4, 4),
    Step::Run("an edit that passes again", ALL),
    // `//lib/b` is the first suite in the runner that holds the failing `//lib/c`. A
    // value no earlier edit used, so its runner holds bytes no earlier run started.
    Step::Edit("b", 5, 5),
    Step::Run("an edit to a failing suite's runner-mate", ALL),
    Step::Run("a filtered run", FILTERED),
    Step::Run("the same filtered run", FILTERED),
];

/// Runs [`FAILING_GROUPS`] then a rerun, holding each run to its line of `want`.
fn failing_groups(scratch: &Scratch, extra: &[&str], env: &[(&str, &str)], want: [&str; 11]) {
    let mut want = want.into_iter();
    let runs = FAILING_GROUPS
        .iter()
        .chain([&Step::Run("a rerun after the filtered runs", ALL)]);
    for step in runs {
        match *step {
            Step::Edit(s, k, w) => suite_asserting(scratch, s, k, w),
            Step::Run(scenario, given) => {
                let args: Vec<&str> = ["test"].iter().chain(given).chain(extra).copied().collect();
                holds_exiting(
                    scratch,
                    scenario,
                    &args,
                    env,
                    1,
                    want.next().expect("a count per run"),
                );
            }
        }
    }
}

/// A failing suite's runner starts again on every run, and only a link is a new
/// executable: an edit launches one, a rerun or a whole run after a filtered
/// one none. The first edit's runner holds one suite where the cold run's held
/// three, which changes `core_testing_assert`'s object.
const NATIVE_FAILING: [&str; 11] = [
    // The two runners share three units, which a run emits once.
    "suites built 5, objects compiled 8, objects restored 3, links 2, new executables launched 2, \
     test processes 5",
    "suites reused 3, suites restored 2, test processes 2, files written 1",
    "suites built 1, suites reused 2, suites restored 2, objects compiled 2, objects restored 2, links 1, \
     new executables launched 1, test processes 3",
    "suites built 1, suites reused 2, suites restored 2, objects compiled 1, objects restored 3, links 1, \
     new executables launched 1, test processes 3",
    "suites built 1, suites reused 2, suites restored 2, objects compiled 1, objects restored 3, links 1, \
     new executables launched 1, test processes 3",
    "suites reused 2, suites restored 3, test processes 3, files written 1",
    "suites built 1, suites reused 2, suites restored 2, objects compiled 1, objects restored 3, links 1, \
     new executables launched 1, test processes 3",
    "suites built 1, suites reused 2, suites restored 2, objects compiled 1, objects restored 3, links 1, \
     new executables launched 1, test processes 3",
    "suites built 1, objects compiled 1, objects restored 3, links 1, new executables launched 1, test processes 1",
    "suites restored 1, test processes 1, files written 1",
    "suites reused 3, suites restored 2, test processes 2, files written 1",
];

const JAVASCRIPT_FAILING: [&str; 11] = [
    "suites built 5, test processes 5",
    "suites reused 3, suites restored 2, test processes 2, files written 0",
    "suites built 1, suites reused 2, suites restored 2, test processes 3, files written 2",
    "suites built 1, suites reused 2, suites restored 2, test processes 3, files written 2",
    "suites built 1, suites reused 2, suites restored 2, test processes 3, files written 3",
    "suites reused 2, suites restored 3, test processes 3, files written 0",
    "suites built 1, suites reused 2, suites restored 2, test processes 3, files written 2",
    "suites built 1, suites reused 2, suites restored 2, test processes 3, files written 2",
    "suites built 1, test processes 1, files written 3",
    "suites restored 1, test processes 1, files written 0",
    // `//lib/d`'s whole bundle again, where its filtered one was. A bundle has no launch check.
    "suites reused 3, suites restored 2, test processes 2, files written 1",
];

/// [`NATIVE_FAILING`], loaded: each link is an image, and only the cold run's
/// host is a new executable.
const LOADED_FAILING: [&str; 11] = [
    "suites built 5, objects compiled 8, objects restored 3, links 1, images linked 2, \
     new executables launched 1, test processes 5",
    "suites reused 3, suites restored 2, test processes 2, files written 1",
    "suites built 1, suites reused 2, suites restored 2, objects compiled 2, objects restored 2, images linked 1, \
     test processes 3",
    "suites built 1, suites reused 2, suites restored 2, objects compiled 1, objects restored 3, images linked 1, \
     test processes 3",
    "suites built 1, suites reused 2, suites restored 2, objects compiled 1, objects restored 3, images linked 1, \
     test processes 3",
    "suites reused 2, suites restored 3, test processes 3, files written 1",
    "suites built 1, suites reused 2, suites restored 2, objects compiled 1, objects restored 3, images linked 1, \
     test processes 3",
    "suites built 1, suites reused 2, suites restored 2, objects compiled 1, objects restored 3, images linked 1, \
     test processes 3",
    "suites built 1, objects compiled 1, objects restored 3, images linked 1, test processes 1",
    "suites restored 1, test processes 1, files written 1",
    "suites reused 3, suites restored 2, test processes 2, files written 1",
];

#[test]
fn a_native_failing_suites_runner_is_never_a_new_executable_again() {
    let want = if LOADED {
        LOADED_FAILING
    } else {
        NATIVE_FAILING
    };
    failing_groups(
        &two_runners_failing("counted-failing-groups"),
        &[],
        &[],
        want,
    );
}

/// The same, with every suite linking a runner, where suites load otherwise.
#[cfg_attr(
    not(all(target_os = "macos", target_arch = "aarch64")),
    ignore = "not run here: needs an arm64 macOS host"
)]
#[test]
fn a_native_linked_failing_suites_runner_is_never_a_new_executable_again() {
    failing_groups(
        &two_runners_failing("counted-failing-groups-linked"),
        &[],
        &[LINKED],
        NATIVE_FAILING,
    );
}

#[test]
fn a_native_release_failing_suites_runner_is_never_a_new_executable_again() {
    let scratch = two_runners_failing("counted-failing-groups-release");
    let first = scratch.run(&["test", "//lib/a", "--release"]);
    if first.stderr.contains("test-run-unavailable") {
        first.exits(1);
        return;
    }
    first.ok();
    std::fs::remove_dir_all(scratch.path(".buri")).unwrap();
    let want = NATIVE_FAILING.map(glued);
    failing_groups(
        &scratch,
        &["--release"],
        &[],
        want.each_ref().map(String::as_str),
    );
}

#[test]
fn a_javascript_failing_suites_bundle_is_written_only_when_it_changes() {
    failing_groups(
        &two_runners_failing("counted-failing-groups-js"),
        &["--output=js"],
        &[],
        JAVASCRIPT_FAILING,
    );
}

/// `fn <name>(k: Int): Int`, adding `k` times each of 1 to `terms`: about four
/// nodes of tree a term, which is what a batch's division measures code by.
fn sum_of(name: &str, terms: u32) -> String {
    let sum: Vec<String> = (1..=terms).map(|i| format!("k * {i}")).collect();
    format!(
        "export fn {name}(k: Int): Int {{\n    {}\n}}\n",
        sum.join(" + ")
    )
}

/// Three suites, one test each. `//lib/b` and `//lib/c` both reach
/// `//lib/shared`, twice the size of `//lib/a`'s own code or `//lib/c`'s.
fn sharing_two_of_three(name: &str) -> Scratch {
    let scratch = Scratch::repo(name);
    scratch.write(
        "lib/shared/BUILD.buri",
        "library {\n    visibility: [\"//lib/b\", \"//lib/c\"]\n}\n",
    );
    scratch.write("lib/shared/lib.buri", &sum_of("shared", 800));
    for s in ["a", "b", "c"] {
        let shares = s != "a";
        let dependencies = if shares {
            "    dependencies: [\"//lib/shared\"]\n"
        } else {
            ""
        };
        scratch.write(
            &format!("lib/{s}/BUILD.buri"),
            &format!(
                "library {{\n{dependencies}    test {{\n        sources: [\"test/{s}.buri\"]\n    }}\n}}\n"
            ),
        );
        let own = if s == "b" {
            "export fn own(k: Int): Int {\n    k\n}\n".to_string()
        } else {
            sum_of("own", 400)
        };
        let (import, body) = if shares {
            (
                "from \"//lib/shared\" import { shared };\n\n",
                "shared(k) + own(k)",
            )
        } else {
            ("", "own(k)")
        };
        scratch.write(
            &format!("lib/{s}/lib.buri"),
            &format!("{import}{own}\nexport fn {s}(k: Int): Int {{\n    {body}\n}}\n"),
        );
        scratch.write(
            &format!("lib/{s}/test/{s}.buri"),
            &format!(
                "from \"//lib/{s}\" import {{ {s} }};\nfrom \"core/testing/assert\" import * as assert;\n\n\
                 test \"{s}\" {{\n    assert.equal({s}(0), 0);\n}}\n"
            ),
        );
    }
    scratch
}

/// Suites that share code share a binary, whichever order they come in.
/// [`DIVIDING`] holds three of [`sharing_two_of_three`]'s pieces of code but
/// not four, so two binaries: `//lib/a` alone and the two that share. Taken in
/// label order, `//lib/a` and `//lib/b` would fill the first binary and leave
/// `//lib/c` a second one, compiling `//lib/shared` for both.
#[test]
fn suites_that_share_code_share_a_binary_whatever_their_order() {
    let scratch = sharing_two_of_three("counted-shared-grouped");
    // About 1,600 nodes of `//lib/shared`, 800 of each `own` that sums, and
    // 192 bytes a node: three suites' worth is 0.9 MB, four 1.2 MB.
    let env = [DIVIDING, LINKED];
    holds(
        &scratch,
        "a cold run",
        &["test", "//..."],
        &env,
        "suites built 3, objects compiled 10, objects restored 2, links 2, \
         new executables launched 2, test processes 3",
    );
}

/// Suites that paint into two packages' snapshot directories share one
/// binary, so the code both reach is compiled once.
#[test]
fn suites_that_paint_into_two_packages_compile_their_code_once() {
    let scratch = Scratch::repo("counted-painters-shared");
    for name in ["one", "two"] {
        scratch.write(
            &format!("lib/{name}/BUILD.buri"),
            &format!(
                "library {{\n  sources: []\n  test {{ sources: [\"test/{name}.buri\"] }}\n}}\n"
            ),
        );
        scratch.write(
            &format!("lib/{name}/lib.buri"),
            "// The package is its suite.\n",
        );
        scratch.write(
            &format!("lib/{name}/test/{name}.buri"),
            &format!(
                "from \"platform/effect\" import {{ Allocator, Ui }};\n\
                 from \"platform/effect/testing\" import {{ alloc, headless, snapshot }};\n\
                 from \"ui/node\" import * as ui;\n\
                 \ntest \"the panel\" {{\n  \
                   let ctx = context {{ Allocator: alloc(), Ui: headless() }};\n  \
                   snapshot(\n    ctx,\n    \"panel\",\n    \
                     ui.text({{ content: .Const(\"{name}\"), headingLevel: .None, styles: .Some([]) }}),\n    \
                     .Hover,\n    [],\n  );\n}}\n"
            ),
        );
    }
    holds(
        &scratch,
        "a recording run",
        &["test", "//...", "--update"],
        &[LINKED],
        "suites built 2, objects compiled 16, links 1, new executables launched 1, test processes 2",
    );
}

/// A batch's limit that divides [`sharing_two_of_three`]'s suites into two
/// binaries.
const DIVIDING: (&str, &str) = ("BURI_TEST_BATCH_BYTES", "1050000");

/// **A batch divided into binaries names no more functions than its binaries
/// hold.** A batch is planned on all of its suites' code, then each binary
/// compiles its own suites; the run names the functions those binaries
/// compile, as many as running each binary's suites on their own names.
#[test]
fn a_divided_batch_names_only_what_its_binaries_hold() {
    let named = |scratch: &Scratch, args: &[&str]| -> u64 {
        let home = home_of(scratch);
        let run = scratch.run_with_env(
            args,
            &[
                ("BURI_PROFILE", "1"),
                ("BURI_HOME", home.as_str()),
                DIVIDING,
                LINKED,
            ],
        );
        let run = run.ok();
        let line = run
            .stderr
            .lines()
            .find_map(|l| l.strip_prefix("functions named "))
            .unwrap_or_else(|| panic!("no functions named in:\n{}", run.stderr));
        line.trim().parse().unwrap()
    };
    let divided = named(
        &sharing_two_of_three("counted-divided-named"),
        &["test", "//..."],
    );
    let alone = named(
        &sharing_two_of_three("counted-alone-named"),
        &["test", "//lib/a"],
    );
    let shared = named(
        &sharing_two_of_three("counted-shared-named"),
        &["test", "//lib/b", "//lib/c"],
    );
    assert_eq!(divided, alone + shared);
}

/// **A suite whose tests were quick when they last ran runs in one process.**
///
/// A process costs more to start than a few short tests take, so `buri test`
/// starts another for a suite only when the times its tests took last run add
/// up to more than one process's share of work. The first run has no times and
/// may spread the suite over several processes. A rerun knows the suite is
/// short and runs it in one, on every backend that runs native tests.
#[test]
fn a_suite_of_short_tests_runs_in_one_process_once_timed() {
    let scratch = Scratch::repo("counted-short-suite");
    scratch.write(
        "lib/s/BUILD.buri",
        "library {\n    test {\n        sources: [\"test/s.buri\"]\n    }\n}\n",
    );
    scratch.write("lib/s/lib.buri", "export fn s(): Int {\n    42\n}\n");
    let tests: String = (0..24)
        .map(|n| {
            format!(
                "\ntest \"s answers {n}\" {{\n    assert.equal(s() + {n}, {});\n}}\n",
                42 + n
            )
        })
        .collect();
    scratch.write(
        "lib/s/test/s.buri",
        &format!(
            "from \"//lib/s\" import {{ s }};\nfrom \"core/testing/assert\" import * as assert;\n{tests}"
        ),
    );
    let home = home_of(&scratch);
    for extra in [&[][..], &["--release"][..]] {
        let args: Vec<&str> = ["test", "//lib/s", "--force", "--jobs=8"]
            .into_iter()
            .chain(extra.iter().copied())
            .collect();
        let env = [("BURI_PROFILE", "1"), ("BURI_HOME", home.as_str())];
        let first = scratch.run_with_env(&args, &env);
        if first.stderr.contains("test-run-unavailable") {
            continue;
        }
        first.ok().says("24 passed, 0 failed, 0 skipped");
        let again = scratch.run_with_env(&args, &env);
        again.ok().says("24 passed, 0 failed, 0 skipped");
        let processes = again
            .stderr
            .lines()
            .find_map(|l| l.strip_prefix("test processes "))
            .and_then(|n| n.trim().parse::<u64>().ok());
        assert_eq!(
            processes,
            Some(1),
            "a rerun of a short suite ({}) started more than one process:\n{}",
            args.join(" "),
            indent(&again.all())
        );
    }
}
