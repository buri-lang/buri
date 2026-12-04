//! A map keyed by text, filled and then looked up, natively, on every native
//! backend built in: what it answers, and what a lookup costs, counted rather
//! than timed.

use crate::collection_costs::steps_cost;

/// `main` takes a count of lookups. It fills a map with the keys `key-0` to
/// `key-999`, each to its own number, and then looks up `key-(i % 1400)` for
/// each `i` below the count, adding what it finds, or one where the key is
/// missing.
const LOOKUPS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/map" import * as map;
from "core/map" import { Map };
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn fill<C: Allocator>(ctx: C, m: Map<Str, Int>, i: Int): Map<Str, Int> {
  if (i == 1000) { m } else { fill(ctx, m.insert(ctx, str.format(ctx, "key-${i}"), i * 3), i + 1) }
}

fn look<C: Allocator>(ctx: C, m: Map<Str, Int>, i: Int, end: Int, acc: Int): Int {
  if (i == end) {
    acc
  } else {
    let v = m.get(str.format(ctx, "key-${i % 1400}")).withDefault(1);
    look(ctx, m, i + 1, end, (acc + v) % 1000000007)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let n = env.arguments(ctx).first().andThen(fn(a) => a.toInt()).withDefault(0);
  let m = fill(ctx, map.empty<Str, Int>(), 0);
  io.print(ctx, str.format(ctx, "${look(ctx, m, 0, n, 0)}\n")).mapErr(fn(_e) => "stdout")
}
"#;

/// What `main` prints for `n` lookups, worked out here.
fn total(n: u64) -> String {
    let sum = (0..n).fold(0u64, |acc, i| {
        let k = i % 1400;
        let v = if k < 1000 { k * 3 } else { 1 };
        (acc + v) % 1_000_000_007
    });
    format!("{sum}\n")
}

/// **A map keyed by text finds what was put in it.** Every count of lookups
/// up to 30, and one past every key and every miss, under the heap check, so
/// every key is released once.
#[test]
fn a_text_keyed_map_finds_what_was_put_in() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("text-keyed-maps-answers", LOOKUPS);
        for n in (0..=30).chain([2_900]) {
            let ran = crate::shared::ran_command(crate::shared::heap_checked(
                std::process::Command::new(&binary).arg(n.to_string()),
            ));
            assert_eq!(ran.status, 0, "{backend} {n}: {}", ran.stderr);
            assert_eq!(ran.stdout, total(n), "{backend} {n}");
        }
    }
}

/// The two counts of lookups [`LOOKUP_BOUND`] is measured between.
const STEPS: (u64, u64) = (1_000, 41_000);

/// What a lookup costs on the copy-and-patch backend, in instructions. It
/// measured 702.1 while a slot sixteen bytes wide fell wherever the slots
/// before it left it, and 696.7 with each such slot at a multiple of sixteen.
/// The bound sits midway, where runs differ by under 0.1.
const LOOKUP_BOUND: f64 = 699.5;

/// **A lookup copies its text with one load and one store.** A frame slot
/// sixteen bytes wide at an offset that is no multiple of sixteen is copied
/// with two more instructions than one at a multiple of it, and slots were
/// laid out in order of definition, so where each one fell was chance.
#[test]
fn a_lookup_copies_text_in_its_folded_form() {
    let (fewer, more) = STEPS;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("text-keyed-maps-steps", LOOKUPS);
        let n = steps_cost(backend, &binary, STEPS, total);
        let each = n.map(|n| n as f64 / (more - fewer) as f64);
        eprintln!("{backend}: {each:?} instructions a lookup");
        if backend == "stencil" && each.is_some_and(|e| e > LOOKUP_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions a lookup, over {LOOKUP_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
