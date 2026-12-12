//! What a value taken apart, handed on, or read by a guard owes, natively, on
//! every native backend this toolchain has built in.
//!
//! A tuple or record taken apart by a pattern, or a list a fold's step hands to
//! the function that grows it: when nothing reads the whole again, the push
//! must find the list's count at one and grow it in place (MEMORY.md §5.3). A
//! match arm whose guard reads a heap value it bound and then fails must leave
//! that value for the arm the match falls through to.
//! A match that rebuilds a value nothing reads again allocates nothing new,
//! and gives back the old value's hold on the payloads it moved.
//!
//! The work is counted rather than timed, through the allocation probe: a push
//! that copies allocates a block per push, and one that grows in place
//! allocates a block per doubling. Every row runs under the heap check.

use crate::shared::{probed, ran_checked, Ran};

/// One program on every backend, under the heap check.
fn run_each(name: &str, source: &str) -> Vec<(&'static str, Ran)> {
    crate::e2e::probed_backends()
        .into_iter()
        .map(|(backend, build)| (backend, ran_checked(&build(name, source))))
        .collect()
}

/// Two thousand pushes each through a tuple taken apart by `let`, by `match`,
/// and a record taken apart by `let`, both driven by a fold and by recursion
/// (buri-lang/buri#236). The whole is never read after the pattern, so each
/// push finds its list unique.
///
/// The strings pushed are literals, which allocate nothing, so every block
/// counted is a list block.
#[test]
fn a_list_taken_out_of_a_dying_tuple_by_a_pattern_grows_in_place() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;

struct Acc { n: Int, items: [Str] }

fn step<C: Allocator>(ctx: C, acc: (Int, [Str]), _i: Int): (Int, [Str]) {
  let (n, items) = acc;
  (n + 1, items.push(ctx, "t"))
}

fn matched<C: Allocator>(ctx: C, acc: (Int, [Str]), _i: Int): (Int, [Str]) {
  match (acc) {
    (n, items) => (n + 1, items.push(ctx, "m")),
  }
}

fn record<C: Allocator>(ctx: C, acc: Acc, _i: Int): Acc {
  let Acc { n, items } = acc;
  Acc { n: n + 1, items: items.push(ctx, "r") }
}

fn folded<C: Allocator>(ctx: C, count: Int): Int {
  let (_n, items) = list.range(ctx, 0, count).foldCtx(ctx, fn(c, acc, i) => step(c, acc, i), (0, list.empty<Str>()));
  items.length()
}

fn recursed<C: Allocator>(ctx: C, acc: (Int, [Str]), left: Int): Int {
  if (left == 0) { acc.1.length() } else { recursed(ctx, step(ctx, acc, left), left - 1) }
}

fn byMatch<C: Allocator>(ctx: C, acc: (Int, [Str]), left: Int): Int {
  if (left == 0) { acc.1.length() } else { byMatch(ctx, matched(ctx, acc, left), left - 1) }
}

