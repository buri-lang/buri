//! A collection updated in place although a second name for it seemed to
//! live on: a struct spread around an update of its own field, a projection
//! out of a struct spread afterwards, another field read after the update, a
//! tuple accumulator read after a projection, and a `get` then an insert
//! under the same key. What each answers, under the heap check, on
//! JavaScript and on every native backend this toolchain has built in; and,
//! natively, that none of them copies a map, a set or a list, while a value
//! a later branch really reads still copies.

use crate::match_moves::passes_with;
use crate::shared::ran_command;

const IMPORTS: &str = r#"from "core/list" import * as list;
from "core/map" import * as map;
from "core/map" import { Map };
from "core/set" import * as set;
from "core/set" import { Set };
"#;

const PROGRAM: &str = r#"struct Reg { by: Map<Int, [Int]>, seen: Set<Int>, order: [Int], next: Int }

struct Outer { reg: Reg, tag: Int }

struct Search { cost: Map<Int, Int>, cameFrom: Map<Int, Int>, open: Set<Int> }

fn empty(): Reg {
    Reg { by: map.empty(), seen: set.empty(), order: [], next: 0 }
}

fn total<C: Allocator>(ctx: C, r: Reg): Int {
    r.by.values(ctx).fold(fn(a, v) => a + v.length(), 0) * 1000000 + r.seen.length() * 1000 + r.order.length() + r.next
}

fn lengths<C: Allocator>(ctx: C, m: Map<Int, [Int]>): Int {
    m.values(ctx).fold(fn(a, v) => a + v.length(), 0) * 1000 + m.length()
}

fn spreadRead<C: Allocator>(ctx: C, r: Reg, i: Int): Reg {
    if (i == 0) { r } else {
        let old = r.by.get(i % 50);
        let by = r.by.insert(ctx, i % 50, [i]);
        spreadRead(ctx, Reg { ..r, by: by, next: r.next + old.map(fn(x) => x.length()).withDefault(0) }, i - 1)
    }
}

fn spreadFold<C: Allocator>(ctx: C, n: Int): Reg {
    list.range(ctx, 0, n).foldCtx(ctx, fn(c, r: Reg, x) => {
        if (r.seen.has(x)) { r } else { Reg { ..r, seen: r.seen.insert(c, x), order: r.order.push(c, x) } }
    }, empty())
}

fn relax<C: Allocator>(ctx: C, s: Search, node: Int, via: Int, cost: Int): Search {
    let oldVia = s.cameFrom.get(node);
    let cameFrom = s.cameFrom.insert(ctx, node, via);
    let hops = cameFrom.length();
    match ((s.cost.get(node), oldVia)) {
        (.Some(prev), .Some(previous)) if !(cost < prev) => Search { ..s, cameFrom: cameFrom.insert(ctx, node, previous) },
        (.Some(prev), .None) if !(cost < prev) => Search { ..s, cameFrom: cameFrom },
        _ => Search { ..s, cameFrom: cameFrom, cost: s.cost.insert(ctx, node, cost + hops), open: s.open.insert(ctx, node) },
    }
}

fn search<C: Allocator>(ctx: C, s: Search, i: Int): Search {
    if (i == 0) { s } else { search(ctx, relax(ctx, s, i % 70, i, i % 13), i - 1) }
}

impl Reg {
    fn take<C: Allocator>(self, ctx: C, k: Int): (Reg, Int) {
        (Reg { ..self, by: self.by.insert(ctx, k % 40, [k]), seen: self.seen.insert(ctx, k), order: self.order.push(ctx, k) }, k % 3)
    }
}

fn projected<C: Allocator>(ctx: C, o: Outer, i: Int): Outer {
    if (i == 0) { o } else {
        let (reg, x) = o.reg.take(ctx, i);
        projected(ctx, Outer { ..o, reg: reg, tag: o.tag + x }, i - 1)
    }
}

