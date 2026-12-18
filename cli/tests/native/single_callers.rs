//! A large function called from one place, inside another function's loop,
//! natively, on every native backend built in: what it answers, and what a
//! call costs, counted rather than timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// `main` takes a mode and a count of generations `g`. Mode `squares` steps
/// a 64 by 64 board of Conway's life, wrapping at the edges, `g` times, each
/// generation one `list.generate` whose function counts a square's
/// neighbours. It answers a hash of the last board. Mode `rounds` hashes
/// the first board `g` times, a large loop called only inside another.
const PROGRAM: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

let W: Int = 64;

fn seeded<C: Allocator>(ctx: C, board: [U8], seed: Int, i: Int): [U8] {
    if (i == W * W) {
        board
    } else {
        let next = seed * 48271 % 2147483647;
        let alive: U8 = if (next % 10 < 3) { 1 } else { 0 };
        seeded(ctx, board.push(ctx, alive), next, i + 1)
    }
}

fn at(board: [U8], y: Int, x: Int): Int {
    board.getOr(y * W + x, 0).toI64()
}

fn step(board: [U8], i: Int): U8 {
    let y = i / W;
    let x = i % W;
    let ym = (y + W - 1) % W;
    let yp = (y + 1) % W;
    let xm = (x + W - 1) % W;
    let xp = (x + 1) % W;
    let n = at(board, ym, xm)
        + at(board, ym, x)
        + at(board, ym, xp)
        + at(board, y, xm)
        + at(board, y, xp)
        + at(board, yp, xm)
        + at(board, yp, x)
        + at(board, yp, xp);
    if (n == 3 || n == 2 && at(board, y, x) == 1) { 1 } else { 0 }
}

fn tally(board: [U8], i: Int, acc: Int): Int {
    if (i == W * W) {
        acc
    } else {
        let y = i / W;
        let x = i % W;
        let ym = (y + W - 1) % W;
        let yp = (y + 1) % W;
        let xm = (x + W - 1) % W;
        let xp = (x + 1) % W;
        let n = at(board, ym, xm) * 1
            + at(board, ym, x) * 2
            + at(board, ym, xp) * 3
            + at(board, y, xm) * 4
            + at(board, y, xp) * 5
            + at(board, yp, xm) * 6
            + at(board, yp, x) * 7
            + at(board, yp, xp) * 8
            + at(board, y, x) * 9
            + at(board, ym, ym) * 10
            + at(board, yp, yp) * 11
            + x * y % 13;
        tally(board, i + 1, (acc * 31 + n * (i % 7 + 1)) % 1000000007)
    }
}

fn rounds(board: [U8], r: Int, acc: Int): Int {
    if (r == 0) { acc } else { rounds(board, r - 1, (acc * 17 + tally(board, 0, r)) % 1000000007) }
}