fn byRecord<C: Allocator>(ctx: C, acc: Acc, left: Int): Int {
  if (left == 0) { acc.items.length() } else { byRecord(ctx, record(ctx, acc, left), left - 1) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let a = folded(ctx, 2000);
  let b = recursed(ctx, (0, list.empty<Str>()), 2000);
  let c = byMatch(ctx, (0, list.empty<Str>()), 2000);
  let d = byRecord(ctx, Acc { n: 0, items: list.empty<Str>() }, 2000);
  let _ = io.println(host.stdout, "${a} ${b} ${c} ${d}").ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("pattern-push-loop", source) {
        assert_eq!(r.stdout, "2000 2000 2000 2000\n", "{backend}: {}", r.stderr);
        let (blocks, live) = probed(&r.stderr);
        assert!(
            blocks < 150,
            "{backend}: eight thousand pushes through taken-apart tuples and records allocated \
             {blocks} blocks: every push copied its list"
        );
        assert_eq!(
            live, 0,
            "{backend}: {blocks} blocks allocated and {live} still live at exit"
        );
    }
}

/// Two thousand pushes by a function a fold's step hands its list accumulator
/// to (buri-lang/buri#237). The step never reads the list again, so each push
/// finds it unique.
#[test]
fn a_list_a_fold_step_hands_to_a_function_grows_in_place() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;

fn addOne<C: Allocator>(ctx: C, items: [Str]): [Str] {
  items.push(ctx, "item")
}

fn viaCall<C: Allocator>(ctx: C, count: Int): Int {
  list.range(ctx, 0, count).foldCtx(ctx, fn(c, items, _i) => addOne(c, items), list.empty<Str>()).length()
}

export fn main(host: NativeHost): Result<(), Str> {
  let _ = io.println(host.stdout, "${viaCall(host.alloc, 2000)}").ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("fold-step-hands-list", source) {
        assert_eq!(r.stdout, "2000\n", "{backend}: {}", r.stderr);
        let (blocks, live) = probed(&r.stderr);
        assert!(
            blocks < 60,
            "{backend}: two thousand pushes allocated {blocks} blocks: the fold's step kept a \
             second reference to the list it handed on, so every push copied it"
        );
        assert_eq!(
            live, 0,
            "{backend}: {blocks} blocks allocated and {live} still live at exit"
        );
    }
}

/// Two thousand pushes by a function too large to inline, handed the list a
/// step took out of its tuple or record accumulator with a destructuring
/// `let`. The function may hand the list back untouched, so it owns it; the
/// step must give it the accumulator's count rather than a second one, or every
/// push copies. Found by the growth generator, seed `0x67726f777468`, case 147.
#[test]
fn a_list_a_let_took_apart_and_handed_to_an_owning_function_grows_in_place() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;

struct Acc { n: Int, items: [Int] }

fn put<C: Allocator>(ctx: C, items: [Int], k: Int): [Int] {
  if (k < 0) { items } else { items.push(ctx, k) }
}

fn tupled<C: Allocator>(ctx: C, acc: (Int, [Int]), i: Int): (Int, [Int]) {
  let (n, items) = acc;
  (n + 1, if (i % 2 == 0) { put(ctx, items, i) } else { put(ctx, items, i + 1) })
}

fn recorded<C: Allocator>(ctx: C, acc: Acc, i: Int): Acc {
  let Acc { n, items } = acc;
  Acc { n: n + 1, items: if (i % 2 == 0) { put(ctx, items, i) } else { put(ctx, items, i + 1) } }
}

fn byTuple<C: Allocator>(ctx: C, count: Int): Int {
  list.range(ctx, 0, count).foldCtx(ctx, fn(c, acc, i) => tupled(c, acc, i), (0, list.empty<Int>())).1.length()
}

fn byRecord<C: Allocator>(ctx: C, acc: Acc, left: Int): Int {
  if (left == 0) { acc.items.length() } else { byRecord(ctx, recorded(ctx, acc, left), left - 1) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let a = byTuple(ctx, 2000);
  let b = byRecord(ctx, Acc { n: 0, items: list.empty<Int>() }, 2000);
  let _ = io.println(host.stdout, "${a} ${b}").ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("let-apart-owning-call", source) {
        assert_eq!(r.stdout, "2000 2000\n", "{backend}: {}", r.stderr);
        let (blocks, live) = probed(&r.stderr);
        assert!(
            blocks < 80,
            "{backend}: four thousand pushes allocated {blocks} blocks: the step kept a count on \
             the accumulator while the function it handed the list to pushed, so every push copied"
        );
        assert_eq!(
            live, 0,
            "{backend}: {blocks} blocks allocated and {live} still live at exit"
        );
    }
}

/// Two thousand pushes by a one-line function a fold's step hands the list in
/// its tuple accumulator to, as `acc.1`. The inliner pastes the function in
/// and binds its parameter with a `let`; the step was lent its accumulator, so
/// the name needs no count of its own, and with one the push copied. Found by
/// the growth generator, seed `0x67726f777468`, case 289.
#[test]
fn a_list_read_out_of_a_lent_tuple_into_an_inlined_function_grows_in_place() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;

fn add<C: Allocator>(ctx: C, items: [Int], k: Int): [Int] { items.push(ctx, k) }

fn step<C: Allocator>(ctx: C, acc: (Int, [Int]), i: Int): (Int, [Int]) {
  (acc.0 + 1, add(ctx, acc.1, i))
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let acc = list.range(ctx, 0, 2000).foldCtx(ctx, fn(c, acc, i) => step(c, acc, i), (0, list.empty<Int>()));
  let _ = io.println(host.stdout, "${acc.0} ${acc.1.length()}").ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("inlined-tuple-field", source) {
        assert_eq!(r.stdout, "2000 2000\n", "{backend}: {}", r.stderr);
        let (blocks, live) = probed(&r.stderr);
        assert!(
            blocks < 40,
            "{backend}: two thousand pushes allocated {blocks} blocks: the inlined function's \
             parameter took a count of its own on the lent list, so every push copied it"
        );
        assert_eq!(
            live, 0,
            "{backend}: {blocks} blocks allocated and {live} still live at exit"
        );
    }
}

/// The same, from a step that can fail, with the list named by a `let` first
/// and the name handed on: the inliner binds the function's parameter to the
/// name in a block inside, so forwarding the outer name has to reach the inner
/// `let` too. Found by the growth generator, seed `0x67726f777468`, case 184.
#[test]
fn a_list_named_and_then_handed_to_an_inlined_function_grows_in_place() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;

fn add<C: Allocator>(ctx: C, items: [Int], k: Int): [Int] { items.push(ctx, k) }

fn gate(i: Int): Result<Int, Str> {
  if (i < 0) { .Err("negative") } else { .Ok(i % 5) }
}

fn step<C: Allocator>(ctx: C, acc: (Int, [Int]), i: Int): Result<(Int, [Int]), Str> {
  let q = gate(i)?;
  let held = acc.1;
  .Ok((acc.0 + 1, add(ctx, held, i + q)))
}

fn run<C: Allocator>(ctx: C, acc: (Int, [Int]), count: Int): Result<(Int, [Int]), Str> {
  if (count == 0) { .Ok(acc) } else { step(ctx, run(ctx, acc, count - 1)?, count - 1) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let acc = run(host.alloc, (0, list.empty<Int>()), 2000)?;
  let _ = io.println(host.stdout, "${acc.0} ${acc.1.length()}").ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("named-inlined-tuple-field", source) {
        assert_eq!(r.stdout, "2000 2000\n", "{backend}: {}", r.stderr);
        let (blocks, live) = probed(&r.stderr);
        assert!(
            blocks < 40,
            "{backend}: two thousand pushes allocated {blocks} blocks: the inlined function's \
             parameter took a count of its own on the list, so every push copied it"
        );
        assert_eq!(
            live, 0,
            "{backend}: {blocks} blocks allocated and {live} still live at exit"
        );
    }
}

/// Two thousand steps that each push two elements onto the list a fold lends
/// them, as a chain, through a `let`, and out of a tuple. The first push grows the
/// list in place, so its answer is a second count on the block the fold still
/// holds; the step has to take the list for the second push to find it unique.
/// Found by the growth generator, seed `0x67726f777468`, case 309, and
/// exploring seed 5, case 302.
#[test]
fn a_list_a_fold_step_pushes_twice_grows_in_place() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;

fn chained<C: Allocator>(ctx: C, count: Int): Int {
  list.range(ctx, 0, count).foldCtx(ctx, fn(c, acc: [Int], i) => acc.push(c, i).push(c, i + 1), list.empty<Int>()).length()
}

fn named<C: Allocator>(ctx: C, count: Int): Int {
  list.range(ctx, 0, count).foldCtx(ctx, fn(c, acc: [Int], i) => {
    let once = acc.push(c, i);
    once.push(c, i + 1)
  }, list.empty<Int>()).length()
}

fn tupled<C: Allocator>(ctx: C, count: Int): Int {
  list.range(ctx, 0, count).foldCtx(ctx, fn(c, acc: (Int, [Int]), i) => (acc.0 + 1, acc.1.push(c, i).push(c, i + 1)), (0, list.empty<Int>())).1.length()
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let _ = io.println(host.stdout, "${chained(ctx, 2000)} ${named(ctx, 2000)} ${tupled(ctx, 2000)}").ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("fold-step-pushes-twice", source) {
        assert_eq!(r.stdout, "4000 4000 4000\n", "{backend}: {}", r.stderr);
        let (blocks, live) = probed(&r.stderr);
        assert!(
            blocks < 80,
            "{backend}: twelve thousand pushes allocated {blocks} blocks: the step's second push \
             found the list still lent to it, so every step copied it"
        );
        assert_eq!(
            live, 0,
            "{backend}: {blocks} blocks allocated and {live} still live at exit"
        );
    }
}

/// Steps that push a tag onto the list a fold lends them and hand the grown
/// list to a function that pushes the rest: straight from the step, from a
/// helper that runs a fold of its own, through a one-line function twice, and
/// as a field of a record inside the accumulator. The tag's push grows the list
/// in place, so the step has to take the list for the function's pushes to
/// find it unique; lent, every step copied the whole list.
#[test]
fn a_list_a_fold_step_grows_and_hands_on_grows_in_place() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;

struct Buf { n: Int, items: [Int] }

struct Out { rows: Int, buf: Buf }

fn digits<C: Allocator>(ctx: C, out: [Int], n: Int): [Int] {
  if (n < 10) { out.push(ctx, n) } else { digits(ctx, out.push(ctx, n % 10), n / 10) }
}

fn add<C: Allocator>(ctx: C, items: [Int], k: Int): [Int] { items.push(ctx, k) }

fn tagged<C: Allocator>(ctx: C, count: Int): Int {
  list.range(ctx, 0, count).foldCtx(ctx, fn(c, acc: [Int], i) => digits(c, acc.push(c, 0), i), list.empty<Int>()).length()
}

fn row<C: Allocator>(ctx: C, out: [Int], xs: [Int]): [Int] {
  xs.foldCtx(ctx, fn(c, acc: [Int], x) => digits(c, acc.push(c, 1), x * 1000), out)
}

fn rows<C: Allocator>(ctx: C, count: Int): Int {
  let pair = list.range(ctx, 0, 2);
  list.range(ctx, 0, count).foldCtx(ctx, fn(c, acc: [Int], _i) => row(c, acc.push(c, 2), pair), list.empty<Int>()).length()
}

fn twice<C: Allocator>(ctx: C, count: Int): Int {
  list.range(ctx, 0, count).foldCtx(ctx, fn(c, acc: [Int], i) => add(c, add(c, acc, i), i), list.empty<Int>()).length()
}

fn field<C: Allocator>(ctx: C, o: Out, i: Int): Out {
  Out { rows: o.rows + 1, buf: Buf { n: o.buf.n + 1, items: digits(ctx, o.buf.items.push(ctx, 3), i) } }
}

fn nested<C: Allocator>(ctx: C, count: Int): Int {
  let o = list.range(ctx, 0, count).foldCtx(ctx, fn(c, acc: Out, i) => field(c, acc, i), Out { rows: 0, buf: Buf { n: 0, items: list.empty<Int>() } });
  o.buf.items.length()
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let _ = io.println(host.stdout, "${tagged(ctx, 2000)} ${rows(ctx, 1000)} ${twice(ctx, 2000)} ${nested(ctx, 2000)}").ignore();
  .Ok(())
}
"#;
    let expected = "8890 8000 4000 8890\n";
    let name = "fold-step-grows-and-hands-on";
    if let Some((status, stdout, stderr)) = crate::agreement::javascript(name, source) {
        assert_eq!(status, 0, "javascript exited {status}: {stderr}");
        assert_eq!(stdout, expected, "javascript");
    }
    for (backend, r) in run_each(name, source) {
        assert_eq!(r.stdout, expected, "{backend}: {}", r.stderr);
        let (blocks, live) = probed(&r.stderr);
        assert!(
            blocks < 120,
            "{backend}: thirty thousand pushes allocated {blocks} blocks: a step lent its list \
             grew it and handed it on still lent, so every push after the first copied it"
        );
        assert_eq!(
            live, 0,
            "{backend}: {blocks} blocks allocated and {live} still live at exit"
        );
    }
}

/// A match arm binds a record holding a heap `Str`, its guard reads the record
/// and fails, and the match falls through to the wildcard (buri-lang/buri#231).
/// The value must be released once, by the arm that ran: released by the guard
/// as well, it was freed twice and the next allocations reused it.
#[test]
fn a_guard_that_fails_on_a_bound_heap_value_falls_through_cleanly() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

struct Stamp { at: Int, node: Str }

fn decoded<C: Allocator>(ctx: C, at: Int): Option<Stamp> {
  .Some(Stamp { at, node: str.format(ctx, "node-${at}") })
}

fn later<C: Allocator>(ctx: C, stamp: Option<Stamp>, limit: Int): [Str] {
  match (stamp) {
    .Some(found) if found.at > limit => [],
    _ => [str.format(ctx, "a-${limit}"), str.format(ctx, "b-${limit}")],
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let total = [1, 2, 3, 4, 5, 6, 7, 8].foldCtx(ctx, fn(c, sum, i) => sum + later(c, decoded(c, i), 100).length(), 0);
  let node = match (decoded(ctx, 2)) { .Some(s) => s.node, .None => "none" };
  let _ = io.println(host.stdout, "${total} ${node}").ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("guard-falls-through", source) {
        assert_eq!(r.stdout, "16 node-2\n", "{backend}: {}", r.stderr);
        assert_eq!(r.status, 0, "{backend}: {}", r.stderr);
        let (_, live) = probed(&r.stderr);
        assert_eq!(live, 0, "{backend}: blocks still live at exit");
    }
}

/// A match on one field of a struct parameter, with a guard that reads a heap
/// field of the same struct and fails, falls through to the next arm
/// (buri-lang/buri#304). Nothing is bound: the guard only reads the struct, so
/// the struct is released once, however many times the match runs.
#[test]
fn a_guard_that_fails_on_a_field_of_the_scrutinees_struct_falls_through_cleanly() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

enum Kind { A, B }

struct Item { kind: Kind, name: Str }

fn pick(item: Item): Int {
  match (item.kind) {
    .A => 1,
    .B if item.name.length() > 99 => 2,
    .B => 3,
  }
}

fn flag(item: Item, on: Bool): Int {
  match (on) {
    true if item.name.length() > 99 => 2,
    true => 3,
    false => 1,
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let total = [1, 2, 3, 4, 5, 6, 7, 8].foldCtx(ctx, fn(c, sum, i) => sum + pick(Item { kind: .B, name: str.format(c, "n${i}") }), 0);
  let flags = [1, 2, 3, 4, 5, 6, 7, 8].foldCtx(ctx, fn(c, sum, i) => sum + flag(Item { kind: .A, name: str.format(c, "f${i}") }, true), 0);
  let _ = io.println(host.stdout, "total ${total} ${flags}").ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("guard-reads-scrutinee-struct", source) {
        assert_eq!(r.stdout, "total 24 24\n", "{backend}: {}", r.stderr);
        assert_eq!(r.status, 0, "{backend}: {}", r.stderr);
        let (_, live) = probed(&r.stderr);
        assert_eq!(live, 0, "{backend}: blocks still live at exit");
    }
}

/// Two arms on one variant, each binding both of its `Int` payloads, the first
/// guarded by comparing them (buri-lang/buri#239). The guard and the arm it
/// falls through to must both read the second payload as it was built.
#[test]
fn a_guard_comparing_a_variants_two_payloads_reads_both() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

enum Span {
  Numbers(Int, Int),
  Name(Str),
}

fn shown<C: Allocator>(ctx: C, span: Span): Str {
  match (span) {
    .Numbers(first, last) if first == last => str.format(ctx, "${first}"),
    .Numbers(first, last) => str.format(ctx, "${first} to ${last}"),
    .Name(name) => str.format(ctx, "'${name}'"),
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let name = str.format(ctx, "n-${7}");
  let line = "${shown(ctx, Span.Numbers(9, 9))}, ${shown(ctx, Span.Numbers(4, 6))}, ${shown(ctx, Span.Name(name))}";
  let _ = io.println(host.stdout, line).ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("guard-two-payloads", source) {
        assert_eq!(r.stdout, "9, 4 to 6, 'n-7'\n", "{backend}: {}", r.stderr);
        assert_eq!(r.status, 0, "{backend}: {}", r.stderr);
        let (_, live) = probed(&r.stderr);
        assert_eq!(live, 0, "{backend}: blocks still live at exit");
    }
}

/// A `..rest` binding is a list the arm allocates before its guard runs. When
/// the guard is false the match moves on to the next arm, and the list must be
/// released on the way, whether the guard read it, the body reads it, or
/// neither does.
#[test]
fn a_rest_binding_is_released_when_its_arms_guard_fails() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;

fn unread(items: [Str], flag: Bool): Str {
  match (items) {
    [_, second, ..rest] if flag => second,
    _ => "unread",
  }
}

fn guardOnly(items: [Str]): Str {
  match (items) {
    [_, ..rest] if rest.length() > 5 => "long",
    _ => "short",
  }
}

fn both<C: Allocator>(ctx: C, items: [Str]): Str {
  match (items) {
    [first, ..rest] if !rest.isEmpty() && first == "z" => str.format(ctx, "${rest.length()}"),
    _ => "both",
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let items = list.empty<Str>().push(ctx, "a").push(ctx, "b").push(ctx, "c");
  let line = "${unread(items, false)} ${guardOnly(items)} ${both(ctx, items)} ${unread(items, true)}";
  let _ = io.println(host.stdout, line).ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("rest-guard-fails", source) {
        assert_eq!(r.stdout, "unread short both b\n", "{backend}: {}", r.stderr);
        assert_eq!(r.status, 0, "{backend}: {}", r.stderr);
        let (_, live) = probed(&r.stderr);
        assert_eq!(live, 0, "{backend}: blocks still live at exit");
    }
}

/// A `..rest` binding followed by a test that fails, in the same pattern: the
/// match moves on to the next arm having allocated nothing it keeps.
#[test]
fn a_rest_binding_before_a_failing_test_leaves_nothing_behind() {
    let source = r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;

fn pick(p: ([Str], Str)): Str {
  match (p) {
    ([_, ..rest], "x") => "x",
    ([first, ..rest], _) => first,
    _ => "other",
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let items = list.empty<Str>().push(ctx, "a").push(ctx, "b").push(ctx, "c");
  let line = "${pick((items, "y"))} ${pick((items, "x"))} ${pick((list.empty<Str>(), "y"))}";
  let _ = io.println(host.stdout, line).ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("rest-then-test", source) {
        assert_eq!(r.stdout, "a x other\n", "{backend}: {}", r.stderr);
        assert_eq!(r.status, 0, "{backend}: {}", r.stderr);
        let (_, live) = probed(&r.stderr);
        assert_eq!(live, 0, "{backend}: blocks still live at exit");
    }
}

/// Two thousand of each of `replaceAt`, `insertAt` and `removeAt` on a list
/// threaded through a loop, so each step owns it outright (#251). Each wrote a
/// whole copy, about 11 ns an element for a `[Str]`, where `push` on the same
/// list reused it.
///
/// Every element is a literal, which allocates nothing, so every block counted
/// is a list block.
#[test]
fn a_list_the_caller_owns_is_spliced_in_place() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;

fn replaced<C: Allocator>(ctx: C, xs: [Str], left: Int): [Str] {
  if (left == 0) { xs } else { replaced(ctx, xs.replaceAt(ctx, 16, "r"), left - 1) }
}

fn moved<C: Allocator>(ctx: C, xs: [Str], left: Int): [Str] {
  if (left == 0) { xs } else { moved(ctx, xs.insertAt(ctx, 3, "i").removeAt(ctx, 20), left - 1) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let a = replaced(ctx, list.repeat(ctx, "s", 32), 2000);
  let b = moved(ctx, list.repeat(ctx, "s", 32), 2000);
  let _ = io.println(host.stdout, "${a.length()} ${a.get(16).withDefault("")} ${b.length()} ${b.get(3).withDefault("")}").ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("owned-splice-loop", source) {
        assert_eq!(r.stdout, "32 r 32 i\n", "{backend}: {}", r.stderr);
        let (blocks, live) = probed(&r.stderr);
        assert!(
            blocks < 50,
            "{backend}: six thousand splices of an owned list allocated {blocks} blocks: \
             every splice copied its list"
        );
        assert_eq!(
            live, 0,
            "{backend}: {blocks} blocks allocated and {live} still live at exit"
        );
    }
}

/// A helper that recurses on the right of a short-circuit nested in another one
/// — `a && (b || self(...))` — and owns a string only `b` reads (#303). Each
/// shape is run down every path: `a` false, `b` true, and the recursion.
///
/// The string was released once by `b` and again after the whole expression,
/// so the program read a freed block and, in a test binary, died with
/// `SIGSEGV` in whichever test ran next.
#[test]
fn a_helper_recursing_inside_a_nested_short_circuit_releases_once() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

fn andOr<C: Allocator>(ctx: C, n: Int): Bool {
  let k = str.format(ctx, "k${n}");
  n >= 0 && (k == "k0" || andOr(ctx, n - 1))
}

fn orAnd<C: Allocator>(ctx: C, n: Int): Bool {
  let k = str.format(ctx, "k${n}");
  n < 0 || (k != "k0" && orAnd(ctx, n - 1))
}

fn andAnd<C: Allocator>(ctx: C, n: Int): Bool {
  let k = str.format(ctx, "k${n}");
  n >= 0 && (k != "k0" && andAnd(ctx, n - 1))
}

fn deeper<C: Allocator>(ctx: C, n: Int): Bool {
  let k = str.format(ctx, "k${n}");
  n >= 0 && (k == "k0" || (n > 0 && deeper(ctx, n - 1)))
}

fn lent<C: Allocator>(ctx: C, label: Str, n: Int): Bool {
  n >= 0 && (label == "k0" || lent(ctx, str.format(ctx, "k${n - 1}"), n - 1))
}

fn carried<C: Allocator>(ctx: C, label: Str, n: Int): Bool {
  let k = str.format(ctx, "${label}");
  n >= 0 && (k == "k0" || carried(ctx, k, n - 1))
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let a = str.format(ctx, "${andOr(ctx, 5)} ${andOr(ctx, -1)}");
  let b = str.format(ctx, "${orAnd(ctx, 5)} ${orAnd(ctx, -1)}");
  let c = str.format(ctx, "${andAnd(ctx, 5)} ${andAnd(ctx, -1)}");
  let d = str.format(ctx, "${deeper(ctx, 5)} ${deeper(ctx, -1)}");
  let e = str.format(ctx, "${lent(ctx, "k5", 5)} ${lent(ctx, "x", -1)}");
  let f = str.format(ctx, "${carried(ctx, "k0", 3)} ${carried(ctx, "x", 3)}");
  let _ = io.println(host.stdout, "${a} | ${b} | ${c} | ${d} | ${e} | ${f}").ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("short-circuit-recursion", source) {
        assert_eq!(r.status, 0, "{backend}: {}", r.stderr);
        assert_eq!(
            r.stdout,
            "true false | false true | false false | true false | true false | true false\n",
            "{backend}: {}",
            r.stderr
        );
        let (blocks, live) = probed(&r.stderr);
        assert_eq!(
            live, 0,
            "{backend}: {blocks} blocks allocated and {live} still live at exit"
        );
    }
}

/// The same recursion one construct further in: the inner `||` is a `match`
/// arm, an `if` branch or a block's result, and the `&&` around it is what
/// keeps the string alive (#303).
#[test]
fn a_helper_recursing_under_a_branch_inside_a_short_circuit_releases_once() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

fn inArm<C: Allocator>(ctx: C, n: Int): Bool {
  let k = str.format(ctx, "k${n}");
  n >= 0 && match (n) {
    99 => false,
    _ => k == "k0" || inArm(ctx, n - 1),
  }
}

fn inBranch<C: Allocator>(ctx: C, n: Int): Bool {
  let k = str.format(ctx, "k${n}");
  n >= 0 && (if (n == 99) { false } else { k == "k0" || inBranch(ctx, n - 1) })
}

fn inBlock<C: Allocator>(ctx: C, n: Int): Bool {
  let k = str.format(ctx, "k${n}");
  n >= 0 && {
    let next = n - 1;
    k == "k0" || inBlock(ctx, next)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let a = str.format(ctx, "${inArm(ctx, 5)} ${inArm(ctx, -1)}");
  let b = str.format(ctx, "${inBranch(ctx, 5)} ${inBranch(ctx, -1)}");
  let c = str.format(ctx, "${inBlock(ctx, 5)} ${inBlock(ctx, -1)}");
  let _ = io.println(host.stdout, "${a} | ${b} | ${c}").ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("short-circuit-recursion-nested", source) {
        assert_eq!(r.status, 0, "{backend}: {}", r.stderr);
        assert_eq!(
            r.stdout, "true false | true false | true false\n",
            "{backend}: {}",
            r.stderr
        );
        let (blocks, live) = probed(&r.stderr);
        assert_eq!(
            live, 0,
            "{backend}: {blocks} blocks allocated and {live} still live at exit"
        );
    }
}

/// A match that takes apart a value nothing reads again and builds a new one
/// from its payloads, two thousand times over. The swapped value is a register
/// or stack value, so swapping it allocates nothing: the two `Str`s are the
/// only blocks the swaps touch, and they move from each value to the next.
#[test]
fn a_value_a_match_takes_apart_and_rebuilds_allocates_nothing_new() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

enum Pair { One(Str), Two(Str, Str) }

fn swap(p: Pair): Pair {
  match (p) {
    .One(a) => .One(a),
    .Two(a, b) => .Two(b, a),
  }
}

fn spin(p: Pair, left: Int): Pair {
  if (left == 0) { p } else { spin(swap(p), left - 1) }
}

fn first(p: Pair): Str {
  match (p) {
    .One(a) => a,
    .Two(a, _b) => a,
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let two = spin(Pair.Two(str.format(ctx, "left-${1}"), str.format(ctx, "right-${2}")), 2001);
  let one = spin(Pair.One(str.format(ctx, "only-${3}")), 2000);
  let _ = io.println(host.stdout, "${first(two)} ${first(one)}").ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("match-rebuilds-dying-value", source) {
        assert_eq!(r.status, 0, "{backend}: {}", r.stderr);
        assert_eq!(r.stdout, "right-2 only-3\n", "{backend}: {}", r.stderr);
        let (blocks, live) = probed(&r.stderr);
        assert!(
            blocks < 50,
            "{backend}: four thousand swaps allocated {blocks} blocks: a rebuilt value took a \
             block of its own"
        );
        assert_eq!(
            live, 0,
            "{backend}: {blocks} blocks allocated and {live} still live at exit"
        );
    }
}

/// A thousand fresh values, each of heap `Str`s, each taken apart and rebuilt
/// by a match that is the last thing to read it. The payloads move into the
/// new value and the old value's hold on them is given back, so every block
/// is freed by exit.
#[test]
fn a_value_a_match_takes_apart_and_rebuilds_gives_its_payloads_back() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

enum Pair { One(Str), Two(Str, Str) }

fn swap(p: Pair): Pair {
  match (p) {
    .One(a) => .One(a),
    .Two(a, b) => .Two(b, a),
  }
}

fn fresh<C: Allocator>(ctx: C, i: Int): Pair {
  if (i % 2 == 0) {
    .Two(str.format(ctx, "a-${i}"), str.format(ctx, "bb-${i}"))
  } else {
    .One(str.format(ctx, "ccc-${i}"))
  }
}

fn churn<C: Allocator>(ctx: C, i: Int, seen: Int, last: Str): (Int, Str) {
  if (i == 0) {
    (seen, last)
  } else {
    let (n, head) = match (swap(fresh(ctx, i))) {
      .One(a) => (a.length(), a),
      .Two(a, b) => (a.length() + b.length(), a),
    };
    churn(ctx, i - 1, seen + n, head)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let (total, last) = churn(host.alloc, 1000, 0, "none");
  let _ = io.println(host.stdout, "${total} ${last}").ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("match-rebuild-releases", source) {
        assert_eq!(r.status, 0, "{backend}: {}", r.stderr);
        assert_eq!(r.stdout, "8841 ccc-1\n", "{backend}: {}", r.stderr);
        let (blocks, live) = probed(&r.stderr);
        assert_eq!(
            live, 0,
            "{backend}: {blocks} blocks allocated and {live} still live at exit"
        );
    }
}

/// A match rebuilds a value and the old value is **read again afterwards**, so
/// it isn't dying where the new one is built. Both must read as they were
/// built, a thousand times over, with each round's blocks freed and handed to
/// the next round's allocations.
#[test]
fn a_value_read_after_a_match_rebuilt_it_keeps_its_payloads() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

enum Pair { One(Str), Two(Str, Str) }

fn first(p: Pair): Str {
  match (p) {
    .One(a) => a,
    .Two(a, _b) => a,
  }
}

fn both<C: Allocator>(ctx: C, i: Int): Str {
  let p = Pair.Two(str.format(ctx, "a-${i}"), str.format(ctx, "b-${i}"));
  let q = match (p) {
    .One(a) => Pair.One(a),
    .Two(a, b) => Pair.Two(b, a),
  };
  str.format(ctx, "${first(q)}/${first(p)}")
}

fn rounds<C: Allocator>(ctx: C, i: Int, bad: Int, last: Str): (Int, Str) {
  if (i == 0) {
    (bad, last)
  } else {
    let shown = both(ctx, i);
    let ok = shown == str.format(ctx, "b-${i}/a-${i}");
    rounds(ctx, i - 1, if (ok) { bad } else { bad + 1 }, shown)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let (bad, last) = rounds(host.alloc, 1000, 0, "none");
  let _ = io.println(host.stdout, "${bad} ${last}").ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("match-rebuild-read-after", source) {
        assert_eq!(r.status, 0, "{backend}: {}", r.stderr);
        assert_eq!(r.stdout, "0 b-1/a-1\n", "{backend}: {}", r.stderr);
        let (blocks, live) = probed(&r.stderr);
        assert_eq!(
            live, 0,
            "{backend}: {blocks} blocks allocated and {live} still live at exit"
        );
    }
}

/// Two thousand rounds that each replace an element of both lists a record
/// holds. The first list is read while the record still holds the second, so
/// its read and the record's release of it are one count, not two, and each
/// replace finds its list unique.
#[test]
fn replacing_in_both_lists_of_a_dying_record_writes_in_place() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;

struct Two { a: [Int], b: [Int] }

fn replaced<C: Allocator>(ctx: C, t: Two, i: Int): Two {
  Two { a: t.a.replaceAt(ctx, 0, i), b: t.b.replaceAt(ctx, 1, i) }
}

fn churn<C: Allocator>(ctx: C, t: Two, left: Int): Two {
  if (left == 0) { t } else { churn(ctx, replaced(ctx, t, left), left - 1) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let start = list.range(ctx, 0, 2000);
  let t = churn(ctx, Two { a: start, b: start.reverse(ctx) }, 2000);
  let _ = io.println(host.stdout, "${t.a.get(0)} ${t.a.get(1)} ${t.b.get(0)} ${t.b.get(1)}").ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("replace-both-fields", source) {
        assert_eq!(
            r.stdout, ".Some(1) .Some(1) .Some(1999) .Some(1)\n",
            "{backend}: {}",
            r.stderr
        );
        let (blocks, live) = probed(&r.stderr);
        assert!(
            blocks < 50,
            "{backend}: four thousand replaces allocated {blocks} blocks: the record's first \
             list was counted twice while it was replaced, so every replace copied it"
        );
        assert_eq!(
            live, 0,
            "{backend}: {blocks} blocks allocated and {live} still live at exit"
        );
    }
}

/// An ordered map of a thousand keys, built, then overwritten `n` times: on
/// its own, and kept in a record's field.
fn overwrites(n: u32) -> String {
    format!(
        r#"
from "platform/effect" import {{ Allocator }};
from "native" import {{ NativeHost }};
from "core/io" import * as io;
from "core/orderedmap" import * as orderedmap;
from "core/orderedmap" import {{ OrderedMap }};

struct Store {{ name: Str, m: OrderedMap<Int, Int> }}

fn build<C: Allocator>(ctx: C, m: OrderedMap<Int, Int>, i: Int): OrderedMap<Int, Int> {{
  if (i == 1000) {{ m }} else {{ build(ctx, m.insert(ctx, (i * 7919) % 1000, i), i + 1) }}
}}

fn overwrite<C: Allocator>(ctx: C, m: OrderedMap<Int, Int>, i: Int): OrderedMap<Int, Int> {{
  if (i == {n}) {{ m }} else {{ overwrite(ctx, m.insert(ctx, (i * 31) % 1000, 1), i + 1) }}
}}

fn stored<C: Allocator>(ctx: C, s: Store, i: Int): Store {{
  if (i == {n}) {{ s }} else {{ stored(ctx, Store {{ ..s, m: s.m.insert(ctx, (i * 17) % 1000, 1) }}, i + 1) }}
}}

fn total(m: OrderedMap<Int, Int>): Int {{
  m.fold(fn(acc, _k, v) => acc + v, 0)
}}

export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = host.alloc;
  let m = overwrite(ctx, build(ctx, orderedmap.empty<Int, Int>(), 0), 0);
  let s = stored(ctx, Store {{ name: "s", m: build(ctx, orderedmap.empty<Int, Int>(), 0) }}, 0);
  let _ = io.println(host.stdout, "${{m.length()}} ${{total(m)}} ${{s.m.length()}} ${{total(s.m)}}").ignore();
  .Ok(())
}}
"#
    )
}

/// Ten thousand overwrites of keys already in an ordered map, on its own and
/// through a record's field. Nothing else holds the map, so every node on the
/// path down is unshared and written in place: the overwrites allocate
/// nothing the building did not.
#[test]
fn overwriting_an_unshared_ordered_map_writes_in_place() {
    let idle = run_each("overwrite-ordered-map-idle", &overwrites(0));
    let busy = run_each("overwrite-ordered-map", &overwrites(10_000));
    for ((backend, idle), (_, busy)) in idle.into_iter().zip(busy) {
        assert_eq!(
            idle.stdout, "1000 499500 1000 499500\n",
            "{backend}: {}",
            idle.stderr
        );
        assert_eq!(
            busy.stdout, "1000 1000 1000 1000\n",
            "{backend}: {}",
            busy.stderr
        );
        let (built, idle_live) = probed(&idle.stderr);
        let (blocks, live) = probed(&busy.stderr);
        assert!(
            blocks < built + 20,
            "{backend}: twenty thousand overwrites allocated {} blocks beyond the {built} \
             building took: an overwrite copied the path to its key",
            blocks.saturating_sub(built)
        );
        assert_eq!(
            (idle_live, live),
            (0, 0),
            "{backend}: blocks still live at exit"
        );
    }
}

/// An ordered map of a thousand keys, built, then its first and last entries
/// popped and put back `n` times. With `kept`, the map as it was before the
/// churn is printed after it.
fn churned(n: u32, kept: bool) -> String {
    let keep = if kept {
        "let before = m0;"
    } else {
        "let before = orderedmap.empty<Int, Int>();"
    };
    format!(
        r#"
from "platform/effect" import {{ Allocator }};
from "native" import {{ NativeHost }};
from "core/io" import * as io;
from "core/orderedmap" import * as orderedmap;
from "core/orderedmap" import {{ OrderedMap }};

fn build<C: Allocator>(ctx: C, m: OrderedMap<Int, Int>, i: Int): OrderedMap<Int, Int> {{
  if (i == 1000) {{ m }} else {{ build(ctx, m.insert(ctx, (i * 7919) % 1000, i), i + 1) }}
}}

fn churn<C: Allocator>(ctx: C, m: OrderedMap<Int, Int>, i: Int): OrderedMap<Int, Int> {{
  if (i == {n}) {{ m }} else {{ churn(ctx, last(ctx, first(ctx, m)), i + 1) }}
}}

fn first<C: Allocator>(ctx: C, m: OrderedMap<Int, Int>): OrderedMap<Int, Int> {{
  match (m.popFirst(ctx)) {{
    (.None, _) => orderedmap.empty<Int, Int>(),
    (.Some((k, v)), rest) => rest.insert(ctx, k, v),
  }}
}}

fn last<C: Allocator>(ctx: C, m: OrderedMap<Int, Int>): OrderedMap<Int, Int> {{
  match (m.popLast(ctx)) {{
    (.None, _) => orderedmap.empty<Int, Int>(),
    (.Some((k, v)), rest) => rest.insert(ctx, k, v),
  }}
}}

fn total(m: OrderedMap<Int, Int>): Int {{
  m.fold(fn(acc, _k, v) => acc + v, 0)
}}

export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = host.alloc;
  let m0 = build(ctx, orderedmap.empty<Int, Int>(), 0);
  {keep}
  let m = churn(ctx, m0, 0);
  let keys = m.keys(ctx);
  let ordered = keys == keys.sort(ctx);
  let _ = io.println(host.stdout, "${{m.length()}} ${{total(m)}} ${{ordered}} ${{before.length()}} ${{total(before)}}").ignore();
  .Ok(())
}}
"#
    )
}

/// Ten thousand `popFirst`s and ten thousand `popLast`s on an ordered map,
/// each put back. Nothing else holds the map, so a pop writes the path down in
/// place, as an insert does: the churn allocates almost nothing the building
/// did not. A map held elsewhere keeps every entry it had.
#[test]
fn popping_from_an_unshared_ordered_map_writes_in_place() {
    let idle = run_each("pop-ordered-map-idle", &churned(0, false));
    let busy = run_each("pop-ordered-map", &churned(10_000, false));
    let kept = run_each("pop-ordered-map-kept", &churned(10_000, true));
    for (((backend, idle), (_, busy)), (_, kept)) in idle.into_iter().zip(busy).zip(kept) {
        assert_eq!(
            idle.stdout, "1000 499500 true 0 0\n",
            "{backend}: {}",
            idle.stderr
        );
        assert_eq!(
            busy.stdout, "1000 499500 true 0 0\n",
            "{backend}: {}",
            busy.stderr
        );
        assert_eq!(
            kept.stdout, "1000 499500 true 1000 499500\n",
            "{backend}: {}",
            kept.stderr
        );
        let (built, idle_live) = probed(&idle.stderr);
        let (blocks, live) = probed(&busy.stderr);
        let (_, kept_live) = probed(&kept.stderr);
        assert!(
            blocks < built + 50,
            "{backend}: twenty thousand pops and puts back allocated {} blocks beyond the \
             {built} building took: a pop copied the path to its key",
            blocks.saturating_sub(built)
        );
        assert_eq!(
            (idle_live, live, kept_live),
            (0, 0, 0),
            "{backend}: blocks still live at exit"
        );
    }
}

/// A record whose ordered map counts how often each key is seen, `n` times.
/// `step` names how each count reads the map before writing it: `nested`
/// reads it inside the insert's arguments, `named` in a `let` before the
/// insert, and `after` also reads the map's length after the insert, in
/// another field. The map starts with `keys` keys counted once each; with
/// `kept`, the record as it was before the counting is printed after it.
fn tallied(step: &str, keys: u32, n: u32, kept: bool) -> String {
    let keep = if kept {
        "let before = t0;"
    } else {
        "let before = Tally { name: \"none\", m: orderedmap.empty<Int, Int>(), seen: 0 };"
    };
    format!(
        r#"
from "platform/effect" import {{ Allocator }};
from "native" import {{ NativeHost }};
from "core/io" import * as io;
from "core/orderedmap" import * as orderedmap;
from "core/orderedmap" import {{ OrderedMap }};

struct Tally {{ name: Str, m: OrderedMap<Int, Int>, seen: Int }}

fn build<C: Allocator>(ctx: C, m: OrderedMap<Int, Int>, i: Int): OrderedMap<Int, Int> {{
  if (i == {keys}) {{ m }} else {{ build(ctx, m.insert(ctx, i, 1), i + 1) }}
}}

fn nested<C: Allocator>(ctx: C, t: Tally, k: Int): Tally {{
  Tally {{ ..t, m: t.m.insert(ctx, k, t.m.get(k).withDefault(0) + 1) }}
}}

fn named<C: Allocator>(ctx: C, t: Tally, k: Int): Tally {{
  Tally {{ ..t, m: {{ let c = t.m.get(k).withDefault(0); t.m.insert(ctx, k, c + 1) }} }}
}}

fn after<C: Allocator>(ctx: C, t: Tally, k: Int): Tally {{
  Tally {{ ..t, m: t.m.insert(ctx, k, t.m.get(k).withDefault(0) + 1), seen: t.seen + t.m.length() }}
}}

fn count<C: Allocator>(ctx: C, t: Tally, i: Int): Tally {{
  if (i == {n}) {{ t }} else {{ count(ctx, {step}(ctx, t, (i * 7) % 2000), i + 1) }}
}}

fn total(m: OrderedMap<Int, Int>): Int {{
  m.fold(fn(acc, _k, v) => acc + v, 0)
}}

export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = host.alloc;
  let t0 = Tally {{ name: "t", m: build(ctx, orderedmap.empty<Int, Int>(), 0), seen: 0 }};
  {keep}
  let t = count(ctx, t0, 0);
  let _ = io.println(host.stdout, "${{t.m.length()}} ${{total(t.m)}} ${{t.seen}} ${{before.m.length()}} ${{total(before.m)}}").ignore();
  .Ok(())
}}
"#
    )
}

/// Ten thousand counts into a record's ordered map of two thousand keys, each
/// reading the key's count and then writing it: inside the insert's
/// arguments, and in a `let` before it. The read is done before the insert
/// starts, and nothing else holds the record, so every insert writes the path
/// to its key in place: the counting allocates almost nothing the building did
/// not.
#[test]
fn counting_into_an_unshared_ordered_map_field_writes_in_place() {
    for step in ["nested", "named"] {
        let idle = run_each(
            &format!("tally-{step}-idle"),
            &tallied(step, 2000, 0, false),
        );
        let busy = run_each(
            &format!("tally-{step}"),
            &tallied(step, 2000, 10_000, false),
        );
        for ((backend, idle), (_, busy)) in idle.into_iter().zip(busy) {
            assert_eq!(
                idle.stdout, "2000 2000 0 0 0\n",
                "{backend} {step}: {}",
                idle.stderr
            );
            assert_eq!(
                busy.stdout, "2000 12000 0 0 0\n",
                "{backend} {step}: {}",
                busy.stderr
            );
            let (built, idle_live) = probed(&idle.stderr);
            let (blocks, live) = probed(&busy.stderr);
            assert!(
                blocks < built + 20,
                "{backend} {step}: ten thousand counts allocated {} blocks beyond the {built} \
                 building took: a count copied the path to its key",
                blocks.saturating_sub(built)
            );
            assert_eq!(
                (idle_live, live),
                (0, 0),
                "{backend} {step}: blocks still live at exit"
            );
        }
    }
}

/// Counting into a map another value still holds leaves that value's counts as
/// they were, and a length read after the insert, in another field, sees the
/// map as it was before the insert.
#[test]
fn counting_into_a_held_ordered_map_field_keeps_every_readers_view() {
    for (step, keys, kept, seen) in [
        ("nested", 2000, true, "0 2000 2000"),
        ("named", 2000, true, "0 2000 2000"),
        ("after", 0, false, "3999000 0 0"),
        ("after", 2000, true, "6000000 2000 2000"),
    ] {
        let name = format!("tally-{step}-{keys}-held");
        for (backend, r) in run_each(&name, &tallied(step, keys, 3000, kept)) {
            assert_eq!(
                r.stdout,
                format!("2000 {} {seen}\n", keys + 3000),
                "{backend} {step} {keys}: {}",
                r.stderr
            );
            let (blocks, live) = probed(&r.stderr);
            assert_eq!(
                live, 0,
                "{backend} {step} {keys}: {blocks} blocks allocated and {live} still live at exit"
            );
        }
    }
}

/// A record's field handed to a call along with a tuple holding a field of
/// it, `h.b` and `(h.b.items, 1)`. Each round the list grows by one, and a
/// copy of the record taken first keeps its list.
#[test]
fn a_field_read_through_a_field_of_it_keeps_every_readers_view() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;

struct Bag { items: [Int], n: Int }
struct Holder { name: Str, b: Bag }

fn grow<C: Allocator>(ctx: C, b: Bag, seen: ([Int], Int)): Bag {
  Bag { items: b.items.push(ctx, seen.1 + seen.0.length()), n: b.n + 1 }
}

fn bump<C: Allocator>(ctx: C, h: Holder): Holder {
  Holder { ..h, b: grow(ctx, h.b, (h.b.items, 1)) }
}

fn step<C: Allocator>(ctx: C, h: Holder, left: Int): Holder {
  if (left == 0) { h } else { step(ctx, bump(ctx, h), left - 1) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let h0 = Holder { name: "h", b: Bag { items: list.empty<Int>(), n: 0 } };
  let h = step(ctx, h0, 500);
  let sum = h.b.items.fold(fn(acc, x) => acc + x, 0);
  let _ = io.println(host.stdout, "${h.b.items.length()} ${h.b.n} ${sum} ${h0.b.items.length()}").ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("field-through-field", source) {
        assert_eq!(r.stdout, "500 500 125250 0\n", "{backend}: {}", r.stderr);
        let (blocks, live) = probed(&r.stderr);
        assert_eq!(
            live, 0,
            "{backend}: {blocks} blocks allocated and {live} still live at exit"
        );
    }
}

/// An ordered map of two hundred `Str` keys kept in a record's field, built
/// and then overwritten for `n` rounds through a functional update, with
/// `insert` called from that one place only. With `kept`, the map as it was
/// after building is printed after the churn.
fn recorded(n: u32, kept: bool) -> String {
    let keep = if kept {
        "s0"
    } else {
        "Store { name: \"t\", m: orderedmap.empty<Str, Int>() }"
    };
    format!(
        r#"
from "platform/effect" import {{ Allocator }};
from "native" import {{ NativeHost }};
from "core/io" import * as io;
from "core/orderedmap" import * as orderedmap;
from "core/orderedmap" import {{ OrderedMap }};
from "core/str" import * as str;

struct Store {{ name: Str, m: OrderedMap<Str, Int> }}

fn named<C: Allocator>(ctx: C, out: [Str], i: Int): [Str] {{
  if (i == 200) {{ out }} else {{ named(ctx, out.push(ctx, str.format(ctx, "key-${{(i * 37) % 200}}")), i + 1) }}
}}

fn step<C: Allocator>(ctx: C, s: Store, keys: [Str], i: Int): Store {{
  Store {{ ..s, m: s.m.insert(ctx, keys.get(i % 200).withDefault(""), i / 200 + i % 200) }}
}}

fn run<C: Allocator>(ctx: C, s: Store, keys: [Str], i: Int, n: Int): Store {{
  if (i == n) {{ s }} else {{ run(ctx, step(ctx, s, keys, i), keys, i + 1, n) }}
}}

fn total(m: OrderedMap<Str, Int>): Int {{
  m.fold(fn(acc, _k, v) => acc + v, 0)
}}

export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = host.alloc;
  let keys = named(ctx, [], 0);
  let s0 = run(ctx, Store {{ name: "s", m: orderedmap.empty<Str, Int>() }}, keys, 0, 200);
  let before = {keep};
  let s = run(ctx, s0, keys, 200, {n} + 200);
  let names = s.m.keys(ctx);
  let ordered = names == names.sort(ctx);
  let _ = io.println(host.stdout, "${{s.m.length()}} ${{total(s.m)}} ${{ordered}} ${{before.m.length()}} ${{total(before.m)}}").ignore();
  .Ok(())
}}
"#
    )
}

/// Ten thousand overwrites of `Str` keys in an ordered map kept in a record's
/// field, written `S { ..s, m: s.m.insert(ctx, k, v) }` in one place.
/// Nothing else holds the map, so each writes its path down in place: the
/// churn allocates almost nothing the building did not. A map held elsewhere
/// keeps every entry it had.
#[test]
fn an_ordered_map_in_a_record_field_updates_in_place() {
    let idle = run_each("record-ordered-map-idle", &recorded(0, false));
    let busy = run_each("record-ordered-map", &recorded(10_000, false));
    let kept = run_each("record-ordered-map-kept", &recorded(10_000, true));
    for (((backend, idle), (_, busy)), (_, kept)) in idle.into_iter().zip(busy).zip(kept) {
        assert_eq!(
            idle.stdout, "200 19900 true 0 0\n",
            "{backend}: {}",
            idle.stderr
        );
        assert_eq!(
            busy.stdout, "200 29900 true 0 0\n",
            "{backend}: {}",
            busy.stderr
        );
        assert_eq!(
            kept.stdout, "200 29900 true 200 19900\n",
            "{backend}: {}",
            kept.stderr
        );
        let (built, idle_live) = probed(&idle.stderr);
        let (blocks, live) = probed(&busy.stderr);
        let (_, kept_live) = probed(&kept.stderr);
        assert!(
            blocks < built + 50,
            "{backend}: ten thousand inserts allocated {} blocks beyond the {built} building \
             took: an insert copied the path to its key",
            blocks.saturating_sub(built)
        );
        assert_eq!(
            (idle_live, live, kept_live),
            (0, 0, 0),
            "{backend}: blocks still live at exit"
        );
    }
}

/// Two thousand rounds that each replace an element of a record's list in a
/// `match` arm that binds nothing of what it matched, an element of that same
/// list. Nothing the arm reads points into the record, so the record can go
/// at the arm's entry and the replace finds its list unique.
#[test]
fn a_match_arm_binding_nothing_replaces_in_place() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;

struct Bag { xs: [Int] }

fn bumped<C: Allocator>(ctx: C, b: Bag, i: Int): Bag {
  match (b.xs[i]) {
    .Some(_) => Bag { xs: b.xs.replaceAt(ctx, i, i * 2) },
    .None => b,
  }
}

fn churn<C: Allocator>(ctx: C, b: Bag, left: Int): Bag {
  if (left == 0) { b } else { churn(ctx, bumped(ctx, b, left), left - 1) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let start = Bag { xs: list.range(ctx, 0, 2000) };
  let b = churn(ctx, start, 2000);
  let _ = io.println(host.stdout, "${b.xs.get(0)} ${b.xs.get(1)} ${b.xs.get(1999)} ${b.xs.length()}").ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("match-binding-nothing", source) {
        assert_eq!(
            r.stdout, ".Some(0) .Some(2) .Some(3998) 2000\n",
            "{backend}: {}",
            r.stderr
        );
        let (blocks, live) = probed(&r.stderr);
        assert!(
            blocks < 50,
            "{backend}: two thousand replaces allocated {blocks} blocks: the arm's replace \
             found the list shared with the record it matched on, and copied it"
        );
        assert_eq!(
            live, 0,
            "{backend}: {blocks} blocks allocated and {live} still live at exit"
        );
    }
}

/// Two thousand rounds of a `match` on a record's field where one arm binds
/// the field and the other hands the record to a function that pushes onto
/// its list. The arm that binds nothing reads nothing of the record, so the
/// push finds the list unique and grows it in place.
#[test]
fn an_arm_binding_nothing_beside_one_that_binds_pushes_in_place() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;

struct Log { leader: Option<Str>, history: [Int], n: Int }

fn note<C: Allocator>(ctx: C, log: Log): Log {
  Log { ..log, history: log.history.push(ctx, log.n) }
}

fn request<C: Allocator>(ctx: C, log: Log): Log {
  match (log.leader) {
    .Some(name) => Log { ..log, n: log.n + name.length() },
    .None => note(ctx, log),
  }
}

fn run<C: Allocator>(ctx: C, log: Log, left: Int): Log {
  if (left == 0) { log } else { run(ctx, request(ctx, Log { ..log, n: log.n + 1 }), left - 1) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let log = run(ctx, Log { leader: .None, history: [], n: 0 }, 2000);
  let led = run(ctx, Log { leader: .Some("abc"), history: [7], n: 0 }, 5);
  let _ = io.println(host.stdout, "${log.history.length()} ${log.history.get(1999)} ${log.n} ${led.history.length()} ${led.n}").ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("arm-binding-nothing-beside-binding", source) {
        assert_eq!(
            r.stdout, "2000 .Some(2000) 2000 1 20\n",
            "{backend}: {}",
            r.stderr
        );
        let (blocks, live) = probed(&r.stderr);
        assert!(
            blocks < 100,
            "{backend}: two thousand pushes allocated {blocks} blocks: the arm that binds \
             nothing handed on a record that its sibling's binding still held, and the push copied"
        );
        assert_eq!(live, 0, "{backend}: {live} blocks still live at exit");
    }
}

/// The same `match` shape where the record is also held elsewhere: by the
/// caller, by a closure, and by a list. Each of those must still read the
/// record as it was before the push.
#[test]
fn an_arm_binding_nothing_leaves_a_record_held_elsewhere_unchanged() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;

struct Log { leader: Option<Str>, history: [Int], n: Int }

fn note<C: Allocator>(ctx: C, log: Log): Log {
  Log { ..log, history: log.history.push(ctx, log.n) }
}

fn request<C: Allocator>(ctx: C, log: Log): Log {
  match (log.leader) {
    .Some(name) => Log { ..log, history: log.history.push(ctx, name.length()) },
    .None => note(ctx, log),
  }
}

fn sum(xs: [Int], i: Int, acc: Int): Int {
  match (xs.get(i)) {
    .Some(x) => sum(xs, i + 1, acc + x),
    .None => acc,
  }
}

fn rounds<C: Allocator>(ctx: C, log: Log, kept: [Log], left: Int): [Log] {
  if (left == 0) {
    kept
  } else {
    let next = request(ctx, Log { ..log, n: log.n + 1 });
    rounds(ctx, next, kept.push(ctx, log), left - 1)
  }
}

fn total(kept: [Log], i: Int, acc: Int): Int {
  match (kept.get(i)) {
    .Some(l) => total(kept, i + 1, acc * 10 + l.history.length()),
    .None => acc,
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let a = Log { leader: .None, history: [1, 2], n: 5 };
  let seen = fn() => a.history.length();
  let held = [a];
  let b = request(ctx, a);
  let c = request(ctx, Log { ..a, leader: .Some("xyz") });
  let kept = rounds(ctx, Log { leader: .None, history: [], n: 0 }, [], 4);
  let line = "${a.history.length()} ${seen()} ${total(held, 0, 0)} ${sum(b.history, 0, 0)} ${sum(c.history, 0, 0)} ${total(kept, 0, 0)}";
  let _ = io.println(host.stdout, line).ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("arm-binding-nothing-held-elsewhere", source) {
        assert_eq!(r.stdout, "2 2 2 8 6 123\n", "{backend}: {}", r.stderr);
        let (_, live) = probed(&r.stderr);
        assert_eq!(live, 0, "{backend}: {live} blocks still live at exit");
    }
}

/// An arm that binds nothing beside a guarded arm and an arm that leaves
/// early through `?`. A failed guard falls to the arm binding nothing, which
/// still owns the record; an early exit still releases it; and the record
/// the caller kept reads back unchanged.
#[test]
fn an_arm_binding_nothing_beside_a_guard_and_an_early_exit_releases_once() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;

struct Log { leader: Option<Str>, history: [Int], n: Int }

fn check(name: Str): Result<Int, Str> {
  if (name == "bad") { .Err(name) } else { .Ok(name.length()) }
}

fn step<C: Allocator>(ctx: C, log: Log): Result<Log, Str> {
  match (log.leader) {
    .Some(name) if name.length() > 3 => .Ok(Log { ..log, n: log.n + 100 }),
    .Some(name) => {
      let k = check(name)?;
      .Ok(Log { ..log, history: log.history.push(ctx, k) })
    },
    _ => .Ok(Log { ..log, history: log.history.push(ctx, log.n) }),
  }
}

fn run<C: Allocator>(ctx: C, log: Log, left: Int): Result<Log, Str> {
  if (left == 0) {
    .Ok(log)
  } else {
    let next = step(ctx, Log { ..log, n: log.n + 1 })?;
    run(ctx, next, left - 1)
  }
}

fn show(r: Result<Log, Str>): Int {
  match (r) {
    .Ok(l) => l.history.length() * 10000 + l.n,
    .Err(e) => 0 - e.length(),
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let kept = Log { leader: .Some("longer"), history: [4], n: 0 };
  let plain = run(ctx, Log { leader: .None, history: [], n: 0 }, 2000);
  let guarded = run(ctx, kept, 3);
  let short = run(ctx, Log { ..kept, leader: .Some("ab") }, 3);
  let refused = run(ctx, Log { ..kept, leader: .Some("bad") }, 3);
  let _ = io.println(host.stdout, "${show(plain)} ${show(guarded)} ${show(short)} ${show(refused)} ${kept.history.length()} ${kept.n}").ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("arm-binding-nothing-guard-early-exit", source) {
        assert_eq!(
            r.stdout, "20002000 10303 40003 -3 1 0\n",
            "{backend}: {}",
            r.stderr
        );
        let (blocks, live) = probed(&r.stderr);
        assert!(
            blocks < 100,
            "{backend}: two thousand pushes allocated {blocks} blocks: the arm that binds \
             nothing handed on a record its siblings still held, and the push copied"
        );
        assert_eq!(live, 0, "{backend}: {live} blocks still live at exit");
    }
}

/// An ordered map of lists built by two thousand inserts at the front of its
/// nodes, so their lists grow past capacity again and again, then thinned
/// and refilled. A snapshot taken halfway still reads back as it was, and
/// every list the map held is released exactly once.
#[test]
fn an_ordered_map_of_lists_grown_thinned_and_refilled_keeps_every_value() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/orderedmap" import * as orderedmap;
from "core/orderedmap" import { OrderedMap };

fn fill<C: Allocator>(ctx: C, m: OrderedMap<Int, [Int]>, i: Int, stop: Int): OrderedMap<Int, [Int]> {
  if (i <= stop) { m } else { fill(ctx, m.insert(ctx, i, [i, i * 2]), i - 1, stop) }
}

fn thin<C: Allocator>(ctx: C, m: OrderedMap<Int, [Int]>, i: Int): OrderedMap<Int, [Int]> {
  if (i <= 0) { m } else { thin(ctx, m.remove(ctx, i), i - 3) }
}

fn total(m: OrderedMap<Int, [Int]>): Int {
  m.fold(fn(acc, k, v) => acc + k + v.length() * 1000000, 0)
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let half = fill(ctx, orderedmap.empty<Int, [Int]>(), 2000, 1000);
  let full = fill(ctx, half, 1000, 0);
  let thinned = thin(ctx, full, 2000);
  let refilled = fill(ctx, thinned, 2000, 0);
  let line = "${half.length()} ${total(half)} ${full.length()} ${total(full)} ${thinned.length()} ${refilled.length()} ${total(refilled)}";
  let _ = io.println(host.stdout, line).ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("ordered-map-grown-thinned-refilled", source) {
        assert_eq!(
            r.stdout, "1000 2001500500 2000 4002001000 1333 2000 4002001000\n",
            "{backend}: {}",
            r.stderr
        );
        let (_, live) = probed(&r.stderr);
        assert_eq!(live, 0, "{backend}: {live} blocks still live at exit");
    }
}

/// Two thousand rounds that each name a lambda over a list and a number and
/// only ever call it. A lambda nothing but calls is never a value anybody
/// holds, so a round builds nothing for it: the rounds allocate no block the
/// list did not.
#[test]
fn a_lambda_that_is_only_called_allocates_nothing() {
    let source = r#"
from "native" import { NativeHost };
from "core/io" import * as io;

fn count(xs: [Int], i: Int, n: Int, acc: Int): Int {
  if (i == n) {
    acc
  } else {
    let pick = fn(k: Int): Int => xs.get(k % 4).withDefault(0) + i;
    count(xs, i + 1, n, acc + pick(i) + pick(i + 1))
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let _ = io.println(host.stdout, "${count([10, 20, 30, 40], 0, 2000, 0)}").ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("only-called-lambda", source) {
        assert_eq!(r.stdout, "4098000\n", "{backend}: {}", r.stderr);
        let (blocks, live) = probed(&r.stderr);
        assert!(
            blocks < 20,
            "{backend}: two thousand rounds allocated {blocks} blocks: each built the \
             lambda it only called"
        );
        assert_eq!(live, 0, "{backend}: {live} blocks still live at exit");
    }
}

/// Two thousand pushes, each made by a lambda the round names and calls with
/// the list. Nothing else holds the list, so every push finds it unique and
/// grows it in place: a block per doubling.
#[test]
fn a_list_handed_to_a_named_lambda_grows_in_place() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;

fn fill<C: Allocator>(ctx: C, xs: [Int], i: Int, n: Int, bias: Int): [Int] {
  if (i == n) {
    xs
  } else {
    let add = fn(c: C, ys: [Int], k: Int): [Int] => ys.push(c, k + bias);
    fill(ctx, add(ctx, xs, i), i + 1, n, bias)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let xs = fill(host.alloc, [], 0, 2000, 7);
  let _ = io.println(host.stdout, "${xs.length()} ${xs.sum()}").ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("named-lambda-push", source) {
        assert_eq!(r.stdout, "2000 2013000\n", "{backend}: {}", r.stderr);
        let (blocks, live) = probed(&r.stderr);
        assert!(
            blocks < 40,
            "{backend}: two thousand pushes allocated {blocks} blocks: the lambda's push \
             found the list shared, or each round built the lambda"
        );
        assert_eq!(live, 0, "{backend}: {live} blocks still live at exit");
    }
}

/// Lambdas over strings the function made, called in some branches and not
/// others, called on their own answer, and one both called and handed to
/// `map`. Every string reads back as written and each is released once.
#[test]
fn named_lambdas_over_counted_values_keep_and_release_them() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

fn describe<C: Allocator>(ctx: C, i: Int, name: Str): Str {
  let tag = str.format(ctx, "${name}-${i}");
  let wrap = fn(c: C, s: Str): Str => str.format(c, "[${tag}:${s}]");
  if (i % 3 == 0) {
    wrap(ctx, "fizz")
  } else if (i % 3 == 1) {
    wrap(ctx, wrap(ctx, "one"))
  } else {
    tag
  }
}

fn mixed<C: Allocator>(ctx: C, xs: [Int], k: Int): Int {
  let scale = fn(x: Int): Int => x * k + xs.length();
  xs.map(ctx, scale).sum() + scale(1)
}

fn all<C: Allocator>(ctx: C, i: Int, out: Str): Str {
  if (i == 400) { out } else { all(ctx, i + 1, describe(ctx, i, str.format(ctx, "n"))) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let line = "${describe(ctx, 0, "n")} ${describe(ctx, 1, "n")} ${describe(ctx, 2, "n")} ${describe(ctx, 3, "n")} ${mixed(ctx, [1, 2, 3], 5)} ${all(ctx, 0, "")}";
  let _ = io.println(host.stdout, line).ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("named-lambdas-counted", source) {
        assert_eq!(
            r.stdout, "[n-0:fizz] [n-1:[n-1:one]] n-2 [n-3:fizz] 47 [n-399:fizz]\n",
            "{backend}: {}",
            r.stderr
        );
        let (_, live) = probed(&r.stderr);
        assert_eq!(live, 0, "{backend}: {live} blocks still live at exit");
    }
}

/// A recursion over `[x, ..rest]` that owns its list hands `rest` on where the
/// list dies. Two thousand steps over a fresh list must drop each head in
/// place rather than copy the tail, while a list another name still holds is
/// copied once and left as it was. A `rest` read some other way gives the
/// same answers as before.
#[test]
fn a_rest_handed_on_by_a_recursion_that_owns_its_list_is_not_copied() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;

fn skip(xs: [Int], n: Int): [Int] {
  match (xs) {
    [] => xs,
    [x, ..rest] => if (x >= n) { xs } else { skip(rest, n) },
  }
}

fn names(xs: [Str], n: Int): [Str] {
  match (xs) {
    [] => xs,
    [x, ..rest] => if (x.length() >= n) { xs } else { names(rest, n) },
  }
}

fn second(xs: [Int]): Int {
  match (xs) {
    [_, ..rest] => match (rest) {
      [y, ..] => y,
      [] => -1,
    },
    [] => -1,
  }
}

fn total(xs: [Int]): Int {
  match (xs) {
    [] => 0,
    [x, ..rest] => x + total(rest),
  }
}

fn after(xs: [Int]): [Int] {
  match (xs) {
    [_, ..rest] => skip(rest, 3),
    [] => xs,
  }
}

fn tailOf(xs: [Int]): [Int] {
  match (xs) {
    [_, ..rest] => rest,
    [] => list.empty<Int>(),
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let fresh = skip(list.range(ctx, 0, 2000), 1990);
  let kept = list.range(ctx, 0, 50);
  let tail = skip(kept, 45);
  let words = list.range(ctx, 0, 300).map(ctx, fn(i) => if (i == 250) { "long word" } else { "w" });
  let found = names(words, 5);
  let line = "${fresh.length()} ${total(fresh)} ${tail.length()} ${total(tail)} ${kept.length()} ${total(kept)} ${found.length()} ${found.get(0).withDefault("")} ${words.length()} ${words.get(0).withDefault("")} ${second(kept)} ${after(kept).length()} ${total(tailOf(kept))}";
  let _ = io.println(host.stdout, line).ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("rest-handed-on", source) {
        assert_eq!(
            r.stdout, "10 19945 5 235 50 1225 50 long word 300 w 1 47 1225\n",
            "{backend}: {}",
            r.stderr
        );
        let (blocks, live) = probed(&r.stderr);
        assert!(
            blocks < 200,
            "{backend}: two thousand steps over a fresh list allocated {blocks} blocks: every \
             step copied the rest"
        );
        assert_eq!(
            live, 0,
            "{backend}: {blocks} blocks allocated and {live} still live at exit"
        );
    }
}

/// A recursion over `[x, ..rest]` whose arm branches before it hands `rest`
/// on: two ways round, three ways round through nested `if`s, by a `match` on
/// the head, and with one way out that drops `rest`. Two thousand steps of
/// each over a fresh list must drop each head in place rather than copy the
/// tail, and a list another name still holds is left as it was.
#[test]
fn a_rest_handed_on_after_a_branch_is_not_copied() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;

fn evens(xs: [Int], acc: Int): Int {
  match (xs) {
    [] => acc,
    [x, ..rest] => if (x % 2 == 0) { evens(rest, acc + 1) } else { evens(rest, acc) },
  }
}

fn bands(xs: [Int], acc: Int): Int {
  match (xs) {
    [] => acc,
    [x, ..rest] => {
      if (x < 10) {
        bands(rest, acc + 1)
      } else if (x < 100) {
        bands(rest, acc + 10)
      } else {
        bands(rest, acc + 100)
      }
    },
  }
}

fn thirds(xs: [Int], acc: Int): Int {
  match (xs) {
    [] => acc,
    [x, ..rest] => match (x % 3) {
      0 => thirds(rest, acc + 1),
      1 => thirds(rest, acc),
      _ => thirds(rest, acc - 1),
    },
  }
}

fn until(xs: [Int], n: Int, acc: Int): Int {
  match (xs) {
    [] => acc,
    [x, ..rest] => if (x >= n) { acc } else { until(rest, n, acc + x) },
  }
}

fn total(xs: [Int]): Int {
  match (xs) {
    [] => 0,
    [x, ..rest] => x + total(rest),
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let a = evens(list.range(ctx, 0, 2000), 0);
  let b = bands(list.range(ctx, 0, 2000), 0);
  let c = thirds(list.range(ctx, 0, 2000), 0);
  let d = until(list.range(ctx, 0, 2000), 1990, 0);
  let kept = list.range(ctx, 0, 50);
  let e = evens(kept, 0);
  let f = bands(kept, 0);
  let g = thirds(kept, 0);
  let h = until(kept, 45, 0);
  let line = "${a} ${b} ${c} ${d} ${e} ${f} ${g} ${h} ${kept.length()} ${total(kept)}";
  let _ = io.println(host.stdout, line).ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("rest-after-a-branch", source) {
        assert_eq!(
            r.stdout, "1000 190910 1 1979055 25 410 1 990 50 1225\n",
            "{backend}: {}",
            r.stderr
        );
        let (blocks, live) = probed(&r.stderr);
        assert!(
            blocks < 200,
            "{backend}: eight thousand steps over fresh lists allocated {blocks} blocks: every \
             step copied the rest"
        );
        assert_eq!(
            live, 0,
            "{backend}: {blocks} blocks allocated and {live} still live at exit"
        );
    }
}

/// Two lists walked together by a `match` on the tuple of both, as
/// `([x, ..xr], [y, ..yr])`: with a way out that reads neither list, and one
/// that reads both. Two thousand steps of each over fresh lists must drop
/// each head in place rather than copy both tails, and lists other names
/// still hold are left as they were.
#[test]
fn rests_matched_out_of_a_tuple_are_not_copied() {
    let source = r#"
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;

fn dot(xs: [Int], ys: [Int], acc: Int): Int {
  match ((xs, ys)) {
    ([x, ..xr], [y, ..yr]) => dot(xr, yr, acc + x * y),
    _ => acc,
  }
}

fn left(xs: [Int], ys: [Int], acc: Int): Int {
  match ((xs, ys)) {
    ([x, ..xr], [y, ..yr]) => left(xr, yr, acc + x - y),
    _ => acc + xs.length() * 1000 + ys.length(),
  }
}

fn total(xs: [Int]): Int {
  match (xs) {
    [] => 0,
    [x, ..rest] => x + total(rest),
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let a = dot(list.range(ctx, 0, 2000), list.range(ctx, 0, 2010), 0);
  let b = left(list.range(ctx, 0, 2005), list.range(ctx, 0, 2000), 0);
  let xs = list.range(ctx, 0, 50);
  let ys = list.range(ctx, 0, 40);
  let c = dot(xs, ys, 0);
  let d = left(ys, xs, 0);
  let line = "${a} ${b} ${c} ${d} ${xs.length()} ${total(xs)} ${ys.length()} ${total(ys)}";
  let _ = io.println(host.stdout, line).ignore();
  .Ok(())
}
"#;
    for (backend, r) in run_each("rests-out-of-a-tuple", source) {
        assert_eq!(
            r.stdout, "2664667000 5000 20540 10 50 1225 40 780\n",
            "{backend}: {}",
            r.stderr
        );
        let (blocks, live) = probed(&r.stderr);
        assert!(
            blocks < 200,
            "{backend}: four thousand steps over fresh lists allocated {blocks} blocks: every \
             step copied the rests"
        );
        assert_eq!(
            live, 0,
            "{backend}: {blocks} blocks allocated and {live} still live at exit"
        );
    }
}

/// How [`arrivals`] writes a record back.
#[derive(Clone, Copy, Debug)]
enum Arrival {
    Plain,
    Guarded,
    Alias,
    Reads,
}

/// A record read out of an ordered map, handed to a step that changes the map
/// inside it, and written back under its key, as `arrive` says: `Plain`
/// writes it back at once; `Guarded` behind a branch on the record, reading
/// the key again after the write, as `cluster.arrive` does; `Alias` under a
/// second key the record holds, so both are kept; `Reads` reads the outer
/// map's length in the same update. Five records, each holding a map of two
/// hundred keys, get `n` arrivals between them. With `kept`, the record as it
/// was before the arrivals is printed after them.
fn arrivals(arrive: Arrival, n: u32, kept: bool) -> String {
    let arrive = match arrive {
        Arrival::Plain => {
            "match (o.nodes.get(to)) {
    .Some(t) => {
      let after = handle(ctx, t, k);
      Outer { ..o, nodes: o.nodes.insert(ctx, t.id, after) }
    },
    .None => o,
  }"
        }
        Arrival::Guarded => {
            "match (o.nodes.get(to)) {
    .Some(t) => if (o.now < 0 || t.n < 0) { o } else {
      let after = handle(ctx, t, k);
      named(Outer { ..o, nodes: o.nodes.insert(ctx, t.id, after), now: o.now + after.n }, t.id)
    },
    .None => o,
  }"
        }
        Arrival::Alias => {
            "match (o.nodes.get(to)) {
    .Some(t) => {
      let after = handle(ctx, t, k);
      Outer { ..o, nodes: o.nodes.insert(ctx, t.alias, after) }
    },
    .None => o,
  }"
        }
        Arrival::Reads => {
            "match (o.nodes.get(to)) {
    .Some(t) => {
      let after = handle(ctx, t, k);
      Outer { ..o, nodes: o.nodes.insert(ctx, t.id, after), now: o.now + o.nodes.length() }
    },
    .None => o,
  }"
        }
    };
    let keep = if kept {
        "let before = o0;"
    } else {
        "let before = Outer { name: \"none\", nodes: orderedmap.empty<Str, Inner>(), now: 0 };"
    };
    format!(
        r#"
from "platform/effect" import {{ Allocator }};
from "native" import {{ NativeHost }};
from "core/io" import * as io;
from "core/orderedmap" import * as orderedmap;
from "core/orderedmap" import {{ OrderedMap }};

struct Inner {{ id: Str, alias: Str, m: OrderedMap<Int, Int>, n: Int }}
struct Outer {{ name: Str, nodes: OrderedMap<Str, Inner>, now: Int }}

fn build<C: Allocator>(ctx: C, m: OrderedMap<Int, Int>, i: Int): OrderedMap<Int, Int> {{
  if (i == 200) {{ m }} else {{ build(ctx, m.insert(ctx, i, 1), i + 1) }}
}}

fn handle<C: Allocator>(ctx: C, x: Inner, k: Int): Inner {{
  Inner {{ ..x, m: x.m.insert(ctx, k, k), n: x.n + 1 }}
}}

fn named(o: Outer, id: Str): Outer {{
  Outer {{ ..o, name: id }}
}}

fn arrive<C: Allocator>(ctx: C, o: Outer, to: Str, k: Int): Outer {{
  {arrive}
}}

fn run<C: Allocator>(ctx: C, o: Outer, names: [Str], i: Int): Outer {{
  if (i == {n}) {{ o }} else {{
    let to = names.get(i % 5).withDefault("none");
    run(ctx, arrive(ctx, o, to, i % 7), names, i + 1)
  }}
}}

fn add<C: Allocator>(ctx: C, m: OrderedMap<Str, Inner>, name: Str): OrderedMap<Str, Inner> {{
  let inner = Inner {{ id: name, alias: name.concat(ctx, "2"), m: build(ctx, orderedmap.empty<Int, Int>(), 0), n: 0 }};
  m.insert(ctx, name, inner)
}}

fn total(o: Outer): Int {{
  o.nodes.fold(fn(acc, _k, x) => acc + x.n * 1000 + x.m.length(), 0)
}}

export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = host.alloc;
  let names = ["a", "b", "c", "d", "e"];
  let nodes = names.foldCtx(ctx, fn(c, m, name) => add(c, m, name), orderedmap.empty<Str, Inner>());
  let o0 = Outer {{ name: "o", nodes: nodes, now: 0 }};
  {keep}
  let o = run(ctx, o0, names, 0);
  let _ = io.println(host.stdout, "${{o.nodes.length()}} ${{total(o)}} ${{o.now}} ${{o.name}} ${{before.nodes.length()}} ${{total(before)}}").ignore();
  .Ok(())
}}
"#
    )
}

/// Two thousand arrivals, each reading a record out of a map, changing the
/// map inside it and writing it back under its key. Nothing else holds the
/// outer value, so the map's slot is the record's only other holder, and every
/// write changes the inner map in place: the arrivals allocate almost nothing
/// the building did not.
#[test]
fn a_record_read_out_of_an_ordered_map_and_written_back_changes_in_place() {
    for (arrive, out) in [
        (Arrival::Plain, "5 2001000 0 o 0 0\n"),
        (Arrival::Guarded, "5 2001000 401000 e 0 0\n"),
    ] {
        let idle = run_each(
            &format!("arrive-{arrive:?}-idle"),
            &arrivals(arrive, 0, false),
        );
        let busy = run_each(
            &format!("arrive-{arrive:?}"),
            &arrivals(arrive, 2000, false),
        );
        for ((backend, idle), (_, busy)) in idle.into_iter().zip(busy) {
            assert_eq!(busy.stdout, out, "{backend} {arrive:?}: {}", busy.stderr);
            let (built, idle_live) = probed(&idle.stderr);
            let (blocks, live) = probed(&busy.stderr);
            assert!(
                blocks < built + 20,
                "{backend} {arrive:?}: two thousand arrivals allocated {} blocks beyond the \
                 {built} building took: an arrival copied the record's map",
                blocks.saturating_sub(built)
            );
            assert_eq!(
                (idle_live, live),
                (0, 0),
                "{backend} {arrive:?}: blocks still live at exit"
            );
        }
    }
}

/// Arrivals that keep the record as it was before them, that write it back
/// under a second key, or that read the outer map's length in the update
/// writing it back. Each sees the maps as the program wrote them.
#[test]
fn a_record_written_back_into_an_ordered_map_keeps_every_readers_view() {
    for (arrive, kept, out) in [
        (Arrival::Plain, true, "5 2001000 0 o 5 1000\n"),
        (Arrival::Guarded, true, "5 2001000 401000 e 5 1000\n"),
        (Arrival::Alias, false, "10 7000 0 o 0 0\n"),
        (Arrival::Reads, false, "5 2001000 10000 o 0 0\n"),
    ] {
        let name = format!("arrive-{arrive:?}-{kept}-held");
        for (backend, r) in run_each(&name, &arrivals(arrive, 2000, kept)) {
            assert_eq!(r.stdout, out, "{backend} {arrive:?} {kept}: {}", r.stderr);
            let (blocks, live) = probed(&r.stderr);
            assert_eq!(
                live, 0,
                "{backend} {arrive:?} {kept}: {blocks} blocks allocated and {live} still live at exit"
            );
        }
    }
}

/// A map of two hundred one-element lists, `kind` `core/map` or
/// `core/orderedmap`, changed `n` times through `how`: `update` with a push, or
/// `take` (`pop` on an ordered map), a push and an `insert` back. Even steps push a list's length onto
/// it, for one of four keys in turn, and odd steps name a key that isn't
/// there. The lambda captures nothing, so it allocates nothing. With `kept`, the map as it was
/// before the changes is printed after them.
fn changed_in_place(kind: &str, how: &str, n: u32, kept: bool) -> String {
    let ty = if kind == "map" { "Map" } else { "OrderedMap" };
    // `OrderedMap.pop` hands the map back as `Map.take` does.
    let (take, some, none) = if kind == "map" {
        ("take", ".Some((xs, rest))", ".None")
    } else {
        ("pop", "(.Some(xs), rest)", "(.None, _)")
    };
    let keep = if kept {
        "let before = m0;"
    } else {
        "let before = maps.empty<Int, [Int]>();"
    };
    format!(
        r#"
from "platform/effect" import {{ Allocator }};
from "native" import {{ NativeHost }};
from "core/io" import * as io;
from "core/{kind}" import * as maps;
from "core/{kind}" import {{ {ty} }};

fn build<C: Allocator>(ctx: C, m: {ty}<Int, [Int]>, i: Int): {ty}<Int, [Int]> {{
  if (i == 200) {{ m }} else {{ build(ctx, m.insert(ctx, i, [i]), i + 1) }}
}}

fn update<C: Allocator>(ctx: C, m: {ty}<Int, [Int]>, k: Int): {ty}<Int, [Int]> {{
  m.updateCtx(ctx, k, fn(c, xs) => xs.push(c, xs.length()))
}}

fn take<C: Allocator>(ctx: C, m: {ty}<Int, [Int]>, k: Int): {ty}<Int, [Int]> {{
  let (found, rest) = m.{take}(ctx, k);
  match (found) {{
    .Some(xs) => rest.insert(ctx, k, xs.push(ctx, xs.length())),
    .None => rest,
  }}
}}

// The plain forms: no `update` or `take`, only `get`, `pop`, `remove` and
// `insert`.
fn got<C: Allocator>(ctx: C, m: {ty}<Int, [Int]>, k: Int): {ty}<Int, [Int]> {{
  match (m.get(k)) {{
    .Some(xs) => m.insert(ctx, k, xs.push(ctx, xs.length())),
    .None => m,
  }}
}}

struct Holder {{
  m: {ty}<Int, [Int]>,
  n: Int,
}}

fn inField<C: Allocator>(ctx: C, h: Holder, k: Int): Holder {{
  match (h.m.get(k)) {{
    .Some(xs) => Holder {{ ..h, m: h.m.insert(ctx, k, xs.push(ctx, xs.length())), n: h.n + 1 }},
    .None => h,
  }}
}}

fn field<C: Allocator>(ctx: C, m: {ty}<Int, [Int]>, k: Int): {ty}<Int, [Int]> {{
  inField(ctx, Holder {{ m: m, n: 0 }}, k).m
}}

fn defaulted<C: Allocator>(ctx: C, m: {ty}<Int, [Int]>, k: Int): {ty}<Int, [Int]> {{
  if (m.has(k)) {{
    let xs = m.get(k).withDefault([]);
    m.insert(ctx, k, xs.push(ctx, xs.length()))
  }} else {{
    m
  }}
}}

fn removed<C: Allocator>(ctx: C, m: {ty}<Int, [Int]>, k: Int): {ty}<Int, [Int]> {{
  match (m.get(k)) {{
    .Some(xs) => m.remove(ctx, k).insert(ctx, k, xs.push(ctx, xs.length())),
    .None => m,
  }}
}}

fn popped<C: Allocator>(ctx: C, m: {ty}<Int, [Int]>, k: Int): {ty}<Int, [Int]> {{
  match (m.pop(ctx, k)) {{
    {some} => rest.insert(ctx, k, xs.push(ctx, xs.length())),
    {none} => m,
  }}
}}

fn checked<C: Allocator>(ctx: C, m: {ty}<Int, [Int]>, k: Int): {ty}<Int, [Int]> {{
  if (m.has(k)) {{
    match (m.pop(ctx, k)) {{
      {some} => rest.insert(ctx, k, xs.push(ctx, xs.length())),
      {none} => maps.empty<Int, [Int]>(),
    }}
  }} else {{
    m
  }}
}}

fn change<C: Allocator>(ctx: C, m: {ty}<Int, [Int]>, i: Int): {ty}<Int, [Int]> {{
  if (i == {n}) {{
    m
  }} else {{
    let k = if (i % 2 == 0) {{ i / 2 % 4 }} else {{ 1000 + i }};
    change(ctx, {how}(ctx, m, k), i + 1)
  }}
}}

fn total<C: Allocator>(ctx: C, m: {ty}<Int, [Int]>): (Int, Int) {{
  m.values(ctx).fold(fn(acc, xs) => (acc.0 + xs.length(), acc.1 + xs.sum()), (0, 0))
}}

export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = host.alloc;
  let m0 = build(ctx, maps.empty<Int, [Int]>(), 0);
  {keep}
  let m = change(ctx, m0, 0);
  let (count, sum) = total(ctx, m);
  let (was, wasSum) = total(ctx, before);
  let _ = io.println(host.stdout, "${{m.length()}} ${{count}} ${{sum}} ${{was}} ${{wasSum}}").ignore();
  .Ok(())
}}
"#
    )
}

/// What [`changed_in_place`] prints after `n` changes: the map's size, how
/// many elements its lists hold and their sum, then the same two for the map
/// kept from before.
fn changed_output(n: u64, kept: bool) -> String {
    let hits = n / 2;
    // Each of the four keys gets `per` pushes: 1, 2, ..., `per`.
    let per = hits / 4;
    let built = 200 * 199 / 2;
    let before = if kept {
        format!("200 {built}")
    } else {
        "0 0".to_string()
    };
    format!(
        "200 {} {} {before}\n",
        200 + hits,
        built + 2 * per * (per + 1)
    )
}

/// Ten thousand changes to a map nothing else holds, half of them to a key
/// that isn't there, through `update` and through `take` and `insert`, on
/// both stdlib maps. Each list comes out with nothing else holding it, so a
/// push grows it in place: the changes allocate a block per doubling, not one
/// per push, and a missing key allocates nothing.
#[test]
fn changing_a_value_in_an_unshared_map_writes_it_in_place() {
    changes_in_place(&["update", "take"]);
}

/// The same changes written with `get`, `pop` and `insert` alone: matched out
/// and inserted back into a map in a local or in a record's field, read with
/// `withDefault` and inserted back, or popped once the map says it holds the
/// key. The compiler and `pop`, not the stdlib's `update`, keep each list
/// unshared.
#[test]
fn changing_a_value_read_out_of_an_unshared_map_writes_it_in_place() {
    changes_in_place(&["got", "field", "defaulted", "checked"]);
}

fn changes_in_place(hows: &[&str]) {
    let mut copied = Vec::new();
    for kind in ["map", "orderedmap"] {
        for &how in hows {
            let name = format!("change-{kind}-{how}");
            let idle = run_each(
                &format!("{name}-idle"),
                &changed_in_place(kind, how, 0, false),
            );
            let busy = run_each(&name, &changed_in_place(kind, how, 10_000, false));
            for ((backend, idle), (_, busy)) in idle.into_iter().zip(busy) {
                assert_eq!(
                    idle.stdout,
                    changed_output(0, false),
                    "{backend} {kind} {how}: {}",
                    idle.stderr
                );
                assert_eq!(
                    busy.stdout,
                    changed_output(10_000, false),
                    "{backend} {kind} {how}: {}",
                    busy.stderr
                );
                let (built, idle_live) = probed(&idle.stderr);
                let (blocks, live) = probed(&busy.stderr);
                if blocks >= built + 100 {
                    copied.push(format!(
                        "{backend} {kind} {how}: {}",
                        blocks.saturating_sub(built)
                    ));
                }
                assert_eq!(
                    (idle_live, live),
                    (0, 0),
                    "{backend} {kind} {how}: blocks still live at exit"
                );
            }
        }
    }
    assert!(
        copied.is_empty(),
        "ten thousand changes allocated this many blocks beyond what building took, where \
         under 100 means nothing copied a value or the path to it: {copied:?}"
    );
}

/// The same changes to a map another value still holds: that value keeps
/// every list as it was.
#[test]
fn changing_a_value_in_a_held_map_keeps_the_other_holders_view() {
    changes_keep_views(&["update", "take"]);
}

/// The plain forms' changes to a held map leave the other holder's view too,
/// and so do a value read with `withDefault`, or popped, and inserted back.
#[test]
fn changing_a_value_read_out_of_a_held_map_keeps_the_other_holders_view() {
    changes_keep_views(&["got", "field", "defaulted", "removed", "popped", "checked"]);
}

fn changes_keep_views(hows: &[&str]) {
    for kind in ["map", "orderedmap"] {
        for &how in hows {
            let name = format!("change-{kind}-{how}-held");
            for (backend, r) in run_each(&name, &changed_in_place(kind, how, 3000, true)) {
                assert_eq!(
                    r.stdout,
                    changed_output(3000, true),
                    "{backend} {kind} {how}: {}",
                    r.stderr
                );
                let (blocks, live) = probed(&r.stderr);
                assert_eq!(
                    live, 0,
                    "{backend} {kind} {how}: {blocks} blocks allocated and {live} still live at exit"
                );
            }
        }
    }
}

/// A program whose record keeps a map in a field and changes it once per
/// operation, through a `match` whose arms change the map in different ways:
/// a `Put` reads the key's count and inserts one more, and a `Delete` removes
/// a key. `how` is `direct` for the match written in the record update,
/// `helpers` for the same match behind `apply` and `write` functions, or one
/// of [`ARM_SHAPES`]. Half of the `n` operations put one of four keys the map
/// holds, the rest delete a key it doesn't hold. With `kept`, the record from
/// before the operations stays alive and its map is printed too.
fn changed_through_arms(kind: &str, how: &str, n: u32, kept: bool) -> String {
    let ty = if kind == "map" { "Map" } else { "OrderedMap" };
    let keep = if kept {
        "n0"
    } else {
        "Node { applied: 0, store: maps.empty<Int, Int>() }"
    };
    let store = match how {
        "direct" => {
            "match (op) {
      .Put(key) => node.store.insert(ctx, key, node.store.get(key).withDefault(0) + 1),
      .Delete(key) => node.store.remove(ctx, key),
    }"
        }
        "helpers" => "apply(ctx, node.store, op)",
        "branched" => {
            "match (op) {
      .Put(key) => node.store.insert(ctx, key, node.store.get(key).withDefault(0) + if (key < 0) { 0 } else { 1 }),
      .Delete(key) => if (key < 0) { node.store } else { node.store.remove(ctx, key) },
    }"
        }
        "guarded" => {
            "match (op) {
      .Put(key) if node.store.has(key) => node.store.insert(ctx, key, node.store.get(key).withDefault(0) + 1),
      .Put(key) => node.store.insert(ctx, key, 1),
      .Delete(key) => node.store.remove(ctx, key),
    }"
        }
        "sized" => {
            "match (op) {
      .Put(key) => node.store.insert(ctx, key, node.store.get(key).withDefault(0) + match (key) { 0 => 1, _ => key / key }),
      .Delete(key) => if ([node.store.size].length() < 0) { node.store } else { node.store.remove(ctx, key) },
    }"
        }
        _ => {
            "match (op) {
      .Put(key) => if (holds(node.store, key)) { node.store.insert(ctx, key, node.store.get(key).withDefault(0) + 1) } else { maps.empty<Int, Int>() },
      .Delete(key) => node.store.remove(ctx, key),
    }"
        }
    };
    format!(
        r#"
from "platform/effect" import {{ Allocator }};
from "native" import {{ NativeHost }};
from "core/io" import * as io;
from "core/{kind}" import * as maps;
from "core/{kind}" import {{ {ty} }};

enum Op {{ Put(Int), Delete(Int) }}

struct Node {{
  applied: Int,
  store: {ty}<Int, Int>,
}}

fn build<C: Allocator>(ctx: C, m: {ty}<Int, Int>, i: Int): {ty}<Int, Int> {{
  if (i == 200) {{ m }} else {{ build(ctx, m.insert(ctx, i, 1), i + 1) }}
}}

fn write<C: Allocator>(ctx: C, store: {ty}<Int, Int>, key: Int): {ty}<Int, Int> {{
  let count = store.get(key).withDefault(0);
  store.insert(ctx, key, count + 1)
}}

fn apply<C: Allocator>(ctx: C, store: {ty}<Int, Int>, op: Op): {ty}<Int, Int> {{
  match (op) {{
    .Put(key) => write(ctx, store, key),
    .Delete(key) => store.remove(ctx, key),
  }}
}}

// Called from two places, so it stays a call.
fn holds(m: {ty}<Int, Int>, k: Int): Bool {{
  match (m.get(k)) {{
    .Some(v) => v > 0 || k < 0,
    .None => false,
  }}
}}

fn step<C: Allocator>(ctx: C, node: Node, op: Op): Node {{
  Node {{
    ..node,
    applied: node.applied + 1,
    store: {store},
  }}
}}

fn run<C: Allocator>(ctx: C, node: Node, i: Int): Node {{
  if (i == {n}) {{
    node
  }} else {{
    let op = if (i % 2 == 0) {{ Op.Put(i / 2 % 4) }} else {{ Op.Delete(1000 + i) }};
    run(ctx, step(ctx, node, op), i + 1)
  }}
}}

fn total<C: Allocator>(ctx: C, m: {ty}<Int, Int>): Int {{
  m.values(ctx).sum()
}}

export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = host.alloc;
  let n0 = Node {{ applied: 0, store: build(ctx, maps.empty<Int, Int>(), 0) }};
  let before = {keep};
  let after = run(ctx, n0, 0);
  let _ = holds(after.store, 0);
  let _ = io.println(host.stdout, "${{after.applied}} ${{after.store.length()}} ${{total(ctx, after.store)}} ${{before.store.length()}} ${{total(ctx, before.store)}}").ignore();
  .Ok(())
}}
"#
    )
}

/// What [`changed_through_arms`] prints after `n` operations: how many ran,
/// the map's size and the sum of its counts, then the same two for the map
/// kept from before.
fn changed_through_arms_output(n: u64, kept: bool) -> String {
    let before = if kept { "200 200" } else { "0 0" };
    format!("{n} 200 {} {before}\n", 200 + n / 2)
}

/// Ten thousand operations on a map in a record's field, each a `Put` or a
/// `Delete` chosen by a `match`, written in the record update, behind helper
/// functions, or with an `if` in an arm, on both stdlib maps. Nothing else holds the map, so a
/// `Put` writes the count in place and a `Delete` of a missing key allocates
/// nothing: the operations allocate almost nothing beyond building the map.
#[test]
fn changing_a_map_field_through_match_arms_writes_it_in_place() {
    let mut copied = Vec::new();
    for kind in ["map", "orderedmap"] {
        for how in ["direct", "helpers", "branched"] {
            let name = format!("arms-{kind}-{how}");
            let idle = run_each(
                &format!("{name}-idle"),
                &changed_through_arms(kind, how, 0, false),
            );
            let busy = run_each(&name, &changed_through_arms(kind, how, 10_000, false));
            for ((backend, idle), (_, busy)) in idle.into_iter().zip(busy) {
                assert_eq!(
                    idle.stdout,
                    changed_through_arms_output(0, false),
                    "{backend} {kind} {how}: {}",
                    idle.stderr
                );
                assert_eq!(
                    busy.stdout,
                    changed_through_arms_output(10_000, false),
                    "{backend} {kind} {how}: {}",
                    busy.stderr
                );
                let (built, idle_live) = probed(&idle.stderr);
                let (blocks, live) = probed(&busy.stderr);
                if blocks >= built + 100 {
                    copied.push(format!(
                        "{backend} {kind} {how}: {}",
                        blocks.saturating_sub(built)
                    ));
                }
                assert_eq!(
                    (idle_live, live),
                    (0, 0),
                    "{backend} {kind} {how}: blocks still live at exit"
                );
            }
        }
    }
    assert!(
        copied.is_empty(),
        "ten thousand operations allocated this many blocks beyond what building took, where \
         under 100 means no operation copied the map: {copied:?}"
    );
}

/// Shapes of [`changed_through_arms`] that read the map in a guard, in a list
/// built in a condition, or both in a call and then in an `insert` on one
/// path while only in the call on another.
const ARM_SHAPES: [&str; 3] = ["guarded", "sized", "shared"];

/// The same operations while the record from before them stays alive: its
/// map keeps every count as it was. So do operations that read the map in a
/// guard, in a list built in a condition, or both in a call and an `insert`
/// on one path while only in the call on another; their final map is right
/// too, and they free every block.
#[test]
fn changing_a_held_map_field_through_match_arms_keeps_the_old_view() {
    for kind in ["map", "orderedmap"] {
        for how in ["direct", "helpers", "branched"]
            .into_iter()
            .chain(ARM_SHAPES)
        {
            let name = format!("arms-{kind}-{how}-held");
            for (backend, r) in run_each(&name, &changed_through_arms(kind, how, 3000, true)) {
                assert_eq!(
                    r.stdout,
                    changed_through_arms_output(3000, true),
                    "{backend} {kind} {how}: {}",
                    r.stderr
                );
                let (blocks, live) = probed(&r.stderr);
                assert_eq!(
                    live, 0,
                    "{backend} {kind} {how}: {blocks} blocks allocated and {live} still live at exit"
                );
            }
        }
    }
}

/// A program whose record keeps a map in a field next to an optional leader,
/// and whose every step matches on the leader and, in the arm that binds it,
/// hands the whole record on to something that changes the map: one more
/// count for a key. `how` picks the arm: `drawn` takes the record apart in a
/// call bound by `let` first, `call` hands it to a function, `update` makes it
/// an update's base, `bound` puts it in a `let`, `field` hands its map field
/// to a function, and `jump` passes it on to the next step of a loop. With
/// `kept`, the record from before the steps stays alive and its map is printed
/// too.
fn handed_on_from_an_arm(kind: &str, how: &str, n: u32, kept: bool) -> String {
    let ty = if kind == "map" { "Map" } else { "OrderedMap" };
    let keep = if kept {
        "c0"
    } else {
        "Cluster { now: 0, leader: .None, links: maps.empty<Int, Int>() }"
    };
    let arm = match how {
        "drawn" => "{ let (k, a) = draw(cluster); send(ctx, a, k, leader) }",
        "call" => "send(ctx, cluster, cluster.now % 200, leader)",
        "update" => {
            "Cluster { ..cluster, now: cluster.now + 1, links: bump(ctx, cluster.links, cluster.now % 200, leader) }"
        }
        "bound" => "{ let c = cluster; send(ctx, c, c.now % 200, leader) }",
        _ => {
            "Cluster { now: cluster.now + 1, leader: .Some(leader), links: bump(ctx, cluster.links, cluster.now % 200, leader) }"
        }
    };
    let run = if how == "jump" {
        "fn run<C: Allocator>(ctx: C, cluster: Cluster, i: Int): Cluster {
  if (i == STEPS) {
    cluster
  } else {
    let c = send(ctx, cluster, i % 200, \"node-1\");
    match (c.leader) {
      .Some(leader) => run(ctx, c, i + 1 + 0 * leader.length()),
      .None => c,
    }
  }
}"
        .to_string()
    } else {
        format!(
            "fn request<C: Allocator>(ctx: C, cluster: Cluster): Cluster {{
  match (cluster.leader) {{
    .Some(leader) => {arm},
    .None => cluster,
  }}
}}

fn run<C: Allocator>(ctx: C, cluster: Cluster, i: Int): Cluster {{
  if (i == STEPS) {{ cluster }} else {{ run(ctx, request(ctx, cluster), i + 1) }}
}}"
        )
    }
    .replace("STEPS", &n.to_string());
    format!(
        r#"
from "platform/effect" import {{ Allocator }};
from "native" import {{ NativeHost }};
from "core/io" import * as io;
from "core/str" import * as str;
from "core/{kind}" import * as maps;
from "core/{kind}" import {{ {ty} }};

struct Cluster {{
  now: Int,
  leader: Option<Str>,
  links: {ty}<Int, Int>,
}}

fn build<C: Allocator>(ctx: C, m: {ty}<Int, Int>, i: Int): {ty}<Int, Int> {{
  if (i == 200) {{ m }} else {{ build(ctx, m.insert(ctx, i, 1), i + 1) }}
}}

fn bump<C: Allocator>(ctx: C, m: {ty}<Int, Int>, k: Int, to: Str): {ty}<Int, Int> {{
  m.insert(ctx, k, m.get(k).withDefault(0) + to.length())
}}

fn send<C: Allocator>(ctx: C, c: Cluster, k: Int, to: Str): Cluster {{
  Cluster {{ ..c, now: c.now + 1, links: bump(ctx, c.links, k, to) }}
}}

fn draw(cluster: Cluster): (Int, Cluster) {{
  (cluster.now % 200, Cluster {{ ..cluster, now: cluster.now }})
}}

{run}

fn total<C: Allocator>(ctx: C, m: {ty}<Int, Int>): Int {{
  m.values(ctx).sum()
}}

export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = host.alloc;
  let c0 = Cluster {{ now: 0, leader: .Some(str.format(ctx, "node-${{1}}")), links: build(ctx, maps.empty<Int, Int>(), 0) }};
  let before = {keep};
  let after = run(ctx, c0, 0);
  let _ = io.println(host.stdout, "${{after.now}} ${{after.links.length()}} ${{total(ctx, after.links)}} ${{before.links.length()}} ${{total(ctx, before.links)}}").ignore();
  .Ok(())
}}
"#
    )
}

