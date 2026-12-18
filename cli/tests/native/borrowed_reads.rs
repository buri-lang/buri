//! A map's value matched on and read, then let go: what the reads answer on
//! every native backend built in, a missing key included, under the heap
//! check, and what a lookup costs, counted rather than timed.

/// A map of 64 records by key, asked for `k % 128` for each `k` below the
/// count `main` takes, so half the lookups find nothing. A found record's
/// number and the lengths of its two strings are added up.
const LOOKUPS_SOURCE: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/map" import * as map;
from "core/map" import { Map };
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Rec { name: Str, note: Str, n: Int }

fn rec<C: Allocator>(ctx: C, i: Int): Rec {
  Rec { name: str.fromInt(ctx, i).concat(ctx, "-name"), note: str.fromInt(ctx, i * 7), n: i }
}

fn sum(m: Map<Int, Rec>, i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc } else {
    let got = match (m.get(i % 128)) {
      .Some(r) => r.n + r.name.length() + r.note.length(),
      .None => 1,
    };
    sum(m, i + 1, n, acc + got)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let n = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let m = map.of(ctx, list.range(ctx, 0, 64).mapCtx(ctx, fn(c, i) => (i, rec(c, i))));
  io.println(ctx, "${sum(m, 0, n, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`LOOKUPS_SOURCE`] prints for a count of `n`.
fn answer(n: u64) -> String {
    let got = |k: u64| {
        if k < 64 {
            k + format!("{k}-name").len() as u64 + (k * 7).to_string().len() as u64
        } else {
            1
        }
    };
    format!("{}\n", (0..n).map(|i| got(i % 128)).sum::<u64>())
}

/// The two counts of lookups each cost is measured between.
const LOOKUPS: (u64, u64) = (1000, 101_000);

/// Per backend, the instructions a lookup costs at most. The release
/// backend measured 74.0 and the dev one 333.3 when the found record took a
/// count and gave it back, and 71.1 and 326.7 without.
fn bound(backend: &str) -> f64 {
    if backend == "llvm" {
        72.5
    } else {
        330.0
    }
}

/// **A value only read where it was found takes no count.** The record a
/// lookup finds is matched on and its fields read, and nothing keeps it, so
/// the read borrows it from the map: no retain when it is found and no
/// release when the arm is done with it.
#[test]
fn a_value_only_read_where_it_was_found_takes_no_count() {
    let (fewer, more) = LOOKUPS;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("borrowed-reads", LOOKUPS_SOURCE);
        let n = crate::collection_costs::steps_cost(backend, &binary, LOOKUPS, answer);
        let each = n.map(|n| n as f64 / (more - fewer) as f64);
        eprintln!("{backend}: {each:?} instructions a lookup");
        let most = bound(backend);
        if each.is_some_and(|e| e > most) {
            failures.push(format!(
                "{backend}: {each:?} instructions a lookup, over {most}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
