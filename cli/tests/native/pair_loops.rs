//! Loops over every pair `i < j` of a list's indices, and over each index,
//! as an n-body step's are, natively, on every native backend built in: what
//! they answer, from any start, and what a pair and an index cost, counted
//! rather than timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// The loops. Each reads the bodies at `i` and `j` and writes both back.
/// `pull` moves on to `(i + 1, i + 2)` as an n-body step does; `near` writes
/// both guards with `!=` and moves on to `(i + 1, i + 1)`; `keep` moves on to
/// `(i + 1, j)`, and `lag` to `(i + 1, i)`. `hop` steps `j` past the end
/// and moves on to `(i + 1, i + 1)` three past it. `other` reads the body at
/// `j`, and one at `i + 1`, from a list half as long. `rounds` runs `pull` from
/// `(0, 1)` over and over. `walk` moves each body from `i` on, ending where
/// a read finds none, and `walks` runs it from `0` over and over.
const PROGRAM: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Body {
    x: Int,
    v: Int,
}

let NONE: Body = Body { x: 0, v: 0 };

fn pull<C: Allocator>(ctx: C, bs: [Body], i: Int, j: Int): [Body] {
    let n = bs.length();
    if (i == n) {
        bs
    } else if (j == n) {
        pull(ctx, bs, i + 1, i + 2)
    } else {
        let a = bs.getOr(i, NONE);
        let b = bs.getOr(j, NONE);
        let d = a.x - b.x + a.v;
        let moved = bs
            .replaceAt(ctx, i, Body { ..a, v: (a.v * 3 + d) % 1009 })
            .replaceAt(ctx, j, Body { ..b, v: (b.v * 5 - d) % 1013 });
        pull(ctx, moved, i, j + 1)
    }
}

fn near<C: Allocator>(ctx: C, bs: [Body], i: Int, j: Int): [Body] {
    let n = bs.length();
    if (i != n) {
        if (j != n) {
            let a = bs.getOr(i, NONE);
            let b = bs.getOr(j, NONE);
            let d = a.x - b.x + a.v;
            let moved = bs
                .replaceAt(ctx, i, Body { ..a, v: (a.v * 3 + d) % 1009 })
                .replaceAt(ctx, j, Body { ..b, v: (b.v * 5 - d) % 1013 });
            near(ctx, moved, i, j + 1)
        } else {
            near(ctx, bs, i + 1, i + 1)
        }
    } else {
        bs
    }
}

fn keep<C: Allocator>(ctx: C, bs: [Body], i: Int, j: Int): [Body] {
    let n = bs.length();
    if (i == n) {
        bs
    } else if (j == n) {
        keep(ctx, bs, i + 1, j)
    } else {
        let a = bs.getOr(i, NONE);
        let b = bs.getOr(j, NONE);
        let d = a.x - b.x + a.v;
        let moved = bs
            .replaceAt(ctx, i, Body { ..a, v: (a.v * 3 + d) % 1009 })
            .replaceAt(ctx, j, Body { ..b, v: (b.v * 5 - d) % 1013 });
        keep(ctx, moved, i, j + 1)
    }
}

fn lag<C: Allocator>(ctx: C, bs: [Body], i: Int, j: Int): [Body] {
    let n = bs.length();
    if (i == n) {
        bs
    } else if (j == n) {
        lag(ctx, bs, i + 1, i)
    } else {
        let a = bs.getOr(i, NONE);
        let b = bs.getOr(j, NONE);
        let d = a.x - b.x + a.v;
        let moved = bs
            .replaceAt(ctx, i, Body { ..a, v: (a.v * 3 + d) % 1009 })
            .replaceAt(ctx, j, Body { ..b, v: (b.v * 5 - d) % 1013 });
        lag(ctx, moved, i, j + 1)
    }
}

