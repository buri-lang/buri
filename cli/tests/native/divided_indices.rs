//! A scan of a 9-by-9 board that reads each square's row, column and box
//! through `i / 9`, `i % 9` and a helper, natively, on every native backend
//! built in: what it answers, and what a square costs, counted rather than
//! timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// `main` takes a mode, a count of rounds `r` and the board's side, `9`,
/// which LLVM can't see, so it can't see the lists' lengths either. Mode `run` scans the board
/// `r` times, from a square that changes with the round, as sudoku's
/// `mostConstrained` does from wherever its caller starts it, changing one
/// row's mask before each scan, and answers the total of what the scans
/// count.
const PROGRAM: &str = r#"
from "core/bits" import * as bits;
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn boxOf(i: Int): Int {
    i / 9 / 3 * 3 + i % 9 / 3
}

fn scan(grid: [Int], rows: [Int], cols: [Int], boxes: [Int], i: Int, acc: Int): Int {
    if (i == 81) {
        acc
    } else if (grid.getOr(i, 0) != 0) {
        scan(grid, rows, cols, boxes, i + 1, acc)
    } else {
        let used = rows.getOr(i / 9, 0) | cols.getOr(i % 9, 0) | boxes.getOr(boxOf(i), 0);
        scan(grid, rows, cols, boxes, i + 1, acc + bits.popCount(~used & 0x1FF))
    }
}

fn rounds<C: Allocator>(ctx: C, grid: [Int], rows: [Int], cols: [Int], boxes: [Int], k: Int, acc: Int): Int {
    if (k == 0) {
        acc
    } else {
        let changed = rows.replaceAt(ctx, k % 9, k % 512);
        let total = (acc + scan(grid, changed, cols, boxes, k % 3, 0)) % 1000000007;
        rounds(ctx, grid, changed, cols, boxes, k - 1, total)
    }
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
    let args = env.arguments(ctx);
    let r = args.get(1).andThen(fn(s) => s.toInt()).withDefault(0);
    let side = args.get(2).andThen(fn(s) => s.toInt()).withDefault(0);
    let grid = list.range(ctx, 0, side * side).map(ctx, fn(x) => if (x % 3 == 0) { 0 } else { x });
    let masks = list.range(ctx, 0, side).map(ctx, fn(x) => x * 37 % 512);
    let answer = match (args.first().withDefault("none")) {
        "run" => rounds(ctx, grid, masks, masks.map(ctx, fn(m) => m * 3 % 512), masks.map(ctx, fn(m) => m * 5 % 512), r, 0),
        _ => 0,
    };
    io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`PROGRAM`] answers in mode `run` after `r` rounds.
fn expected(r: i64) -> i64 {
    let grid: Vec<i64> = (0..81).map(|x| if x % 3 == 0 { 0 } else { x }).collect();
    let mut rows: Vec<i64> = (0..9).map(|x| x * 37 % 512).collect();
    let cols: Vec<i64> = rows.iter().map(|m| m * 3 % 512).collect();
    let boxes: Vec<i64> = rows.iter().map(|m| m * 5 % 512).collect();
    let mut acc = 0;
    for k in (1..=r).rev() {
        rows[(k % 9) as usize] = k % 512;
        let mut total = 0;
        for i in (k % 3) as usize..81 {
            if grid[i] == 0 {
                let used = rows[i / 9] | cols[i % 9] | boxes[i / 27 * 3 + i % 9 / 3];
                total += i64::from((!used & 0x1FF).count_ones());
            }
        }
        acc = (acc + total) % 1_000_000_007;
    }
    acc
}

/// Runs a few round counts and checks each answer against [`expected`],
/// under the heap check.
fn check(name: &str, binary: &std::path::Path) {
    let mut failures = Vec::new();
    for r in [0, 1, 2, 9, 40] {
        let args = ["run".to_string(), r.to_string(), "9".to_string()];
        let out = ran_command(heap_checked(std::process::Command::new(binary).args(&args)));
        let want = format!("{}\n", expected(r));
        if out.status != 0 || out.stdout != want {
            failures.push(format!(
                "{name} {args:?}: {:?}, want {want:?}: {}",
                out.stdout, out.stderr
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// **A board scan through divided indices answers as written.**
#[test]
fn divided_indices_answer_as_written() {
    for (backend, build) in crate::e2e::probed_backends() {
        check(backend, &build("divided-indices", PROGRAM));
    }
}

/// **A board scan through divided indices answers the same in a program
/// `buri build --release` made.**
#[test]
fn divided_indices_answer_as_written_when_built_by_the_cli() {
    if crate::e2e::build_modes().iter().all(|(b, _)| *b != "llvm") {
        return;
    }
    let (_dir, binary) =
        crate::shared::buri_built("native-divided-indices", "cli", PROGRAM, &["--release"]);
    check("cli", &binary);
}

/// **A square read through divided indices checks nothing**, counted rather
/// than timed.
///
/// In instructions a hundred squares, on LLVM on arm64: about 1350 while the
/// box's helper stayed a call in the loop's copy and its divisions were
/// signed, and about 1318 once the helper was pasted in and a division of an
/// index that is never negative divided unsigned. The bound sits about
/// halfway.
#[test]
fn a_divided_index_checks_nothing() {
    const ROUNDS: i64 = 4000;
    let want = expected(ROUNDS);
    let r = ROUNDS.to_string();
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("divided-index-costs", PROGRAM);
        let (per, _) = per_op(
            backend,
            &binary,
            "run",
            &[&r, "9"],
            ROUNDS as u64 * 81 / 100,
            &format!("{want}\n"),
        );
        eprintln!("{backend}: {per:?} instructions a hundred squares");
        let bounded = backend == "llvm" && cfg!(target_arch = "aarch64");
        if let Some(per) = per.filter(|&p| bounded && p > BOUND) {
            failures.push(format!(
                "{backend}: {per} instructions a hundred squares, over {BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// [`a_divided_index_checks_nothing`]'s bound.
const BOUND: u64 = 1334;
