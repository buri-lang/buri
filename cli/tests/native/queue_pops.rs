//! Removing elements from a list, natively, on every native backend built in:
//! what removes answer wherever they take an element from, and what a queue
//! pop costs, counted rather than timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// `drain` pushes `n` numbers onto a queue and pops them all, `k` times.
/// `removes` takes elements out of a list from its end, its start and its
/// middle in turn, numbers and strings both.
const PROGRAM: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/queue" import * as queue;
from "core/queue" import { Queue };
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn filled<C: Allocator>(ctx: C, q: Queue<Int>, i: Int, n: Int): Queue<Int> {
    if (i == n) { q } else { filled(ctx, q.push(ctx, i * 3), i + 1, n) }
}

fn drained<C: Allocator>(ctx: C, q: Queue<Int>, acc: Int): Int {
    let (found, rest) = q.pop(ctx);
    match (found) {
        .None => acc,
        .Some(x) => drained(ctx, rest, acc * 7 % 1000003 + x),
    }
}

fn drains<C: Allocator>(ctx: C, n: Int, k: Int, acc: Int): Int {
    if (k == 0) { acc } else { drains(ctx, n, k - 1, drained(ctx, filled(ctx, queue.empty<Int>(), 0, n), acc)) }
}

fn removed<C: Allocator>(ctx: C, xs: [Int], ys: [Str], step: Int, acc: Int): Int {
    if (xs.length() == 0) {
        acc
    } else {
        let at = match (step % 3) {
            0 => xs.length() - 1,
            1 => 0,
            _ => xs.length() / 2,
        };
        let x = xs.getOr(at, 0);
        let y = ys.get(at).withDefault("");
        removed(ctx, xs.removeAt(ctx, at), ys.removeAt(ctx, at), step + 1, acc * 31 % 1000003 + x + y.length())
    }
}

fn argAt(args: [Str], at: Int): Int { args.get(at).andThen(fn(s) => s.toInt()).withDefault(0) }

fn answer<C: Allocator>(ctx: C, mode: Str, n: Int, k: Int): Int {
    match (mode) {
        "drain" => drains(ctx, n, k, 0),
        "removes" => {
            let xs = list.range(ctx, 0, n).map(ctx, fn(x) => x * 7 % 13);
            let ys = xs.mapCtx(ctx, fn(c, x) => str.fromInt(c, x * 1000));
            removed(ctx, xs, ys, k, 0)
        },
        _ => 0,
    }
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
    let args = env.arguments(ctx);
    let mode = args.first().withDefault("none");
    io.println(ctx, "${answer(ctx, mode, argAt(args, 1), argAt(args, 2))}").mapErr(fn(_e) => "stdout")
}
"#;

/// What `drain` answers for `n` numbers popped `k` times.
fn drained(n: i64, k: i64) -> i64 {
    (0..k).fold(0, |acc, _| {
        (0..n).fold(acc, |acc, i| acc * 7 % 1_000_003 + i * 3)
    })
}

/// What `removes` answers over `n` elements, starting at `step`.
fn removed(n: i64, step: i64) -> i64 {
    let mut xs: Vec<i64> = (0..n).map(|x| x * 7 % 13).collect();
    let (mut acc, mut step) = (0, step);
    while !xs.is_empty() {
        let len = xs.len();
        let at = match step % 3 {
            0 => len - 1,
            1 => 0,
            _ => len / 2,
        };
        let x = xs.remove(at);
        let shown = i64::try_from((x * 1000).to_string().len()).unwrap();
        acc = acc * 31 % 1_000_003 + x + shown;
        step += 1;
    }
    acc
}

