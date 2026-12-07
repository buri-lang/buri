//! A function with several loops, built by `buri test` on every backend. The
//! copy-and-patch backend keeps each loop's variables in registers inside that
//! loop and in their frame slots outside it, and reads and writes an `Int`
//! element from a register, so a loop that read another loop's register, or an
//! element read at the wrong width, would show here. And what a step of a
//! loop costs where it keeps its variables in registers, counted rather than
//! timed.

/// **Each loop reads its own variables**: sorted lists either way, at a
/// word's width and a byte's, a filter and a map over a sorted list, and a
/// tail-recursive loop that runs a list walk each round.
#[test]
fn each_loop_reads_its_own_variables() {
    let test = r#"
from "core/list" import * as list;
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };

fn total(xs: [Int], i: Int, acc: Int): Int {
    if (i == xs.length()) { acc } else { total(xs, i + 1, acc + xs.get(i).withDefault(0) * (i + 1)) }
}

fn rounds(xs: [Int], k: Int, acc: Int): Int {
    if (k == 0) { acc } else { rounds(xs, k - 1, acc * 31 % 1000003 + total(xs, 0, k)) }
}

test "loops" {
    let ctx = context { Allocator: alloc() };
    let xs = list.range(ctx, 0, 300).map(ctx, fn(i) => (i * 7919) % 307);
    let ys = xs.sort(ctx);
    let zs = ys.filter(ctx, fn(x) => x % 3 != 0).map(ctx, fn(x) => x * 2 - 1);
    let back = xs.sortBy(ctx, fn(p, q) => q.compare(p));
    let bytes: [I8] = [3, -128, 127, 0, -1, 5];
    assert.equal(ys.first().withDefault(-1), 0);
    assert.equal(ys.get(299).withDefault(-1), 306);
    assert.equal(back.first().withDefault(-1), 306);
    assert.equal(zs.length(), 201);
    assert.equal(total(zs, 0, 0), 8298507);
    assert.equal(rounds(ys, 20, 1), 9845006);
    let sorted = bytes.sort(ctx);
    assert.equal(sorted.get(0).withDefault(0), -128);
    assert.equal(sorted.get(1).withDefault(0), -1);
    assert.equal(sorted.get(4).withDefault(0), 5);
    assert.equal(sorted.get(5).withDefault(0), 127);
}
"#;
    crate::odd_sizes::passes("loop-registers", test, 1);
}

/// **A loop hands each variable the value meant for it**: two that trade
/// places every round, as integers and as floats, and one that takes a
/// record's field.
#[test]
fn each_loop_variable_gets_its_own_next_value() {
    let test = r#"
from "core/testing/assert" import * as assert;

struct R { k: Int, j: Int }

fn swaps(a: Int, b: Int, n: Int, acc: Int): Int {
    if (n == 0) { acc } else { swaps(b, a, n - 1, acc + a * 3 - b) }
}

fn fields(i: Int, s: Int, r: R): Int {
    if (i > 1000) { s * 10000 + i } else { fields(i + s % 7 + 1, r.k, r) }
}

fn mixed(a: Int, b: Int, x: Float, y: Float, n: Int): Float {
    if (n <= 0) {
        x * 3.0 - y
    } else if (a > b && x > y) {
        mixed(b, a, y, x, n - 1)
    } else {
        mixed(b, a, y, x, n - 2)
    }
}

test "next values" {
    assert.equal(swaps(5, 2, 11, 0), 83);
    assert.equal(swaps(-4, 9, 10, 1), 51);
    assert.equal(fields(0, 3, R { k: 12, j: 0 }), 121006);
    assert.equal(mixed(1, 2, 0.5, 4.0, 3), -2.5);
    assert.equal(mixed(1, 2, 0.5, 4.0, 4), 11.5);
    assert.equal(mixed(3, 2, 0.5, 4.0, 4), -2.5);
    assert.equal(mixed(3, 2, 0.5, 4.0, 6), 11.5);
}
"#;
    crate::odd_sizes::passes("loop-swaps", test, 1);
}

/// **A loop's next value is read where it was computed**: `i + 1` read again
/// before the loop takes it, by arithmetic and by a record, with the loop's
/// own `i` read once it ends.
#[test]
fn a_next_value_read_before_the_loop_takes_it() {
    let test = r#"
from "core/testing/assert" import * as assert;

struct R { k: Int, j: Int }

fn step(i: Int, n: Int, acc: Int): Int {
    if (i >= n) { acc * 7 + i } else {
        let i1 = i + 1;
        step(i1, n, acc + i1 * 3 % 11)
    }
}

fn kept(i: Int, n: Int, r: R): Int {
    if (i >= n) { r.k * 5 + r.j + i } else {
        let i1 = i + 1;
        kept(i1, n, R { k: i1, j: r.j + i1 % 4 })
    }
}

test "next values read again" {
    assert.equal(step(0, 1000, 0), 36035);
    assert.equal(step(5, 3, 2), 19);
    assert.equal(kept(0, 999, R { k: 0, j: 0 }), 7494);
}
"#;
    crate::odd_sizes::passes("loop-next-read", test, 1);
}

