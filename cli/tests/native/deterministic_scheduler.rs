//! Deterministic single-threaded cooperative task scheduler (`TestTasks.interleaved`)
//! end-to-end tests.

use std::path::Path;
use std::process::Command;

fn workspace(name: &str) -> crate::sweep::Owned {
    crate::sweep::owned("native-det-sched", name)
}

fn write(at: &Path, body: &str) {
    if let Some(dir) = at.parent() {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(at, body).unwrap();
}

fn setup_repo(name: &str, test_source: &str) -> crate::sweep::Owned {
    let repo = workspace(name);
    write(&repo.join("REPO.buri"), "");
    write(
        &repo.join("sched/BUILD.buri"),
        "library {\n    sources: [\"sched.buri\"]\n\n    test {\n        \
         sources: [\"test/sched_test.buri\"]\n    }\n}\n",
    );
    write(
        &repo.join("sched/lib.buri"),
        "export fn dummy(): Int { 0 }\n",
    );
    write(
        &repo.join("sched/sched.buri"),
        "export fn dummy(): Int { 0 }\n",
    );
    write(&repo.join("sched/test/sched_test.buri"), test_source);
    repo
}

#[test]
fn deterministic_scheduler_core_features() {
    let test_source = r#"
from "core/fs" import { FileSystemRead, FileSystemWrite, readText, writeText };
from "core/path" import * as path;
from "core/str" import * as str;
from "core/tasks" import * as tasks;
from "core/testing/assert" import * as assert;
from "core/time" import * as time;
from "platform/effect" import { Allocator, Clock, Tasks };
from "platform/effect/testing" import {
    alloc, clock, fs, parseSchedule, recorder, Schedule, SchedulingPoint, tasks as testTasks,
};

fn findTaskChoice(point: SchedulingPoint, want: Int, i: Int): Int {
    match (point.choices.get(i)) {
        .None => 0,
        .Some(choice) => if (choice.taskId == want) { i } else { findTaskChoice(point, want, i + 1) },
    }
}

fn pickTask(point: SchedulingPoint, want: Int): Int {
    findTaskChoice(point, want, 0)
}

fn runSeededCounter(seed: Int): (Str, Schedule) {
    let sched = testTasks().interleaved().seed(seed);
    let disk = fs().files([("count.txt", "0")]);
    let ctx = context {
        Allocator: alloc(),
        Clock: clock(),
        FileSystemRead: disk,
        FileSystemWrite: disk,
        Tasks: sched,
    };
    let file = path.of(ctx, "count.txt");
    let _ = tasks.parallel(ctx, [1, 2], fn(c, _i, delta) => {
        let cur = readText(c, file).withDefault("0");
        let next = if (cur == "0") {
            str.format(c, "${delta}")
        } else {
            str.format(c, "${cur}+${delta}")
        };
        let _ = writeText(c, file, next).ignore();
        next
    });
    (disk.read("count.txt").withDefault(""), sched.schedule())
}

test "seeded interleaving is reproducible and captures a replayable schedule" {
    let first = runSeededCounter(42);
    let second = runSeededCounter(42);
    assert.equal(first.0, second.0);
    assert.equal(first.1, second.1);

    // Replay the captured schedule strictly and verify identical result and schedule.
    let sched = testTasks().interleaved().replay(first.1);
    let disk = fs().files([("count.txt", "0")]);
    let ctx = context {
        Allocator: alloc(),
        Clock: clock(),
        FileSystemRead: disk,
        FileSystemWrite: disk,
        Tasks: sched,
    };
    let file = path.of(ctx, "count.txt");
    let _ = tasks.parallel(ctx, [1, 2], fn(c, _i, delta) => {
        let cur = readText(c, file).withDefault("0");
        let next = if (cur == "0") {
            str.format(c, "${delta}")
        } else {
            str.format(c, "${cur}+${delta}")
        };
        let _ = writeText(c, file, next).ignore();
        next
    });
    assert.equal(disk.read("count.txt").withDefault(""), first.0);
    assert.equal(sched.schedule(), first.1);
}

test "checkpoint yields at pure state transitions and custom choose controls interleaving" {
    let log = recorder();
    let sched = testTasks().interleaved().choose(fn(point) => {
        match (point.kind) {
            .TaskStart => pickTask(point, 0),
            .Checkpoint("mid") => if (point.current == 0) {
                pickTask(point, 1)
            } else {
                pickTask(point, 0)
            },
            _ => 0,
        }
    });
    let ctx = context {
        Allocator: alloc(),
        Tasks: sched,
    };
    let _ = tasks.parallel(ctx, ["a", "b"], fn(c, _i, tag) => {
        log.record(str.format(c, "${tag}-1"));
        let _ = tasks.checkpoint(c, "mid");
        log.record(str.format(c, "${tag}-2"));
        0
    });
    assert.equal(log.recorded(), ["a-1", "b-1", "a-2", "b-2"]);
}

test "scope and spawn interleave body and worker tasks cooperatively" {
    let log = recorder();
    let sched = testTasks().interleaved().choose(fn(point) => {
        match (point.kind) {
            .Checkpoint("body-after-spawn") => pickTask(point, 1),
            _ => 0,
        }
    });
    let ctx = context {
        Allocator: alloc(),
        Tasks: sched,
    };
    let answer = tasks.scope(ctx, fn(c, here) => {
        log.record("body-start");
        let _ = tasks.spawn(c, here, fn(c2) => {
            log.record("worker-1");
            let _ = tasks.checkpoint(c2, "worker-mid");
            log.record("worker-2");
            ()
        });
        let _ = tasks.checkpoint(c, "body-after-spawn");
        log.record("body-end");
        42
    });
    assert.equal(answer, 42);
    assert.equal(log.recorded().length(), 4);
}

test "virtual time advances for after timers and sleep without wall clock delay" {
    let log = recorder();
    let clk = clock();
    let sched = testTasks().interleaved().seed(7);
    let ctx = context {
        Allocator: alloc(),
        Clock: clk,
        Tasks: sched,
    };
    let _ = tasks.parallel(ctx, [0, 1], fn(c, i, _x) => {
        if (i == 0) {
            let cancelled = tasks.after(c, time.milliseconds(20), fn(_c2) => {
                log.record("cancelled");
                ()
            });
            let _ = tasks.after(c, time.milliseconds(50), fn(_c2) => {
                log.record("timer-50");
                ()
            });
            tasks.cancel(c, cancelled);
            let _ = time.sleep(c, time.milliseconds(100));
            log.record("sleep-100");
            0
        } else {
            let _ = time.sleep(c, time.milliseconds(30));
            log.record("sleep-30");
            0
        }
    });
    assert.equal(log.recorded(), ["sleep-30", "timer-50", "sleep-100"]);
}

test "parseSchedule validates canonical schedule syntax" {
    assert.equal(parseSchedule("").isOk(), true);
    assert.equal(
        parseSchedule("TaskStart#0@0;Checkpoint(after-lease-check)#0@1;TaskExit#1@0").isOk(),
        true,
    );
    assert.equal(parseSchedule("NotAKind#0@0").isErr(), true);
    assert.equal(parseSchedule("TaskStart#0").isErr(), true);
}
"#;
    let repo = setup_repo("core", test_source);
    for (backend, flags) in crate::e2e::build_modes() {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_buri"));
        cmd.current_dir(&repo)
            .arg("test")
            .args(flags)
            .arg("//sched");
        let ran = crate::shared::ran_command(crate::shared::heap_checked(&mut cmd));
        assert!(
            ran.status == 0 && ran.stdout.contains("5 passed, 0 failed"),
            "{backend}: deterministic scheduler suite failed:\nstdout:\n{}\nstderr:\n{}",
            ran.stdout,
            ran.stderr
        );
    }
}

#[test]
fn replay_rejects_divergent_schedule() {
    let test_source = r#"
from "core/tasks" import * as tasks;
from "platform/effect" import { Allocator, Tasks };
from "platform/effect/testing" import { alloc, parseSchedule, tasks as testTasks };

test "replay rejects mismatch" {
    match (parseSchedule("TaskStart#0@0;Checkpoint(wrong-label)#0@1;TaskExit#1@0")) {
        .Err(_) => (),
        .Ok(wrong) => {
            let sched = testTasks().interleaved().replay(wrong);
            let ctx = context { Allocator: alloc(), Tasks: sched };
            let _ = tasks.parallel(ctx, [0, 1], fn(c, _i, _x) => {
                let _ = tasks.checkpoint(c, "actual-label");
                0
            });
            ()
        },
    }
}
"#;
    let repo = setup_repo("replay-mismatch", test_source);
    for (backend, flags) in crate::e2e::build_modes() {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_buri"));
        cmd.current_dir(&repo)
            .arg("test")
            .args(flags)
            .arg("//sched");
        let ran = crate::shared::ran_command(crate::shared::heap_checked(&mut cmd));
        assert_ne!(
            ran.status, 0,
            "{backend}: expected replay mismatch to fail:\nstdout:\n{}\nstderr:\n{}",
            ran.stdout, ran.stderr
        );
        let combined = format!("{}\n{}", ran.stdout, ran.stderr);
        assert!(
            combined.contains("schedule replay diverged"),
            "{backend}: expected clear mismatch diagnostic, got:\n{combined}"
        );
    }
}

#[test]
fn replay_rejects_unconsumed_entries() {
    let test_source = r#"
from "core/tasks" import * as tasks;
from "platform/effect" import { Allocator, Tasks };
from "platform/effect/testing" import { alloc, parseSchedule, tasks as testTasks };

test "replay rejects unconsumed entries" {
    match (parseSchedule("TaskStart#0@0;TaskExit#0@1;Checkpoint(extra)#1@0")) {
        .Err(_) => (),
        .Ok(extra) => {
            let sched = testTasks().interleaved().replay(extra);
            let ctx = context { Allocator: alloc(), Tasks: sched };
            let _ = tasks.parallel(ctx, [0, 1], fn(_c, _i, x) => x);
            ()
        },
    }
}
"#;
    let repo = setup_repo("replay-unconsumed", test_source);
    for (backend, flags) in crate::e2e::build_modes() {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_buri"));
        cmd.current_dir(&repo)
            .arg("test")
            .args(flags)
            .arg("//sched");
        let ran = crate::shared::ran_command(crate::shared::heap_checked(&mut cmd));
        assert_ne!(
            ran.status, 0,
            "{backend}: expected unconsumed entries to fail:\nstdout:\n{}\nstderr:\n{}",
            ran.stdout, ran.stderr
        );
        let combined = format!("{}\n{}", ran.stdout, ran.stderr);
        assert!(
            combined.contains("unconsumed entries"),
            "{backend}: expected unconsumed entries diagnostic, got:\n{combined}"
        );
    }
}

#[test]
fn interleaved_fails_with_unsupported_error_on_js() {
    let test_source = r#"
from "core/tasks" import * as tasks;
from "platform/effect" import { Allocator, Tasks };
from "platform/effect/testing" import { alloc, tasks as testTasks };

test "interleaved fails on js" {
    let sched = testTasks().interleaved();
    let ctx = context { Allocator: alloc(), Tasks: sched };
    let _ = tasks.parallel(ctx, [0, 1], fn(_c, _i, x) => x);
}
"#;
    let repo = setup_repo("js-unsupported", test_source);
    let engine = crate::shared::js_engine();
    if engine.is_empty() {
        return;
    }
    let ran = crate::shared::ran_command(
        Command::new(env!("CARGO_BIN_EXE_buri"))
            .current_dir(&repo)
            .env("BURI_JS", engine)
            .args(["test", "--output=js", "//sched"]),
    );
    assert_ne!(
        ran.status, 0,
        "expected JS target to fail on interleaved():\nstdout:\n{}\nstderr:\n{}",
        ran.stdout, ran.stderr
    );
    let combined = format!("{}\n{}", ran.stdout, ran.stderr);
    assert!(
        combined.contains("not supported on JavaScript"),
        "expected clear JS unsupported error, got:\n{combined}"
    );
}