/// **Removes answer as written** from a list's end, start and middle, and a
/// queue pops what it was pushed, in order. Under the heap check.
#[test]
fn removes_answer_as_written() {
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("queue-pops", PROGRAM);
        let mut runs: Vec<(&str, i64, i64, i64)> = Vec::new();
        for (n, k) in [(0, 1), (1, 1), (2, 3), (9, 2)] {
            runs.push(("drain", n, k, drained(n, k)));
        }
        for (n, k) in [(0, 0), (1, 0), (2, 1), (3, 2), (10, 0), (10, 1), (10, 2)] {
            runs.push(("removes", n, k, removed(n, k)));
        }
        for (mode, n, k, want) in runs {
            let args = [mode.to_string(), n.to_string(), k.to_string()];
            let r = ran_command(heap_checked(
                std::process::Command::new(&binary).args(&args),
            ));
            if r.status != 0 || r.stdout != format!("{want}\n") {
                failures.push(format!(
                    "{backend} {args:?}: {:?}, want {want}: {}",
                    r.stdout, r.stderr
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// **Removes answer the same in a program `buri build --release` made.**
#[test]
fn removes_answer_as_written_when_built_by_the_cli() {
    if crate::e2e::build_modes().iter().all(|(b, _)| *b != "llvm") {
        return;
    }
    let (_dir, binary) =
        crate::shared::buri_built("native-queue-pops", "cli", PROGRAM, &["--release"]);
    for (mode, n, k, want) in [
        ("drain", 9, 2, drained(9, 2)),
        ("removes", 10, 1, removed(10, 1)),
    ] {
        let args = [mode.to_string(), n.to_string(), k.to_string()];
        let r = ran_command(heap_checked(
            std::process::Command::new(&binary).args(&args),
        ));
        assert_eq!(r.stdout, format!("{want}\n"), "{args:?}: {}", r.stderr);
    }
}

/// **A queue pop costs few instructions**, counted rather than timed.
///
/// In instructions a push and pop, on LLVM on arm64, it measured 87 while
/// each pop called `memmove` to shift no elements, and 72 once a remove from
/// the end skipped it. The bound sits about halfway.
#[test]
fn a_queue_pop_costs_few_instructions() {
    const N: u64 = 1000;
    const ROUNDS: u64 = 200;
    let (n, k) = (N.to_string(), ROUNDS.to_string());
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("queue-pop-costs", PROGRAM);
        let want = format!("{}\n", drained(1000, 200));
        let (per, _) = per_op(backend, &binary, "drain", &[&n, &k], N * ROUNDS, &want);
        eprintln!("{backend}: {per:?} instructions a push and pop");
        let bounded = backend == "llvm" && cfg!(target_arch = "aarch64");
        if let Some(per) = per.filter(|&p| bounded && p > BOUND) {
            failures.push(format!(
                "{backend}: {per} instructions a push and pop, over {BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// [`a_queue_pop_costs_few_instructions`]'s bound.
const BOUND: u64 = 79;

/// **Shared queues of counted elements (`Str` and `[Int]`) preserve value
/// semantics and release every allocation across wrap, growth, compaction, and
/// drain.** Under the heap check on every native backend.
#[test]
fn shared_counted_queues_keep_value_semantics_and_leak_nothing() {
    let program = r#"
from "core/io" import * as io;
from "core/queue" import * as queue;
from "core/queue" import { Queue };
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout };

fn fillLists<C: Allocator>(ctx: C, q: Queue<[Int]>, i: Int, n: Int): Queue<[Int]> {
    if (i == n) { q } else { fillLists(ctx, q.push(ctx, [i, i + 1]), i + 1, n) }
}

fn drainLists<C: Allocator>(ctx: C, q: Queue<[Int]>, acc: Int): Int {
    let (found, rest) = q.pop(ctx);
    match (found) {
        .None => acc,
        .Some(xs) => {
            let grown = xs.push(ctx, 99);
            drainLists(ctx, rest, acc + grown.first().withDefault(0) + grown.length())
        },
    }
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
    let q = fillLists(ctx, queue.empty<[Int]>(), 0, 100).pushFront(ctx, [7, 8]);
    let copy = q;
    let (p1, r1) = q.pop(ctx);
    let mutated = p1.withDefault([]).push(ctx, 42);
    let s1 = drainLists(ctx, r1.push(ctx, [10, 20]), 0);
    let s2 = drainLists(ctx, copy, 0);
    let msg = str.format(ctx, "${mutated.length()} ${s1} ${s2}");
    io.println(ctx, msg).mapErr(fn(_e) => "stdout")
}
"#;
    let want = "3 5263 5260\n";
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("queue-counted-sharing", program);
        let r = ran_command(heap_checked(&mut std::process::Command::new(&binary)));
        if r.status != 0 || r.stdout != want {
            failures.push(format!(
                "{backend}: {:?}, want {want:?}: {}",
                r.stdout, r.stderr
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
