//! `replaceAt`, `insertAt` and `removeAt` on a list nothing else holds, and a
//! map's `insert` over a key it has, natively, on every native backend built
//! in: that each answers what the same splice of a held list answers, and what
//! one costs, counted rather than timed.

use crate::collection_costs::steps_cost;

/// `main` takes a count `k` and a sharing, and splices one list of 16
/// elements `k` times, as `MODE` says, each step's answer feeding the next.
/// `held` reads each list after its splice, so every splice copies; `alone`
/// reads nothing, so every splice may write in place. It prints the last
/// list, or the map's values at the 16 keys `ints` holds, and the lengths
/// `held` read.
const SPLICED: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/map" import * as map;
from "core/map" import { Map };
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn ints<C: Allocator>(ctx: C, i: Int, acc: [Int]): [Int] {
  if (i == 16) { acc } else { ints(ctx, i + 1, acc.push(ctx, i * 3)) }
}

fn texts<C: Allocator>(ctx: C, i: Int, acc: [Str]): [Str] {
  if (i == 16) { acc } else { texts(ctx, i + 1, acc.push(ctx, str.format(ctx, "w${i}"))) }
}

fn keyed<C: Allocator>(ctx: C, i: Int, acc: Map<Int, Int>): Map<Int, Int> {
  if (i == 64) { acc } else { keyed(ctx, i + 1, acc.insert(ctx, i, 0)) }
}

fn stepInts<C: Allocator>(ctx: C, xs: [Int], k: Int): [Int] {
  match ("MODE") {
    "replace" => xs.replaceAt(ctx, k % 18, k),
    "insert" => xs.insertAt(ctx, k % 19 - 1, k).removeAt(ctx, 16),
    _ => xs.removeAt(ctx, k % 16).push(ctx, k),
  }
}

fn stepTexts<C: Allocator>(ctx: C, xs: [Str], k: Int): [Str] {
  let t = str.format(ctx, "t${k}");
  match ("MODE") {
    "replace" => xs.replaceAt(ctx, k % 18, t),
    "insert" => xs.insertAt(ctx, k % 19 - 1, t).removeAt(ctx, 16),
    _ => xs.removeAt(ctx, k % 16).push(ctx, t),
  }
}

fn aloneInts<C: Allocator>(ctx: C, xs: [Int], k: Int): [Int] {
  if (k == 0) { xs } else { aloneInts(ctx, stepInts(ctx, xs, k), k - 1) }
}

fn heldInts<C: Allocator>(ctx: C, xs: [Int], k: Int, read: Int): ([Int], Int) {
  if (k == 0) { (xs, read) } else {
    let ys = stepInts(ctx, xs, k);
    heldInts(ctx, ys, k - 1, read + xs.length())
  }
}

fn aloneTexts<C: Allocator>(ctx: C, xs: [Str], k: Int): [Str] {
  if (k == 0) { xs } else { aloneTexts(ctx, stepTexts(ctx, xs, k), k - 1) }
}

fn heldTexts<C: Allocator>(ctx: C, xs: [Str], k: Int, read: Int): ([Str], Int) {
  if (k == 0) { (xs, read) } else {
    let ys = stepTexts(ctx, xs, k);
    heldTexts(ctx, ys, k - 1, read + xs.length())
  }
}

fn aloneMap<C: Allocator>(ctx: C, m: Map<Int, Int>, k: Int): Map<Int, Int> {
  if (k == 0) { m } else { aloneMap(ctx, m.insert(ctx, k % 64, k), k - 1) }
}

fn heldMap<C: Allocator>(ctx: C, m: Map<Int, Int>, k: Int, read: Int): (Map<Int, Int>, Int) {
  if (k == 0) { (m, read) } else {
    let n = m.insert(ctx, k % 64, k);
    heldMap(ctx, n, k - 1, read + m.size)
  }
}

fn shownInts<C: Allocator>(ctx: C, xs: [Int]): Str {
  xs.mapCtx(ctx, fn(c, i) => str.format(c, "${i}")).join(ctx, ",")
}

