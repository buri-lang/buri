//! The children of a shared node, taken apart by a `match`: what each step
//! answers, under the heap check, on every backend built in, and what a step
//! costs, counted rather than timed.

use crate::collection_costs::steps_cost;

/// `main` takes a count `n`, and takes the same node apart `n` times while
/// it is still held, so each step retains both children. The node is one of
/// a six-variant `Expr`, whose retain touches up to two boxes in each of
/// five variants.
const TAKES: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

enum Expr {
  Val(Int),
  Var(Str),
  Add(Expr, Expr),
  Mul(Expr, Expr),
  Pow(Expr, Expr),
  Ln(Expr),
}

fn flip(e: Expr): Expr {
  match (e) {
    .Add(f, g) => Expr.Mul(Expr.Add(g, f), f),
    _ => e,
  }
}

fn size(e: Expr): Int {
  match (e) {
    .Val(_) | .Var(_) => 1,
    .Ln(f) => 1 + size(f),
    .Add(f, g) | .Mul(f, g) | .Pow(f, g) => 1 + size(f) + size(g),
  }
}

fn top(e: Expr): Int {
  match (e) {
    .Mul(_, _) => 2,
    _ => 1,
  }
}

fn steps(e: Expr, i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc + size(e) } else { steps(e, i + 1, n, acc + top(flip(e))) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let n = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let e = Expr.Add(Expr.Ln(Expr.Val(n)), Expr.Pow(Expr.Var("x"), Expr.Val(2)));
  io.println(ctx, "${steps(e, 0, n, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// The two counts of steps [`TAKES`] makes.
const STEP_COUNTS: (u64, u64) = (100_000, 400_000);

/// **Taking a shared node apart retains its children in line in release.**
/// An `Expr`'s retain walks 9 places: its tag and eight boxes across five
/// variants. That was one past what the LLVM backend writes out in place, so
/// each child's retain spilled the child to the stack and called its type's
/// glue. deriv, which takes shared `Expr`s apart throughout, fell 6.6% once
/// it was written out.
///
/// The bound is on the instructions a step costs on LLVM, on macOS: 512
/// through the glue, 440 written out. It sits halfway, so it fails if the
/// retains go back to the glue. Copy-and-patch calls its glue either way; its
/// figures are printed, not bounded.
#[test]
fn taking_a_shared_node_apart_retains_its_children_in_line() {
    let (fewer, more) = STEP_COUNTS;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("shared-children-takes", TAKES);
        let n = steps_cost(backend, &binary, STEP_COUNTS, |n| {
            format!("{}\n", 2 * n + 6)
        });
        let per = n.map(|n| n / (more - fewer));
        eprintln!("{backend}: {per:?} instructions a step");
        if backend == "llvm" && per.is_some_and(|per| per > BOUND) {
            failures.push(format!(
                "{backend}: {per:?} instructions a step, over {BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// See [`taking_a_shared_node_apart_retains_its_children_in_line`].
const BOUND: u64 = 476;
