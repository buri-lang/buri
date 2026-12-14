//! Small functions of another unit, such as `number.min`, which a release
//! build copies into each unit that calls them so LLVM can inline them: what
//! programs that call them answer on every native backend, and what a call
//! costs, counted rather than timed. `release::editing_a_copied_function_rebuilds_its_callers`
//! checks that an edit reaches the callers.

use crate::collection_costs::steps_cost;
use crate::shared::{heap_checked, ran_command};
use std::process::Command;

/// Prints one line of `core/number`'s small functions at `Int` and `Float`,
/// with operands read from a list so nothing folds them before the backend.
const ANSWERS: &str = r#"
from "core/io" import * as io;
from "core/str" import * as str;
from "core/number" import * as number;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let xs = [7, -7, 2, 0];
  let a = xs.get(0).withDefault(0);
  let b = xs.get(1).withDefault(0);
  let c = xs.get(2).withDefault(0);
  let f = a.toF64() / 2.0;
  let g = b.toF64() / 4.0;
  let first = str.format(ctx, "${number.min(a, c)} ${number.max(b, c)} ${number.clamp(b, c, a)}");
  let second = str.format(ctx, "${number.divideFloor(b, c)} ${number.remainderEuclidean(b, c)}");
  let third = str.format(ctx, "${number.divideEuclidean(b, c)} ${number.divideCeiling(a, c)} ${number.min(f, g)}");
  let fourth = str.format(ctx, "${number.max(f, g)} ${number.absoluteDifference(a, b)}");
  io.println(ctx, "${first} ${second} ${third} ${fourth}").mapErr(fn(_e) => "stdout")
}
"#;

/// **Programs calling another unit's small functions answer the same on every
/// backend**, under the heap check.
#[test]
fn small_functions_of_another_unit_answer_the_same() {
    let want = "2 2 2 -4 1 -4 4 -1.75 3.5 14\n";
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("cross-unit-answers", ANSWERS);
        let ran = ran_command(heap_checked(&mut Command::new(&binary)));
        assert_eq!(ran.status, 0, "{backend}: {}", ran.stderr);
        assert_eq!(ran.stdout, want, "{backend}");
    }
}

/// `main` takes a count `n` and sums `PICK(i % 7, 3)` over `i` below `n`.
/// `PICK(a, b)` is `number.min(a, b)` or the same test written in place
/// ([`by_hand`]).
const STEPS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/number" import * as number;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn steps(i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc } else { steps(i + 1, n, acc + PICK(i % 7, 3)) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let n = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  io.println(ctx, "${steps(0, n, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// [`STEPS`] through `number.min`.
fn called() -> String {
    STEPS.replace("PICK(i % 7, 3)", "number.min(i % 7, 3)")
}

/// [`STEPS`] with the test in place.
fn by_hand() -> String {
    STEPS.replace("PICK(i % 7, 3)", "(if (i % 7 > 3) { 3 } else { i % 7 })")
}

/// The two counts of steps [`STEPS`] takes, two million apart.
const STEP_COUNTS: (u64, u64) = (100_000, 2_100_000);

/// What [`STEPS`] prints after `n` steps: each run of seven adds
/// 0 + 1 + 2 + 3 + 3 + 3 + 3.
fn summed(n: u64) -> u64 {
    let part: u64 = (0..n % 7).map(|i| i.min(3)).sum();
    15 * (n / 7) + part
}

/// **A call of another unit's `number.min` costs what the test in place
/// costs in release.** It was a call: about 4 instructions a step more than
/// the test in place on LLVM, where it now inlines. The bound is 2, many
/// times the noise of two million steps. Copy-and-patch still calls; its
/// figures are printed, not bounded.
#[test]
fn a_call_of_another_units_small_function_costs_what_the_test_costs() {
    let (fewer, more) = STEP_COUNTS;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let per = |name: &str, source: &str| {
            let binary = build(name, source);
            let n = steps_cost(backend, &binary, STEP_COUNTS, |n| {
                format!("{}\n", summed(n))
            });
            n.map(|n| n / (more - fewer))
        };
        let called = per("cross-unit-called-steps", &called());
        let by_hand = per("cross-unit-by-hand-steps", &by_hand());
        eprintln!("{backend}: {called:?} and {by_hand:?} instructions a step");
        if backend != "llvm" {
            continue;
        }
        let bound = 2;
        if let Some((called, by_hand)) = called.zip(by_hand).filter(|(c, h)| *c > h + bound) {
            failures.push(format!(
                "{backend}: {called} instructions a step through `number.min`, \
                 {by_hand} in place, over {bound} apart"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
