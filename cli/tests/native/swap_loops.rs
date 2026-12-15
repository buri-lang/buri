//! A loop that swaps elements of a list with `replaceAt`, as fannkuch's
//! pancake flips do, natively, on every native backend built in: what it
//! answers, whether the list was held once or shared, and what a step costs,
//! counted rather than timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// Prints one line of answers. Each reverses a stretch of a list by swapping
/// its ends inward: a fresh list, one the program still prints afterwards, a
/// stretch running past the end, an empty list, and lists of text, fresh and
/// still printed afterwards, whose elements hold counts.
const ANSWERS: &str = r#"
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator };

fn swap<C: Allocator>(ctx: C, xs: [Int], i: Int, j: Int): [Int] {
  let a = xs.get(i).withDefault(0);
  let b = xs.get(j).withDefault(0);
  xs.replaceAt(ctx, i, b).replaceAt(ctx, j, a)
}

fn reversed<C: Allocator>(ctx: C, xs: [Int], i: Int, j: Int): [Int] {
  if (i >= j) { xs } else { reversed(ctx, swap(ctx, xs, i, j), i + 1, j - 1) }
}

fn swapText<C: Allocator>(ctx: C, xs: [Str], i: Int, j: Int): [Str] {
  let a = xs.get(i).withDefault("-");
  let b = xs.get(j).withDefault("-");
  xs.replaceAt(ctx, i, b).replaceAt(ctx, j, a)
}

fn reversedText<C: Allocator>(ctx: C, xs: [Str], i: Int, j: Int): [Str] {
  if (i >= j) { xs } else { reversedText(ctx, swapText(ctx, xs, i, j), i + 1, j - 1) }
}

fn words<C: Allocator>(ctx: C, k: Int, n: Int, acc: [Str]): [Str] {
  if (k >= n) { acc } else { words(ctx, k + 1, n, acc.push(ctx, str.format(ctx, "w${k}"))) }
}

fn shown<C: Allocator>(ctx: C, xs: [Int]): Str { str.format(ctx, "${xs}") }

fn shownText<C: Allocator>(ctx: C, xs: [Str]): Str { str.format(ctx, "${xs}") }

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let fresh = reversed(ctx, list.range(ctx, 0, 6), 0, 5);
  let kept = list.range(ctx, 0, 6);
  let turned = reversed(ctx, kept, 1, 4);
  let past = reversed(ctx, list.range(ctx, 0, 4), 2, 7);
  let empty = reversed(ctx, [], 0, 3);
  let text = reversedText(ctx, words(ctx, 0, 4, []), 0, 3);
  let keptText = words(ctx, 0, 4, []);
  let pastText = reversedText(ctx, keptText, 2, 5);
  let answers = [shown(ctx, fresh), shown(ctx, turned), shown(ctx, kept), shown(ctx, past),
    shown(ctx, empty), shownText(ctx, text), shownText(ctx, pastText),
    shownText(ctx, keptText)].join(ctx, " ");
  io.println(host.stdout, answers).mapErr(fn(_e) => "stdout")
}
"#;

/// **A swap loop answers the same whether its list is held once or shared.**
/// A list the program still names afterwards keeps what it held, a swap past
/// the end changes nothing, and text elements are released once each. Under
/// the heap check.
#[test]
fn a_swap_loop_answers_the_same_whether_its_list_is_held_once_or_shared() {
    let want = "[5, 4, 3, 2, 1, 0] [0, 4, 3, 2, 1, 5] [0, 1, 2, 3, 4, 5] [0, 1, 0, 0] [] \
                [\"w3\", \"w2\", \"w1\", \"w0\"] [\"w0\", \"w1\", \"-\", \"-\"] \
                [\"w0\", \"w1\", \"w2\", \"w3\"]\n";
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("swap-loops", ANSWERS);
        let ran = ran_command(heap_checked(&mut std::process::Command::new(&binary)));
        assert_eq!(ran.status, 0, "{backend}: {}", ran.stderr);
        assert_eq!(ran.stdout, want, "{backend}");
    }
}

/// `main` takes the mode and a count `n`. `flips` reverses a list of 64
/// numbers `n` times by swapping its ends inward, 32 swaps a time, and prints
/// its first number.
const FLIPS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn swap<C: Allocator>(ctx: C, xs: [Int], i: Int, j: Int): [Int] {
  let a = xs.get(i).withDefault(0);
  let b = xs.get(j).withDefault(0);
  xs.replaceAt(ctx, i, b).replaceAt(ctx, j, a)
}

fn reversed<C: Allocator>(ctx: C, xs: [Int], i: Int, j: Int): [Int] {
  if (i >= j) { xs } else { reversed(ctx, swap(ctx, xs, i, j), i + 1, j - 1) }
}

