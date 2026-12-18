//! A function that answers what the sides of a test pass to where they meet,
//! natively, on every native backend built in: what the programs answer, and
//! what a call costs, counted rather than timed.

use crate::collection_costs::steps_cost;

/// `k` calls of a loop that answers its sum when it ends, each of up to
/// three steps, summed. `main` takes `k` and prints the sum.
const SUMS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn inner(i: Int, k: Int, acc: Int): Int {
  if (i >= k) {
    acc
  } else {
    inner(i + 1, k, acc + i)
  }
}

fn outer(j: Int, n: Int, acc: Int): Int {
  if (j >= n) {
    acc
  } else {
    outer(j + 1, n, (acc + inner(0, j % 4, j)) % 1000000007)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  io.println(ctx, "${outer(0, k, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`SUMS`] prints for `k` calls.
fn sums_answer(k: u64) -> String {
    let sum: u64 = (0..k).map(|j| j + (0..j % 4).sum::<u64>()).sum();
    format!("{}\n", sum % 1_000_000_007)
}

/// The two counts of calls [`SUMS_BOUND`] is measured between.
const SUMS_STEPS: (u64, u64) = (10_000, 40_000);

/// What one call of [`SUMS`] costs on the copy-and-patch backend, in
/// instructions. The sum went to a slot of its own where the two sides of
/// the test met, and was copied on to the answer from there: 56.0
/// instructions a call. Written to the answer where they meet, 53.8.
const SUMS_BOUND: f64 = 55.0;

/// **What the sides of a test pass to where they meet is written where the
/// function answers it**, when that is all the meeting does.
#[test]
fn a_value_answered_where_two_ways_meet_is_written_as_the_answer() {
    let (fewer, more) = SUMS_STEPS;
    let steps = more - fewer;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("join-returns", SUMS);
        for k in [0, 1, 4, 100] {
            steps_cost(backend, &binary, (k, k), sums_answer);
        }
        let n = steps_cost(backend, &binary, SUMS_STEPS, sums_answer);
        let each = n.map(|n| n as f64 / steps as f64);
        eprintln!("{backend}: {each:?} instructions a call");
        if backend == "stencil" && each.is_some_and(|e| e > SUMS_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions a call, over {SUMS_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Functions whose answer is a parameter: the entry's own, returned as it
/// is (called through a function value and with a record, so it isn't
/// inlined away), and the join of an `if` or a `match` whose arms pass it a value made
/// before the test, made in the arm, or a record. `main` takes `k` and
/// prints each function's answer for it.
const SHAPES: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

enum Shape { Dot, Line(Int), Box(Int, Int) }

struct Span { lo: Int, hi: Int, wide: Bool }

fn same(x: Int): Int {
  x
}

fn keep(s: Span): Span {
  s
}

fn twice(f: fn(Int) => Int, x: Int): Int {
  f(f(x))
}

fn either(c: Bool, a: Int, b: Int): Int {
  let x = a * 3;
  let y = b * 5;
  if (c) { x } else { y }
}

fn pick(s: Shape, k: Int): Int {
  match (s) {
    .Dot => if (k > 3) { k * 2 } else { k + 7 },
    .Line(a) => if (a > k) { a - k } else { k - a },
    .Box(a, b) => if (a > b) { a * k } else { b * k },
  }
}

fn span(c: Bool, a: Int): Span {
  if (c) { Span { lo: a, hi: a + 1, wide: false } } else { Span { lo: a * 2, hi: same(a) + 9, wide: true } }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let s = span(k > 2, k);
  let t = keep(span(k > 9, k));
  io.println(ctx, "${twice(same, k)} ${either(k > 2, k, 4)} ${either(k > 9, k, 4)} ${pick(.Dot, k)} ${pick(.Line(5), k)} ${pick(.Box(2, 9), k)} ${pick(.Box(9, 2), k)} ${s.lo} ${s.hi} ${s.wide} ${t.lo} ${t.hi} ${t.wide}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`SHAPES`] prints for `k`.
fn shapes_answer(k: u64) -> String {
    let k = k as i64;
    let either = |c: bool, a: i64, b: i64| if c { a * 3 } else { b * 5 };
    let dot = if k > 3 { k * 2 } else { k + 7 };
    let line = if 5 > k { 5 - k } else { k - 5 };
    let boxed = |a: i64, b: i64| if a > b { a * k } else { b * k };
    let span = |c: bool| {
        if c {
            (k, k + 1, false)
        } else {
            (k * 2, k + 9, true)
        }
    };
    let (s, t) = (span(k > 2), span(k > 9));
    format!(
        "{k} {} {} {dot} {line} {} {} {} {} {} {} {} {}\n",
        either(k > 2, k, 4),
        either(k > 9, k, 4),
        boxed(2, 9),
        boxed(9, 2),
        s.0,
        s.1,
        s.2,
        t.0,
        t.1,
        t.2
    )
}

/// **A function answers what its sides pass to where they meet**, whichever
/// side, whatever it passes, and when it answers its own parameter.
#[test]
fn a_function_answers_what_either_side_passes_to_where_they_meet() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("join-returns-shapes", SHAPES);
        for k in [0, 1, 3, 4, 5, 10, 12] {
            steps_cost(backend, &binary, (k, k), shapes_answer);
        }
    }
}
