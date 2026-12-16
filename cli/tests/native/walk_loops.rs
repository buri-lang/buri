//! Loops that walk a list by what they read from it, replacing elements on
//! the way, natively, on every native backend built in: what they answer, and
//! what a walk that replaces nothing costs, counted rather than timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// `find` is a union-find root search that halves the path it walks. `roots`
/// asks it for every square of a forest of roots, so no walk replaces
/// anything. `chain` walks a forest where each square points at the one
/// before it, so walks replace. `kept` holds the forest before the walks and
/// sums both after them.
const PROGRAM: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn find<C: Allocator>(ctx: C, parent: [Int], x: Int): ([Int], Int) {
    let p = parent.getOr(x, x);
    if (p == x) {
        (parent, x)
    } else {
        let grand = parent.getOr(p, p);
        find(ctx, parent.replaceAt(ctx, x, grand), grand)
    }
}

fn walks<C: Allocator>(ctx: C, parent: [Int], n: Int, k: Int, acc: Int): ([Int], Int) {
    if (k == 0) {
        (parent, acc)
    } else {
        let (parent, r) = find(ctx, parent, k % n);
        walks(ctx, parent, n, k - 1, acc * 7 % 1000003 + r)
    }
}

fn sum(xs: [Int]): Int { xs.fold(fn(a, x) => a * 31 % 1000003 + x, 0) }

fn argAt(args: [Str], at: Int): Int { args.get(at).andThen(fn(s) => s.toInt()).withDefault(0) }

fn answer<C: Allocator>(ctx: C, mode: Str, n: Int, k: Int): Int {
    match (mode) {
        "roots" => {
            let (parent, acc) = walks(ctx, list.range(ctx, 0, n), n, k, 0);
            sum(parent) + acc
        },
        "chain" => {
            let (parent, acc) = walks(ctx, list.range(ctx, -1, n - 1), n, k, 0);
            sum(parent) + acc
        },
        "kept" => {
            let before = list.range(ctx, -1, n - 1);
            let (parent, acc) = walks(ctx, before, n, k, 0);
            sum(parent) + acc + sum(before) * 3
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

/// What [`PROGRAM`] answers for `mode` over `n` squares and `k` walks.
fn expected(mode: &str, n: i64, k: i64) -> i64 {
    let sum = |xs: &[i64]| xs.iter().fold(0, |a, x| a * 31 % 1_000_003 + x);
    let before: Vec<i64> = match mode {
        "roots" => (0..n).collect(),
        _ => (-1..n - 1).collect(),
    };
    let get = |xs: &[i64], at: i64| usize::try_from(at).ok().and_then(|a| xs.get(a).copied());
    let mut parent = before.clone();
    let mut acc = 0;
    for step in (1..=k).rev() {
        let mut x = step % n;
        loop {
            let p = get(&parent, x).unwrap_or(x);
            if p == x {
                break;
            }
            let grand = get(&parent, p).unwrap_or(p);
            if let Some(slot) = usize::try_from(x).ok().and_then(|a| parent.get_mut(a)) {
                *slot = grand;
            }
            x = grand;
        }
        acc = acc * 7 % 1_000_003 + x;
    }
    let kept = if mode == "kept" { sum(&before) * 3 } else { 0 };
    sum(&parent) + acc + kept
}

/// **A walk that reads its way through a list answers as written**, with or
/// without replacing elements on the way, and a list held elsewhere keeps the
/// elements it had. Under the heap check.
#[test]
fn walks_answer_as_written() {
    for (backend, build) in crate::e2e::probed_backends() {
        check(backend, &build("walk-loops", PROGRAM));
    }
}

/// Runs every mode over every forest and checks what it answers against
/// [`expected`], under the heap check.
fn check(name: &str, binary: &std::path::Path) {
    let mut failures = Vec::new();
    for mode in ["roots", "chain", "kept"] {
        for (n, k) in [(1, 1), (2, 5), (9, 30), (40, 100)] {
            let args = [mode.to_string(), n.to_string(), k.to_string()];
            let r = ran_command(heap_checked(std::process::Command::new(binary).args(&args)));
            let want = format!("{}\n", expected(mode, n, k));
            if r.status != 0 || r.stdout != want {
                failures.push(format!(
                    "{name} {args:?}: {:?}, want {want:?}: {}",
                    r.stdout, r.stderr
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// **The walks answer the same in a program `buri build --release` made.**
#[test]
fn walks_answer_as_written_when_built_by_the_cli() {
    if crate::e2e::build_modes().iter().all(|(b, _)| *b != "llvm") {
        return;
    }
    let (_dir, binary) =
        crate::shared::buri_built("native-walk-loops", "cli", PROGRAM, &["--release"]);
    check("cli", &binary);
}

/// **A walk that replaces nothing costs few instructions**, counted rather
/// than timed.
///
/// In instructions a walk from a root, on LLVM on arm64, it measured 31 while
/// each walk tested its list's count on the way in, and 24 once a walk that
/// leaves on what it reads tested the count only where it replaces. The bound
/// sits about halfway.
#[test]
fn a_walk_that_replaces_nothing_costs_few_instructions() {
    const N: u64 = 1000;
    const WALKS: u64 = 200_000;
    let (n, k) = (N.to_string(), WALKS.to_string());
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("walk-loop-costs", PROGRAM);
        let want = format!(
            "{}\n",
            expected(
                "roots",
                i64::try_from(N).unwrap(),
                i64::try_from(WALKS).unwrap()
            )
        );
        let (per, _) = per_op(backend, &binary, "roots", &[&n, &k], WALKS, &want);
        eprintln!("{backend}: {per:?} instructions a walk");
        let bounded = backend == "llvm" && cfg!(target_arch = "aarch64");
        if let Some(per) = per.filter(|&p| bounded && p > BOUND) {
            failures.push(format!(
                "{backend}: {per} instructions a walk, over {BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// [`a_walk_that_replaces_nothing_costs_few_instructions`]'s bound.
const BOUND: u64 = 27;
