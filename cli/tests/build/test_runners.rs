//! What `buri test` says when a native test process misbehaves: fails the heap
//! check, never starts, dies after its last block, writes lines that aren't
//! the protocol's, or reports a block it wasn't running.
//!
//! Each process starts under a shell script named in `BURI_TEST_RUNNER`, which
//! stands in for a broken test binary. Each scenario runs a suite with a
//! timeout, which runs its blocks one process at a time, and one without.
#![cfg(unix)]
use crate::harness::*;

const ONE: &str = "export fn one(): Int {\n    1\n}\n";

/// `first` is the longer test, so a process is handed it first and `second`
/// after it, in the order they're declared.
const TWO_TESTS: &str = "from \"core/testing/assert\" import * as assert;\n\n\
     test \"first\" {\n    assert.equal(1 + 1, 2);\n}\n\n\
     test \"second\" {\n    assert.isTrue(true);\n}\n";

/// `//lib/a`, a plain suite, and `//lib/t`, one with a timeout.
fn suites(name: &str) -> Scratch {
    let scratch = Scratch::repo(name);
    for (package, extra) in [("a", ""), ("t", "        timeout_seconds: 600\n")] {
        scratch.write(
            &format!("lib/{package}/BUILD.buri"),
            &format!(
                "library {{\n    test {{\n        sources: [\"test/t.buri\"]\n{extra}    }}\n}}\n"
            ),
        );
        scratch.write(&format!("lib/{package}/lib.buri"), ONE);
        scratch.write(&format!("lib/{package}/test/t.buri"), TWO_TESTS);
    }
    scratch
}

/// Runs each suite under `runner`, and checks each run with `check`.
fn under(scratch: &Scratch, runner: &str, check: impl Fn(&Run, &str)) {
    for suite in ["//lib/a", "//lib/t"] {
        let run = scratch.run_with_env(
            &["test", suite, "--force"],
            &[("BURI_TEST_RUNNER", runner), LINKED],
        );
        check(&run, suite);
    }
}

fn script(scratch: &Scratch, name: &str, body: &str) -> String {
    scratch
        .write_executable(name, &format!("#!/bin/sh\n{body}"))
        .display()
        .to_string()
}

/// A binary that exits with the heap check's status fails its suite, though
/// it said nothing.
///
/// Silent, because the harness fails any run that prints the check's own
/// failure line ([`Run::heap_ok`]).
#[test]
fn a_test_binary_that_fails_the_heap_check_fails_its_suite() {
    let scratch = suites("runners-heap");
    let runner = script(&scratch, "leaks", "\"$@\"\nexit 97\n");
    under(&scratch, &runner, |run, suite| {
        run.exits(1)
            .says(&format!(
                "error: the test binary for {suite} failed the heap check: \
                 the test binary exited with the heap-check status and said nothing"
            ))
            .says("this is a toolchain bug")
            .says("0 passed, 0 failed, 0 skipped, 1 failed to run");
    });
}

/// A binary whose heap check passed prints the check's receipt, and its
/// suite passes.
#[test]
fn a_test_binary_heap_receipt_is_printed() {
    let scratch = suites("runners-receipt");
    let runner = script(
        &scratch,
        "receipt",
        "\"$@\"\nstatus=$?\necho 'buri heap check: ok (allocated=1 live=0)' >&2\nexit $status\n",
    );
    under(&scratch, &runner, |run, _| {
        run.ok()
            .says("buri heap check: ok (allocated=1 live=0)")
            .says("2 passed, 0 failed, 0 skipped");
    });
}

/// A binary that ends before it starts says what stopped it.
#[test]
fn a_test_binary_that_never_starts_says_why() {
    let scratch = suites("runners-no-start");
    let runner = script(
        &scratch,
        "refused",
        "echo 'the loader refused it' >&2\nexit 1\n",
    );
    under(&scratch, &runner, |run, suite| {
        run.exits(1)
            .says(&format!(
                "error: the test binary for {suite} could not start: the loader refused it"
            ))
            .says("0 passed, 0 failed, 0 skipped, 1 failed to run");
    });
}

/// A binary that fails after its last block fails its suite, though every
/// block passed.
#[test]
fn a_test_binary_that_dies_after_its_blocks_fails_its_suite() {
    let scratch = suites("runners-died");
    let runner = script(&scratch, "died", "\"$@\"\necho '{\"left\":1}'\nexit 3\n");
    under(&scratch, &runner, |run, suite| {
        run.exits(1)
            .says(&format!(
                "error: the test binary for {suite} ran every block and then died: the run exited 3"
            ))
            .says("0 passed, 0 failed, 0 skipped, 1 failed to run");
    });
}

