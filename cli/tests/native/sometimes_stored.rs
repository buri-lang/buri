//! Parameters a function stores on some paths and drops on the others,
//! natively, on every native backend built in: what their callers read under
//! the heap check, and what a fold that hands such a function a piece of
//! each element costs, counted rather than timed.

/// A fold that collects the distinct variables a list of patterns names, as
/// a query planner does: `appendUnique` pushes a name only when it isn't
/// there yet. `main` takes a count of rounds.
const COLLECT_SOURCE: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

enum Term { Var(Str), Lit(Int) }

struct Pattern { entity: Term, value: Term, note: Str }

fn appendUnique<T: Equal, C: Allocator>(ctx: C, values: [T], value: T): [T] {
  if (values.contains(value)) { values } else { values.push(ctx, value) }
}

fn appendTerm<C: Allocator>(ctx: C, values: [Str], term: Term): [Str] {
  match (term) {
    .Var(v) => appendUnique(ctx, values, v),
    .Lit(_) => values,
  }
}

fn bound<C: Allocator>(ctx: C, ps: [Pattern]): [Str] {
  ps.foldCtx(ctx, fn(c, vars, p) => appendTerm(c, appendTerm(c, vars, p.entity), p.value), [])
}

fn word<C: Allocator>(ctx: C, n: Int): Str {
  str.fromInt(ctx, n).concat(ctx, "-a-variable-name-long-enough-for-the-heap")
}

fn pattern<C: Allocator>(ctx: C, i: Int): Pattern {
  Pattern {
    entity: .Var(word(ctx, i % 2)),
    value: if (i % 3 == 0) { .Var(word(ctx, 7)) } else { .Lit(i) },
    note: word(ctx, i + 100),
  }
}

