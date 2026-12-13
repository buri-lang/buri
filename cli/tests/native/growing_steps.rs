//! A string grown by short pieces, a list pushed onto or written in place, and
//! an ordered map inserted into or updated, natively, on every native backend
//! built in: what each step answers, owned and shared, and what an owned step
//! costs, counted rather than timed.
//!
//! Every program runs as it ships and once more under the heap check.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// Enough steps that the work dwarfs launching the process.
const STEPS: u64 = 1_000_000;

/// `main` takes the mode and the number of steps, and prints one number.
const STEPPED: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/orderedmap" import * as orderedmap;
from "core/orderedmap" import { OrderedMap };
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Wide { a: Int, b: Int, c: Int, d: Int, e: Int, f: Int, g: Int, h: Int, k: Int }

fn grown<C: Allocator>(ctx: C, s: Str, piece: Str, i: Int, n: Int): Str {
  if (i >= n) { s } else { grown(ctx, s.concat(ctx, piece), piece, i + 1, n) }
}

fn read<C: Allocator>(ctx: C, s: Str, i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc + s.length() } else {
    let t = s.concat(ctx, "ab\u{e9}");
    let seen = if (t.charAt(t.length() / 2).isSome()) { 1 } else { 0 };
    read(ctx, t, i + 1, n, acc + seen)
  }
}

fn forked<C: Allocator>(ctx: C, s: Str, i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc + s.length() } else {
    let t = s.concat(ctx, "xy");
    forked(ctx, s.concat(ctx, "z"), i + 1, n, acc + t.length())
  }
}

fn pushed<C: Allocator>(ctx: C, xs: [Int], i: Int, n: Int): [Int] {
  if (i >= n) { xs } else { pushed(ctx, xs.push(ctx, i), i + 1, n) }
}

fn branched<C: Allocator>(ctx: C, xs: [Int], i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc + xs.length() } else {
    let ys = xs.push(ctx, i);
    branched(ctx, xs.concat(ctx, [i, i]), i + 1, n, acc + ys.length())
  }
}

fn replaced<C: Allocator>(ctx: C, xs: [Int], i: Int, n: Int): [Int] {
  if (i >= n) { xs } else { replaced(ctx, xs.replaceAt(ctx, i % 64, i), i + 1, n) }
}

fn kept<C: Allocator>(ctx: C, xs: [Int], i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc + xs.sum() } else {
    let ys = xs.replaceAt(ctx, i % 64, i);
    kept(ctx, ys, i + 1, n, acc + xs[i % 64].withDefault(0))
  }
}

fn pushedWide<C: Allocator>(ctx: C, xs: [Wide], i: Int, n: Int): [Wide] {
  if (i >= n) { xs } else {
    pushedWide(ctx, xs.push(ctx, Wide { a: i, b: 1, c: 2, d: 3, e: 4, f: 5, g: 6, h: 7, k: i }).removeAt(ctx, 0), i + 1, n)
  }
}

fn pushedText<C: Allocator>(ctx: C, xs: [Str], i: Int, n: Int): [Str] {
  if (i >= n) { xs } else { pushedText(ctx, xs.push(ctx, "ab").removeAt(ctx, 0), i + 1, n) }
}

fn insertedNear<C: Allocator>(ctx: C, xs: [Int], i: Int, n: Int): [Int] {
  if (i >= n) { xs } else { insertedNear(ctx, xs.insertAt(ctx, i % 4, i).removeAt(ctx, 4), i + 1, n) }
}

fn insertedBehind<C: Allocator>(ctx: C, xs: [Str], i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc + xs.length() } else {
    let longer = xs.push(ctx, "x".concat(ctx, "y"));
    let seen = longer.length();
    insertedBehind(ctx, xs.insertAt(ctx, 0, "y"), i + 1, n, acc + seen)
  }
}

fn pushedBehind<C: Allocator>(ctx: C, xs: [Str], i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc + xs.length() } else {
    let longer = xs.push(ctx, "x".concat(ctx, "y"));
    let seen = longer.length();
    pushedBehind(ctx, xs.push(ctx, "y"), i + 1, n, acc + seen)
  }
}

