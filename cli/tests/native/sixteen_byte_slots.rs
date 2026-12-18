//! Sixteen-byte values, such as a list or a record of two words, kept at a
//! frame offset that is not a multiple of sixteen, natively, on every native
//! backend built in: what the programs answer, and what a step costs, counted
//! rather than timed.

use crate::collection_costs::steps_cost;

/// `k` swaps in a list of 64 records of two words, and a Lomuto quicksort of
/// it every 64 swaps. `swap` reads two elements into options, whose payloads
/// sit eight bytes past a word-sized tag; `partition` has a frame wider than
/// 256 bytes, so its calls' arguments are past that too. `main` takes `k` and
/// prints a checksum of the list.
const SWAPS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Item {
  cost: Float,
  position: Int,
}

fn swap<C: Allocator>(ctx: C, xs: [Item], i: Int, j: Int): [Item] {
  match ((xs.get(i), xs.get(j))) {
    (.Some(a), .Some(b)) => xs.replaceAt(ctx, i, b).replaceAt(ctx, j, a),
    _ => xs,
  }
}

fn partition<C: Allocator>(ctx: C, xs: [Item], i: Int, j: Int, high: Int, pivot: Float): (Int, [Item]) {
  if (j == high) {
    (i, swap(ctx, xs, i, high))
  } else if (xs.get(j).map(fn(c) => c.cost <= pivot).withDefault(false)) {
    partition(ctx, swap(ctx, xs, i, j), i + 1, j + 1, high, pivot)
  } else {
    partition(ctx, xs, i, j + 1, high, pivot)
  }
}

fn sort<C: Allocator>(ctx: C, xs: [Item], low: Int, high: Int): [Item] {
  if (low < high) {
    let pivot = xs.get(high).map(fn(c) => c.cost).withDefault(0.0);
    let (p, parted) = partition(ctx, xs, low, low, high, pivot);
    let left = sort(ctx, parted, low, if (p > 0) { p - 1 } else { 0 });
    sort(ctx, left, p + 1, high)
  } else {
    xs
  }
}

fn steps<C: Allocator>(ctx: C, xs: [Item], i: Int, k: Int): [Item] {
  if (i >= k) {
    xs
  } else if (i % 64 == 63) {
    steps(ctx, sort(ctx, xs, 0, 63), i + 1, k)
  } else {
    steps(ctx, swap(ctx, xs, i % 64, i * 7 % 64), i + 1, k)
  }
}