/// **A next value computed before a branch reaches every way back**: `k + 1`
/// computed before the loop picks a way and handed on by each way, by ways
/// nested two deep, and also read on one way. And ways back each behind a
/// test whose other way out reads the loop's own `i`, not `i + 1`. And `i + 1`
/// computed after another operation the step does first.
#[test]
fn a_next_value_computed_before_a_branch_reaches_every_way_back() {
    let test = r#"
from "core/testing/assert" import * as assert;

fn two(i: Int, j: Int, k: Int, n: Int, acc: Int): Int {
    if (k >= n) { acc * 1000 + i * 10 + j } else {
        let k1 = k + 1;
        if ((i * 7 + j * 3) % 5 < 2) { two(i + 1, j, k1, n, acc + k * i) } else { two(i, j + 1, k1, n, acc - k + j) }
    }
}

fn read(i: Int, k: Int, n: Int, acc: Int): Int {
    if (k >= n) { acc * 100 + i } else {
        let k1 = k * 3 - 1;
        if (i % 3 == 0) { read(i + 1, k1, n, acc + k1 % 7) } else { read(i + 2, k1, n, acc) }
    }
}

fn deep(i: Int, k: Int, n: Int, acc: Int): Int {
    if (k >= n) { acc + i } else {
        let k1 = k + 2;
        if (i % 2 == 0) {
            if (i % 3 == 0) { deep(i + 1, k1, n, acc + 1) } else { deep(i + 3, k1, n, acc + 2) }
        } else if (i % 5 == 0) {
            if (i % 7 == 0) { deep(i + 5, k1, n, acc * 2 % 1009) } else { deep(i + 7, k1, n, acc + 3) }
        } else {
            deep(i + 1, k1, n, acc - 1)
        }
    }
}

fn out(i: Int, n: Int, acc: Int): Int {
    if (i >= 1000000) { acc } else {
        let j = i + 1;
        if (acc % 3 == 0) {
            let a2 = acc + 2;
            if (a2 > n) { a2 * 7 + i } else { out(j, n, a2) }
        } else {
            let a3 = acc + 1;
            if (a3 > n) { a3 * 5 + i } else { out(j, n, a3) }
        }
    }
}

fn later(i: Int, n: Int, acc: Int): Int {
    if (i >= n) { acc } else {
        let t = acc % 3;
        let j = i + 1;
        if (t == 0) { later(j, n, acc + 2) } else { later(j, n, acc + 1) }
    }
}

test "next values before a branch" {
    assert.equal(later(0, 100, 0), 150);
    assert.equal(later(5, 1000, 7), 1499);
    assert.equal(out(0, 5000, 0), 28338);
    assert.equal(out(10, 77, 1), 451);
    assert.equal(out(999990, 1000000000000, 0), 15);
    assert.equal(two(0, 0, 0, 100, 0), 79575550);
    assert.equal(two(3, 1, 5, 4, 9), 9031);
    assert.equal(two(2, 5, 0, 57, -3), 16004334);
    assert.equal(read(0, 1, 100000, 0), 1018);
    assert.equal(read(1, 2, 1000000000, 5), 2030);
    assert.equal(deep(0, 0, 1000, 0), 1767);
    assert.equal(deep(1, 0, 333, 7), 1294);
}
"#;
    crate::odd_sizes::passes("loop-next-branch", test, 1);
}

/// **A loop's variables are read after it ends**: totals read by the code
/// after the loop, an `Int` and a `Float`, a loop with two ways out reading
/// different totals, and an inner loop's total read before the outer loop
/// goes round again. And loops left into a block that only tests, left from
/// a block that has just computed the next value, and left two ways into one
/// block, by an `Int` and a `Float` handed back unchanged. And a `match` whose
/// two patterns leave the loop into one arm, reading a `Float` handed back
/// unchanged and one stepped by it or by a constant.
#[test]
fn a_loops_variables_are_read_after_it_ends() {
    let test = r#"
from "core/testing/assert" import * as assert;

fn fsum(i: Int, n: Int, x: Float): Float {
    if (i >= n) { x * 2.0 } else { fsum(i + 1, n, x + 0.5) }
}

fn exits(i: Int, a: Int, b: Int): Int {
    if (a > 5000) { a * 3 + i } else if (b > 7000) { b - i } else { exits(i + 1, a + i % 11, b + i % 13) }
}

fn inner(j: Int, m: Int, acc: Int): Int {
    if (j >= m) { acc } else { inner(j + 1, m, acc + j * m % 17) }
}

fn outer(i: Int, n: Int, acc: Int): Int {
    if (i >= n) { acc } else {
        let t = inner(0, i, 0);
        outer(i + 1, n, acc * 3 % 100003 + t)
    }
}

fn tested(i: Int, n: Int, acc: Int): Int {
    if (i >= n) { if (acc > 5) { acc } else { 0 - acc } } else { tested(i + 1, n, acc + i % 7) }
}

fn moved(i: Int, n: Int, acc: Int): Int {
    let j = i + 1;
    if (j >= n) { acc + i } else { moved(j, n, acc + j % 5) }
}

fn joined(i: Int, n: Int, k: Int): Int {
    if (i >= n || k > 1000000) { k + n + i } else { joined(i + 1, n, k) }
}

fn fjoined(i: Int, n: Int, x: Float): Float {
    if (i >= n || x > 1000.0) { x * 2.0 } else { fjoined(i + 1, n, x) }
}

fn either(i: Int, n: Int, k: Float, x: Float): Float {
    match ((i >= n, x > 1000.0)) {
        (true, _) | (_, true) => x + k,
        _ => either(i + 1, n, k, x + k),
    }
}

fn halves(i: Int, n: Int, k: Float, x: Float): Float {
    match ((i >= n, x > 1000.0)) {
        (true, _) | (_, true) => x + k,
        _ => halves(i + 1, n, k, x + 0.5),
    }
}

test "read after the loop" {
    assert.equal(either(0, 40, 2.0, 1.25), 83.25);
    assert.equal(either(0, 1000, 3.0, 0.5), 1005.5);
    assert.equal(halves(0, 40, 2.0, 1.25), 23.25);
    assert.equal(halves(0, 5000, 2.0, 0.0), 1002.5);
    assert.equal(tested(0, 100, 0), 295);
    assert.equal(tested(0, 2, 0), -1);
    assert.equal(moved(0, 100, 0), 299);
    assert.equal(moved(0, 1, 3), 3);
    assert.equal(joined(0, 50, 7), 107);
    assert.equal(joined(0, 50, 2000000), 2000050);
    assert.equal(fjoined(0, 40, 1.25), 2.5);
    assert.equal(fjoined(0, 40, 2000.0), 4000.0);
    assert.equal(fsum(0, 1000, 0.25), 1000.5);
    assert.equal(exits(0, 0, 0), 16016);
    assert.equal(exits(50, 4990, 0), 15061);
    assert.equal(exits(3, 0, 6990), 6996);
    assert.equal(outer(0, 60, 1), 96863);
}
"#;
    crate::odd_sizes::passes("loop-read-after", test, 1);
}