/// What [`handed_on_from_an_arm`] prints after `n` steps: how many ran, the
/// map's size and the sum of its counts, then the same two for the map kept
/// from before.
fn handed_on_output(n: u64, kept: bool) -> String {
    let before = if kept { "200 200" } else { "0 0" };
    format!("{n} 200 {} {before}\n", 200 + 6 * n)
}

/// The arms [`handed_on_from_an_arm`] can take.
const HANDED_ON: [&str; 6] = ["drawn", "call", "update", "bound", "field", "jump"];

/// Ten thousand steps that each match on a record's leader and, in the arm
/// that binds it, hand the record on to something that changes its map, on
/// both stdlib maps. The name the arm binds is a word of the record, but
/// nothing else holds the record, so each change writes the map in place: the
/// steps allocate almost nothing beyond building the map.
#[test]
fn a_record_handed_on_from_the_arm_of_a_match_on_its_field_is_changed_in_place() {
    let mut copied = Vec::new();
    for kind in ["map", "orderedmap"] {
        for how in HANDED_ON {
            let name = format!("handed-{kind}-{how}");
            let idle = run_each(
                &format!("{name}-idle"),
                &handed_on_from_an_arm(kind, how, 0, false),
            );
            let busy = run_each(&name, &handed_on_from_an_arm(kind, how, 10_000, false));
            for ((backend, idle), (_, busy)) in idle.into_iter().zip(busy) {
                assert_eq!(
                    idle.stdout,
                    handed_on_output(0, false),
                    "{backend} {kind} {how}: {}",
                    idle.stderr
                );
                assert_eq!(
                    busy.stdout,
                    handed_on_output(10_000, false),
                    "{backend} {kind} {how}: {}",
                    busy.stderr
                );
                let (built, idle_live) = probed(&idle.stderr);
                let (blocks, live) = probed(&busy.stderr);
                if blocks >= built + 100 {
                    copied.push(format!(
                        "{backend} {kind} {how}: {}",
                        blocks.saturating_sub(built)
                    ));
                }
                assert_eq!(
                    (idle_live, live),
                    (0, 0),
                    "{backend} {kind} {how}: blocks still live at exit"
                );
            }
        }
    }
    assert!(
        copied.is_empty(),
        "ten thousand steps allocated this many blocks beyond what building took, where \
         under 100 means no step copied the map: {copied:?}"
    );
}