fn hop<C: Allocator>(ctx: C, bs: [Body], i: Int, j: Int): [Body] {
    let n = bs.length();
    if (i == n) {
        bs
    } else if (j == n) {
        hop(ctx, bs, i, j + 1)
    } else if (j > n + 2) {
        hop(ctx, bs, i + 1, i + 1)
    } else {
        let a = bs.getOr(i, NONE);
        let b = bs.getOr(j, NONE);
        let d = a.x - b.x + a.v;
        let moved = bs
            .replaceAt(ctx, i, Body { ..a, v: (a.v * 3 + d) % 1009 })
            .replaceAt(ctx, j, Body { ..b, v: (b.v * 5 - d) % 1013 });
        hop(ctx, moved, i, j + 1)
    }
}

fn other<C: Allocator>(ctx: C, bs: [Body], ws: [Body], i: Int, j: Int): [Body] {
    let n = bs.length();
    if (i == n) {
        bs
    } else if (j == n) {
        other(ctx, bs, ws, i + 1, i + 2)
    } else {
        let a = bs.getOr(i, NONE);
        let b = ws.getOr(j, NONE);
        let d = a.x - b.x + a.v + ws.getOr(i + 1, NONE).v;
        let moved = bs
            .replaceAt(ctx, i, Body { ..a, v: (a.v * 3 + d) % 1009 })
            .replaceAt(ctx, j, Body { ..b, v: (b.v * 5 - d) % 1013 });
        other(ctx, moved, ws, i, j + 1)
    }
}

fn rounds<C: Allocator>(ctx: C, bs: [Body], r: Int): [Body] {
    if (r == 0) { bs } else { rounds(ctx, pull(ctx, bs, 0, 1), r - 1) }
}

fn walk<C: Allocator>(ctx: C, bs: [Body], i: Int): [Body] {
    match (bs.get(i)) {
        .None => bs,
        .Some(b) => walk(ctx, bs.replaceAt(ctx, i, Body { ..b, x: b.x + b.v }), i + 1),
    }
}

fn walks<C: Allocator>(ctx: C, bs: [Body], r: Int): [Body] {
    if (r == 0) { bs } else { walks(ctx, walk(ctx, bs, 0), r - 1) }
}

fn argAt(args: [Str], at: Int): Int { args.get(at).andThen(fn(s) => s.toInt()).withDefault(0) }

fn hash(bs: [Body]): Int { bs.fold(fn(h, b) => (h * 31 + b.x * 7 + b.v) % 1000003, 0) }

fn bodies<C: Allocator>(ctx: C, len: Int): [Body] {
    list.range(ctx, 0, len).map(ctx, fn(k) => Body { x: k * 7 % 11 - 5, v: k * 3 % 5 })
}

fn answer<C: Allocator>(ctx: C, mode: Str, args: [Str]): Int {
    let bs = bodies(ctx, argAt(args, 1));
    let (i, j) = (argAt(args, 2), argAt(args, 3));
    match (mode) {
        "pull" => hash(pull(ctx, bs, i, j)),
        "near" => hash(near(ctx, bs, i, j)),
        "keep" => hash(keep(ctx, bs, i, j)),
        "lag" => hash(lag(ctx, bs, i, j)),
        "hop" => hash(hop(ctx, bs, i, j)),
        "other" => hash(other(ctx, bs, bodies(ctx, argAt(args, 1) / 2), i, j)),
        "shared" => hash(pull(ctx, bs, i, j)) * 1000003 + hash(bs),
        "rounds" => hash(rounds(ctx, bs, i)),
        "walk" => hash(walk(ctx, bs, i)),
        "walkShared" => hash(walk(ctx, bs, i)) * 1000003 + hash(bs),
        "walks" => hash(walks(ctx, bs, i)),
        _ => 0,
    }
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
    let args = env.arguments(ctx);
    let mode = args.first().withDefault("none");
    io.println(ctx, "${answer(ctx, mode, args)}").mapErr(fn(_e) => "stdout")
}
"#;

/// The bodies [`PROGRAM`] starts from.
fn bodies(len: i64) -> Vec<(i64, i64)> {
    (0..len).map(|k| (k * 7 % 11 - 5, k * 3 % 5)).collect()
}

