//! A value one stencil stores and the next reads straight back, natively, on
//! every native backend built in: what the program answers, and what a step
//! costs, counted rather than timed.

use crate::collection_costs::steps_cost;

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
