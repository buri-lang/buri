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
/// lookup. Built where the function answers it, about 767. Copied out of the
/// node a wide run at a time, and answered where the caller reads it, about
/// 464.
const LOOKUPS_BOUND: f64 = 520.0;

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

/// [`LOOKUPS`]' map read through a helper that answers what `get` finds, as
/// a program's own `memberOf` does, and the caller matching on that answer
/// in arms of its own. `main` takes `k` and prints the map's length and the
/// sum of two fields of what each lookup finds, or 1.
const MEMBERS: &str = r#"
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

fn memberOf(m: OrderedMap<Int, C>, k: Int): Option<C> {
  m.get(k)
}

fn score(c: C): Int { c.d.e.h + c.a.a.a }

fn sum(m: OrderedMap<Int, C>, i: Int, k: Int, acc: Int): Int {
  if (i >= k) { acc } else {
    let v = match (memberOf(m, (i * 31) % 1050)) { .Some(c) => score(c), .None => 1 };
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

/// What [`MEMBERS`] prints for `k` lookups.
fn members_answer(k: u64) -> String {
    let sum = (0..k)
        .map(|t| (t * 31) % 1050)
        .map(|j| if j < 1000 { 5 * j + 11 } else { 1 })
        .fold(0, |acc, v| (acc + v) % 1_000_000_007);
    format!("1000 {sum}\n")
}

/// What one lookup of [`MEMBERS`] costs in a dev build, in instructions.
/// The 1,280-byte record was copied out of the node 32 bytes a turn, and the
/// answer copied again out of the callee's frame into a slot of the
/// caller's: about 747 instructions a lookup. Copied 128 bytes a turn, 615.
/// Answered where the callee's frame starts, so the callee writes it in the
/// caller's slot, 467.
const MEMBERS_BOUND: f64 = 520.0;

/// **A large value a lookup finds is copied once on its way to the code
/// that reads it**: out of the node, a wide run at a time, and read where
/// the call left it.
#[test]
fn a_large_value_a_lookup_answers_is_copied_once() {
    if !crate::stencil::supported() {
        return;
    }
    let (_dir, binary) = crate::dev_steps::dev_built("large-members", MEMBERS);
    let each = crate::dev_steps::dev_step_cost(&binary, LOOKUPS_STEPS, members_answer);
    eprintln!("dev: {each:?} instructions a lookup");
    assert!(
        each.is_none_or(|e| e <= MEMBERS_BOUND),
        "{each:?} instructions a lookup, over {MEMBERS_BOUND}"
    );
}

/// The widths [`shapes`] holds values of, in bytes: each one byte-aligned,
/// so none is padded to a word, from under a word to past a kilobyte.
const WIDTHS: [usize; 14] = [1, 3, 8, 13, 24, 40, 64, 72, 127, 128, 136, 200, 257, 1288];

/// A program holding values of each of [`WIDTHS`] in a list and an ordered
/// map. For `k` steps it reads one of each out of the list and hands it
/// through a function that answers it or a new one, and looks one up through
/// a helper that answers what `get` finds. `main` takes `k` and prints one sum
/// per width of the first and last byte of each value read, or 1 and 2 for a
/// miss.
fn shapes() -> String {
    let mut out = String::from(
        r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/orderedmap" import * as ordmap;
from "core/orderedmap" import { OrderedMap };
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct B8 { a: U8, b: U8, c: U8, d: U8, e: U8, f: U8, g: U8, h: U8 }

fn b8(i: Int): B8 {
  B8 { a: i.wrapToU8(), b: (i + 1).wrapToU8(), c: (i + 2).wrapToU8(), d: (i + 3).wrapToU8(), e: (i + 4).wrapToU8(), f: (i + 5).wrapToU8(), g: (i + 6).wrapToU8(), h: (i + 7).wrapToU8() }
}
"#,
    );
    for n in WIDTHS {
        let (words, bytes) = (n / 8, n % 8);
        let fields: Vec<String> = (0..words)
            .map(|j| format!("p{j}: B8"))
            .chain((0..bytes).map(|j| format!("t{j}: U8")))
            .collect();
        let made: Vec<String> = (0..words)
            .map(|j| format!("p{j}: b8(i * 7 + {})", 8 * j))
            .chain((0..bytes).map(|j| format!("t{j}: (i * 7 + {}).wrapToU8()", 8 * words + j)))
            .collect();
        let first = if words > 0 { "w.p0.a" } else { "w.t0" };
        let last = match bytes {
            0 => format!("w.p{}.h", words - 1),
            b => format!("w.t{}", b - 1),
        };
        out += &format!(
            r#"
struct W{n} {{ {fields} }}
fn mk{n}(i: Int): W{n} {{ W{n} {{ {made} }} }}
fn score{n}(w: W{n}): Int {{ {first}.toI64() + {last}.toI64() }}
fn member{n}(m: OrderedMap<Int, W{n}>, k: Int): Option<W{n}> {{ m.get(k) }}
fn keep{n}(w: W{n}, d: Int): W{n} {{ if (d > 1) {{ w }} else {{ mk{n}(d + 9) }} }}
fn steps{n}(xs: [W{n}], m: OrderedMap<Int, W{n}>, i: Int, k: Int, acc: Int): Int {{
  if (i >= k) {{ acc }} else {{
    let key = i % 6;
    let a = match (xs.get(key)) {{ .Some(w) => score{n}(keep{n}(w, key)), .None => 1 }};
    let b = match (member{n}(m, key)) {{ .Some(w) => score{n}(w), .None => 2 }};
    steps{n}(xs, m, i + 1, k, acc + a + b)
  }}
}}
fn run{n}<C: Allocator>(ctx: C, k: Int): Int {{
  let xs = list.generate(ctx, 5, fn(j) => mk{n}(j));
  let m = ordmap.of(ctx, [(0, mk{n}(0)), (1, mk{n}(1)), (2, mk{n}(2)), (3, mk{n}(3)), (4, mk{n}(4))]);
  steps{n}(xs, m, 0, k, 0)
}}
"#,
            fields = fields.join(", "),
            made = made.join(", "),
        );
    }
    let runs: Vec<String> = WIDTHS.iter().map(|n| format!("run{n}(ctx, k)")).collect();
    out += &format!(
        r#"
export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = context {{ Allocator: host.alloc, Environment: host.env, Stdout: host.stdout }};
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let sums = [{}];
  io.println(ctx, sums.mapCtx(ctx, fn(cx, n) => str.fromInt(cx, n)).join(ctx, " ")).mapErr(fn(_e) => "stdout")
}}
"#,
        runs.join(", ")
    );
    out
}