fn emptied<C: Allocator>(ctx: C, xs: [[Int]], i: Int, n: Int): [[Int]] {
  if (i >= n) { xs } else { emptied(ctx, xs.replaceAt(ctx, i % 64, []), i + 1, n) }
}

fn filled<C: Allocator>(ctx: C, xs: [[Int]], i: Int, n: Int): [[Int]] {
  if (i >= n) { xs } else { filled(ctx, xs.replaceAt(ctx, i % 64, [i]), i + 1, n) }
}

fn inserted<C: Allocator>(ctx: C, m: OrderedMap<Int, Int>, i: Int, n: Int): OrderedMap<Int, Int> {
  if (i >= n) { m } else { inserted(ctx, m.insert(ctx, i * 7919 % 1000, i), i + 1, n) }
}

fn updated<C: Allocator>(ctx: C, m: OrderedMap<Int, Int>, i: Int, n: Int): OrderedMap<Int, Int> {
  if (i >= n) { m } else { updated(ctx, m.update(ctx, i * 7919 % 1000, fn(v) => v + i), i + 1, n) }
}

fn widened<C: Allocator>(ctx: C, m: OrderedMap<Int, Wide>, i: Int, n: Int): OrderedMap<Int, Wide> {
  if (i >= n) { m } else {
    widened(ctx, m.update(ctx, i * 7919 % 1000, fn(w) => Wide { a: w.a + i, b: w.b, c: w.c, d: w.d, e: w.e, f: w.f, g: w.g, h: w.h, k: w.k + 1 }), i + 1, n)
  }
}

fn persisted<C: Allocator>(ctx: C, m: OrderedMap<Int, Int>, i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc + m.length() } else {
    let next = m.insert(ctx, i * 7919 % 1000, i);
    persisted(ctx, next, i + 1, n, acc + m.length())
  }
}

fn values(m: OrderedMap<Int, Int>): Int {
  m.fold(fn(acc, _k, v) => acc + v, 0)
}

