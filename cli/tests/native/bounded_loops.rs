//! Loops that count an index up to a constant over lists, natively, on every
//! native backend built in: what they answer, where they stop, and what a
//! trip costs, counted rather than timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// The loops. `scan` walks a grid of 81 squares as a sudoku search does,
/// reading each square's row at `i / 9` and column at `i % 9` from lists
/// kept in a struct. The others count up to 40 under each way of writing the
/// guard; `back` reads behind its count. `big` multiplies until it overflows, and `zero` divides by `i - 3`,
/// which reaches `0`.
const PROGRAM: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Grid {
    cells: [Int],
    rows: [Int],
    cols: [Int],
}

fn scan(g: Grid, i: Int, acc: Int): Int {
    if (i == 81) {
        acc
    } else if (g.cells.getOr(i, 0) != 0) {
        scan(g, i + 1, acc)
    } else {
        scan(g, i + 1, acc * 3 % 1000003 + g.rows.getOr(i / 9, 5) + g.cols.getOr(i % 9, 7))
    }
}

fn ne(xs: [Int], i: Int, acc: Int): Int {
    if (i != 40) { ne(xs, i + 1, acc * 2 % 1000003 + xs.getOr(i, 1) * (i + 1)) } else { acc }
}

fn lt(xs: [Int], i: Int, acc: Int): Int {
    if (i < 40) { lt(xs, i + 1, acc * 2 % 1000003 + xs.getOr(i / 2, 1)) } else { acc }
}

fn ge(xs: [Int], i: Int, acc: Int): Int {
    if (i >= 40) { acc } else { ge(xs, i + 1, acc * 2 % 1000003 + xs.getOr(i % 7, 1) - i) }
}

fn gt(xs: [Int], i: Int, acc: Int): Int {
    if (40 > i) { gt(xs, i + 1, acc * 2 % 1000003 + xs.getOr(i, 1) + xs.getOr(39 - i, 2)) } else { acc }
}

fn le(xs: [Int], i: Int, acc: Int): Int {
    if (40 <= i) { acc } else { le(xs, i + 1, acc * 2 % 1000003 + xs.getOr(i * 2, 3)) }
}

fn back(xs: [Int], i: Int, acc: Int): Int {
    if (i == 40) { acc } else { back(xs, i + 1, acc * 2 % 1000003 + xs.getOr(i - 1, 4)) }
}

fn big(xs: [Int], i: Int, acc: Int): Int {
    if (i == 40) { acc } else { big(xs, i + 1, acc * xs.getOr(i, 0) + i) }
}

fn zero(xs: [Int], i: Int, acc: Int): Int {
    if (i == 40) { acc } else { zero(xs, i + 1, acc + 1000 / (i - 3) * xs.getOr(i, 0)) }
}

fn scans(g: Grid, r: Int, acc: Int): Int {
    if (r == 0) { acc } else { scans(g, r - 1, scan(g, 0, acc % 1000003)) }
}

fn argAt(args: [Str], at: Int): Int { args.get(at).andThen(fn(s) => s.toInt()).withDefault(0) }

