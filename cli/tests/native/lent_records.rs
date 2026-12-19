//! A record of lists handed to a function that replaces elements of its
//! fields, by a caller that keeps the record for later, as a backtracking
//! search keeps its board: what it answers natively on every native backend
//! built in, and what a step costs, counted rather than timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// `place` answers a board with `d` written at `i` in `grid` and `d` folded
/// into the row of `i` in `rows`. By `names`: 1 writes a name at `i % 7` in
/// `names`, 2 starts them afresh, and 0 passes them on as they were.
/// `search` places `width` ways at each of `depth` levels, keeping the board
/// it placed on for the next way. An index past a list's end changes
/// nothing. `main` takes a mode (`plain`, `named`, `fresh` or `none`), the
/// width and the depth.
const PROGRAM: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Board {
    grid: [Int],
    rows: [Int],
    names: [Str],
}

fn place<C: Allocator>(ctx: C, b: Board, i: Int, d: Int, names: Int): Board {
    Board {
        grid: b.grid.replaceAt(ctx, i, d),
        rows: b.rows.updateAt(ctx, i / 4, fn(m) => m * 3 + d),
        names: if (names == 1) {
            b.names.replaceAt(ctx, i % 7, str.fromInt(ctx, d))
        } else if (names == 2) {
            ["z"]
        } else {
            b.names
        },
    }
}

fn score(b: Board): Int {
    let g = b.grid.fold(fn(a, x) => (a * 31 + x) % 1000003, 0);
    let r = b.rows.fold(fn(a, x) => (a * 31 + x) % 1000003, g);
    b.names.fold(fn(a, s) => (a * 31 + s.length()) % 1000003, r)
}

fn search<C: Allocator>(
    ctx: C,
    names: Int,
    b: Board,
    i: Int,
    depth: Int,
    width: Int,
    acc: Int,
): Int {
    if (depth == 0) {
        (acc * 7 + score(b)) % 1000000007
    } else if (i == width) {
        acc
    } else {
        let at = i * 5 + depth;
        let next = if (names == 1) { place(ctx, b, at, depth, 1) } else { place(ctx, b, at, depth, names) };
        let deeper = search(ctx, names, next, 0, depth - 1, width, acc);
        search(ctx, names, b, i + 1, depth, width, deeper)
    }
}

fn argAt(args: [Str], at: Int): Int { args.get(at).andThen(fn(s) => s.toInt()).withDefault(0) }

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
    let args = env.arguments(ctx);
    let mode = args.first().withDefault("none");
    let board = Board {
        grid: list.repeat(ctx, 0, 12),
        rows: list.repeat(ctx, 0, 3),
        names: ["a", "bb", "ccc", "dddd", "eeeee"],
    };
    let answer = if (mode == "none") {
        0
    } else {
        let names = if (mode == "named") { 1 } else if (mode == "fresh") { 2 } else { 0 };
        search(ctx, names, board, 0, argAt(args, 2), argAt(args, 1), 0)
    };
    io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

#[derive(Clone)]
struct Board {
    grid: Vec<i64>,
    rows: Vec<i64>,
    names: Vec<usize>,
}

fn place(b: &Board, i: i64, d: i64, names: &str) -> Board {
    let mut out = b.clone();
    if let Some(x) = usize::try_from(i).ok().and_then(|i| out.grid.get_mut(i)) {
        *x = d;
    }
    if let Some(m) = usize::try_from(i / 4)
        .ok()
        .and_then(|i| out.rows.get_mut(i))
    {
        *m = *m * 3 + d;
    }
    match names {
        "named" => {
            if let Some(s) = usize::try_from(i % 7)
                .ok()
                .and_then(|i| out.names.get_mut(i))
            {
                *s = d.to_string().len();
            }
        }
        "fresh" => out.names = vec![1],
        _ => {}
    }
    out
}

fn score(b: &Board) -> i64 {
    let g = b.grid.iter().fold(0, |a, x| (a * 31 + x) % 1_000_003);
    let r = b.rows.iter().fold(g, |a, x| (a * 31 + x) % 1_000_003);
    (b.names.iter()).fold(r, |a, s| (a * 31 + i64::try_from(*s).unwrap()) % 1_000_003)
}

/// What `search` answers, and how many boards it placed.
fn search(names: &str, b: &Board, depth: i64, width: i64, acc: i64, placed: &mut u64) -> i64 {
    if depth == 0 {
        return (acc * 7 + score(b)) % 1_000_000_007;
    }
    let mut acc = acc;
    for i in 0..width {
        *placed += 1;
        let next = place(b, i * 5 + depth, depth, names);
        acc = search(names, &next, depth - 1, width, acc, placed);
    }
    acc
}

/// What [`PROGRAM`] answers for `mode`, and the boards it places.
fn expected(mode: &str, width: i64, depth: i64) -> (i64, u64) {
    let board = Board {
        grid: vec![0; 12],
        rows: vec![0; 3],
        names: vec![1, 2, 3, 4, 5],
    };
    let mut placed = 0;
    let answer = search(mode, &board, depth, width, 0, &mut placed);
    (answer, placed)
}

/// Runs each mode and checks what they answer against [`expected`], under
/// the heap check.
fn check(name: &str, binary: &std::path::Path) {
    let mut failures = Vec::new();
    for mode in ["plain", "named", "fresh"] {
        for (width, depth) in [(0, 3), (1, 1), (2, 3), (3, 4), (4, 2)] {
            let args = [mode.to_string(), width.to_string(), depth.to_string()];
            let r = ran_command(heap_checked(std::process::Command::new(binary).args(&args)));
            let want = format!("{}\n", expected(mode, width, depth).0);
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

/// **A board placed on and kept answers as written**: each placement sees
/// the board it was given, never one a sibling wrote, including past each
/// list's end and with a list of text passed on, replaced or dropped.
#[test]
fn placements_answer_as_written() {
    for (backend, build) in crate::e2e::probed_backends() {
        check(backend, &build("lent-records", PROGRAM));
    }
}

/// **The placements answer the same in a program `buri build --release`
/// made.**
#[test]
fn placements_answer_as_written_when_built_by_the_cli() {
    if crate::e2e::build_modes().iter().all(|(b, _)| *b != "llvm") {
        return;
    }
    let (_dir, binary) =
        crate::shared::buri_built("native-lent-records", "cli", PROGRAM, &["--release"]);
    check("cli", &binary);
}

/// **A placement on a kept board counts nothing it gives back**, counted
/// rather than timed.
///
/// In instructions a placement, scoring included, on LLVM on arm64: 637
/// while each replace called the runtime's lent copy, 553 with a list of
/// `Int`s copied in line. The bound sits about halfway.
#[test]
fn a_placement_on_a_kept_board_takes_no_counts() {
    const WIDTH: i64 = 3;
    const DEPTH: i64 = 9;
    let (want, placed) = expected("plain", WIDTH, DEPTH);
    let (w, d) = (WIDTH.to_string(), DEPTH.to_string());
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("lent-record-costs", PROGRAM);
        let (per, _) = per_op(
            backend,
            &binary,
            "plain",
            &[&w, &d],
            placed,
            &format!("{want}\n"),
        );
        eprintln!("{backend}: {per:?} instructions a placement");
        let bounded = backend == "llvm" && cfg!(target_arch = "aarch64");
        if let Some(per) = per.filter(|&p| bounded && p > BOUND) {
            failures.push(format!(
                "{backend}: {per} instructions a placement, over {BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// [`a_placement_on_a_kept_board_takes_no_counts`]'s bound.
const BOUND: u64 = 595;
