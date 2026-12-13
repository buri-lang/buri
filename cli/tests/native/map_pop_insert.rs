//! A map's `pop` of a key followed by an `insert` of the same key, natively,
//! on every native backend built in: what the pair answers, and the blocks it
//! takes, counted.

use crate::collection_costs::per_op;

/// `main` takes a mode, a count `k` and a size `n`. It builds a map of `n`
/// `Int` keys, then `k` times pops key `k % n` and inserts it again with its
/// value plus one, and prints the sum of the values. `none` builds the map and
/// prints 0.
const POPPED: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/map" import * as map;
from "core/map" import { Map };
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn keyed<C: Allocator>(ctx: C, i: Int, n: Int, acc: Map<Int, Int>): Map<Int, Int> {
  if (i == n) { acc } else { keyed(ctx, i + 1, n, acc.insert(ctx, i, 0)) }
}

fn rounds<C: Allocator>(ctx: C, m: Map<Int, Int>, k: Int, n: Int): Map<Int, Int> {
  if (k == 0) { m } else {
    let key = k % n;
    let (found, rest) = m.pop(ctx, key);
    rounds(ctx, rest.insert(ctx, key, found.withDefault(0) + 1), k - 1, n)
  }
}

fn total(m: Map<Int, Int>, i: Int, n: Int, acc: Int): Int {
  if (i == n) { acc } else { total(m, i + 1, n, acc + m.get(i).withDefault(0)) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let mode = args.first().withDefault("");
  let k = args.get(1).andThen(fn(s) => s.toInt()).withDefault(0);
  let n = args.get(2).andThen(fn(s) => s.toInt()).withDefault(1);
  let m = keyed(ctx, 0, n, map.empty());
  let sum = if (mode == "none") { 0 } else { total(rounds(ctx, m, k, n), 0, n, 0) };
  io.println(ctx, "${sum}").mapErr(fn(_e) => "stdout")
}
"#;

/// The pops [`POPPED`] makes.
const POPS: u64 = 50_000;

/// **A pop and an insert of the same key, on a map nothing else holds, take
/// no block.** A pop once hoisted a branch's last leaf into the branch's place
/// and gave its list back, so the insert after it built a one-child list and
/// then grew it: two blocks a round. Now the branch keeps its list, and the
/// insert writes into the room the pop left.
///
/// A map of one key is the exception: its pop empties it, and an empty map
/// holds no block, so the insert takes one, as it did before.
///
/// | keys | blocks a round before | after |
/// | --- | --- | --- |
/// | 1 | 1 | 1 |
/// | 2 | 2 | 0 |
/// | 64 | 2 | 0 |
///
/// The flat map's pop moves its last entry into the hole and its insert puts
/// the key back at the end, both in place. The instructions a round are
/// bounded about 5% above what they cost then:
///
/// | keys | copy-and-patch | LLVM |
/// | --- | --- | --- |
/// | 1 | 1725 | 732 |
/// | 2 | 1467 | 395 |
/// | 64 | 1606 | 435 |
#[test]
fn a_pop_then_an_insert_of_the_same_key_takes_no_block() {
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("map-pop-insert", POPPED);
        let llvm = backend == "llvm";
        for (n, most, (on_llvm, on_stencil)) in ROUNDS {
            let bound = if llvm { on_llvm } else { on_stencil };
            let size = n.to_string();
            let pops = POPS.to_string();
            let (instructions, blocks) = per_op(
                backend,
                &binary,
                "pop",
                &[&pops, &size],
                POPS,
                &format!("{POPS}\n"),
            );
            eprintln!("{backend}, {n} keys: {instructions:?} instructions and {blocks} blocks");
            if blocks > most {
                failures.push(format!("{backend}, {n} keys: {blocks} blocks, over {most}"));
            }
            if instructions.is_some_and(|i| i > bound) {
                failures.push(format!(
                    "{backend}, {n} keys: {instructions:?} instructions a round, over {bound}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Each map size: the most blocks the rounds may take, and the most
/// instructions a round may cost on LLVM and on copy-and-patch.
const ROUNDS: [(u64, u64, (u64, u64)); 3] = [
    (1, POPS, (769, 1804)),
    (2, 0, (415, 1532)),
    (64, 0, (457, 1677)),
];
