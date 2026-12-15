//! Loops over a list that only compute, natively: what they answer, and that
//! one whose `Int` arithmetic overflows anywhere stops with an overflow, at
//! every position in a list, whether or not the loop prints on its way.

use crate::shared::{heap_checked, ran_command};

/// The loops, shared by the program and the `buri test` source.
const LOOPS: &str = r#"
fn scaled<C: Allocator>(ctx: C, xs: [Int], k: Int): Int {
    xs.map(ctx, fn(x) => x * 3 + k)
        .filter(ctx, fn(x) => x % 2 == 0)
        .map(ctx, fn(x) => x / 2 + 1)
        .fold(fn(a, x) => a + x, 0)
}

fn total(xs: [Int]): Int { xs.fold(fn(a, x) => a + x, 0) }

fn below(xs: [Int], k: Int): Int { xs.fold(fn(a, x) => a - (k - x) * 5, 7) }

fn steps(xs: [Int], k: Int): Bool { xs.any(fn(x) => x * -4 - 1 > k) }

fn added(xs: [Int]): Int { xs.fold(fn(a, x) => x * 3 + a, 1) }

fn negated(xs: [Int]): Int { xs.fold(fn(a, x) => a + -x * 2, 0) }

fn divided(xs: [Int], k: Int): Int { xs.fold(fn(a, x) => a + x / k, 0) }

fn times(xs: [Int], k: Int): Int { xs.fold(fn(a, x) => a + x * k, 0) }

fn sixes(xs: [Int], k: Int): Int { xs.fold(fn(a, x) => a + (x * 6 - k), 0) }

fn sevens(xs: [Int]): Int { xs.fold(fn(a, x) => a - x * 7, 0) }

fn elevens(xs: [Int]): Int { xs.fold(fn(a, x) => a + x * 11, 0) }

fn thirds(xs: [Int]): Int { xs.fold(fn(a, x) => a + x * -3, 0) }

fn nested(xs: [Int]): Int { xs.fold(fn(a, x) => a + xs.fold(fn(b, y) => b + x * y, 0), 0) }

fn counted(xs: [Int], i: Int, acc: Int): Int {
    if (i >= xs.length()) { acc } else { counted(xs, i + 1, acc + xs.get(i).withDefault(0) * 3) }
}

fn weight(i: Int, j: Int): Int { (i + j) * (i + j) / 2 + i + 1 }

fn rows(xs: [Int], i: Int, j: Int, acc: Int): Int {
    match (xs.get(j)) {
        .None => acc,
        .Some(x) => rows(xs, i, j + 1, acc + weight(i, j) % 1000 * x),
    }
}

fn columns(xs: [Int], i: Int, j: Int, acc: Int): Int {
    match (xs.get(j)) {
        .None => acc,
        .Some(x) => columns(xs, i, j + 1, acc + (weight(j, i) - j * 3) % 1000 * x),
    }
}

fn share(i: Int, j: Int): Float { 1.0 / ((i + j) * (i + j + 1) / 2 + i + 1).toF64() }

fn shares(xs: [Int], i: Int, j: Int, acc: Int): Int {
    match (xs.get(j)) {
        .None => acc,
        .Some(x) => shares(xs, i, j + 1, acc + x * (if (share(i, j) > 0.001) { 1 } else { 2 })),
    }
}
"#;

/// What the `buri test` source imports.
const PRELUDE: &str = r#"from "core/list" import * as list;
from "core/str" import * as str;
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };
"#;

/// Each loop, by name, with `xs` and `k`, as text.
const ANSWER: &str = r#"
fn answer<C: Allocator>(ctx: C, name: Str, xs: [Int], k: Int): Str {
    match (name) {
        "scaled" => str.format(ctx, "${scaled(ctx, xs, k)}"),
        "total" => str.format(ctx, "${total(xs)}"),
        "below" => str.format(ctx, "${below(xs, k)}"),
        "steps" => str.format(ctx, "${steps(xs, k)}"),
        "added" => str.format(ctx, "${added(xs)}"),
        "negated" => str.format(ctx, "${negated(xs)}"),
        "divided" => str.format(ctx, "${divided(xs, k)}"),
        "times" => str.format(ctx, "${times(xs, k)}"),
        "sixes" => str.format(ctx, "${sixes(xs, k)}"),
        "sevens" => str.format(ctx, "${sevens(xs)}"),
        "elevens" => str.format(ctx, "${elevens(xs)}"),
        "thirds" => str.format(ctx, "${thirds(xs)}"),
        "nested" => str.format(ctx, "${nested(xs)}"),
        "rows" => str.format(ctx, "${rows(xs, k, 0, 0)}"),
        "columns" => str.format(ctx, "${columns(xs, k, 0, 0)}"),
        "shares" => str.format(ctx, "${shares(xs, k, 0, 0)}"),
        _ => str.format(ctx, "${counted(xs, 0, k)}"),
    }
}
"#;

