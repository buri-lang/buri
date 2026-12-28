//! Actor contention points under `TestTasks.interleaved()` end-to-end tests (#5).

use std::path::Path;
use std::process::Command;

fn workspace(name: &str) -> crate::sweep::Owned {
    crate::sweep::owned("native-actor-contention", name)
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
        &repo.join("act/BUILD.buri"),
        "library {\n    sources: [\"act.buri\"]\n\n    test {\n        \
         sources: [\"test/act_test.buri\"]\n    }\n}\n",
    );
    write(&repo.join("act/lib.buri"), "export fn dummy(): Int { 0 }\n");
    write(&repo.join("act/act.buri"), "export fn dummy(): Int { 0 }\n");
    write(&repo.join("act/test/act_test.buri"), test_source);
    repo
}

#[test]
fn actor_contention_e2e_suite() {
    let test_source = r#"
from "core/actor" import * as actor;
from "core/actor" import { Actor, Address, SendError, Stepped };
from "core/fs" import { FileSystemRead, readText };
from "core/list" import * as list;
from "core/path" import * as path;
from "core/tasks" import * as tasks;
from "core/testing/assert" import * as assert;
from "core/time" import * as time;
from "platform/effect" import { Allocator, Clock, Tasks };
from "platform/effect/testing" import {
    alloc, clock, fs, recorder, Recorder, Schedule, SchedulingPoint, tasks as testTasks,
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

enum CacheMsg {
    Load,
    Get,
}

test "stop enters the actor lock queue ahead of a second sender during a mid-step read" {
    let log = recorder();
    let sched = testTasks().interleaved().choose(fn(point) => {
        match (point.kind) {
            .TaskStart => pickTask(point, 0),
            // Task 0 paused inside `step` on `readFile`; let task 1 (`stop`) reach the lock queue first.
            .EffectBefore("readFile") => pickTask(point, 1),
            // Once task 1 reaches `ActorCloseEnter`, let task 1 enqueue on `baton`.
            .ActorCloseEnter(_actorId) => pickTask(point, 1),
            _ => 0,
        }
    });
    let ctx = context {
        Allocator: alloc(),
        Clock: clock(),
        FileSystemRead: fs().files([("price.txt", "100")]),
        Tasks: sched,
    };

    let priceFile = path.of(ctx, "price.txt");
    let cache = actor.start(ctx, Actor {
        state: "",
        step: fn(c, s, msg: CacheMsg) => match (msg) {
            .Load => {
                let p = readText(c, priceFile).withDefault("0");
                log.record("loaded");
                Stepped { state: p, answer: p }
            },
            .Get => Stepped { state: s, answer: s },
        },
        onStop: .Some(fn(_c, _s) => {
            log.record("onStop");
            ()
        }),
    });

    let outcomes = tasks.parallel(ctx, [0, 1, 2], fn(c, i, _item) => {
        match (i) {
            0 => cache.sendMessage(c, .Load).map(fn(_v) => "loaded"),
            1 => cache.stop(c).map(fn(_v) => "stopped").mapErr(fn(_e) => SendError.Stopped),
            _ => cache.sendMessage(c, .Get).map(fn(_v) => "got"),
        }
    });

    assert.equal(outcomes, [.Ok("loaded"), .Ok("stopped"), .Err(.Stopped)]);
    assert.equal(log.recorded(), ["loaded", "onStop"]);

    // Exact Schedule replay produces the identical outcomes and schedule.
    let saved: Schedule = sched.schedule();
    let replaySched = testTasks().interleaved().replay(saved);
    let replayCtx = context {
        Allocator: alloc(),
        Clock: clock(),
        FileSystemRead: fs().files([("price.txt", "100")]),
        Tasks: replaySched,
    };
    let replayFile = path.of(replayCtx, "price.txt");
    let replayCache = actor.start(replayCtx, Actor {
        state: "",
        step: fn(c, s, msg: CacheMsg) => match (msg) {
            .Load => {
                let p = readText(c, replayFile).withDefault("0");
                Stepped { state: p, answer: p }
            },
            .Get => Stepped { state: s, answer: s },
        },
        onStop: .None,
    });
    let replayed = tasks.parallel(replayCtx, [0, 1, 2], fn(c, i, _item) => {
        match (i) {
            0 => replayCache.sendMessage(c, .Load).map(fn(_v) => "loaded"),
            1 => replayCache.stop(c).map(fn(_v) => "stopped").mapErr(fn(_e) => SendError.Stopped),
            _ => replayCache.sendMessage(c, .Get).map(fn(_v) => "got"),
        }
    });
    assert.equal(replayed, [.Ok("loaded"), .Ok("stopped"), .Err(.Stopped)]);
    assert.equal(replaySched.schedule(), saved);
}

test "pausing mid-step on checkpoint lets another task run before step finishes" {
    let log = recorder();
    let sched = testTasks().interleaved().choose(fn(point) => {
        match (point.kind) {
            .TaskStart => pickTask(point, 0),
            .Checkpoint("mid-step") => pickTask(point, 1),
            _ => 0,
        }
    });
    let ctx = context {
        Allocator: alloc(),
        Tasks: sched,
    };

    let worker = actor.start(ctx, Actor {
        state: 0,
        step: fn(c, s, n: Int) => {
            log.record("step-enter");
            let _ = tasks.checkpoint(c, "mid-step");
            log.record("step-exit");
            Stepped { state: s + n, answer: s + n }
        },
        onStop: .None,
    });

    let results = tasks.parallel(ctx, [0, 1], fn(c, i, _x) => {
        if (i == 0) {
            worker.sendMessage(c, 10).withDefault(-1)
        } else {
            log.record("peer-ran");
            0
        }
    });

    assert.equal(results, [10, 0]);
    assert.equal(log.recorded(), ["step-enter", "peer-ran", "step-exit"]);
}

enum SelfMsg<C> {
    SendTo(Address<C, Int, SelfMsg<C>, Result<Int, SendError>>),
    Ping,
}

fn makeSelfActor<C: Allocator + Tasks>(log: Recorder): Actor<C, Int, SelfMsg<C>, Result<Int, SendError>> {
    Actor {
        state: 0,
        step: fn(c, s, msg) => match (msg) {
            .SendTo(me) => {
                let selfRes = me.sendMessage(c, .Ping);
                log.record("outer-done");
                Stepped { state: s + 1, answer: selfRes.map(fn(_v) => 1) }
            },
            .Ping => {
                log.record("ping-ran");
                Stepped { state: s + 10, answer: .Ok(s + 10) }
            },
        },
        onStop: .None,
    }
}

test "self-send from inside own step returns WouldDeadlock and leaves message queued" {
    let sched = testTasks().interleaved().seed(1);
    let ctx = context {
        Allocator: alloc(),
        Tasks: sched,
    };

    let log = recorder();
    let selfActor = actor.start(ctx, makeSelfActor(log));

    let results = tasks.parallel(ctx, [0], fn(c, _i, _x) => {
        selfActor.sendMessage(c, .SendTo(selfActor))
    });

    assert.equal(results, [.Ok(.Err(.WouldDeadlock))]);
    assert.equal(log.recorded(), ["outer-done", "ping-ran"]);
}

test "virtual-time 30s timeout triggers TimedOut without wall-clock delay" {
    let sched = testTasks().interleaved().choose(fn(point) => {
        match (point.kind) {
            .TaskStart => pickTask(point, 0),
            .EffectBefore("sleepMilliseconds") => pickTask(point, 1),
            _ => 0,
        }
    });
    let ctx = context {
        Allocator: alloc(),
        Clock: clock(),
        Tasks: sched,
    };

    let slow = actor.start(ctx, Actor {
        state: 0,
        step: fn(c, s, n: Int) => {
            if (n == 0) {
                let _ = time.sleep(c, time.milliseconds(35000));
                Stepped { state: s + 1, answer: 1 }
            } else {
                Stepped { state: s + 1, answer: 2 }
            }
        },
        onStop: .None,
    });

    let outcomes = tasks.parallel(ctx, [0, 1], fn(c, i, _x) => {
        slow.sendMessage(c, i)
    });

    assert.equal(outcomes, [.Ok(1), .Err(.TimedOut)]);
}

test "mailbox capacity contention waits on room FIFO queue and drains all 66 messages" {
    let sched = testTasks().interleaved().choose(fn(point) => {
        match (point.kind) {
            .TaskStart => pickTask(point, 0),
            // Pause task 0 on its checkpoint so all 65 other tasks fill the 64-slot mailbox
            // and the 65th contends on `Mailbox.room`.
            .Checkpoint("hold-baton") => point.choices.length() - 1,
            _ => 0,
        }
    });
    let ctx = context {
        Allocator: alloc(),
        Tasks: sched,
    };

    let counter = actor.start(ctx, Actor {
        state: 0,
        step: fn(c, s, n: Int) => {
            if (n == 0) {
                let _ = tasks.checkpoint(c, "hold-baton");
                Stepped { state: s + 1, answer: s + 1 }
            } else {
                Stepped { state: s + 1, answer: s + 1 }
            }
        },
        onStop: .None,
    });

    let indices = list.range(ctx, 0, 66);
    let results = tasks.parallel(ctx, indices, fn(c, i, _x) => {
        counter.sendMessage(c, i).isOk()
    });
    let okCount = results.count(fn(ok) => ok);
    assert.equal(okCount, 66);
}
"#;
    let repo = setup_repo("contention", test_source);
    for (backend, flags) in crate::e2e::build_modes() {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_buri"));
        cmd.current_dir(&repo).arg("test").args(flags).arg("//act");
        let ran = crate::shared::ran_command(crate::shared::heap_checked(&mut cmd));
        assert!(
            ran.status == 0 && ran.stdout.contains("5 passed, 0 failed"),
            "{backend}: actor contention suite failed:\nstdout:\n{}\nstderr:\n{}",
            ran.stdout,
            ran.stderr
        );
    }
}