fn run<C: Allocator>(ctx: C, board: [U8], g: Int): [U8] {
    if (g == 0) {
        board
    } else {
        run(ctx, list.generate(ctx, W * W, fn(i) => step(board, i)), g - 1)
    }
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
    let args = env.arguments(ctx);
    let g = args.get(1).andThen(fn(s) => s.toInt()).withDefault(0);
    let answer = match (args.first().withDefault("none")) {
        "squares" => run(ctx, seeded(ctx, [], 42, 0), g)
            .fold(fn(h, c) => (h * 31 + c.toI64()) % 1000000007, 0),
        "rounds" => rounds(seeded(ctx, [], 42, 0), g, 0),
        _ => 0,
    };
    io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// The side of [`PROGRAM`]'s board.
const W: usize = 64;

/// The first board [`PROGRAM`] makes.
fn seeded() -> Vec<i64> {
    let mut seed: i64 = 42;
    (0..W * W)
        .map(|_| {
            seed = seed * 48271 % 2_147_483_647;
            i64::from(seed % 10 < 3)
        })
        .collect()
}

/// What [`PROGRAM`] answers in mode `rounds` for `g`.
fn rounds(g: u64) -> i64 {
    let board = seeded();
    let near = |i: usize, dy: usize, dx: usize| board[(i / W + dy) % W * W + (i % W + dx) % W];
    (1..=g).rev().fold(0, |acc, r| {
        let t = (0..W * W).fold(r as i64, |t, i| {
            let n: i64 = [(W - 1, W - 1), (W - 1, 0), (W - 1, 1), (0, W - 1)]
                .into_iter()
                .chain([(0, 1), (1, W - 1), (1, 0), (1, 1), (0, 0)])
                .zip(1..)
                .map(|((dy, dx), k)| near(i, dy, dx) * k)
                .sum();
            let (y, x) = (i / W, i % W);
            let (ym, yp) = ((y + W - 1) % W, (y + 1) % W);
            let n = n + board[ym * W + ym] * 10 + board[yp * W + yp] * 11 + (x * y % 13) as i64;
            (t * 31 + n * (i as i64 % 7 + 1)) % 1_000_000_007
        });
        (acc * 17 + t) % 1_000_000_007
    })
}

/// What [`PROGRAM`] answers in mode `squares` after `g` generations.
fn expected(g: u64) -> i64 {
    let mut board = seeded();
    for _ in 0..g {
        board = (0..W * W)
            .map(|i| {
                let (y, x) = (i / W, i % W);
                let near = |dy: usize, dx: usize| board[(y + dy) % W * W + (x + dx) % W];
                let n: i64 = [(W - 1, W - 1), (W - 1, 0), (W - 1, 1), (0, W - 1)]
                    .into_iter()
                    .chain([(0, 1), (1, W - 1), (1, 0), (1, 1)])
                    .map(|(dy, dx)| near(dy, dx))
                    .sum();
                i64::from(n == 3 || n == 2 && board[i] == 1)
            })
            .collect();
    }
    board.iter().fold(0, |h, c| (h * 31 + c) % 1_000_000_007)
}

/// Runs a few counts of generations and checks what each answers against
/// [`expected`] and [`rounds`], in both modes, under the heap check.
fn check(name: &str, binary: &std::path::Path) {
    let mut failures = Vec::new();
    for (mode, g) in [0, 1, 2, 7]
        .into_iter()
        .flat_map(|g| [("squares", g), ("rounds", g)])
    {
        let args = [mode.to_string(), g.to_string()];
        let r = ran_command(heap_checked(std::process::Command::new(binary).args(&args)));
        let answer = if mode == "rounds" {
            rounds(g)
        } else {
            expected(g)
        };
        let want = format!("{answer}\n");
        if r.status != 0 || r.stdout != want {
            failures.push(format!(
                "{name} {args:?}: {:?}, want {want:?}: {}",
                r.stdout, r.stderr
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// **A large function called once inside a loop answers as written**, and
/// so does a large loop called inside another.
#[test]
fn single_callers_answer_as_written() {
    for (backend, build) in crate::e2e::probed_backends() {
        check(backend, &build("single-callers", PROGRAM));
    }
}

/// **A large function called once inside a loop answers the same in a
/// program `buri build --release` made.**
#[test]
fn single_callers_answer_as_written_when_built_by_the_cli() {
    if crate::e2e::build_modes().iter().all(|(b, _)| *b != "llvm") {
        return;
    }
    let (_dir, binary) =
        crate::shared::buri_built("native-single-callers", "cli", PROGRAM, &["--release"]);
    check("cli", &binary);
}

/// **A large function called from one place is inlined there**, counted
/// rather than timed.
///
/// In instructions a square, on LLVM on arm64: about 98 while the square's
/// function stayed a call, over the inliner's threshold, and about 68 once
/// a function no other unit names was internal to its own, so the inliner
/// took it as called once. The bound sits about halfway.
#[test]
fn a_single_caller_takes_its_callee_in() {
    const GENERATIONS: u64 = 60;
    let want = expected(GENERATIONS);
    let g = GENERATIONS.to_string();
    let squares = GENERATIONS * u64::try_from(W * W).unwrap();
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("single-caller-costs", PROGRAM);
        let (per, _) = per_op(
            backend,
            &binary,
            "squares",
            &[&g],
            squares,
            &format!("{want}\n"),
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

/// [`a_single_caller_takes_its_callee_in`]'s bound.
const BOUND: u64 = 83;