fn shownMap<C: Allocator>(ctx: C, m: Map<Int, Int>): Str {
  shownInts(ctx, ints(ctx, 0, []).mapCtx(ctx, fn(c, i) => m.get(i).withDefault(0 - 1)))
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let k = args.first().andThen(fn(s) => s.toInt()).withDefault(0);
  let held = args.get(1).withDefault("") == "held";
  let line = match ("KIND") {
    "ints" => if (held) {
      let (xs, read) = heldInts(ctx, ints(ctx, 0, []), k, 0);
      str.format(ctx, "${shownInts(ctx, xs)} ${read}")
    } else {
      shownInts(ctx, aloneInts(ctx, ints(ctx, 0, []), k))
    },
    "texts" => if (held) {
      let (xs, read) = heldTexts(ctx, texts(ctx, 0, []), k, 0);
      str.format(ctx, "${xs.join(ctx, ",")} ${read}")
    } else {
      aloneTexts(ctx, texts(ctx, 0, []), k).join(ctx, ",")
    },
    _ => if (held) {
      let (m, read) = heldMap(ctx, keyed(ctx, 0, map.empty()), k, 0);
      str.format(ctx, "${shownMap(ctx, m)} ${read}")
    } else {
      shownMap(ctx, aloneMap(ctx, keyed(ctx, 0, map.empty()), k))
    },
  };
  io.println(ctx, line).mapErr(fn(_e) => "stdout")
}
"#;

/// The kinds and modes [`SPLICED`] runs in. A map has one mode.
const CASES: [(&str, &str); 7] = [
    ("ints", "replace"),
    ("ints", "insert"),
    ("ints", "remove"),
    ("texts", "replace"),
    ("texts", "insert"),
    ("texts", "remove"),
    ("map", "insert"),
];

/// [`SPLICED`] for one case.
fn source(kind: &str, mode: &str) -> String {
    SPLICED.replace("KIND", kind).replace("MODE", mode)
}

/// What [`SPLICED`] prints for `k` steps of `kind` and `mode`, worked out
/// with a `Vec`.
fn spliced(kind: &str, mode: &str, k: u64, held: bool) -> String {
    let shown = |v: &[i64]| v.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
    let (body, size) = if kind == "map" {
        let mut values = vec![0i64; 64];
        for s in (1..=k).rev() {
            values[(s % 64) as usize] = s as i64;
        }
        let read: Vec<i64> = (0..16).map(|i| values[i * 3]).collect();
        (shown(&read), 64)
    } else {
        let mut v: Vec<String> = (0..16)
            .map(|i| match kind {
                "ints" => (i * 3).to_string(),
                _ => format!("w{i}"),
            })
            .collect();
        for s in (1..=k).rev() {
            let item = match kind {
                "ints" => s.to_string(),
                _ => format!("t{s}"),
            };
            match mode {
                "replace" => {
                    if let Some(slot) = v.get_mut((s % 18) as usize) {
                        *slot = item;
                    }
                }
                "insert" => {
                    let at = (s % 19).saturating_sub(1).min(16) as usize;
                    v.insert(at, item);
                    v.remove(16);
                }
                _ => {
                    v.remove((s % 16) as usize);
                    v.push(item);
                }
            }
        }
        (v.join(","), 16)
    };
    if held {
        format!("{body} {}\n", k * size)
    } else {
        format!("{body}\n")
    }
}

/// **A splice of a list nothing else holds answers what the same splice of a
/// held list answers.** Every case, over a count that reaches each index, the
/// indexes past either end and the places an insert clamps to, under the heap
/// check, so a text retained or released once too often fails.
#[test]
fn a_splice_answers_the_same_whether_or_not_the_list_is_held() {
    for (backend, build) in crate::e2e::probed_backends() {
        for (kind, mode) in CASES {
            let binary = build(
                &format!("unique-splices-{kind}-{mode}"),
                &source(kind, mode),
            );
            for (sharing, held) in [("alone", false), ("held", true)] {
                let ran = crate::shared::ran_command(crate::shared::heap_checked(
                    std::process::Command::new(&binary).args(["400", sharing]),
                ));
                assert_eq!(
                    ran.status, 0,
                    "{backend} {kind} {mode} {sharing}: {}",
                    ran.stderr
                );
                assert_eq!(
                    ran.stdout,
                    spliced(kind, mode, 400, held),
                    "{backend} {kind} {mode} {sharing}"
                );
            }
        }
    }
}

