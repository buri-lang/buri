//! A `core/map` of `Int` keys counted with `alter`, as the runtime bench's
//! knucleotide counts k-mers, natively: what it answers after counts and
//! removals, and what a count costs, counted rather than timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// `main` takes a mode, a length `k` and a count `n`. It draws `n` bases from
/// a linear congruential generator and counts each run of `k` of them, as a
/// key of two bits a base, with `alter`. Mode `count` answers a sum over the
/// map's entries. Mode `drop` then removes every key whose count is odd, half
/// of them with `alter` and half with `pop`, and answers the same sum over
/// what is left. Mode `none` answers 0.
const PROGRAM: &str = r#"
from "core/bits" import * as bits;
from "core/env" import * as env;
from "core/io" import * as io;
from "core/map" import * as map;
from "core/map" import { Map };
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn counted<C: Allocator>(ctx: C, n: Int, mask: Int, k: Int, i: Int, last: Int, key: Int, m: Map<Int, Int>): Map<Int, Int> {
  if (i == n) { m } else {
    let next = (last * 3877 + 29573) % 139968;
    let key = (bits.shiftLeft(key, 2) | next * 4 / 139968) & mask;
    let m = if (i >= k - 1) { m.alter(ctx, key, fn(c) => .Some(c.withDefault(0) + 1)) } else { m };
    counted(ctx, n, mask, k, i + 1, next, key, m)
  }
}

fn dropped<C: Allocator>(ctx: C, m: Map<Int, Int>, keys: [Int], i: Int): Map<Int, Int> {
  match (keys.get(i)) {
    .None => m,
    .Some(key) => {
      let odd = m.get(key).withDefault(0) % 2 == 1;
      let m = if (!odd) { m } else if (i % 2 == 0) {
        m.alter(ctx, key, fn(_c) => .None)
      } else {
        let (_found, rest) = m.pop(ctx, key);
        rest
      };
      dropped(ctx, m, keys, i + 1)
    },
  }
}

fn summed(m: Map<Int, Int>, keys: [Int], i: Int, acc: Int): Int {
  match (keys.get(i)) {
    .None => acc,
    .Some(key) => summed(m, keys, i + 1, (acc * 31 + key * 7 + m.get(key).withDefault(0)) % 1000000007),
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let mode = args.first().withDefault("none");
  let k = args.get(1).andThen(fn(s) => s.toInt()).withDefault(1);
  let n = args.get(2).andThen(fn(s) => s.toInt()).withDefault(0);
  let mask = bits.shiftLeft(1, 2 * k) - 1;
  let answer = match (mode) {
    "count" => {
      let m = counted(ctx, n, mask, k, 0, 42, 0, map.empty<Int, Int>());
      summed(m, m.keys(ctx).sort(ctx), 0, m.length())
    },
    "drop" => {
      let m = counted(ctx, n, mask, k, 0, 42, 0, map.empty<Int, Int>());
      let m = dropped(ctx, m, m.keys(ctx), 0);
      summed(m, m.keys(ctx).sort(ctx), 0, m.length())
    },
    _ => 0,
  };
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`PROGRAM`] answers in `mode` for `k` and `n`.
fn expected(mode: &str, k: u32, n: i64) -> i64 {
    let mask = (1i64 << (2 * k)) - 1;
    let mut counts = std::collections::BTreeMap::new();
    let (mut last, mut key) = (42i64, 0i64);
    for i in 0..n {
        last = (last * 3877 + 29573) % 139968;
        key = ((key << 2) | (last * 4 / 139968)) & mask;
        if i >= i64::from(k) - 1 {
            *counts.entry(key).or_insert(0i64) += 1;
        }
    }
    if mode == "drop" {
        counts.retain(|_, c| *c % 2 == 0);
    }
    let start = counts.len() as i64;
    counts.iter().fold(start, |acc, (key, c)| {
        (acc * 31 + key * 7 + c) % 1_000_000_007
    })
}

/// The modes, lengths and counts [`check`] runs: a map that stays within its
/// first index, and maps that double it many times.
const CASES: [(&str, u32, i64); 6] = [
    ("count", 1, 50),
    ("count", 3, 2000),
    ("count", 8, 20000),
    ("drop", 1, 50),
    ("drop", 3, 2000),
    ("drop", 8, 20000),
];

/// Runs [`CASES`] and checks each answer against [`expected`], under the heap
/// check.
fn check(name: &str, binary: &std::path::Path) {
    let mut failures = Vec::new();
    for (mode, k, n) in CASES {
        let args = [mode.to_string(), k.to_string(), n.to_string()];
        let r = ran_command(heap_checked(std::process::Command::new(binary).args(&args)));
        let want = format!("{}\n", expected(mode, k, n));
        if r.status != 0 || r.stdout != want {
            failures.push(format!(
                "{name} {args:?}: {:?}, want {want:?}: {}",
                r.stdout, r.stderr
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// **Keys counted with `alter`, and removed with `alter` and `pop`, answer
/// as written** on every native backend.
#[test]
fn counted_keys_answer_as_written() {
    for (backend, build) in crate::e2e::probed_backends() {
        check(backend, &build("counted-keys", PROGRAM));
    }
}

/// **Counted keys answer the same in a program `buri build --release`
/// made.**
#[test]
fn counted_keys_answer_as_written_when_built_by_the_cli() {
    if crate::e2e::build_modes().iter().all(|(b, _)| *b != "llvm") {
        return;
    }
    let (_dir, binary) =
        crate::shared::buri_built("native-counted-keys", "cli", PROGRAM, &["--release"]);
    check("cli", &binary);
}

/// **A count of a key the map holds reads its index once**, counted rather
/// than timed.
///
/// In instructions a count, on LLVM on arm64: about 158 while the search answered the
/// key's place in the index, its caller read the entry's position from that
/// place again, and the new count went back through a scratch buffer on the
/// stack. About 142 once the search answers the position. The bound sits
/// about halfway.
#[test]
fn a_counted_key_reads_its_index_once() {
    const N: i64 = 400_000;
    let n = N.to_string();
    let want = format!("{}\n", expected("count", 6, N));
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("counted-key-costs", PROGRAM);
        let (per, _) = per_op(backend, &binary, "count", &["6", &n], N as u64, &want);
        eprintln!("{backend}: {per:?} instructions a count");
        let bounded = backend == "llvm" && cfg!(target_arch = "aarch64");
        if let Some(per) = per.filter(|&p| bounded && p > BOUND) {
            failures.push(format!(
                "{backend}: {per} instructions a count, over {BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// [`a_counted_key_reads_its_index_once`]'s bound.
const BOUND: u64 = 150;