fn hash(bs: &[(i64, i64)]) -> i64 {
    bs.iter()
        .fold(0, |h, (x, v)| (h * 31 + x * 7 + v) % 1_000_003)
}

/// The bodies after `mode` runs over `len` of them from `(i, j)`.
fn pulled(mode: &str, len: i64, mut i: i64, mut j: i64) -> Vec<(i64, i64)> {
    let mut bs = bodies(len);
    let ws = bodies(len / 2);
    let n = bs.len();
    let at = move |k: i64| usize::try_from(k).ok().filter(|k| *k < n);
    let get = |bs: &[(i64, i64)], k: i64| {
        let k = usize::try_from(k).ok();
        k.and_then(|k| bs.get(k).copied()).unwrap_or((0, 0))
    };
    while i != len {
        if j == len {
            (i, j) = match mode {
                "near" => (i + 1, i + 1),
                "keep" => (i + 1, j),
                "lag" => (i + 1, i),
                "hop" => (i, j + 1),
                _ => (i + 1, i + 2),
            };
            continue;
        }
        if mode == "hop" && j > len + 2 {
            (i, j) = (i + 1, i + 1);
            continue;
        }
        let read = if mode == "other" { &ws } else { &bs };
        let (a, b) = (get(&bs, i), get(read, j));
        let d = a.0 - b.0
            + a.1
            + if mode == "other" {
                get(&ws, i + 1).1
            } else {
                0
            };
        if let Some(k) = at(i) {
            bs[k] = (a.0, (a.1 * 3 + d) % 1009);
        }
        if let Some(k) = at(j) {
            bs[k] = (b.0, (b.1 * 5 - d) % 1013);
        }
        j += 1;
    }
    bs
}

/// The bodies after `walk` runs over `len` of them from `i`.
fn walked(len: i64, i: i64) -> Vec<(i64, i64)> {
    let mut bs = bodies(len);
    for b in bs.iter_mut().skip(usize::try_from(i).unwrap_or(usize::MAX)) {
        b.0 += b.1;
    }
    bs
}

/// What [`PROGRAM`] answers for `mode` over `len` bodies from `(i, j)`.
fn expected(mode: &str, len: i64, i: i64, j: i64) -> i64 {
    match mode {
        "shared" => hash(&pulled("pull", len, i, j)) * 1_000_003 + hash(&bodies(len)),
        "walk" => hash(&walked(len, i)),
        "walkShared" => hash(&walked(len, i)) * 1_000_003 + hash(&bodies(len)),
        _ => hash(&pulled(mode, len, i, j)),
    }
}

/// Every run: mode, length, `i` and `j`. Starts below `0`, at `0`, inside,
/// and at the end, for each loop that stops from there: one whose `i` is
/// past the end, or whose `j` is past it while `i` isn't, never does.
fn runs() -> Vec<(&'static str, i64, i64, i64)> {
    let mut all = Vec::new();
    for mode in [
        "pull",
        "near",
        "keep",
        "lag",
        "hop",
        "other",
        "shared",
        "walk",
        "walkShared",
    ] {
        for len in [0, 1, 2, 5, 8] {
            for i in [-2, 0, 1, len - 1, len] {
                for j in [-1, 0, i + 1, len - 1, len] {
                    if i <= len && j <= len && !all.contains(&(mode, len, i, j)) {
                        all.push((mode, len, i, j));
                    }
                }
            }
        }
    }
    all
}

