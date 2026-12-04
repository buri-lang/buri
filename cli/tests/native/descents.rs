//! A lookup that walks down a tree and answers a number out of the leaf it
//! finds, natively, on every native backend built in: what the program prints,
//! and what a lookup costs, counted rather than timed.

use crate::collection_costs::steps_cost;
use crate::shared::{heap_checked, ran_command};
use std::process::Command;

/// A tree of a thousand leaves, ten children a branch, and a `core/map` of the
/// same thousand names, looked up `k` times by the step's name: in the tree
/// when `MODE` is `tree`, and in the map when it is `map`. `main` takes `k` and
/// prints the sum of the values found. Leaf `i` is named `k<i>` and holds `i`,
/// and step `i` looks up leaf `i % 1000`, so both modes print the same sum.
const LOOKUPS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/map" import * as map;
from "core/map" import { Map };
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

enum Tree {
  Leaf(Str, Int),
  Branch(Int, [Tree]),
}

fn build<C: Allocator>(ctx: C, depth: Int, at: Int, scale: Int): Tree {
  if (depth == 0) {
    .Leaf(str.format(ctx, "k${at}"), at)
  } else {
    .Branch(depth, kids(ctx, depth, at, scale, 0, []))
  }
}

fn kids<C: Allocator>(ctx: C, depth: Int, at: Int, scale: Int, d: Int, acc: [Tree]): [Tree] {
  if (d == 10) {
    acc
  } else {
    let kid = build(ctx, depth - 1, at + d * scale, scale * 10);
    kids(ctx, depth, at, scale, d + 1, acc.push(ctx, kid))
  }
}

fn lookup(t: Tree, rest: Int, key: Str): Option<Int> {
  match (t) {
    .Leaf(name, v) => if (name == key) { .Some(v) } else { .None },
    .Branch(_depth, children) => match (children[rest % 10]) {
      .None => .None,
      .Some(child) => lookup(child, rest / 10, key),
    },
  }
}

fn names<C: Allocator>(ctx: C, i: Int, acc: [Str]): [Str] {
  if (i == 1000) { acc } else { names(ctx, i + 1, acc.push(ctx, str.format(ctx, "k${i}"))) }
}

fn fill<C: Allocator>(ctx: C, m: Map<Str, Int>, keys: [Str], i: Int): Map<Str, Int> {
  match (keys[i]) {
    .None => m,
    .Some(k) => fill(ctx, m.insert(ctx, k, i), keys, i + 1),
  }
}

fn walked(t: Tree, keys: [Str], i: Int, n: Int, acc: Int): Int {
  if (i >= n) {
    acc
  } else {
    let j = i % 1000;
    let found = lookup(t, j, keys[j].withDefault("")).withDefault(-1);
    walked(t, keys, i + 1, n, acc + found)
  }
}

