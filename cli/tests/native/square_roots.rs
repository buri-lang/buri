//! A square root, natively, on every native backend built in: the root at
//! zero of either sign, below the normal range, at the top of it, of a
//! negative number and of either infinity, and what one costs, counted
//! rather than timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// `main` takes the mode and a count. `answers` prints the root of each of
/// ten numbers; `roots` adds up the roots of `0` up to the count.
const ROOTS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/math" import * as math;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn roots<C: Allocator>(ctx: C, shift: Float): Str {
  let xs = [0.0, -0.0, 1.0, 2.0, 0.25, 1e-310, 1e308, -1.0, 1.0 / 0.0, 0.0 - 1.0 / 0.0];
  xs.foldCtx(ctx, fn(c, acc: Str, x) => acc.concat(c, str.format(c, "${math.squareRoot(x + shift)}\n")), "")
}

fn sums(i: Int, n: Int, acc: Float): Float {
  if (i >= n) { acc } else { sums(i + 1, n, acc + math.squareRoot(i.toF64())) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let n = args.get(1).andThen(fn(s) => s.toInt()).withDefault(0);
  let answer = match (args.first()) {
    .Some("answers") => roots(ctx, n.toF64()),
    .Some("roots") => str.format(ctx, "${sums(0, n, 0.0)}"),
    _ => "0",
  };
  io.println(ctx, answer).mapErr(fn(_e) => "stdout")
}
"#;

/// What `answers` prints.
const ANSWERS: &str = concat!(
    "0.0\n",
    "0.0\n",
    "1.0\n",
    "1.4142135623730951\n",
    "0.5\n",
    "9.999999999999986e-156\n",
    "1e+154\n",
    "NaN\n",
    "inf\n",
    "NaN\n",
    "\n",
);

/// **A square root is the correctly rounded one on every backend.** Under
/// the heap check.
#[test]
fn a_square_root_is_the_correctly_rounded_one() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("square-root-answers", ROOTS);
        let ran = ran_command(heap_checked(
            std::process::Command::new(&binary).args(["answers", "0"]),
        ));
        assert_eq!(ran.status, 0, "{backend}: {}", ran.stderr);
        assert_eq!(ran.stdout, ANSWERS, "{backend}");
    }
}

/// **A square root is one instruction on the release backend.** It called the
/// runtime, which is one instruction too, so the call was all it cost.
///
/// In instructions a step on the release backend, a step went from 8 to 5.
/// The bound sits about halfway. Only the release backend is bounded.
#[test]
fn a_square_root_makes_no_call() {
    const STEPS: u64 = 1_000_000;
    const BOUND: u64 = 6;
    let steps = STEPS.to_string();
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("square-root-costs", ROOTS);
        let (n, _) = per_op(
            backend,
            &binary,
            "roots",
            &[&steps],
            STEPS,
            "666666166.4588418\n",
        );
        eprintln!("{backend}, roots: {n:?} instructions a step");
        if let Some(n) = n.filter(|&n| backend == "llvm" && n > BOUND) {
            failures.push(format!(
                "{backend} roots: {n} instructions a step, over {BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
