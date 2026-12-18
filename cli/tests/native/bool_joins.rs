//! A `Bool` made on each side of a test and tested again where the two
//! sides meet, natively, on every native backend built in: what the programs
//! answer, and what a step costs, counted rather than timed.

use crate::collection_costs::steps_cost;
use crate::shared::{heap_checked, ran_command};
use std::process::Command;

/// `k` steps of `number.min` of two numbers, summed. `min` tests whether
/// `compare` answered `.Greater`, which makes a `Bool` on each side of that
/// test, and then tests the `Bool`. `main` takes `k` and prints the sum.
const LOWS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/number" import * as number;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn lows(i: Int, k: Int, acc: Int): Int {
  if (i >= k) {
    acc
  } else {
    lows(i + 1, k, (acc + number.min(i * 7 % 13, i * 5 % 11)) % 1000000007)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  io.println(ctx, "${lows(0, k, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`LOWS`] prints for `k` steps.
fn lows_answer(k: u64) -> String {
    let sum: u64 = (0..k).map(|i| (i * 7 % 13).min(i * 5 % 11)).sum();
    format!("{}\n", sum % 1_000_000_007)
}

/// The two counts of steps [`LOWS_BOUND`] is measured between.
const LOWS_STEPS: (u64, u64) = (10_000, 40_000);

/// What one step of [`LOWS`] costs on the copy-and-patch backend, in
/// instructions. Each side of the first test wrote its `Bool` to a slot, and
/// the second test read it back: 55.1 instructions a step. Each side going
/// straight to the arm the second test picks, 53.0, and making no `Bool`,
/// 51.5.
const LOWS_BOUND: f64 = 52.5;

/// **A test of a `Bool` each side of an earlier test made goes straight to
/// the arm it picks**, and makes no `Bool`.
#[test]
fn a_bool_tested_where_it_was_made_is_not_made() {
    let (fewer, more) = LOWS_STEPS;
    let steps = more - fewer;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("bool-joins", LOWS);
        for k in [0, 1, 2, 100] {
            steps_cost(backend, &binary, (k, k), lows_answer);
        }
        let n = steps_cost(backend, &binary, LOWS_STEPS, lows_answer);
        let each = n.map(|n| n as f64 / steps as f64);
        eprintln!("{backend}: {each:?} instructions a step");
        if backend == "stencil" && each.is_some_and(|e| e > LOWS_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions a step, over {LOWS_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Counts the steps below `k` an opener or a closer, where `bracesOnly` asks
/// for steps of `0` and `4` alone. `counted` is a `Bool` made on each side of
/// its `||` and tested by both of the `&&`s after it. `main` takes `k`, and
/// counts every kind when a second argument is given.
const OPENS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn opens(i: Int, k: Int, depth: Int, bracesOnly: Bool): Int {
  if (i >= k) {
    depth
  } else {
    let t = i * 7 % 6;
    let counted = bracesOnly == false || t == 0 || t == 4;
    if (counted && t < 3) {
      opens(i + 1, k, depth + 1, bracesOnly)
    } else if (counted && t > 3) {
      opens(i + 1, k, depth - 2, bracesOnly)
    } else {
      opens(i + 1, k, depth, bracesOnly)
    }
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let k = args.first().andThen(fn(s) => s.toInt()).withDefault(0);
  io.println(ctx, "${opens(0, k, 0, args.length() < 2)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`OPENS`] prints for `k` steps.
fn opens_answer(k: i64, braces_only: bool) -> String {
    let depth: i64 = (0..k)
        .map(|i| {
            let t = i * 7 % 6;
            let counted = !braces_only || t == 0 || t == 4;
            if counted && t < 3 {
                1
            } else if counted && t > 3 {
                -2
            } else {
                0
            }
        })
        .sum();
    format!("{depth}\n")
}

/// **A `Bool` made on each side of a test answers every later test of it**,
/// on each side.
#[test]
fn a_bool_made_on_each_side_answers_every_later_test() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("bool-joins-opens", OPENS);
        for k in [0, 1, 6, 100] {
            for braces_only in [true, false] {
                let mut args = vec![k.to_string()];
                if !braces_only {
                    args.push("all".to_string());
                }
                let ran = ran_command(heap_checked(Command::new(&binary).args(&args)));
                assert_eq!(ran.status, 0, "{backend} {args:?}: {}", ran.stderr);
                assert_eq!(
                    ran.stdout,
                    opens_answer(k, braces_only),
                    "{backend} {args:?}: {}",
                    ran.stderr
                );
            }
        }
    }
}
