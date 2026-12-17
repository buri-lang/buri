//! Loops that count an index up to a value from before them, as a matrix
//! product's dot product does, natively, on every native backend built in:
//! what they answer, where they stop, and what a trip costs, counted rather
//! than timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// The loops. `dot` is a matrix product's, stopping at `k == n`; `ne`, `lt`
/// and `ge` write the guard the other ways and read at other places. `back`
/// reads behind its count, `two` counts by two, and `own` reads only at its
/// count. `dbl` and `neg` double their sum each trip, so they overflow when
/// their count never meets its end, which for `neg` is below `0`. `same`
/// stops at `n` or where its two reads differ, whichever comes first, as a
/// compressor's match does. `matmul` sums every `dot` of an `n` by `n`
/// product, and `matches` sums `same` over `a` against a copy, `i` times.
const PROGRAM: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn dot(a: [Int], b: [Int], n: Int, i: Int, j: Int, k: Int, acc: Int): Int {
    if (k == n) {
        acc
    } else {
        let x = a.get(i * n + k).withDefault(0) * b.get(k * n + j).withDefault(0);
        dot(a, b, n, i, j, k + 1, acc + x)
    }
}

fn ne(a: [Int], b: [Int], n: Int, i: Int, j: Int, k: Int, acc: Int): Int {
    if (k != n) {
        ne(a, b, n, i, j, k + 1, acc * 3 % 1000003 + a.getOr(i * n + k, 1) + b.getOr(j + n / (k % 3 + 3), 2))
    } else {
        acc
    }
}

fn lt(a: [Int], b: [Int], n: Int, i: Int, j: Int, k: Int, acc: Int): Int {
    if (k < n) {
        lt(a, b, n, i, j, k + 1, acc * 3 % 1000003 + a.getOr(k * 3 + i, 1) + a.getOr(k + i, 3) + b.getOr(k / 2 + j, 2))
    } else {
        acc
    }
}

fn ge(a: [Int], b: [Int], n: Int, i: Int, j: Int, k: Int, acc: Int): Int {
    if (k >= n) {
        acc
    } else {
        let x = a.getOr(k % 5 + i * j, 1) + a.getOr((k + 1) % 5 + i * j, 3);
        ge(a, b, n, i, j, k + 1, acc * 3 % 1000003 + x + b.getOr((n - k) / 2, 2))
    }
}

fn back(a: [Int], b: [Int], n: Int, i: Int, j: Int, k: Int, acc: Int): Int {
    if (k == n) {
        acc
    } else {
        back(a, b, n, i, j, k + 1, acc * 3 % 1000003 + a.getOr((k - 1) * i, 4) * b.getOr(i, 5) + a.getOr(j * (k % 3 - 1), 6))
    }
}

fn two(a: [Int], b: [Int], n: Int, i: Int, j: Int, k: Int, acc: Int): Int {
    if (k < n) {
        two(a, b, n, i, j, k + 2, acc * 3 % 1000003 + a.getOr(k, 1) + b.getOr(n, 2))
    } else {
        acc
    }
}

fn own(a: [Int], b: [Int], n: Int, i: Int, j: Int, k: Int, acc: Int): Int {
    if (k == n) {
        acc
    } else {
        own(a, b, n, i, j, k + 1, acc * 3 % 1000003 + a.getOr(k, 1))
    }
}

fn neg(a: [Int], b: [Int], n: Int, i: Int, j: Int, k: Int, acc: Int): Int {
    if (k == -2) {
        acc
    } else {
        neg(a, b, n, i, j, k + 1, acc * 2 + 1 + a.getOr(k + 4, 0))
    }
}

fn dbl(a: [Int], b: [Int], n: Int, i: Int, j: Int, k: Int, acc: Int): Int {
    if (k == n) {
        acc
    } else {
        dbl(a, b, n, i, j, k + 1, acc * 2 + 1 + a.getOr(i * n + k, 0) * b.getOr(j, 0))
    }
}

