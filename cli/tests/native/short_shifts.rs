//! Loops that take an element out of a short list and put it back elsewhere,
//! natively, on every native backend built in: what they answer, and what a
//! move costs, counted rather than timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// `main` takes a mode, a length `n` and `k`. Each mode makes a list of `n`
/// elements from 0 to `n - 1`, then `k` times takes the element at `i * 7 %
/// n` out and inserts it at `i % n`, shifting whatever lies past either
/// place. It answers a checksum of the list's order.
///
/// - `ints` moves `Int`s, 8 bytes each;
/// - `strs` moves `Str`s, which hold counts;
/// - `triples` moves `(Int, Int, Int)`s, 24 bytes each.
const PROGRAM: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn ints<C: Allocator>(ctx: C, i: Int, k: Int, xs: [Int]): [Int] {
    if (i == k) {
        xs
    } else {
        let n = xs.length();
        let x = xs.getOr(i * 7 % n, 0);
        ints(ctx, i + 1, k, xs.removeAt(ctx, i * 7 % n).insertAt(ctx, i % n, x))
    }
}

fn strs<C: Allocator>(ctx: C, i: Int, k: Int, xs: [Str]): [Str] {
    if (i == k) {
        xs
    } else {
        let n = xs.length();
        let x = xs.getOr(i * 7 % n, "");
        strs(ctx, i + 1, k, xs.removeAt(ctx, i * 7 % n).insertAt(ctx, i % n, x))
    }
}

fn triples<C: Allocator>(ctx: C, i: Int, k: Int, xs: [(Int, Int, Int)]): [(Int, Int, Int)] {
    if (i == k) {
        xs
    } else {
        let n = xs.length();
        let x = xs.getOr(i * 7 % n, (0, 0, 0));
        triples(ctx, i + 1, k, xs.removeAt(ctx, i * 7 % n).insertAt(ctx, i % n, x))
    }
}

fn summed(xs: [Int], j: Int, acc: Int): Int {
    match (xs.get(j)) {
        .None => acc,
        .Some(x) => summed(xs, j + 1, (acc * 31 + x) % 1000000007),
    }
}

fn argAt(args: [Str], at: Int): Int { args.get(at).andThen(fn(s) => s.toInt()).withDefault(0) }

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
    let args = env.arguments(ctx);
    let mode = args.first().withDefault("none");
    let n = argAt(args, 1);
    let k = argAt(args, 2);
    let start = list.range(ctx, 0, n);
    let answer = match (mode) {
        "ints" => summed(ints(ctx, 0, k, start), 0, 0),
        "strs" => {
            let xs = strs(ctx, 0, k, start.mapCtx(ctx, fn(_c, x) => "${x}"));
            summed(xs.mapCtx(ctx, fn(_c, s) => s.toInt().withDefault(-1)), 0, 0)
        },
        "triples" => {
            let xs = triples(ctx, 0, k, start.mapCtx(ctx, fn(_c, x) => (x, x * 2, x * 3)));
            summed(xs.mapCtx(ctx, fn(_c, t) => t.0 + t.1 + t.2), 0, 0)
        },
        _ => 0,
    };
    io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`PROGRAM`] answers in any mode but `none` for `n` and `k`: each
/// mode's elements stand for `x`, `x` and `6 * x`.
fn expected(mode: &str, n: i64, k: i64) -> i64 {
    let mut xs: Vec<i64> = (0..n).collect();
    for i in 0..k {
        let at = usize::try_from(i * 7 % n).unwrap();
        let x = xs.remove(at);
        xs.insert(usize::try_from(i % n).unwrap(), x);
    }
    let scale = if mode == "triples" { 6 } else { 1 };
    xs.iter()
        .fold(0, |acc, x| (acc * 31 + x * scale) % 1_000_000_007)
}

/// Runs every mode for lengths whose shifts run from nothing to past what is
/// copied in line, and checks what each answers against [`expected`], under
/// the heap check.
fn check(name: &str, binary: &std::path::Path) {
    let mut failures = Vec::new();
    for mode in ["ints", "strs", "triples"] {
        for n in [1, 2, 3, 5, 9, 12, 17, 20, 40] {
            for k in [0, 1, 100] {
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
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// **Moving an element within a short list answers as written.**
#[test]
fn short_shifts_answer_as_written() {
    for (backend, build) in crate::e2e::probed_backends() {
        check(backend, &build("short-shifts", PROGRAM));
    }
}

/// **Moving an element within a short list answers the same in a program
/// `buri build --release` made.**
#[test]
fn short_shifts_answer_as_written_when_built_by_the_cli() {
    if crate::e2e::build_modes().iter().all(|(b, _)| *b != "llvm") {
        return;
    }
    let (_dir, binary) =
        crate::shared::buri_built("native-short-shifts", "cli", PROGRAM, &["--release"]);
    check("cli", &binary);
}

/// **A short list shifts its tail without a call**, counted rather than
/// timed.
///
/// In instructions a move in a list of 12 `Int`s, on LLVM on arm64: about
/// 116 while each shift called libc's `memmove`, and about 84 once a tail of
/// up to 128 bytes was copied in line. The bound sits about halfway.
#[test]
fn a_short_shift_makes_no_call() {
    const MOVES: i64 = 2_000_000;
    let want = expected("ints", 12, MOVES);
    let (n, k) = ("12".to_string(), MOVES.to_string());
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("short-shift-costs", PROGRAM);
        let (per, _) = per_op(
            backend,
            &binary,
            "ints",
            &[&n, &k],
            u64::try_from(MOVES).unwrap(),
            &format!("{want}\n"),
        );
        eprintln!("{backend}: {per:?} instructions a move");
        let bounded = backend == "llvm" && cfg!(target_arch = "aarch64");
        if let Some(per) = per.filter(|&p| bounded && p > BOUND) {
            failures.push(format!(
                "{backend}: {per} instructions a move, over {BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// [`a_short_shift_makes_no_call`]'s bound.
const BOUND: u64 = 100;
