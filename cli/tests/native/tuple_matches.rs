//! Matches on a tuple of values read out of other values, natively, on every
//! native backend built in: what each arm reads under the heap check, and
//! what a step of a loop over such matches costs, counted rather than timed.

/// The values both cost programs walk, and a comparison that matches on the
/// pair of its arguments, as an ordering over an enum does. `main` takes a
/// count of steps.
const VALUES: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

enum Val { S(Str), I(Int), P(Str, Str), N(Val) }

fn word<C: Allocator>(ctx: C, n: Int): Str {
  str.fromInt(ctx, n).concat(ctx, "-a-word-long-enough-for-the-heap")
}

fn values<C: Allocator>(ctx: C): [Val] {
  [
    .S(word(ctx, 12)),
    .I(5),
    .N(.S(word(ctx, 345))),
    .I(7),
    .P(word(ctx, 678), word(ctx, 9)),
    .P(word(ctx, 345), word(ctx, 77)),
    .N(.S(word(ctx, 0))),
  ]
}

fn rank(v: Val): Int {
  match (v) { .S(_) => 0, .I(_) => 1, .P(_, _) => 2, .N(_) => 3 }
}

fn order(a: Val, b: Val): Int {
  match ((a, b)) {
    (.S(x), .S(y)) => x.length() - y.length(),
    (.I(x), .I(y)) => x - y,
    (.P(x, u), .P(y, v)) => if (x.length() == y.length()) { u.length() - v.length() } else { x.length() - y.length() },
    (.N(x), .N(y)) => order(x, y),
    _ => rank(a) - rank(b),
  }
}
"#;