fn sum(xs: [Item], i: Int, acc: Int): Int {
  match (xs.get(i)) {
    .Some(x) => sum(xs, i + 1, (acc * 31 + x.position * (i + 1)
      + if (x.cost < 32.0) { 1 } else { 0 }) % 1000000007),
    .None => acc,
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let xs = list.generate(ctx, 64, fn(n) => Item { cost: (n * 37 % 64).toF64(), position: n });
  io.println(ctx, "${sum(steps(ctx, xs, 0, k), 0, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`SWAPS`] prints for `k` steps.
fn swaps_answer(k: u64) -> String {
    let mut xs: Vec<(i64, i64)> = (0..64).map(|n| (n * 37 % 64, n)).collect();
    for i in 0..k as usize {
        if i % 64 == 63 {
            sort(&mut xs, 0, 63);
        } else {
            xs.swap(i % 64, i * 7 % 64);
        }
    }
    let mut acc = 0i64;
    for (i, (cost, position)) in xs.iter().enumerate() {
        acc = (acc * 31 + position * (i as i64 + 1) + i64::from(*cost < 32)) % 1_000_000_007;
    }
    format!("{acc}\n")
}

/// [`SWAPS`]'s `sort`, step for step: the same pivots make the same order of
/// equal costs.
fn sort(xs: &mut [(i64, i64)], low: usize, high: usize) {
    if low < high {
        let pivot = xs[high].0;
        let mut i = low;
        for j in low..high {
            if xs[j].0 <= pivot {
                xs.swap(i, j);
                i += 1;
            }
        }
        xs.swap(i, high);
        sort(xs, low, i.saturating_sub(1));
        sort(xs, i + 1, high);
    }
}

/// **A sixteen-byte value at a frame offset that is not a multiple of
/// sixteen is read and written whole**, on every backend, under the heap
/// check.
#[test]
fn sixteen_byte_values_at_any_offset_answer_the_same() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("sixteen-byte-slots", SWAPS);
        for k in [0, 1, 63, 64, 1000] {
            steps_cost(backend, &binary, (k, k), swaps_answer);
        }
    }
}

/// The two counts of steps [`SWAPS_BOUND`] is measured between.
const SWAPS_STEPS: (u64, u64) = (10_000, 40_000);

/// What one step of [`SWAPS`] costs on the copy-and-patch backend, in
/// instructions. A copy whose offset its scale of sixteen doesn't divide set
/// the offset up in a register first, and so did every other access of the
/// stencil, as a stencil's offsets fold all together or not at all. Measured
/// 783.9 instructions a step before, 765.6 after, and 725.5 once a read with
/// a default built no option.
const SWAPS_BOUND: f64 = 735.0;

/// **A sixteen-byte copy at an offset below 256 that is not a multiple of
/// sixteen takes its offset in the load or store itself**, not in a register
/// set up for it first.
#[test]
fn a_sixteen_byte_copy_takes_a_small_offset_in_the_instruction() {
    let (fewer, more) = SWAPS_STEPS;
    let steps = more - fewer;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("sixteen-byte-slots-cost", SWAPS);
        let n = steps_cost(backend, &binary, SWAPS_STEPS, swaps_answer);
        let each = n.map(|n| n as f64 / steps as f64);
        eprintln!("{backend}: {each:?} instructions a step");
        if backend == "stencil" && each.is_some_and(|e| e > SWAPS_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions a step, over {SWAPS_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `k` writes of a record of two words over the elements of a list of 32 with
/// `replaceAt`. `main` takes `k` and prints a checksum of the list.
const REPLACES: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Pair {
  left: Int,
  right: Int,
}

fn fill<C: Allocator>(ctx: C, xs: [Pair], i: Int, k: Int): [Pair] {
  if (i >= k) {
    xs
  } else {
    fill(ctx, xs.replaceAt(ctx, i % 32, Pair { left: i, right: i * 3 }), i + 1, k)
  }
}

fn sum(xs: [Pair], i: Int, acc: Int): Int {
  match (xs.get(i)) {
    .Some(p) => sum(xs, i + 1, (acc * 31 + p.left + p.right) % 1000000007),
    .None => acc,
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let xs = list.generate(ctx, 32, fn(n) => Pair { left: n, right: 0 });
  io.println(ctx, "${sum(fill(ctx, xs, 0, k), 0, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`REPLACES`] prints for `k` writes.
fn replaces_answer(k: u64) -> String {
    let mut xs: Vec<(i64, i64)> = (0..32).map(|n| (n, 0)).collect();
    for i in 0..k as i64 {
        xs[(i % 32) as usize] = (i, i * 3);
    }
    let acc = xs
        .iter()
        .fold(0i64, |acc, (l, r)| (acc * 31 + l + r) % 1_000_000_007);
    format!("{acc}\n")
}

/// The two counts of writes [`REPLACES_BOUND`] is measured between.
const REPLACES_STEPS: (u64, u64) = (10_000, 40_000);

/// What one write of [`REPLACES`] costs on the copy-and-patch backend, in
/// instructions. The list's offset went into a register before the `add`
/// that read it, because a load of a pair after it was not seen to overwrite
/// that register. Measured 49.2 instructions a write before, 48.2 after.
const REPLACES_BOUND: f64 = 48.7;

/// **An offset added to the frame goes in the `add` itself** when a load of a
/// pair is what overwrites its register next.
#[test]
fn an_offset_a_pair_load_overwrites_is_added_as_an_immediate() {
    let (fewer, more) = REPLACES_STEPS;
    let steps = more - fewer;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("sixteen-byte-slots-replaces", REPLACES);
        for k in [0, 1, 33] {
            steps_cost(backend, &binary, (k, k), replaces_answer);
        }
        let n = steps_cost(backend, &binary, REPLACES_STEPS, replaces_answer);
        let each = n.map(|n| n as f64 / steps as f64);
        eprintln!("{backend}: {each:?} instructions a write");
        if backend == "stencil" && each.is_some_and(|e| e > REPLACES_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions a write, over {REPLACES_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `k` steps of four calls that each take a list first and an index second,
/// from a function whose frame is wider than 256 bytes. `main` takes `k` and
/// prints a checksum of what the calls answer.
const PICKS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn pick(xs: [Int], i: Int): Int {
  xs.get(i % 16).withDefault(0)
}

fn walk(xs: [Int], ys: [Int], i: Int, k: Int, acc: Int): Int {
  if (i >= k) {
    acc
  } else {
    let a = pick(xs, i);
    let b = pick(ys, i + a);
    let c = pick(xs, a + b);
    let d = pick(ys, b + c);
    walk(xs, ys, i + 1, k, (acc * 7 + a + b * 3 + c * 5 + d) % 1000000007)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let xs = list.generate(ctx, 16, fn(n) => n * 5 % 16);
  let ys = list.generate(ctx, 16, fn(n) => n * 3 % 16);
  io.println(ctx, "${walk(xs, ys, 0, k, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`PICKS`] prints for `k` steps.
fn picks_answer(k: u64) -> String {
    let xs: Vec<i64> = (0..16).map(|n| n * 5 % 16).collect();
    let ys: Vec<i64> = (0..16).map(|n| n * 3 % 16).collect();
    let pick = |v: &[i64], i: i64| v[(i % 16) as usize];
    let mut acc = 0i64;
    for i in 0..k as i64 {
        let a = pick(&xs, i);
        let b = pick(&ys, i + a);
        let c = pick(&xs, a + b);
        let d = pick(&ys, b + c);
        acc = (acc * 7 + a + b * 3 + c * 5 + d) % 1_000_000_007;
    }
    format!("{acc}\n")
}

/// The two counts of steps [`PICKS_BOUND`] is measured between.
const PICKS_STEPS: (u64, u64) = (10_000, 40_000);

/// What one step of [`PICKS`] costs on the copy-and-patch backend, in
/// instructions. A list passed after the eight-byte answer began eight bytes
/// past a multiple of sixteen, so each copy of it into the call, past 256
/// bytes, set both offsets up in registers first. Measured 156.0
/// instructions a step before, 148.1 after.
const PICKS_BOUND: f64 = 152.0;

/// **A list passed to a call is copied with its offsets in the load and
/// store**, however wide the caller's frame.
#[test]
fn a_list_argument_is_copied_with_its_offsets_in_the_instructions() {
    let (fewer, more) = PICKS_STEPS;
    let steps = more - fewer;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("sixteen-byte-slots-picks", PICKS);
        for k in [0, 1, 17] {
            steps_cost(backend, &binary, (k, k), picks_answer);
        }
        let n = steps_cost(backend, &binary, PICKS_STEPS, picks_answer);
        let each = n.map(|n| n as f64 / steps as f64);
        eprintln!("{backend}: {each:?} instructions a step");
        if backend == "stencil" && each.is_some_and(|e| e > PICKS_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions a step, over {PICKS_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