/// The loops [`ANSWER`] names.
const NAMES: [&str; 17] = [
    "scaled", "total", "below", "steps", "added", "negated", "divided", "times", "sixes", "sevens",
    "elevens", "thirds", "nested", "rows", "columns", "shares", "counted",
];

/// What the loop `name` answers over `xs` with `k`, or `None` where one of
/// its operations leaves `Int`.
fn expected(name: &str, xs: &[i64], k: i64) -> Option<String> {
    let fold = |start: i64, f: &dyn Fn(i64, i64) -> Option<i64>| {
        xs.iter().try_fold(start, |a, x| f(a, *x))
    };
    Some(match name {
        "scaled" => {
            let mut sum = 0i64;
            for x in xs {
                let y = x.checked_mul(3)?.checked_add(k)?;
                if y % 2 == 0 {
                    sum = sum.checked_add((y / 2).checked_add(1)?)?;
                }
            }
            sum.to_string()
        }
        "total" => fold(0, &|a, x| a.checked_add(x))?.to_string(),
        "below" => fold(7, &|a, x| a.checked_sub(k.checked_sub(x)?.checked_mul(5)?))?.to_string(),
        "steps" => {
            let mut any = false;
            for x in xs {
                any = x.checked_mul(-4)?.checked_sub(1)? > k;
                if any {
                    break;
                }
            }
            any.to_string()
        }
        "added" => fold(1, &|a, x| x.checked_mul(3)?.checked_add(a))?.to_string(),
        "negated" => fold(0, &|a, x| a.checked_add(x.checked_neg()?.checked_mul(2)?))?.to_string(),
        "divided" => fold(0, &|a, x| a.checked_add(x / k))?.to_string(),
        "times" => fold(0, &|a, x| a.checked_add(x.checked_mul(k)?))?.to_string(),
        "sixes" => fold(0, &|a, x| a.checked_add(x.checked_mul(6)?.checked_sub(k)?))?.to_string(),
        "sevens" => fold(0, &|a, x| a.checked_sub(x.checked_mul(7)?))?.to_string(),
        "elevens" => fold(0, &|a, x| a.checked_add(x.checked_mul(11)?))?.to_string(),
        "thirds" => fold(0, &|a, x| a.checked_add(x.checked_mul(-3)?))?.to_string(),
        "nested" => fold(0, &|a, x| {
            a.checked_add(
                xs.iter()
                    .try_fold(0i64, |b, y| b.checked_add(x.checked_mul(*y)?))?,
            )
        })?
        .to_string(),
        "rows" => {
            let mut acc = 0i64;
            for (j, x) in (0i64..).zip(xs) {
                acc = acc.checked_add((weight(k, j)? % 1000).checked_mul(*x)?)?;
            }
            acc.to_string()
        }
        "columns" => {
            let mut acc = 0i64;
            for (j, x) in (0i64..).zip(xs) {
                let w = weight(j, k)?.checked_sub(j * 3)?;
                acc = acc.checked_add((w % 1000).checked_mul(*x)?)?;
            }
            acc.to_string()
        }
        "shares" => {
            let mut acc = 0i64;
            for (j, x) in (0i64..).zip(xs) {
                let s = k.checked_add(j)?;
                let n = s.checked_mul(s.checked_add(1)?)? / 2;
                let share = 1.0 / n.checked_add(k)?.checked_add(1)? as f64;
                acc = acc.checked_add(x.checked_mul(if share > 0.001 { 1 } else { 2 })?)?;
            }
            acc.to_string()
        }
        _ => fold(k, &|a, x| a.checked_add(x.checked_mul(3)?))?.to_string(),
    })
}

/// `weight` in [`LOOPS`], or `None` where it leaves `Int`.
fn weight(i: i64, j: i64) -> Option<i64> {
    let s = i.checked_add(j)?;
    (s.checked_mul(s)? / 2).checked_add(i)?.checked_add(1)
}

