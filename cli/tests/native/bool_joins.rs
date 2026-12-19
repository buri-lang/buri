//! A `Bool` made on each side of a test and tested again where the two
//! sides meet, natively, on every native backend built in: what the programs
//! answer, and what a step of a dev build costs, counted rather than timed.

use crate::dev_steps::{dev_built, dev_step_cost};
use crate::shared::{heap_checked, ran_command};
use std::path::PathBuf;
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

/// What one step of [`LOWS`] costs in a dev build, in instructions. Each side
/// of the first test wrote its `Bool` to a slot, and the second test read it
/// back: 55.5 instructions a step. Each side going straight to the arm the
/// second test picks, and writing no `Bool`, about 51.5.
const LOWS_BOUND: f64 = 53.0;

/// **A test of a `Bool` each side of an earlier test made goes straight to
/// the arm it picks** in a dev build, and writes no `Bool`.
#[test]
fn a_bool_tested_where_it_was_made_is_not_made() {
    if !crate::stencil::supported() {
        return;
    }
    let (_dir, binary) = dev_built("lows", LOWS);
    let each = dev_step_cost(&binary, LOWS_STEPS, lows_answer);
    eprintln!("dev: {each:?} instructions a step");
    assert!(
        each.is_none_or(|e| e <= LOWS_BOUND),
        "{each:?} instructions a step, over {LOWS_BOUND}"
    );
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
    let mut built: Vec<(&str, PathBuf)> = crate::e2e::probed_backends()
        .into_iter()
        .map(|(backend, build)| (backend, build("bool-joins-opens", OPENS)))
        .collect();
    let dev = crate::stencil::supported().then(|| dev_built("opens", OPENS));
    if let Some((_, binary)) = &dev {
        built.push(("dev", binary.clone()));
    }
    for (backend, binary) in built {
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

/// Counts the steps below `k` whose two numbers a function passed in does not
/// order `.Greater`. The `!=` makes a `Bool` on each side of the tag's test
/// and tests its `!` where they meet. `main` takes `k` and prints the count.
const UNEQUAL: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/order" import { Order };
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn ups(i: Int, k: Int, order: fn(Int, Int) => Order, n: Int): Int {
  if (i >= k) {
    n
  } else if (order(i * 7 % 13, i * 5 % 11) != .Greater) {
    ups(i + 1, k, order, n + 1)
  } else {
    ups(i + 1, k, order, n)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  io.println(ctx, "${ups(0, k, fn(a, b) => a.compare(b), 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`UNEQUAL`] prints for `k` steps.
fn unequal_answer(k: u64) -> String {
    let n = (0..k).filter(|i| i * 7 % 13 <= i * 5 % 11).count();
    format!("{n}\n")
}

/// What one step of [`UNEQUAL`] costs in a dev build, in instructions. Each
/// side of the tag's test wrote its `Bool` to a slot, and the `!` of it was
/// made and tested: about 62.8. Each side going straight to the arm the `!`
/// picks: about 59.8.
const UNEQUAL_BOUND: f64 = 61.3;

/// **A test of the `!` of a `Bool` each side of an earlier test made goes
/// straight to the arm it picks** in a dev build, and makes neither.
#[test]
fn a_not_of_a_bool_tested_where_it_was_made_is_not_made() {
    if !crate::stencil::supported() {
        return;
    }
    let (_dir, binary) = dev_built("unequal", UNEQUAL);
    let each = dev_step_cost(&binary, LOWS_STEPS, unequal_answer);
    eprintln!("dev: {each:?} instructions a step");
    assert!(
        each.is_none_or(|e| e <= UNEQUAL_BOUND),
        "{each:?} instructions a step, over {UNEQUAL_BOUND}"
    );
}

/// Counts, over the steps below `k`, each `!=` of the `Order` a function
/// passed in answers, and the `!` of a `Bool` made on each side of an `||`.
/// `main` takes `k` and prints the four counts.
const NOTS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/order" import { Order };
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn nots(i: Int, k: Int, order: fn(Int, Int) => Order, c: (Int, Int, Int, Int)): (Int, Int, Int, Int) {
  if (i >= k) {
    c
  } else {
    let (a, b) = (i * 7 % 13, i * 5 % 11);
    let o = order(a, b);
    let either = a < 3 || b > 8;
    let d = (
      if (o != .Less) { c.0 + 1 } else { c.0 },
      if (o != .Equal) { c.1 + 1 } else { c.1 },
      if (o != .Greater) { c.2 + 1 } else { c.2 },
      if (!either) { c.3 + 1 } else { c.3 },
    );
    nots(i + 1, k, order, d)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let (w, x, y, z) = nots(0, k, fn(a, b) => a.compare(b), (0, 0, 0, 0));
  io.println(ctx, "${w} ${x} ${y} ${z}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`NOTS`] prints for `k` steps.
fn nots_answer(k: i64) -> String {
    let mut c = [0; 4];
    for i in 0..k {
        let (a, b) = (i * 7 % 13, i * 5 % 11);
        let n = [a >= b, a != b, a <= b, !(a < 3 || b > 8)];
        for (e, t) in c.iter_mut().zip(n) {
            *e += i64::from(t);
        }
    }
    format!("{} {} {} {}\n", c[0], c[1], c[2], c[3])
}

/// **The `!` of a `Bool` made on each side of a test answers as the `Bool`
/// does**, for each `!=` of an `Order` and for an `||`.
#[test]
fn a_not_of_a_bool_made_on_each_side_answers_as_it_does() {
    let mut built: Vec<(&str, PathBuf)> = crate::e2e::probed_backends()
        .into_iter()
        .map(|(backend, build)| (backend, build("bool-joins-nots", NOTS)))
        .collect();
    let dev = crate::stencil::supported().then(|| dev_built("nots", NOTS));
    if let Some((_, binary)) = &dev {
        built.push(("dev", binary.clone()));
    }
    for (backend, binary) in built {
        for k in [0, 1, 7, 100] {
            let ran = ran_command(heap_checked(Command::new(&binary).arg(k.to_string())));
            assert_eq!(ran.status, 0, "{backend} {k}: {}", ran.stderr);
            assert_eq!(ran.stdout, nots_answer(k), "{backend} {k}: {}", ran.stderr);
        }
    }
}
