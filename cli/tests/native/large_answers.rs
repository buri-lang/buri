//! A function that answers a large value made on the way to where its arms
//! meet, natively, on every native backend built in: what the program
//! answers, and what a lookup costs, counted rather than timed.

use crate::collection_costs::steps_cost;

/// An ordered map of 1,000 keys to records of 1,280 bytes, asked `k` times
/// for a key that is there 20 times in 21. `main` takes `k` and prints the
/// map's length and the sum of one field of what each lookup finds, or 1.
const LOOKUPS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/orderedmap" import * as ordmap;
from "core/orderedmap" import { OrderedMap };
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct A { a: Int, b: Int, c: Int, d: Int, e: Int, f: Int, g: Int, h: Int }
struct B { a: A, b: A, c: A, d: A, e: A }
struct C { a: B, b: B, c: B, d: B }

fn mkA(i: Int): A { A { a: i, b: i + 1, c: i + 2, d: i + 3, e: i + 4, f: i + 5, g: i + 6, h: i + 7 } }
fn mkB(i: Int): B { B { a: mkA(i), b: mkA(i + 1), c: mkA(i + 2), d: mkA(i + 3), e: mkA(i + 4) } }
fn mkC(i: Int): C { C { a: mkB(i), b: mkB(i * 2), c: mkB(i * 3), d: mkB(i * 4) } }

fn fill<X: Allocator>(ctx: X, m: OrderedMap<Int, C>, i: Int): OrderedMap<Int, C> {
  if (i >= 1000) { m } else { fill(ctx, m.insert(ctx, (i * 7919) % 1000, mkC((i * 7919) % 1000)), i + 1) }
}

fn sum(m: OrderedMap<Int, C>, i: Int, k: Int, acc: Int): Int {
  if (i >= k) { acc } else {
    let v = match (m.get((i * 31) % 1050)) { .Some(c) => c.d.e.h, .None => 1 };
    sum(m, i + 1, k, (acc + v) % 1000000007)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let m = fill(ctx, ordmap.empty(), 0);
  io.println(ctx, "${m.length()} ${sum(m, 0, k, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`LOOKUPS`] prints for `k` lookups.
fn lookups_answer(k: u64) -> String {
    let sum = (0..k)
        .map(|t| (t * 31) % 1050)
        .map(|j| if j < 1000 { 4 * j + 11 } else { 1 })
        .fold(0, |acc, v| (acc + v) % 1_000_000_007);
    format!("1000 {sum}\n")
}

/// The two counts of lookups [`LOOKUPS_BOUND`] is measured between.
const LOOKUPS_STEPS: (u64, u64) = (10_000, 40_000);

/// What one lookup of [`LOOKUPS`] costs on the copy-and-patch backend, in
/// instructions. The `.Some` the leaf answers was built in a slot of its own
/// and copied on to the answer where the arms meet: about 905 instructions a
/// lookup. Built where the function answers it, about 767.
const LOOKUPS_BOUND: f64 = 800.0;

/// **A large value an arm makes on its way to where the arms meet is made
/// where the function answers it**, when all the way there does is pass it
/// on.
#[test]
fn a_large_answer_is_built_where_the_function_answers_it() {
    let (fewer, more) = LOOKUPS_STEPS;
    let steps = more - fewer;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("large-answers", LOOKUPS);
        for k in [0, 1, 34, 1050] {
            steps_cost(backend, &binary, (k, k), lookups_answer);
        }
        let n = steps_cost(backend, &binary, LOOKUPS_STEPS, lookups_answer);
        let each = n.map(|n| n as f64 / steps as f64);
        eprintln!("{backend}: {each:?} instructions a lookup");
        if backend == "stencil" && each.is_some_and(|e| e > LOOKUPS_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions a lookup, over {LOOKUPS_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
