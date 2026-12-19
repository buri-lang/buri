//! Loops that hand a list to a function that splices it in a loop of its own,
//! natively, on every native backend built in: what they answer, and what a
//! pancake flip costs, counted rather than timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// `reversed` swaps its way through a list in a loop of its own. `flips`
/// counts the pancake flips that bring 0 to the front of a permutation of
/// `0..n`, handing its list to `reversed` once a flip, as fannkuch does.
/// `main` takes a mode, `n` and `k`, and runs `k` rounds, each over the
/// permutation `i * a + b` mod `n`, `n` prime:
///
/// - `flips` adds up the flips;
/// - `kept` also adds up each permutation after its flips, which hold it
///   too;
/// - `twice` reverses each permutation's front and then its back, the
///   second time on the first's answer, and adds up the result;
/// - `grown` pushes 1, 2 and 3 onto each permutation in a loop of its own,
///   then pushes 4 and 5 each onto the answer, and adds up both;
/// - `literal` adds up the flips of a list written out in the program,
///   twice, and the list itself.
const PROGRAM: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn swap<C: Allocator>(ctx: C, xs: [Int], i: Int, j: Int): [Int] {
    let a = xs.getOr(i, 0);
    let b = xs.getOr(j, 0);
    xs.replaceAt(ctx, i, b).replaceAt(ctx, j, a)
}

fn reversed<C: Allocator>(ctx: C, xs: [Int], i: Int, j: Int): [Int] {
    if (i >= j) { xs } else { reversed(ctx, swap(ctx, xs, i, j), i + 1, j - 1) }
}

fn flips<C: Allocator>(ctx: C, xs: [Int], count: Int): Int {
    let k = xs.getOr(0, 0);
    if (k == 0) { count } else { flips(ctx, reversed(ctx, xs, 0, k), count + 1) }
}

fn twice<C: Allocator>(ctx: C, xs: [Int], n: Int): [Int] {
    reversed(ctx, reversed(ctx, xs, 0, n / 2), n / 2, n - 1)
}

fn grown<C: Allocator>(ctx: C, xs: [Int], i: Int): [Int] {
    if (i == 4) { xs } else { grown(ctx, xs.push(ctx, i), i + 1) }
}

fn sum(xs: [Int]): Int { xs.fold(fn(a, x) => a * 31 % 1000003 + x, 0) }

fn permutation<C: Allocator>(ctx: C, n: Int, r: Int): [Int] {
    let a = r % (n - 1) + 1;
    let b = r / (n - 1) % n;
    list.range(ctx, 0, n).mapCtx(ctx, fn(_c, i) => (i * a + b) % n)
}

fn rounds<C: Allocator>(ctx: C, mode: Str, n: Int, r: Int, k: Int, acc: Int): Int {
    if (r == k) {
        acc
    } else {
        let xs = permutation(ctx, n, r);
        let step = match (mode) {
            "flips" => flips(ctx, xs, 0),
            "kept" => flips(ctx, xs, 0) * 1000 + sum(xs),
            "twice" => sum(twice(ctx, xs, n)),
            "grown" => {
                let g = grown(ctx, xs, 1);
                let (a, b) = (g.push(ctx, 4), g.push(ctx, 5));
                sum(a) + sum(b) * 3
            },
            "literal" => {
                let ys = [3, 0, 2, 1];
                flips(ctx, ys, 0) * 100 + flips(ctx, ys, r) * 10 + sum(ys)
            },
            _ => 0,
        };
        rounds(ctx, mode, n, r + 1, k, (acc * 7 + step) % 1000000007)
    }
}

fn argAt(args: [Str], at: Int): Int { args.get(at).andThen(fn(s) => s.toInt()).withDefault(0) }

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
    let args = env.arguments(ctx);
    let mode = args.first().withDefault("none");
    let answer = rounds(ctx, mode, argAt(args, 1), 0, argAt(args, 2), 0);
    io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// The permutation round `r` of [`PROGRAM`] flips over `n`.
fn permutation(n: i64, r: i64) -> Vec<i64> {
    let (a, b) = (r % (n - 1) + 1, r / (n - 1) % n);
    (0..n).map(|i| (i * a + b) % n).collect()
}

/// The flips that bring 0 to the front of `xs`, and `xs` after them.
fn flipped(mut xs: Vec<i64>) -> (i64, Vec<i64>) {
    let mut count = 0;
    loop {
        let k = usize::try_from(xs[0]).unwrap();
        if k == 0 {
            return (count, xs);
        }
        xs[..=k].reverse();
        count += 1;
    }
}

fn sum(xs: &[i64]) -> i64 {
    xs.iter().fold(0, |a, x| a * 31 % 1_000_003 + x)
}

