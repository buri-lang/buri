//! Reads of a list element with a default for an index past the end,
//! natively, on every native backend built in: what the programs answer, and
//! what a read costs, counted rather than timed.

use crate::collection_costs::steps_cost;
use crate::shared::ran_command;
use std::process::Command;

/// `k` reads of `xs.get(i % 40).withDefault(7)` from a list of 32, summed.
/// `main` takes `k` and prints the sum.
const DEFAULTS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn total(xs: [Int], i: Int, k: Int, acc: Int): Int {
  if (i >= k) {
    acc
  } else {
    total(xs, i + 1, k, (acc + xs.get(i % 40).withDefault(7)) % 1000000007)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let xs = list.generate(ctx, 32, fn(n) => n * 3);
  io.println(ctx, "${total(xs, 0, k, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`DEFAULTS`] prints for `k` reads.
fn defaults_answer(k: u64) -> String {
    let sum: u64 = (0..k)
        .map(|i| if i % 40 < 32 { i % 40 * 3 } else { 7 })
        .sum();
    format!("{}\n", sum % 1_000_000_007)
}

/// The two counts of reads [`DEFAULTS_BOUND`] is measured between.
const DEFAULTS_STEPS: (u64, u64) = (10_000, 40_000);

/// What one read of [`DEFAULTS`] costs on the copy-and-patch backend, in
/// instructions. The list's length was copied to a slot of its own before the
/// bounds check read it: 35.0 instructions a read. Read where it lies, 33.2.
/// The default was also made before the read's option was looked at, so the
/// option was built in memory and its tag tested, rather than the read
/// branching straight to the element or the default. Without that, 29.0.
/// And the element went to a slot of its own and was copied on to the
/// answer's on the way out: read straight into the answer's, 28.0.
const DEFAULTS_BOUND: f64 = 28.5;

/// **A read with a default goes straight to the element or the default**,
/// without building the option in between, checks the index against the
/// list's length where the length lies, and reads the element where the
/// answer goes.
#[test]
fn a_read_with_a_default_builds_no_option() {
    let (fewer, more) = DEFAULTS_STEPS;
    let steps = more - fewer;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("default-reads", DEFAULTS);
        for k in [0, 1, 32, 33, 81] {
            steps_cost(backend, &binary, (k, k), defaults_answer);
        }
        let n = steps_cost(backend, &binary, DEFAULTS_STEPS, defaults_answer);
        let each = n.map(|n| n as f64 / steps as f64);
        eprintln!("{backend}: {each:?} instructions a read");
        if backend == "stencil" && each.is_some_and(|e| e > DEFAULTS_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions a read, over {DEFAULTS_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `k` reads from a list of 32, each read through two functions that take a
/// default: `plus` adds it on either side of its `match`, and `times`
/// multiplies by it after the `match`. `main` takes `k` and prints the sum.
const SHARED_DEFAULTS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn plus(o: Option<Int>, d: Int): Int {
  match (o) {
    .Some(x) => x + d,
    .None => d,
  }
}

fn times(o: Option<Int>, d: Int): Int {
  let x = match (o) {
    .Some(x) => x,
    .None => 1,
  };
  x * d
}

fn total(xs: [Int], i: Int, k: Int, acc: Int): Int {
  if (i >= k) {
    acc
  } else {
    let r = plus(xs.get(i % 40), 7) + times(xs.get(i % 36), 5);
    total(xs, i + 1, k, (acc + r) % 1000000007)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let xs = list.generate(ctx, 32, fn(n) => n * 3);
  io.println(ctx, "${total(xs, 0, k, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`SHARED_DEFAULTS`] prints for `k` reads.
fn shared_defaults_answer(k: u64) -> String {
    let at = |i: u64| (i < 32).then_some(i * 3);
    let sum: u64 = (0..k)
        .map(|i| at(i % 40).map_or(7, |x| x + 7) + at(i % 36).unwrap_or(1) * 5)
        .sum();
    format!("{}\n", sum % 1_000_000_007)
}

/// **A default read on both sides of a `match`, or after it, is the
/// default on every path**, in a program `buri build` made.
#[test]
fn a_default_read_on_both_sides_or_after_answers_the_same() {
    let (_dir, binary) =
        crate::shared::buri_built("native-default-reads", "shared", SHARED_DEFAULTS, &[]);
    for k in [0u64, 1, 32, 37, 81] {
        let ran = ran_command(Command::new(&binary).arg(k.to_string()));
        assert_eq!(ran.status, 0, "{k}: {}", ran.stderr);
        assert_eq!(ran.stdout, shared_defaults_answer(k), "{k}: {}", ran.stderr);
    }
}
