//! A field taken out of a record its function is done with: what it answers,
//! and that every field is released once, under the heap check, on
//! JavaScript and on every native backend this toolchain has built in; and
//! what a step costs against taking the record apart with a match.

use crate::collection_costs::per_op;
use crate::match_moves::passes;

/// A field handed to a function that keeps it, out of a record nothing reads
/// again: as a parameter, a `let`, a record with a boxed field, beside a read
/// of another field, and before a `?` that fails.
#[test]
fn a_field_taken_out_of_a_dying_record_is_released_once() {
    let test = r#"
struct Held { name: Str, tag: Str, n: Int }

struct Chain { name: Str, next: Option<Chain> }

fn held<C: Allocator>(ctx: C, n: Int): Held {
    Held { name: str.format(ctx, "n${n}"), tag: str.format(ctx, "t${n}"), n: n }
}

fn keep(s: Str): Str {
    s
}

fn joined<C: Allocator>(ctx: C, a: Str, b: Str): Str {
    str.format(ctx, "${a}+${b}")
}

fn named(h: Held): Str {
    keep(h.name)
}

fn bound<C: Allocator>(ctx: C, h: Held): Str {
    let s = h.name;
    joined(ctx, s, "x")
}

fn beside<C: Allocator>(ctx: C, h: Held): Str {
    str.format(ctx, "${h.tag}/${keep(h.name)}")
}

fn first(c: Chain): Str {
    keep(c.name)
}

fn small(n: Int): Result<Str, Str> {
    if (n < 5) { .Ok("small") } else { .Err("big") }
}

fn checked<C: Allocator>(ctx: C, h: Held): Result<Str, Str> {
    .Ok(joined(ctx, h.name, small(h.n)?))
}

fn either<C: Allocator>(ctx: C, h: Held, left: Bool): Str {
    if (left) { keep(h.name) } else { keep(h.tag) }
}

test "the field each function keeps" {
    let ctx = context { Allocator: alloc() };
    assert.equal(named(held(ctx, 1)), "n1");
    assert.equal(bound(ctx, held(ctx, 2)), "n2+x");
    assert.equal(beside(ctx, held(ctx, 3)), "t3/n3");
    let tail = Chain { name: str.format(ctx, "b"), next: .None };
    assert.equal(first(Chain { name: str.format(ctx, "a"), next: .Some(tail) }), "a");
    assert.equal(checked(ctx, held(ctx, 4)), .Ok("n4+small"));
    assert.equal(checked(ctx, held(ctx, 6)), .Err("big"));
    assert.equal(either(ctx, held(ctx, 7), true), "n7");
    assert.equal(either(ctx, held(ctx, 8), false), "t8");
}
"#;
    passes("field-moves", test, 1);
}

/// A field past the sixty-fourth, taken out of a record nothing reads again.
#[test]
fn a_field_past_the_sixty_fourth_is_released_once() {
    let fields: Vec<String> = (0..65).map(|i| format!("p{i}: Str")).collect();
    let values: Vec<String> = (0..65)
        .map(|i| format!("p{i}: str.format(ctx, \"v{i}\")"))
        .collect();
    let test = format!(
        r#"
struct Wide {{ {} }}

fn wide<C: Allocator>(ctx: C): Wide {{
    Wide {{ {} }}
}}

fn keep(s: Str): Str {{
    s
}}

fn last(w: Wide): Str {{
    keep(w.p64)
}}

test "the last field" {{
    let ctx = context {{ Allocator: alloc() }};
    assert.equal(last(wide(ctx)), "v64");
}}
"#,
        fields.join(", "),
        values.join(", ")
    );
    passes("wide-field-moves", &test, 1);
}

/// One step: a record whose field is handed on, by a read of the field or by
/// a match that takes the record apart.
const STEPS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Carry { kept: Str, left: Str, n: Int }

fn carry(s: Str, other: Str, k: Int): Carry {
  Carry { kept: s, left: other, n: k }
}

fn read(c: Carry, other: Str, k: Int): Int {
  if (k == 0) { c.kept.length() } else { read(carry(c.kept, other, k), other, k - 1) }
}