/// The size from which a square leaves `Int`: `ROOT * ROOT` does and
/// `(ROOT - 1) * ROOT` doesn't.
const ROOT: i64 = 3_037_000_500;

/// The program: `<name> <n> <k> [<at> <value>]...` prints what the loop
/// `name` answers over `0..n` with each `value` put `at` its index. `print
/// <n> [<at> <value>]...` prints each element's triple as it goes, then
/// their sum.
const PROGRAM: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };

fn placed<C: Allocator>(ctx: C, xs: [Int], at: [Int], i: Int): [Int] {
    if (i + 1 >= at.length()) {
        xs
    } else {
        placed(ctx, xs.replaceAt(ctx, at.get(i).withDefault(0), at.get(i + 1).withDefault(0)), at, i + 2)
    }
}

fn printed<C: Stdout>(ctx: C, xs: [Int], i: Int, j: Int, acc: Int): Int {
    match (xs.get(j)) {
        .None => acc,
        .Some(x) => {
            let _ = io.println(ctx, "${x}").ignore();
            printed(ctx, xs, i, j + 1, acc + weight(i, j) % 1000 * x)
        },
    }
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
    let args = env.arguments(ctx).map(ctx, fn(s) => s.toInt().withDefault(0));
    let name = env.arguments(ctx).first().withDefault("");
    let n = args.get(1).withDefault(0);
    let xs = placed(host.alloc, list.range(host.alloc, 0, n), args.drop(host.alloc, 3), 0);
    let said = match (name) {
        "print" => {
            let sum = xs.fold(fn(a, x) => {
                let _ = io.println(host.stdout, "${x}").ignore();
                a + x * 3
            }, 0);
            str.format(ctx, "${sum}")
        },
        "printRows" => str.format(ctx, "${printed(ctx, xs, args.get(2).withDefault(0), 0, 0)}"),
        _ => answer(host.alloc, name, xs, args.get(2).withDefault(0)),
    };
    io.println(ctx, said).mapErr(fn(_e) => "stdout")
}
"#;

/// The list `0..n` with each `(at, value)` put at its index.
fn list(n: i64, puts: &[(i64, i64)]) -> Vec<i64> {
    (0..n)
        .map(|i| {
            puts.iter()
                .rev()
                .find(|(at, _)| *at == i)
                .map_or(i, |(_, v)| *v)
        })
        .collect()
}

/// Positions in a list of 37: the first, middle and last of an 8-element
/// chunk, the first of the next, and the 5-element remainder.
const AT: [i64; 7] = [0, 3, 7, 8, 20, 32, 36];

/// One run: a loop's name, its `k`, and the `(at, value)` puts.
type Run = (&'static str, i64, Vec<(i64, i64)>);

/// The runs, as `(name, k, puts)` over `0..37`: each loop with nothing out of
/// range, then a value at each position in [`AT`] that takes one of its
/// operations out of `Int`, then a total that leaves `Int` and comes back,
/// and values that come close to the edge without leaving it.
fn runs() -> Vec<Run> {
    let big = 4_000_000_000_000_000_000i64;
    let mut runs: Vec<_> = NAMES.iter().map(|n| (*n, 5, vec![])).collect();
    for at in AT {
        for name in NAMES {
            runs.push((name, 2, vec![(at, big)]));
            runs.push((name, 2, vec![(at, -big)]));
        }
    }
    runs.extend([
        ("total", 0, vec![(0, i64::MAX), (1, 1), (2, -5)]),
        ("total", 0, vec![(30, i64::MAX), (31, 1), (32, -500)]),
        ("total", 0, vec![(5, i64::MAX - 1000), (6, -i64::MAX)]),
        ("total", 0, vec![(5, i64::MIN), (6, -1)]),
        ("scaled", 0, vec![(9, i64::MAX / 3 - 1)]),
        ("scaled", 0, vec![(9, i64::MIN / 3)]),
        ("below", i64::MAX, vec![(2, -1)]),
        ("below", 1 << 61, vec![(2, -(1 << 61)), (3, 1 << 60)]),
        ("steps", i64::MIN, vec![(36, i64::MIN / 4)]),
        ("counted", i64::MAX - 1, vec![]),
        ("counted", i64::MAX - 1, vec![(0, -1)]),
    ]);
    // A product of two values from the loop that leaves `Int` at the first,
    // a middle and the last trip, or at the first below zero, and ones that
    // come within a trip of it.
    for name in ["rows", "columns", "shares"] {
        runs.extend(AT.map(|at| (name, ROOT - at, vec![])));
        runs.extend([
            (name, ROOT - 37, vec![]),
            (name, -ROOT, vec![]),
            (name, 1 - ROOT, vec![]),
        ]);
    }
    runs
}

/// **A loop that only computes answers as it would with a check per
/// operation, and stops with an overflow exactly when one of its operations
/// leaves `Int`**, natively, on every backend: wherever in the list that
/// happens, for every loop, and for totals that leave `Int` and come back.
/// Under the heap check.
#[test]
fn a_loop_that_only_computes_stops_exactly_when_it_overflows() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("deferred-overflow", &program());
        for (name, k, puts) in runs() {
            let mut args = vec![name.to_string(), "37".into(), k.to_string()];
            args.extend(
                puts.iter()
                    .flat_map(|(at, v)| [at.to_string(), v.to_string()]),
            );
            let r = ran_command(heap_checked(
                std::process::Command::new(&binary).args(&args),
            ));
            match expected(name, &list(37, &puts), k) {
                Some(v) => {
                    assert_eq!(r.status, 0, "{backend} {args:?}: {}", r.stderr);
                    assert_eq!(r.stdout, format!("{v}\n"), "{backend} {args:?}");
                }
                None => {
                    assert_ne!(r.status, 0, "{backend} {args:?}: printed {}", r.stdout);
                    assert_eq!(r.stdout, "", "{backend} {args:?}");
                    assert!(
                        r.stderr.starts_with("abort: integer overflow\n"),
                        "{backend} {args:?}: {}",
                        r.stderr
                    );
                }
            }
        }
    }
}