/// What [`shapes`] prints for `k` steps.
fn shapes_answer(k: usize) -> String {
    let sums: Vec<String> = WIDTHS
        .iter()
        .map(|n| {
            let score = |i: usize| (i * 7) % 256 + (i * 7 + n - 1) % 256;
            (0..k)
                .map(|i| match i % 6 {
                    5 => 1 + 2,
                    key if key > 1 => 2 * score(key),
                    key => score(key + 9) + score(key),
                })
                .sum::<usize>()
                .to_string()
        })
        .collect();
    format!("{}\n", sums.join(" "))
}

/// **A value of any width read out of a list or a map, handed on and
/// answered, reads back as itself**, on every native backend and in a dev
/// build, under the heap check.
#[test]
fn a_large_value_of_any_width_reads_back_as_itself() {
    let source = shapes();
    let mut built: Vec<(&str, std::path::PathBuf)> = crate::e2e::probed_backends()
        .into_iter()
        .map(|(backend, build)| (backend, build("large-shapes", &source)))
        .collect();
    let dev =
        crate::stencil::supported().then(|| crate::dev_steps::dev_built("large-shapes", &source));
    if let Some((_, binary)) = &dev {
        built.push(("dev", binary.clone()));
    }
    for (backend, binary) in built {
        for k in [0, 1, 7, 100] {
            let ran = crate::shared::ran_command(crate::shared::heap_checked(
                std::process::Command::new(&binary).arg(k.to_string()),
            ));
            assert_eq!(ran.status, 0, "{backend} {k}: {}", ran.stderr);
            assert_eq!(
                ran.stdout,
                shapes_answer(k),
                "{backend} {k}: {}",
                ran.stderr
            );
        }
    }
}
