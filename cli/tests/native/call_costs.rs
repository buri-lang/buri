//! Calls between the program's own functions, natively, on every native
//! backend built in: what the programs answer for parameters of every width,
//! and what a call costs in a dev build, counted rather than timed.

use crate::dev_steps::{dev_built, dev_step_cost};
use crate::shared::{heap_checked, ran_command};
use std::path::PathBuf;
use std::process::Command;

/// `k` steps of a loop that calls a small function twice, one call's answer
/// the other's argument. `main` takes `k` and prints what the loop answers.
const CALLS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn mix(a: Int, b: Int): Int {
  let c = a * 31 + b;
  if (c > 1000003) { c % 1000003 } else { c }
}

fn walk(i: Int, k: Int, acc: Int): Int {
  if (i >= k) { acc } else { walk(i + 1, k, mix(mix(acc, i), 7)) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  io.println(ctx, "${walk(0, k, 1)}").mapErr(fn(_e) => "stdout")
}
"#;

/// The small function of [`CALLS`].
fn mix(a: u64, b: u64) -> u64 {
    let c = a * 31 + b;
    if c > 1_000_003 {
        c % 1_000_003
    } else {
        c
    }
}

/// What [`CALLS`] prints for `k` steps.
fn calls_answer(k: u64) -> String {
    let acc = (0..k).fold(1, |acc, i| mix(mix(acc, i), 7));
    format!("{acc}\n")
}

/// The two counts of steps [`CALLS_BOUND`] is measured between.
const CALLS_STEPS: (u64, u64) = (1_000_000, 3_000_000);

/// What one step of [`CALLS`] costs in a dev build on arm64, in
/// instructions, two calls included. Each call saving the return address
/// and loading it back: about 69.8. Saved once on the caller's entry and
/// loaded back on its return: about 65.9.
const CALLS_BOUND: f64 = 67.5;

/// **A function that calls keeps its return address once**, not around
/// each call, in a dev build on arm64.
#[test]
fn a_call_keeps_no_return_address_of_its_own() {
    if !crate::stencil::supported() {
        return;
    }
    let (_dir, binary) = dev_built("call-costs-calls", CALLS);
    let each = dev_step_cost(&binary, CALLS_STEPS, calls_answer);
    eprintln!("dev: {each:?} instructions a step");
    if cfg!(target_arch = "aarch64") {
        assert!(
            each.is_none_or(|e| e <= CALLS_BOUND),
            "{each:?} instructions a step, over {CALLS_BOUND}"
        );
    }
}

/// Calls of every shape a function makes: parameters of every width, a
/// record of four words and text, a closure called through its value, a
/// recursion that isn't a tail call, two functions calling each other, a
/// call on one side of a test only, and a call's answer as another call's
/// argument. Each in a loop of `k` steps; `main` takes `k` and prints one
/// sum per shape.
const SHAPES: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Rec {
  a: Int,
  b: Int,
  c: Int,
  name: Str,
}

fn widths(a: U8, b: I16, c: U16, d: I32, e: U32, f: Int, g: Float, h: Bool): Int {
  let flag = if (h) { 1 } else { 0 };
  let big = if (g > 1.5) { 2 } else { 0 };
  a.toI64() + b.toI64() + c.toI64() + d.toI64() + e.toI64() + f + flag + big
}

fn loopWidths(i: Int, k: Int, acc: Int): Int {
  if (i >= k) {
    acc
  } else {
    let w = widths(
      (i * 37).wrapToU8(),
      (i * 4099).wrapToI16(),
      (i * 4099).wrapToU16(),
      (i * 1000003).wrapToI32(),
      (i * 1000003).wrapToU32(),
      i,
      i.toF64() * 0.25,
      i % 2 == 0,
    );
    loopWidths(i + 1, k, acc + w)
  }
}

fn half(x: Float): Float {
  x * 0.5
}

fn loopFloats(i: Int, k: Int, acc: Int): Int {
  if (i >= k) { acc } else { loopFloats(i + 1, k, if (half(i.toF64() * 0.25) > 3.0) { acc + 1 } else { acc }) }
}

fn lengths(s: Str, xs: [Int]): Int {
  s.length() + xs.length()
}

fn loopLengths(i: Int, k: Int, s: Str, xs: [Int], acc: Int): Int {
  if (i >= k) { acc } else { loopLengths(i + 1, k, s, xs, acc + lengths(s, xs)) }
}

fn turn(r: Rec): Rec {
  Rec { a: r.b, b: r.c, c: r.a + 1, name: r.name }
}

fn total(r: Rec): Int {
  r.a + r.b + r.c + r.name.length()
}

fn loopRecs(i: Int, k: Int, r: Rec, acc: Int): Int {
  if (i >= k) {
    acc
  } else {
    let next = turn(r);
    loopRecs(i + 1, k, next, acc + total(next))
  }
}

fn apply(f: fn(Int) => Int, x: Int): Int {
  f(x) + 1
}

fn loopClosures(i: Int, k: Int, acc: Int): Int {
  if (i >= k) { acc } else { loopClosures(i + 1, k, acc + apply(fn(x) => x * 2 + i, i)) }
}

fn fact(n: Int): Int {
  if (n <= 1) { 1 } else { (n * fact(n - 1)) % 1000003 }
}

fn loopFacts(i: Int, k: Int, acc: Int): Int {
  if (i >= k) { acc } else { loopFacts(i + 1, k, acc + fact(i % 15)) }
}

fn isEven(n: Int): Bool {
  if (n == 0) { true } else { isOdd(n - 1) }
}

fn isOdd(n: Int): Bool {
  if (n == 0) { false } else { isEven(n - 1) }
}

fn loopParity(i: Int, k: Int, acc: Int): Int {
  if (i >= k) { acc } else { loopParity(i + 1, k, if (isEven(i % 40)) { acc + 1 } else { acc }) }
}

fn mix(a: Int, b: Int): Int {
  let c = a * 31 + b;
  if (c > 1000003) { c % 1000003 } else { c }
}

fn oneSide(i: Int): Int {
  if (i % 3 == 0) { mix(i, 1) } else { i }
}

fn loopOneSide(i: Int, k: Int, acc: Int): Int {
  if (i >= k) { acc } else { loopOneSide(i + 1, k, acc + oneSide(i)) }
}

fn loopNested(i: Int, k: Int, acc: Int): Int {
  if (i >= k) { acc } else { loopNested(i + 1, k, mix(mix(acc, i), 7)) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let name = str.format(ctx, "n${k % 10}");
  let sums = [
    loopWidths(0, k, 0),
    loopFloats(0, k, 0),
    loopLengths(0, k, name, [1, 2, 3], 0),
    loopRecs(0, k, Rec { a: 1, b: 2, c: 3, name: name }, 0),
    loopClosures(0, k, 0),
    loopFacts(0, k, 0),
    loopParity(0, k, 0),
    loopOneSide(0, k, 0),
    loopNested(0, k, 1),
  ];
  io.println(ctx, sums.mapCtx(ctx, fn(cx, n) => str.fromInt(cx, n)).join(ctx, " ")).mapErr(fn(_e) => "stdout")
}
"#;

/// What [`SHAPES`] prints for `k` steps.
fn shapes_answer(k: i64) -> String {
    let each = |f: &dyn Fn(i64) -> i64| (0..k).map(f).sum::<i64>();
    let widths = |i: i64| {
        let flag = i64::from(i % 2 == 0);
        let big = if i as f64 * 0.25 > 1.5 { 2 } else { 0 };
        ((i * 37) & 0xff)
            + i64::from((i * 4099) as i16)
            + ((i * 4099) & 0xffff)
            + i64::from((i * 1_000_003) as i32)
            + ((i * 1_000_003) & 0xffff_ffff)
            + i
            + flag
            + big
    };
    let name = 2;
    let recs = {
        let (mut a, mut b, mut c, mut acc) = (1i64, 2i64, 3i64, 0i64);
        for _ in 0..k {
            (a, b, c) = (b, c, a + 1);
            acc += a + b + c + name;
        }
        acc
    };
    fn fact(n: i64) -> i64 {
        if n <= 1 {
            1
        } else {
            (n * fact(n - 1)) % 1_000_003
        }
    }
    let mix = |a: i64, b: i64| mix(a as u64, b as u64) as i64;
    let sums = [
        each(&widths),
        each(&|i| i64::from(i as f64 * 0.25 * 0.5 > 3.0)),
        each(&|_| name + 3),
        recs,
        each(&|i| 3 * i + 1),
        each(&|i| fact(i % 15)),
        each(&|i| i64::from((i % 40) % 2 == 0)),
        each(&|i| if i % 3 == 0 { mix(i, 1) } else { i }),
        (0..k).fold(1, |acc, i| mix(mix(acc, i), 7)),
    ];
    let shown: Vec<String> = sums.iter().map(|n| n.to_string()).collect();
    format!("{}\n", shown.join(" "))
}

/// **A call answers the same however its function keeps its return
/// address**, for parameters of every width, records, closures, recursion
/// and loops long enough that a return address kept on every step would
/// run out of stack.
#[test]
fn a_call_answers_as_itself() {
    let mut built: Vec<(&str, PathBuf)> = crate::e2e::probed_backends()
        .into_iter()
        .map(|(backend, build)| (backend, build("call-costs-shapes", SHAPES)))
        .collect();
    let dev = crate::stencil::supported().then(|| dev_built("call-costs-shapes", SHAPES));
    if let Some((_, binary)) = &dev {
        built.push(("dev", binary.clone()));
    }
    for (backend, binary) in built {
        for k in [0, 1, 2, 3, 17, 100, 3_000_000] {
            let ran = ran_command(heap_checked(Command::new(&binary).arg(k.to_string())));
            assert_eq!(ran.status, 0, "{backend} {k}: {}", ran.stderr);
            assert_eq!(
                ran.stdout,
                shapes_answer(k),
                "{backend} {k}: {}",
                ran.stderr
            );
        }
    }
}