/// **A loop that prints stops at the operation that overflows**, having
/// printed each element up to and including that one and nothing after,
/// natively, on every backend. Under the heap check.
#[test]
fn a_loop_that_prints_stops_at_the_operation_that_overflows() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("deferred-overflow-print", &program());
        for at in AT {
            let big = i64::MAX / 2;
            let args = [
                "print".to_string(),
                "37".into(),
                "0".into(),
                at.to_string(),
                big.to_string(),
            ];
            let r = ran_command(heap_checked(
                std::process::Command::new(&binary).args(&args),
            ));
            let printed: String = list(37, &[(at, big)])
                .iter()
                .take(at as usize + 1)
                .map(|x| format!("{x}\n"))
                .collect();
            assert_ne!(r.status, 0, "{backend} {args:?}: printed {}", r.stdout);
            assert_eq!(r.stdout, printed, "{backend} {args:?}");
            assert!(
                r.stderr.starts_with("abort: integer overflow\n"),
                "{backend} {args:?}: {}",
                r.stderr
            );
        }
        let r = ran_command(heap_checked(
            std::process::Command::new(&binary).args(["print", "4", "0"]),
        ));
        assert_eq!(r.status, 0, "{backend}: {}", r.stderr);
        assert_eq!(r.stdout, "0\n1\n2\n3\n18\n", "{backend}");
    }
}

/// **A function that calls itself and prints stops at the product that
/// overflows**, having printed each element up to and including that trip's
/// and nothing after, natively, on every backend. Under the heap check.
#[test]
fn a_self_calling_loop_that_prints_stops_at_the_product_that_overflows() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("deferred-overflow-print-rows", &program());
        for at in AT {
            let args = [
                "printRows".to_string(),
                "37".into(),
                (ROOT - at).to_string(),
            ];
            let r = ran_command(heap_checked(
                std::process::Command::new(&binary).args(&args),
            ));
            let printed: String = (0..=at).map(|x| format!("{x}\n")).collect();
            assert_ne!(r.status, 0, "{backend} {args:?}: printed {}", r.stdout);
            assert_eq!(r.stdout, printed, "{backend} {args:?}");
            assert!(
                r.stderr.starts_with("abort: integer overflow\n"),
                "{backend} {args:?}: {}",
                r.stderr
            );
        }
        let r = ran_command(heap_checked(std::process::Command::new(&binary).args([
            "printRows",
            "3",
            "1",
        ])));
        assert_eq!(r.status, 0, "{backend}: {}", r.stderr);
        assert_eq!(r.stdout, "0\n1\n2\n16\n", "{backend}");
    }
}

