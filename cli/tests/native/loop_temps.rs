//! A function with two loops, one whose variables stay in registers and one
//! that calls out, natively, on every native backend built in: what it
//! answers, and what a round of both costs, counted rather than timed.

use crate::collection_costs::steps_cost;

/// `main` takes a count of rounds and, after it, a count `n`, `50` if none.
/// `total` builds `n` records, each with a number worked out from its index
/// and the index as text, in a loop that calls out for the text, and then
/// folds them into one sum in a loop that calls nothing, whose variables stay
/// in registers. Each round sums them again, at another `k`.
const TOTALS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct P { x: Int, name: Str }

fn total<C: Allocator>(ctx: C, n: Int, k: Int): Int {
  let ps = list.range(ctx, 0, n).mapCtx(ctx, fn(c, i) => P { x: (i * k + 3) % 1000 - i % 7, name: str.fromInt(c, i) });
  ps.fold(fn(a, p) => (a + p.x + p.name.length()) % 1000000007, 0)
}

fn rounds<C: Allocator>(ctx: C, n: Int, r: Int, acc: Int): Int {
  if (r == 0) { acc } else { rounds(ctx, n, r - 1, (acc + total(ctx, n, r + 6)) % 1000000007) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let r = args.first().andThen(fn(a) => a.toInt()).withDefault(0);
  let n = args.get(1).andThen(fn(a) => a.toInt()).withDefault(50);
  io.print(ctx, str.format(ctx, "${rounds(ctx, n, r, 0)}\n")).mapErr(fn(_e) => "stdout")
}
"#;

/// What `main` prints for `r` rounds of `n`, worked out here.
fn total(r: i64, n: i64) -> String {
    let sum = (1..=r).rev().fold(0i64, |acc, r| {
        let k = r + 6;
        let one = (0..n).fold(0i64, |a, i| {
            let x = (i * k + 3) % 1000 - i % 7;
            (a + x + i.to_string().len() as i64) % 1_000_000_007
        });
        (acc + one) % 1_000_000_007
    });
    format!("{sum}\n")
}

/// **A function with a loop that keeps its variables in registers still
/// answers right in its other loops.** The records' numbers and texts at
/// every count up to 40, and over three rounds at a count past where the sum
/// wraps. Under the heap check, so every text is released once.
#[test]
fn a_loop_beside_one_in_registers_answers_right() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("loop-temps-totals", TOTALS);
        for (r, n) in (0..=40).map(|n| (1, n)).chain([(3, 300_000)]) {
            let ran = crate::shared::ran_command(crate::shared::heap_checked(
                std::process::Command::new(&binary).args([r.to_string(), n.to_string()]),
            ));
            assert_eq!(ran.status, 0, "{backend} {r} {n}: {}", ran.stderr);
            assert_eq!(ran.stdout, total(r, n), "{backend} {r} {n}");
        }
    }
}

/// The two counts of rounds of 50 elements [`STEP_BOUND`] is measured
/// between.
const STEPS: (u64, u64) = (200, 40_200);

/// What a round of `total` costs on the copy-and-patch backend, in
/// instructions. It measured 5,152 to 5,156 while the loop that calls out
/// worked its numbers out through the frame, and 5,052 to 5,055 with
/// registers for them. The bound sits 35 above, where runs differ by under
/// 2, under load too, and the frame back would add about 100. At a tenth of
/// the rounds, a run under load once measured 5,098.
///
/// Integer overflow checks (SPEC 6.2) raised it to 5,275.3 alone and 5,299.7
/// in the full suite, one instruction for each check the loop requires.
/// Counted from outside, the same binary read up to 5,302.7 under load;
/// counted inside it with ASLR off (`harness/counted.rs`), 5,300.2 to 5,300.7
/// under a cold parallel `cargo build`, but over 5,301 in 1.9% of
/// measurements at load 15. Waiting for a performance core, counting in the
/// real-time band and taking the fewest of [`crate::counted::RUNS`] runs the
/// kernel didn't switch away from brought that to none of 480 at load 32.
const STEP_BOUND: f64 = 5_301.0;

/// **A loop's arithmetic has every register the loops beside it leave
/// free.** The registers a loop's variables are kept in were taken from the
/// arithmetic of the whole function, so the loop that calls out, whose own
/// variables stay in the frame, worked its numbers out through the frame
/// too. Each loop now gives up only its own.
#[test]
fn a_loop_keeps_registers_only_from_its_own_arithmetic() {
    let (fewer, more) = STEPS;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("loop-temps-steps", TOTALS);
        let n = steps_cost(backend, &binary, STEPS, |r| total(r as i64, 50));
        let each = n.map(|n| n as f64 / (more - fewer) as f64);
        eprintln!("{backend}: {each:?} instructions a round");
        if backend == "stencil" && each.is_some_and(|e| e > STEP_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions a round, over {STEP_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
