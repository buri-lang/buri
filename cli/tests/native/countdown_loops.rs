//! Loops that count an index down to `0` over a list, natively, on every
//! native backend built in: what they answer, where they stop, and what a trip
//! costs, counted rather than timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// The loops. `spin` is a spigot step: it reads and replaces element `i - 1`
/// and divides by `2 * i - 1`. The others count down under each way of
/// writing the guard and read an element at `i - 1` or `i`. `zero` divides by
/// `i - 1`, which reaches `0`; `big` multiplies until it overflows; `cube`
/// takes `i * i * i`, too big to bound from `i`'s range alone. `upto` counts
/// up to the length under `!=`, which is no countdown. `kept` and `wrapped`
/// build a struct and a variant from the list before replacing an element of
/// it.
const PROGRAM: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn spin<C: Allocator>(ctx: C, a: [Int], i: Int, q: Int): ([Int], Int) {
    if (i == 0) {
        (a, q)
    } else {
        let x = 10 * a.getOr(i - 1, 0) + q * i;
        let d = 2 * i - 1;
        spin(ctx, a.replaceAt(ctx, i - 1, x % d), i - 1, x / d)
    }
}

fn ne(xs: [Int], i: Int, acc: Int): Int {
    if (i != 0) { ne(xs, i - 1, acc + xs.getOr(i - 1, 0) * (i * i)) } else { acc }
}

fn gt(xs: [Int], i: Int, acc: Int): Int {
    if (i > 0) { gt(xs, i - 1, acc + 1000 / (3 * i - 2) * xs.getOr(i - 1, 0)) } else { acc }
}

fn lt(xs: [Int], i: Int, acc: Int): Int {
    if (0 < i) { lt(xs, i - 1, acc - xs.getOr(i - 1, 0) % (i + 4) * -3) } else { acc }
}

fn le(xs: [Int], i: Int, acc: Int): Int {
    if (i <= 0) { acc } else { le(xs, i - 1, acc * 2 % 1000003 + xs.getOr(i, 0)) }
}

fn ge(xs: [Int], i: Int, acc: Int): Int {
    if (0 >= i) { acc } else { ge(xs, i - 1, acc + xs.getOr(i - 1, 0) * (i - 7)) }
}

fn zero(xs: [Int], i: Int, acc: Int): Int {
    if (i == 0) { acc } else { zero(xs, i - 1, acc + 100 / (i - 1) * xs.getOr(i - 1, 0)) }
}

fn big(xs: [Int], i: Int, acc: Int): Int {
    if (i == 0) { acc } else { big(xs, i - 1, acc * xs.getOr(i - 1, 0) + i) }
}

fn cube(xs: [Int], i: Int, acc: Int): Int {
    if (i == 0) { acc } else { cube(xs, i - 1, acc + xs.getOr(i - 1, 0) + i * i * i) }
}

fn upto(xs: [Int], n: Int, i: Int, acc: Int): Int {
    if (i != n) { upto(xs, n, i + 1, acc * 3 % 1000003 + xs.getOr(i, 0)) } else { acc }
}

fn kept<C: Allocator>(ctx: C, xs: [Int], i: Int, saved: [([Int], Int)]): [([Int], Int)] {
    if (i == 0) {
        saved
    } else {
        let snapshot = (xs, i);
        kept(ctx, xs.replaceAt(ctx, i - 1, i * 100), i - 1, saved.push(ctx, snapshot))
    }
}

fn wrapped<C: Allocator>(ctx: C, xs: [Int], i: Int, saved: [Option<[Int]>]): [Option<[Int]>] {
    if (i == 0) {
        saved
    } else {
        let snapshot: Option<[Int]> = .Some(xs);
        wrapped(ctx, xs.replaceAt(ctx, i - 1, i * 100), i - 1, saved.push(ctx, snapshot))
    }
}

fn sum(xs: [Int]): Int { xs.fold(fn(a, x) => a + x, 0) }

fn argAt(args: [Str], at: Int): Int { args.get(at).andThen(fn(s) => s.toInt()).withDefault(0) }

fn spins<C: Allocator>(ctx: C, n: Int, r: Int, acc: Int): Int {
    if (r == 0) {
        acc
    } else {
        let (a, q) = spin(ctx, list.repeat(ctx, 2, n), n, 0);
        spins(ctx, n, r - 1, acc + sum(a) + q)
    }
}