/// **A sort by a comparator it calls keeps every element in order**: lists of
/// every length up to 69, sorted by a function of the program's own over a
/// record, so the sort's merge calls it for each element and its loop hands
/// each next output index on both on a way back and on a way out.
#[test]
fn a_sort_by_a_called_comparator_keeps_every_element_in_order() {
    let test = r#"
from "core/list" import * as list;
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };

struct F { n: Int, name: Str }

fn cmp(a: F, b: F): Order {
    if (a.n == b.n) { a.name.compare(b.name) } else if (a.n < b.n) { .Less } else { .Greater }
}

fn sorted(xs: [F], i: Int): Bool {
    if (i + 1 >= xs.length()) { true } else {
        let a = xs.get(i).withDefault(F { n: 0, name: "" });
        let b = xs.get(i + 1).withDefault(F { n: 0, name: "" });
        if (cmp(a, b) == .Greater) { false } else { sorted(xs, i + 1) }
    }
}

fn total(xs: [F], i: Int, acc: Int): Int {
    if (i >= xs.length()) { acc } else { total(xs, i + 1, acc + xs.get(i).withDefault(F { n: 0, name: "" }).n) }
}

fn wrong<C: Allocator>(ctx: C, m: Int): Bool {
    let xs = list.range(ctx, 0, m).map(ctx, fn(i) => F { n: (i * 7919) % 13, name: if (i % 2 == 0) { "a" } else { "b" } });
    let ys = xs.sortBy(ctx, cmp);
    !sorted(ys, 0) || ys.length() != m || total(ys, 0, 0) != total(xs, 0, 0)
}

fn count<C: Allocator>(ctx: C, m: Int, acc: Int): Int {
    if (m >= 70) { acc } else { count(ctx, m + 1, if (wrong(ctx, m)) { acc + 1 } else { acc }) }
}

test "called comparator" {
    let ctx = context { Allocator: alloc() };
    assert.equal(count(ctx, 0, 0), 0);
}
"#;
    crate::odd_sizes::passes("loop-called-sort", test, 1);
}

/// `main` takes a count `n` and runs a loop of `n` steps, then prints what
/// it answers when it ends, `EXIT`: either something the code after the loop
/// reads both variables for, or nothing that reads them.
const READ_AFTER: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Environment, Stdout };

fn sum(i: Int, n: Int, acc: Int): Int {
  if (i >= n) { EXIT } else { sum(i + 1, n, acc + i % 7) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Environment: host.env, Stdout: host.stdout };
  let n = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  io.println(ctx, "${sum(0, n, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// The two counts of steps [`READ_AFTER`] is measured between: 30 million
/// apart, which is about 360 million instructions between the two runs on
/// copy-and-patch.
const READ_AFTER_STEPS: (u64, u64) = (10_000_000, 40_000_000);

/// **A loop read after it ends costs a step what one not read after does.**
/// The copy-and-patch backend wrote each variable the code after the loop
/// reads to its frame slot on every way back, a store a variable a step. Now
/// it writes each once, where the loop is left. In instructions a step, the
/// loop read after cost this much more than the one not read after: 1.0 on
/// macOS, now 0.0. The bound is 0.5, halfway, many times the noise of a
/// difference of 30 million steps, which is under 0.001 a step.
#[test]
fn a_loop_read_after_it_ends_keeps_its_variables_in_registers() {
    let (fewer, more) = READ_AFTER_STEPS;
    let steps = more - fewer;
    for (backend, build) in crate::e2e::probed_backends() {
        // LLVM drops a loop whose answer is not read.
        if backend != "stencil" {
            continue;
        }
        let per = |name: &str, exit: &str, answer: fn(u64) -> String| {
            let binary = build(name, &READ_AFTER.replace("EXIT", exit));
            crate::collection_costs::steps_cost(backend, &binary, READ_AFTER_STEPS, answer)
        };
        let read = per("loop-read-after-steps", "acc * 3 + i", |n| {
            let acc: u64 = (0..n).map(|i| i % 7).sum();
            format!("{}\n", acc * 3 + n)
        });
        let unread = per("loop-unread-after-steps", "0", |_| String::from("0\n"));
        eprintln!("{backend}: {read:?} and {unread:?} instructions");
        if let Some((read, unread)) = read.zip(unread) {
            // In tenths of an instruction a step.
            let over = read.saturating_sub(unread) * 10 / steps;
            assert!(
                over < READ_AFTER_BOUND_TENTHS,
                "{backend}: {read} instructions read after, {unread} not, \
                 {over} tenths a step apart"
            );
        }
    }
}

/// See [`a_loop_read_after_it_ends_keeps_its_variables_in_registers`].
const READ_AFTER_BOUND_TENTHS: u64 = 5;

/// `main` takes a count `n` and runs a loop of `n` steps, each of which
/// computes the next count `j`, then goes round one of two ways, each passing
/// `j` on, then prints what it answers.
const NEXT_BEFORE: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Environment, Stdout };

fn walk(i: Int, n: Int, acc: Int): Int {
  if (i >= n) {
    acc
  } else {
    let j = i + 1;
    if (acc % 3 == 0) { walk(j, n, acc + 2) } else { walk(j, n, acc + 1) }
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Environment: host.env, Stdout: host.stdout };
  let n = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  io.println(ctx, "${walk(0, n, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`NEXT_BEFORE`] prints after `n` steps.
fn next_before_answer(n: u64) -> String {
    let acc = (0..n).fold(0u64, |acc, _| if acc % 3 == 0 { acc + 2 } else { acc + 1 });
    format!("{acc}\n")
}

/// **A next value computed before a test is computed where the loop takes
/// it.** The copy-and-patch backend kept `j` in a slot of its own and copied
/// it into the loop's register on whichever way the step went. Now each way
/// computes it there itself. In instructions a step on copy-and-patch: 16.0
/// on macOS, now 14.0. The bound is 15.0, halfway, many times the noise of a
/// difference of 30 million steps, which is under 0.001 a step.
///
/// Integer overflow checks (SPEC 6.2) raised it to 15.0, one instruction for each check
/// the loop requires, and the bound to 15.1.
#[test]
fn a_next_value_computed_before_a_test_is_computed_where_the_loop_takes_it() {
    let (fewer, more) = READ_AFTER_STEPS;
    let steps = more - fewer;
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("loop-next-before-steps", NEXT_BEFORE);
        let n = crate::collection_costs::steps_cost(
            backend,
            &binary,
            READ_AFTER_STEPS,
            next_before_answer,
        );
        // In tenths of an instruction a step.
        let tenths = n.map(|n| n * 10 / steps);
        eprintln!("{backend}: {tenths:?} tenths of an instruction a step");
        if backend == "stencil" {
            if let Some(tenths) = tenths {
                assert!(
                    tenths < NEXT_BEFORE_BOUND_TENTHS,
                    "{backend}: {tenths} tenths of an instruction a step"
                );
            }
        }
    }
}

/// See [`a_next_value_computed_before_a_test_is_computed_where_the_loop_takes_it`].
const NEXT_BEFORE_BOUND_TENTHS: u64 = 151;

/// `main` takes a count `n` and runs a loop of `n` steps over an `Int`, a
/// bound and a `Float`, each of whose next values is computed on the way
/// round, then prints whether the `Float` settled where it should.
const SHARED_NUMBER: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Environment, Stdout };

fn walk(i: Int, n: Int, x: Float): Float {
  if (i >= n) { x } else { walk(i + 1, n, x * 0.5 + 1.0) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Environment: host.env, Stdout: host.stdout };
  let n = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  io.println(ctx, "${walk(0, n, 0.0) == 2.0}").mapErr(fn(_e) => "stdout")
}
"#;

/// **An `Int` and a `Float` in registers of the same number each take their
/// next value there.** Each file numbers its registers from zero, so the two
/// both had the first, and the copy-and-patch backend took the `Int`'s next
/// value for a write over the `Float`, and kept it in a slot of its own. In
/// instructions a step on copy-and-patch: 14.0 on macOS, now 12.0. The bound
/// is 13.0, halfway, many times the noise of a difference of 30 million
/// steps, which is under 0.001 a step.
#[test]
fn an_int_and_a_float_in_registers_of_one_number_each_take_their_next_value() {
    let (fewer, more) = READ_AFTER_STEPS;
    let steps = more - fewer;
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("loop-shared-number-steps", SHARED_NUMBER);
        let n = crate::collection_costs::steps_cost(backend, &binary, READ_AFTER_STEPS, |_| {
            String::from("true\n")
        });
        // In tenths of an instruction a step.
        let tenths = n.map(|n| n * 10 / steps);
        eprintln!("{backend}: {tenths:?} tenths of an instruction a step");
        if backend == "stencil" {
            if let Some(tenths) = tenths {
                assert!(
                    tenths < SHARED_NUMBER_BOUND_TENTHS,
                    "{backend}: {tenths} tenths of an instruction a step"
                );
            }
        }
    }
}