fn readAfterIf<C: Allocator>(ctx: C, r: Reg, i: Int): Reg {
    if (i == 0) { r } else {
        let by = r.by.insert(ctx, i % 60, [i]);
        let next = if (r.seen.has(i % 30)) { Reg { ..r, by: by } } else { Reg { ..r, by: by, seen: r.seen.insert(ctx, i % 30), order: r.order.push(ctx, i) } };
        readAfterIf(ctx, next, i - 1)
    }
}

fn readAfterMatch<C: Allocator>(ctx: C, r: Reg, i: Int): Reg {
    if (i == 0) { r } else {
        let by = r.by.insert(ctx, i % 60, [i]);
        let next = match (r.seen.has(i % 30)) {
            true => Reg { ..r, by: by },
            false => Reg { ..r, by: by, seen: r.seen.insert(ctx, i % 30), order: r.order.push(ctx, i) },
        };
        readAfterMatch(ctx, next, i - 1)
    }
}

fn readCounter<C: Allocator>(ctx: C, r: Reg, i: Int): Reg {
    if (i == 0) { r } else {
        let vacated = match (r.by.get(i % 20)) {
            .Some(_p) => Reg { ..r, by: r.by.remove(ctx, i % 20) },
            .None => r,
        };
        readCounter(ctx, Reg { ..vacated, by: vacated.by.insert(ctx, i % 40, [i]), seen: vacated.seen.insert(ctx, i), next: r.next + 1 }, i - 1)
    }
}

fn tupleMap<C: Allocator>(ctx: C, acc: (Map<Int, [Int]>, [Int]), i: Int): (Map<Int, [Int]>, [Int]) {
    if (i == 0) { acc } else {
        let xs = acc.1;
        let next = if (xs.contains(i % 120)) { acc } else { (acc.0.insert(ctx, i, [i]), xs.push(ctx, i % 120)) };
        tupleMap(ctx, next, i - 1)
    }
}

fn tupleSet<C: Allocator>(ctx: C, acc: ([Int], Set<Int>), i: Int): ([Int], Set<Int>) {
    if (i == 0) { acc } else {
        let seen = acc.1;
        let rows = acc.0.push(ctx, i);
        let next = if (seen.has(i % 90)) { (rows, seen) } else { (rows, seen.insert(ctx, i % 90)) };
        tupleSet(ctx, next, i - 1)
    }
}

fn appendKey<C: Allocator>(ctx: C, index: Map<Int, [Int]>, at: Int, key: Int): Map<Int, [Int]> {
    let current = index.get(at).withDefault([]);
    if (current.contains(key)) { index } else { index.insert(ctx, at, current.push(ctx, key)) }
}

fn appended<C: Allocator>(ctx: C, m: Map<Int, [Int]>, i: Int): Map<Int, [Int]> {
    if (i == 0) { m } else { appended(ctx, appendKey(ctx, m, i % 10, i), i - 1) }
}

fn addMember<C: Allocator>(ctx: C, groups: Map<Int, Set<Int>>, at: Int, key: Int): Map<Int, Set<Int>> {
    let members = groups.get(at).withDefault(set.empty());
    if (members.has(key)) { groups } else { groups.insert(ctx, at, members.insert(ctx, key)) }
}

fn grouped<C: Allocator>(ctx: C, m: Map<Int, Set<Int>>, i: Int): Map<Int, Set<Int>> {
    if (i == 0) { m } else { grouped(ctx, addMember(ctx, m, i % 10, i), i - 1) }
}

fn capped<C: Allocator>(ctx: C, index: Map<Int, [Int]>, at: Int, key: Int): Map<Int, [Int]> {
    let current = index.get(at).withDefault([]);
    if (current.length() > 3) { index.insert(ctx, at, [key]) } else { index.insert(ctx, at, current.push(ctx, key)) }
}

fn cappedAll<C: Allocator>(ctx: C, m: Map<Int, [Int]>, i: Int): Map<Int, [Int]> {
    if (i == 0) { m } else { cappedAll(ctx, capped(ctx, m, i % 10, i), i - 1) }
}