/// `main` hands one list of 16 `Int`s to 8 tasks at once. Each task splices
/// that list, which every task holds, and a list it made itself, which only
/// it holds, the same way, and prints both. Then `main` prints the list it
/// handed out.
const FANNED: &str = r#"
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "core/tasks" import * as tasks;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout, Tasks };

fn ints<C: Allocator>(ctx: C, i: Int, acc: [Int]): [Int] {
  if (i == 16) { acc } else { ints(ctx, i + 1, acc.push(ctx, i * 3)) }
}

fn shownInts<C: Allocator>(ctx: C, xs: [Int]): Str {
  xs.mapCtx(ctx, fn(c, i) => str.format(c, "${i}")).join(ctx, ",")
}

fn step<C: Allocator>(ctx: C, xs: [Int], i: Int): [Int] {
  xs.replaceAt(ctx, i, 100 + i).removeAt(ctx, 15).insertAt(ctx, 0, i)
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout, Tasks: host.tasks };
  let xs = ints(ctx, 0, []);
  let lines = tasks.parallel(ctx, list.range(ctx, 0, 8), fn(c, i, _x) => {
    let theirs = shownInts(c, step(c, xs, i));
    let own = shownInts(c, step(c, ints(c, 0, []), i));
    str.format(c, "${theirs} ${own}")
  });
  io.println(ctx, "${lines.join(ctx, "\n")}\n${shownInts(ctx, xs)}").mapErr(fn(_e) => "stdout")
}
"#;

/// **A list several tasks hold is spliced by each without another seeing the
/// write, and a list a task holds alone is spliced the same.** In a program
/// that fans out, a block's count may be another thread's too, so the test
/// of whether one is held once also reads the mark a fan-out sets.
#[test]
fn a_splice_of_a_list_tasks_share_leaves_it_to_the_others() {
    let shown = |v: &[i64]| v.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
    let first: Vec<i64> = (0..16).map(|i| i * 3).collect();
    let mut expected = String::new();
    for i in 0..8 {
        let mut v = first.clone();
        v[i] = 100 + i as i64;
        v.remove(15);
        v.insert(0, i as i64);
        expected.push_str(&format!("{} {}\n", shown(&v), shown(&v)));
    }
    expected.push_str(&format!("{}\n", shown(&first)));
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("unique-splices-fanned", FANNED);
        let ran = crate::shared::ran_command(crate::shared::heap_checked(
            &mut std::process::Command::new(&binary),
        ));
        assert_eq!(ran.status, 0, "{backend}: {}", ran.stderr);
        assert_eq!(ran.stdout, expected, "{backend}");
    }
}

/// `main` splices a list of 6 records of a text and four `Int`s, wider than
/// four words, 40 times, each step's answer feeding the next: once with the
/// list read after each step, so every splice copies, and once alone. It
/// prints both lists and the lengths it read.
const RECORDS: &str = r#"
from "core/io" import * as io;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout };

struct Rec { name: Str, a: Int, b: Int, c: Int, d: Int }

fn recs<C: Allocator>(ctx: C, i: Int, acc: [Rec]): [Rec] {
  if (i == 6) { acc } else {
    recs(ctx, i + 1, acc.push(ctx, Rec { name: str.format(ctx, "r${i}"), a: i, b: 1, c: 2, d: 3 }))
  }
}

fn step<C: Allocator>(ctx: C, xs: [Rec], k: Int): [Rec] {
  let put = Rec { name: str.format(ctx, "n${k}"), a: k, b: 0, c: 0, d: 0 };
  let pushed = Rec { name: str.format(ctx, "p${k}"), a: k, b: 1, c: 1, d: 1 };
  xs.replaceAt(ctx, k % 6, put).removeAt(ctx, k % 5).push(ctx, pushed)
}

fn alone<C: Allocator>(ctx: C, xs: [Rec], k: Int): [Rec] {
  if (k == 0) { xs } else { alone(ctx, step(ctx, xs, k), k - 1) }
}

