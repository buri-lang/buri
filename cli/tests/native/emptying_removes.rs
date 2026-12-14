//! A list that `removeAt` empties and pushes fill again, as a stack machine's
//! operand stack does each time it is back at the top, natively, on every
//! native backend built in: what such programs answer, and how many blocks
//! the refills allocate, counted rather than timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// Prints one line: stacks of `Int`, `Str` and records, each pushed to,
/// emptied with `removeAt` and refilled, then read; an emptied list compared
/// with `[]`, its length, and an emptied list another holds too; lists
/// emptied by `take` and by a `..rest` pattern, refilled; and a map emptied
/// by `remove`, refilled.
const ANSWERS: &str = r#"
from "core/io" import * as io;
from "core/map" import * as map;
from "core/map" import { Map };
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout };

struct Pair {
  a: Int,
  b: Str,
}

fn drain<T, C: Allocator>(ctx: C, xs: [T]): [T] {
  if (xs.length() == 0) { xs } else { drain(ctx, xs.removeAt(ctx, xs.length() - 1)) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let ints = drain(ctx, [1, 2, 3].push(ctx, 4));
  let refilled = ints.push(ctx, 9).push(ctx, 8);
  let words = drain(ctx, [str.format(ctx, "a${1}"), str.format(ctx, "b${2}")]);
  let again = words.push(ctx, str.format(ctx, "c${3}"));
  let pairs = drain(ctx, [Pair { a: 1, b: str.format(ctx, "p${1}") }]);
  let pairsAgain = pairs.push(ctx, Pair { a: 7, b: str.format(ctx, "q${2}") });
  let kept = [5];
  let emptied = kept.removeAt(ctx, 0);
  let first = str.format(ctx, "${refilled.getOr(0, 0)} ${refilled.getOr(1, 0)} ${refilled.length()}");
  let second = str.format(ctx, "${again.getOr(0, "")} ${words.length()} ${pairsAgain.getOr(0, Pair { a: 0, b: "" }).b}");
  let third = str.format(ctx, "${ints == []} ${emptied.length()} ${kept.getOr(0, 0)} ${emptied.push(ctx, 6).getOr(0, 0)}");
  let took = [1, 2].push(ctx, 3).take(ctx, 0).push(ctx, 4);
  let one = [].push(ctx, 5);
  let rest = match (one) {
    [_, ..r] => r.push(ctx, 7),
    _ => [],
  };
  let m: Map<Int, Int> = map.empty();
  let refilledMap = m.insert(ctx, 1, 2).remove(ctx, 1).insert(ctx, 3, 4);
  let fourth = str.format(ctx, "${took.getOr(0, 0)} ${took.length()} ${rest.getOr(0, 0)} ${rest.length()}");
  let fifth = str.format(ctx, "${refilledMap.get(3).withDefault(0)} ${refilledMap.get(1).withDefault(-1)}");
  io.println(ctx, "${first} ${second} ${third} ${fourth} ${fifth}").mapErr(fn(_e) => "stdout")
}
"#;

/// **Programs that empty a list with `removeAt` and refill it answer the
/// same on every backend**, under the heap check, which also finds no block
/// left over and none freed twice.
#[test]
fn emptied_and_refilled_lists_answer_the_same() {
    let want = "9 8 2 c3 0 q2 true 0 5 6 4 1 7 1 4 -1\n";
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("emptying-removes", ANSWERS);
        let ran = ran_command(heap_checked(&mut std::process::Command::new(&binary)));
        assert_eq!(ran.status, 0, "{backend}: {}", ran.stderr);
        assert_eq!(ran.stdout, want, "{backend}");
    }
}

/// `main` takes a mode and a count `n`, and runs `n` rounds over one list
/// that each round fills and empties. In the `remove` mode a round pushes two
/// numbers and pops both with `removeAt`; in `take` it pushes two and keeps
/// none with `take`; in `rest` it pushes one and matches `[x, ..rest]`; in
/// `map` it inserts one key into a map and removes it. Each round adds what
/// it read. In the `none` mode it does nothing.
const STACK: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/map" import * as map;
from "core/map" import { Map };
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn removes<C: Allocator>(ctx: C, i: Int, n: Int, stack: [Int], acc: Int): Int {
  if (i >= n) {
    acc
  } else {
    let full = stack.push(ctx, i).push(ctx, 1);
    let top = full.getOr(1, 0);
    let half = full.removeAt(ctx, 1);
    let below = half.getOr(0, 0);
    removes(ctx, i + 1, n, half.removeAt(ctx, 0), acc + top + below)
  }
}

fn takes<C: Allocator>(ctx: C, i: Int, n: Int, stack: [Int], acc: Int): Int {
  if (i >= n) {
    acc
  } else {
    let full = stack.push(ctx, i).push(ctx, 1);
    let read = full.getOr(0, 0) + full.getOr(1, 0);
    takes(ctx, i + 1, n, full.take(ctx, 0), acc + read)
  }
}

fn rests<C: Allocator>(ctx: C, i: Int, n: Int, stack: [Int], acc: Int): Int {
  if (i >= n) {
    acc
  } else {
    match (stack.push(ctx, i + 1)) {
      [x, ..rest] => rests(ctx, i + 1, n, rest, acc + x),
      _ => acc,
    }
  }
}

fn maps<C: Allocator>(ctx: C, i: Int, n: Int, m: Map<Int, Int>, acc: Int): Int {
  if (i >= n) {
    acc
  } else {
    let full = m.insert(ctx, i, i + 1);
    let read = full.get(i).withDefault(0);
    maps(ctx, i + 1, n, full.remove(ctx, i), acc + read)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let n = args.get(1).andThen(fn(s) => s.toInt()).withDefault(0);
  let total = match (args.first().withDefault("")) {
    "remove" => removes(ctx, 0, n, [], 0),
    "take" => takes(ctx, 0, n, [], 0),
    "rest" => rests(ctx, 0, n, [], 0),
    "map" => maps(ctx, 0, n, map.empty(), 0),
    _ => 0,
  };
  io.println(ctx, "${total}").mapErr(fn(_e) => "stdout")
}
"#;

/// How many rounds [`STACK`] runs.
const ROUNDS: u64 = 100_000;

/// **A list that empties and refills allocates a few blocks for the whole
/// run, not one a round.** Emptying a list with `removeAt`, `take`, a
/// `..rest` pattern or a map's `remove` freed its block, so the next push
/// allocated a new one each round; now the emptied list keeps its block. The
/// bound is 4 blocks for the whole run, on every backend.
#[test]
fn a_list_that_empties_and_refills_keeps_its_block() {
    let want = format!("{}\n", ROUNDS * (ROUNDS - 1) / 2 + ROUNDS);
    let n = ROUNDS.to_string();
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("emptying-lists", STACK);
        for mode in ["remove", "take", "rest", "map"] {
            let (instructions, blocks) = per_op(backend, &binary, mode, &[&n], ROUNDS, &want);
            eprintln!("{backend} {mode}: {instructions:?} instructions a round, {blocks} blocks");
            if blocks > 4 {
                failures.push(format!(
                    "{backend} {mode}: {blocks} blocks over {ROUNDS} rounds"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