/// A binary that takes a block and exits 0 without reporting it has given no
/// result for the test, which is not a pass.
#[test]
fn a_test_binary_that_exits_without_reporting_a_block_fails_its_suite() {
    let scratch = suites("runners-silent");
    // Starts, takes a block where it is asked for one, and says nothing more.
    let runner = script(
        &scratch,
        "silent",
        "echo '{\"started\":1}'\n\
         if [ \"$BURI_TEST_PULL\" = 1 ]; then\n  \
           echo '{\"next\":1}'\n  read block\n\
         fi\n\
         exit 0\n",
    );
    under(&scratch, &runner, |run, suite| {
        run.exits(1)
            .says(&format!(
                "error: the test binary for {suite} gave no result for \"first\", \"second\""
            ))
            .says("0 passed, 0 failed, 0 skipped, 1 failed to run");
    });
}

/// A binary that reports some of its blocks and exits 0 has given no result
/// for the rest, though the ones it reported passed.
#[test]
fn a_test_binary_that_exits_after_reporting_some_blocks_fails_its_suite() {
    let scratch = suites("runners-partial");
    // Reports the first block only: the second is taken and dropped.
    let runner = script(
        &scratch,
        "partial",
        "echo '{\"started\":1}'\n\
         if [ \"$BURI_TEST_PULL\" = 1 ]; then\n  \
           echo '{\"next\":1}'\n  read block\n  \
           if [ \"$block\" = 0 ]; then\n    \
             echo '{\"i\":0,\"left\":1}'\n    \
             echo '{\"next\":1}'\n    read block\n  \
           fi\n\
         else\n  \
           echo '{\"i\":0,\"left\":1}'\n\
         fi\n\
         exit 0\n",
    );
    under(&scratch, &runner, |run, suite| {
        run.exits(1)
            .says(&format!(
                "error: the test binary for {suite} gave no result for \"second\""
            ))
            .says("0 passed, 0 failed, 0 skipped, 1 failed to run");
    });
}

/// A binary that asks for another block before reporting the one it holds has
/// given no result for the one it held.
#[test]
fn a_test_binary_that_hands_a_block_back_unreported_fails_its_suite() {
    let scratch = suites("runners-handed-back");
    let runner = script(
        &scratch,
        "handed-back",
        "echo '{\"started\":1}'\n\
         if [ \"$BURI_TEST_PULL\" = 1 ]; then\n  \
           echo '{\"next\":1}'\n  read block\n  \
           echo '{\"next\":1}'\n  read block\n\
         fi\n\
         exit 0\n",
    );
    under(&scratch, &runner, |run, suite| {
        run.exits(1)
            .says(&format!(
                "error: the test binary for {suite} gave no result for \"first\", \"second\""
            ))
            .says("0 passed, 0 failed, 0 skipped, 1 failed to run");
    });
}

/// A binary that exits 0 without ever asking for a block ran none.
#[test]
fn a_test_binary_that_exits_without_asking_for_a_block_fails_its_suite() {
    let scratch = suites("runners-never-asks");
    let runner = script(&scratch, "never-asks", "echo '{\"started\":1}'\nexit 0\n");
    under(&scratch, &runner, |run, suite| {
        run.exits(1)
            .says(&format!(
                "error: the test binary for {suite} gave no result for \"first\", \"second\""
            ))
            .says("0 passed, 0 failed, 0 skipped, 1 failed to run");
    });
}

/// A binary that starts and dies before it asks for a block fails the first
/// block with how it died.
#[test]
fn a_test_binary_that_dies_before_asking_for_a_block_fails_the_first() {
    let scratch = suites("runners-dies-unasked");
    let runner = script(&scratch, "dies-unasked", "echo '{\"started\":1}'\nexit 6\n");
    under(&scratch, &runner, |run, suite| {
        run.exits(1)
            .says(&format!("FAIL {suite}  test/t.buri  \"first\""))
            .says("  the run exited 6");
    });
}

/// Lines that aren't the protocol's, and a block reported that the binary
/// wasn't running, are passed over.
#[test]
fn a_test_binary_stray_lines_are_passed_over() {
    let scratch = suites("runners-stray");
    let runner = script(
        &scratch,
        "stray",
        "\"$@\" | awk 'BEGIN { print \"{\\\"left\\\":1}\"; print \"{\\\"other\\\":1}\"; fflush() }\n\
         { print; if ($0 ~ /\"next\"/) print \"{\\\"i\\\":99,\\\"left\\\":1}\"; fflush() }'\n",
    );
    under(&scratch, &runner, |run, _| {
        run.ok().says("2 passed, 0 failed, 0 skipped");
    });
}