/// See [`an_int_and_a_float_in_registers_of_one_number_each_take_their_next_value`].
const SHARED_NUMBER_BOUND_TENTHS: u64 = 130;

/// **A loop that calls the runtime inside one instruction keeps its
/// variables**: a record of a recursive type built each round, whose field of
/// its own type is put behind a pointer the runtime allocates; a variant of a
/// recursive enum built the same way; and a 128-bit divide and remainder,
/// which the runtime works out. The loop's `Int`s are read after each.
#[test]
fn a_loop_whose_step_calls_the_runtime_keeps_its_variables() {
    let test = r#"
from "core/testing/assert" import * as assert;

struct Node { v: Int, next: Option<Node> }
enum Chain { End, Link(Int, Chain) }

fn nodes(i: Int, n: Int, acc: Option<Node>): Option<Node> {
    if (i == n) { acc } else { nodes(i + 1, n, .Some(Node { v: i * 3, next: acc })) }
}

fn nsum(o: Option<Node>, acc: Int): Int {
    match (o) {
        .Some(x) => nsum(x.next, acc + x.v),
        .None => acc,
    }
}

fn links(i: Int, n: Int, acc: Chain): Chain {
    if (i == n) { acc } else { links(i + 1, n, .Link(i * 5, acc)) }
}

fn lsum(c: Chain, acc: Int): Int {
    match (c) {
        .Link(k, rest) => lsum(rest, acc + k),
        .End => acc,
    }
}

fn wide(i: Int, n: Int, b: I128, k: I128, acc: I128): I128 {
    if (i == n) { acc } else { wide(i + 1, n, b, k + 1, acc + b / k + b % k) }
}

test "a record boxing a field" {
    assert.equal(nsum(nodes(0, 100, .None), 0), 14850);
}

test "a variant boxing a field" {
    assert.equal(lsum(links(0, 100, .End), 0), 24750);
}

test "a 128-bit divide and remainder" {
    let want: I128 = 4499205338329425058049;
    assert.equal(wide(0, 50, 1000000000000000000000, 1, 0), want);
}
"#;
    crate::odd_sizes::passes("loop-runtime-calls", test, 3);
}

/// **A value held in a register across a closure that captures survives
/// it**: the closure's environment is a block the runtime allocates, so the
/// product computed before it and read after it has to be somewhere the call
/// leaves alone.
#[test]
fn a_value_computed_before_a_capturing_closure_is_read_after_it() {
    let test = r#"
from "core/testing/assert" import * as assert;

fn apply(f: fn(Int) => Int, x: Int, k: Int): Int {
    if (k == 0) { x } else { apply(f, f(x), k - 1) }
}

fn step(i: Int): Int {
    let a = i * 7;
    let f = fn(x: Int) => x + i;
    let b = a + 1;
    apply(f, b, 1)
}

fn steps(i: Int, n: Int, acc: Int): Int {
    if (i == n) { acc } else { steps(i + 1, n, acc + step(i)) }
}

test "a capturing closure" {
    assert.equal(step(5), 41);
    assert.equal(steps(0, 10, 0), 370);
}
"#;
    crate::odd_sizes::passes("loop-closure-env", test, 1);
}