fn alternate<C: Allocator>(ctx: C, r: Reg, i: Int): Reg {
    if (i == 0) { r } else {
        match (i % 3) {
            0 => alternate(ctx, Reg { ..r, by: r.by.insert(ctx, i % 40, [i]) }, i - 1),
            1 => alternate(ctx, Reg { ..r, seen: r.seen.insert(ctx, i) }, i - 1),
            _ => alternate(ctx, Reg { ..r, order: r.order.push(ctx, i) }, i - 1),
        }
    }
}

fn fresh<C: Allocator>(ctx: C, at: Int): [Int] {
    [at].push(ctx, 0)
}

fn appendFresh<C: Allocator>(ctx: C, index: Map<Int, [Int]>, at: Int, key: Int): Map<Int, [Int]> {
    let current = index.get(at).withDefault(fresh(ctx, at));
    if (current.contains(key)) { index } else { index.insert(ctx, at, current.push(ctx, key)) }
}

fn appendedFresh<C: Allocator>(ctx: C, m: Map<Int, [Int]>, i: Int): Map<Int, [Int]> {
    if (i == 0) { m } else { appendedFresh(ctx, appendFresh(ctx, m, i % 10, i), i - 1) }
}

fn kept<C: Allocator>(ctx: C, n: Int): Reg {
    list.range(ctx, 0, n).foldCtx(ctx, fn(c, r: Reg, x) => {
        let by = appendKey(c, r.by, x % 7, x);
        if (by.length() > 5) { r } else { Reg { ..r, by: by } }
    }, empty())
}

fn hasAfter<C: Allocator>(ctx: C, m: Map<Int, [Int]>, i: Int): Map<Int, [Int]> {
    if (i == 0) { m } else {
        let k = i % 50;
        let m2 = m.insert(ctx, k, [i]);
        let had = m.has(k);
        hasAfter(ctx, if (had) { m2 } else { m2.insert(ctx, k + 100, []) }, i - 1)
    }
}

fn getAfter<C: Allocator>(ctx: C, m: Map<Int, [Int]>, i: Int): Map<Int, [Int]> {
    if (i == 0) { m } else {
        let k = i % 40;
        let m2 = m.insert(ctx, k, [i, i]);
        let old = m.get(k).map(fn(xs) => xs.length()).withDefault(0);
        getAfter(ctx, m2.insert(ctx, k + 100, [old]), i - 1)
    }
}

fn countAfter<C: Allocator>(ctx: C, s: Set<Int>, n: Int, i: Int): Int {
    if (i == 0) { n * 1000 + s.length() } else {
        let s2 = s.insert(ctx, i % 70);
        countAfter(ctx, s2, n + s.length() + if (s.isEmpty()) { 1 } else { 0 }, i - 1)
    }
}

fn pushAfter<C: Allocator>(ctx: C, xs: [Int], n: Int, i: Int): Int {
    if (i == 0) { n * 1000 + xs.length() } else {
        let k = i % 7;
        let ys = xs.push(ctx, k);
        let seen = xs.contains(k);
        pushAfter(ctx, ys, n + xs.length() % 3 + if (seen) { 1 } else { 0 } + xs.get(0).withDefault(0), i - 1)
    }
}

fn fieldAfter<C: Allocator>(ctx: C, r: Reg, i: Int): Reg {
    if (i == 0) { r } else {
        let k = i % 30;
        let by = r.by.insert(ctx, k, [i]);
        let had = r.by.has(k);
        fieldAfter(ctx, Reg { ..r, by: by, next: r.next + if (had) { 1 } else { 0 } }, i - 1)
    }
}

fn lateKey<C: Allocator>(ctx: C, m: Map<Int, [Int]>, i: Int): Map<Int, [Int]> {
    if (i == 0) { m } else {
        let m2 = m.insert(ctx, i % 50, [i]);
        let k = i % 25;
        let had = m.has(k);
        lateKey(ctx, if (had) { m2 } else { m2.insert(ctx, k + 100, []) }, i - 1)
    }
}