/// The same steps while the record from before them stays alive: its map
/// keeps every count as it was, the final map is right, and every block is
/// freed.
#[test]
fn a_held_record_handed_on_from_the_arm_of_a_match_keeps_its_view() {
    for kind in ["map", "orderedmap"] {
        for how in HANDED_ON {
            let name = format!("handed-{kind}-{how}-held");
            for (backend, r) in run_each(&name, &handed_on_from_an_arm(kind, how, 3000, true)) {
                assert_eq!(
                    r.stdout,
                    handed_on_output(3000, true),
                    "{backend} {kind} {how}: {}",
                    r.stderr
                );
                let (blocks, live) = probed(&r.stderr);
                assert_eq!(
                    live, 0,
                    "{backend} {kind} {how}: {blocks} blocks allocated and {live} still live at exit"
                );
            }
        }
    }
}

/// A program that builds a map of 200 keys, `core/map`'s or
/// `core/orderedmap`'s by `kind`, and then, `n` times, removes a key it holds
/// and puts it back. With `kept`, the map from before stays alive and its
/// size and sum are printed too.
fn removed_and_restored(kind: &str, n: u32, kept: bool) -> String {
    let ty = if kind == "map" { "Map" } else { "OrderedMap" };
    let keep = if kept { "m0" } else { "maps.empty<Int, Int>()" };
    format!(
        r#"
from "platform/effect" import {{ Allocator }};
from "native" import {{ NativeHost }};
from "core/io" import * as io;
from "core/{kind}" import * as maps;
from "core/{kind}" import {{ {ty} }};

fn build<C: Allocator>(ctx: C, m: {ty}<Int, Int>, i: Int): {ty}<Int, Int> {{
  if (i == 200) {{ m }} else {{ build(ctx, m.insert(ctx, i, 1), i + 1) }}
}}

fn churn<C: Allocator>(ctx: C, m: {ty}<Int, Int>, i: Int): {ty}<Int, Int> {{
  if (i == {n}) {{
    m
  }} else {{
    let k = i * 7 % 200;
    churn(ctx, m.remove(ctx, k).insert(ctx, k, 2), i + 1)
  }}
}}

fn total<C: Allocator>(ctx: C, m: {ty}<Int, Int>): Int {{
  m.values(ctx).sum()
}}

export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = host.alloc;
  let m0 = build(ctx, maps.empty<Int, Int>(), 0);
  let before = {keep};
  let after = churn(ctx, m0, 0);
  let _ = io.println(host.stdout, "${{after.length()}} ${{total(ctx, after)}} ${{before.length()}} ${{total(ctx, before)}}").ignore();
  .Ok(())
}}
"#
    )
}