fn program() -> String {
    format!(
        "from \"core/list\" import * as list;\nfrom \"core/str\" import * as str;\n\
         from \"platform/effect\" import {{ Allocator, Environment, Stdout }};\n{LOOPS}{ANSWER}{PROGRAM}"
    )
}

/// **The same loops answer the same through `buri test`**, on every backend,
/// in release and on JavaScript, where nothing leaves `Int`. Under the heap
/// check.
#[test]
fn loops_that_only_compute_answer_the_same_under_buri_test() {
    let xs: Vec<i64> = (0..37).map(|i| i * 7 - 100).collect();
    let want: Vec<String> = NAMES
        .iter()
        .map(|n| format!("{:?}", expected(n, &xs, 5).unwrap_or_default()))
        .collect();
    let xs_src: Vec<String> = xs.iter().map(|x| x.to_string()).collect();
    let test = format!(
        "{LOOPS}{ANSWER}\ntest \"loops that only compute\" {{\n\
         \x20   let ctx = context {{ Allocator: alloc() }};\n\
         \x20   let xs = [{}];\n\
         \x20   assert.equal([{}].mapCtx(ctx, fn(c, n) => answer(c, n, xs, 5)), [{}]);\n}}\n",
        xs_src.join(", "),
        NAMES.map(|n| format!("{n:?}")).join(", "),
        want.join(", ")
    );
    crate::match_moves::passes_with("deferred-overflow-cli", PRELUDE, &test, 1);
}

/// The kernel the cost of an element is measured on: `k` rounds of
/// [`ELEMENTS`] elements through `scaled`. `main` takes `k` and prints the
/// sum of every round's answer.
const SCALED_ROUNDS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn scaled<C: Allocator>(ctx: C, xs: [Int], k: Int): Int {
    xs.map(ctx, fn(x) => x * 3 + k)
        .filter(ctx, fn(x) => x % 2 == 0)
        .map(ctx, fn(x) => x / 2 + 1)
        .fold(fn(a, x) => a + x, 0)
}