fn readFirst<C: Allocator>(ctx: C, m: Map<Int, [Int]>, s: Set<Int>, i: Int): Int {
    if (i == 0) { lengths(ctx, m) + s.length() } else {
        let k = i % 50;
        let s2 = s.insert(ctx, k);
        let c = lengths(ctx, m) % 7;
        let m2 = m.insert(ctx, k, [c]);
        let had = m.has(k);
        let n = s2.length();
        readFirst(ctx, if (had) { m2 } else { m2.insert(ctx, k + 100, [n]) }, s2, i - 1)
    }
}

fn pairKey<C: Allocator>(ctx: C, m: Map<(Int, Int), Int>, i: Int): Map<(Int, Int), Int> {
    if (i == 0) { m } else {
        let k = (i % 20, 1);
        let m2 = m.insert(ctx, k, i);
        let had = m.has(k);
        pairKey(ctx, if (had) { m2 } else { m2.insert(ctx, (i, 2), 0) }, i - 1)
    }
}

fn keptAfter<C: Allocator>(ctx: C, m: Map<Int, [Int]>, i: Int): Map<Int, [Int]> {
    if (i == 0) { m } else {
        let k = i % 50;
        let m2 = m.insert(ctx, k, [i]);
        let had = m.has(k);
        keptAfter(ctx, if (had) { m } else { m2 }, i - 1)
    }
}

fn answer<C: Allocator>(ctx: C, mode: Str, n: Int): Int {
    match (mode) {
        "spread-read" => total(ctx, spreadRead(ctx, empty(), n)),
        "spread-fold" => total(ctx, spreadFold(ctx, n)),
        "search" => {
            let s = search(ctx, Search { cost: map.empty(), cameFrom: map.empty(), open: set.empty() }, n);
            s.cost.values(ctx).fold(fn(a, v) => a + v, 0) * 1000 + s.cameFrom.length() + s.open.length()
        },
        "projected" => {
            let o = projected(ctx, Outer { reg: empty(), tag: 0 }, n);
            total(ctx, o.reg) + o.tag * 1000000000
        },
        "read-after-if" => total(ctx, readAfterIf(ctx, empty(), n)),
        "read-after-match" => total(ctx, readAfterMatch(ctx, empty(), n)),
        "read-counter" => total(ctx, readCounter(ctx, empty(), n)),
        "tuple-map" => {
            let (m, xs) = tupleMap(ctx, (map.empty(), []), n);
            lengths(ctx, m) * 1000 + xs.length()
        },
        "tuple-set" => {
            let (xs, seen) = tupleSet(ctx, ([], set.empty()), n);
            xs.length() * 1000 + seen.length()
        },
        "appended" => lengths(ctx, appended(ctx, map.empty(), n)),
        "grouped" => grouped(ctx, map.empty(), n).values(ctx).fold(fn(a, v) => a + v.length(), 0),
        "capped" => lengths(ctx, cappedAll(ctx, map.empty(), n)),
        "alternate" => total(ctx, alternate(ctx, empty(), n)),
        "fresh-default" => lengths(ctx, appendedFresh(ctx, map.empty(), n)),
        "kept" => total(ctx, kept(ctx, n)),
        "has-after" => lengths(ctx, hasAfter(ctx, map.empty(), n)),
        "get-after" => lengths(ctx, getAfter(ctx, map.empty(), n)),
        "length-after" => countAfter(ctx, set.empty(), 0, n),
        "push-after" => pushAfter(ctx, [], 0, n),
        "field-after" => total(ctx, fieldAfter(ctx, empty(), n)),
        "late-key" => lengths(ctx, lateKey(ctx, map.empty(), n)),
        "pair-key" => pairKey(ctx, map.empty(), n).length(),
        "read-first" => readFirst(ctx, map.empty(), set.empty(), n),
        "kept-after" => lengths(ctx, keptAfter(ctx, map.empty(), n)),
        _ => 0,
    }
}
"#;