fn rounds<C: Allocator>(ctx: C, ps: [Pattern], n: Int, acc: Int): Int {
  if (n == 0) { acc } else { rounds(ctx, ps, n - 1, acc + bound(ctx, ps).length()) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let n = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let ps = list.range(ctx, 0, 6).mapCtx(ctx, fn(c, i) => pattern(c, i));
  io.println(ctx, "${rounds(ctx, ps, n, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// The two counts of rounds the cost is measured between.
const ROUNDS: (u64, u64) = (100, 10_100);

/// **A fold that hands on a piece of each element to a function that stores
/// it only sometimes takes no count of the elements.** `appendUnique` keeps
/// `value` borrowed and retains it only to push it, so `appendTerm` and the
/// fold's step only read what they are given.
///
/// The release backend measured 1898.1 and the dev one 2446.1 per round
/// when `appendUnique` owned `value`, and 1656.2 and 2178.2 when it borrows
/// it. Each bound sits about halfway.
#[test]
fn a_fold_handing_on_a_piece_stored_only_sometimes_takes_no_count_of_it() {
    let (fewer, more) = ROUNDS;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("sometimes-stored-collect", COLLECT_SOURCE);
        let n = crate::collection_costs::steps_cost(backend, &binary, ROUNDS, |n| {
            format!("{}\n", n * 3)
        });
        let each = n.map(|n| n as f64 / (more - fewer) as f64);
        eprintln!("{backend}: {each:?} instructions a round");
        let most = if backend == "llvm" { 1777.0 } else { 2312.0 };
        if each.is_some_and(|e| e > most) {
            failures.push(format!(
                "{backend}: {each:?} instructions a round, over {most}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Lines kept only when they are long, each handed over by a caller that
/// made it for the call: `keepLong` stores `line` on one path. `main` takes
/// a count of rounds.
const FRESH_SOURCE: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn keepLong<C: Allocator>(ctx: C, kept: [Str], line: Str): [Str] {
  if (line.length() > 44) { kept.push(ctx, line) } else { kept }
}

fn word<C: Allocator>(ctx: C, n: Int): Str {
  str.fromInt(ctx, n).concat(ctx, "-a-line-long-enough-for-the-heap-to-hold-it")
}

fn round<C: Allocator>(ctx: C, i: Int): Int {
  let a = keepLong(ctx, [], word(ctx, i));
  let b = keepLong(ctx, a, word(ctx, i + 7));
  let c = keepLong(ctx, b, word(ctx, i * 3));
  keepLong(ctx, c, word(ctx, 1)).length()
}

fn rounds<C: Allocator>(ctx: C, n: Int, acc: Int): Int {
  if (n == 0) { acc } else { rounds(ctx, n - 1, acc + round(ctx, n)) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let n = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  io.println(ctx, "${rounds(ctx, n, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// **A value made for a call to a function that stores it only sometimes
/// is handed over, not lent.** Every call to `keepLong` hands it a line
/// nothing else holds, so `keepLong` owns `line`: lent, each caller
/// released its line after the call and the push retained it.
///
/// The release backend measured 1568.6 and the dev one 2020.7 per round
/// with `line` lent, and 1514.5 and 1961.3 with it handed over. Each bound
/// sits about halfway.
#[test]
fn a_value_made_for_a_call_that_stores_it_sometimes_is_handed_over() {
    let (fewer, more) = ROUNDS;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("sometimes-stored-fresh", FRESH_SOURCE);
        let n = crate::collection_costs::steps_cost(backend, &binary, ROUNDS, |n| {
            format!("{}\n", 3 * n - 14)
        });
        let each = n.map(|n| n as f64 / (more - fewer) as f64);
        eprintln!("{backend}: {each:?} instructions a round");
        let most = if backend == "llvm" { 1541.0 } else { 1991.0 };
        if each.is_some_and(|e| e > most) {
            failures.push(format!(
                "{backend}: {each:?} instructions a round, over {most}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A step down a tree that rebuilds the node it took apart, and drops it on
/// the way back up from a leaf. `main` takes a count of steps.
const BUMP_SOURCE: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

enum Tree { Leaf, Node(Tree, Int, Int, Tree) }

fn built(lo: Int, hi: Int): Tree {
  if (lo >= hi) { .Leaf } else {
    let mid = (lo + hi) / 2;
    .Node(built(lo, mid), mid, 0, built(mid + 1, hi))
  }
}

fn bump(t: Tree, key: Int): Tree {
  match (t) {
    .Leaf => .Leaf,
    .Node(l, k, v, r) => if (key == k) { .Node(l, k, v + 1, r) } else if (key < k) { .Node(bump(l, key), k, v, r) } else { .Node(l, k, v, bump(r, key)) },
  }
}

fn total(t: Tree): Int {
  match (t) { .Leaf => 0, .Node(l, _, v, r) => total(l) + v + total(r) }
}

fn steps(t: Tree, i: Int, n: Int): Tree {
  if (i >= n) { t } else { steps(bump(t, (i * 7) % 63), i + 1, n) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let n = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  io.println(ctx, "${total(steps(built(0, 63), 0, n))}").mapErr(fn(_e) => "stdout")
}
"#;

/// **A step down a tree that rebuilds what it took apart reuses its
/// blocks.** `bump` stores pieces of its tree on every path but the leaf's,
/// so it would stay borrowed by the rule above; it owns it, because it
/// builds a tree, and a dying node gives the new one its block.
///
/// The release backend measured about 1540 instructions a step and the dev
/// one about 1890 with the tree borrowed, and 273 and 1558 owned. Each bound
/// sits about halfway.
#[test]
fn a_step_down_a_tree_that_rebuilds_what_it_took_apart_reuses_its_blocks() {
    let (fewer, more) = (1000, 101_000);
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("sometimes-stored-bump", BUMP_SOURCE);
        let n = crate::collection_costs::steps_cost(backend, &binary, (fewer, more), |n| {
            format!("{n}\n")
        });
        let each = n.map(|n| n as f64 / (more - fewer) as f64);
        eprintln!("{backend}: {each:?} instructions a step");
        let most = if backend == "llvm" { 910.0 } else { 1725.0 };
        if each.is_some_and(|e| e > most) {
            failures.push(format!(
                "{backend}: {each:?} instructions a step, over {most}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Functions that store a parameter on some paths only, called with values
/// the caller still needs and with values that die at the call: a push, an
/// option, a record field and an update. `main` takes a number and prints one
/// line per function.
const SHAPES_SOURCE: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Holder { name: Str, n: Int }

fn word<C: Allocator>(ctx: C, n: Int): Str {
  str.fromInt(ctx, n).concat(ctx, "-a-word-long-enough-for-the-heap")
}

fn pushed<C: Allocator>(ctx: C, xs: [Str], x: Str, keep: Bool): [Str] {
  if (keep) { xs.push(ctx, x) } else { xs }
}

fn some(x: Str, keep: Bool): Option<Str> {
  if (keep) { .Some(x) } else { .None }
}

fn boxed(x: Str, n: Int): Holder {
  match (n % 3) {
    0 => Holder { name: x, n: n },
    _ => Holder { name: "none", n: n },
  }
}

fn renamed(b: Holder, x: Str): Holder {
  if (b.n % 2 == 0) { Holder { ..b, name: x } } else { b }
}

fn shown(o: Option<Str>): Str {
  match (o) { .Some(s) => s, .None => "-" }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(a) => a.toInt()).withDefault(0);
  let kept = word(ctx, k);
  let xs = pushed(ctx, pushed(ctx, [], kept, k % 2 == 0), word(ctx, k + 1), k % 3 == 0);
  let o = some(word(ctx, k + 2), k % 2 == 1);
  let p = some(kept, k % 3 == 1);
  let b = boxed(word(ctx, k + 3), k);
  let c = boxed(kept, k + 1);
  let r = renamed(boxed(word(ctx, k + 4), k), word(ctx, k + 5));
  let s = renamed(Holder { name: kept, n: k }, kept);
  let lines = [
    xs.join(ctx, ","),
    shown(o),
    shown(p),
    b.name,
    c.name,
    r.name,
    s.name,
    kept,
  ];
  io.println(ctx, lines.join(ctx, "\n")).mapErr(fn(_e) => "stdout")
}
"#;

/// What [`SHAPES_SOURCE`] prints for `k`, which is at least 0.
fn shapes_answer(k: i64) -> String {
    let word = |n: i64| format!("{n}-a-word-long-enough-for-the-heap");
    let mut xs = Vec::new();
    if k % 2 == 0 {
        xs.push(word(k));
    }
    if k % 3 == 0 {
        xs.push(word(k + 1));
    }
    let o = if k % 2 == 1 { word(k + 2) } else { "-".into() };
    let p = if k % 3 == 1 { word(k) } else { "-".into() };
    let boxed = |x: String, n: i64| if n % 3 == 0 { x } else { "none".into() };
    let b = boxed(word(k + 3), k);
    let c = boxed(word(k), k + 1);
    let r = if k % 2 == 0 {
        word(k + 5)
    } else {
        boxed(word(k + 4), k)
    };
    let s = word(k);
    format!(
        "{}\n{o}\n{p}\n{b}\n{c}\n{r}\n{s}\n{}\n",
        xs.join(","),
        word(k)
    )
}

/// **What a function stores on only some of its paths reads the same
/// afterwards**, whether its caller still needed the value or not: pushed,
/// put in an option, in a record field, and in an update. Under the heap
/// check, on every native backend built in.
#[test]
fn what_a_function_stores_on_some_paths_reads_the_same_afterwards() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("sometimes-stored-shapes", SHAPES_SOURCE);
        for k in [0, 1, 2, 3, 4, 5, 6, 11] {
            let ran = crate::shared::ran_command(crate::shared::heap_checked(
                std::process::Command::new(&binary).arg(k.to_string()),
            ));
            assert_eq!(ran.status, 0, "{backend} {k}: {}", ran.stderr);
            assert_eq!(ran.stdout, shapes_answer(k), "{backend} {k}");
        }
    }
}

/// A list of forty numbers, held by a record on every path and read again by
/// its caller. `main` takes a number.
const MANY_SOURCE: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Wrap { xs: [Int], tag: Int }

fn wrapped(xs: [Int], tag: Int): Wrap {
  if (tag > 0) { Wrap { xs: xs, tag: tag } } else { let w = wrapped(xs, tag + 1); Wrap { xs: xs, tag: w.tag } }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let n = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let big = [n + 0, n + 1, n + 2, n + 3, n + 4, n + 5, n + 6, n + 7, n + 8, n + 9, n + 10, n + 11, n + 12, n + 13, n + 14, n + 15, n + 16, n + 17, n + 18, n + 19, n + 20, n + 21, n + 22, n + 23, n + 24, n + 25, n + 26, n + 27, n + 28, n + 29, n + 30, n + 31, n + 32, n + 33, n + 34, n + 35, n + 36, n + 37, n + 38, n + 39];
  let w = wrapped(big, n);
  io.println(ctx, "${big.length() + w.xs.length() + w.tag}").mapErr(fn(_e) => "stdout")
}
"#;

/// **A list too large to follow, stored by a callee and read again by its
/// caller, reads the same afterwards.** Under the heap check, on every native
/// backend built in.
#[test]
fn a_list_of_many_values_stored_and_read_again_reads_the_same() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("sometimes-stored-many", MANY_SOURCE);
        for n in [0i64, 1, 5] {
            let ran = crate::shared::ran_command(crate::shared::heap_checked(
                std::process::Command::new(&binary).arg(n.to_string()),
            ));
            assert_eq!(ran.status, 0, "{backend} {n}: {}", ran.stderr);
            let tag = if n > 0 { n } else { 1 };
            assert_eq!(ran.stdout, format!("{}\n", 80 + tag), "{backend} {n}");
        }
    }
}