/// Ten thousand removals of a key a map holds, each followed by putting the
/// key back, on both stdlib maps. Nothing else holds the map, so each removal
/// writes the path down to the key in place: the churn allocates almost
/// nothing beyond building the map. Held, the old map keeps every key.
#[test]
fn removing_a_held_key_from_an_unshared_map_writes_it_in_place() {
    let mut copied = Vec::new();
    for kind in ["map", "orderedmap"] {
        let idle = run_each(
            &format!("removed-{kind}-idle"),
            &removed_and_restored(kind, 0, false),
        );
        let busy = run_each(
            &format!("removed-{kind}"),
            &removed_and_restored(kind, 10_000, false),
        );
        let held = run_each(
            &format!("removed-{kind}-held"),
            &removed_and_restored(kind, 3000, true),
        );
        for (((backend, idle), (_, busy)), (_, held)) in idle.into_iter().zip(busy).zip(held) {
            assert_eq!(
                idle.stdout, "200 200 0 0\n",
                "{backend} {kind}: {}",
                idle.stderr
            );
            assert_eq!(
                busy.stdout, "200 400 0 0\n",
                "{backend} {kind}: {}",
                busy.stderr
            );
            assert_eq!(
                held.stdout, "200 400 200 200\n",
                "{backend} {kind}: {}",
                held.stderr
            );
            let (built, idle_live) = probed(&idle.stderr);
            let (blocks, live) = probed(&busy.stderr);
            let (_, held_live) = probed(&held.stderr);
            assert_eq!(
                (idle_live, live, held_live),
                (0, 0, 0),
                "{backend} {kind}: blocks still live at exit"
            );
            if blocks >= built + 100 {
                copied.push(format!(
                    "{backend} {kind}: {}",
                    blocks.saturating_sub(built)
                ));
            }
        }
    }
    assert!(
        copied.is_empty(),
        "ten thousand removals allocated this many blocks beyond what building took, where \
         under 100 means none copied the map: {copied:?}"
    );
}

