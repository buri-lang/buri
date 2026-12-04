//! A `Str` or a list a runtime function answers, natively, on every native
//! backend built in: what the program prints, and what a step costs, counted
//! rather than timed.

use crate::collection_costs::steps_cost;

/// `k` steps, each asking a runtime function for a `Str` and one for a list,
/// both answered through the caller's slot. `main` takes `k` and prints the
/// sum of the lengths.
const ANSWERS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn rounds<C: Allocator>(ctx: C, i: Int, n: Int, acc: Int): Int {
  if (i >= n) {
    acc
  } else {
    let text = str.fromInt(ctx, i % 10);
    let none = list.range(ctx, i, i);
    rounds(ctx, i + 1, n, acc + text.length() + none.length())
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  io.println(ctx, "${rounds(ctx, 0, k, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// The two counts of steps [`ANSWERS_BOUND`] is measured between, wide
/// enough that the difference runs to billions of instructions.
const ANSWERS_STEPS: (u64, u64) = (1_000_000, 11_000_000);

/// What one step of [`ANSWERS`] costs on the copy-and-patch backend, in
/// instructions. It measured 198.1 when each answer's slot was zeroed before
/// the call, three words for the `Str` and two for the list, and 193.1
/// without. The bound sits halfway, so the old code fails it by 25 million
/// instructions, many times the counter's noise between two runs.
const ANSWERS_BOUND: f64 = 195.6;

/// **A runtime function's `Str` or list answer goes straight into its slot.**
/// The function writes every word of it, so zeroing the slot before the call
/// is waste.
#[test]
fn a_text_or_list_answer_is_written_without_clearing_its_slot() {
    let (fewer, more) = ANSWERS_STEPS;
    let steps = more - fewer;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("answer-slots", ANSWERS);
        let n = steps_cost(backend, &binary, ANSWERS_STEPS, |k| format!("{k}\n"));
        let each = n.map(|n| n as f64 / steps as f64);
        eprintln!("{backend}: {each:?} instructions a step");
        if backend == "stencil" && each.is_some_and(|e| e > ANSWERS_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions a step, over {ANSWERS_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// **A runtime function's answer built into a record reads right**: a list of
/// records each holding a number's text, a loop record whose new text is
/// answered while its old text moves to another field, and upper-cased
/// non-ASCII text swapped between two fields.
#[test]
fn a_runtime_answer_built_into_a_record_reads_right() {
    let test = r#"
from "core/list" import * as list;
from "core/str" import * as str;
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };

struct P { x: Int, name: Str }

struct St { n: Int, text: Str, old: Str }

fn walk<C: Allocator>(ctx: C, s: St, i: Int, n: Int): St {
    if (i >= n) {
        s
    } else {
        walk(ctx, St { n: s.n + i, text: str.fromInt(ctx, i), old: s.text }, i + 1, n)
    }
}

fn upper<C: Allocator>(ctx: C, s: St, i: Int, n: Int): St {
    if (i >= n) {
        s
    } else {
        let old = s.text;
        upper(ctx, St { old: old, text: s.old.toUpper(ctx), n: s.n + 1 }, i + 1, n)
    }
}

test "answers in records" {
    let ctx = context { Allocator: alloc() };
    let ps = list.range(ctx, 0, 300).mapCtx(ctx, fn(c, i) => P { x: i * 2, name: str.fromInt(c, i * 7 - 50) });
    assert.equal(ps.length(), 300);
    assert.equal(ps.get(0).map(fn(p) => p.name).withDefault(""), "-50");
    assert.equal(ps.get(299).map(fn(p) => p.name).withDefault(""), "2043");
    assert.equal(ps.get(299).map(fn(p) => p.x).withDefault(0), 598);
    assert.equal(ps.fold(fn(a, p) => a + p.name.length(), 0), TOTAL);
    let w = walk(ctx, St { n: 0, text: "a", old: "b" }, 0, 100);
    assert.equal(w.text, "99");
    assert.equal(w.old, "98");
    assert.equal(w.n, 4950);
    let u = upper(ctx, St { n: 0, text: "é", old: "ñä" }, 0, 3);
    assert.equal(u.text, "ÑÄ");
    assert.equal(u.old, "É");
    assert.equal(u.n, 3);
    let v = upper(ctx, St { n: 0, text: "é", old: "ñä" }, 0, 4);
    assert.equal(v.text, "É");
    assert.equal(v.old, "ÑÄ");
}
"#;
    let total: usize = (0..300).map(|i| (i * 7 - 50).to_string().len()).sum();
    let test = test.replace("TOTAL", &total.to_string());
    crate::odd_sizes::passes("answer-in-record", &test, 1);
}

/// `main` takes a count `n` and maps a range of 1,000 numbers to records
/// holding each one's double and text `n / 1000` times, then prints the
/// count and the last text's length, added up over the rounds.
const MAP_STEPS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct P { x: Int, name: Str }

fn rounds<C: Allocator>(ctx: C, xs: [Int], k: Int, acc: Int): Int {
  if (k == 0) {
    acc
  } else {
    let ps = xs.mapCtx(ctx, fn(c, i) => P { x: i * 2, name: str.fromInt(c, i) });
    rounds(ctx, xs, k - 1, acc + ps.length() + ps.last().map(fn(p) => p.name.length()).withDefault(0))
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let n = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let xs = list.range(ctx, 0, 1000);
  io.println(ctx, "${rounds(ctx, xs, n / 1000, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// The two counts of steps [`MAP_BOUND`] is measured between.
const MAP_STEPS_COUNTS: (u64, u64) = (1_000_000, 4_000_000);

/// What [`MAP_STEPS`] prints after `n` steps: 1,000 records a round, the last
/// text `999`.
fn map_steps_answer(n: u64) -> String {
    format!("{}\n", n / 1000 * (1000 + 3))
}

/// **A runtime function's answer goes straight into the record built from
/// it.** The copy-and-patch backend had `str.fromInt` write its answer into
/// a slot of its own and then copied the three words into the record. Now it
/// writes them into the record's field. In instructions a step on
/// copy-and-patch: 64.3 on macOS, now 58.3. The bound sits halfway, many
/// times the noise of a difference of 3 million steps.
#[test]
fn a_runtime_answer_is_written_into_the_record_built_from_it() {
    let (fewer, more) = MAP_STEPS_COUNTS;
    let steps = more - fewer;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("answer-into-record", MAP_STEPS);
        let n = steps_cost(backend, &binary, MAP_STEPS_COUNTS, map_steps_answer);
        let each = n.map(|n| n as f64 / steps as f64);
        eprintln!("{backend}: {each:?} instructions a step");
        if backend == "stencil" && each.is_some_and(|e| e > MAP_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions a step, over {MAP_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// See [`a_runtime_answer_is_written_into_the_record_built_from_it`].
const MAP_BOUND: f64 = 61.3;
