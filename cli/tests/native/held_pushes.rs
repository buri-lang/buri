//! A loop that pushes onto a list it was handed and holds alone, natively:
//! what it answers, and what a push costs, counted rather than timed.

use crate::collection_costs::per_op;

/// `main` takes a mode and a count `n`. In the `rows` mode it builds `n`
/// rows of 16 numbers, one after another, each from the last one the way a
/// table of edit distances is: a loop starts each row from a list of one
/// number and pushes once for each of the last row's other 15 numbers,
/// reading the row's own last number for each. It adds up each row's last
/// number. In `none` it does nothing.
const ROWS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn start<C: Allocator>(ctx: C, i: Int, acc: [Int]): [Int] {
  if (i == 16) { acc } else { start(ctx, i + 1, acc.push(ctx, i)) }
}

fn row<C: Allocator>(ctx: C, prev: [Int], j: Int, cur: [Int]): [Int] {
  match (prev.get(j)) {
    .None => cur,
    .Some(p) => row(ctx, prev, j + 1, cur.push(ctx, (p + cur.last().withDefault(0)) % 1000)),
  }
}

fn rows<C: Allocator>(ctx: C, i: Int, n: Int, prev: [Int], total: Int): Int {
  if (i >= n) {
    total
  } else {
    let next = row(ctx, prev, 1, [i % 10]);
    rows(ctx, i + 1, n, next, (total + next.getOr(15, 0)) % 10000)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let n = args.get(1).andThen(fn(s) => s.toInt()).withDefault(0);
  let total = match (args.first().withDefault("")) {
    "rows" => rows(ctx, 0, n, start(ctx, 0, []), 0),
    _ => 0,
  };
  io.println(ctx, "${total}").mapErr(fn(_e) => "stdout")
}
"#;

/// How many rows [`ROWS`] builds.
const ROUNDS: u64 = 100_000;

/// What [`ROWS`] prints for `rows` [`ROUNDS`], worked out the same way.
fn answer() -> String {
    let mut prev: Vec<u64> = (0..16).collect();
    let mut total = 0;
    for i in 0..ROUNDS {
        let mut cur = vec![i % 10];
        for p in &prev[1..] {
            cur.push((p + cur[cur.len() - 1]) % 1000);
        }
        total = (total + cur[15]) % 10_000;
        prev = cur;
    }
    format!("{total}\n")
}

/// How many instructions a row of [`ROWS`] may cost in release: 994 on
/// arm64. Testing each push's count and flags, and dropping the list it read
/// through the count's own test, cost 1139.
const LLVM_ROW_BOUND: u64 = 1060;

/// **A push onto a list the loop holds alone tests only its room**, in
/// release: the list it was handed is its own, so the push needn't test the
/// list's count and flags, nor count the list again for its answer only to
/// drop the one it read.
#[test]
fn a_push_onto_a_list_held_alone_tests_only_its_room() {
    let want = answer();
    let n = ROUNDS.to_string();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("held-pushes-cost", ROWS);
        let (instructions, _) = per_op(backend, &binary, "rows", &[&n], ROUNDS, &want);
        eprintln!("{backend} rows: {instructions:?} instructions a row");
        if let (Some(instructions), "llvm") = (instructions, backend) {
            assert!(
                instructions <= LLVM_ROW_BOUND,
                "llvm rows: {instructions} instructions a row, over {LLVM_ROW_BOUND}"
            );
        }
    }
}