fn held<C: Allocator>(ctx: C, xs: [Rec], k: Int, read: Int): ([Rec], Int) {
  if (k == 0) { (xs, read) } else {
    let ys = step(ctx, xs, k);
    held(ctx, ys, k - 1, read + xs.length())
  }
}

fn shown<C: Allocator>(ctx: C, xs: [Rec]): Str {
  xs.mapCtx(ctx, fn(c, r) => str.format(c, "${r.name}:${r.a + r.b + r.c + r.d}")).join(ctx, ",")
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let (kept, read) = held(ctx, recs(ctx, 0, []), 40, 0);
  let line = str.format(ctx, "${shown(ctx, alone(ctx, recs(ctx, 0, []), 40))} ${shown(ctx, kept)} ${read}");
  io.println(ctx, line).mapErr(fn(_e) => "stdout")
}
"#;

/// **A splice of a list of records wider than four words answers the same
/// whether or not the list is held.** Each replace and remove releases the
/// text in the record it drops, so the heap is checked too.
#[test]
fn a_splice_of_wide_records_answers_the_same_whether_or_not_the_list_is_held() {
    let mut v: Vec<(String, i64)> = (0..6).map(|i| (format!("r{i}"), i + 6)).collect();
    for k in (1..=40i64).rev() {
        v[(k % 6) as usize] = (format!("n{k}"), k);
        v.remove((k % 5) as usize);
        v.push((format!("p{k}"), k + 3));
    }
    let shown = v
        .iter()
        .map(|(name, sum)| format!("{name}:{sum}"))
        .collect::<Vec<_>>()
        .join(",");
    let expected = format!("{shown} {shown} {}\n", 6 * 40);
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("unique-splices-records", RECORDS);
        let ran = crate::shared::ran_command(crate::shared::heap_checked(
            &mut std::process::Command::new(&binary),
        ));
        assert_eq!(ran.status, 0, "{backend}: {}", ran.stderr);
        assert_eq!(ran.stdout, expected, "{backend}");
    }
}

/// The two step counts [`SPLICED`] runs at, alone.
const SPLICE_COUNTS: (u64, u64) = (100_000, 900_000);