/// What [`PROGRAM`] answers for `mode`, and the flips it makes.
fn expected(mode: &str, n: i64, k: i64) -> (i64, u64) {
    let (mut acc, mut all) = (0, 0);
    for r in 0..k {
        let xs = permutation(n, r);
        let (count, _) = flipped(xs.clone());
        all += u64::try_from(count).unwrap();
        let step = match mode {
            "flips" => count,
            "kept" => count * 1000 + sum(&xs),
            "literal" => {
                let ys = vec![3, 0, 2, 1];
                let (count, _) = flipped(ys.clone());
                count * 100 + (count + r) * 10 + sum(&ys)
            }
            "grown" => {
                let pushed = |last| sum(&[xs.as_slice(), &[1, 2, 3, last]].concat());
                pushed(4) + pushed(5) * 3
            }
            _ => {
                let mut ys = xs;
                let half = usize::try_from(n / 2).unwrap();
                ys[..=half].reverse();
                ys[half..].reverse();
                sum(&ys)
            }
        };
        acc = (acc * 7 + step) % 1_000_000_007;
    }
    (acc, all)
}

/// Runs every mode and checks what it answers against [`expected`], under
/// the heap check.
fn check(name: &str, binary: &std::path::Path) {
    let mut failures = Vec::new();
    for mode in ["flips", "kept", "twice", "grown", "literal"] {
        for (n, k) in [(2, 1), (5, 20), (7, 42), (11, 110)] {
            let args = [mode.to_string(), n.to_string(), k.to_string()];
            let r = ran_command(heap_checked(std::process::Command::new(binary).args(&args)));
            let want = format!("{}\n", expected(mode, n, k).0);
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

/// **A list handed to a function that reverses it in a loop answers as
/// written**, flip after flip, and a list held elsewhere keeps the elements
/// it had, as does a list a function answers that is pushed onto twice.
#[test]
fn flips_answer_as_written() {
    for (backend, build) in crate::e2e::probed_backends() {
        check(backend, &build("held-calls", PROGRAM));
    }
}

/// **The flips answer the same in a program `buri build --release` made.**
#[test]
fn flips_answer_as_written_when_built_by_the_cli() {
    if crate::e2e::build_modes().iter().all(|(b, _)| *b != "llvm") {
        return;
    }
    let (_dir, binary) =
        crate::shared::buri_built("native-held-calls", "cli", PROGRAM, &["--release"]);
    check("cli", &binary);
}

/// **A flip tests no count**, counted rather than timed.
///
/// In instructions a flip, setup included, on LLVM on arm64, it measured
/// 34 while `reversed` tested its list's count on every flip, and 29
/// once `flips` took the list over on its way in and handed it on held. The
/// bound sits about halfway.
#[test]
fn a_flip_tests_no_count() {
    const N: i64 = 11;
    const ROUNDS: i64 = 20_000;
    let (want, all) = expected("flips", N, ROUNDS);
    let (n, k) = (N.to_string(), ROUNDS.to_string());
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("held-call-costs", PROGRAM);
        let (per, _) = per_op(
            backend,
            &binary,
            "flips",
            &[&n, &k],
            all,
            &format!("{want}\n"),
        );
        eprintln!("{backend}: {per:?} instructions a flip");
        let bounded = backend == "llvm" && cfg!(target_arch = "aarch64");
        if let Some(per) = per.filter(|&p| bounded && p > BOUND) {
            failures.push(format!(
                "{backend}: {per} instructions a flip, over {BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// [`a_flip_tests_no_count`]'s bound.
const BOUND: u64 = 31;

/// **A list held elsewhere is copied in line on its way into a loop**,
/// counted rather than timed: `kept` hands `flips` a permutation it adds up
/// afterwards, so `flips` copies it before its first flip.
///
/// In instructions a round, the permutation's making, flips and sum
/// included, on LLVM on arm64: 704 while the runtime copied it, 647 copied
/// in line. The bound sits about halfway.
#[test]
fn a_kept_list_is_copied_in_line() {
    const N: i64 = 11;
    const ROUNDS: i64 = 20_000;
    let (want, _) = expected("kept", N, ROUNDS);
    let (n, k) = (N.to_string(), ROUNDS.to_string());
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("held-call-copies", PROGRAM);
        let rounds = u64::try_from(ROUNDS).unwrap();
        let (per, _) = per_op(
            backend,
            &binary,
            "kept",
            &[&n, &k],
            rounds,
            &format!("{want}\n"),
        );
        eprintln!("{backend}: {per:?} instructions a round");
        let bounded = backend == "llvm" && cfg!(target_arch = "aarch64");
        if let Some(per) = per.filter(|&p| bounded && p > KEPT_BOUND) {
            failures.push(format!(
                "{backend}: {per} instructions a round, over {KEPT_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// [`a_kept_list_is_copied_in_line`]'s bound.
const KEPT_BOUND: u64 = 675;