fn keyed<C: Allocator>(ctx: C): OrderedMap<Int, Int> {
  orderedmap.of(ctx, list.range(ctx, 0, 1000).map(ctx, fn(i) => (i, 0)))
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let n = args.get(1).andThen(fn(s) => s.toInt()).withDefault(0);
  let answer = match (args.first()) {
    .Some("concat") => grown(ctx, "", "abcdefgh", 0, n).length(),
    .Some("concat-wide") => grown(ctx, "", "abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyz", 0, n).length(),
    .Some("concat-indexed") => read(ctx, "", 0, n, 0),
    .Some("concat-shared") => forked(ctx, "", 0, n, 0),
    .Some("push") => pushed(ctx, [], 0, n).length(),
    .Some("push-shared") => branched(ctx, [], 0, n, 0),
    .Some("replace") => replaced(ctx, list.repeat(ctx, 0, 64), 0, n).sum(),
    .Some("replace-shared") => kept(ctx, list.repeat(ctx, 0, 64), 0, n, 0),
    .Some("push-wide") => pushedWide(ctx, list.repeat(ctx, Wide { a: 0, b: 1, c: 2, d: 3, e: 4, f: 5, g: 6, h: 7, k: 0 }, 4), 0, n).fold(fn(acc, w) => acc + w.a + w.k, 0),
    .Some("push-text") => pushedText(ctx, list.repeat(ctx, "a", 4), 0, n).fold(fn(acc, s) => acc + s.length(), 0),
    .Some("insert-near") => insertedNear(ctx, list.repeat(ctx, 0, 4), 0, n).sum(),
    .Some("insert-behind") => insertedBehind(ctx, [], 0, n, 0),
    .Some("push-behind") => pushedBehind(ctx, [], 0, n, 0),
    .Some("replace-emptied") => emptied(ctx, list.repeat(ctx, [7], 64), 0, n).fold(fn(acc, l) => acc + l.length() + 1, 0),
    .Some("replace-filled") => filled(ctx, list.repeat(ctx, [], 64), 0, n).fold(fn(acc, l) => acc + l.sum(), 0),
    .Some("insert") => values(inserted(ctx, orderedmap.empty(), 0, n)),
    .Some("update") => values(updated(ctx, keyed(ctx), 0, n)),
    .Some("update-wide") => {
      let wide = orderedmap.of(ctx, list.range(ctx, 0, 1000).map(ctx, fn(i) => (i, Wide { a: 0, b: 1, c: 2, d: 3, e: 4, f: 5, g: 6, h: 7, k: 0 })));
      widened(ctx, wide, 0, n).fold(fn(acc, _k, w) => acc + w.a + w.k + w.h, 0)
    },
    .Some("insert-shared") => persisted(ctx, orderedmap.empty(), 0, n, 0),
    _ => 0,
  };
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// What each mode prints after `n` steps, worked out step by step.
fn answer(mode: &str, n: u64) -> u64 {
    let key = |i: u64| i * 7919 % 1000;
    match mode {
        "concat" => 8 * n,
        "concat-wide" => 78 * n,
        // Each step adds three scalars, and the middle one is always there.
        "concat-indexed" => n + 3 * n,
        "concat-shared" => (0..n).map(|i| i + 2).sum::<u64>() + n,
        "push" => n,
        "push-shared" => (0..n).map(|i| 2 * i + 1).sum::<u64>() + 2 * n,
        "replace" => (n.saturating_sub(64)..n).sum(),
        "replace-shared" => {
            let mut xs = [0u64; 64];
            let mut acc = 0;
            for i in 0..n {
                acc += xs[(i % 64) as usize];
                xs[(i % 64) as usize] = i;
            }
            acc + xs.iter().sum::<u64>()
        }
        // A push and a removeAt keep the last four.
        "push-wide" => 2 * (n.saturating_sub(4)..n).sum::<u64>(),
        "push-text" => 4 + n.min(4),
        "insert-near" => {
            let mut xs = vec![0u64; 4];
            for i in 0..n {
                xs.insert((i % 4) as usize, i);
                xs.remove(4);
            }
            xs.iter().sum()
        }
        // Each step's longer list is one past the `i` elements before it.
        "insert-behind" => (0..n).map(|i| i + 1).sum::<u64>() + n,
        "push-behind" => (0..n).map(|i| i + 1).sum::<u64>() + n,
        "replace-emptied" => (0..64).map(|j| if j < n { 1 } else { 2 }).sum(),
        "replace-filled" => (n.saturating_sub(64)..n).sum(),
        "insert" => {
            let mut m = std::collections::BTreeMap::new();
            for i in 0..n {
                m.insert(key(i), i);
            }
            m.values().sum()
        }
        "update" => (0..n).sum(),
        "update-wide" => (0..n).sum::<u64>() + n + 7 * 1000,
        "insert-shared" => {
            let mut m = std::collections::BTreeSet::new();
            let mut acc = 0;
            for i in 0..n {
                acc += m.len() as u64;
                m.insert(key(i));
            }
            acc + m.len() as u64
        }
        _ => 0,
    }
}

/// **Every step answers what it did, whichever path the runtime took for it.**
/// A piece of 8 bytes or of 78, appended to a string that owns its block, one
/// whose scalars were just read, and one still held elsewhere; a push and a
/// concatenation onto a list owned and shared; a push of nine words and of a
/// string; `insertAt` near the end of a short list; `replaceAt` on a list
/// owned and shared, over empty lists and full ones; and an ordered map
/// inserted into, updated with values of one word and of nine, and inserted
/// into while the map before is still read.
///
/// Two modes push onto a list, read the longer list and drop it, then push or
/// insert onto the shorter one, whose block still holds the longer one's last
/// string past its end. Each such step copied the list into a block of twice
/// the capacity, so these took the machine's memory within 3000 steps: the
/// copy now keeps the capacity where the block had room.
#[test]
fn growing_a_value_answers_the_same_owned_or_shared() {
    let n = 3000;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("growing-steps-answers", STEPPED);
        for mode in [
            "concat",
            "concat-wide",
            "concat-indexed",
            "concat-shared",
            "push",
            "push-shared",
            "replace",
            "replace-shared",
            "push-wide",
            "push-text",
            "insert-near",
            "insert-behind",
            "push-behind",
            "replace-emptied",
            "replace-filled",
            "insert",
            "update",
            "update-wide",
            "insert-shared",
        ] {
            let ran = ran_command(heap_checked(
                std::process::Command::new(&binary).args([mode, &n.to_string()]),
            ));
            let want = format!("{}\n", answer(mode, n));
            if ran.status != 0 || ran.stdout != want {
                failures.push(format!(
                    "{backend} {mode}: exit {}, printed {:?}, want {want:?}\n{}",
                    ran.status, ran.stdout, ran.stderr
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// **An owned step calls nothing it doesn't need.** A string's append of a
/// short piece, a list's push and its `replaceAt` each have a path for a
/// block the step owns and has room in. Each of those paths once ran the whole
/// function's entry, saving every register any path used, and called out for
/// what only the other paths need: a scalar index's release, a long copy, a
/// check against blocks freed early. Those moved to functions of their own, so
/// the common path saves next to nothing.
///
/// In instructions a step on the copy-and-patch backend, an 8-byte append went
/// from 157 to 124, a push from 150 to 121, and a `replaceAt` from 102 to 91.
///
/// Then the push and `replaceAt` paths stopped saving registers at all: each
/// ends in its copy, and a long element's `memcpy` is the tail call. A
/// `replaceAt` over an empty list, which is what an ordered map's descent
/// leaves in a node's place, no longer calls out to release it; `insertAt`
/// shifts a short tail inline; and an element's all-zero test reads a few
/// overlapping words in place of a loop. A push went from 120 to 99, an
/// `insertAt` and `removeAt` from 233 to 214, a `replaceAt` from 91 to 82 and
/// one over an empty list from 127 to 108, and an ordered map's update from
/// 2332 to 2220. A push of nine words and of a string each `removeAt` the
/// first element, so the list stays short and no page faults land in the
/// count: they went from 341 to 317 and from 341 to 296. A `replaceAt` over a
/// full list, which releases what it replaces, read 272 before and 275 after,
/// and is bounded so it stays there.
///
/// Each bound sits about halfway. LLVM open-codes an append and inlines the
/// rest, so only the copy-and-patch backend is bounded there, but for a push.
///
/// LLVM's push called the runtime, whose path for a block it owns and has
/// room in is a test of the count and a store. It now writes in place itself
/// where the element holds no counts: a push of an `Int` went from 75 to 37
/// instructions a step, and of nine words from 190 to 135. Their bounds sit
/// halfway.
#[test]
fn an_owned_step_saves_next_to_nothing() {
    let steps = STEPS.to_string();
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("growing-steps-costs", STEPPED);
        for (mode, bound, on_llvm) in [
            ("concat", 140, None),
            ("push", 110, Some(56)),
            ("replace", 86, None),
            ("push-wide", 329, Some(162)),
            ("push-text", 318, None),
            ("insert-near", 223, None),
            ("replace-emptied", 117, None),
            ("replace-filled", 285, None),
            ("update", 2276, None),
        ] {
            let want = format!("{}\n", answer(mode, STEPS));
            let (n, blocks) = per_op(backend, &binary, mode, &[&steps], STEPS, &want);
            eprintln!("{backend}, {mode}: {n:?} instructions a step, {blocks} blocks");
            let bound = if backend == "stencil" {
                Some(bound)
            } else {
                on_llvm
            };
            let over = n.zip(bound).filter(|&(n, bound)| n > bound);
            if let Some((n, bound)) = over {
                failures.push(format!(
                    "{backend} {mode}: {n} instructions a step, over {bound}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
