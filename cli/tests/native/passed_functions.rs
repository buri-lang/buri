//! A named function passed as an argument, natively, on every native backend
//! built in: what calls through it answer, and what each call costs, counted
//! rather than timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

const PRELUDE: &str = r#"from "core/list" import * as list;
from "core/str" import * as str;
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };
"#;

/// Functions handed a named function: passed down a recursion, passed on to
/// another function, two of them swapped at each step, bound to a name,
/// captured by a lambda, called with a context, from another module, and
/// beside a lambda of the function's own. `answers` calls each with more than one function.
const FNS: &str = r#"
fn twice(x: Int): Int { x * 2 }

fn plusOne(x: Int): Int { x + 1 }

fn isEven(x: Int): Bool { x % 2 == 0 }

fn countIf(xs: [Int], keep: fn(Int) => Bool, i: Int, acc: Int): Int {
    match (xs.get(i)) {
        .None => acc,
        .Some(x) => countIf(xs, keep, i + 1, if (keep(x)) { acc + 1 } else { acc }),
    }
}

fn countAll(xs: [Int], keep: fn(Int) => Bool): Int {
    countIf(xs, keep, 0, 0)
}

fn sumWith(n: Int, f: fn(Int) => Int, acc: Int): Int {
    if (n == 0) { acc } else { sumWith(n - 1, f, acc + f(n)) }
}

fn alternate(n: Int, f: fn(Int) => Int, g: fn(Int) => Int, acc: Int): Int {
    if (n == 0) { acc } else { alternate(n - 1, g, f, acc + f(n)) }
}

fn named(f: fn(Int) => Int, x: Int): Int {
    let h = f;
    h(x)
}

fn mapAll<C: Allocator>(ctx: C, xs: [Int], f: fn(Int) => Int): [Int] {
    xs.map(ctx, fn(x) => f(x) + 1)
}

fn upTo<C: Allocator>(ctx: C, n: Int): [Int] {
    list.range(ctx, 0, n)
}

fn lengthOf<C: Allocator>(ctx: C, make: fn(C, Int) => [Int], n: Int): Int {
    make(ctx, n).length()
}

fn showsAs<C: Allocator>(ctx: C, show: fn(C, Int) => Str, x: Int, text: Str): Int {
    if (show(ctx, x) == text) { 1 } else { 0 }
}

fn scaled(f: fn(Int) => Int, k: Int, n: Int): Int {
    if (n == 0) {
        0
    } else {
        let times = fn(x: Int) => x * k;
        f(times(n)) + scaled(f, k, n - 1)
    }
}

fn answers<C: Allocator>(ctx: C): [Int] {
    let xs = list.range(ctx, 0, 10);
    [
        countAll(xs, isEven),
        countAll(xs, fn(x) => x > 6),
        sumWith(4, twice, 0),
        sumWith(4, plusOne, 0),
        alternate(4, twice, plusOne, 0),
        alternate(4, plusOne, twice, 0),
        named(plusOne, 5),
        named(twice, 5),
        mapAll(ctx, xs, twice).getOr(9, 0),
        mapAll(ctx, xs, plusOne).getOr(9, 0),
        lengthOf(ctx, upTo, 4),
        showsAs(ctx, str.fromInt, 12, "12"),
        scaled(twice, 3, 2),
    ]
}
"#;

/// What [`FNS`]'s `answers` answers.
const WANT: [i64; 13] = [5, 3, 20, 14, 18, 16, 6, 10, 19, 11, 4, 1, 18];

/// **A function passed a named function calls that function**, whichever it
/// was passed, wherever it passes it on, and when it swaps it with another at
/// each step. Under the heap check.
#[test]
fn a_function_passed_a_named_function_calls_it() {
    let program = format!(
        "from \"core/io\" import * as io;\n\
         from \"core/list\" import * as list;\n\
         from \"core/str\" import * as str;\n\
         from \"native\" import {{ NativeHost }};\n\
         from \"platform/effect\" import {{ Allocator }};\n{FNS}\n\
         export fn main(host: NativeHost): Result<(), Str> {{\n\
         \x20   io.println(host.stdout, \"${{answers(host.alloc)}}\").mapErr(fn(_e) => \"stdout\")\n}}\n"
    );
    let want = format!("{WANT:?}\n");
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("passed-functions", &program);
        let ran = ran_command(heap_checked(&mut std::process::Command::new(&binary)));
        assert_eq!(ran.status, 0, "{backend}: {}", ran.stderr);
        assert_eq!(ran.stdout, want, "{backend}");
    }
}