/// **A loop reads and writes elements of every width at an index it keeps in
/// a register**: lists of 8-, 16- and 32-bit integers, `Float`s, `Bool`s and
/// records of 3, 12, 16, 24 and 72 bytes, each walked by a loop of the
/// program's own, and filtered, mapped and sorted by loops that read and write
/// their elements at a loop's index.
#[test]
fn a_loop_indexes_elements_of_every_width_from_a_register() {
    let test = r#"
from "core/list" import * as list;
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };

struct B3 { a: I8, b: Bool, c: I8 }
struct W12 { k: Int, j: I32 }
struct P { x: Int, y: Int }
struct T { x: Int, y: Int, z: Int }
struct N { a: T, b: T, c: T }

fn next(acc: Int, x: Int): Int {
    (acc * 31 + x + 3000000) % 1000003
}

fn bytes(xs: [I8], i: Int, acc: Int): Int {
    match (xs.get(i)) { .Some(x) => bytes(xs, i + 1, next(acc, x.toI64())), .None => acc }
}

fn shorts(xs: [I16], i: Int, acc: Int): Int {
    match (xs.get(i)) { .Some(x) => shorts(xs, i + 1, next(acc, x.toI64())), .None => acc }
}

fn words(xs: [I32], i: Int, acc: Int): Int {
    match (xs.get(i)) { .Some(x) => words(xs, i + 1, next(acc, x.toI64())), .None => acc }
}

fn floats(xs: [Float], i: Int, acc: Float): Float {
    match (xs.get(i)) { .Some(x) => floats(xs, i + 1, acc * 0.5 + x), .None => acc }
}

fn bools(xs: [Bool], i: Int, acc: Int): Int {
    match (xs.get(i)) { .Some(x) => bools(xs, i + 1, if (x) { acc * 2 + 1 } else { acc * 2 }), .None => acc }
}

fn threes(xs: [B3], i: Int, acc: Int): Int {
    match (xs.get(i)) {
        .Some(r) => {
            let b = if (r.b) { 1 } else { 0 };
            threes(xs, i + 1, next(acc, r.a.toI64() - r.c.toI64() + b))
        },
        .None => acc,
    }
}

fn twelves(xs: [W12], i: Int, acc: Int): Int {
    match (xs.get(i)) { .Some(r) => twelves(xs, i + 1, next(acc, r.k - r.j.toI64())), .None => acc }
}

fn pairs(xs: [P], i: Int, acc: Int): Int {
    match (xs.get(i)) { .Some(p) => pairs(xs, i + 1, next(acc, p.x - p.y)), .None => acc }
}

fn triples(xs: [T], i: Int, acc: Int): Int {
    match (xs.get(i)) { .Some(t) => triples(xs, i + 1, next(acc, t.x - t.y + t.z)), .None => acc }
}

fn nines(xs: [N], i: Int, acc: Int): Int {
    match (xs.get(i)) { .Some(n) => nines(xs, i + 1, next(acc, n.a.x - n.b.y + n.c.z)), .None => acc }
}

test "every width" {
    let ctx = context { Allocator: alloc() };
    let ks = list.range(ctx, 0, 40).map(ctx, fn(i) => (i * 37) % 41 - 20);
    let i8s: [I8] = ks.map(ctx, fn(k) => (k * 6).toI8().withDefault(0)).filter(ctx, fn(x) => x != 0).sort(ctx);
    let i16s: [I16] = ks.map(ctx, fn(k) => (k * 1500).toI16().withDefault(0)).filter(ctx, fn(x) => x != 0).sort(ctx);
    let i32s: [I32] = ks.map(ctx, fn(k) => (k * 100000).toI32().withDefault(0)).filter(ctx, fn(x) => x != 0).sort(ctx);
    let fs: [Float] = ks.map(ctx, fn(k) => k.toF64() * 0.25).filter(ctx, fn(x) => x != 0.0).sort(ctx);
    let bs: [Bool] = ks.map(ctx, fn(k) => k % 3 == 0);
    let b3s = ks
        .map(ctx, fn(k) => B3 { a: k.toI8().withDefault(0), b: k > 0, c: (k * 2).toI8().withDefault(0) })
        .filter(ctx, fn(r) => r.a != 0)
        .sortBy(ctx, fn(p, q) => p.a.compare(q.a));
    let w12s = ks
        .map(ctx, fn(k) => W12 { k: k * 9, j: k.toI32().withDefault(0) })
        .filter(ctx, fn(r) => r.k != 0)
        .sortBy(ctx, fn(p, q) => p.k.compare(q.k));
    let ps = ks
        .map(ctx, fn(k) => P { x: k, y: k * k })
        .filter(ctx, fn(p) => p.x % 2 == 0)
        .sortBy(ctx, fn(p, q) => p.x.compare(q.x));
    let ts = ks
        .map(ctx, fn(k) => T { x: k, y: k * 3, z: 1 - k })
        .filter(ctx, fn(t) => t.x > -10)
        .sortBy(ctx, fn(p, q) => q.x.compare(p.x));
    let ns = ks
        .map(ctx, fn(k) => N { a: T { x: k, y: 0, z: 0 }, b: T { x: 0, y: k * 2, z: 0 }, c: T { x: 0, y: 0, z: 5 } })
        .filter(ctx, fn(n) => n.a.x < 10)
        .sortBy(ctx, fn(p, q) => p.a.x.compare(q.a.x));
    assert.equal(bytes(i8s, 0, 0), BYTES);
    assert.equal(shorts(i16s, 0, 0), SHORTS);
    assert.equal(words(i32s, 0, 0), WORDS);
    assert.equal(floats(fs, 0, 0.0), FLOATS);
    assert.equal(bools(bs, 0, 0), BOOLS);
    assert.equal(threes(b3s, 0, 0), THREES);
    assert.equal(twelves(w12s, 0, 0), TWELVES);
    assert.equal(pairs(ps, 0, 0), PAIRS);
    assert.equal(triples(ts, 0, 0), TRIPLES);
    assert.equal(nines(ns, 0, 0), NINES);
}
"#;
    let ks: Vec<i64> = (0..40).map(|i| (i * 37) % 41 - 20).collect();
    let fold = |xs: &[i64]| {
        xs.iter()
            .fold(0, |acc, x| (acc * 31 + x + 3_000_000) % 1_000_003)
    };
    // The keys picked by `keep`, ordered by `by`.
    let picked = |keep: fn(i64) -> bool, by: fn(&i64) -> i64| {
        let mut xs: Vec<i64> = ks.iter().copied().filter(|k| keep(*k)).collect();
        xs.sort_by_key(by);
        xs
    };
    let nonzero = picked(|k| k != 0, |k| *k);
    let times = |m: i64| fold(&nonzero.iter().map(|k| k * m).collect::<Vec<_>>());
    let floats = nonzero
        .iter()
        .fold(0.0, |acc, k| acc * 0.5 + *k as f64 * 0.25);
    let bools = ks.iter().fold(0, |acc, k| acc * 2 + i64::from(k % 3 == 0));
    let mapped = |xs: Vec<i64>, f: fn(i64) -> i64| fold(&xs.into_iter().map(f).collect::<Vec<_>>());
    let answers = [
        ("BYTES", times(6).to_string()),
        ("SHORTS", times(1500).to_string()),
        ("WORDS", times(100_000).to_string()),
        ("FLOATS", format!("{floats:?}")),
        ("BOOLS", bools.to_string()),
        (
            "THREES",
            mapped(nonzero.clone(), |k| -k + i64::from(k > 0)).to_string(),
        ),
        ("TWELVES", mapped(nonzero.clone(), |k| 8 * k).to_string()),
        (
            "PAIRS",
            mapped(picked(|k| k % 2 == 0, |k| *k), |k| k - k * k).to_string(),
        ),
        (
            "TRIPLES",
            mapped(picked(|k| k > -10, |k| -k), |k| 1 - 3 * k).to_string(),
        ),
        (
            "NINES",
            mapped(picked(|k| k < 10, |k| *k), |k| 5 - k).to_string(),
        ),
    ];
    let test = answers
        .iter()
        .fold(test.to_string(), |t, (k, v)| t.replace(k, v));
    crate::odd_sizes::passes("loop-element-widths", &test, 1);
}