/// Each mode of [`PROGRAM`] with 300 steps, and what it answers.
const ANSWERS: [(&str, &str); 24] = [
    ("spread-read", "50000250"),
    ("spread-fold", "300300"),
    ("search", "5156140"),
    ("projected", "300040300300"),
    ("read-after-if", "60030030"),
    ("read-after-match", "60030030"),
    ("read-counter", "39300300"),
    ("tuple-map", "120120120"),
    ("tuple-set", "300090"),
    ("appended", "300010"),
    ("grouped", "300"),
    ("capped", "20010"),
    ("alternate", "40100100"),
    ("fresh-default", "311010"),
    ("kept", "215000000"),
    ("has-after", "50100"),
    ("get-after", "120080"),
    ("length-after", "18516070"),
    ("push-after", "2387300"),
    ("field-after", "30000270"),
    ("late-key", "50075"),
    ("pair-key", "40"),
    ("read-first", "100150"),
    ("kept-after", "50050"),
];

/// **Every pattern answers the same on every backend and on JavaScript, and
/// releases what it held once.**
#[test]
fn an_update_through_a_second_name_answers_the_same_everywhere() {
    let asserts: String = ANSWERS
        .iter()
        .map(|(mode, want)| format!("    assert.equal(answer(ctx, \"{mode}\", 300), {want});\n"))
        .collect();
    let test = format!(
        "{IMPORTS}from \"core/testing/assert\" import * as assert;\nfrom \"platform/effect\" import {{ Allocator }};\nfrom \"platform/effect/testing\" import {{ alloc }};\n\n{PROGRAM}\ntest \"every pattern\" {{\n    let ctx = context {{ Allocator: alloc() }};\n{asserts}}}\n"
    );
    passes_with("accidental-sharing", "", &test, 1);
}

/// **None of the patterns copies a map, a set or a list, in a dev build or a
/// release one.** `kept` reads the old record in its first branch after
/// updating the map, so its map is really shared and each update copies it.
/// `fresh-default`'s default is a call with arguments, which may act through
/// them, so the write doesn't run it a second time and its lists still copy.
#[test]
fn an_update_through_a_second_name_copies_nothing() {
    let source = format!(
        "from \"native\" import {{ NativeHost }};\nfrom \"core/env\" import * as env;\nfrom \"core/io\" import * as io;\n{IMPORTS}from \"platform/effect\" import {{ Allocator, Environment, Stdout }};\n\n{PROGRAM}\nexport fn main(host: NativeHost): Result<(), Str> {{\n    let ctx = context {{ Allocator: host.alloc, Environment: host.env, Stdout: host.stdout }};\n    let mode = env.arguments(ctx).first().withDefault(\"none\");\n    io.println(ctx, \"${{answer(ctx, mode, 300)}}\").mapErr(fn(_e) => \"stdout\")\n}}\n"
    );
    let mut wrong = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("accidental-sharing", &source);
        for (mode, want) in ANSWERS {
            let ran = ran_command(
                std::process::Command::new(&binary)
                    .arg(mode)
                    .env("BURI_RT_COUNTS", "1"),
            );
            assert_eq!(ran.status, 0, "{backend} {mode}: {}", ran.stderr);
            assert_eq!(ran.stdout, format!("{want}\n"), "{backend} {mode}");
            let line = ran
                .stderr
                .lines()
                .find(|l| l.starts_with("buri counts: "))
                .unwrap_or_default();
            let copies = match mode {
                "kept" | "kept-after" => Some(" map-copies=299"),
                "fresh-default" | "late-key" | "pair-key" | "read-first" => None,
                _ => Some(" copied-bytes=0 map-copies=0"),
            };
            if copies.is_some_and(|c| !line.contains(c)) {
                wrong.push(format!("{backend} {mode}: {line}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