/// **The same functions answer the same through `buri test`**, on every
/// backend, in release and on JavaScript. Under the heap check.
#[test]
fn a_function_passed_a_named_function_calls_it_under_buri_test() {
    let want: Vec<String> = WANT.iter().map(ToString::to_string).collect();
    let test = format!(
        "{FNS}\ntest \"passed functions\" {{\n\
         \x20   let ctx = context {{ Allocator: alloc() }};\n\
         \x20   assert.equal(answers(ctx), [{}]);\n}}\n",
        want.join(", ")
    );
    crate::match_moves::passes_with("passed-functions-cli", PRELUDE, &test, 1);
}

/// `count` sorts a 1,000-element list by a named compare passed down a
/// quicksort, as many rounds as its argument says, and adds up the element at
/// each round's place. `none` does nothing.
const SORTS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/order" import { Order };
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };
fn swap<C: Allocator>(ctx: C, list: [Int], i: Int, j: Int): [Int] {
    let a = list.getOr(i, 0);
    let b = list.getOr(j, 0);
    list.replaceAt(ctx, i, b).replaceAt(ctx, j, a)
}

fn partitionHelp<C: Allocator>(
    ctx: C,
    i: Int,
    j: Int,
    list: [Int],
    order: fn(Int, Int) => Order,
    high: Int,
    pivot: Int,
): (Int, [Int]) {
    if (j < high) {
        if (order(list.getOr(j, 0), pivot) != .Greater) {
            partitionHelp(ctx, i + 1, j + 1, swap(ctx, list, i, j), order, high, pivot)
        } else {
            partitionHelp(ctx, i, j + 1, list, order, high, pivot)
        }
    } else {
        (i, list)
    }
}

fn partition<C: Allocator>(
    ctx: C,
    low: Int,
    high: Int,
    list: [Int],
    order: fn(Int, Int) => Order,
): (Int, [Int]) {
    let pivot = list.getOr(high, 0);
    let (i, partitioned) = partitionHelp(ctx, low, low, list, order, high, pivot);
    (i, swap(ctx, partitioned, i, high))
}

fn quicksortHelp<C: Allocator>(
    ctx: C,
    list: [Int],
    order: fn(Int, Int) => Order,
    low: Int,
    high: Int,
): [Int] {
    if (low < high) {
        let (p, partitioned) = partition(ctx, low, high, list, order);
        let left = quicksortHelp(ctx, partitioned, order, low, if (p > 0) {
            p - 1
        } else {
            0
        });
        quicksortHelp(ctx, left, order, p + 1, high)
    } else {
        list
    }
}

fn sortWith<C: Allocator>(ctx: C, list: [Int], order: fn(Int, Int) => Order): [Int] {
    if (list.isEmpty()) {
        list
    } else {
        quicksortHelp(ctx, list, order, 0, list.length() - 1)
    }
}

fn compare(x: Int, y: Int): Order {
    if (x < y) { .Less } else if (x > y) { .Greater } else { .Equal }
}

fn rounds<C: Allocator>(ctx: C, xs: [Int], r: Int, acc: Int): Int {
    if (r == 0) { acc } else { rounds(ctx, xs, r - 1, acc + sortWith(ctx, xs, compare).getOr(r, 0)) }
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
    let args = env.arguments(ctx);
    let n = args.get(1).andThen(fn(s) => s.toInt()).withDefault(0);
    let xs = list.range(ctx, 0, 1000).map(ctx, fn(x) => x * 7 % 1000);
    let answer = match (args.first()) {
        .Some("count") => rounds(ctx, xs, n, 0),
        _ => 0,
    };
    io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// **A call through a named function passed as an argument costs a direct
/// call**, counted rather than timed.
///
/// In instructions an element a sort, on LLVM on arm64, it measured 3,176
/// while each compare called the function through its value, and 2,447 once
/// the call was direct. The bound sits about halfway.
#[test]
fn a_call_through_a_passed_function_costs_a_direct_call() {
    const ROUNDS: u64 = 200;
    let rounds = ROUNDS.to_string();
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("passed-function-costs", SORTS);
        let want = format!("{}\n", ROUNDS * (ROUNDS + 1) / 2);
        let (n, _) = per_op(backend, &binary, "count", &[&rounds], ROUNDS * 1000, &want);
        eprintln!("{backend}: {n:?} instructions an element a sort");
        let bounded = backend == "llvm" && cfg!(target_arch = "aarch64");
        if let Some(n) = n.filter(|&n| bounded && n > BOUND) {
            failures.push(format!(
                "{backend}: {n} instructions an element a sort, over {BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// [`a_call_through_a_passed_function_costs_a_direct_call`]'s bound.
const BOUND: u64 = 2800;
