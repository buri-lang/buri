//! An `if` on the `Order` that `compare` answers at a number, as `min`,
//! `max` and `clamp` make one, natively, on every native backend built in:
//! what the programs answer, and what a step of a dev build costs, counted
//! rather than timed.

use crate::dev_steps::{dev_built, dev_step_cost};
use crate::shared::{heap_checked, ran_command};
use std::path::PathBuf;
use std::process::Command;

/// Adds up `min(i % 7, i % 5)` over the steps below `k`, which `main` takes.
const MINS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/number" import * as number;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn mins(i: Int, k: Int, acc: Int): Int {
  if (i >= k) {
    acc
  } else {
    mins(i + 1, k, acc + number.min(i % 7, i % 5))
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  io.println(ctx, "${mins(0, k, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`MINS`] prints for `k` steps.
fn mins_answer(k: u64) -> String {
    let n: u64 = (0..k).map(|i| (i % 7).min(i % 5)).sum();
    format!("{n}\n")
}

/// The two counts of steps [`MINS_BOUND`] is measured between.
const MINS_STEPS: (u64, u64) = (1_000_000, 11_000_000);

/// What one step of [`MINS`] costs in a dev build, in instructions. `min`
/// stored the `Order` `compare` answered and then tested its tag: about
/// 37.8 instructions a step. `min` testing the two numbers and going
/// straight to the arm, about 31.8.
const MINS_BOUND: f64 = 34.0;

/// **An `if` on what `compare` answers at an integer tests the integers** in
/// a dev build: the `Order` is neither stored nor read back.
#[test]
fn an_if_on_an_integer_order_tests_the_integers() {
    if !crate::stencil::supported() {
        return;
    }
    let (_dir, binary) = dev_built("order-branches-mins", MINS);
    let each = dev_step_cost(&binary, MINS_STEPS, mins_answer);
    eprintln!("dev: {each:?} instructions a step");
    assert!(
        each.is_none_or(|e| e <= MINS_BOUND),
        "{each:?} instructions a step, over {MINS_BOUND}"
    );
}

/// Every variant an `if` can test `compare`'s answer for, with `==` and with
/// `!=`, at a signed and an unsigned integer of each width, and at a `Float`
/// with a NaN among its values; and `min`, `max` and `clamp`. `main` takes
/// `k` and prints one count per shape.
const SHAPES: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/number" import * as number;
from "core/order" import { Order };
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn shapes<C: Allocator>(ctx: C, i: Int, k: Int, c: [Int]): [Int] {
  if (i >= k) {
    c
  } else {
    let a = i % 7 - 3;
    let b = i % 5 - 2;
    let u = (i % 9).wrapToU8();
    let v = (i % 4).wrapToU8();
    let w = (0 - i % 3).wrapToU64();
    let x = (0 - i % 2 * 2).wrapToU64();
    let s = (i % 6 - 3).wrapToI32();
    let t = (i % 4 - 2).wrapToI32();
    let f = if (i % 5 == 0) { 0.0 / 0.0 } else { (i % 4).toF64() };
    let g = if (i % 7 == 0) { 0.0 / 0.0 } else { (i % 3).toF64() };
    let n = [
      if (a.compare(b) == Order.Less) { 1 } else { 0 },
      if (a.compare(b) == Order.Equal) { 1 } else { 0 },
      if (a.compare(b) == Order.Greater) { 1 } else { 0 },
      if (a.compare(b) != Order.Less) { 1 } else { 0 },
      if (a.compare(b) != Order.Equal) { 1 } else { 0 },
      if (a.compare(b) != Order.Greater) { 1 } else { 0 },
      if (u.compare(v) == Order.Less) { 1 } else { 0 },
      if (u.compare(v) != Order.Greater) { 1 } else { 0 },
      if (w.compare(x) == Order.Greater) { 1 } else { 0 },
      if (w.compare(x) != Order.Less) { 1 } else { 0 },
      if (s.compare(t) == Order.Less) { 1 } else { 0 },
      if (s.compare(t) != Order.Equal) { 1 } else { 0 },
      if (f.compare(g) == Order.Greater) { 1 } else { 0 },
      if (f.compare(g) != Order.Less) { 1 } else { 0 },
      if (f.compare(g) == Order.Equal) { 1 } else { 0 },
      if (a.compare(3) == Order.Less) { 1 } else { 0 },
      number.min(a, b),
      number.max(a, b),
      number.clamp(-1, 2, a),
      number.min(u, v).toI64(),
      number.max(s, t).toI64(),
    ];
    shapes(ctx, i + 1, k, c.mapIndexed(ctx, fn(j, e) => e + n.getOr(j, 0)))
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let zero = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
  let c = shapes(ctx, 0, k, zero);
  io.println(ctx, c.mapCtx(ctx, fn(cx, n) => str.fromInt(cx, n)).join(ctx, " ")).mapErr(fn(_e) => "stdout")
}
"#;

/// `compare` at a float: every NaN equal to every other and above every
/// number.
fn float_order(f: f64, g: f64) -> std::cmp::Ordering {
    match (f.is_nan(), g.is_nan()) {
        (true, true) => std::cmp::Ordering::Equal,
        (true, false) => std::cmp::Ordering::Greater,
        (false, true) => std::cmp::Ordering::Less,
        (false, false) => f.partial_cmp(&g).unwrap_or(std::cmp::Ordering::Equal),
    }
}

/// What [`SHAPES`] prints for `k` steps.
fn shapes_answer(k: i64) -> String {
    use std::cmp::Ordering::{Equal, Greater, Less};
    let mut c = [0i64; 21];
    for i in 0..k {
        let (a, b) = (i % 7 - 3, i % 5 - 2);
        let (u, v) = (i % 9, i % 4);
        let w = (-(i % 3)) as u64;
        let x = (-(i % 2) * 2) as u64;
        let (s, t) = (i % 6 - 3, i % 4 - 2);
        let f = if i % 5 == 0 { f64::NAN } else { (i % 4) as f64 };
        let g = if i % 7 == 0 { f64::NAN } else { (i % 3) as f64 };
        let fg = float_order(f, g);
        let n = [
            i64::from(a < b),
            i64::from(a == b),
            i64::from(a > b),
            i64::from(a >= b),
            i64::from(a != b),
            i64::from(a <= b),
            i64::from(u < v),
            i64::from(u <= v),
            i64::from(w > x),
            i64::from(w >= x),
            i64::from(s < t),
            i64::from(s != t),
            i64::from(fg == Greater),
            i64::from(fg != Less),
            i64::from(fg == Equal),
            i64::from(a < 3),
            a.min(b),
            a.max(b),
            a.clamp(-1, 2),
            u.min(v),
            s.max(t),
        ];
        for (e, d) in c.iter_mut().zip(n) {
            *e += d;
        }
    }
    let shown: Vec<String> = c.iter().map(|n| n.to_string()).collect();
    format!("{}\n", shown.join(" "))
}

/// **An `if` on what `compare` answers answers as the `Order` does**, at
/// every variant, with `==` and `!=`, at every kind of number.
#[test]
fn an_if_on_an_order_answers_as_the_order_does() {
    let mut built: Vec<(&str, PathBuf)> = crate::e2e::probed_backends()
        .into_iter()
        .map(|(backend, build)| (backend, build("order-branches-shapes", SHAPES)))
        .collect();
    let dev = crate::stencil::supported().then(|| dev_built("order-branches-shapes", SHAPES));
    if let Some((_, binary)) = &dev {
        built.push(("dev", binary.clone()));
    }
    for (backend, binary) in built {
        for k in [0, 1, 7, 100] {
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
