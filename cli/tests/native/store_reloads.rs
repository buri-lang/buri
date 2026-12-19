//! A value one stencil stores and the next reads straight back, natively, on
//! every native backend built in and in a dev build: what the program
//! answers, and what a step costs, counted rather than timed.

use crate::collection_costs::steps_cost;
use crate::dev_steps::{dev_built, dev_step_cost};

/// `k` steps of a loop that computes a value, stores it, and tests it at
/// once. `main` takes `k` and prints the loop's answer.
const WALK: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn walk(i: Int, n: Int, acc: Int): Int {
  if (i >= n) {
    acc
  } else {
    let j = acc * 5 + i;
    let k = if (j > 1000000) { j % 1000003 } else { j };
    walk(i + 1, n, k)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  io.println(ctx, "${walk(0, k, 1)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`WALK`] prints for `k` steps.
fn walk_answer(k: u64) -> String {
    let mut acc: u64 = 1;
    for i in 0..k {
        let j = acc * 5 + i;
        acc = if j > 1_000_000 { j % 1_000_003 } else { j };
    }
    format!("{acc}\n")
}

/// The two counts of steps [`WALK_BOUND`] is measured between.
const WALK_STEPS: (u64, u64) = (100_000, 400_000);

/// What one step of [`WALK`] costs on the copy-and-patch backend, in
/// instructions. The test of `j` loaded it from the slot the step before had
/// just stored it in: 24.5 instructions a step. Read from the register the
/// store left it in, 23.5.
const WALK_BOUND: f64 = 24.0;

/// **A value stored and read straight back is read from the register that
/// held it**, not loaded again.
#[test]
fn a_value_stored_and_read_straight_back_is_not_loaded_again() {
    let (fewer, more) = WALK_STEPS;
    let steps = more - fewer;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("store-reloads-walk", WALK);
        for k in [0, 1, 7, 1000] {
            steps_cost(backend, &binary, (k, k), walk_answer);
        }
        let n = steps_cost(backend, &binary, WALK_STEPS, walk_answer);
        let each = n.map(|n| n as f64 / steps as f64);
        eprintln!("{backend}: {each:?} instructions a step");
        if backend == "stencil" && each.is_some_and(|e| e > WALK_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions a step, over {WALK_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `k` steps of a loop that computes a `Float`, stores it, and tests it at
/// once. `main` takes `k` and prints how many steps took the first arm.
const FLOATS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn walk(i: Int, k: Int, x: Float, n: Int): Int {
  if (i >= k) {
    n
  } else {
    let d = x * 1.5 - 2.0;
    if (d < 0.0) { walk(i + 1, k, x + 1.25, n + 1) } else { walk(i + 1, k, d * 0.25, n) }
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  io.println(ctx, "${walk(0, k, 0.0, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`FLOATS`] prints for `k` steps.
fn floats_answer(k: u64) -> String {
    let (mut x, mut n) = (0.0f64, 0u64);
    for _ in 0..k {
        let d = x * 1.5 - 2.0;
        if d < 0.0 {
            x += 1.25;
            n += 1;
        } else {
            x = d * 0.25;
        }
    }
    format!("{n}\n")
}

/// The two counts of steps [`FLOATS_BOUND`] is measured between.
const FLOATS_STEPS: (u64, u64) = (100_000, 1_100_000);

/// What one step of [`FLOATS`] costs in a dev build, in instructions. The
/// test of `d` loaded it from the slot the step had just stored it in: 25.7
/// instructions a step. Read from the register the store left it in, 24.7.
const FLOATS_BOUND: f64 = 25.2;

/// **A `Float` stored and read straight back is read from the register that
/// held it** in a dev build, not loaded again.
#[test]
fn a_float_stored_and_read_straight_back_is_not_loaded_again() {
    if !crate::stencil::supported() {
        return;
    }
    let (_dir, binary) = dev_built("floats", FLOATS);
    let each = dev_step_cost(&binary, FLOATS_STEPS, floats_answer);
    eprintln!("dev: {each:?} instructions a step");
    assert!(
        each.is_none_or(|e| e <= FLOATS_BOUND),
        "{each:?} instructions a step, over {FLOATS_BOUND}"
    );
}