/// A failure reported for a block the binary wasn't running is the block it
/// was running failing, with the run's exit status as its message.
#[test]
fn a_test_binary_failure_elsewhere_fails_the_block_it_was_running() {
    let scratch = suites("runners-elsewhere");
    // Stands in for the binary: runs the first block, then reports a failure
    // in a block it was never handed, and dies.
    let runner = script(
        &scratch,
        "elsewhere",
        "echo '{\"started\":1}'\n\
         if [ \"$BURI_TEST_PULL\" = 1 ]; then\n  \
           echo '{\"next\":1}'\n  read block\n  \
           echo \"{\\\"i\\\":$block,\\\"left\\\":1}\"\n  \
           echo '{\"next\":1}'\n  read block\n\
         else\n  \
           echo \"{\\\"i\\\":$BURI_TEST_FROM,\\\"left\\\":1}\"\n\
         fi\n\
         echo '{\"i\":99,\"message\":\"elsewhere\"}'\nexit 5\n",
    );
    // One job, so the one process is handed both blocks.
    for suite in ["//lib/a", "//lib/t"] {
        let run = scratch.run_with_env(
            &["test", suite, "--force", "--jobs=1"],
            &[("BURI_TEST_RUNNER", &runner), LINKED],
        );
        run.exits(1)
            .says(&format!("FAIL {suite}  test/t.buri  \"second\""))
            .says("  the run exited 5")
            .says("test/t.buri:7:1")
            .says("1 passed, 1 failed, 0 skipped");
    }
}

/// A runner that isn't there, or can't be run, fails each suite with why.
#[test]
fn a_test_runner_that_cannot_run_fails_each_suite() {
    let scratch = suites("runners-cannot-run");
    under(&scratch, "/nonexistent/tool", |run, _| {
        run.exits(1)
            .says("cannot run the test binary: ")
            .says("is not on PATH")
            .says("0 passed, 0 failed, 0 skipped, 1 failed to run");
    });
    let plain = scratch
        .write("plain", "not a program\n")
        .display()
        .to_string();
    under(&scratch, &plain, |run, _| {
        run.exits(1)
            .says("cannot run the test binary: ")
            .says("Permission denied")
            .says("0 passed, 0 failed, 0 skipped, 1 failed to run");
    });
}

/// A suite that didn't build and one whose binary failed while running are
/// counted apart.
#[test]
fn a_summary_counts_a_suite_that_failed_to_build_apart_from_one_that_failed_to_run() {
    let scratch = suites("runners-mixed");
    scratch.write(
        "lib/broken/BUILD.buri",
        "library {\n    test {\n        sources: [\"test/t.buri\"]\n    }\n}\n",
    );
    scratch.write("lib/broken/lib.buri", ONE);
    scratch.write(
        "lib/broken/test/t.buri",
        "from \"core/testing/assert\" import * as assert;\n\n\
         test \"bad\" {\n    assert.isTrue(missing);\n}\n",
    );
    let runner = script(&scratch, "leaks", "\"$@\"\nexit 97\n");
    let run = scratch.run_with_env(
        &["test", "//lib/a", "//lib/t", "//lib/broken", "--force"],
        &[("BURI_TEST_RUNNER", &runner), LINKED],
    );
    run.exits(1)
        .says("0 passed, 0 failed, 0 skipped, 1 failed to compile, 2 failed to run");
}

/// A runner that only waits on the processes it starts never lets more test
/// processes run at once than `--jobs`, though the runner itself is never
/// runnable. Each runner adds itself to a directory, writes how many are
/// there, and waits on a busy child as well as the test binary, longer than
/// the second after which a test that waits on nothing lets another start.
#[test]
fn a_waiting_runner_never_runs_more_test_processes_than_jobs() {
    let scratch = suites("runners-waiting");
    scratch.write(
        "lib/b/BUILD.buri",
        "library {\n    test {\n        sources: [\"test/t.buri\"]\n    }\n}\n",
    );
    scratch.write("lib/b/lib.buri", ONE);
    scratch.write("lib/b/test/t.buri", TWO_TESTS);
    let running = scratch.path("running");
    let counts = scratch.path("counts");
    let runner = script(
        &scratch,
        "waiting",
        &format!(
            "dir='{}'\nmkdir -p \"$dir\"\n: > \"$dir/$$\"\n\
             count() {{ set -- \"$dir\"/*; echo $#; }}\ncount >> '{}'\n\
             sh -c 'i=0; while [ $i -lt 500000 ]; do i=$((i+1)); done' &\n\
             \"$@\"\nstatus=$?\nwait\nrm \"$dir/$$\"\nexit $status\n",
            running.display(),
            counts.display()
        ),
    );
    scratch
        .run_with_env(
            &["test", "//...", "--force", "--jobs=2"],
            &[("BURI_TEST_RUNNER", &runner), LINKED],
        )
        .ok()
        .says("6 passed, 0 failed, 0 skipped");
    let counts = std::fs::read_to_string(&counts).expect("the runner wrote its counts");
    let most = counts
        .lines()
        .filter_map(|n| n.trim().parse::<u32>().ok())
        .max();
    assert!(
        most.is_some_and(|most| most <= 2),
        "test processes running at once:\n{counts}"
    );
}