fn answer<C: Allocator>(ctx: C, mode: Str, n: Int, start: Int): Int {
    let xs = list.range(ctx, 0, n).map(ctx, fn(x) => x * 7 % 13 + 1);
    match (mode) {
        "spin" => {
            let (a, q) = spin(ctx, xs, start, 0);
            sum(a) * 1000 + q
        },
        "spins" => spins(ctx, n, start, 0),
        "ne" => ne(xs, start, 0),
        "gt" => gt(xs, start, 0),
        "lt" => lt(xs, start, 0),
        "le" => le(xs, start, 0),
        "ge" => ge(xs, start, 0),
        "zero" => zero(xs, start, 0),
        "big" => big(xs, start, 1),
        "cube" => cube(xs, start, 0),
        "upto" => upto(xs, xs.length(), start, 0),
        "kept" => kept(ctx, xs, start, []).fold(fn(a, s) => a * 31 % 1000003 + sum(s.0) + s.1, 0),
        "wrapped" => wrapped(ctx, xs, start, []).fold(fn(a, s) => match (s) {
            .Some(ys) => a * 31 % 1000003 + sum(ys),
            .None => a,
        }, 0),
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

/// Every mode but `spins`, which the cost test runs.
const MODES: [&str; 12] = [
    "spin", "ne", "gt", "lt", "le", "ge", "zero", "big", "cube", "upto", "kept", "wrapped",
];

/// How a run ends: its answer, or the abort it stops with.
#[derive(Debug, PartialEq)]
enum Ends {
    Answer(i64),
    Overflow,
    DivZero,
}

/// What [`PROGRAM`] does for `mode` over `n` elements counting down from
/// `start`. Each loop's start, list and guard are its own, so a negative start
/// only goes to the loops whose guard stops at once below `1`.
fn expected(mode: &str, n: i64, start: i64) -> Ends {
    let xs: Vec<i64> = (0..n).map(|x| x * 7 % 13 + 1).collect();
    let get = |xs: &[i64], at: i64| usize::try_from(at).ok().and_then(|a| xs.get(a).copied());
    let at = |xs: &[i64], i: i64| get(xs, i).unwrap_or(0);
    let run = || -> Result<i64, Ends> {
        let mut acc: i64 = if mode == "big" { 1 } else { 0 };
        let mut i = start;
        match mode {
            "spin" => {
                let (mut a, mut q) = (xs.clone(), 0i64);
                while i != 0 {
                    let x = (at(&a, i - 1).checked_mul(10))
                        .zip(q.checked_mul(i))
                        .and_then(|(l, r)| l.checked_add(r))
                        .ok_or(Ends::Overflow)?;
                    let d = 2 * i - 1;
                    if let Some(slot) = usize::try_from(i - 1).ok().and_then(|k| a.get_mut(k)) {
                        *slot = x % d;
                    }
                    (q, i) = (x / d, i - 1);
                }
                return Ok(a.iter().sum::<i64>() * 1000 + q);
            }
            "upto" => {
                while i != n {
                    acc = acc * 3 % 1_000_003 + at(&xs, i);
                    i += 1;
                }
                return Ok(acc);
            }
            "kept" | "wrapped" => {
                let mut a = xs.clone();
                while i != 0 {
                    let s: i64 = a.iter().sum::<i64>() + if mode == "kept" { i } else { 0 };
                    acc = acc * 31 % 1_000_003 + s;
                    if let Some(slot) = usize::try_from(i - 1).ok().and_then(|k| a.get_mut(k)) {
                        *slot = i * 100;
                    }
                    i -= 1;
                }
                return Ok(acc);
            }
            _ => {}
        }
        let stops = |i: i64| match mode {
            "ne" | "zero" | "big" | "cube" => i == 0,
            _ => i <= 0,
        };
        while !stops(i) {
            acc = match mode {
                "ne" => acc + at(&xs, i - 1) * i * i,
                "gt" => acc + 1000 / (3 * i - 2) * at(&xs, i - 1),
                "lt" => acc - at(&xs, i - 1) % (i + 4) * -3,
                "le" => acc * 2 % 1_000_003 + at(&xs, i),
                "ge" => acc + at(&xs, i - 1) * (i - 7),
                "zero" if i == 1 => return Err(Ends::DivZero),
                "zero" => acc + 100 / (i - 1) * at(&xs, i - 1),
                "cube" => acc + at(&xs, i - 1) + i * i * i,
                _ => (acc.checked_mul(at(&xs, i - 1)))
                    .and_then(|v| v.checked_add(i))
                    .ok_or(Ends::Overflow)?,
            };
            i -= 1;
        }
        Ok(acc)
    };
    run().map_or_else(|e| e, Ends::Answer)
}

/// What a run's status and output say it ended with.
fn ended(r: &crate::shared::Ran) -> Ends {
    if r.status == 0 {
        return Ends::Answer(r.stdout.trim().parse().unwrap_or(i64::MIN));
    }
    if r.stderr.starts_with("abort: integer overflow\n") {
        Ends::Overflow
    } else if r.stderr.starts_with("abort: division by zero\n") {
        Ends::DivZero
    } else {
        Ends::Answer(i64::MIN)
    }
}

/// The starts each mode runs from over a list of `n`: none, one, inside the
/// list, its length, past it, and below `0` where the guard stops there.
fn starts(mode: &str, n: i64) -> Vec<i64> {
    let mut all = vec![0, 1, n / 2, n - 1, n, n + 1, n + 9];
    if mode == "upto" {
        // A count past `n` never meets `!= n`.
        all.retain(|start| *start <= n);
        all.push(-3);
    } else if matches!(
        mode,
        "spin" | "ne" | "zero" | "big" | "cube" | "kept" | "wrapped"
    ) {
        // A count below 0 never meets `== 0` or `!= 0`.
        all.retain(|start| *start >= 0);
    } else {
        all.push(-3);
    }
    all
}

/// Runs every mode from every start over lists of `sizes` and checks how each
/// run ends against [`expected`], under the heap check.
fn check(name: &str, binary: &std::path::Path, sizes: &[i64]) {
    let mut failures = Vec::new();
    for mode in MODES {
        for &n in sizes {
            for start in starts(mode, n) {
                let args = [mode.to_string(), n.to_string(), start.to_string()];
                let r = ran_command(heap_checked(std::process::Command::new(binary).args(&args)));
                let want = expected(mode, n, start);
                let got = ended(&r);
                if got != want {
                    failures.push(format!(
                        "{name} {args:?}: {got:?}, want {want:?}: {}",
                        r.stderr
                    ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// **A loop counting down to `0` answers as written**, from any start: inside
/// its list, at or past its end, at `0` and below. It stops with an overflow
/// or a division by zero exactly where one happens, and a struct or variant
/// built from its list keeps the elements it had. Under the heap check.
#[test]
fn countdown_loops_answer_as_written() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("countdown-loops", PROGRAM);
        check(backend, &binary, &[0, 1, 2, 7, 30]);
    }
}

/// **The loops answer the same in a program `buri build --release` made.**
#[test]
fn countdown_loops_answer_as_written_when_built_by_the_cli() {
    if crate::e2e::build_modes().iter().all(|(b, _)| *b != "llvm") {
        return;
    }
    let repo = crate::sweep::owned("native-countdown-loops", "cli");
    let os = if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    };
    let variant = format!("{os}-{arch}");
    std::fs::create_dir_all(repo.join("app")).unwrap();
    std::fs::write(repo.join("REPO.buri"), "").unwrap();
    std::fs::write(
        repo.join("app/BUILD.buri"),
        format!(
            "binary {{\n    outputs: [{{ platform: \"native\", variant: \"{variant}\" }}]\n}}\n"
        ),
    )
    .unwrap();
    std::fs::write(repo.join("app/main.buri"), PROGRAM).unwrap();
    let built = ran_command(
        std::process::Command::new(env!("CARGO_BIN_EXE_buri"))
            .current_dir(&*repo)
            .args(["build", "--release", "--force"]),
    );
    assert_eq!(built.status, 0, "{}\n{}", built.stdout, built.stderr);
    let binary = repo.join(".buri/out/native").join(&variant).join("app/app");
    check("cli", &binary, &[2, 30]);
}

/// **A spigot step costs few instructions a trip**, counted rather than
/// timed.
///
/// In instructions a trip, counting the list's making and summing, on LLVM on
/// arm64, it measured 58 while each trip checked its index, its `2 * i - 1`,
/// its divisor and its list's count, and 36 once a copy of the loop counting
/// down from inside its list skipped them. The bound sits about halfway.
#[test]
fn a_countdown_step_costs_few_instructions_a_trip() {
    const N: u64 = 1000;
    const ROUNDS: u64 = 300;
    let (n, rounds) = (N.to_string(), ROUNDS.to_string());
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("countdown-loop-costs", PROGRAM);
        let want = format!("{}\n", spins_answer(N, ROUNDS));
        let (per, _) = per_op(backend, &binary, "spins", &[&n, &rounds], N * ROUNDS, &want);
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

/// [`a_countdown_step_costs_few_instructions_a_trip`]'s bound.
const BOUND: u64 = 47;

/// What `spins` answers over `n` twos, `rounds` times.
fn spins_answer(n: u64, rounds: u64) -> i64 {
    let n = i64::try_from(n).unwrap();
    let mut a = vec![2i64; usize::try_from(n).unwrap()];
    let mut q = 0i64;
    for i in (1..=n).rev() {
        let x = 10 * a[usize::try_from(i - 1).unwrap()] + q * i;
        let d = 2 * i - 1;
        a[usize::try_from(i - 1).unwrap()] = x % d;
        q = x / d;
    }
    (a.iter().sum::<i64>() + q) * i64::try_from(rounds).unwrap()
}