/// Runs every [`runs`] case and checks its answer, under the heap check.
fn check(name: &str, binary: &std::path::Path) {
    let mut failures = Vec::new();
    for (mode, len, i, j) in runs() {
        let args = [mode.to_string()]
            .into_iter()
            .chain([len, i, j].map(|v| v.to_string()))
            .collect::<Vec<_>>();
        let r = ran_command(heap_checked(std::process::Command::new(binary).args(&args)));
        let want = format!("{}\n", expected(mode, len, i, j));
        if r.status != 0 || r.stdout != want {
            failures.push(format!(
                "{name} {args:?}: {:?}, want {want:?}: {}",
                r.stdout, r.stderr
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// **A loop over every pair of a list's indices, or over each index, answers
/// as written**, from any start that stops, over lists of every short
/// length, and over a list still read after it. Under the heap check.
#[test]
fn pair_loops_answer_as_written() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("pair-loops", PROGRAM);
        check(backend, &binary);
    }
}

/// **The loops answer the same in a program `buri build --release` made.**
#[test]
fn pair_loops_answer_as_written_when_built_by_the_cli() {
    if crate::e2e::build_modes().iter().all(|(b, _)| *b != "llvm") {
        return;
    }
    let (_dir, binary) =
        crate::shared::buri_built("native-pair-loops", "cli", PROGRAM, &["--release"]);
    check("cli", &binary);
}

/// **A pair of an n-body step costs few instructions**, counted rather than
/// timed.
///
/// In instructions a pair, on LLVM on arm64, it measured 54 while each read
/// and write checked its index, and 44 once a copy of the loop, entered when
/// both starts are inside the list, skipped the checks.
#[test]
fn a_pair_costs_few_instructions() {
    let rounds: i64 = if crate::valgrind::asked() {
        500
    } else {
        20_000
    };
    const LEN: i64 = 5;
    let mut bs = bodies(LEN);
    for _ in 0..rounds {
        let mut i = 0;
        let mut j = 1;
        while i != LEN {
            if j == LEN {
                (i, j) = (i + 1, i + 2);
                continue;
            }
            let (a, b) = (bs[i as usize], bs[j as usize]);
            let d = a.0 - b.0 + a.1;
            bs[i as usize] = (a.0, (a.1 * 3 + d) % 1009);
            bs[j as usize] = (b.0, (b.1 * 5 - d) % 1013);
            j += 1;
        }
    }
    let want = format!("{}\n", hash(&bs));
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("pair-loop-costs", PROGRAM);
        let pairs = u64::try_from(rounds * LEN * (LEN - 1) / 2).unwrap_or(0);
        let (per, _) = per_op(
            backend,
            &binary,
            "rounds",
            &[&LEN.to_string(), &rounds.to_string(), "0"],
            pairs,
            &want,
        );
        eprintln!("{backend}: {per:?} instructions a pair");
        let bounded = backend == "llvm" && cfg!(target_arch = "aarch64");
        if let Some(per) = per.filter(|&p| bounded && p > BOUND) {
            failures.push(format!(
                "{backend}: {per} instructions a pair, over {BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// [`a_pair_costs_few_instructions`]'s bound.
const BOUND: u64 = 47;

/// **Moving each body of an n-body step costs few instructions**, counted
/// rather than timed.
///
/// In instructions an index, on LLVM on arm64, it measured 20 while each
/// trip tested whether the list was shared, and 7 once the loop took the
/// list over.
#[test]
fn a_walk_costs_few_instructions() {
    let rounds: i64 = if crate::valgrind::asked() {
        500
    } else {
        20_000
    };
    const LEN: i64 = 8;
    let mut bs = bodies(LEN);
    for _ in 0..rounds {
        for b in &mut bs {
            b.0 += b.1;
        }
    }
    let want = format!("{}\n", hash(&bs));
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("walk-costs", PROGRAM);
        let steps = u64::try_from(rounds * LEN).unwrap_or(0);
        let (per, _) = per_op(
            backend,
            &binary,
            "walks",
            &[&LEN.to_string(), &rounds.to_string(), "0"],
            steps,
            &want,
        );
        eprintln!("{backend}: {per:?} instructions an index");
        let bounded = backend == "llvm" && cfg!(target_arch = "aarch64");
        if let Some(per) = per.filter(|&p| bounded && p > WALK_BOUND) {
            failures.push(format!(
                "{backend}: {per} instructions an index, over {WALK_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// [`a_walk_costs_few_instructions`]'s bound.
const WALK_BOUND: u64 = 9;
