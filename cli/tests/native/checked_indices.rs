//! A list read at an index worked out just before its bounds check, as
//! `xs.get(i * n + k).withDefault(0)` is, natively, on every native backend
//! built in: what the programs answer, and what a step of a dev build costs,
//! counted rather than timed.

use crate::dev_steps::{dev_built, dev_step_cost};
use crate::shared::{heap_checked, ran_command};
use std::path::PathBuf;
use std::process::Command;

/// `k` steps of a product of two reads from lists of 50, each at an index
/// worked out in the step: `i % n + 1` and `n - i % n`, each past the end
/// once every 50 steps. `main` takes `k` and prints the sum.
const DOTS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn dot(a: [Int], b: [Int], n: Int, i: Int, k: Int, acc: Int): Int {
  if (i >= k) {
    acc
  } else {
    let x = a.get(i % n + 1).withDefault(0) * b.get(n - i % n).withDefault(1);
    dot(a, b, n, i + 1, k, (acc + x) % 1000000007)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let a = list.generate(ctx, 50, fn(n) => n * 3 + 1);
  let b = list.generate(ctx, 50, fn(n) => n % 7 + 2);
  io.println(ctx, "${dot(a, b, 50, 0, k, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`DOTS`] prints for `k` steps.
fn dots_answer(k: u64) -> String {
    let a = |j: u64| (j < 50).then_some(j * 3 + 1);
    let b = |j: u64| (j < 50).then_some(j % 7 + 2);
    let sum = (0..k).fold(0u64, |acc, i| {
        let x = a(i % 50 + 1).unwrap_or(0) * b(50 - i % 50).unwrap_or(1);
        (acc + x) % 1_000_000_007
    });
    format!("{sum}\n")
}

/// The two counts of steps [`DOTS_BOUND`] is measured between.
const DOTS_STEPS: (u64, u64) = (1_000_000, 11_000_000);

/// What one step of [`DOTS`] costs in a dev build, in instructions. Each
/// index was stored to its slot after it was worked out, and loaded back for
/// the read after the bounds check had compared it: about 49.9 instructions a
/// step. Kept in a register from the one to the other, 45.9.
const DOTS_BOUND: f64 = 47.9;

/// **An index worked out just before its bounds check stays in a register
/// for the read** in a dev build: it is neither stored nor loaded back.
#[test]
fn an_index_worked_out_for_its_check_is_not_stored() {
    if !crate::stencil::supported() {
        return;
    }
    let (_dir, binary) = dev_built("checked-indices-dots", DOTS);
    let each = dev_step_cost(&binary, DOTS_STEPS, dots_answer);
    eprintln!("dev: {each:?} instructions a step");
    assert!(
        each.is_none_or(|e| e <= DOTS_BOUND),
        "{each:?} instructions a step, over {DOTS_BOUND}"
    );
}

/// Every shape of a read at an index worked out for its check: an index read
/// again after the read, a negative one, a check the program writes itself
/// against a length or a second value, the read taken where the check fails
/// rather than where it holds, and elements that are narrow, `Float`,
/// records and text. `main` takes `k` and prints one sum per shape.
const SHAPES: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn shapes<C: Allocator>(ctx: C, xs: [Int], bs: [U8], fs: [Float], ps: [(Int, Int)], ts: [Str], i: Int, k: Int, c: [Int]): [Int] {
  if (i >= k) {
    c
  } else {
    let j = i % 7 + 2;
    let again = xs.get(j).withDefault(5) + j;
    let below = xs.get(i % 5 - 2).withDefault(9);
    let m = i % 11 * 2;
    let own = if (m < xs.length()) { xs.get(m).withDefault(0) } else { 3 };
    let limit = i % 4 + 3;
    let h = i % 6 + 1;
    let two = if (h >= limit) { 4 } else { xs.get(h).withDefault(6) };
    let byte = bs.get(i % 9 + 1).withDefault(200.wrapToU8()).toI64();
    let f = fs.get(i % 8 + 1).withDefault(0.5);
    let float = if (f == 0.5) { 100 } else if (f >= 4.5) { 2 } else { 1 };
    let (px, py) = ps.get(i % 5 + 1).withDefault((7, 8));
    let text = ts.get(i % 4 + 1).withDefault("none").length();
    let matched = match (xs.get(i % 13 - 1)) {
      .Some(v) => v * 2,
      .None => 1,
    };
    let n = [again, below, own, two, byte, float, px * 10 + py, text, matched];
    shapes(ctx, xs, bs, fs, ps, ts, i + 1, k, c.mapIndexed(ctx, fn(q, s) => s + n.getOr(q, 0)))
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let xs = list.generate(ctx, 8, fn(n) => n * 5 + 1);
  let bs = list.generate(ctx, 6, fn(n) => (n * 40 + 3).wrapToU8());
  let fs = list.generate(ctx, 7, fn(n) => n.toF64() * 1.5);
  let ps = list.generate(ctx, 4, fn(n) => (n, n * n));
  let ts = ["a", "bb", "ccc"];
  let zero = [0, 0, 0, 0, 0, 0, 0, 0, 0];
  let c = shapes(ctx, xs, bs, fs, ps, ts, 0, k, zero);
  io.println(ctx, c.mapCtx(ctx, fn(cx, n) => str.fromInt(cx, n)).join(ctx, " ")).mapErr(fn(_e) => "stdout")
}
"#;

/// What [`SHAPES`] prints for `k` steps.
fn shapes_answer(k: i64) -> String {
    let at = |n: i64, j: i64| (0..n).contains(&j).then_some(j);
    let xs = |j: i64| at(8, j).map(|j| j * 5 + 1);
    let mut c = [0i64; 9];
    for i in 0..k {
        let j = i % 7 + 2;
        let m = i % 11 * 2;
        let (limit, h) = (i % 4 + 3, i % 6 + 1);
        let f = at(7, i % 8 + 1).map_or(0.5, |j| j as f64 * 1.5);
        let float = if f == 0.5 {
            100
        } else if f >= 4.5 {
            2
        } else {
            1
        };
        let (px, py) = at(4, i % 5 + 1).map_or((7, 8), |j| (j, j * j));
        let n = [
            xs(j).unwrap_or(5) + j,
            xs(i % 5 - 2).unwrap_or(9),
            if m < 8 { xs(m).unwrap_or(0) } else { 3 },
            if h >= limit { 4 } else { xs(h).unwrap_or(6) },
            at(6, i % 9 + 1).map_or(200, |j| (j * 40 + 3) % 256),
            float,
            px * 10 + py,
            at(3, i % 4 + 1).map_or(4, |j| j + 1),
            xs(i % 13 - 1).map_or(1, |v| v * 2),
        ];
        for (q, s) in c.iter_mut().enumerate() {
            *s += n[q];
        }
    }
    let shown: Vec<String> = c.iter().map(|n| n.to_string()).collect();
    format!("{}\n", shown.join(" "))
}

/// **A read at an index worked out for its check answers as the read
/// does**, for every element type and every shape of check.
#[test]
fn a_read_at_an_index_worked_out_for_its_check_answers_as_itself() {
    let mut built: Vec<(&str, PathBuf)> = crate::e2e::probed_backends()
        .into_iter()
        .map(|(backend, build)| (backend, build("checked-indices-shapes", SHAPES)))
        .collect();
    let dev = crate::stencil::supported().then(|| dev_built("checked-indices-shapes", SHAPES));
    if let Some((_, binary)) = &dev {
        built.push(("dev", binary.clone()));
    }
    for (backend, binary) in built {
        for k in [0, 1, 13, 100] {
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
