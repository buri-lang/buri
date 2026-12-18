//! A map's value matched on and read, then let go: what the reads answer on
//! every native backend built in, a missing key included, under the heap
//! check, and what a lookup costs, counted rather than timed.

/// A map of 64 records by key, asked for `k % 128` for each `k` below the
/// count `main` takes, so half the lookups find nothing. A found record's
/// number and the lengths of its two strings are added up.
const LOOKUPS_SOURCE: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/map" import * as map;
from "core/map" import { Map };
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Rec { name: Str, note: Str, n: Int }

fn rec<C: Allocator>(ctx: C, i: Int): Rec {
  Rec { name: str.fromInt(ctx, i).concat(ctx, "-name"), note: str.fromInt(ctx, i * 7), n: i }
}

fn sum(m: Map<Int, Rec>, i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc } else {
    let got = match (m.get(i % 128)) {
      .Some(r) => r.n + r.name.length() + r.note.length(),
      .None => 1,
    };
    sum(m, i + 1, n, acc + got)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let n = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let m = map.of(ctx, list.range(ctx, 0, 64).mapCtx(ctx, fn(c, i) => (i, rec(c, i))));
  io.println(ctx, "${sum(m, 0, n, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`LOOKUPS_SOURCE`] prints for a count of `n`.
fn answer(n: u64) -> String {
    let got = |k: u64| {
        if k < 64 {
            k + format!("{k}-name").len() as u64 + (k * 7).to_string().len() as u64
        } else {
            1
        }
    };
    format!("{}\n", (0..n).map(|i| got(i % 128)).sum::<u64>())
}

/// The two counts of lookups each cost is measured between.
const LOOKUPS: (u64, u64) = (1000, 101_000);

/// Per backend, the instructions a lookup costs at most. The release
/// backend measured 74.0 and the dev one 333.3 when the found record took a
/// count and gave it back, and 71.1 and 326.7 without.
fn bound(backend: &str) -> f64 {
    if backend == "llvm" {
        72.5
    } else {
        330.0
    }
}

/// **A value only read where it was found takes no count.** The record a
/// lookup finds is matched on and its fields read, and nothing keeps it, so
/// the read borrows it from the map: no retain when it is found and no
/// release when the arm is done with it.
#[test]
fn a_value_only_read_where_it_was_found_takes_no_count() {
    let (fewer, more) = LOOKUPS;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("borrowed-reads", LOOKUPS_SOURCE);
        let n = crate::collection_costs::steps_cost(backend, &binary, LOOKUPS, answer);
        let each = n.map(|n| n as f64 / (more - fewer) as f64);
        eprintln!("{backend}: {each:?} instructions a lookup");
        let most = bound(backend);
        if each.is_some_and(|e| e > most) {
            failures.push(format!(
                "{backend}: {each:?} instructions a lookup, over {most}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// An ordered map's lookups in every shape a caller holds what one finds:
/// matched and read, kept past the map, found in a map nothing names, in a
/// map read through a loop, written back into the map it came from, and
/// handed on through functions that answer it unchanged or not, and lent
/// to a function that grows the list it was found in. `main`
/// takes a count of rounds and prints one line per shape.
const ORDERED_SOURCE: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/orderedmap" import * as orderedmap;
from "core/orderedmap" import { OrderedMap };
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Rec { name: Str, note: Str, n: Int }

struct Book { recs: OrderedMap<Int, Rec>, seen: Int }

struct Shelf { rs: [Rec], at: Int, label: Str }

fn rec<C: Allocator>(ctx: C, i: Int): Rec {
  Rec { name: str.fromInt(ctx, i).concat(ctx, "-name"), note: str.fromInt(ctx, i * 7), n: i }
}

fn records<C: Allocator>(ctx: C, n: Int): OrderedMap<Int, Rec> {
  orderedmap.of(ctx, list.range(ctx, 0, n).mapCtx(ctx, fn(c, i) => (i, rec(c, i))))
}

fn sum(m: OrderedMap<Int, Rec>, i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc } else {
    let got = match (m.get(i % 128)) {
      .Some(r) => r.n + r.name.length() + r.note.length(),
      .None => 1,
    };
    sum(m, i + 1, n, acc + got)
  }
}

fn deep(m: OrderedMap<Int, Rec>, k: Int, d: Int): Option<Rec> {
  if (d <= 0) { m.get(k) } else { deep(m, k, d - 1) }
}

fn odd(m: OrderedMap<Int, Rec>, k: Int, d: Int): Option<Rec> {
  if (d <= 0) { m.get(k) } else { even(m, k + 1, d - 1) }
}

fn even(m: OrderedMap<Int, Rec>, k: Int, d: Int): Option<Rec> {
  if (d <= 0) { m.get(k) } else { odd(m, k, d - 1) }
}

fn first(rs: [Rec], d: Int): Option<Rec> {
  if (d > 0) { first(rs, d - 1) } else { rs[0] }
}

fn bump<C: Allocator>(ctx: C, o: Option<Rec>, k: Int): Option<Rec> {
  if (k > 0) { bump(ctx, o, k - 1) } else {
    match (o) { .Some(r) => .Some(Rec { ..r, name: r.name.concat(ctx, "!") }), .None => .None }
  }
}

fn louder<C: Allocator>(ctx: C, rs: [Rec], long: Bool, d: Int): Option<Rec> {
  if (d > 0) { louder(ctx, rs, long, d - 1) } else if (long) { bump(ctx, rs[1], 2) } else { rs[1] }
}

fn guarded(rs: [Result<Str, Int>], ok: Result<Int, Int>, d: Int): Result<Str, Int> {
  if (d > 0) { guarded(rs, ok, d - 1) } else {
    let x = ok?;
    match (rs[x]) { .Some(r) => r, .None => .Err(0) }
  }
}

fn tally<C: Allocator>(ctx: C, b: Book, i: Int, n: Int): Book {
  if (i >= n) { b } else {
    let k = i % 8;
    let next = if (k % 2 == 0) {
      let r = b.recs.get(k).withDefault(rec(ctx, 0));
      Book { ..b, recs: b.recs.insert(ctx, k, Rec { ..r, n: r.n + 1 }), seen: b.seen + 1 }
    } else {
      Book { ..b, recs: b.recs.insert(ctx, k, b.recs.get(k).withDefault(rec(ctx, i))), seen: b.seen + 1 }
    };
    tally(ctx, next, i + 1, n)
  }
}

fn put<C: Allocator>(ctx: C, rs: [Rec], o: Option<Rec>, d: Int): [Rec] {
  if (d > 0) { put(ctx, rs, o, d - 1) } else {
    let grown = rs.push(ctx, rec(ctx, 99)).push(ctx, rec(ctx, 98));
    match (o) {
      .Some(r) => grown.push(ctx, Rec { name: r.name.concat(ctx, "+"), note: "", n: r.n + 100 }),
      .None => grown,
    }
  }
}

fn restock<C: Allocator>(ctx: C, o: Option<Shelf>, d: Int): Option<Shelf> {
  if (d > 0) { restock(ctx, o, d - 1) } else {
    match (o) {
      .Some(s) => .Some(Shelf { ..s, rs: put(ctx, [], first(s.rs, d), d) }),
      .None => .None,
    }
  }
}

fn names<C: Allocator>(ctx: C, rs: [Option<Rec>]): [Str] {
  rs.filterMap(ctx, fn(r) => r.map(fn(x) => x.name))
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let n = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let m = records(ctx, 64);
  let a = m.get(3);
  let b = records(ctx, 8).get(5);
  let c = { let m2 = records(ctx, 4); m2.get(1) };
  let d = deep(records(ctx, 16), 9, n);
  let e = odd(m, 10, n);
  let book = tally(ctx, Book { recs: records(ctx, 4), seen: 0 }, 0, n);
  let counts = list.range(ctx, 0, 8).mapCtx(ctx, fn(c, k) => str.fromInt(c, book.recs.get(k).map(fn(r) => r.n).withDefault(-1)));
  let pair = [rec(ctx, 7), rec(ctx, 8)];
  let held: [Result<Str, Int>] = [.Ok(str.fromInt(ctx, n).concat(ctx, " held"))];
  let lines = [
    str.fromInt(ctx, sum(m, 0, n, 0)),
    names(ctx, [a, b, c, d, e, m.get(999)]).join(ctx, " "),
    str.fromInt(ctx, book.seen).concat(ctx, " ").concat(ctx, counts.join(ctx, ",")),
    names(ctx, [first(pair, n), louder(ctx, pair, n > 2, n)]).join(ctx, " "),
    guarded(held, .Ok(0), n).withDefault("none"),
    restock(ctx, .Some(Shelf { rs: [rec(ctx, 5), rec(ctx, 6)], at: 0, label: "shelf" }), n).map(fn(s) => s.rs).withDefault([]).mapCtx(ctx, fn(c, r) => r.name.concat(c, str.fromInt(c, r.n))).join(ctx, ","),
  ];
  io.println(ctx, lines.join(ctx, "\n")).mapErr(fn(_e) => "stdout")
}
"#;

/// What [`ORDERED_SOURCE`] prints for a count of `n`.
fn ordered_answer(n: u64) -> String {
    let name = |k: u64| format!("{k}-name");
    let mut found = vec![name(3), name(5), name(1), name(9)];
    let e = 10 + n.div_ceil(2);
    if e < 64 {
        found.push(name(e));
    }
    let counts: Vec<String> = (0..8)
        .map(|k| {
            let visits = n / 8 + u64::from(k < n % 8);
            match (k < 4, k % 2, visits) {
                (true, 0, v) => (k + v).to_string(),
                (true, _, _) => k.to_string(),
                (false, _, 0) => "-1".to_string(),
                (false, 0, v) => v.to_string(),
                (false, _, _) => k.to_string(),
            }
        })
        .collect();
    let shout = if n > 2 { "!" } else { "" };
    format!(
        "{}{}\n{n} {}\n7-name 8-name{shout}\n{n} held\n99-name99,98-name98,5-name+105\n",
        answer(n),
        found.join(" "),
        counts.join(","),
    )
}

/// **What an ordered map's lookup finds reads the same however it is
/// held.** Matched and read where it was found, kept after the map is gone,
/// found in a map nothing names, answered through a loop, written back into
/// the map it came from in a functional update, and handed to functions that
/// answer it as it is or answer something else. Under the heap check, on
/// every native backend built in.
#[test]
fn what_an_ordered_lookup_finds_reads_the_same_however_it_is_held() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("ordered-reads-answers", ORDERED_SOURCE);
        for n in [0_u64, 1, 2, 3, 9, 130] {
            let ran = crate::shared::ran_command(crate::shared::heap_checked(
                std::process::Command::new(&binary).arg(n.to_string()),
            ));
            assert_eq!(ran.status, 0, "{backend} {n}: {}", ran.stderr);
            assert_eq!(ran.stdout, ordered_answer(n), "{backend} {n}");
        }
    }
}

/// [`LOOKUPS_SOURCE`] over an ordered map.
fn ordered_lookups() -> String {
    LOOKUPS_SOURCE
        .replace("\"core/map\"", "\"core/orderedmap\"")
        .replace("* as map;", "* as orderedmap;")
        .replace("{ Map }", "{ OrderedMap }")
        .replace("Map<", "OrderedMap<")
        .replace("map.of(", "orderedmap.of(")
}

/// Per backend, the instructions an ordered map's lookup costs at most. The
/// release backend measured 163 and the dev one 491 when the lookup took a
/// count of what it found and the caller gave it back.
fn ordered_bound(backend: &str) -> f64 {
    if backend == "llvm" {
        150.0
    } else {
        340.0
    }
}

/// **An ordered map's lookup lends what it finds.** The descent is a loop
/// and is never inlined, so it answers a value with no count of its own,
/// and a caller that only reads it takes none either. A lookup was 163
/// instructions on LLVM and 329 on the copy-and-patch backend when it took a
/// count, and is 148 and 326.
#[test]
fn an_ordered_lookup_lends_what_it_finds() {
    let (fewer, more) = LOOKUPS;
    let source = ordered_lookups();
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("ordered-reads", &source);
        let n = crate::collection_costs::steps_cost(backend, &binary, LOOKUPS, answer);
        let each = n.map(|n| n as f64 / (more - fewer) as f64);
        eprintln!("{backend}: {each:?} instructions an ordered lookup");
        let most = ordered_bound(backend);
        if each.is_some_and(|e| e > most) {
            failures.push(format!(
                "{backend}: {each:?} instructions an ordered lookup, over {most}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// What an ordered map's lookup finds, kept past the map it came from: the
/// map let go before the record is read, a map nothing names, and a map
/// that a removal copies first. `main` takes the map's size.
const OUTLIVED_SOURCE: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/orderedmap" import * as orderedmap;
from "core/orderedmap" import { OrderedMap };
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Rec { name: Str, note: Str, n: Int }

fn rec<C: Allocator>(ctx: C, i: Int): Rec {
  Rec { name: str.fromInt(ctx, i).concat(ctx, "-name"), note: str.fromInt(ctx, i * 7), n: i }
}

fn records<C: Allocator>(ctx: C, n: Int): OrderedMap<Int, Rec> {
  orderedmap.of(ctx, list.range(ctx, 0, n).mapCtx(ctx, fn(c, i) => (i, rec(c, i))))
}

fn kept<C: Allocator>(ctx: C, n: Int, k: Int): Int {
  let m = records(ctx, n);
  let r = m.get(k);
  let t = records(ctx, 3);
  t.size + match (r) { .Some(x) => x.n + x.name.length(), .None => -1 }
}

fn outlives<C: Allocator>(ctx: C, n: Int, k: Int): Str {
  let r = records(ctx, n).get(k);
  let t = records(ctx, 2);
  match (r) { .Some(x) => x.name.concat(ctx, str.fromInt(ctx, t.size)), .None => "none" }
}

fn again<C: Allocator>(ctx: C, m: OrderedMap<Int, Rec>, k: Int): Int {
  let r = m.get(k);
  let m2 = m.remove(ctx, k);
  let s = m.get(k + 1);
  m2.size + match (r) { .Some(x) => x.n, .None => -1 } + match (s) { .Some(x) => x.note.length(), .None => -1 }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let n = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let lines = [
    str.fromInt(ctx, kept(ctx, n, 3)),
    outlives(ctx, n, 2),
    str.fromInt(ctx, again(ctx, records(ctx, n), 1)),
  ];
  io.println(ctx, lines.join(ctx, "\n")).mapErr(fn(_e) => "stdout")
}
"#;

/// **What a lookup lends reads the same after the map it came from is
/// gone.** The record a lookup answers is part of the map, so a caller that
/// keeps it past the map, or past a removal that copies the map, still reads
/// it whole and lets it go once. Under the heap check, on every native
/// backend built in.
#[test]
fn what_a_lookup_lends_reads_the_same_after_the_map_is_gone() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("outlived-lookups", OUTLIVED_SOURCE);
        for (n, want) in [
            (0_u64, "2\nnone\n-2\n"),
            (3, "2\n2-name2\n5\n"),
            (5, "12\n2-name2\n7\n"),
            (20, "12\n2-name2\n22\n"),
        ] {
            let ran = crate::shared::ran_command(crate::shared::heap_checked(
                std::process::Command::new(&binary).arg(n.to_string()),
            ));
            assert_eq!(ran.status, 0, "{backend} {n}: {}", ran.stderr);
            assert_eq!(ran.stdout, want, "{backend} {n}");
        }
    }
}
