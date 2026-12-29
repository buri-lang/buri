//! Combined `#4` + `#5` + `#6` integration and nested scheduler edge-case tests.

use std::path::Path;
use std::process::Command;

fn workspace(name: &str) -> crate::sweep::Owned {
    crate::sweep::owned("native-det-integration", name)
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
        &repo.join("integ/BUILD.buri"),
        "library {\n    sources: [\"integ.buri\"]\n\n    test {\n        \
         sources: [\"test/integ_test.buri\"]\n    }\n}\n",
    );
    write(
        &repo.join("integ/lib.buri"),
        "export fn dummy(): Int { 0 }\n",
    );
    write(
        &repo.join("integ/integ.buri"),
        "export fn dummy(): Int { 0 }\n",
    );
    write(&repo.join("integ/test/integ_test.buri"), test_source);
    repo
}

#[test]
fn combined_scheduler_actor_and_websocket_wire_suite() {
    let test_source = r#"
from "core/actor" import * as actor;
from "core/actor" import { Actor, Address, Stepped };
from "core/net/http" import * as http;
from "core/net/server" import * as server;
from "core/net/websocket" import * as websocket;
from "core/net/websocket" import { Socket };
from "core/str" import * as str;
from "core/tasks" import * as tasks;
from "core/testing/assert" import * as assert;
from "core/time" import * as time;
from "platform/effect" import {
    Allocator, Clock, Listen, Sockets, Tasks, WebSocketClient,
};
from "platform/effect/testing" import {
    alloc, clock, listen, recorder, Recorder, Schedule, SchedulingPoint, sockets,
    tasks as testTasks, TestTasks, WireStep,
};

enum LogMsg {
    Append(Str),
    Snapshot,
}

enum LogReply {
    Ack,
    Entries([Str]),
}

fn logActor<C: Allocator + Tasks>(rec: Recorder): Actor<C, [Str], LogMsg, LogReply> {
    Actor {
        state: [],
        step: fn(c, entries, msg) => match (msg) {
            .Append(item) => {
                let _ = tasks.checkpoint(c, "actor-append");
                let _ = rec.record(item);
                Stepped { state: entries.push(c, item), answer: .Ack }
            },
            .Snapshot => Stepped { state: entries, answer: .Entries(entries) },
        },
    }
}

fn sockHolder<C: Allocator + Tasks>(): Actor<C, Option<Socket>, Option<Socket>, Option<Socket>> {
    Actor {
        state: .None,
        step: fn(_c, cur, msg) => match (msg) {
            .Some(s) => Stepped { state: .Some(s), answer: .Some(s) },
            .None => Stepped { state: cur, answer: cur },
        },
    }
}

fn findTaskChoice(point: SchedulingPoint, want: Int, i: Int): Int {
    match (point.choices.get(i)) {
        .None => 0,
        .Some(choice) => if (choice.taskId == want) { i } else { findTaskChoice(point, want, i + 1) },
    }
}

fn clientWireSteps(): [WireStep] {
    // Unmasked server text frame "hi" ([0x81, 0x02, 'h', 'i']) split 1 byte at a time,
    // followed by a normal close frame (1000) split mid-payload.
    [
        .Chunk([0x81]),
        .Chunk([0x02]),
        .Chunk([0x68]),
        .Chunk([0x69]),
        .Chunk([0x88, 0x02, 0x03]),
        .Chunk([0xe8]),
    ]
}

fn runClientInterleaved(ctx: TestTasks): (Schedule, [Str], [U8]) {
    let rec = recorder();
    let pushes = sockets();
    let wire = pushes.diallingWire(clientWireSteps()).maskSeed(7);
    let runCtx = context {
        Allocator: alloc(),
        Clock: clock(),
        Sockets: pushes,
        WebSocketClient: wire,
        Tasks: ctx,
    };
    let log = actor.start(runCtx, logActor(rec));
    let sockRef = actor.start(runCtx, sockHolder());

    let _ = tasks.parallel(runCtx, [0, 1], fn(c, idx, _item) => {
        match (idx) {
            0 => {
                let _ = websocket.connect(c, websocket.Client {
                    url: "ws://example/socket",
                    onOpen: fn(oc, sock, _resp) => {
                        let _ = sockRef.sendMessage(oc, .Some(sock)).ignore();
                        let _ = log.sendMessage(oc, .Append("open")).ignore();
                        0
                    },
                    onMessage: fn(mc, sock, count, message) => {
                        let label = match (message) {
                            .Text(t) => str.format(mc, "msg:${t}"),
                            .Binary(_) => "bin",
                        };
                        let _ = log.sendMessage(mc, .Append(label)).ignore();
                        let _ = sock.send(mc, .Text("ack"));
                        count + 1
                    },
                    onClose: fn(cc, _sock, count, _reason) => {
                        let _ = log.sendMessage(cc, .Append("close")).ignore();
                        count
                    },
                }).ignore();
                0
            },
            _ => {
                let _ = log.sendMessage(c, .Append("peer")).ignore();
                0
            },
        }
    });

    let entries = match (log.sendMessage(runCtx, .Snapshot)) {
        .Ok(.Entries(xs)) => xs,
        _ => [],
    };
    let written = match (sockRef.sendMessage(runCtx, .None)) {
        .Ok(.Some(s)) => pushes.writtenBytes(s),
        _ => [],
    };
    let _ = log.stop(runCtx).ignore();
    let _ = sockRef.stop(runCtx).ignore();
    (ctx.schedule(), entries, written)
}

test "combined client wire, actor, and interleaved scheduler reproduces and replays" {
    let (schedA, entriesA, writtenA) = runClientInterleaved(testTasks().interleaved().seed(11));
    let (schedB, entriesB, writtenB) = runClientInterleaved(testTasks().interleaved().seed(11));
    assert.equal(schedA, schedB);
    assert.equal(entriesA, entriesB);
    assert.equal(writtenA, writtenB);
    assert.equal(writtenA.length() > 0, true);
    assert.equal(entriesA.length(), 4);

    let (schedR, entriesR, writtenR) = runClientInterleaved(testTasks().interleaved().replay(schedA));
    assert.equal(schedR, schedA);
    assert.equal(entriesR, entriesA);
    assert.equal(writtenR, writtenA);
}

test "wireStep yield allows concurrent task to interleave mid-frame" {
    let rec = recorder();
    let pushes = sockets();
    let wire = pushes.diallingWire(clientWireSteps()).maskSeed(7);
    let sched = testTasks().interleaved().choose(fn(point) => {
        match (point.kind) {
            .EffectBefore("wireStep") => findTaskChoice(point, 1, 0),
            _ => 0,
        }
    });
    let ctx = context {
        Allocator: alloc(),
        Clock: clock(),
        Sockets: pushes,
        WebSocketClient: wire,
        Tasks: sched,
    };
    let log = actor.start(ctx, logActor(rec));

    let _ = tasks.parallel(ctx, [0, 1], fn(c, idx, _item) => {
        match (idx) {
            0 => {
                let _ = websocket.connect(c, websocket.Client {
                    url: "ws://example/socket",
                    onOpen: fn(oc, _sock, _resp) => {
                        let _ = log.sendMessage(oc, .Append("open")).ignore();
                        0
                    },
                    onMessage: fn(mc, _sock, count, _msg) => {
                        let _ = log.sendMessage(mc, .Append("msg")).ignore();
                        count + 1
                    },
                    onClose: fn(cc, _sock, count, _reason) => {
                        let _ = log.sendMessage(cc, .Append("close")).ignore();
                        count
                    },
                }).ignore();
                0
            },
            _ => {
                let _ = log.sendMessage(c, .Append("mid-frame")).ignore();
                0
            },
        }
    });

    // Task 1 was scheduled at the first `wireStep` (after `open`, before `msg` finished parsing).
    assert.equal(rec.recorded(), ["open", "mid-frame", "msg", "close"]);
    let _ = log.stop(ctx).ignore();
}

fn serverWireSteps(): [WireStep] {
    // Masked client text frame "ok" (mask key 0x37, 0xfa, 0x21, 0x3d) split across chunks,
    // followed by a clean EOF.
    [
        .Chunk([0x81, 0x82, 0x37, 0xfa]),
        .Chunk([0x21, 0x3d, 0x58, 0x91]),
        .Eof,
    ]
}

fn runServerInterleaved(ctx: TestTasks): (Schedule, [Str]) {
    let rec = recorder();
    let pushes = sockets();
    let listener = listen(pushes).acceptingWire("/socket", serverWireSteps());
    let runCtx = context {
        Allocator: alloc(),
        Clock: clock(),
        Listen: listener,
        Sockets: pushes,
        Tasks: ctx,
    };
    let log = actor.start(runCtx, logActor(rec));

    let _ = tasks.parallel(runCtx, [0, 1], fn(c, idx, _item) => {
        match (idx) {
            0 => {
                let _ = server.serve(c, server.Server {
                    port: 0,
                    onRequest: fn(_rc, _req) => http.status(404),
                    websocket: .Some(server.WebSocket {
                        path: "/socket",
                        onOpen: fn(oc, _sock, _req) => {
                            let _ = log.sendMessage(oc, .Append("srv-open")).ignore();
                            0
                        },
                        onMessage: fn(mc, sock, count, message) => {
                            let label = match (message) {
                                .Text(t) => str.format(mc, "srv-${t}"),
                                .Binary(_) => "srv-bin",
                            };
                            let _ = log.sendMessage(mc, .Append(label)).ignore();
                            let _ = sock.send(mc, .Text("pong"));
                            count + 1
                        },
                        onClose: fn(cc, _sock, count, _reason) => {
                            let _ = log.sendMessage(cc, .Append("srv-close")).ignore();
                            count
                        },
                    }),
                }).ignore();
                0
            },
            _ => {
                let _ = log.sendMessage(c, .Append("srv-peer")).ignore();
                0
            },
        }
    });

    let _ = log.stop(runCtx).ignore();
    (ctx.schedule(), rec.recorded())
}

test "combined server acceptingWire, actor, and interleaved scheduler reproduces and replays" {
    let (schedA, recA) = runServerInterleaved(testTasks().interleaved().seed(5));
    let (schedB, recB) = runServerInterleaved(testTasks().interleaved().seed(5));
    assert.equal(schedA, schedB);
    assert.equal(recA, recB);
    assert.equal(recA.length(), 4);

    let (schedR, recR) = runServerInterleaved(testTasks().interleaved().replay(schedA));
    assert.equal(schedR, schedA);
    assert.equal(recR, recA);
}

fn runNestedActorScopeAndTimers(ctx: TestTasks): (Schedule, Int, [Str]) {
    let rec = recorder();
    let runCtx = context {
        Allocator: alloc(),
        Clock: clock(),
        Tasks: ctx,
    };
    let worker = actor.start(runCtx, Actor {
        state: 0,
        step: fn(c, total, n) => {
            let parts = tasks.scope(c, fn(sc, here) => {
                let cancelled = tasks.after(sc, time.milliseconds(10), fn(_tc) => {
                    let _ = rec.record("cancelled");
                    ()
                });
                let _ = tasks.cancel(sc, cancelled);
                let _ = tasks.after(sc, time.milliseconds(20), fn(_tc) => {
                    let _ = rec.record("fired");
                    ()
                });
                let _ = tasks.spawn(sc, here, fn(wc) => {
                    let _ = time.sleep(wc, time.milliseconds(25));
                    let _ = rec.record("spawn-done");
                    ()
                });
                tasks.parallel(sc, [1, 2, 3], fn(pc, _i, v) => {
                    let _ = tasks.checkpoint(pc, "inner-par");
                    v * n
                })
            });
            let sum = parts.fold(fn(acc, v) => acc + v, 0);
            Stepped { state: total + sum, answer: total + sum }
        },
    });

    let answers = tasks.parallel(runCtx, [2, 3], fn(c, _i, n) => {
        worker.sendMessage(c, n).withDefault(-1)
    });
    let finalSum = answers.fold(fn(acc, v) => if (v > acc) { v } else { acc }, 0);
    let _ = worker.stop(runCtx).ignore();
    (ctx.schedule(), finalSum, rec.recorded())
}

test "nested scope, spawn, timers, and parallel inside an actor step replay cleanly" {
    let (schedA, sumA, recA) = runNestedActorScopeAndTimers(testTasks().interleaved().seed(17));
    assert.equal(sumA, 30);
    // Cancelled timer never fires; fired timer runs before the 25ms sleep completes.
    assert.equal(recA.contains("cancelled"), false);
    assert.equal(recA.contains("fired"), true);
    assert.equal(recA.contains("spawn-done"), true);

    let (schedR, sumR, recR) = runNestedActorScopeAndTimers(testTasks().interleaved().replay(schedA));
    assert.equal(schedR, schedA);
    assert.equal(sumR, sumA);
    assert.equal(recR, recA);
}
"#;

    let repo = setup_repo("combined-suite", test_source);
    let output = Command::new(env!("CARGO_BIN_EXE_buri"))
        .current_dir(&*repo)
        .args(["test", "//integ/..."])
        .output()
        .expect("run buri test");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "buri test failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
}