fn rounds<C: Allocator>(ctx: C, xs: [Int], k: Int, acc: Int): Int {
    if (k == 0) { acc } else { rounds(ctx, xs, k - 1, (acc + scaled(ctx, xs, k)) % 1000000007) }
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
    let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
    io.println(ctx, "${rounds(host.alloc, list.range(host.alloc, 0, 10000), k, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// The list [`SCALED_ROUNDS`] runs over has `0..ELEMENTS`.
const ELEMENTS: i64 = 10_000;

/// What [`SCALED_ROUNDS`] prints for `k` rounds.
fn scaled_rounds(k: u64) -> String {
    let xs: Vec<i64> = (0..ELEMENTS).collect();
    let acc = (1..=k as i64).rev().fold(0, |acc, k| {
        let s = expected("scaled", &xs, k).and_then(|s| s.parse::<i64>().ok());
        (acc + s.unwrap_or_default()) % 1_000_000_007
    });
    format!("{acc}\n")
}

/// What an element of [`SCALED_ROUNDS`] may cost on LLVM on arm64, in
/// instructions. It measured 9.52 while each pair of lanes moved out of its
/// vector register for `* 3` and back, and 7.52 once it was two shifts and an
/// add. Only arm64 rewrites the multiply, so only arm64 is bounded.
const ELEMENT_BOUND: f64 = 8.0;

/// **A fold over a `map` by `* 3` and a `filter` costs few instructions an
/// element**, counted rather than timed, and answers as Rust's checked
/// arithmetic does on every backend.
#[test]
fn a_scaled_fold_costs_few_instructions_an_element() {
    let rounds = (20, 120);
    let elements = (rounds.1 - rounds.0) * ELEMENTS as u64;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("deferred-overflow-cost", SCALED_ROUNDS);
        let n = crate::collection_costs::steps_cost(backend, &binary, rounds, scaled_rounds);
        let each = n.map(|n| n as f64 / elements as f64);
        eprintln!("{backend}: {each:?} instructions an element");
        let bounded = backend == "llvm" && cfg!(target_arch = "aarch64");
        if bounded && each.is_some_and(|e| e > ELEMENT_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions an element, over {ELEMENT_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The kernel the cost of a trip of a function that calls itself is measured
/// on: `k` rounds of `shares` over [`ELEMENTS`] elements, each round with its
/// own `i`. `main` takes `k` and prints the sum of every round's answer.
const SHARES_ROUNDS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn share(i: Int, j: Int): Float { 1.0 / ((i + j) * (i + j + 1) / 2 + i + 1).toF64() }

fn shares(xs: [Int], i: Int, j: Int, acc: Int): Int {
    match (xs.get(j)) {
        .None => acc,
        .Some(x) => shares(xs, i, j + 1, acc + x * (if (share(i, j) > 0.001) { 1 } else { 2 })),
    }
}

fn rounds(xs: [Int], k: Int, acc: Int): Int {
    if (k == 0) { acc } else { rounds(xs, k - 1, (acc + shares(xs, k, 0, 0)) % 1000000007) }
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
    let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
    io.println(ctx, "${rounds(list.range(host.alloc, 0, 10000), k, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`SHARES_ROUNDS`] prints for `k` rounds.
fn shares_rounds(k: u64) -> String {
    let xs: Vec<i64> = (0..ELEMENTS).collect();
    let acc = (1..=k as i64).rev().fold(0, |acc, k| {
        let s = expected("shares", &xs, k).and_then(|s| s.parse::<i64>().ok());
        (acc + s.unwrap_or_default()) % 1_000_000_007
    });
    format!("{acc}\n")
}

/// What a trip of [`SHARES_ROUNDS`] may cost on LLVM on arm64, in
/// instructions. It measured 28.0 with a check per operation and 16.0 once
/// they were deferred.
const TRIP_BOUND: f64 = 17.0;

/// **A function that calls itself over a list, with a product of two values
/// that change every trip, costs few instructions a trip**, counted rather
/// than timed, and answers as Rust's checked arithmetic does on every
/// backend.
#[test]
fn a_self_calling_loop_costs_few_instructions_a_trip() {
    let rounds = (20, 120);
    let trips = (rounds.1 - rounds.0) * ELEMENTS as u64;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("deferred-overflow-trip-cost", SHARES_ROUNDS);
        let n = crate::collection_costs::steps_cost(backend, &binary, rounds, shares_rounds);
        let each = n.map(|n| n as f64 / trips as f64);
        eprintln!("{backend}: {each:?} instructions a trip");
        let bounded = backend == "llvm" && cfg!(target_arch = "aarch64");
        if bounded && each.is_some_and(|e| e > TRIP_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions a trip, over {TRIP_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// **The loops answer the same in a program `buri build --release` made**,
/// with their list and `k` read at run time, so nothing about them is known
/// while the program compiles. Each loop's multiplier takes its own shape:
/// `* 3` and `* 6` become shifts and an add; `* 7`, `* 11`, `* -3` and `* k`
/// stay multiplies. `rows`, `columns` and `shares` call themselves, through a
/// function they call, and multiply values that change every trip.
#[test]
fn loops_that_only_compute_answer_the_same_when_built_by_the_cli() {
    if crate::e2e::build_modes().iter().all(|(b, _)| *b != "llvm") {
        return;
    }
    let repo = crate::sweep::owned("native-deferred-overflow", "cli");
    let os = if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    };
    let variant = format!("{os}-{arch}");
    std::fs::create_dir_all(repo.join("app")).unwrap();
    std::fs::write(repo.join("REPO.buri"), "").unwrap();
    std::fs::write(
        repo.join("app/BUILD.buri"),
        format!(
            "binary {{\n    outputs: [{{ platform: \"native\", variant: \"{variant}\" }}]\n}}\n"
        ),
    )
    .unwrap();
    std::fs::write(repo.join("app/main.buri"), program()).unwrap();
    let built = crate::shared::ran_command(
        std::process::Command::new(env!("CARGO_BIN_EXE_buri"))
            .current_dir(&*repo)
            .args(["build", "--release", "--force"]),
    );
    assert_eq!(built.status, 0, "{}\n{}", built.stdout, built.stderr);
    let binary = repo.join(".buri/out/native").join(&variant).join("app/app");
    for name in [
        "scaled", "times", "sixes", "sevens", "elevens", "thirds", "rows", "columns", "shares",
    ] {
        let r = ran_command(heap_checked(
            std::process::Command::new(&binary).args([name, "37", "5"]),
        ));
        let want = expected(name, &list(37, &[]), 5).unwrap_or_default();
        assert_eq!(r.status, 0, "{name}: {}", r.stderr);
        assert_eq!(r.stdout, format!("{want}\n"), "{name}");
    }
}
