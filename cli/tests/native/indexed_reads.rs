//! `list.get` with `withDefault` in a loop: what it answers on every native
//! backend built in, an out-of-range read included, under the heap check, and
//! what a read costs, counted rather than timed.

/// `k` rounds, each the dot product of two lists of 1000, read with
/// `get(i)` and `get(i + 1)`, so each round's last read is past the end and
/// takes its default. `main` takes `k` and prints the total.
const DOT: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn dot(a: [Int], b: [Int], i: Int, acc: Int): Int {
  if (i == a.length()) {
    acc
  } else {
    let x = a.get(i).withDefault(0) * b.get(i + 1).withDefault(1);
    dot(a, b, i + 1, acc + x)
  }
}

fn rounds(a: [Int], b: [Int], k: Int, acc: Int): Int {
  if (k == 0) { acc } else { rounds(a, b, k - 1, (acc + dot(a, b, 0, k)) % 1000000007) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let a = list.range(ctx, 0, 1000).map(ctx, fn(x) => x % 97);
  let b = list.range(ctx, 0, 1000).map(ctx, fn(x) => x * 7 % 89);
  io.println(ctx, "${rounds(a, b, k, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`DOT`] prints for `k` rounds.
fn dot_answer(k: u64) -> String {
    let a = |i: u64| i % 97;
    let b = |i: u64| if i < 1000 { i * 7 % 89 } else { 1 };
    let dot: u64 = (0..1000).map(|i| a(i) * b(i + 1)).sum();
    let total = (1..=k)
        .rev()
        .fold(0, |acc, k| (acc + dot + k) % 1_000_000_007);
    format!("{total}\n")
}

/// The two counts of rounds [`DOT_BOUND`] is measured between.
const DOT_ROUNDS: (u64, u64) = (100, 1600);

/// What one element of [`DOT`] costs on the release backend, two reads and a
/// multiply-add with their overflow checks, in instructions. It measured 19.0
/// when each `get`'s answer was merged as one `{ i8, i64 }` phi, whose tag
/// `default<O2>` kept and tested with a `select`, and 16.0 with a phi for each
/// field. It measures 15.0 now that `i + 1` below a list's count is known not
/// to overflow. The checked multiply costs 4 instructions on arm64 and the
/// checked add 2, against 1 for an unchecked multiply-add, so the 8.9 an
/// element cost before overflow checks is out of reach.
const DOT_BOUND: f64 = 15.5;

/// **A read with a default costs a bounds test and a load, not a tag.** The
/// `Option` a `get` answers is merged out of its two arms field by field, so
/// the constant tag of each arm folds into the branch that chose it.
#[test]
fn a_read_with_a_default_costs_a_bounds_test_and_a_load() {
    let (fewer, more) = DOT_ROUNDS;
    let elements = (more - fewer) * 1000;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("indexed-reads", DOT);
        let n = crate::collection_costs::steps_cost(backend, &binary, DOT_ROUNDS, dot_answer);
        let each = n.map(|n| n as f64 / elements as f64);
        eprintln!("{backend}: {each:?} instructions an element");
        if backend == "llvm" && each.is_some_and(|e| e > DOT_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions an element, over {DOT_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