fn matched(c: Carry, other: Str, k: Int): Int {
  match (c) {
    Carry { kept, left: _, n: _ } => if (k == 0) { kept.length() } else { matched(carry(kept, other, k), other, k - 1) },
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let ops = args[1].andThen(fn(s) => s.toInt()).withDefault(0);
  let mode = args.first().withDefault("none");
  let x = "ab".repeat(ctx, 2);
  let y = "cd".repeat(ctx, 2);
  let answer = if (mode == "read") {
    read(carry(x, y, 0), y, ops)
  } else if (mode == "matched") {
    matched(carry(x, y, 0), y, ops)
  } else {
    0
  };
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// **A field read out of a dying record costs what taking it apart does.**
/// The field took a count of its own and the whole record was released
/// after, a retain and a release of the field a step more than the match:
/// 87 instructions against 59 on the copy-and-patch backend, and 31 against
/// 19 on LLVM. Moved, it is 57 and 18.
#[test]
fn a_field_read_out_of_a_dying_record_costs_what_taking_it_apart_does() {
    const OPS: u64 = 500_000;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("field-steps", STEPS);
        let n = OPS.to_string();
        let args = [n.as_str()];
        let (read, _) = per_op(backend, &binary, "read", &args, OPS, "4\n");
        let (matched, _) = per_op(backend, &binary, "matched", &args, OPS, "4\n");
        eprintln!("{backend}: read {read:?}, matched {matched:?} instructions a step");
        if let (Some(read), Some(matched)) = (read, matched) {
            if read > matched + 10 {
                failures.push(format!(
                    "{backend}: reading the field is {read} instructions a step against {matched}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A path read out of a record, a tuple, an enum's payload or a list, changed
/// and written back, with and without a second holder of what it was read
/// from: the values are the same either way, on every backend, and every
/// block is released once.
#[test]
fn a_path_changed_and_written_back_answers_the_same_values() {
    let test = r#"
from "core/list" import * as list;

struct Inner { items: [Int], other: Str }

struct Nested { inner: Inner, count: Int }

struct Flat { a: [Int], b: [Int], n: Int }

struct Held { held: Option<[Int]>, count: Int }

struct Grid { rows: [[Int]], count: Int }

fn nested<C: Allocator>(ctx: C, s: Nested, i: Int): Nested {
    Nested {
        inner: Inner { items: s.inner.items.replaceAt(ctx, i, i + 10), other: s.inner.other },
        count: s.count + 1,
    }
}

fn updated<C: Allocator>(ctx: C, s: Nested, i: Int): Nested {
    Nested { ..s, inner: Inner { ..s.inner, items: s.inner.items.push(ctx, i) } }
}

fn flat<C: Allocator>(ctx: C, f: Flat, i: Int): Flat {
    Flat { a: f.a.replaceAt(ctx, i, i), b: f.b.replaceAt(ctx, i, f.n), n: f.n + 1 }
}

fn tupled<C: Allocator>(ctx: C, t: (([Int], Int), Str), i: Int): (([Int], Int), Str) {
    let inner = t.0;
    ((inner.0.replaceAt(ctx, i, i), inner.1 + 1), t.1)
}

fn held<C: Allocator>(ctx: C, h: Held, i: Int): Held {
    let next: Option<[Int]> = match (h.held) {
        .Some(xs) => .Some(xs.replaceAt(ctx, i, i)),
        .None => .None,
    };
    Held { held: next, count: h.count + 1 }
}

fn row<C: Allocator>(ctx: C, g: Grid, r: Int, i: Int): Grid {
    let line = g.rows.getOr(r, []);
    Grid { rows: g.rows.replaceAt(ctx, r, line.replaceAt(ctx, i, i)), count: g.count + 1 }
}

fn cell<C: Allocator>(ctx: C, g: Grid, r: Int, i: Int): Grid {
    let line = g.rows.get(r).withDefault([]);
    Grid { rows: g.rows.replaceAt(ctx, r, line.push(ctx, i)), count: g.count }
}

fn outside<C: Allocator>(ctx: C, g: Grid, i: Int): Grid {
    let line = g.rows.getOr(9, [7]);
    Grid { rows: g.rows.replaceAt(ctx, 9, line.push(ctx, i)), count: line.length() }
}

test "a record two fields deep" {
    let ctx = context { Allocator: alloc() };
    let s = Nested { inner: Inner { items: list.repeat(ctx, 0, 3), other: str.format(ctx, "o") }, count: 0 };
    let once = nested(ctx, s, 1);
    assert.equal(once.inner.items, [0, 11, 0]);
    assert.equal(once.inner.other, "o");
    assert.equal(once.count, 1);
    let kept = Nested { inner: Inner { items: [1, 2], other: "k" }, count: 5 };
    let changed = nested(ctx, kept, 0);
    assert.equal(changed.inner.items, [10, 2]);
    assert.equal(kept.inner.items, [1, 2]);
    assert.equal(updated(ctx, kept, 3).inner.items, [1, 2, 3]);
    assert.equal(kept.inner.items, [1, 2]);
}

test "two fields of one record" {
    let ctx = context { Allocator: alloc() };
    let f = Flat { a: list.repeat(ctx, 0, 2), b: list.repeat(ctx, 0, 2), n: 4 };
    let g = flat(ctx, f, 1);
    assert.equal((g.a, g.b, g.n), ([0, 1], [0, 4], 5));
    assert.equal((f.a, f.b), ([0, 0], [0, 0]));
}

test "a tuple inside a tuple" {
    let ctx = context { Allocator: alloc() };
    let t = ((list.repeat(ctx, 0, 2), 1), str.format(ctx, "t"));
    let u = tupled(ctx, t, 0);
    assert.equal(u, (([0, 0], 2), "t"));
    assert.equal(t, (([0, 0], 1), "t"));
    let v = tupled(ctx, ((list.repeat(ctx, 5, 2), 1), "v"), 1);
    assert.equal(v, (([5, 1], 2), "v"));
}

test "an enum's payload" {
    let ctx = context { Allocator: alloc() };
    let h = Held { held: .Some(list.repeat(ctx, 0, 2)), count: 0 };
    assert.equal(held(ctx, h, 1).held, .Some([0, 1]));
    assert.equal(h.held, .Some([0, 0]));
    assert.equal(held(ctx, Held { held: .None, count: 2 }, 0).count, 3);
}

test "a list inside a list" {
    let ctx = context { Allocator: alloc() };
    let g = Grid { rows: [list.repeat(ctx, 0, 2), [3]], count: 0 };
    let h = row(ctx, g, 0, 1);
    assert.equal(h.rows, [[0, 1], [3]]);
    assert.equal(g.rows, [[0, 0], [3]]);
    assert.equal(row(ctx, Grid { rows: [list.repeat(ctx, 0, 2), [3]], count: 0 }, 1, 0).rows, [[0, 0], [0]]);
    assert.equal(cell(ctx, g, 1, 4).rows, [[0, 0], [3, 4]]);
    let gone = outside(ctx, g, 8);
    assert.equal((gone.rows, gone.count), ([[0, 0], [3]], 1));
}

test "the front and the back of a list" {
    let ctx = context { Allocator: alloc() };
    let words = [str.format(ctx, "a"), str.format(ctx, "b"), str.format(ctx, "c")];
    assert.equal(words.take(ctx, 2), ["a", "b"]);
    assert.equal(words.drop(ctx, 1), ["b", "c"]);
    assert.equal(words, ["a", "b", "c"]);
    let fresh = [str.format(ctx, "x"), str.format(ctx, "y"), str.format(ctx, "z")];
    assert.equal(fresh.take(ctx, 1).drop(ctx, 0).take(ctx, 5), ["x"]);
    assert.equal([str.format(ctx, "p"), str.format(ctx, "q")].take(ctx, 0), []);
    assert.equal([str.format(ctx, "p"), str.format(ctx, "q")].take(ctx, -1), []);
    assert.equal([str.format(ctx, "p"), str.format(ctx, "q")].drop(ctx, 2), []);
    assert.equal([str.format(ctx, "p"), str.format(ctx, "q")].drop(ctx, 7), []);
    assert.equal(list.repeat(ctx, 1, 3).take(ctx, 2).drop(ctx, 1), [1]);
}
"#;
    passes("path-moves", test, 6);
}

/// A path read out of a record and written back where that is not the simple
/// case: past a field kept in a block of its own, as a whole field updated in
/// place, with the replacements written out of field order, read deeper than
/// it is replaced in a function that also returns it whole, through two
/// functions that call each other, and a list element written back at
/// another index or with an allocator built for the call. The values are the
/// same on every backend, and every block is released once.
#[test]
fn a_path_written_back_another_way_answers_the_same_values() {
    let test = r#"
struct Chain { name: [Int], next: Option<Chain> }

struct Linked { chain: Chain, n: [Int] }

struct Halves { a: [Int], b: [Int] }

struct Two { p: Halves, q: [Int] }

struct Flat { a: [Int], b: [Int], n: Int }

struct Grid { rows: [[Int]], count: Int }

struct Counted { p: ([Int], Int), c: Int }

fn deep<C: Allocator>(ctx: C, l: Linked): Linked {
    Linked { chain: Chain { name: l.chain.name.push(ctx, 1), next: l.chain.next }, n: l.n.push(ctx, 2) }
}

fn leafy<C: Allocator>(ctx: C, t: Two): Two {
    Two { p: Halves { ..t.p, a: [9] }, q: t.q.push(ctx, 1) }
}

fn swapped<C: Allocator>(ctx: C, f: Flat, i: Int): Flat {
    Flat { ..f, b: f.b.push(ctx, i), a: f.a.push(ctx, f.n) }
}

fn ping<C: Allocator>(ctx: C, f: Flat, k: Int): Int {
    if (k == 0) { f.a.length() * 100 + f.b.length() * 10 + f.n } else { pong(ctx, f.a.push(ctx, k), f.b, k - 1) }
}

fn pong<C: Allocator>(ctx: C, a: [Int], b: [Int], k: Int): Int {
    ping(ctx, Flat { a, b: b.push(ctx, k), n: k }, k)
}

fn elsewhere<C: Allocator>(ctx: C, g: Grid, r: Int, k: Int): Grid {
    let line = g.rows.getOr(r, []);
    Grid { rows: g.rows.replaceAt(ctx, k, line.push(ctx, 5)), count: g.count }
}

fn built(g: Grid, r: Int): Grid {
    let line = g.rows.getOr(r, []);
    Grid { rows: g.rows.replaceAt(context { Allocator: alloc() }, r, line.push(context { Allocator: alloc() }, 6)), count: g.count }
}

fn counted<C: Allocator>(ctx: C, t: Counted): Counted {
    if (t.c > 99) { t } else { Counted { ..t, p: (t.p.0.push(ctx, t.p.0.length()), 0) } }
}

test "past a field kept in a block of its own" {
    let ctx = context { Allocator: alloc() };
    let tail = Chain { name: [7], next: .None };
    let l = Linked { chain: Chain { name: [0], next: .Some(tail) }, n: [] };
    let m = deep(ctx, l);
    assert.equal((m.chain.name, m.n), ([0, 1], [2]));
    assert.equal(m.chain.next.map(fn(c) => c.name), .Some([7]));
    assert.equal(l.chain.name, [0]);
    let fresh = deep(ctx, Linked { chain: Chain { name: [3], next: .None }, n: [4] });
    assert.equal((fresh.chain.name, fresh.n), ([3, 1], [4, 2]));
}

test "a whole field updated and replacements out of order" {
    let ctx = context { Allocator: alloc() };
    let t = Two { p: Halves { a: [1], b: [2] }, q: [3] };
    let u = leafy(ctx, t);
    assert.equal((u.p.a, u.p.b, u.q), ([9], [2], [3, 1]));
    assert.equal((t.p.a, t.q), ([1], [3]));
    let f = Flat { a: [1], b: [2], n: 5 };
    let g = swapped(ctx, f, 8);
    assert.equal((g.a, g.b, g.n), ([1, 5], [2, 8], 5));
    assert.equal((f.a, f.b), ([1], [2]));
    assert.equal(swapped(ctx, Flat { a: [], b: [], n: 2 }, 3).a, [2]);
}

test "a field read deeper than it is replaced, in a function that returns it whole" {
    let ctx = context { Allocator: alloc() };
    let t = Counted { p: ([5], 1), c: 0 };
    let u = counted(ctx, t);
    assert.equal((u.p, u.c), (([5, 1], 0), 0));
    assert.equal(t.p, ([5], 1));
    assert.equal(counted(ctx, Counted { p: ([], 3), c: 2 }).p, ([0], 0));
    assert.equal(counted(ctx, Counted { ..t, c: 100 }).p, ([5], 1));
}

test "two functions that call each other" {
    let ctx = context { Allocator: alloc() };
    assert.equal(ping(ctx, Flat { a: [], b: [], n: 0 }, 3), 330);
    assert.equal(ping(ctx, Flat { a: [1], b: [], n: 4 }, 0), 104);
    assert.equal(pong(ctx, [], [], 0), 10);
}

test "a list element written back elsewhere or with an allocator built for it" {
    let ctx = context { Allocator: alloc() };
    let g = Grid { rows: [[0], [1]], count: 0 };
    assert.equal(elsewhere(ctx, g, 0, 1).rows, [[0], [0, 5]]);
    assert.equal(elsewhere(ctx, Grid { rows: [[0], [1]], count: 0 }, 1, 1).rows, [[0], [1, 5]]);
    assert.equal(built(g, 1).rows, [[0], [1, 6]]);
    assert.equal(built(Grid { rows: [[2]], count: 0 }, 0).rows, [[2, 6]]);
    assert.equal(g.rows, [[0], [1]]);
}
"#;
    passes("path-moves-other", test, 5);
}

/// One step for each shape of path, changed and written back, and one that
/// keeps what it changed.
const PATHS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Inner { items: [Int], other: Str }

struct Nested { inner: Inner, count: Int }

struct Flat { a: [Int], b: [Int], n: Int }

struct Held { held: Option<[Int]>, count: Int }

struct Grid { rows: [[Int]], count: Int }

fn nested<C: Allocator>(ctx: C, s: Nested, i: Int, n: Int): Int {
  if (i == n) {
    s.inner.items.length() - 64 + s.count
  } else {
    nested(ctx, Nested {
      inner: Inner { items: s.inner.items.replaceAt(ctx, i % 64, i), other: s.inner.other },
      count: s.count + 1,
    }, i + 1, n)
  }
}

fn kept<C: Allocator>(ctx: C, s: Nested, i: Int, n: Int, sum: Int): Int {
  if (i == n) {
    sum
  } else {
    let next = Nested {
      inner: Inner { items: s.inner.items.replaceAt(ctx, i % 64, i), other: s.inner.other },
      count: s.count + 1,
    };
    kept(ctx, s, i + 1, n, sum + next.inner.items.getOr(i % 64, 0) - i)
  }
}

fn flat<C: Allocator>(ctx: C, f: Flat, i: Int, n: Int): Int {
  if (i == n) {
    f.a.length() + f.b.length() - 128 + f.n
  } else {
    flat(ctx, Flat { a: f.a.replaceAt(ctx, i % 64, i), b: f.b.replaceAt(ctx, i % 64, 0), n: f.n + 1 }, i + 1, n)
  }
}

fn tupled<C: Allocator>(ctx: C, t: (([Int], Int), Str), i: Int, n: Int): Int {
  if (i == n) {
    let inner = t.0;
    inner.1
  } else {
    let inner = t.0;
    tupled(ctx, ((inner.0.replaceAt(ctx, i % 64, i), inner.1 + 1), t.1), i + 1, n)
  }
}

fn held<C: Allocator>(ctx: C, h: Held, i: Int, n: Int): Int {
  if (i == n) {
    h.count
  } else {
    let next: Option<[Int]> = match (h.held) {
      .Some(xs) => .Some(xs.replaceAt(ctx, i % 64, i)),
      .None => .None,
    };
    held(ctx, Held { held: next, count: h.count + 1 }, i + 1, n)
  }
}

fn rows<C: Allocator>(ctx: C, g: Grid, i: Int, n: Int): Int {
  if (i == n) {
    g.count
  } else {
    let line = g.rows.getOr(0, []);
    rows(ctx, Grid { rows: g.rows.replaceAt(ctx, 0, line.replaceAt(ctx, i % 64, i)), count: g.count + 1 }, i + 1, n)
  }
}

fn dropped<C: Allocator>(ctx: C, xs: [Int], n: Int): Int {
  match (xs.first()) {
    .None => n,
    .Some(_) => dropped(ctx, xs.drop(ctx, 1), n + 1),
  }
}

fn taken<C: Allocator>(ctx: C, xs: [Int], n: Int): Int {
  match (xs.last()) {
    .None => n,
    .Some(_) => taken(ctx, xs.take(ctx, xs.length() - 1), n + 1),
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let ops = args[1].andThen(fn(s) => s.toInt()).withDefault(0);
  let mode = args.first().withDefault("none");
  let items = list.repeat(ctx, 0, 64);
  let other = "o".repeat(ctx, 2);
  let s = Nested { inner: Inner { items, other }, count: 0 };
  let answer = if (mode == "nested") {
    nested(ctx, s, 0, ops) - ops
  } else if (mode == "kept") {
    kept(ctx, s, 0, ops, 0)
  } else if (mode == "flat") {
    flat(ctx, Flat { a: items, b: list.repeat(ctx, 0, 64), n: 0 }, 0, ops) - ops
  } else if (mode == "tuple") {
    tupled(ctx, ((items, 0), other), 0, ops) - ops
  } else if (mode == "payload") {
    held(ctx, Held { held: .Some(items), count: 0 }, 0, ops) - ops
  } else if (mode == "element") {
    rows(ctx, Grid { rows: [items, [1]], count: 0 }, 0, ops) - ops
  } else if (mode == "drop") {
    dropped(ctx, list.repeat(ctx, 0, ops), 0) - ops
  } else if (mode == "take") {
    taken(ctx, list.repeat(ctx, 0, ops), 0) - ops
  } else {
    0
  };
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// **A path changed and written back is changed in place.** Each step wrote
/// into a list a second holder still held, so the runtime copied it: a block
/// a step for every shape here. A step now allocates nothing, while the step
/// that keeps the record it changed still copies the list, one block a step.
/// `take` and `drop` copied what was left of a list held once, and now cut
/// it in place: taking a list apart one element at a time allocates nothing.
#[test]
fn a_path_changed_and_written_back_is_changed_in_place() {
    const OPS: u64 = 20_000;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("path-steps", PATHS);
        let n = OPS.to_string();
        let args = [n.as_str()];
        for mode in [
            "nested", "flat", "tuple", "payload", "element", "drop", "take",
        ] {
            let (_, blocks) = per_op(backend, &binary, mode, &args, OPS, "0\n");
            if blocks > 4 {
                failures.push(format!(
                    "{backend} {mode}: {blocks} blocks over {OPS} steps"
                ));
            }
        }
        let (_, blocks) = per_op(backend, &binary, "kept", &args, OPS, "0\n");
        if blocks < OPS {
            failures.push(format!("{backend} kept: {blocks} blocks over {OPS} steps"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A heap held in a record, filled and drained through the record's field
/// while another field of it is read: as `s.queue.pop(ctx)` bound with `let`,
/// matched directly, and written back with a functional update.
const POPS: &str = r#"
from "core/env" import * as env;
from "core/heap" import * as heap;
from "core/heap" import { Heap };
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Search { seen: [Int], queue: Heap<Int> }

fn filled<C: Allocator>(ctx: C, s: Search, i: Int, n: Int): Search {
  if (i == n) {
    s
  } else {
    filled(ctx, Search { seen: s.seen, queue: s.queue.push(ctx, i * 7919 % n) }, i + 1, n)
  }
}

fn bound<C: Allocator>(ctx: C, s: Search, sum: Int): Int {
  let (found, rest) = s.queue.pop(ctx);
  match (found) {
    .None => sum + s.seen.length(),
    .Some(top) => bound(ctx, Search { seen: s.seen, queue: rest }, sum + top - s.seen.getOr(0, 0)),
  }
}

fn matched<C: Allocator>(ctx: C, s: Search, sum: Int): Int {
  match (s.queue.pop(ctx)) {
    (.None, _) => sum + s.seen.length(),
    (.Some(top), rest) => matched(ctx, Search { seen: s.seen, queue: rest }, sum + top - s.seen.getOr(0, 0)),
  }
}

fn updated<C: Allocator>(ctx: C, s: Search, sum: Int): Int {
  let (found, rest) = s.queue.pop(ctx);
  match (found) {
    .None => sum + s.seen.length(),
    .Some(top) => updated(ctx, Search { ..s, queue: rest }, sum + top - s.seen.getOr(0, 0)),
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let ops = args[1].andThen(fn(s) => s.toInt()).withDefault(0);
  let mode = args.first().withDefault("none");
  let start = Search { seen: list.repeat(ctx, 0, 4), queue: heap.empty<Int>() };
  let answer = if (mode == "bound") {
    bound(ctx, filled(ctx, start, 0, ops), 0) - ops * (ops - 1) / 2
  } else if (mode == "matched") {
    matched(ctx, filled(ctx, start, 0, ops), 0) - ops * (ops - 1) / 2
  } else if (mode == "updated") {
    updated(ctx, filled(ctx, start, 0, ops), 0) - ops * (ops - 1) / 2
  } else {
    0
  };
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// **A heap popped through the record that holds it is changed in place.**
/// The record is held once and never used whole after the pop, so the heap
/// moves out of it. Kept shared, every pop copied the heap's list, a block a
/// step; filled and drained, the run allocates a block per doubling.
#[test]
fn a_heap_popped_through_its_record_is_changed_in_place() {
    const OPS: u64 = 5_000;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("record-pops", POPS);
        let n = OPS.to_string();
        let args = [n.as_str()];
        for mode in ["bound", "matched", "updated"] {
            let (_, blocks) = per_op(backend, &binary, mode, &args, OPS, "4\n");
            if blocks > 64 {
                failures.push(format!("{backend} {mode}: {blocks} blocks over {OPS} pops"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A value made from a list's element, not the element itself, read before
/// the element is written back at the same index: a payload of one of its
/// fields, written back once and twice over. The values are the same on
/// every backend, and every block is released once.
#[test]
fn a_value_made_from_an_element_answers_the_same_values() {
    let test = r#"
enum J { Num(Int), Arr([J]) }

fn asArr(j: J): Option<[J]> {
    match (j) {
        .Arr(xs) => .Some(xs),
        _ => .None,
    }
}

fn sum(j: J): Int {
    match (j) {
        .Num(n) => n,
        .Arr(xs) => xs.fold(fn(acc, x) => acc * 10 + sum(x), 0),
    }
}

fn merge<C: Allocator>(ctx: C, members: [(Str, J)], i: Int, more: [J]): [(Str, J)] {
    let before = match (members.get(i)) {
        .Some(m) => asArr(m.1).withDefault([]),
        .None => [],
    };
    members.replaceAt(ctx, i, (str.format(ctx, "m${i}"), J.Arr(before.concat(ctx, more))))
}

fn members<C: Allocator>(ctx: C): [(Str, J)] {
    [(str.format(ctx, "a"), J.Arr([J.Num(1), J.Num(2)])), (str.format(ctx, "b"), J.Num(3))]
}

test "an element's payload written back" {
    let ctx = context { Allocator: alloc() };
    let once = merge(ctx, members(ctx), 0, [J.Num(4)]);
    assert.equal(once[0].map(fn(m) => m.0), .Some("m0"));
    assert.equal(once[0].map(fn(m) => sum(m.1)), .Some(124));
}

test "written back twice over" {
    let ctx = context { Allocator: alloc() };
    let twice = merge(ctx, merge(ctx, members(ctx), 0, [J.Num(4)]), 0, [J.Num(5)]);
    assert.equal(twice[0].map(fn(m) => sum(m.1)), .Some(1245));
    assert.equal(twice[1].map(fn(m) => m.0), .Some("b"));
}

test "a variant with no list" {
    let ctx = context { Allocator: alloc() };
    let other = merge(ctx, members(ctx), 1, [J.Num(6)]);
    assert.equal(other[1].map(fn(m) => sum(m.1)), .Some(6));
    assert.equal(merge(ctx, members(ctx), 5, [J.Num(7)]).length(), 2);
}
"#;
    passes("value-from-element", test, 3);
}

/// The same as a program built natively on every backend, under the heap
/// check: the element written back twice over is released once.
#[test]
fn a_value_made_from_an_element_is_released_once_natively() {
    let source = r#"
from "core/io" import * as io;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator };

enum J { Num(Int), Arr([J]) }

fn asArr(j: J): Option<[J]> {
    match (j) {
        .Arr(xs) => .Some(xs),
        _ => .None,
    }
}

fn merge<C: Allocator>(ctx: C, members: [(Str, J)], i: Int, more: [J]): [(Str, J)] {
    let before = match (members.get(i)) {
        .Some(m) => asArr(m.1).withDefault([]),
        .None => [],
    };
    members.replaceAt(ctx, i, (str.fromInt(ctx, i), J.Arr(before.concat(ctx, more))))
}

fn total(xs: [(Str, J)], at: Int, acc: Int): Int {
    match (xs.get(at)) {
        .None => acc,
        .Some(m) => total(xs, at + 1, acc + asArr(m.1).withDefault([]).length()),
    }
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = host.alloc;
    let ms = [(str.fromInt(ctx, 1), J.Arr([J.Num(1), J.Num(2)])), (str.fromInt(ctx, 2), J.Num(3))];
    let twice = merge(ctx, merge(ctx, ms, 0, [J.Num(4)]), 0, [J.Num(5)]);
    io.println(host.stdout, str.fromInt(ctx, total(twice, 0, 0))).mapErr(fn(_e) => "stdout")
}
"#;
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("value-from-element", source);
        let r = crate::shared::ran_command(crate::shared::heap_checked(
            &mut std::process::Command::new(&binary),
        ));
        assert_eq!(
            (r.status, r.stdout.as_str()),
            (0, "4\n"),
            "{backend}: {}",
            r.stderr
        );
    }
}

/// A loop that takes a record of lists apart each step, as fannkuch's
/// `walk` takes the next permutation apart: `both` passes on both lists,
/// `one` passes on one and lets the other go, `twice` passes one list as
/// both, and `text` passes on a list and a string. `step` skips every third
/// count, so it is a loop of its own and stays a call.
const TAKEN_APART: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Next {
    a: [Int],
    b: [Int],
    r: Int,
}

fn step<C: Allocator>(ctx: C, a: [Int], b: [Int], r: Int): Option<Next> {
    if (r == 0) {
        .None
    } else if (r % 3 == 0) {
        step(ctx, a, b, r - 1)
    } else {
        let a2 = a.replaceAt(ctx, r % a.length(), a.getOr(r % a.length(), 0) + r);
        let b2 = b.replaceAt(ctx, r % b.length(), b.getOr(r % b.length(), 0) * 3 % 1009);
        .Some(Next { a: a2, b: b2, r: r - 1 })
    }
}

fn hash(xs: [Int]): Int { xs.fold(fn(h, x) => (h * 31 + x) % 1000003, 0) }

fn both<C: Allocator>(ctx: C, a: [Int], b: [Int], r: Int): Int {
    match (step(ctx, a, b, r)) {
        .None => 0,
        .Some(next) => {
            if (next.r == 0) {
                hash(next.a) * 7 + hash(next.b)
            } else {
                both(ctx, next.a, next.b, next.r)
            }
        },
    }
}

fn one<C: Allocator>(ctx: C, a: [Int], r: Int): Int {
    match (step(ctx, a, list.repeat(ctx, 1, 3), r)) {
        .None => 0,
        .Some(next) => if (next.r == 0) { hash(next.a) } else { one(ctx, next.a, next.r) },
    }
}

fn twice<C: Allocator>(ctx: C, a: [Int], r: Int): Int {
    match (step(ctx, a, a, r)) {
        .None => 0,
        .Some(next) => if (next.r == 0) { hash(next.a) + hash(next.b) } else { twice(ctx, next.a, next.r) },
    }
}

struct Named {
    xs: [Int],
    name: Str,
    r: Int,
}

fn rename<C: Allocator>(ctx: C, xs: [Int], name: Str, r: Int): Option<Named> {
    if (r == 0) {
        .None
    } else if (r % 3 == 0) {
        rename(ctx, xs, name, r - 1)
    } else {
        .Some(Named { xs: xs.replaceAt(ctx, r % 4, r), name: str.format(ctx, "${name}${r % 2}"), r: r - 1 })
    }
}

fn text<C: Allocator>(ctx: C, xs: [Int], name: Str, r: Int): Int {
    match (rename(ctx, xs, name, r)) {
        .None => 0,
        .Some(n) => if (n.r == 0) { hash(n.xs) + n.name.length() } else { text(ctx, n.xs, n.name, n.r) },
    }
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
    let args = env.arguments(ctx);
    let r = args[1].andThen(fn(s) => s.toInt()).withDefault(0);
    let answer = match (args.first().withDefault("none")) {
        "both" => both(ctx, list.repeat(ctx, 1, 5), list.repeat(ctx, 2, 7), r),
        "one" => one(ctx, list.repeat(ctx, 1, 5), r),
        "twice" => twice(ctx, list.repeat(ctx, 1, 5), r),
        "text" => text(ctx, list.repeat(ctx, 0, 4), "", r),
        _ => 0,
    };
    io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`TAKEN_APART`]'s `mode` answers from `r`, worked out here. The
/// loop leaves once `step` has taken count 1.
fn taken_apart(mode: &str, r: i64) -> i64 {
    let hash = |xs: &[i64]| xs.iter().fold(0, |h, x| (h * 31 + x) % 1_000_003);
    let mut a = if mode == "text" {
        vec![0i64; 4]
    } else {
        vec![1; 5]
    };
    let mut b = vec![2i64; 7];
    let mut named = 0;
    let mut last = 0;
    for k in (1..=r).rev().filter(|k| k % 3 != 0) {
        if mode == "twice" {
            b = a.clone();
        }
        if mode == "text" {
            a[(k % 4) as usize] = k;
            named += 1;
        } else {
            let i = (k % a.len() as i64) as usize;
            let j = (k % b.len() as i64) as usize;
            a[i] += k;
            b[j] = b[j] * 3 % 1009;
        }
        last = match mode {
            "both" => hash(&a) * 7 + hash(&b),
            "twice" => hash(&a) + hash(&b),
            "text" => hash(&a) + named,
            _ => hash(&a),
        };
    }
    last
}

/// **A loop that takes a record of lists apart answers as written**, under
/// the heap check, whichever of its fields it passes on.
#[test]
fn a_record_taken_apart_in_a_loop_answers_as_written() {
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("taken-apart", TAKEN_APART);
        for mode in ["both", "one", "twice", "text"] {
            for r in [0, 1, 2, 3, 4, 7, 9, 10, 50] {
                let want = format!("{}\n", taken_apart(mode, r));
                let got = crate::shared::ran_command(crate::shared::heap_checked(
                    std::process::Command::new(&binary).args([mode, &r.to_string()]),
                ));
                if got.status != 0 || got.stdout != want {
                    failures.push(format!(
                        "{backend} {mode} {r}: {:?}, want {want:?}: {}",
                        got.stdout, got.stderr
                    ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// **Taking a record of lists apart costs no counts**, counted rather than
/// timed: the count each list's read takes is the one the record's drop
/// gives back.
///
/// In instructions a step of `both`, on LLVM on arm64, it measured 82
/// while each list was counted up and then down again, and 60 once the
/// reads took the record's counts.
#[test]
fn a_record_taken_apart_in_a_loop_costs_no_counts() {
    const STEPS: i64 = 30_000;
    let want = format!("{}\n", taken_apart("both", STEPS));
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("taken-apart-costs", TAKEN_APART);
        let steps = u64::try_from(STEPS).unwrap_or(0);
        let (per, _) = per_op(
            backend,
            &binary,
            "both",
            &[&STEPS.to_string()],
            steps,
            &want,
        );
        eprintln!("{backend}: {per:?} instructions a step");
        let bounded = backend == "llvm" && cfg!(target_arch = "aarch64");
        if let Some(per) = per.filter(|&p| bounded && p > TAKEN_APART_BOUND) {
            failures.push(format!(
                "{backend}: {per} instructions a step, over {TAKEN_APART_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// [`a_record_taken_apart_in_a_loop_costs_no_counts`]'s bound.
const TAKEN_APART_BOUND: u64 = 66;
