//! Lists whose element size is no power of two, released natively, on every
//! native backend built in: each element released once at every length and
//! headroom, and what releasing a small list costs, counted rather than
//! timed.

use crate::collection_costs::steps_cost;

/// `main` takes `lengths` and a count, or a count alone. `lengths` builds
/// lists of `Str` (24 bytes an element), of `Two` (48) and of `Odd` (88) by
/// pushing, so most have headroom past their last element, at every length
/// up to the count, and prints each one's length and last element. A count
/// alone builds and drops a two-element `[Str]` that many times and prints
/// their lengths' sum.
const ENDS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Two { a: Str, b: Str }

struct Odd { a: Str, n: Int, b: Str, m: Int, c: Str }

fn strs<C: Allocator>(ctx: C, i: Int, n: Int, acc: [Str]): [Str] {
  if (i >= n) { acc } else { strs(ctx, i + 1, n, acc.push(ctx, str.fromInt(ctx, 1000000 + i))) }
}

fn twos<C: Allocator>(ctx: C, i: Int, n: Int, acc: [Two]): [Two] {
  if (i >= n) {
    acc
  } else {
    let t = Two { a: str.fromInt(ctx, 2000000 + i), b: str.fromInt(ctx, 3000000 + i) };
    twos(ctx, i + 1, n, acc.push(ctx, t))
  }
}

fn odds<C: Allocator>(ctx: C, i: Int, n: Int, acc: [Odd]): [Odd] {
  if (i >= n) {
    acc
  } else {
    let o = Odd {
      a: str.fromInt(ctx, 4000000 + i),
      n: i,
      b: str.fromInt(ctx, 5000000 + i),
      m: i * 2,
      c: str.fromInt(ctx, 6000000 + i),
    };
    odds(ctx, i + 1, n, acc.push(ctx, o))
  }
}

fn lengths<C: Allocator>(ctx: C, n: Int, k: Int, acc: Str): Str {
  if (n > k) {
    acc
  } else {
    let s = strs(ctx, 0, n, []);
    let t = twos(ctx, 0, n, []);
    let o = odds(ctx, 0, n, []);
    let last = match ((s.last(), t.last(), o.last())) {
      (.Some(x), .Some(y), .Some(z)) =>
        str.format(ctx, "${x} ${y.a} ${y.b} ${z.a} ${z.n} ${z.b} ${z.m} ${z.c}"),
      _ => "-",
    };
    let line = str.format(ctx, "${s.length()} ${t.length()} ${o.length()} ${last}\n");
    lengths(ctx, n + 1, k, acc.concat(ctx, line))
  }
}

fn steps<C: Allocator>(ctx: C, s: Str, i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc } else { steps(ctx, s, i + 1, n, acc + list.repeat(ctx, s, 2).length()) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let s = str.fromInt(ctx, 1000000 + args.length());
  let answer = match (args.first()) {
    .Some("lengths") => lengths(ctx, 0, args.get(1).andThen(fn(a) => a.toInt()).withDefault(0), ""),
    .Some(a) => str.format(ctx, "${steps(ctx, s, 0, a.toInt().withDefault(0), 0)}\n"),
    .None => "0\n",
  };
  io.print(ctx, answer).mapErr(fn(_e) => "stdout")
}
"#;

/// What `lengths` prints up to `k`, worked out here.
fn lengths(k: u64) -> String {
    (0..=k)
        .map(|n| {
            let last = match n.checked_sub(1) {
                Some(i) => format!(
                    "{} {} {} {} {i} {} {} {}",
                    1_000_000 + i,
                    2_000_000 + i,
                    3_000_000 + i,
                    4_000_000 + i,
                    5_000_000 + i,
                    i * 2,
                    6_000_000 + i
                ),
                None => "-".to_string(),
            };
            format!("{n} {n} {n} {last}\n")
        })
        .collect()
}

/// **A list releases each element once, whatever its element size and
/// headroom.** Lists of 24-, 48- and 88-byte elements, pushed to every
/// length up to 40, so the block's capacity ends anywhere from on the last
/// element to well past it. Under the heap check, which fails on an element
/// left unreleased or a block released twice.
#[test]
fn a_list_releases_each_element_once_at_any_size_and_headroom() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("list-ends-lengths", ENDS);
        let ran = crate::shared::ran_command(crate::shared::heap_checked(
            std::process::Command::new(&binary).args(["lengths", "40"]),
        ));
        assert_eq!(ran.status, 0, "{backend}: {}", ran.stderr);
        assert_eq!(ran.stdout, lengths(40), "{backend}");
    }
}

/// The two counts of steps [`STEP_BOUND`] is measured between.
const STEPS: (u64, u64) = (2_000, 1_002_000);

/// What building and releasing a two-element `[Str]` costs on the
/// copy-and-patch backend, in instructions a step. It measured 307.1 when the
/// release divided and multiplied by the element size, and 302.1 without. The
/// bound sits halfway, so the old code fails it by 2.5 million instructions,
/// where three runs differ by under 0.1 million.
const STEP_BOUND: f64 = 304.6;

/// **A list of elements whose size is no power of two finds its end without
/// a divide.** The release took the block's capacity, divided it by the
/// element size and multiplied it back to round it down to whole elements.
/// It now stops where no whole element starts: the capacity less one byte
/// short of an element.
#[test]
fn a_list_finds_its_end_without_a_divide() {
    let (fewer, more) = STEPS;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("list-ends-steps", ENDS);
        let n = steps_cost(backend, &binary, STEPS, |k| format!("{}\n", 2 * k));
        let each = n.map(|n| n as f64 / (more - fewer) as f64);
        eprintln!("{backend}: {each:?} instructions a step");
        if backend == "stencil" && each.is_some_and(|e| e > STEP_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions a step, over {STEP_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
