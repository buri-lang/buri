//! Remainders of a loop's counter by constants, each taken in its own arm of
//! a `match`: what the loop answers on every native backend built in, and
//! what a step costs, counted rather than timed.

/// `k` rounds of 1000 steps, each step picking an operation by `i % 5` and
/// taking another remainder of `i` in the arm it picked. `main` takes `k` and
/// prints a sum of the state.
const STEPS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

enum Op {
  Add(Int),
  Mul(Int),
  Neg,
  Skip,
  Pair(Int, Int),
}

struct St {
  acc: Int,
  steps: Int,
  last: Int,
}

fn op(i: Int): Op {
  match (i % 5) {
    0 => .Add((i + 1) % 13),
    1 => .Mul(i % 3 + 1),
    2 => .Neg,
    3 => .Skip,
    _ => .Pair(i % 7, i % 11),
  }
}

fn apply(s: St, o: Op): St {
  match (o) {
    .Add(k) => St { ..s, acc: (s.acc + k) % 1000003, steps: s.steps + 1 },
    .Mul(k) => St { ..s, acc: s.acc * k % 1000003, steps: s.steps + 1 },
    .Neg => St { ..s, acc: 1000003 - s.acc, last: s.acc },
    .Skip => s,
    .Pair(a, b) if a > b => St { ..s, acc: (s.acc + a - b) % 1000003 },
    .Pair(a, b) => St { ..s, last: a * b },
  }
}

fn run(s: St, i: Int, n: Int): St {
  if (i == n) { s } else { run(apply(s, op(i)), i + 1, n) }
}

fn rounds(s: St, k: Int): St {
  if (k == 0) { s } else { rounds(run(s, 0, 1000), k - 1) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let s = rounds(St { acc: 1, steps: 0, last: 0 }, k);
  io.println(ctx, "${s.acc + s.steps + s.last}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`STEPS`] prints for `k` rounds.
fn answer(k: u64) -> String {
    let (mut acc, mut steps, mut last) = (1i64, 0i64, 0i64);
    for i in (0..k).flat_map(|_| 0..1000i64) {
        match i % 5 {
            0 => (acc, steps) = ((acc + (i + 1) % 13) % 1000003, steps + 1),
            1 => (acc, steps) = (acc * (i % 3 + 1) % 1000003, steps + 1),
            2 => (acc, last) = (1000003 - acc, acc),
            3 => {}
            _ => {
                let (a, b) = (i % 7, i % 11);
                if a > b {
                    acc = (acc + a - b) % 1000003;
                } else {
                    last = a * b;
                }
            }
        }
    }
    format!("{}\n", acc + steps + last)
}

/// The two counts of rounds [`STEP_BOUND`] is measured between.
const ROUNDS: (u64, u64) = (100, 1100);

/// What a step of [`STEPS`] may cost on LLVM, in instructions. On arm64 it
/// measured 23.6 while codegen's loop strength reduction kept `i % 3 + 1` as
/// a counter of its own, an `add` every step, and 23.0 once a counter's
/// division was hidden from it. On x86_64 the same rewrite computed all five
/// remainders on every step. The bound sits between the two.
const STEP_BOUND: f64 = 23.35;

/// **A remainder of a loop's counter costs only in the arm that takes it.**
#[test]
fn a_counters_remainder_costs_only_in_its_own_arm() {
    let (fewer, more) = ROUNDS;
    let steps = (more - fewer) * 1000;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("counter-remainders", STEPS);
        let n = crate::collection_costs::steps_cost(backend, &binary, ROUNDS, answer);
        let each = n.map(|n| n as f64 / steps as f64);
        eprintln!("{backend}: {each:?} instructions a step");
        if backend == "llvm" && each.is_some_and(|e| e > STEP_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions a step, over {STEP_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
