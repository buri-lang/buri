//! An `Int` divided by a literal, natively in a dev build: what the program
//! answers, and what a step costs, counted rather than timed.

use crate::dev_steps::{dev_built, dev_step_cost};

/// `k` steps of a sum of `i * (i + 1) / 2` and `i / -3`. `main` takes `k`
/// and prints the sum.
const HALVES: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn halves(i: Int, k: Int, acc: Int): Int {
  if (i >= k) {
    acc
  } else {
    halves(i + 1, k, (acc + i * (i + 1) / 2 + i / -3) % 1000000007)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  io.println(ctx, "${halves(0, k, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`HALVES`] prints for `k` steps.
fn halves_answer(k: u64) -> String {
    let mut acc: i64 = 0;
    for i in 0..k as i64 {
        acc = (acc + i * (i + 1) / 2 + i / -3) % 1_000_000_007;
    }
    format!("{acc}\n")
}

/// The two counts of steps [`HALVES_BOUND`] is measured between.
const HALVES_STEPS: (u64, u64) = (100_000, 1_100_000);

/// What one step of [`HALVES`] costs in a dev build, in instructions. Each
/// division checked whether it was the minimum over `-1`, which a literal
/// divisor other than `-1` never is: 36 instructions a step. Without the
/// checks, 28.
const HALVES_BOUND: f64 = 32.0;

/// **A division by a literal other than `-1` checks for no overflow** in a
/// dev build: the quotient always fits.
#[test]
fn a_division_by_a_literal_checks_for_no_overflow() {
    if !crate::stencil::supported() {
        return;
    }
    let (_dir, binary) = dev_built("halves", HALVES);
    let each = dev_step_cost(&binary, HALVES_STEPS, halves_answer);
    eprintln!("dev: {each:?} instructions a step");
    assert!(
        each.is_none_or(|e| e <= HALVES_BOUND),
        "{each:?} instructions a step, over {HALVES_BOUND}"
    );
}