fn flips<C: Allocator>(ctx: C, xs: [Int], left: Int): [Int] {
  if (left <= 0) { xs } else { flips(ctx, reversed(ctx, xs, 0, 63), left - 1) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let n = args.get(1).andThen(fn(s) => s.toInt()).withDefault(0);
  let answer = match (args.first()) {
    .Some("flips") => flips(ctx, list.range(ctx, 0, 64), n).first().withDefault(-1),
    _ => 0,
  };
  io.println(ctx, str.format(ctx, "${answer}")).mapErr(fn(_e) => "stdout")
}
"#;

/// **A swap loop tests its list's count once, not on every swap.** The first
/// swap of a pass makes the list held once, copying it where it is shared,
/// and the rest write in place without asking again. A swap past the end
/// calls nothing.
///
/// In instructions a pass of 32 swaps, the release backend went from about
/// 770 to 556. The copy-and-patch backend, which this doesn't touch, costs
/// about 3,970. The list is allocated once, and no pass copies it.
///
/// **Nor are the swaps' indices checked against the list's length**, where
/// one test before the loop shows both stay inside it (`versioned_loops`).
/// The release backend's pass went from 556 to 176. The bounds, 250 and
/// 5,000, catch the count test or the bounds checks coming back into the
/// loop.
#[test]
fn a_swap_loop_tests_its_lists_count_once() {
    const PASSES: u64 = 20_001;
    let passes = PASSES.to_string();
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let bound = if backend == "llvm" { 250 } else { 5_000 };
        let binary = build("swap-loops-flips", FLIPS);
        let (n, blocks) = per_op(backend, &binary, "flips", &[&passes], PASSES, "63\n");
        eprintln!("{backend}, flips: {n:?} instructions a pass, {blocks} blocks");
        if blocks > 1 {
            failures.push(format!("{backend} flips: {blocks} blocks, over 1"));
        }
        if let Some(n) = n.filter(|&n| n > bound) {
            failures.push(format!(
                "{backend} flips: {n} instructions a pass, over {bound}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// **A loop of replaces answers the same through `buri test`**, on every
/// backend and in release: a swap loop over a list still named afterwards, a
/// loop whose two branches replace different places and one that skips, a
/// replace past the end before a push, and text elements swapped. Under the
/// heap check.
#[test]
fn a_loop_of_replaces_answers_the_same_under_buri_test() {
    let test = r#"
fn swap<C: Allocator>(ctx: C, xs: [Int], i: Int, j: Int): [Int] {
    let a = xs.get(i).withDefault(0);
    let b = xs.get(j).withDefault(0);
    xs.replaceAt(ctx, i, b).replaceAt(ctx, j, a)
}

fn reversed<C: Allocator>(ctx: C, xs: [Int], i: Int, j: Int): [Int] {
    if (i >= j) { xs } else { reversed(ctx, swap(ctx, xs, i, j), i + 1, j - 1) }
}

fn mixed<C: Allocator>(ctx: C, xs: [Int], k: Int): [Int] {
    if (k == 0) { xs } else if (k % 3 == 0) { mixed(ctx, xs, k - 1) } else {
        let ys = if (k % 2 == 0) { xs.replaceAt(ctx, 0, k) } else { xs.replaceAt(ctx, 1, k) };
        mixed(ctx, ys, k - 1)
    }
}

fn pushed<C: Allocator>(ctx: C, xs: [Int], k: Int): [Int] {
    if (k == 0) { xs } else { pushed(ctx, xs.replaceAt(ctx, 9, k).push(ctx, k), k - 1) }
}

fn swapText<C: Allocator>(ctx: C, xs: [Str], i: Int, j: Int): [Str] {
    let a = xs.get(i).withDefault("-");
    let b = xs.get(j).withDefault("-");
    xs.replaceAt(ctx, i, b).replaceAt(ctx, j, a)
}

fn reversedText<C: Allocator>(ctx: C, xs: [Str], i: Int, j: Int): [Str] {
    if (i >= j) { xs } else { reversedText(ctx, swapText(ctx, xs, i, j), i + 1, j - 1) }
}

test "loops of replaces" {
    let ctx = context { Allocator: alloc() };
    let kept = [0, 1, 2, 3, 4, 5];
    assert.equal(reversed(ctx, kept, 1, 4), [0, 4, 3, 2, 1, 5]);
    assert.equal(mixed(ctx, kept, 7), [2, 1, 2, 3, 4, 5]);
    assert.equal(pushed(ctx, kept, 3), [0, 1, 2, 3, 4, 5, 3, 2, 1]);
    assert.equal(kept, [0, 1, 2, 3, 4, 5]);
    let words = [str.format(ctx, "w${kept.length()}"), str.format(ctx, "v${kept.length()}"), "u"];
    assert.equal(reversedText(ctx, words, 0, 2), ["u", "v6", "w6"]);
    assert.equal(words, ["w6", "v6", "u"]);
}
"#;
    crate::match_moves::passes("swap-loops-cli", test, 1);
}