/// `walk` compares two of the values a step, each read on its own.
const COMPARE_SOURCE: &str = r#"
fn walk(xs: [Val], i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc } else {
    let got = match (xs[i % 7]) {
      .Some(a) => match (xs[(i * 3) % 7]) {
        .Some(b) => order(a, b),
        .None => 100,
      },
      .None => 100,
    };
    walk(xs, i + 1, n, acc + got)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let n = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  io.println(ctx, "${walk(values(ctx), 0, n, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// `walk` reads two of the values a step, in one match on both.
const PAIRS_SOURCE: &str = r#"
fn walk(xs: [Val], i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc } else {
    let got = match ((xs[i % 7], xs[(i * 3) % 7])) {
      (.Some(a), .Some(b)) => rank(a) * 3 + rank(b),
      _ => 100,
    };
    walk(xs, i + 1, n, acc + got)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let n = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  io.println(ctx, "${walk(values(ctx), 0, n, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// [`VALUES`]' values in Rust.
enum Val {
    S(String),
    I(i64),
    P(String, String),
    N(Box<Val>),
}

fn word(n: i64) -> String {
    format!("{n}-a-word-long-enough-for-the-heap")
}

fn values() -> Vec<Val> {
    vec![
        Val::S(word(12)),
        Val::I(5),
        Val::N(Box::new(Val::S(word(345)))),
        Val::I(7),
        Val::P(word(678), word(9)),
        Val::P(word(345), word(77)),
        Val::N(Box::new(Val::S(word(0)))),
    ]
}

fn rank(v: &Val) -> i64 {
    match v {
        Val::S(_) => 0,
        Val::I(_) => 1,
        Val::P(..) => 2,
        Val::N(_) => 3,
    }
}

fn order(a: &Val, b: &Val) -> i64 {
    let len = |s: &String| s.len() as i64;
    match (a, b) {
        (Val::S(x), Val::S(y)) => len(x) - len(y),
        (Val::I(x), Val::I(y)) => x - y,
        (Val::P(x, u), Val::P(y, v)) if len(x) == len(y) => len(u) - len(v),
        (Val::P(x, _), Val::P(y, _)) => len(x) - len(y),
        (Val::N(x), Val::N(y)) => order(x, y),
        _ => rank(a) - rank(b),
    }
}

/// What a program prints after `n` steps that each add `step` of two values.
fn walked(n: u64, step: fn(&Val, &Val) -> i64) -> String {
    let xs = values();
    let i = |k: u64| &xs[(k % 7) as usize];
    let total: i64 = (0..n).map(|k| step(i(k), i(k * 3))).sum();
    format!("{total}\n")
}

/// The two counts of steps the cost is measured between.
const STEPS: (u64, u64) = (1000, 101_000);

/// Measures the instructions a step of `source` costs on every native
/// backend built in, and fails where one is over `bound`'s.
fn check_step_cost(name: &str, source: &str, expected: fn(u64) -> String, bound: fn(&str) -> f64) {
    let (fewer, more) = STEPS;
    let source = format!("{VALUES}{source}");
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build(name, &source);
        let n = crate::collection_costs::steps_cost(backend, &binary, STEPS, expected);
        let each = n.map(|n| n as f64 / (more - fewer) as f64);
        eprintln!("{backend}: {each:?} instructions a step");
        let most = bound(backend);
        if each.is_some_and(|e| e > most) {
            failures.push(format!(
                "{backend}: {each:?} instructions a step, over {most}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// **A comparison that matches on the pair of its arguments takes no count
/// of either.** `order` only reads what it is given, so a caller hands it
/// two values it found in a list without a count on each, and `order`
/// releases none.
///
/// The release backend measured 131.5 and the dev one 212.1 when `order`
/// took a count of each argument, and 65.6 and 135.4 without. Each bound
/// sits about halfway.
#[test]
fn a_comparison_matching_on_its_arguments_takes_no_count_of_them() {
    check_step_cost(
        "tuple-match-compare",
        COMPARE_SOURCE,
        |n| walked(n, order),
        |backend| if backend == "llvm" { 98.0 } else { 173.0 },
    );
}

/// **A match on two reads out of a list takes no count of either.** The
/// arms only read what the two reads found while the list is alive.
///
/// The release backend measured 78.4 and the dev one 197.2 when the match
/// took a count of each read, and 24.1 and 113.3 without. Each bound sits
/// about halfway.
#[test]
fn a_match_on_two_reads_out_of_a_list_takes_no_count_of_them() {
    check_step_cost(
        "tuple-match-pairs",
        PAIRS_SOURCE,
        |n| walked(n, |a, b| rank(a) * 3 + rank(b)),
        |backend| if backend == "llvm" { 51.0 } else { 155.0 },
    );
}

/// Matches on tuples of values read out of a record, a dying local and a
/// list: an arm that answers a part, one that puts a part into an update of
/// the record, one under a guard, and one that steps a loop. Beside them, a
/// match on a tuple of two values made on the spot, one of them a variant
/// holding a boxed tree. `main` takes a
/// number and prints one line per function.
const SHAPES_SOURCE: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

enum Val { S(Str), I(Int) }

struct Pair { left: Val, right: Val, note: Str }

enum Tree { Leaf(Str), Node(Tree) }

fn val<C: Allocator>(ctx: C, k: Int): Val {
  if (k % 2 == 0) { .S(str.fromInt(ctx, k).concat(ctx, "s")) } else { .I(k) }
}

fn pair<C: Allocator>(ctx: C, k: Int): Pair {
  Pair { left: val(ctx, k), right: val(ctx, k + 1), note: str.fromInt(ctx, k * 10) }
}

fn show<C: Allocator>(ctx: C, v: Val): Str {
  match (v) { .S(s) => s, .I(n) => str.fromInt(ctx, n) }
}

fn pick<C: Allocator>(ctx: C, p: Pair): Str {
  match ((p.left, p.right)) {
    (.S(a), .I(n)) => a.concat(ctx, str.fromInt(ctx, n)),
    (.I(n), .S(b)) => b.concat(ctx, str.fromInt(ctx, n)),
    _ => p.note,
  }
}

fn local<C: Allocator>(ctx: C, k: Int): Str {
  let a = val(ctx, k);
  let b = pair(ctx, k + 3);
  match ((a, b.right)) {
    (.S(x), .S(y)) => x.concat(ctx, y),
    (.S(x), _) => x,
    (_, .S(y)) => y,
    _ => b.note,
  }
}

fn renamed(p: Pair): Pair {
  match ((p.left, p.right)) {
    (.S(x), _) => Pair { ..p, note: x },
    _ => p,
  }
}

fn guarded<C: Allocator>(ctx: C, p: Pair): Str {
  match ((p.left, p.right)) {
    (.S(a), _) if a.length() > 2 => a,
    (_, .S(b)) => b.concat(ctx, p.note),
    _ => p.note,
  }
}

fn joined<C: Allocator>(ctx: C, xs: [Val], i: Int, acc: Str): Str {
  match ((xs[i], xs[i + 1])) {
    (.Some(a), .Some(b)) => joined(ctx, xs, i + 1, acc.concat(ctx, show(ctx, a)).concat(ctx, show(ctx, b))),
    (.Some(a), .None) => acc.concat(ctx, show(ctx, a)),
    _ => acc,
  }
}

fn tree<C: Allocator>(ctx: C, k: Int): Tree {
  if (k % 2 == 0) { .Node(.Leaf(str.fromInt(ctx, k))) } else { .Leaf(str.fromInt(ctx, k)) }
}

fn unwrapped<C: Allocator>(ctx: C, k: Int): Str {
  match ((tree(ctx, k), str.fromInt(ctx, k + 1))) {
    (.Node(t), s) => match (t) { .Leaf(x) => x.concat(ctx, s), .Node(_) => s },
    (.Leaf(x), s) => s.concat(ctx, x),
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(a) => a.toInt()).withDefault(0);
  let r = renamed(pair(ctx, k));
  let lines = [
    pick(ctx, pair(ctx, k)),
    local(ctx, k),
    r.note.concat(ctx, "/").concat(ctx, show(ctx, r.left)),
    guarded(ctx, pair(ctx, k)),
    joined(ctx, [val(ctx, k), val(ctx, k + 1), val(ctx, k + 2)], 0, ""),
    unwrapped(ctx, k),
  ];
  io.println(ctx, lines.join(ctx, "\n")).mapErr(fn(_e) => "stdout")
}
"#;

/// What [`SHAPES_SOURCE`] prints for `k`, which is at least 0.
fn shapes_answer(k: i64) -> String {
    let show = |n: i64| {
        if n % 2 == 0 {
            format!("{n}s")
        } else {
            n.to_string()
        }
    };
    let even = k % 2 == 0;
    let pick = if even {
        format!("{k}s{}", k + 1)
    } else {
        format!("{}s{k}", k + 1)
    };
    let local = if even {
        format!("{k}s{}s", k + 4)
    } else {
        ((k + 3) * 10).to_string()
    };
    let renamed = if even {
        format!("{k}s/{k}s")
    } else {
        format!("{}/{k}", k * 10)
    };
    let guarded = match (even, show(k).len() > 2) {
        (true, true) => show(k),
        (true, false) => (k * 10).to_string(),
        (false, _) => format!("{}{}", show(k + 1), k * 10),
    };
    let joined = [0, 1, 1, 2, 2].map(|j| show(k + j)).concat();
    let unwrapped = if even {
        format!("{k}{}", k + 1)
    } else {
        format!("{}{k}", k + 1)
    };
    format!("{pick}\n{local}\n{renamed}\n{guarded}\n{joined}\n{unwrapped}\n")
}

/// **What a match on a tuple of reads binds reads the same in every arm.**
/// Read out of a record a temporary holds, out of a local that dies at the
/// match, kept past it, put into an update of the record, read under a
/// guard, handed on by a loop, and taken out of a tuple of values made on
/// the spot. Under the heap check, on every native backend built in.
#[test]
fn what_a_match_on_a_tuple_of_reads_binds_reads_the_same_in_every_arm() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("tuple-match-shapes", SHAPES_SOURCE);
        for k in [0, 7, 10, 123] {
            let ran = crate::shared::ran_command(crate::shared::heap_checked(
                std::process::Command::new(&binary).arg(k.to_string()),
            ));
            assert_eq!(ran.status, 0, "{backend} {k}: {}", ran.stderr);
            assert_eq!(ran.stdout, shapes_answer(k), "{backend} {k}");
        }
    }
}