/// A program that stores records of two `Str`s with `push`, `insertAt` and
/// `replaceAt`, an index outside the list included, and through both stdlib
/// maps' `insert` and `remove` over 40 keys. With `kept`, it reads each record
/// it stored again afterwards, and it holds the list and maps from before
/// and reads them too.
fn moved_in(kept: bool) -> String {
    format!(
        r#"
from "platform/effect" import {{ Allocator }};
from "native" import {{ NativeHost }};
from "core/io" import * as io;
from "core/list" import * as list;
from "core/map" import * as map;
from "core/orderedmap" import * as orderedmap;

struct Pair {{ a: Str, b: Str }}

fn item<C: Allocator>(ctx: C, k: Int): Pair {{
  Pair {{ a: "a".repeat(ctx, k), b: "b".repeat(ctx, k + 1) }}
}}

fn size(p: Pair): Int {{
  p.a.length() + p.b.length()
}}

fn sizes(xs: [Pair]): Int {{
  xs.sumOf(fn(p) => size(p))
}}

fn listed<C: Allocator>(ctx: C, keep: Bool): (Int, Int, Int) {{
  let xs = [item(ctx, 1), item(ctx, 2)];
  let p = item(ctx, 3);
  let q = item(ctx, 4);
  let r = item(ctx, 5);
  let o = item(ctx, 6);
  let held = if (keep) {{ xs }} else {{ [] }};
  let ys = xs.push(ctx, p).insertAt(ctx, 0, q).replaceAt(ctx, 1, r).replaceAt(ctx, 99, o);
  let again = if (keep) {{ size(p) + size(q) + size(r) + size(o) }} else {{ 0 }};
  (sizes(ys), sizes(held), again)
}}

fn mapped<C: Allocator>(ctx: C, keep: Bool): (Int, Int, Int, Int) {{
  let entries = list.range(ctx, 0, 40).mapCtx(ctx, fn(c, i) => (i, item(c, i % 5 + 1)));
  let m = map.of(ctx, entries);
  let p = item(ctx, 3);
  let q = item(ctx, 4);
  let held = if (keep) {{ m }} else {{ map.empty<Int, Pair>() }};
  let n = m.insert(ctx, 40, p).insert(ctx, 7, q).remove(ctx, 11).remove(ctx, 23);
  let again = if (keep) {{ size(p) + size(q) }} else {{ 0 }};
  (n.length(), sizes(n.values(ctx)), sizes(held.values(ctx)), again)
}}

fn ordered<C: Allocator>(ctx: C, keep: Bool): (Int, Int, Int, Int) {{
  let entries = list.range(ctx, 0, 40).mapCtx(ctx, fn(c, i) => (i, item(c, i % 5 + 1)));
  let m = orderedmap.of(ctx, entries);
  let p = item(ctx, 3);
  let q = item(ctx, 4);
  let held = if (keep) {{ m }} else {{ orderedmap.empty<Int, Pair>() }};
  let n = m.insert(ctx, 40, p).insert(ctx, 7, q).remove(ctx, 11).remove(ctx, 23);
  let again = if (keep) {{ size(p) + size(q) }} else {{ 0 }};
  (n.length(), sizes(n.values(ctx)), sizes(held.values(ctx)), again)
}}

export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = host.alloc;
  let (a, b, c) = listed(ctx, {kept});
  let _ = io.println(host.stdout, "${{a}} ${{b}} ${{c}}").ignore();
  let (d, e, f, g) = mapped(ctx, {kept});
  let _ = io.println(host.stdout, "${{d}} ${{e}} ${{f}} ${{g}}").ignore();
  let (h, i, j, k) = ordered(ctx, {kept});
  let _ = io.println(host.stdout, "${{h}} ${{i}} ${{j}} ${{k}}").ignore();
  .Ok(())
}}
"#
    )
}