fn answer<C: Allocator>(ctx: C, mode: Str, n: Int, start: Int): Int {
    let xs = list.range(ctx, 0, n).map(ctx, fn(x) => x * 7 % 13 + 1);
    let g = Grid { cells: xs.map(ctx, fn(x) => x % 3), rows: xs, cols: xs.map(ctx, fn(x) => x * 2) };
    match (mode) {
        "scan" => scan(g, start, 0),
        "scans" => scans(g, start, 0),
        "ne" => ne(xs, start, 0),
        "lt" => lt(xs, start, 0),
        "ge" => ge(xs, start, 0),
        "gt" => gt(xs, start, 0),
        "le" => le(xs, start, 0),
        "back" => back(xs, start, 0),
        "big" => big(xs, start, 1),
        "zero" => zero(xs, start, 0),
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

/// Every mode but `scans`, which the cost test runs.
const MODES: [&str; 9] = ["scan", "ne", "lt", "ge", "gt", "le", "back", "big", "zero"];

/// How a run ends: its answer, or the abort it stops with.
#[derive(Debug, PartialEq)]
enum Ends {
    Answer(i64),
    Overflow,
    DivZero,
}

/// What `scan` answers over `n` squares from `start`.
fn scanned(n: i64, start: i64) -> i64 {
    let xs: Vec<i64> = (0..n).map(|x| x * 7 % 13 + 1).collect();
    let at = |xs: &[i64], i: i64, or: i64| {
        usize::try_from(i)
            .ok()
            .and_then(|a| xs.get(a).copied())
            .unwrap_or(or)
    };
    let cells: Vec<i64> = xs.iter().map(|x| x % 3).collect();
    let cols: Vec<i64> = xs.iter().map(|x| x * 2).collect();
    let mut acc = 0;
    for i in start..81 {
        if at(&cells, i, 0) == 0 {
            acc = acc * 3 % 1_000_003 + at(&xs, i / 9, 5) + at(&cols, i % 9, 7);
        }
    }
    acc
}

/// What [`PROGRAM`] does for `mode` over `n` elements counting up from
/// `start`.
fn expected(mode: &str, n: i64, start: i64) -> Ends {
    if mode == "scan" {
        return Ends::Answer(scanned(n, start));
    }
    let xs: Vec<i64> = (0..n).map(|x| x * 7 % 13 + 1).collect();
    let at = |i: i64, or: i64| {
        usize::try_from(i)
            .ok()
            .and_then(|a| xs.get(a).copied())
            .unwrap_or(or)
    };
    let mut acc: i64 = if mode == "big" { 1 } else { 0 };
    for i in start..40 {
        acc = match mode {
            "ne" => acc * 2 % 1_000_003 + at(i, 1) * (i + 1),
            "lt" => acc * 2 % 1_000_003 + at(i / 2, 1),
            "ge" => acc * 2 % 1_000_003 + at(i % 7, 1) - i,
            "gt" => acc * 2 % 1_000_003 + at(i, 1) + at(39 - i, 2),
            "le" => acc * 2 % 1_000_003 + at(i * 2, 3),
            "back" => acc * 2 % 1_000_003 + at(i - 1, 4),
            "big" => match acc.checked_mul(at(i, 0)).and_then(|v| v.checked_add(i)) {
                Some(v) => v,
                None => return Ends::Overflow,
            },
            _ if i == 3 => return Ends::DivZero,
            _ => acc + 1000 / (i - 3) * at(i, 0),
        };
    }
    Ends::Answer(acc)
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

/// The starts each mode runs from: below `0`, at it, inside the count, at
/// its end and past it where the guard stops there.
fn starts(mode: &str) -> Vec<i64> {
    let end = if mode == "scan" { 81 } else { 40 };
    let mut all = vec![-3, 0, 1, end / 2, end - 1, end];
    if matches!(mode, "lt" | "ge" | "gt" | "le") {
        // `==` and `!=` never meet a count past their end.
        all.extend([end + 1, end + 50]);
    }
    all
}

/// Runs every mode from every start over lists of `sizes` and checks how each
/// run ends against [`expected`], under the heap check.
fn check(name: &str, binary: &std::path::Path, sizes: &[i64]) {
    let mut failures = Vec::new();
    for mode in MODES {
        for &n in sizes {
            for start in starts(mode) {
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

/// **A loop counting up to a constant answers as written**, from any start,
/// over lists shorter than its count, as long, and longer. It stops with an
/// overflow or a division by zero exactly where one happens. Under the heap
/// check.
#[test]
fn bounded_loops_answer_as_written() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("bounded-loops", PROGRAM);
        check(backend, &binary, &[0, 5, 9, 40, 79, 80, 81, 90]);
    }
}

/// **The loops answer the same in a program `buri build --release` made.**
#[test]
fn bounded_loops_answer_as_written_when_built_by_the_cli() {
    if crate::e2e::build_modes().iter().all(|(b, _)| *b != "llvm") {
        return;
    }
    let (_dir, binary) =
        crate::shared::buri_built("native-bounded-loops", "cli", PROGRAM, &["--release"]);
    check("cli", &binary, &[9, 81]);
}

/// **A square of a grid scan costs few instructions**, counted rather than
/// timed.
///
/// In instructions a square, on LLVM on arm64, it measured 16 while each
/// square checked its three indices and its count, and 11 once a copy of the
/// loop counting up to 81 inside its lists skipped them. The bound sits about
/// halfway.
#[test]
fn a_grid_square_costs_few_instructions() {
    const SCANS: u64 = 20_000;
    let rounds = SCANS.to_string();
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("bounded-loop-costs", PROGRAM);
        let mut acc = 0;
        for _ in 0..SCANS {
            let mut row = acc % 1_000_003;
            let xs: Vec<i64> = (0..81).map(|x| x * 7 % 13 + 1).collect();
            for i in 0..81usize {
                if xs[i] % 3 == 0 {
                    row = row * 3 % 1_000_003 + xs[i / 9] + xs[i % 9] * 2;
                }
            }
            acc = row;
        }
        let want = format!("{acc}\n");
        let (per, _) = per_op(
            backend,
            &binary,
            "scans",
            &["81", &rounds],
            SCANS * 81,
            &want,
        );
        eprintln!("{backend}: {per:?} instructions a square");
        let bounded = backend == "llvm" && cfg!(target_arch = "aarch64");
        if let Some(per) = per.filter(|&p| bounded && p > BOUND) {
            failures.push(format!(
                "{backend}: {per} instructions a square, over {BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// [`a_grid_square_costs_few_instructions`]'s bound.
const BOUND: u64 = 13;