/// **A splice of a list nothing else holds is a write in place, with no call
/// around it.**
///
/// Each splice called the runtime, which did the same write after the call,
/// the argument shuffling and a second test of the block. Now LLVM writes in
/// place itself, after one test of the block's count and marks, for every
/// element type an insert need not ask about. Copy-and-patch does the same
/// for a list of whole-word elements that hold no counts, shifting at most 16
/// words with a loop; a longer shift is cheaper as the runtime's `memmove`.
/// Everything else is still the runtime's.
///
/// The bounds are on the instructions one step costs, the loop's step and
/// the reading of the item included. On macOS, before and after:
///
/// | backend, case | before | after | bound |
/// | --- | --- | --- | --- |
/// | stencil, replace `Int`s | 138 | 118 | 128 |
/// | stencil, insert `Int`s | 297 | 251 | 274 |
/// | stencil, remove `Int`s | 287 | 250 | 268 |
/// | stencil, replace texts | 451 | 451 | 473 |
/// | stencil, insert texts | 662 | 662 | 695 |
/// | stencil, remove texts | 633 | 633 | 664 |
/// | stencil, map insert | 739 | 739 | 776 |
/// | LLVM, replace `Int`s | 100 | 70 | 85 |
/// | LLVM, insert `Int`s | 251 | 172 | 211 |
/// | LLVM, remove `Int`s | 266 | 217 | 199 |
/// | LLVM, replace texts | 346 | 299 | 322 |
/// | LLVM, insert texts | 547 | 487 | 516 |
/// | LLVM, remove texts | 542 | 487 | 513 |
/// | LLVM, map insert | 525 | 375 | 450 |
///
/// Each bound that moved sits halfway between the two, so the old code fails
/// it by 4% or more. A remove step pushes too, and LLVM's push then wrote in
/// place itself as well, from 217 to 182, so its bound sits halfway there. The rows copy-and-patch leaves to the runtime sit 5%
/// above what they cost, so they cannot grow either.
///
/// The flat map's insert is one `putAt`, written in place by both backends:
/// 447 on copy-and-patch and 122 on LLVM. Their bounds sit about 5% above that.
#[test]
fn a_splice_of_a_list_held_once_costs_a_write() {
    let (fewer, more) = SPLICE_COUNTS;
    let steps = more - fewer;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let llvm = backend == "llvm";
        for ((kind, mode), (on_llvm, on_stencil)) in CASES.into_iter().zip(BOUNDS) {
            let bound = if llvm { on_llvm } else { on_stencil };
            let binary = build(
                &format!("unique-splices-cost-{kind}-{mode}"),
                &source(kind, mode),
            );
            let n = steps_cost(backend, &binary, SPLICE_COUNTS, |k| {
                spliced(kind, mode, k, false)
            });
            let per = n.map(|n| n as f64 / steps as f64);
            eprintln!("{backend}, {kind} {mode}: {per:?} instructions a step");
            if per.is_some_and(|per| per > bound) {
                failures.push(format!(
                    "{backend} {kind} {mode}: {per:?} instructions a step, over {bound}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Each case's bound on one step, on LLVM and on copy-and-patch.
const BOUNDS: [(f64, f64); 7] = [
    (85.0, 128.0),
    (211.0, 274.0),
    (199.0, 268.0),
    (322.0, 473.0),
    (516.0, 695.0),
    (513.0, 664.0),
    (128.0, 470.0),
];

/// The record swaps of `collection_costs`' `RECORD_SWAPS`, as a test: a
/// generic `swap` with two callers, over a list read after each swap, and
/// pairs of `replaceAt`s either of which may be past the end. `HELD` and
/// `EDGE` are what each answers.
const RECORD_SWAP_TEST: &str = r#"
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };

struct Pair {
    cost: Float,
    at: Int,
}

fn filled<C: Allocator>(ctx: C, n: Int, acc: [Pair]): [Pair] {
    if (n == 0) { acc } else { filled(ctx, n - 1, acc.push(ctx, Pair { cost: 1.0, at: n })) }
}

fn swap<T, C: Allocator>(ctx: C, xs: [T], i: Int, j: Int): [T] {
    match ((xs.get(i), xs.get(j))) {
        (.Some(a), .Some(b)) => xs.replaceAt(ctx, i, b).replaceAt(ctx, j, a),
        _ => xs,
    }
}

fn held<C: Allocator>(ctx: C, xs: [Pair], k: Int, read: Int): ([Pair], Int) {
    if (k == 0) { (xs, read) } else {
        let ys = swap(ctx, xs, k % 64, k * 7 % 64);
        held(ctx, ys, k - 1, read + xs.length())
    }
}

fn edges<C: Allocator>(ctx: C, xs: [Pair], k: Int): [Pair] {
    if (k == 0) { xs } else {
        let a = Pair { cost: 2.0, at: k };
        let b = Pair { cost: 3.0, at: 0 - k };
        edges(ctx, swap(ctx, xs.replaceAt(ctx, k % 70, a).replaceAt(ctx, k * 3 % 67, b), 0, 0), k - 1)
    }
}

fn sum(xs: [Pair], i: Int, acc: Int): Int {
    match (xs.get(i)) {
        .Some(p) => sum(xs, i + 1, acc + (i + 1) * p.at),
        .None => acc,
    }
}

test "record swaps" {
    let ctx = context { Allocator: alloc() };
    let (ys, read) = held(ctx, filled(ctx, 64, []), 500, 0);
    assert.equal(sum(ys, 0, read), HELD);
    assert.equal(sum(edges(ctx, filled(ctx, 64, []), 500), 0, 0), EDGE);
}
"#;

/// **A swap of records answers the same through `buri test` on every
/// backend**, whether the list is read after each swap, so every write
/// copies, or either write of a pair is past the end.
#[test]
fn a_record_swap_answers_the_same_under_buri_test() {
    let answer = |mode| {
        crate::collection_costs::record_swapped(mode, 500)
            .trim()
            .to_string()
    };
    let test = RECORD_SWAP_TEST
        .replace("HELD", &answer("held"))
        .replace("EDGE", &answer("edge"));
    crate::odd_sizes::passes("unique-splices-record-swaps", &test, 1);
}