/// **A record stored in a list or a map reads back whole, whoever else holds
/// it.** `push`, `insertAt` and `replaceAt` take the record they store, and a
/// caller that reads it again keeps its own. An index outside the list
/// stores nothing and lets the record go. Nothing is left live at exit, and
/// the heap check finds nothing freed twice.
#[test]
fn a_record_stored_in_a_list_or_a_map_reads_back_whoever_holds_it() {
    // `item(k)` has `2k + 1` bytes; the maps hold key `i` at `item(i % 5 + 1)`.
    let built: u64 = (0..40u64).map(|i| 2 * (i % 5 + 1) + 1).sum();
    let gone = |k: u64| 2 * (k % 5 + 1) + 1;
    let after = built - gone(7) - gone(11) - gone(23) + 7 + 9;
    for kept in [false, true] {
        let (list_held, list_again, map_held, map_again) = if kept {
            (8, 40, built, 16)
        } else {
            (0, 0, 0, 0)
        };
        let want = format!(
            "32 {list_held} {list_again}\n39 {after} {map_held} {map_again}\n39 {after} {map_held} \
             {map_again}\n"
        );
        let name = if kept { "moved-in-kept" } else { "moved-in" };
        for (backend, ran) in run_each(name, &moved_in(kept)) {
            assert_eq!(ran.stdout, want, "{backend} kept={kept}: {}", ran.stderr);
            assert_eq!(ran.status, 0, "{backend} kept={kept}: {}", ran.stderr);
            let (_, live) = probed(&ran.stderr);
            assert_eq!(live, 0, "{backend} kept={kept}: blocks still live at exit");
        }
    }
}
