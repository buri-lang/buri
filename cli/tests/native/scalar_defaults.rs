//! Numbers and `Bool`s passed as a default, such as `xs.getOr(i, 0)`,
//! natively, on every native backend built in: what programs that take the
//! default answer, and what a read that does not take it costs, counted
//! rather than timed.

use crate::collection_costs::steps_cost;

/// `k` reads of `xs.getOr(i % 8, 0)` from a list of eight, summed: the index
/// is never past the end, so the default is never taken. `main` takes `k`
/// and prints the sum.
const READS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn total(xs: [Int], i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc } else { total(xs, i + 1, n, acc + xs.getOr(i % 8, 0)) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let xs = [3, 1, 4, 1, 5, 9, 2, k];
  io.println(ctx, "${total(xs, 0, k, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`READS`] prints for `k` reads.
fn reads_answer(k: u64) -> String {
    let xs = [3, 1, 4, 1, 5, 9, 2, k];
    let sum: u64 = (0..k).map(|i| xs[(i % 8) as usize]).sum();
    format!("{sum}\n")
}

/// The two counts of reads [`READS_BOUND`] is measured between.
const READS_STEPS: (u64, u64) = (100_000, 400_000);

/// What one read of [`READS`] costs on the copy-and-patch backend, in
/// instructions. The default was written to its slot before the bounds test,
/// on every read, whichever way the test went: 25.0 instructions a read.
/// Written only on the way that takes it, 24.0.
const READS_BOUND: f64 = 24.5;

/// **A default that a read does not take is not written.**
#[test]
fn a_number_default_not_taken_is_not_written() {
    let (fewer, more) = READS_STEPS;
    let steps = more - fewer;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("scalar-defaults-reads", READS);
        for k in [0, 1, 8, 100] {
            steps_cost(backend, &binary, (k, k), reads_answer);
        }
        let n = steps_cost(backend, &binary, READS_STEPS, reads_answer);
        let each = n.map(|n| n as f64 / steps as f64);
        eprintln!("{backend}: {each:?} instructions a read");
        if backend == "stencil" && each.is_some_and(|e| e > READS_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions a read, over {READS_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Defaults of every width a number has, a negative one, a `Float` and a
/// `Bool`, read in and past the end of a list, in a loop, and through a
/// function and a closure. `main` takes `k` and prints one line.
const SHAPES: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn byte(xs: [U8], i: Int): U8 { xs.getOr(i, 200) }

fn count(xs: [I16], i: Int, n: Int, acc: I16): I16 {
  if (i >= n) { acc } else { count(xs, i + 1, n, acc + xs.getOr(i, -7)) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let bytes: [U8] = [1, 2];
  let shorts: [I16] = [10, -20, 30];
  let words: [U32] = [70000];
  let ints = [k, -k];
  let floats = [0.5];
  let flags = [false];
  let near = fn(i) => ints.getOr(i, -5000000000);
  let a = str.format(ctx, "${byte(bytes, k)} ${count(shorts, 0, k, 0)} ${words.getOr(k, 4000000000)}");
  let b = str.format(ctx, "${near(k)} ${near(k - 1)} ${floats.getOr(k, 2.5)} ${flags.getOr(k, true)}");
  io.println(ctx, "${a} ${b}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`SHAPES`] prints for `k`.
fn shapes_answer(k: u64) -> String {
    let k = k as i64;
    let at = |xs: &[i64], i: i64, d: i64| {
        usize::try_from(i)
            .ok()
            .and_then(|i| xs.get(i))
            .copied()
            .unwrap_or(d)
    };
    let byte = at(&[1, 2], k, 200);
    let count: i64 = (0..k).map(|i| at(&[10, -20, 30], i, -7)).sum();
    let word = at(&[70000], k, 4_000_000_000);
    let near = |i| at(&[k, -k], i, -5_000_000_000);
    let float = if k == 0 { "0.5" } else { "2.5" };
    let flag = k != 0;
    format!(
        "{byte} {count} {word} {} {} {float} {flag}\n",
        near(k),
        near(k - 1)
    )
}

/// **A program that takes a number or `Bool` default answers it**, whatever
/// its width, and whichever way it is read.
#[test]
fn number_defaults_answer_what_they_hold() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("scalar-defaults-shapes", SHAPES);
        for k in [0, 1, 2, 3, 5] {
            steps_cost(backend, &binary, (k, k), shapes_answer);
        }
    }
}