fn same(a: [Int], b: [Int], n: Int, i: Int, j: Int, k: Int, acc: Int): Int {
    if (k < n && a.getOr(i + k, 0) == b.getOr(j + k, 0)) {
        same(a, b, n, i, j, k + 1, acc + 1)
    } else {
        acc
    }
}

fn matches(a: [Int], c: [Int], n: Int, r: Int, acc: Int): Int {
    if (r == 0) { acc } else { matches(a, c, n, r - 1, acc + same(a, c, n, 0, 0, 0, 0)) }
}

fn total(a: [Int], b: [Int], n: Int, at: Int, acc: Int): Int {
    if (at == n * n) {
        acc
    } else {
        total(a, b, n, at + 1, (acc + dot(a, b, n, at / n, at % n, 0, 0)) % 1000000007)
    }
}

fn argAt(args: [Str], at: Int): Int { args.get(at).andThen(fn(s) => s.toInt()).withDefault(0) }

fn answer<C: Allocator>(ctx: C, mode: Str, args: [Str]): Int {
    let len = argAt(args, 1);
    let a = list.range(ctx, 0, len).map(ctx, fn(x) => x % 97 - 40);
    let b = list.range(ctx, 0, len).map(ctx, fn(x) => x * 7 % 89);
    let (n, i, j, k) = (argAt(args, 2), argAt(args, 3), argAt(args, 4), argAt(args, 5));
    match (mode) {
        "dot" => dot(a, b, n, i, j, k, 0),
        "ne" => ne(a, b, n, i, j, k, 0),
        "lt" => lt(a, b, n, i, j, k, 0),
        "ge" => ge(a, b, n, i, j, k, 0),
        "back" => back(a, b, n, i, j, k, 0),
        "two" => two(a, b, n, i, j, k, 0),
        "own" => own(a, b, n, i, j, k, 0),
        "neg" => neg(a, b, n, i, j, k, 0),
        "dbl" => dbl(a, b, n, i, j, k, 0),
        "same" => same(a, b, n, i, j, k, 0),
        "matmul" => total(a, b, n, 0, 0),
        "matches" => matches(a, list.range(ctx, 0, len).map(ctx, fn(x) => x % 97 - 40), n, i, 0),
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

/// How a run ends: its answer, or that it stopped with an overflow.
#[derive(Debug, PartialEq)]
enum Ends {
    Answer(i64),
    Overflow,
}

/// What [`PROGRAM`] answers for `mode` over lists of `len`, counting `k`
/// from `k0` to `n`, with `i` and `j` fixed. `None` is an overflow.
fn expected(mode: &str, len: i64, n: i64, i: i64, j: i64, k0: i64) -> Option<i64> {
    let a: Vec<i64> = (0..len).map(|x| x % 97 - 40).collect();
    let b: Vec<i64> = (0..len).map(|x| x * 7 % 89).collect();
    let at = |xs: &[i64], i: i64, or: i64| {
        usize::try_from(i)
            .ok()
            .and_then(|x| xs.get(x).copied())
            .unwrap_or(or)
    };
    let stops = |k: i64| match mode {
        "same" => k >= n || at(&a, i.wrapping_add(k), 0) != at(&b, j.wrapping_add(k), 0),
        "lt" | "ge" | "two" => k >= n,
        "neg" => k == -2,
        _ => k == n,
    };
    let (mut k, mut acc) = (k0, 0i64);
    while !stops(k) {
        let step = match mode {
            "dot" => {
                let x = at(&a, i.checked_mul(n)?.checked_add(k)?, 0);
                let y = at(&b, k.checked_mul(n)?.checked_add(j)?, 0);
                acc.checked_add(x.checked_mul(y)?)?
            }
            "ne" => {
                let x = at(&a, i.checked_mul(n)?.checked_add(k)?, 1);
                let y = at(&b, j.checked_add(n / (k % 3 + 3))?, 2);
                acc * 3 % 1_000_003 + x + y
            }
            "lt" => {
                let x = at(&a, k.checked_mul(3)?.checked_add(i)?, 1);
                let y = at(&a, k.checked_add(i)?, 3);
                acc * 3 % 1_000_003 + x + y + at(&b, (k / 2).checked_add(j)?, 2)
            }
            "ge" => {
                let ij = i.checked_mul(j)?;
                let x = at(&a, (k % 5).checked_add(ij)?, 1);
                let y = at(&a, ((k + 1) % 5).checked_add(ij)?, 3);
                acc * 3 % 1_000_003 + x + y + at(&b, n.checked_sub(k)? / 2, 2)
            }
            "back" => {
                let x = at(&a, (k - 1).checked_mul(i)?, 4) * at(&b, i, 5);
                acc * 3 % 1_000_003 + x + at(&a, j.checked_mul(k % 3 - 1)?, 6)
            }
            "two" => acc * 3 % 1_000_003 + at(&a, k, 1) + at(&b, n, 2),
            "same" => acc + 1,
            "own" => acc * 3 % 1_000_003 + at(&a, k, 1),
            "neg" => acc
                .checked_mul(2)?
                .checked_add(1)?
                .checked_add(at(&a, k + 4, 0))?,
            _ => {
                let x = at(&a, i.checked_mul(n)?.checked_add(k)?, 0) * at(&b, j, 0);
                acc.checked_mul(2)?.checked_add(1)?.checked_add(x)?
            }
        };
        k = k.checked_add(if mode == "two" { 2 } else { 1 })?;
        acc = step;
    }
    Some(acc)
}

/// A run: mode, list length, `n`, `i`, `j` and `k`'s start.
type Run = (&'static str, i64, i64, i64, i64, i64);

/// Every run: lists as long as each loop reads, shorter and longer; `n` of
/// `0`; `i` and `j` below `0`, inside, and at and past `2^31`; starts below
/// `0`, at `0`, inside and at `n`, and past it where the loop still stops; an
/// `n` at `2^31`; and an `i * n` that overflows.
fn runs() -> Vec<Run> {
    const EDGE: i64 = 1 << 31;
    let mut all = Vec::new();
    for mode in ["dot", "ne", "lt", "ge", "back", "two", "own", "dbl", "same"] {
        for len in [0, 20, 25, 40] {
            for (i, j) in [(0, 0), (4, 4), (-1, 1), (1, -2)] {
                for k in [-3, 0, 2, 5] {
                    all.push((mode, len, 5, i, j, k));
                }
            }
        }
        all.push((mode, 25, 0, 1, 1, 0));
        for big in [EDGE - 1, EDGE, EDGE + 7] {
            all.push((mode, 25, 5, big, 1, 0));
            all.push((mode, 25, 5, 1, big, 0));
        }
        all.push((mode, 9, EDGE, 0, 0, EDGE - 3));
    }
    for mode in ["dot", "ne"] {
        all.push((mode, 9, 1 << 24, 1 << 40, 0, 0));
    }
    // A start past its end: `lt`, `ge` and `two` stop at once; `dbl` and
    // `neg` count on until their sum overflows.
    for mode in ["lt", "ge", "two", "dbl"] {
        all.push((mode, 25, 5, 1, 1, 9));
    }
    for k in [-9, -3, -2, 0] {
        all.push(("neg", 25, 5, 1, 1, k));
    }
    all
}

/// Runs every [`runs`] case and checks how each ends against [`expected`],
/// under the heap check.
fn check(name: &str, binary: &std::path::Path) {
    let mut failures = Vec::new();
    for (mode, len, n, i, j, k) in runs() {
        let args = [mode.to_string()]
            .into_iter()
            .chain([len, n, i, j, k].map(|v| v.to_string()))
            .collect::<Vec<_>>();
        let r = ran_command(heap_checked(std::process::Command::new(binary).args(&args)));
        let want = match expected(mode, len, n, i, j, k) {
            Some(v) => Ends::Answer(v),
            None => Ends::Overflow,
        };
        let got = if r.status == 0 {
            Ends::Answer(r.stdout.trim().parse().unwrap_or(i64::MIN))
        } else if r.stderr.starts_with("abort: integer overflow\n") {
            Ends::Overflow
        } else {
            Ends::Answer(i64::MIN)
        };
        if got != want {
            failures.push(format!(
                "{name} {args:?}: {got:?}, want {want:?}: {}",
                r.stderr
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// **A loop counting up to a value from before it answers as written**, from
/// any start, whatever its other values, over lists shorter than it reads, as
/// long, and longer. It stops with an overflow exactly where one happens.
/// Under the heap check.
#[test]
fn loops_up_to_a_value_answer_as_written() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("upto-loops", PROGRAM);
        check(backend, &binary);
    }
}

/// **The loops answer the same in a program `buri build --release` made.**
#[test]
fn loops_up_to_a_value_answer_as_written_when_built_by_the_cli() {
    if crate::e2e::build_modes().iter().all(|(b, _)| *b != "llvm") {
        return;
    }
    let (_dir, binary) =
        crate::shared::buri_built("native-upto-loops", "cli", PROGRAM, &["--release"]);
    check("cli", &binary);
}

/// **A trip of a matrix product's dot product costs few instructions**,
/// counted rather than timed.
///
/// In instructions a trip, on LLVM on arm64, it measured 26 while each trip
/// checked both reads and the index arithmetic, and 12 once a copy of the
/// loop, entered when every read lands inside its list, skipped them.
#[test]
fn a_dot_product_trip_costs_few_instructions() {
    const N: i64 = 60;
    let len = (N * N).to_string();
    let n = N.to_string();
    let mut sum = 0;
    for at in 0..N * N {
        let c = expected("dot", N * N, N, at / N, at % N, 0).unwrap_or(0);
        sum = (sum + c) % 1_000_000_007;
    }
    let want = format!("{sum}\n");
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("upto-loop-costs", PROGRAM);
        let trips = u64::try_from(N * N * N).unwrap_or(0);
        let (per, _) = per_op(backend, &binary, "matmul", &[&len, &n], trips, &want);
        eprintln!("{backend}: {per:?} instructions a trip");
        let bounded = backend == "llvm" && cfg!(target_arch = "aarch64");
        if let Some(per) = per.filter(|&p| bounded && p > BOUND) {
            failures.push(format!(
                "{backend}: {per} instructions a trip, over {BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// [`a_dot_product_trip_costs_few_instructions`]'s bound.
const BOUND: u64 = 15;

/// **A trip of a loop that stops at its end or where two reads differ costs
/// few instructions**, as a compressor's match does, counted rather than
/// timed.
///
/// In instructions a trip, on LLVM on arm64, it measured 11 while each read
/// checked its index, because the `&&`'s `false` side joins the block that
/// takes the way back, and 7 once that side was seen to leave the loop.
#[test]
fn a_matching_trip_costs_few_instructions() {
    const N: i64 = 1000;
    const ROUNDS: i64 = 2000;
    let want = format!("{}\n", N * ROUNDS);
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("upto-matching-costs", PROGRAM);
        let trips = u64::try_from(N * ROUNDS).unwrap_or(0);
        let args = [N, N, ROUNDS].map(|v| v.to_string());
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let (per, _) = per_op(backend, &binary, "matches", &args, trips, &want);
        eprintln!("{backend}: {per:?} instructions a trip");
        let bounded = backend == "llvm" && cfg!(target_arch = "aarch64");
        if let Some(per) = per.filter(|&p| bounded && p > MATCHING_BOUND) {
            failures.push(format!(
                "{backend}: {per} instructions a trip, over {MATCHING_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// [`a_matching_trip_costs_few_instructions`]'s bound.
const MATCHING_BOUND: u64 = 9;