/// `main` takes a count `n` and runs a loop over a list of 1,000 two-field
/// records `n / 1000` times, each step reading one at the loop's index, then
/// prints what they add up to.
const RECORD_INDEX: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct P { x: Int, y: Int }

fn sweep(xs: [P], i: Int, acc: Int): Int {
  match (xs.get(i)) { .Some(p) => sweep(xs, i + 1, acc + p.x - p.y), .None => acc }
}

fn rounds(xs: [P], k: Int, acc: Int): Int {
  if (k == 0) { acc } else { rounds(xs, k - 1, acc + sweep(xs, 0, 0)) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let n = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let xs = list.range(ctx, 0, 1000).map(ctx, fn(k) => P { x: k * 3, y: k });
  io.println(ctx, "${rounds(xs, n / 1000, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`RECORD_INDEX`] prints after `n` steps.
fn record_index_answer(n: u64) -> String {
    format!("{}\n", n / 1000 * 999_000)
}

/// **A loop reads a record element at an index it keeps in a register.** The
/// copy-and-patch backend kept the index of any element but an `Int` in its
/// frame slot, so the loop wrote it there each step to read the element. Now
/// the element's copy reads the index from the register. In instructions a
/// step on copy-and-patch: 22.0 on macOS, now 19.0. The bound is 20.5,
/// halfway, many times the noise of a difference of 30 million steps, which
/// is under 0.001 a step.
///
/// Integer overflow checks (SPEC 6.2) raised it to 22.0, one instruction for each check
/// the loop requires, and the bound to 22.1.
#[test]
fn a_loop_reads_a_record_element_at_an_index_in_a_register() {
    let (fewer, more) = READ_AFTER_STEPS;
    let steps = more - fewer;
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("loop-record-index-steps", RECORD_INDEX);
        let n = crate::collection_costs::steps_cost(
            backend,
            &binary,
            READ_AFTER_STEPS,
            record_index_answer,
        );
        // In tenths of an instruction a step.
        let tenths = n.map(|n| n * 10 / steps);
        eprintln!("{backend}: {tenths:?} tenths of an instruction a step");
        if backend == "stencil" {
            if let Some(tenths) = tenths {
                assert!(
                    tenths < RECORD_INDEX_BOUND_TENTHS,
                    "{backend}: {tenths} tenths of an instruction a step"
                );
            }
        }
    }
}

/// See [`a_loop_reads_a_record_element_at_an_index_in_a_register`].
const RECORD_INDEX_BOUND_TENTHS: u64 = 221;

/// The texts [`a_loop_that_asks_lengths_keeps_its_variables`] walks: ASCII,
/// whose length is read straight out of the text, and text with accents, CJK
/// and emoji, shorter and longer than a word, whose scalars are counted.
const TEXTS: [&str; 10] = [
    "héllo",
    "ünïcödé text with ✓ marks, 日本語 and 🎉 at the end",
    "a longer line of plain ascii text",
    "abc",
    "日本語",
    "",
    "naïve café",
    "x",
    "🎉🎉",
    "plain ascii",
];

/// **A loop that asks each text's length keeps its variables**: an `Int`
/// index and total and a `Float`, read after each length of ASCII and
/// non-ASCII text, whose scalars are counted.
#[test]
fn a_loop_that_asks_lengths_keeps_its_variables() {
    let list = TEXTS.map(|t| format!("\"{t}\"")).join(", ");
    let test = r#"
from "core/testing/assert" import * as assert;

fn total(xs: [Str], i: Int, acc: Int, x: Float): Float {
    match (xs.get(i)) {
        .Some(s) => total(xs, i + 1, acc + s.length() * (i + 1), x * 0.5 + s.length().toF64()),
        .None => acc.toF64() + x,
    }
}

fn longest(xs: [Str], i: Int, best: Int, at: Int): Int {
    match (xs.get(i)) {
        .Some(s) => if (s.length() > best) { longest(xs, i + 1, s.length(), i) } else { longest(xs, i + 1, best, at) },
        .None => best * 100 + at,
    }
}

test "lengths" {
    let xs = [TEXTS];
    assert.equal(total(xs, 0, 0, 0.0), TOTAL);
    assert.equal(longest(xs, 0, -1, -1), LONGEST);
}
"#;
    let lengths: Vec<i64> = TEXTS.iter().map(|t| t.chars().count() as i64).collect();
    let (acc, x) = lengths
        .iter()
        .enumerate()
        .fold((0, 0.0), |(acc, x), (i, n)| {
            (acc + n * (i as i64 + 1), x * 0.5 + *n as f64)
        });
    let total = acc as f64 + x;
    let (best, at) =
        lengths.iter().enumerate().fold(
            (-1, -1),
            |(b, a), (i, n)| if *n > b { (*n, i as i64) } else { (b, a) },
        );
    let test = test
        .replace("TEXTS", &list)
        .replace("TOTAL", &format!("{total:?}"))
        .replace("LONGEST", &(best * 100 + at).to_string());
    crate::odd_sizes::passes("loop-text-lengths", &test, 1);
}

/// `main` takes a count `n` and runs a loop over a list of 1,000 ASCII texts
/// `n / 1000` times, each step adding one's length, then prints the total.
const TEXT_LENGTHS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn sweep(xs: [Str], i: Int, acc: Int): Int {
  match (xs.get(i)) { .Some(s) => sweep(xs, i + 1, acc + s.length()), .None => acc }
}

fn rounds(xs: [Str], k: Int, acc: Int): Int {
  if (k == 0) { acc } else { rounds(xs, k - 1, acc + sweep(xs, 0, 0)) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let n = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let xs = list.range(ctx, 0, 1000).map(ctx, fn(k) => if (k % 2 == 0) { "ab" } else { "xyz" });
  io.println(ctx, "${rounds(xs, n / 1000, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`TEXT_LENGTHS`] prints after `n` steps: each round, 500 texts of two
/// bytes and 500 of three.
fn text_lengths_answer(n: u64) -> String {
    format!("{}\n", n / 1000 * 2500)
}

/// **A loop that asks a text's length keeps its variables in registers.** The
/// copy-and-patch backend took the length's runtime call, made only for
/// non-ASCII text, for one that clobbers every register, so the loop kept its
/// variables in their frame slots. Now the length counts the scalars itself
/// and passes the registers through. In instructions a step on
/// copy-and-patch: 32.0 on macOS, now 25.0. The bound is 28.5, halfway, many
/// times the noise of a difference of 30 million steps, which is under 0.001
/// a step.
#[test]
fn a_loop_that_asks_a_texts_length_keeps_its_variables_in_registers() {
    let (fewer, more) = READ_AFTER_STEPS;
    let steps = more - fewer;
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("loop-text-length-steps", TEXT_LENGTHS);
        let n = crate::collection_costs::steps_cost(
            backend,
            &binary,
            READ_AFTER_STEPS,
            text_lengths_answer,
        );
        // In tenths of an instruction a step.
        let tenths = n.map(|n| n * 10 / steps);
        eprintln!("{backend}: {tenths:?} tenths of an instruction a step");
        if backend == "stencil" {
            if let Some(tenths) = tenths {
                assert!(
                    tenths < TEXT_LENGTHS_BOUND_TENTHS,
                    "{backend}: {tenths} tenths of an instruction a step"
                );
            }
        }
    }
}

/// See [`a_loop_that_asks_a_texts_length_keeps_its_variables_in_registers`].
const TEXT_LENGTHS_BOUND_TENTHS: u64 = 285;

/// **A loop that chooses its next value at a join reads the right one**: a
/// filter of records holding a text, counts and float totals chosen by an `if` and handed straight back,
/// a join that reads the old value too, one that swaps two variables, one
/// that hands the old value on both ways, one whose choice is read twice, and
/// one choosing a value read out of a list.
#[test]
fn a_loop_choosing_its_next_value_at_a_join_reads_the_right_one() {
    let test = r#"
from "core/list" import * as list;
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };

fn count(xs: [Int], i: Int, k: Int): Int {
    match (xs.get(i)) {
        .Some(x) => count(xs, i + 1, if (x % 3 != 0) { k + 1 } else { k }),
        .None => k,
    }
}

fn both(xs: [Int], i: Int, k: Int): Int {
    match (xs.get(i)) {
        .Some(x) => both(xs, i + 1, if (x % 2 == 0) { k + x } else { k * 3 % 1000003 }),
        .None => k,
    }
}

fn floats(xs: [Int], i: Int, t: Float): Float {
    match (xs.get(i)) {
        .Some(x) => floats(xs, i + 1, if (x % 5 == 1) { t * 0.5 + x.toF64() } else { t }),
        .None => t,
    }
}

fn reread(xs: [Int], i: Int, k: Int): Int {
    match (xs.get(i)) {
        .Some(x) => {
            let j = if (x % 3 == 0) { k + 1 } else { k };
            reread(xs, i + 1, (j + k) % 1000003)
        },
        .None => k,
    }
}

fn swap(xs: [Int], i: Int, a: Int, b: Int): Int {
    match (xs.get(i)) {
        .Some(x) => swap(xs, i + 1, if (x % 2 == 0) { b + 1 } else { b }, a),
        .None => a * 1000 + b,
    }
}

fn twice(xs: [Int], i: Int, k: Int, acc: Int): Int {
    match (xs.get(i)) {
        .Some(x) => {
            let j = if (x % 3 == 0) { k + 1 } else { k };
            twice(xs, i + 1, j, acc + j)
        },
        .None => acc,
    }
}

fn reset(xs: [Int], i: Int, k: Int): Int {
    match (xs.get(i)) {
        .Some(x) => reset(xs, i + 1, match (xs.get(x)) { .Some(y) => y, .None => k + x }),
        .None => k,
    }
}

fn same(xs: [Int], i: Int, k: Int): Int {
    match (xs.get(i)) {
        .Some(x) => same(xs, i + 1, if (x > 100) { k } else { k }),
        .None => k + i,
    }
}

struct P { x: Int, name: Str }

test "joins" {
    let ctx = context { Allocator: alloc() };
    let xs = list.range(ctx, 0, 300).map(ctx, fn(i) => (i * 7919) % 307);
    let ps = xs.map(ctx, fn(x) => P { x: x, name: if (x % 2 == 0) { "even" } else { "odd" } });
    let kept = ps.filter(ctx, fn(p) => p.x % 3 != 0);
    assert.equal(kept.length(), KEPT);
    assert.equal(kept.get(0).map(fn(p) => p.x).withDefault(-1), HEAD);
    assert.equal(kept.get(KEPT - 1).map(fn(p) => p.x).withDefault(-1), TAIL);
    assert.equal(kept.get(KEPT - 1).map(fn(p) => p.name).withDefault(""), LAST_NAME);
    assert.equal(count(xs, 0, 0), KEPT);
    assert.equal(both(xs, 0, 1), BOTH);
    assert.equal(floats(xs, 0, 0.0), FLOATS);
    assert.equal(reread(xs, 0, 0), REREAD);
    assert.equal(swap(xs, 0, 0, 0), SWAP);
    assert.equal(same(xs, 0, 7), 307);
    assert.equal(twice(xs, 0, 0, 0), TWICE);
    assert.equal(reset(xs, 0, 0), RESET);
}
"#;
    let xs: Vec<i64> = (0..300).map(|i| (i * 7919) % 307).collect();
    let kept: Vec<i64> = xs.iter().copied().filter(|x| x % 3 != 0).collect();
    let both = xs.iter().fold(
        1i64,
        |k, x| if x % 2 == 0 { k + x } else { k * 3 % 1_000_003 },
    );
    let floats = xs.iter().fold(
        0.0f64,
        |t, x| {
            if x % 5 == 1 {
                t * 0.5 + *x as f64
            } else {
                t
            }
        },
    );
    let reread = xs.iter().fold(0i64, |k, x| {
        let j = if x % 3 == 0 { k + 1 } else { k };
        (j + k) % 1_000_003
    });
    let (a, b) = xs.iter().fold((0i64, 0i64), |(a, b), x| {
        (if x % 2 == 0 { b + 1 } else { b }, a)
    });
    let (_, twice) = xs.iter().fold((0i64, 0i64), |(k, acc), x| {
        let j = if x % 3 == 0 { k + 1 } else { k };
        (j, acc + j)
    });
    let reset = xs.iter().fold(0i64, |k, x| match xs.get(*x as usize) {
        Some(y) => *y,
        None => k + x,
    });
    let test = test
        .replace("KEPT", &kept.len().to_string())
        .replace("HEAD", &kept[0].to_string())
        .replace("TAIL", &kept[kept.len() - 1].to_string())
        .replace(
            "LAST_NAME",
            if kept[kept.len() - 1] % 2 == 0 {
                "\"even\""
            } else {
                "\"odd\""
            },
        )
        .replace("BOTH", &both.to_string())
        .replace("FLOATS", &format!("{floats:?}"))
        .replace("REREAD", &reread.to_string())
        .replace("SWAP", &(a * 1000 + b).to_string())
        .replace("TWICE", &twice.to_string())
        .replace("RESET", &reset.to_string());
    crate::odd_sizes::passes("loop-join-values", &test, 1);
}

/// `main` takes a count `n` and filters a list of 1,000 records holding a
/// text `n / 1000` times, then prints how many it kept and the last one's
/// number, added up over the rounds.
const FILTER_STEPS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct P { x: Int, name: Str }

fn rounds<C: Allocator>(ctx: C, ps: [P], k: Int, acc: Int): Int {
  if (k == 0) {
    acc
  } else {
    let kept = ps.filter(ctx, fn(p) => p.x % 3 != 0);
    rounds(ctx, ps, k - 1, acc + kept.length() + kept.last().map(fn(p) => p.x).withDefault(0))
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let n = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let ps = list.range(ctx, 0, 1000).map(ctx, fn(i) => P { x: i, name: if (i % 2 == 0) { "even" } else { "odd" } });
  io.println(ctx, "${rounds(ctx, ps, n / 1000, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`FILTER_STEPS`] prints after `n` steps: 666 kept a round, the last
/// of them 998.
fn filter_steps_answer(n: u64) -> String {
    format!("{}\n", n / 1000 * (666 + 998))
}

/// **A filter keeps the count of what it kept in a register.** The
/// copy-and-patch backend kept the count a `filter` chooses at its join in a
/// frame slot, so each step stored it there and loaded it back. Now the join
/// takes the count's own register. In instructions a step on copy-and-patch:
/// 40.5 on macOS, now 38.8. The bound is 39.7, halfway, many times the
/// noise of a difference of 30 million steps, which is under 0.001 a step.
#[test]
fn a_filter_keeps_its_count_in_a_register() {
    let (fewer, more) = READ_AFTER_STEPS;
    let steps = more - fewer;
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("loop-filter-steps", FILTER_STEPS);
        let n = crate::collection_costs::steps_cost(
            backend,
            &binary,
            READ_AFTER_STEPS,
            filter_steps_answer,
        );
        // In tenths of an instruction a step.
        let tenths = n.map(|n| n * 10 / steps);
        eprintln!("{backend}: {tenths:?} tenths of an instruction a step");
        if backend == "stencil" {
            if let Some(tenths) = tenths {
                assert!(
                    tenths < FILTER_BOUND_TENTHS,
                    "{backend}: {tenths} tenths of an instruction a step"
                );
            }
        }
    }
}

/// See [`a_filter_keeps_its_count_in_a_register`].
const FILTER_BOUND_TENTHS: u64 = 397;