fn mapped(m: Map<Str, Int>, keys: [Str], i: Int, n: Int, acc: Int): Int {
  if (i >= n) {
    acc
  } else {
    let j = i % 1000;
    let found = m.get(keys[j].withDefault("")).withDefault(-1);
    mapped(m, keys, i + 1, n, acc + found)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let keys = names(ctx, 0, []);
  let sum = if ("MODE" == "map") {
    mapped(fill(ctx, map.empty<Str, Int>(), keys, 0), keys, 0, k, 0)
  } else {
    walked(build(ctx, 3, 0, 1), keys, 0, k, 0)
  };
  io.println(ctx, "${sum}").mapErr(fn(_e) => "stdout")
}
"#;

/// [`LOOKUPS`] looking up in `mode`.
fn lookups(mode: &str) -> String {
    LOOKUPS.replace("MODE", mode)
}

/// What [`LOOKUPS`] prints for `k` steps in either mode.
fn summed(k: u64) -> String {
    let sum: u64 = (0..k).map(|i| i % 1000).sum();
    format!("{sum}\n")
}

/// Every lookup finds its leaf, in both modes, whatever the count of steps.
#[test]
fn a_lookup_finds_every_leaf_down_a_tree_and_a_map() {
    for (backend, build) in crate::e2e::probed_backends() {
        for mode in ["tree", "map"] {
            let binary = build(&format!("descents-{mode}"), &lookups(mode));
            for k in [0, 1, 999, 1000, 2500] {
                let r = ran_command(heap_checked(Command::new(&binary).arg(k.to_string())));
                assert_eq!(r.status, 0, "{backend} {mode} {k}: {}", r.stderr);
                assert_eq!(r.stdout, summed(k), "{backend} {mode} {k}: {}", r.stderr);
            }
        }
    }
}

/// The two counts of steps the bounds are measured between, wide enough that
/// the difference runs to hundreds of millions of instructions.
const STEPS: (u64, u64) = (100_000, 1_100_000);

/// A lookup's cost on the copy-and-patch backend, in instructions, as
/// `(mode, before, after)` (Apple M-series, lowest of three).
const COSTS: [(&str, f64, f64); 2] = [("tree", 395.4, 261.4), ("map", 516.1, 371.9)];

/// **A descent that answers a number out of its leaf borrows every node on the
/// way down.** Copying the number out keeps nothing of the leaf, so each node
/// is lent to the step below and none is retained and released. Before, the
/// `.Some(v)` arm counted as keeping a piece of the node, so the descent owned
/// each node: it retained the child and released the parent at every level.
/// Each bound sits halfway, so either side of it is about 70 instructions a
/// lookup, 70 million over [`STEPS`], where two runs differ by well under a
/// million.
#[test]
fn a_descent_that_answers_a_number_retains_no_node() {
    let (fewer, more) = STEPS;
    let steps = more - fewer;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        for (mode, before, after) in COSTS {
            let binary = build(&format!("descents-cost-{mode}"), &lookups(mode));
            let n = steps_cost(backend, &binary, STEPS, summed);
            let each = n.map(|n| n as f64 / steps as f64);
            eprintln!("{backend} {mode}: {each:?} instructions a lookup");
            let bound = before - (before - after) / 2.0;
            if backend == "stencil" && each.is_some_and(|e| e > bound) {
                failures.push(format!(
                    "{backend} {mode}: {each:?} instructions a lookup, over {bound}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Lookups whose answers outlive the lookup: a name read out of a leaf and
/// returned, a map's string values kept in a list, a pair of a number and a
/// name, a record of numbers stored, and a node handed back whole after a
/// number was read out of it. Two closures capture a looked-up name and the
/// node. `main` prints each, and the heap check fails the run on a leak or a
/// double release.
const ESCAPES: &str = r#"
from "core/io" import * as io;
from "core/map" import * as map;
from "core/map" import { Map };
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout };

struct Point { x: Int, y: Int }

enum Tree {
  Leaf(Str, Int, Point),
  Branch([Tree]),
}

fn number(t: Tree, at: Int): Option<Int> {
  match (t) {
    .Leaf(_name, v, _p) => .Some(v),
    .Branch(children) => match (children[at]) {
      .None => .None,
      .Some(child) => number(child, 0),
    },
  }
}

fn name(t: Tree, at: Int): Option<Str> {
  match (t) {
    .Leaf(n, _v, _p) => .Some(n),
    .Branch(children) => match (children[at]) {
      .None => .None,
      .Some(child) => name(child, 0),
    },
  }
}

fn both(t: Tree, at: Int): Option<(Int, Str)> {
  match (t) {
    .Leaf(n, v, _p) => .Some((v, n)),
    .Branch(children) => match (children[at]) {
      .None => .None,
      .Some(child) => both(child, 0),
    },
  }
}

fn point(t: Tree, at: Int): Option<Point> {
  match (t) {
    .Leaf(_n, _v, p) => .Some(p),
    .Branch(children) => match (children[at]) {
      .None => .None,
      .Some(child) => point(child, 0),
    },
  }
}

fn numberAndNode(t: Tree): (Int, Tree) {
  let v = number(t, 1).withDefault(-1);
  (v, t)
}

fn leaf<C: Allocator>(ctx: C, i: Int): Tree {
  .Leaf(str.format(ctx, "n${i}"), i, Point { x: i, y: i * 2 })
}

fn values<C: Allocator>(ctx: C, m: Map<Str, Str>, keys: [Str], i: Int, acc: [Str]): [Str] {
  match (keys[i]) {
    .None => acc,
    .Some(k) => values(ctx, m, keys, i + 1, acc.push(ctx, m.get(k).withDefault("?"))),
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let inner = [leaf(ctx, 1), leaf(ctx, 2)];
  let t = Tree.Branch([leaf(ctx, 0), Tree.Branch(inner), leaf(ctx, 3)]);
  let n = name(t, 1).withDefault("none");
  let pair = both(t, 2).withDefault((-1, "none"));
  let origin = Point { x: 0, y: 0 };
  let points = [point(t, 0).withDefault(origin), point(t, 1).withDefault(origin)];
  let (v, back) = numberAndNode(t);
  let again = name(back, 0).withDefault("none");
  let a = str.format(ctx, "a${v}");
  let b = str.format(ctx, "b${v}");
  let m = map.empty<Str, Str>().insert(ctx, a, str.format(ctx, "x${pair.0}")).insert(ctx, b, n);
  let kept = values(ctx, m, [a, b], 0, []);
  let total = points.fold(fn(acc, p) => acc + p.x + p.y, 0);
  let first = kept[0].withDefault("");
  let second = kept[1].withDefault("");
  let missing = number(t, 9).withDefault(-1);
  let tag = name(t, 2).withDefault("none");
  let pick = fn(i: Int) => if (i > 0) { tag } else { "none" };
  let look = fn(i: Int) => name(back, i).withDefault("none");
  io.println(ctx, "${n} ${pair.0} ${pair.1} ${total} ${v} ${again} ${first} ${second} ${missing} ${pick(1)} ${look(1)}").mapErr(fn(_e) => "stdout")
}
"#;

/// A lookup's answer survives the lookup whatever it is: a counted name, a
/// pair holding one, a record of numbers, the node itself handed back, or a
/// closure that captured either.
#[test]
fn a_lookup_answer_outlives_the_lookup() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("descents-escapes", ESCAPES);
        let r = ran_command(heap_checked(&mut Command::new(&binary)));
        assert_eq!(r.status, 0, "{backend}: {}", r.stderr);
        assert_eq!(
            r.stdout, "n1 3 n3 3 1 n0 x3 n1 -1 n3 n1\n",
            "{backend}: {}",
            r.stderr
        );
    }
}
