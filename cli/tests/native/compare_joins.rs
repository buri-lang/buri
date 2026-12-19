//! A comparison passed on as the `Bool` an `if` tests, as each side of an
//! `||` or an `&&` makes it, natively, on every native backend built in: what
//! the programs answer, and what a step of a dev build costs, counted rather
//! than timed.

use crate::dev_steps::{dev_built, dev_step_cost};
use crate::shared::{heap_checked, ran_command};
use std::path::PathBuf;
use std::process::Command;

/// Counts the steps below `k` whose `i % 3` is 0 or whose `i % 5` is 2. The
/// first side of the `||` is a constant `true` where it holds, and the second
/// is the comparison `b == 2`, which the `if` then tests. `main` takes `k`.
const HITS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn hits(i: Int, k: Int, acc: Int): Int {
  if (i >= k) {
    acc
  } else {
    let a = i % 3;
    let b = i % 5;
    hits(i + 1, k, if (a == 0 || b == 2) { acc + 1 } else { acc })
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  io.println(ctx, "${hits(0, k, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`HITS`] prints for `k` steps.
fn hits_answer(k: u64) -> String {
    let n = (0..k).filter(|i| i % 3 == 0 || i % 5 == 2).count();
    format!("{n}\n")
}

/// The two counts of steps [`HITS_BOUND`] is measured between.
const HITS_STEPS: (u64, u64) = (1_000_000, 11_000_000);

/// What one step of [`HITS`] costs in a dev build, in instructions. The
/// second side of the `||` wrote its `Bool` to a slot, jumped to the `if`,
/// and the `if` read it back: about 22.7 instructions a step. The second
/// side testing its operands and going straight to the arm, about 20.6.
const HITS_BOUND: f64 = 21.5;

/// **A comparison passed on as the `Bool` an `if` tests is the test** in a
/// dev build: the `Bool` is neither written nor read back.
#[test]
fn a_comparison_passed_to_an_if_is_its_test() {
    if !crate::stencil::supported() {
        return;
    }
    let (_dir, binary) = dev_built("compare-joins-hits", HITS);
    let each = dev_step_cost(&binary, HITS_STEPS, hits_answer);
    eprintln!("dev: {each:?} instructions a step");
    assert!(
        each.is_none_or(|e| e <= HITS_BOUND),
        "{each:?} instructions a step, over {HITS_BOUND}"
    );
}

/// Every shape of a comparison an `if` tests where two sides meet: each
/// operator, at `Int`, `U8` and `Float`, with a literal or a second value on
/// the right, under `||` and `&&`, and one the `if` passes other values
/// across. `main` takes `k` and prints one count per shape.
const SHAPES: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn shapes<C: Allocator>(ctx: C, i: Int, k: Int, c: [Int]): [Int] {
  if (i >= k) {
    c
  } else {
    let a = i % 7;
    let b = i % 4;
    let u = (i % 9).wrapToU8();
    let v = (i % 5).wrapToU8();
    let f = (i % 6).toF64() * 0.5;
    let g = (i % 4).toF64();
    let n = [
      if (a == 0 || b == 2) { 1 } else { 0 },
      if (a == 1 || b != 2) { 1 } else { 0 },
      if (a == 2 || b < a) { 1 } else { 0 },
      if (a == 3 || b <= 1) { 1 } else { 0 },
      if (a == 4 || a > b) { 1 } else { 0 },
      if (a == 5 || b >= 3) { 1 } else { 0 },
      if (a > 1 && b == 1) { 1 } else { 0 },
      if (a < 5 && b != a) { 1 } else { 0 },
      if (a == 6 || u < v) { 1 } else { 0 },
      if (a != 6 && u >= 4) { 1 } else { 0 },
      if (a == 0 || f < g) { 1 } else { 0 },
      if (a > 2 && f >= 1.5) { 1 } else { 0 },
      if (a == 3 || f == g) { 1 } else { 0 },
    ];
    let both = if (a == 1 || b == 3) { (a + 10, b) } else { (b, a + 20) };
    let (x, y) = both;
    shapes(ctx, i + 1, k, c.mapIndexed(ctx, fn(j, s) => s + n.getOr(j, 0) + if (j == 0) { x * y } else { 0 }))
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let zero = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
  let c = shapes(ctx, 0, k, zero);
  io.println(ctx, c.mapCtx(ctx, fn(cx, n) => str.fromInt(cx, n)).join(ctx, " ")).mapErr(fn(_e) => "stdout")
}
"#;

/// What [`SHAPES`] prints for `k` steps.
fn shapes_answer(k: i64) -> String {
    let mut c = [0i64; 13];
    for i in 0..k {
        let (a, b) = (i % 7, i % 4);
        let (u, v) = (i % 9, i % 5);
        let (f, g) = ((i % 6) as f64 * 0.5, (i % 4) as f64);
        let n = [
            a == 0 || b == 2,
            a == 1 || b != 2,
            a == 2 || b < a,
            a == 3 || b <= 1,
            a == 4 || a > b,
            a == 5 || b >= 3,
            a > 1 && b == 1,
            a < 5 && b != a,
            a == 6 || u < v,
            a != 6 && u >= 4,
            a == 0 || f < g,
            a > 2 && f >= 1.5,
            a == 3 || f == g,
        ];
        let (x, y) = if a == 1 || b == 3 {
            (a + 10, b)
        } else {
            (b, a + 20)
        };
        for (j, s) in c.iter_mut().enumerate() {
            *s += i64::from(n[j]) + if j == 0 { x * y } else { 0 };
        }
    }
    let shown: Vec<String> = c.iter().map(|n| n.to_string()).collect();
    format!("{}\n", shown.join(" "))
}

/// **A comparison an `if` tests where two sides meet answers as the
/// comparison does**, at every operator, type and operand shape.
#[test]
fn a_comparison_tested_where_two_sides_meet_answers_as_itself() {
    let mut built: Vec<(&str, PathBuf)> = crate::e2e::probed_backends()
        .into_iter()
        .map(|(backend, build)| (backend, build("compare-joins-shapes", SHAPES)))
        .collect();
    let dev = crate::stencil::supported().then(|| dev_built("compare-joins-shapes", SHAPES));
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
