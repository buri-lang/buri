//! What `core/orderedmap`'s lookups and `values`, and `core/list`'s
//! `filterMap`, cost against the shape of what they hold, natively, on every
//! native backend this toolchain has built in.
//!
//! Each program runs once doing nothing past its setup and once doing the work,
//! so the difference is the work alone. The work is counted rather than timed:
//! instructions retired where the kernel counts them (macOS on hardware), and
//! blocks through the allocation probe everywhere. The counted runs are the
//! program as it ships, and one more of each runs under the heap check.

use crate::counted::{self, counted_output};
use crate::shared::{heap_checked, probed, ran_command, Ran};
use std::path::Path;

/// One run, with the fewest instructions of [`counted::RUNS`], because a
/// process's count only ever gains noise. The
/// count is the program's own, without starting and ending the process, which
/// a loaded machine moved most ([`crate::counted`]). `None` where the kernel
/// counts nothing, such as CI's virtual machines.
pub(crate) fn measured(binary: &Path, args: &[&str]) -> (Ran, Option<u64>) {
    counted::fewest(|| {
        let (out, instructions) = counted_output(std::process::Command::new(binary).args(args));
        let ran = Ran {
            status: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).to_string(),
            stderr: String::from_utf8_lossy(&out.stderr).to_string(),
        };
        (ran, instructions)
    })
}

/// The instructions one operation costs, from `ops` of them against none, and
/// the blocks all of them allocated. `args` are the program's after its mode.
///
/// What the two runs share, launching the process included, moves with the
/// machine's load, so `ops` should make the work several times the idle run.
pub(crate) fn per_op(
    backend: &str,
    binary: &Path,
    mode: &str,
    args: &[&str],
    ops: u64,
    expected: &str,
) -> (Option<u64>, u64) {
    let (idle, idle_n) = measured(binary, &[&["none"], args].concat());
    let (busy, busy_n) = measured(binary, &[&[mode], args].concat());
    let checked = ran_command(heap_checked(
        std::process::Command::new(binary).args([&[mode], args].concat()),
    ));
    for (r, want) in [(&idle, "0\n"), (&busy, expected), (&checked, expected)] {
        assert_eq!(r.status, 0, "{backend} {mode} {args:?}: {}", r.stderr);
        assert_eq!(r.stdout, want, "{backend} {mode} {args:?}: {}", r.stderr);
    }
    let (idle_blocks, idle_live) = probed(&idle.stderr);
    let (busy_blocks, busy_live) = probed(&busy.stderr);
    assert_eq!(
        (idle_live, busy_live),
        (0, 0),
        "{backend} {mode}: blocks still live at exit"
    );
    let instructions = idle_n.zip(busy_n).map(|(a, b)| b.saturating_sub(a) / ops);
    // The idle run prints 0, whose text is static digits. A busy answer
    // outside 0 to 9999 takes a block for its text, and that block is the
    // printing's, not the operations'.
    let printed = u64::from(
        expected
            .trim()
            .parse::<i64>()
            .is_ok_and(|n| !(0..10_000).contains(&n)),
    );
    (
        instructions,
        busy_blocks.saturating_sub(idle_blocks + printed),
    )
}

/// The instructions `more - fewer` steps cost, from a run of each, not
/// rounded. The program takes its count of steps as its argument and prints
/// `expected` of that count.
///
/// Everything the two runs share cancels: launching the process, the setup,
/// and the reading of the argument, which [`per_op`]'s idle run does along
/// another path than its busy one.
pub(crate) fn steps_cost(
    backend: &str,
    binary: &Path,
    (fewer, more): (u64, u64),
    expected: impl Fn(u64) -> String,
) -> Option<u64> {
    let run = |n: u64| {
        let arg = n.to_string();
        let (ran, count) = measured(binary, &[&arg]);
        let checked = ran_command(heap_checked(std::process::Command::new(binary).arg(&arg)));
        for r in [&ran, &checked] {
            assert_eq!(r.status, 0, "{backend} {n}: {}", r.stderr);
            assert_eq!(r.stdout, expected(n), "{backend} {n}: {}", r.stderr);
        }
        assert_eq!(
            probed(&ran.stderr).1,
            0,
            "{backend} {n}: blocks still live at exit"
        );
        count
    };
    // Under Valgrind, instruction counters are never read; a capped run still
    // checks output, zero leaked blocks, and memory safety.
    if crate::valgrind::asked() {
        run(fewer.min(1_000));
        return None;
    }
    let (few, many) = (run(fewer), run(more));
    few.zip(many).map(|(a, b)| b.saturating_sub(a))
}

const LOOKUPS: u64 = 100_000;

/// A map of `size` `Int` keys to values of type `Value`, and `mode` asked of it
/// 100,000 times: `get` reads one field of what it finds, and `has` asks only
/// whether there is anything. `main` takes the mode and the size.
fn lookups(value: &str, make: &str, read: &str) -> String {
    format!(
        r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/orderedmap" import * as orderedmap;
from "core/orderedmap" import {{ OrderedMap }};
from "core/str" import * as str;
from "native" import {{ NativeHost }};
from "platform/effect" import {{ Allocator, Environment, Stdout }};

{value}

fn make<C: Allocator>(ctx: C, i: Int): Value {{
  {make}
}}

fn gets(m: OrderedMap<Int, Value>, i: Int, n: Int, acc: Int): Int {{
  if (i >= n) {{ acc }} else {{ gets(m, i + 1, n, acc + m.get(i * 3 % m.size).map(fn(v) => {read}).withDefault(0)) }}
}}

fn hases(m: OrderedMap<Int, Value>, i: Int, n: Int, acc: Int): Int {{
  if (i >= n) {{ acc }} else {{ hases(m, i + 1, n, acc + (if (m.has(i * 3 % m.size)) {{ 1 }} else {{ 0 }})) }}
}}

export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = context {{ Allocator: host.alloc, Environment: host.env, Stdout: host.stdout }};
  let args = env.arguments(ctx);
  let size = args.get(1).andThen(fn(s) => s.toInt()).withDefault(1);
  let m = orderedmap.of(ctx, list.range(ctx, 0, size).mapCtx(ctx, fn(c, i) => (i, make(c, i))));
  let answer = match (args.first()) {{
    .Some("get") => gets(m, 0, {LOOKUPS}, 0),
    .Some("has") => hases(m, 0, {LOOKUPS}, 0),
    _ => 0,
  }};
  io.println(ctx, "${{answer}}").mapErr(fn(_e) => "stdout")
}}
"#
    )
}

/// **A key-only lookup costs the same whatever the value type is**
/// (buri-lang/buri#267). Each node held its entries as one list of `(K, V)`,
/// so the search copied every entry it compared a key against, value and all,
/// and retained each counted field in it.
///
/// Keys sit in a list of their own now, so `has` reads no value. `get` copies
/// the one it answers, and that copy is the same however deep the key sits.
#[test]
fn an_ordered_map_lookup_costs_the_same_for_any_value_type() {
    let fields =
        |n: usize, f: &dyn Fn(usize) -> String| (0..n).map(f).collect::<Vec<_>>().join(", ");
    let shapes = [
        (
            "one Int",
            fields(1, &|i| format!("f{i}: Int")),
            fields(1, &|i| format!("f{i}: i")),
            "v.f0",
        ),
        (
            "64 Ints",
            fields(64, &|i| format!("f{i}: Int")),
            fields(64, &|i| format!("f{i}: i")),
            "v.f0",
        ),
        (
            "eight Strs",
            fields(8, &|i| format!("f{i}: Str")),
            fields(8, &|i| format!("f{i}: str.format(ctx, \"x${{i}}\")")),
            "v.f0.length()",
        ),
    ];
    // One leaf, and a tree three levels deep.
    let sizes = [7u64, 2000];
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        // (shape, size) -> (get, has)
        let mut costs = std::collections::BTreeMap::new();
        for (i, (name, value, make, read)) in shapes.iter().enumerate() {
            let source = lookups(
                &format!("struct Value {{ {value} }}"),
                &format!("Value {{ {make} }}"),
                read,
            );
            let binary = build(&format!("orderedmap-lookup-{i}"), &source);
            for size in sizes {
                let keys = (0..LOOKUPS).map(|j| j * 3 % size);
                let got: u64 = if i == 2 {
                    keys.map(|k| 1 + k.to_string().len() as u64).sum()
                } else {
                    keys.sum()
                };
                let at = size.to_string();
                let (get, get_blocks) = per_op(
                    backend,
                    &binary,
                    "get",
                    &[&at],
                    LOOKUPS,
                    &format!("{got}\n"),
                );
                let (has, has_blocks) = per_op(
                    backend,
                    &binary,
                    "has",
                    &[&at],
                    LOOKUPS,
                    &format!("{LOOKUPS}\n"),
                );
                assert_eq!(
                    (get_blocks, has_blocks),
                    (0, 0),
                    "{backend}, {name}: a lookup allocated"
                );
                eprintln!("{backend}, {name}, {size} keys: get {get:?}, has {has:?} instructions");
                costs.insert((i, size), (get, has));
            }
        }
        for size in sizes {
            let Some((_, Some(has1))) = costs.get(&(0, size)).copied() else {
                continue;
            };
            for (i, (name, ..)) in shapes.iter().enumerate().skip(1) {
                let Some((_, Some(has))) = costs.get(&(i, size)).copied() else {
                    continue;
                };
                if has * 10 > has1 * 12 {
                    failures.push(format!(
                        "{backend}, {size} keys: `has` on {name} is {has} instructions against {has1} on one Int"
                    ));
                }
            }
        }
        // What `get` adds over `has` is the copy of the value it answers, once.
        for (i, (name, ..)) in shapes.iter().enumerate() {
            let value = |size| match costs.get(&(i, size)).copied() {
                Some((Some(get), Some(has))) => Some(get.saturating_sub(has)),
                _ => None,
            };
            let (Some(shallow), Some(deep)) = (value(7), value(2000)) else {
                continue;
            };
            if deep * 10 > shallow * 12 + 500 {
                failures.push(format!(
                    "{backend}: `get` on {name} adds {deep} instructions over `has` three levels deep, \
                     and {shallow} in one leaf"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

const REPLACES: u64 = 20_000;

/// A map of `size` `Int` keys to values of type `Value`, nothing else holding
/// it, and each key in turn replaced, 20,000 times. `main` takes the mode and
/// the size.
fn replaces(value: &str, make: &str) -> String {
    format!(
        r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/orderedmap" import * as orderedmap;
from "core/orderedmap" import {{ OrderedMap }};
from "native" import {{ NativeHost }};
from "platform/effect" import {{ Allocator, Environment, Stdout }};

{value}

fn make(i: Int): Value {{
  {make}
}}

fn sets<C: Allocator>(ctx: C, m: OrderedMap<Int, Value>, i: Int, n: Int): OrderedMap<Int, Value> {{
  if (i >= n) {{ m }} else {{ sets(ctx, m.insert(ctx, i * 3 % m.size, make(i)), i + 1, n) }}
}}

export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = context {{ Allocator: host.alloc, Environment: host.env, Stdout: host.stdout }};
  let args = env.arguments(ctx);
  let size = args.get(1).andThen(fn(s) => s.toInt()).withDefault(1);
  let m = orderedmap.of(ctx, list.range(ctx, 0, size).mapCtx(ctx, fn(_c, i) => (i, make(i))));
  let answer = match (args.first()) {{
    .Some("set") => sets(ctx, m, 0, {REPLACES}).size,
    _ => 0,
  }};
  io.println(ctx, "${{answer}}").mapErr(fn(_e) => "stdout")
}}
"#
    )
}

/// **An insert hands its value down the tree once a level.** The value went
/// from the node's insert to a function for the branch and from there to the
/// child's insert, so a large one was copied twice a level on the way to the
/// leaf that takes it.
///
/// What a 64-`Int` value adds to a replace over a one-`Int` one, three levels
/// down, is held under twice what it adds in one leaf. Copied twice a level, it
/// added about three and a half times as much on the stencil backend.
#[test]
fn an_insert_copies_a_large_value_once_a_level() {
    let fields =
        |n: usize, f: &dyn Fn(usize) -> String| (0..n).map(f).collect::<Vec<_>>().join(", ");
    let shapes = [1usize, 64];
    let sizes = [7u64, 2000];
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        // (fields, size) -> instructions a replace
        let mut costs = std::collections::BTreeMap::new();
        for n in shapes {
            let source = replaces(
                &format!(
                    "struct Value {{ {} }}",
                    fields(n, &|i| format!("f{i}: Int"))
                ),
                &format!("Value {{ {} }}", fields(n, &|i| format!("f{i}: i"))),
            );
            let binary = build(&format!("orderedmap-replace-{n}"), &source);
            for size in sizes {
                let at = size.to_string();
                let (cost, blocks) = per_op(
                    backend,
                    &binary,
                    "set",
                    &[&at],
                    REPLACES,
                    &format!("{size}\n"),
                );
                assert_eq!(
                    blocks, 0,
                    "{backend}, {n} fields, {size} keys: a replace allocated"
                );
                eprintln!("{backend}, {n} fields, {size} keys: {cost:?} instructions a replace");
                costs.insert((n, size), cost);
            }
        }
        let value = |size| match (costs[&(1, size)], costs[&(64, size)]) {
            (Some(small), Some(large)) => Some(large.saturating_sub(small)),
            _ => None,
        };
        let (Some(shallow), Some(deep)) = (value(7), value(2000)) else {
            continue;
        };
        if deep > shallow * 2 {
            failures.push(format!(
                "{backend}: 64 Ints add {deep} instructions to a replace three levels deep, \
                 and {shallow} in one leaf"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The same `size` `Str` keys in an ordered map and in a sorted list, and
/// whether each holds a key asked 100,000 times: of the map with `has`, and of
/// the list with a binary search. `main` takes the mode and the size.
const STR_LOOKUPS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/orderedmap" import * as orderedmap;
from "core/orderedmap" import { OrderedMap };
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn holds(ks: [Str], k: Str, lo: Int, hi: Int): Bool {
  if (lo >= hi) { false } else {
    let mid = (lo + hi) / 2;
    match (ks[mid]) {
      .Some(m) => if (m == k) { true } else if (m < k) { holds(ks, k, mid + 1, hi) } else { holds(ks, k, lo, mid) },
      .None => false,
    }
  }
}

fn mapped(m: OrderedMap<Str, Int>, ks: [Str], i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc } else {
    let k = ks[i % ks.length()].withDefault("");
    mapped(m, ks, i + 1, n, acc + (if (m.has(k)) { 1 } else { 0 }))
  }
}

fn searched(sorted: [Str], ks: [Str], i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc } else {
    let k = ks[i % ks.length()].withDefault("");
    searched(sorted, ks, i + 1, n, acc + (if (holds(sorted, k, 0, sorted.length())) { 1 } else { 0 }))
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let size = args[1].andThen(fn(s) => s.toInt()).withDefault(1);
  let ks = list.range(ctx, 0, size).mapCtx(ctx, fn(c, i) => str.format(c, "key-${i * 7919 % size}"));
  let m = orderedmap.of(ctx, ks.mapCtx(ctx, fn(_c, k) => (k, k.length())));
  let sorted = ks.sort(ctx);
  let answer = match (args.first()) {
    .Some("map") => mapped(m, ks, 0, 100000, 0),
    .Some("list") => searched(sorted, ks, 0, 100000, 0),
    _ => 0,
  };
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// **An ordered lookup over `Str` keys costs less than a binary search over a
/// sorted list does.** Each node read its keys and children with `list.get`,
/// which retains the element it answers, so the search retained and released
/// every key it compared and every node it passed through: 2,000 keys cost
/// 1.72 times the binary search on the copy-and-patch backend. Read by index,
/// a key or a child is a word of its node, and that's 1.31. Scanned in the
/// runtime, a node's keys cost 0.85 of it. Bisected there rather than read in
/// order, they cost 0.69, because a lookup compares about as many `Str`s as
/// the binary search does.
#[test]
fn an_ordered_lookup_over_str_keys_costs_less_than_a_binary_search_does() {
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("str-lookups", STR_LOOKUPS);
        let want = format!("{LOOKUPS}\n");
        let (map, _) = per_op(backend, &binary, "map", &["2000"], LOOKUPS, &want);
        let (list, _) = per_op(backend, &binary, "list", &["2000"], LOOKUPS, &want);
        eprintln!("{backend}: map {map:?}, list {list:?} instructions a lookup");
        let (Some(map), Some(list)) = (map, list) else {
            continue;
        };
        if map * 10 > list * 8 {
            failures.push(format!(
                "{backend}: an ordered lookup over 2,000 `Str` keys is {map} instructions \
                 against {list} for a binary search"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The same `size` keys in ordered maps at plain and at struct keys, and
/// whether one holds a key asked 100,000 times. `text` asks the map at `Str`
/// keys, `name` the one at keys wrapping one `Str`, `field` the one at keys of
/// a `Str` and an empty `Str`, `int` the map at `Int` keys and `when` the one
/// at keys of an `Int` and a zero.
const KEY_LOOKUPS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/order" import { Equal, Ordered };
from "core/orderedmap" import * as orderedmap;
from "core/orderedmap" import { OrderedMap };
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

derive Equal, Ordered for Name;
struct Name(Str);

derive Equal, Ordered for Field;
struct Field { owner: Str, attribute: Str }

derive Equal, Ordered for When;
struct When { at: Int, seq: Int }

fn asked<K: Ordered>(m: OrderedMap<K, Int>, ks: [K], i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc } else {
    match (ks[i % ks.length()]) {
      .Some(k) => asked(m, ks, i + 1, n, acc + (if (m.has(k)) { 1 } else { 0 })),
      .None => acc,
    }
  }
}

fn keyed<C: Allocator, K: Ordered>(ctx: C, ks: [K]): OrderedMap<K, Int> {
  orderedmap.of(ctx, ks.mapCtx(ctx, fn(_c, k) => (k, 1)))
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let size = args[1].andThen(fn(s) => s.toInt()).withDefault(1);
  let ns = list.range(ctx, 0, size).mapCtx(ctx, fn(_c, i) => i * 7919 % size * 3);
  let ts = ns.mapCtx(ctx, fn(c, i) => str.format(c, "key-${i}"));
  let answer = match (args.first()) {
    .Some("text") => asked(keyed(ctx, ts), ts, 0, 100000, 0),
    .Some("name") => {
      let ks = ts.mapCtx(ctx, fn(_c, t) => Name(t));
      asked(keyed(ctx, ks), ks, 0, 100000, 0)
    },
    .Some("field") => {
      let ks = ts.mapCtx(ctx, fn(_c, t) => Field { owner: t, attribute: "" });
      asked(keyed(ctx, ks), ks, 0, 100000, 0)
    },
    .Some("int") => asked(keyed(ctx, ns), ns, 0, 100000, 0),
    .Some("when") => {
      let ks = ns.mapCtx(ctx, fn(_c, n) => When { at: n, seq: 0 });
      asked(keyed(ctx, ks), ks, 0, 100000, 0)
    },
    _ => 0,
  };
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// Lookups in [`KEY_LOOKUPS`] at struct keys `slow` cost more than `ratio`
/// tenths of what they cost at plain keys `fast`, a failure a backend.
fn struct_key_failures(slow: &str, fast: &str, ratio: u64) -> Vec<String> {
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build(&format!("{slow}-key-lookups"), KEY_LOOKUPS);
        let want = format!("{LOOKUPS}\n");
        let (s, _) = per_op(backend, &binary, slow, &["2000"], LOOKUPS, &want);
        let (f, _) = per_op(backend, &binary, fast, &["2000"], LOOKUPS, &want);
        eprintln!("{backend}: {slow} {s:?}, {fast} {f:?} instructions a lookup");
        let (Some(s), Some(f)) = (s, f) else {
            continue;
        };
        if s * 10 > f * ratio {
            failures.push(format!(
                "{backend}: an ordered lookup over 2,000 keys is {s} instructions at \
                 `{slow}` keys against {f} at `{fast}` keys"
            ));
        }
    }
    failures
}

/// **A lookup at keys that wrap one `Str` costs what one at `Str` keys does.**
/// Such a key compares as its `Str`, but `seek` was the runtime's scan only at
/// `Str` itself: at the wrapper a debug build ran the body a step at a time,
/// and called the derived `compare` for every key.
#[test]
fn an_ordered_lookup_at_a_key_wrapping_a_str_costs_what_one_at_str_does() {
    let failures = struct_key_failures("name", "text", 11);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// **A lookup at keys of two `Str`s costs about what one at `Str` keys does**
/// where the first `Str`s differ, as a derived `compare` reads the second only
/// where the first are equal.
#[test]
fn an_ordered_lookup_at_a_key_of_two_strs_costs_about_what_one_at_str_does() {
    let failures = struct_key_failures("field", "text", 12);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// **A lookup at keys of two `Int`s costs not much more than one at `Int`
/// keys** where the first `Int`s differ. A debug build ran `seek`'s body at
/// them, calling the derived `compare` for every key: 656 instructions a
/// lookup on the copy-and-patch backend against 353 at `Int` keys.
#[test]
fn an_ordered_lookup_at_a_key_of_two_ints_costs_about_what_one_at_int_does() {
    let failures = struct_key_failures("when", "int", 14);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// [`STR_LOOKUPS`] at `Int` keys: the same `size` keys in an ordered map and
/// in a sorted list, and whether each holds a key asked 100,000 times.
const INT_LOOKUPS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/orderedmap" import * as orderedmap;
from "core/orderedmap" import { OrderedMap };
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn holds(ks: [Int], k: Int, lo: Int, hi: Int): Bool {
  if (lo >= hi) { false } else {
    let mid = (lo + hi) / 2;
    match (ks[mid]) {
      .Some(m) => if (m == k) { true } else if (m < k) { holds(ks, k, mid + 1, hi) } else { holds(ks, k, lo, mid) },
      .None => false,
    }
  }
}

fn mapped(m: OrderedMap<Int, Int>, ks: [Int], i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc } else {
    let k = ks[i % ks.length()].withDefault(0);
    mapped(m, ks, i + 1, n, acc + (if (m.has(k)) { 1 } else { 0 }))
  }
}

fn searched(sorted: [Int], ks: [Int], i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc } else {
    let k = ks[i % ks.length()].withDefault(0);
    searched(sorted, ks, i + 1, n, acc + (if (holds(sorted, k, 0, sorted.length())) { 1 } else { 0 }))
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let size = args[1].andThen(fn(s) => s.toInt()).withDefault(1);
  let ks = list.range(ctx, 0, size).mapCtx(ctx, fn(_c, i) => i * 7919 % size * 3);
  let m = orderedmap.of(ctx, ks.mapCtx(ctx, fn(_c, k) => (k, k)));
  let sorted = ks.sort(ctx);
  let answer = match (args.first()) {
    .Some("map") => mapped(m, ks, 0, 100000, 0),
    .Some("list") => searched(sorted, ks, 0, 100000, 0),
    _ => 0,
  };
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// **An ordered lookup over `Int` keys costs about what a binary search over a
/// sorted list does.** A node's keys are scanned by `seek`, which a debug
/// build ran a step at a time through the frame: over 2,000 keys a lookup
/// cost 637 instructions on the copy-and-patch backend, against 381 for the
/// binary search. The runtime scans a node at `Int` and `Str` keys in one
/// native loop, and a lookup costs 379.
#[test]
fn an_ordered_lookup_over_int_keys_costs_about_what_a_binary_search_does() {
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("int-lookups", INT_LOOKUPS);
        let want = format!("{LOOKUPS}\n");
        let (map, _) = per_op(backend, &binary, "map", &["2000"], LOOKUPS, &want);
        let (list, _) = per_op(backend, &binary, "list", &["2000"], LOOKUPS, &want);
        eprintln!("{backend}: map {map:?}, list {list:?} instructions a lookup");
        let (Some(map), Some(list)) = (map, list) else {
            continue;
        };
        if map * 10 > list * 14 {
            failures.push(format!(
                "{backend}: an ordered lookup over 2,000 `Int` keys is {map} instructions \
                 against {list} for a binary search"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A chain of `depth` nodes below a root, each the one child of the one
/// above, and `mode` walked over it until about `ops` steps have been taken:
/// `down` steps from each node into its child, and `across` reads each node's
/// child from a list of every node instead. `main` takes the mode, the depth
/// and the steps.
const DESCENTS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Node { at: Int, kids: [Node] }

fn chain<C: Allocator>(ctx: C, n: Int, acc: Node): Node {
  if (n == 0) { acc } else { chain(ctx, n - 1, Node { at: n, kids: [acc] }) }
}

fn down(n: Node, steps: Int): Int {
  match (n.kids[0]) {
    .Some(child) => down(child, steps + 1),
    .None => steps + n.at,
  }
}

fn across(nodes: [Node], i: Int, steps: Int): Int {
  match (nodes[i]) {
    .Some(n) => match (n.kids[0]) {
      .Some(_child) => across(nodes, i + 1, steps + 1),
      .None => steps + n.at,
    },
    .None => steps,
  }
}

fn spine<C: Allocator>(ctx: C, n: Node, acc: [Node]): [Node] {
  match (n.kids[0]) {
    .Some(child) => spine(ctx, child, acc.push(ctx, n)),
    .None => acc.push(ctx, n),
  }
}

fn rounds(root: Node, nodes: [Node], mode: Str, k: Int, acc: Int): Int {
  if (k == 0) { acc } else {
    let got = if (mode == "down") { down(root, 0) } else { across(nodes, 0, 0) };
    rounds(root, nodes, mode, k - 1, acc + got)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let depth = args[1].andThen(fn(s) => s.toInt()).withDefault(1);
  let ops = args[2].andThen(fn(s) => s.toInt()).withDefault(0);
  let root = chain(ctx, depth, Node { at: 0, kids: [] });
  let nodes = spine(ctx, root, []);
  let mode = args.first().withDefault("none");
  let answer = if (mode == "none") { 0 } else { rounds(root, nodes, mode, ops / depth, 0) };
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// **Stepping down a chain it was lent costs less than reading each node's
/// child out of a list.** The child a step matched out of its node was the
/// next step's own, so each step retained it and released the node before it:
/// 69 instructions a step against 70 across the list on the copy-and-patch
/// backend, and 27 against 16 on LLVM. The caller's count holds the whole
/// chain for the whole walk, so the walk borrows all the way down: 28 against
/// 52 on copy-and-patch, and 6.1 against 8.0 on LLVM. On copy-and-patch, a
/// read with a `match` on it later went straight to the element or the
/// `.None` arm, without building the option: 25 against 31. Each count is
/// rounded down, and 8.0 can read as 7, so a step may cost 90% of a read,
/// where retaining cost 40 more on copy-and-patch.
#[test]
fn stepping_down_a_lent_chain_costs_less_than_reading_it_from_a_list() {
    const DEPTH: u64 = 1000;
    const STEPS: u64 = 1_000_000;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("descents", DESCENTS);
        let (depth, steps) = (DEPTH.to_string(), STEPS.to_string());
        let args = [depth.as_str(), steps.as_str()];
        let want = format!("{STEPS}\n");
        let (down, _) = per_op(backend, &binary, "down", &args, STEPS, &want);
        let (across, _) = per_op(backend, &binary, "across", &args, STEPS, &want);
        eprintln!("{backend}: down {down:?}, across {across:?} instructions a step");
        let (Some(down), Some(across)) = (down, across) else {
            continue;
        };
        if down * 10 > across * 9 {
            failures.push(format!(
                "{backend}: a step down a chain is {down} instructions against {across} \
                 for reading the same child from a list"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A list of 64 numbers, and `mode` done to it `k` times: `swap` swaps two
/// elements with two chained `replaceAt`s, and `write` writes one. `main`
/// takes the mode and `k`, and prints the list's length plus `k`.
const LIST_SWAPS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn filled<C: Allocator>(ctx: C, n: Int, acc: [Int]): [Int] {
  if (n == 0) { acc } else { filled(ctx, n - 1, acc.push(ctx, n)) }
}

fn swap<C: Allocator>(ctx: C, xs: [Int], i: Int, j: Int): [Int] {
  let a = xs.getOr(i, 0);
  let b = xs.getOr(j, 0);
  xs.replaceAt(ctx, i, b).replaceAt(ctx, j, a)
}

fn swaps<C: Allocator>(ctx: C, xs: [Int], k: Int): [Int] {
  if (k == 0) { xs } else { swaps(ctx, swap(ctx, xs, k % 64, k * 7 % 64), k - 1) }
}

fn writes<C: Allocator>(ctx: C, xs: [Int], k: Int): [Int] {
  if (k == 0) { xs } else { writes(ctx, xs.replaceAt(ctx, k % 64, xs.getOr(k * 7 % 64, 0)), k - 1) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let k = args[1].andThen(fn(s) => s.toInt()).withDefault(0);
  let mode = args.first().withDefault("none");
  let xs = filled(ctx, 64, []);
  let answer = if (mode == "swap") {
    swaps(ctx, xs, k).length() + k
  } else if (mode == "write") {
    writes(ctx, xs, k).length() + k
  } else {
    0
  };
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// **The second write of a swap doesn't test the count again, on LLVM.** The
/// first `replaceAt` found the list's count at one and wrote in place, and
/// nothing between the two takes a count, so the second goes straight to its
/// write. A swap step cost 40 instructions against 27 for a step of one write;
/// it is now 33. The bound is 1.3 times a write.
#[test]
fn the_second_write_of_a_swap_skips_the_count_test() {
    const STEPS: u64 = 1_000_000;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("list_swaps", LIST_SWAPS);
        let steps = STEPS.to_string();
        let args = [steps.as_str()];
        let want = format!("{}\n", STEPS + 64);
        let (swap, _) = per_op(backend, &binary, "swap", &args, STEPS, &want);
        let (write, _) = per_op(backend, &binary, "write", &args, STEPS, &want);
        eprintln!("{backend}: swap {swap:?}, write {write:?} instructions a step");
        let (Some(swap), Some(_)) = (swap, write) else {
            continue;
        };
        if backend == "llvm" && swap > 45 {
            failures.push(format!(
                "{backend}: a swap step is {swap} instructions, over 45"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A list of 64 records, and `mode` done to it `k` times. `swap` swaps two
/// records through a generic `swap` called from two places, as a partition
/// does, and `write` writes one. Both print the list's length plus `k`.
/// `held` swaps while reading the list it swapped from, so every write copies,
/// and `edge` writes two places with chained `replaceAt`s, either of which may
/// be past the end; both print the sum of each place times its record's `at`.
const RECORD_SWAPS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Pair {
  cost: Float,
  at: Int,
}

fn filled<C: Allocator>(ctx: C, n: Int, acc: [Pair]): [Pair] {
  if (n == 0) { acc } else { filled(ctx, n - 1, acc.push(ctx, Pair { cost: 1.0, at: n })) }
}

fn swap<T, C: Allocator>(ctx: C, xs: [T], i: Int, j: Int): [T] {
  match ((xs.get(i), xs.get(j))) {
    (.Some(a), .Some(b)) => xs.replaceAt(ctx, i, b).replaceAt(ctx, j, a),
    _ => xs,
  }
}

fn swaps<C: Allocator>(ctx: C, xs: [Pair], k: Int): [Pair] {
  if (k == 0) { xs } else if (k % 2 == 0) {
    swaps(ctx, swap(ctx, xs, k % 64, k * 7 % 64), k - 1)
  } else {
    swaps(ctx, swap(ctx, xs, k * 5 % 64, k % 64), k - 1)
  }
}

fn writes<C: Allocator>(ctx: C, xs: [Pair], k: Int): [Pair] {
  let none = Pair { cost: 0.0, at: 0 };
  if (k == 0) { xs } else if (k % 2 == 0) {
    writes(ctx, xs.replaceAt(ctx, k % 64, xs.get(k * 7 % 64).withDefault(none)), k - 1)
  } else {
    writes(ctx, xs.replaceAt(ctx, k * 5 % 64, xs.get(k % 64).withDefault(none)), k - 1)
  }
}

fn held<C: Allocator>(ctx: C, xs: [Pair], k: Int, read: Int): ([Pair], Int) {
  if (k == 0) { (xs, read) } else {
    let ys = swap(ctx, xs, k % 64, k * 7 % 64);
    held(ctx, ys, k - 1, read + xs.length())
  }
}

fn edges<C: Allocator>(ctx: C, xs: [Pair], k: Int): [Pair] {
  if (k == 0) { xs } else {
    let a = Pair { cost: 2.0, at: k };
    let b = Pair { cost: 3.0, at: 0 - k };
    edges(ctx, xs.replaceAt(ctx, k % 70, a).replaceAt(ctx, k * 3 % 67, b), k - 1)
  }
}

fn sum(xs: [Pair], i: Int, acc: Int): Int {
  match (xs.get(i)) {
    .Some(p) => sum(xs, i + 1, acc + (i + 1) * p.at),
    .None => acc,
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let k = args[1].andThen(fn(s) => s.toInt()).withDefault(0);
  let mode = args.first().withDefault("none");
  let xs = filled(ctx, 64, []);
  let answer = if (mode == "swap") {
    swaps(ctx, xs, k).length() + k
  } else if (mode == "write") {
    writes(ctx, xs, k).length() + k
  } else if (mode == "held") {
    let (ys, read) = held(ctx, xs, k, 0);
    sum(ys, 0, read)
  } else if (mode == "edge") {
    sum(edges(ctx, xs, k), 0, 0)
  } else {
    0
  };
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`RECORD_SWAPS`] prints for `held` or `edge` over `k` steps, worked
/// out with a `Vec` of each record's `at`.
pub(crate) fn record_swapped(mode: &str, k: i64) -> String {
    let mut xs: Vec<i64> = (1..=64).rev().collect();
    let mut read = 0;
    for s in (1..=k).rev() {
        if mode == "held" {
            read += 64;
            xs.swap((s % 64) as usize, (s * 7 % 64) as usize);
        } else {
            if let Some(slot) = xs.get_mut((s % 70) as usize) {
                *slot = s;
            }
            if let Some(slot) = xs.get_mut((s * 3 % 67) as usize) {
                *slot = -s;
            }
        }
    }
    let sum: i64 = xs.iter().zip(1..).map(|(at, i)| i * at).sum();
    format!("{}\n", read + sum)
}

/// **A swap of records through a generic helper called from two places
/// answers as a `Vec` would, on every backend.** Swaps of a list that is read
/// after each, so every write copies, and pairs of writes either of which may
/// be past the end, under the heap check.
#[test]
fn a_swap_of_records_answers_whether_held_or_past_the_end() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("record_swaps", RECORD_SWAPS);
        for mode in ["held", "edge"] {
            let ran = ran_command(heap_checked(
                std::process::Command::new(&binary).args([mode, "500"]),
            ));
            assert_eq!(ran.status, 0, "{backend} {mode}: {}", ran.stderr);
            assert_eq!(ran.stdout, record_swapped(mode, 500), "{backend} {mode}");
        }
    }
}

/// **A generic swap called from two places inlines, on LLVM.** Its two
/// `replaceAt`s each kept their whole slow path in the body, which put it over
/// LLVM's inlining threshold once it had two callers: a swap step cost 52
/// instructions. The slow paths are now one shared out-of-line call, the swap
/// inlines, and a step is about 36. The bound is 38.
///
/// A write step was 33 and is now 26: its loop takes the list over on entry
/// and skips the count test. The swap's test sits in its own function, which
/// that can't see into.
#[test]
fn a_generic_swap_with_two_callers_inlines() {
    const STEPS: u64 = 1_000_000;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("record_swap_costs", RECORD_SWAPS);
        let steps = STEPS.to_string();
        let args = [steps.as_str()];
        let want = format!("{}\n", STEPS + 64);
        let (swap, _) = per_op(backend, &binary, "swap", &args, STEPS, &want);
        let (write, _) = per_op(backend, &binary, "write", &args, STEPS, &want);
        eprintln!("{backend}: swap {swap:?}, write {write:?} instructions a step");
        let (Some(swap), Some(_)) = (swap, write) else {
            continue;
        };
        if backend == "llvm" && swap > 38 {
            failures.push(format!(
                "{backend}: a swap step is {swap} instructions, over 38"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// **A `replaceAt` that writes in place saves no registers, on
/// copy-and-patch.** Its stencil copied the element a word at a time in a
/// loop over a stride it read at run time, and the loop kept clang from
/// moving the register saves the runtime call needs onto the call's own
/// path. A write step of a list of `Int`s cost 76 instructions and one of
/// two-word records 92. Each stride up to eight words now has its own
/// stencil, whose copy is straight-line: 59 and 75. The bounds are 63 and 80.
#[test]
fn a_replace_at_in_place_saves_no_registers() {
    const STEPS: u64 = 1_000_000;
    let steps = STEPS.to_string();
    let args = [steps.as_str()];
    let want = format!("{}\n", STEPS + 64);
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        if backend == "llvm" {
            continue;
        }
        for (name, source, bound) in [("ints", LIST_SWAPS, 63), ("records", RECORD_SWAPS, 80)] {
            let binary = build(&format!("replace_at_{name}"), source);
            let (write, _) = per_op(backend, &binary, "write", &args, STEPS, &want);
            eprintln!("{backend}: {name} write {write:?} instructions a step");
            if let Some(write) = write.filter(|w| *w > bound) {
                failures.push(format!(
                    "{backend}: a write step of {name} is {write} instructions, over {bound}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A search tree of the keys 0 to 1023, each holding twice its key, and
/// `mode` asked of it for `ops` keys in turn: `get` answers the number a node
/// holds, and `has` answers whether the key is there. `main` takes the mode and
/// the count.
const TREE_LOOKUPS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

enum Tree {
  Leaf,
  Node { left: Tree, key: Int, val: Int, right: Tree },
}

fn build<C: Allocator>(ctx: C, lo: Int, hi: Int): Tree {
  if (lo > hi) {
    .Leaf
  } else {
    let mid = (lo + hi) / 2;
    .Node { left: build(ctx, lo, mid - 1), key: mid, val: mid * 2, right: build(ctx, mid + 1, hi) }
  }
}

fn get(t: Tree, key: Int): Option<Int> {
  match (t) {
    .Leaf => .None,
    .Node { left, key: k, val, right } => {
      if (key == k) { .Some(val) } else if (key < k) { get(left, key) } else { get(right, key) }
    },
  }
}

fn has(t: Tree, key: Int): Bool {
  match (t) {
    .Leaf => false,
    .Node { left, key: k, val: _, right } => {
      if (key == k) { true } else if (key < k) { has(left, key) } else { has(right, key) }
    },
  }
}

fn gets(t: Tree, i: Int, n: Int, acc: Int): Int {
  if (i == n) { acc } else { gets(t, i + 1, n, acc + get(t, i % 1024).withDefault(0)) }
}

fn hases(t: Tree, i: Int, n: Int, acc: Int): Int {
  if (i == n) { acc } else { hases(t, i + 1, n, if (has(t, i % 1024)) { acc + 1 } else { acc }) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let n = args[1].andThen(fn(s) => s.toInt()).withDefault(0);
  let t = build(ctx, 0, 1023);
  let answer = match (args.first()) {
    .Some("get") => gets(t, 0, n, 0),
    .Some("has") => hases(t, 0, n, 0),
    _ => 0,
  };
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// **Looking up the number a tree node holds costs what asking whether the
/// key is there costs.** `get` answers `.Some(val)`, and keeping `val` took
/// the node it came out of. So `get` owned its tree: each step down retained
/// the two children it matched out and released the node before it. A lookup
/// cost 775 instructions against 111 for `has` on LLVM, and 1265 against 336
/// on copy-and-patch. A number holds no count, so `get` borrows the tree the
/// whole way down, as `has` does: 113 and 345.
#[test]
fn a_tree_lookup_that_answers_a_number_costs_what_a_membership_test_does() {
    const OPS: u64 = 1 << 20;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("tree-lookups", TREE_LOOKUPS);
        let ops = OPS.to_string();
        let (get, get_blocks) = per_op(backend, &binary, "get", &[&ops], OPS, "1072693248\n");
        let (has, has_blocks) = per_op(backend, &binary, "has", &[&ops], OPS, &format!("{OPS}\n"));
        eprintln!("{backend}: get {get:?}, has {has:?} instructions a lookup");
        assert_eq!(
            (get_blocks, has_blocks),
            (0, 0),
            "{backend}: a lookup took a block"
        );
        let (Some(get), Some(has)) = (get, has) else {
            continue;
        };
        if get * 10 > has * 12 + 20 {
            failures.push(format!(
                "{backend}: a tree lookup answering a number is {get} instructions \
                 against {has} for a membership test"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// 2,000 records of four `Str`s, four `Int`s and a `[Str]`, #266's shape, and
/// `mode` run over them 250 times: `map` and `filterMap` copy the list through
/// a lambda that keeps every element, and `values` reads them back out of a
/// map. Enough times that the work outweighs what launching the process costs,
/// which moves with the machine's load.
const PROJECTIONS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/orderedmap" import * as orderedmap;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Wide {
  a: Str,
  b: Str,
  c: Str,
  d: Str,
  e: Int,
  f: Int,
  g: Int,
  h: Int,
  tags: [Str],
}

fn wide<C: Allocator>(ctx: C, i: Int): Wide {
  let s = str.format(ctx, "w${i}");
  Wide { a: s, b: s, c: s, d: s, e: i, f: i, g: i, h: i, tags: [s] }
}

fn times<C: Allocator>(ctx: C, k: Int, acc: Int, f: fn(C) => Int): Int {
  if (k == 0) { acc } else { times(ctx, k - 1, acc + f(ctx), f) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let xs = list.range(ctx, 0, 2000).mapCtx(ctx, fn(c, i) => wide(c, i));
  let m = orderedmap.of(ctx, xs.map(ctx, fn(w) => (w.e, w)));
  let answer = match (env.arguments(ctx).first()) {
    .Some("map") => times(ctx, 250, 0, fn(c) => xs.map(c, fn(w) => w).length()),
    .Some("filterMap") => times(ctx, 250, 0, fn(c) => xs.filterMap(c, fn(w) => .Some(w)).length()),
    .Some("values") => times(ctx, 250, 0, fn(c) => m.values(c).length()),
    _ => 0,
  };
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// **`filterMap` and `OrderedMap.values` cost about what `map` costs**
/// (buri-lang/buri#266). `filterMap` was a fold through a closure that owned
/// each element it was handed and pushed what it kept. The push outgrew its
/// block again and again, and each move to a bigger block retained every
/// element already there. `values` appended each node's values to one list
/// the same way. Against `map`, in instructions an element, `filterMap` was 3
/// and 5 times on the copy-and-patch and LLVM backends, and `values` 2.2 and 4
/// times.
///
/// `filterMap` is a loop like `filter` now, writing into a block the length of
/// the list. Every value sits in a leaf, and `values` flattens the leaves' own
/// lists into one block sized once.
#[test]
fn filter_map_and_values_cost_about_what_map_costs() {
    let elems = 2000 * 250;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("list-projections", PROJECTIONS);
        let mut cost = std::collections::BTreeMap::new();
        for mode in ["map", "filterMap", "values"] {
            let (n, _blocks) = per_op(backend, &binary, mode, &[], elems, &format!("{elems}\n"));
            eprintln!("{backend}, {mode}: {n:?} instructions an element");
            cost.insert(mode, n);
        }
        let Some(Some(map)) = cost.get("map").copied() else {
            continue;
        };
        for (mode, times) in [("filterMap", 13), ("values", 13)] {
            let Some(Some(n)) = cost.get(mode).copied() else {
                continue;
            };
            if n * 10 > map * times + 200 {
                failures.push(format!(
                    "{backend}: {mode} is {n} instructions an element against map's {map}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// 2,000 `Int`s in `mode`'s order, sorted 50 times. `main` takes the mode.
const SORTS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn times<C: Allocator>(ctx: C, xs: [Int], k: Int, acc: Int): Int {
  if (k == 0) { acc } else { times(ctx, xs, k - 1, acc + xs.sort(ctx).first().withDefault(0) + 1) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let mode = env.arguments(ctx).first().withDefault("none");
  let xs = list.range(ctx, 0, 2000).map(ctx, fn(i) => match (mode) {
    "ascending" => i,
    "descending" => 2000 - i,
    _ => (i * 7919) % 2003,
  });
  let answer = if (mode == "none") { 0 } else { times(ctx, xs, 50, 0) };
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// **Sorting a list that is already in order, either way, costs a fraction of
/// sorting a shuffled one.** `sortBy` was a bottom-up merge from runs of one,
/// so it made the same eleven passes over 2,000 elements whatever their order.
/// An ascending list cost 0.83 times a shuffled one on LLVM and 0.73 on the
/// copy-and-patch backend, and a descending one 0.94 and 0.77. Now a scan
/// finds both, and they cost under a tenth.
#[test]
fn sorting_an_ordered_list_costs_a_fraction_of_a_shuffled_one() {
    let elems = 2000 * 50;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("list-sorts", SORTS);
        let mut cost = std::collections::BTreeMap::new();
        for (mode, answer) in [
            ("shuffled", "50\n"),
            ("ascending", "50\n"),
            ("descending", "100\n"),
        ] {
            let (n, _blocks) = per_op(backend, &binary, mode, &[], elems, answer);
            eprintln!("{backend}, {mode}: {n:?} instructions an element");
            cost.insert(mode, n);
        }
        let Some(Some(shuffled)) = cost.get("shuffled").copied() else {
            continue;
        };
        for mode in ["ascending", "descending"] {
            let Some(Some(n)) = cost.get(mode).copied() else {
                continue;
            };
            if n * 4 > shuffled {
                failures.push(format!("{backend}: {mode} is {n} instructions an element against shuffled's {shuffled}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `k` sorts of the same 4,096 shuffled `Int`s. `main` takes `k`.
const MERGES: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn times<C: Allocator>(ctx: C, xs: [Int], k: Int, acc: Int): Int {
  if (k == 0) { acc } else { times(ctx, xs, k - 1, acc + xs.sort(ctx).get(2047).withDefault(0)) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let xs = list.range(ctx, 0, 4096).map(ctx, fn(i) => (i * 7919) % 4099);
  io.println(ctx, "${times(ctx, xs, k, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// The two counts of sorts [`MERGE_BOUND`] is measured between.
const MERGE_SORTS: (u64, u64) = (10, 40);

/// What sorting one element of [`MERGES`] costs on the copy-and-patch
/// backend, in instructions: its share of the insertion sort and of every
/// merge pass. It measured 321 once each merge step's index stayed in its
/// register, and 368 before, when every step stored the index and
/// read it back. On macOS it measured 320 once a step that leaves the loop as
/// well as going round kept its next value in its register too, and 338 while
/// such a step stored it. The bound sits halfway between those two, so the
/// old code fails it, with room for the counter's noise of well under 1%.
const MERGE_BOUND: f64 = 329.0;

/// **A merge step keeps its indexes in registers**: the index a step moves
/// past is computed into the register the loop holds it in, tested there,
/// and the test and its branch are one instruction.
#[test]
fn a_merge_step_keeps_its_indexes_in_registers() {
    let (fewer, more) = MERGE_SORTS;
    let elems = (more - fewer) * 4096;
    // 4,099 is prime and 7,919 is not a multiple of it, so the keys are 4,096
    // distinct numbers below 4,099, and the sorted list's middle one is fixed.
    let mut keys: Vec<u64> = (0..4096u64).map(|i| i * 7919 % 4099).collect();
    keys.sort_unstable();
    let middle = keys.get(2047).copied().unwrap_or_default();
    let answer = |k: u64| format!("{}\n", k * middle);
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("list-merges", MERGES);
        let n = steps_cost(backend, &binary, MERGE_SORTS, answer);
        let each = n.map(|n| n as f64 / elems as f64);
        eprintln!("{backend}: {each:?} instructions an element");
        if backend == "stencil" && each.is_some_and(|e| e > MERGE_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions an element, over {MERGE_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Trees built and dropped until about a million nodes have been, `depth`
/// levels each. `parallel` builds eight a round in a fan-out and drops them in
/// the caller, so most blocks are freed on a thread that didn't allocate them.
const TREES: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/tasks" import * as tasks;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout, Tasks };

enum Tree { Leaf, Node(Tree, Int, Tree) }

fn build<C: Allocator>(ctx: C, d: Int, v: Int): Tree {
  if (d == 0) { .Leaf } else { .Node(build(ctx, d - 1, v * 2), v, build(ctx, d - 1, v * 2 + 1)) }
}

fn sum(t: Tree): Int {
  match (t) { .Leaf => 0, .Node(l, v, r) => sum(l) + v % 7 + sum(r) }
}

fn pow2(d: Int): Int {
  if (d == 0) { 1 } else { 2 * pow2(d - 1) }
}

fn rounds<C: Allocator>(ctx: C, d: Int, k: Int, acc: Int): Int {
  if (k == 0) { acc } else { rounds(ctx, d, k - 1, acc + sum(build(ctx, d, 1))) }
}

fn fanned<C: Allocator + Tasks>(ctx: C, d: Int, k: Int, acc: Int): Int {
  if (k == 0) {
    acc
  } else {
    let trees = tasks.parallel(ctx, list.range(ctx, 0, 8), fn(c, _i, _x) => build(c, d, 1));
    fanned(ctx, d, k - 1, acc + trees.fold(fn(a, t) => a + sum(t), 0))
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout, Tasks: host.tasks };
  let args = env.arguments(ctx);
  let depth = args.get(1).andThen(fn(s) => s.toInt()).withDefault(1);
  let answer = match (args.first()) {
    .Some("trees") => rounds(ctx, depth, 1048576 / pow2(depth), 0),
    .Some("parallel") => fanned(ctx, depth, 131072 / pow2(depth), 0),
    _ => 0,
  };
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// **A tree too big for the block cache costs about what a small one does, a
/// node.** Every node is two blocks, and once a tree outgrew the cache each
/// was a `malloc` and a `free` from the system allocator. A 2¹⁶-node tree cost
/// 2.71 times a 63-node one a node on LLVM, and 2.16 times on the
/// copy-and-patch backend. Blocks up to 1 KiB now come from the runtime's own
/// pages, and that's 1.47 and 1.37.
///
/// A fresh page's blocks now come off its bump in the allocator's fast path,
/// without a call. A 2¹⁶-node tree went from 602 to 533 instructions a node on
/// the copy-and-patch backend.
///
/// A miss now takes a small block off its page with no call and no stack
/// frame, and a sweep gives a free list back to the allocator in one pass:
/// 533 to 471. The bound sits about halfway.
#[test]
fn a_big_tree_costs_about_what_a_small_one_does_a_node() {
    let total = |depth: u32| {
        let nodes = (1u64 << depth) - 1;
        let one: u64 = (1..=nodes).map(|i| i % 7).sum();
        (nodes, one)
    };
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("trees", TREES);
        let mut cost = std::collections::BTreeMap::new();
        for depth in [6u32, 16] {
            let (nodes, one) = total(depth);
            let trees = (1u64 << 20) >> depth;
            let at = depth.to_string();
            let (n, _blocks) = per_op(
                backend,
                &binary,
                "trees",
                &[&at],
                trees * nodes,
                &format!("{}\n", one * trees),
            );
            eprintln!("{backend}, depth {depth}: {n:?} instructions a node");
            cost.insert(depth, n);
        }
        // Blocks freed on threads that didn't allocate them.
        let (nodes, one) = total(12);
        let rounds = (1u64 << 17) >> 12;
        per_op(
            backend,
            &binary,
            "parallel",
            &["12"],
            rounds * 8 * nodes,
            &format!("{}\n", one * 8 * rounds),
        );
        let (Some(Some(small)), Some(Some(big))) = (cost.get(&6).copied(), cost.get(&16).copied())
        else {
            continue;
        };
        if big * 10 > small * 18 {
            failures.push(format!("{backend}: a 2^16-node tree is {big} instructions a node against {small} for 63 nodes"));
        }
        if backend == "stencil" && big > 502 {
            failures.push(format!(
                "{backend}: a 2^16-node tree is {big} instructions a node, over 502"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

const NAMED_COMPARES: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/order" import { Order };
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Name(Str);

derive Equal, Ordered for Name;

fn named(ks: [Name], i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc } else {
    let at = i % 1000;
    let after = match ((ks[at], ks[at + 1])) {
      (.Some(a), .Some(b)) => if (a.compare(b) == Order.Less) { 0 } else { 1 },
      _ => 0,
    };
    named(ks, i + 1, n, acc + after)
  }
}

fn plain(ks: [Str], i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc } else {
    let at = i % 1000;
    let after = match ((ks[at], ks[at + 1])) {
      (.Some(a), .Some(b)) => if (a.compare(b) == Order.Less) { 0 } else { 1 },
      _ => 0,
    };
    plain(ks, i + 1, n, acc + after)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let ks = list.range(ctx, 0, 1001).mapCtx(ctx, fn(c, i) => str.format(c, "users.name.${20000 - i}").padStart(c, 24, 'x'));
  let names = ks.map(ctx, fn(k) => Name(k));
  let answer = match (args.first()) {
    .Some("named") => named(names, 0, 100000, 0),
    .Some("plain") => plain(ks, 0, 100000, 0),
    _ => 0,
  };
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// **A derived order over a `Str` field costs about what comparing the `Str`
/// does.** The derived `compare` asked whether one field was less than the
/// other and then whether it was greater, and each question compared the two
/// strings from their first byte, so a field that wasn't less cost two
/// comparisons. One comparison answers both.
#[test]
fn a_derived_order_over_text_compares_the_text_once() {
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("named-compares", NAMED_COMPARES);
        let want = format!("{LOOKUPS}\n");
        let (named, _) = per_op(backend, &binary, "named", &[], LOOKUPS, &want);
        let (plain, _) = per_op(backend, &binary, "plain", &[], LOOKUPS, &want);
        eprintln!("{backend}: named {named:?}, plain {plain:?} instructions a compare");
        let (Some(named), Some(plain)) = (named, plain) else {
            continue;
        };
        if named * 10 > plain * 13 {
            failures.push(format!(
                "{backend}: a derived order over a `Str` is {named} instructions a compare \
                 against {plain} for the `Str` itself"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `mode` asked 100,000 times of a 16-element list, alternating its last
/// element (an equal copy) and one it doesn't hold, through `contains` or a
/// scan written by hand.
const SCANS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Name(Str);

derive Equal for Name;

fn has<T: Equal>(xs: [T], x: T, at: Int): Bool {
  match (xs[at]) {
    .None => false,
    .Some(y) => if (y == x) { true } else { has(xs, x, at + 1) },
  }
}

fn listed<T: Equal>(xs: [T], needles: [T], i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc } else {
    let found = match (needles[i % 2]) {
      .Some(x) => if (xs.contains(x)) { 1 } else { 0 },
      .None => 0,
    };
    listed(xs, needles, i + 1, n, acc + found)
  }
}

fn handwritten<T: Equal>(xs: [T], needles: [T], i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc } else {
    let found = match (needles[i % 2]) {
      .Some(x) => if (has(xs, x, 0)) { 1 } else { 0 },
      .None => 0,
    };
    handwritten(xs, needles, i + 1, n, acc + found)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let keys = list.range(ctx, 0, 17).mapCtx(ctx, fn(c, i) => str.format(c, "users.name.${i}").padStart(c, 24, 'x'));
  let names = keys.take(ctx, 16).map(ctx, fn(k) => Name(k));
  let copy = match (names.last()) { .Some(k) => Name(str.format(ctx, "${k.0}")), .None => Name("") };
  let missing = match (keys.last()) { .Some(k) => Name(k), .None => Name("") };
  let ints = list.range(ctx, 0, 16);
  let n = 100000;
  let answer = match (args.first()) {
    .Some("names") => listed(names, [copy, missing], 0, n, 0),
    .Some("handNames") => handwritten(names, [copy, missing], 0, n, 0),
    .Some("ints") => listed(ints, [15, 16], 0, n, 0),
    .Some("handInts") => handwritten(ints, [15, 16], 0, n, 0),
    _ => 0,
  };
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// **`contains` costs about what a scan written by hand does, and allocates
/// no more than it.** It asked `any` with a closure over the needle, so every call
/// allocated that closure and called it through a pointer for each element.
#[test]
fn contains_costs_what_a_scan_written_by_hand_does() {
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("scans", SCANS);
        let want = format!("{}\n", LOOKUPS / 2);
        for (mode, hand) in [("names", "handNames"), ("ints", "handInts")] {
            let (listed, blocks) = per_op(backend, &binary, mode, &[], LOOKUPS, &want);
            let (handwritten, by_hand) = per_op(backend, &binary, hand, &[], LOOKUPS, &want);
            eprintln!(
                "{backend} {mode}: contains {listed:?}, by hand {handwritten:?} instructions, \
                 {blocks} blocks"
            );
            if blocks > by_hand {
                failures.push(format!(
                    "{backend} {mode}: {LOOKUPS} `contains` allocated {blocks} blocks against \
                     {by_hand} for a scan written by hand"
                ));
            }
            let (Some(listed), Some(handwritten)) = (listed, handwritten) else {
                continue;
            };
            if listed * 10 > handwritten * 13 {
                failures.push(format!(
                    "{backend} {mode}: `contains` is {listed} instructions against \
                     {handwritten} for a scan written by hand"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `equal` asks 1,000,000 times whether a `Str` equals the very same `Str`,
/// held in a list so each comparison reads it afresh. The second argument is
/// its length in bytes. A million, so that the comparisons outweigh what
/// launching the process costs, which moves with the machine's load.
const SAME_TEXT: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn equal(xs: [Str], x: Str, i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc } else {
    let same = match (xs[i % 2]) { .Some(y) => if (y == x) { 1 } else { 0 }, .None => 0 };
    equal(xs, x, i + 1, n, acc + same)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let size = args.get(1).andThen(fn(s) => s.toInt()).withDefault(1);
  let text = "x".repeat(ctx, size);
  let answer = match (args.first()) {
    .Some("equal") => equal([text, text], text, 0, 1000000, 0),
    _ => 0,
  };
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// **A `Str` asked whether it equals itself costs the same at any length.**
/// `==` read every byte of the two, even when they were the same bytes.
#[test]
fn text_equal_to_itself_costs_the_same_at_any_length() {
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("same-text", SAME_TEXT);
        const EQUALS: u64 = 1_000_000;
        let want = format!("{EQUALS}\n");
        let (short, _) = per_op(backend, &binary, "equal", &["8"], EQUALS, &want);
        let (long, _) = per_op(backend, &binary, "equal", &["4096"], EQUALS, &want);
        eprintln!("{backend}: 8 bytes {short:?}, 4096 bytes {long:?} instructions");
        let (Some(short), Some(long)) = (short, long) else {
            continue;
        };
        if long * 10 > short * 13 {
            failures.push(format!(
                "{backend}: 4096 bytes against themselves are {long} instructions against \
                 {short} for 8"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A full list of 1,000 empty callback slots, and `k` rounds that each push
/// one more `.None` onto it and drop the result. `main` takes `k`.
///
/// The list is full, so each push copies it into a block with twice its room,
/// zeroed past the copy. Dropping that block walks all 2,000 of its slots, and
/// every one is empty: 1,001 `.None`s and 999 of headroom. So half of each
/// round is the release's loop over empty slots, which is what
/// [`a_list_release_walks_its_elements_by_address`] measures.
const RELEASES: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn rounds<C: Allocator>(ctx: C, slots: [Option<fn(Int) => Int>], k: Int, acc: Int): Int {
  if (k == 0) { acc } else { rounds(ctx, slots, k - 1, acc + slots.push(ctx, .None).length()) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let empty: Option<fn(Int) => Int> = .None;
  io.println(ctx, "${rounds(ctx, list.repeat(ctx, empty, 1000), k, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// The two counts of rounds [`RELEASE_BOUND`] is measured between.
///
/// Thousands, because each counted run carries up to about a million
/// instructions of kernel work that doesn't grow with the rounds. Between 100
/// and 400 rounds that moved the figure by up to 2.6% on a loaded machine;
/// between these it moves it by under 0.4%.
const RELEASE_ROUNDS: (u64, u64) = (1000, 5000);

/// What pushing one element of [`RELEASES`] costs on the copy-and-patch
/// backend, in instructions: its share of the copy and of the release.
///
/// It measures 54.6 to 54.7, and 56.6 with the loop's step and test as two
/// stencils (664af09a6 reverted): one instruction more for each of the two
/// slots an element's share of the walk covers. The bound sits halfway, so
/// each side has one instruction of room, 1.8%, against the 0.4% the figure
/// moves under load.
const RELEASE_BOUND: f64 = 55.6;

/// **A list's release walks its elements by address and skips an empty slot
/// in one branch**: the walk steps a pointer rather than multiplying an index,
/// and the test that a slot is empty is the branch past it. Stepping the
/// pointer and testing it for the end are one step.
#[test]
fn a_list_release_walks_its_elements_by_address() {
    let (fewer, more) = RELEASE_ROUNDS;
    let elems = (more - fewer) * 1001;
    let answer = |k: u64| format!("{}\n", k * 1001);
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("list-releases", RELEASES);
        let n = steps_cost(backend, &binary, RELEASE_ROUNDS, answer);
        let each = n.map(|n| n as f64 / elems as f64);
        eprintln!("{backend}: {each:?} instructions an element");
        if backend == "stencil" && each.is_some_and(|e| e > RELEASE_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions an element, over {RELEASE_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// 1,000 `Int`s mapped `k` times by a lambda that captures the round, and by
/// one that puts a `Str` it captures in each element. `main` takes `k`.
const CAPTURES: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn rounds<C: Allocator>(ctx: C, xs: [Int], label: Str, k: Int, acc: Int): Int {
  if (k == 0) {
    acc
  } else {
    let read = xs.map(ctx, fn(x) => x + k);
    let held = xs.map(ctx, fn(x) => (x, label));
    let last = held.get(999).map(fn(p) => p.1.length()).withDefault(0);
    rounds(ctx, xs, label, k - 1, acc + read.get(999).withDefault(0) + last)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let label = str.fromInt(ctx, 123456);
  io.println(ctx, "${rounds(ctx, list.range(ctx, 0, 1000), label, k, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// The two counts of rounds [`CAPTURE_BOUND`] is measured between.
const CAPTURE_ROUNDS: (u64, u64) = (100, 400);

/// What one element of [`CAPTURES`] costs on the copy-and-patch backend, in
/// instructions: both maps' steps and the two lists' releases. It measured
/// 136.2 with the round's lambda called directly, and 150.3 through its
/// closure's thunk. The bound sits between the two, so the old code fails it,
/// with room for the counter's noise of well under 1%.
const CAPTURE_BOUND: f64 = 143.0;

/// **A list operation calls a lambda that captures one word directly**: the
/// step is the lambda's own function, handed the closure's environment, rather
/// than a call through the closure's thunk. The lambda that keeps the `Str`
/// is counted too: its wider environment is called directly only because its
/// body is written out in its loop.
#[test]
fn a_capturing_step_is_called_directly() {
    let (fewer, more) = CAPTURE_ROUNDS;
    let elems = (more - fewer) * 1000;
    // Round `k` reads `999 + k` and the held label's 6.
    let answer = |k: u64| format!("{}\n", k * (999 + 6) + k * (k + 1) / 2);
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("list-captures", CAPTURES);
        let n = steps_cost(backend, &binary, CAPTURE_ROUNDS, answer);
        let each = n.map(|n| n as f64 / elems as f64);
        eprintln!("{backend}: {each:?} instructions an element");
        if backend == "stencil" && each.is_some_and(|e| e > CAPTURE_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions an element, over {CAPTURE_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// 1,000 records of nine `Int`s, 72 bytes, a width no fixed copy reads,
/// mapped `k` times by a lambda that rewrites one field. `main` takes `k`.
const WIDE: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct W {
  a: Int,
  b: Int,
  c: Int,
  d: Int,
  e: Int,
  f: Int,
  g: Int,
  h: Int,
  i: Int,
}

fn rounds<C: Allocator>(ctx: C, ws: [W], k: Int, acc: Int): Int {
  if (k == 0) {
    acc
  } else {
    let next = ws.map(ctx, fn(w) => W { ..w, a: w.i + k });
    rounds(ctx, ws, k - 1, acc + next.get(999).map(fn(w) => w.a).withDefault(0))
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let ws = list.range(ctx, 0, 1000).map(ctx, fn(x) => W { a: x, b: x, c: x, d: x, e: x, f: x, g: x, h: x, i: x });
  io.println(ctx, "${rounds(ctx, ws, k, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// The two counts of rounds [`WIDE_BOUND`] is measured between.
const WIDE_ROUNDS: (u64, u64) = (100, 400);

/// What mapping one record of [`WIDE`] costs on the copy-and-patch backend,
/// in instructions: reading the element, building the new one and writing it.
/// It measured 162.7 when a copy of a width with no fixed stencil called
/// `memcpy`, and 98.9 with the copy a loop in the stencil. The bound sits
/// between the two, so the old code fails it, with room for the counter's
/// noise of well under 1%.
const WIDE_BOUND: f64 = 130.0;

/// **A copy whose width no fixed stencil has is a loop in the stencil, not a
/// `memcpy` call**: reading and writing a 72-byte element costs a few
/// instructions a word, without a call or the registers saved around one.
#[test]
fn a_wide_element_is_copied_without_a_call() {
    let (fewer, more) = WIDE_ROUNDS;
    let elems = (more - fewer) * 1000;
    // Round `k` reads element 999's `i + k`.
    let answer = |k: u64| format!("{}\n", k * 999 + k * (k + 1) / 2);
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("list-wide", WIDE);
        let n = steps_cost(backend, &binary, WIDE_ROUNDS, answer);
        let each = n.map(|n| n as f64 / elems as f64);
        eprintln!("{backend}: {each:?} instructions an element");
        if backend == "stencil" && each.is_some_and(|e| e > WIDE_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions an element, over {WIDE_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Rounds of 64 pushes onto a list that starts empty each round. `main` takes
/// the round count and prints how many elements the rounds held in all.
const PUSHES: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn filled<C: Allocator>(ctx: C, xs: [Int], i: Int): [Int] {
    if (i == 64) { xs } else { filled(ctx, xs.push(ctx, i * 3), i + 1) }
}

fn rounds<C: Allocator>(ctx: C, k: Int, acc: Int): Int {
    if (k == 0) { acc } else { rounds(ctx, k - 1, acc + filled(ctx, [], 0).length()) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  io.println(ctx, "${rounds(ctx, k, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// The two counts of rounds [`PUSH_BOUND`] is measured between.
const PUSH_ROUNDS: (u64, u64) = (1_000, 11_000);

/// What a push of [`PUSHES`] costs on LLVM, in instructions, growth of the
/// list included. It measured 47.7 while LLVM couldn't tell that the element
/// a push writes is not the list's count, which the push had just stored, and
/// 42.0 once the element's offset was marked as one that never wraps. The
/// bound sits between the two.
const PUSH_BOUND: f64 = 45.0;

/// **A push onto a list held once reads back no count it just stored, on
/// LLVM.** A push in place stores the list's count and the caller lowers it
/// straight after; with the element write between them proven not to touch
/// the count, the stored count is carried to the caller's test and the pair
/// folds.
#[test]
fn a_push_reads_back_no_count_it_just_stored() {
    let (fewer, more) = PUSH_ROUNDS;
    let pushes = (more - fewer) * 64;
    let answer = |k: u64| format!("{}\n", k * 64);
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("list-pushes", PUSHES);
        let n = steps_cost(backend, &binary, PUSH_ROUNDS, answer);
        let each = n.map(|n| n as f64 / pushes as f64);
        eprintln!("{backend}: {each:?} instructions a push");
        if backend == "llvm" && each.is_some_and(|e| e > PUSH_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions a push, over {PUSH_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `alter` steps that count 64 keys in a map, each key found from the 64th
/// step on. `main` takes the step count and prints the count of key 5.
const ALTERS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/map" import * as map;
from "core/map" import { Map };
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn counted<C: Allocator>(ctx: C, m: Map<Int, Int>, i: Int, n: Int): Map<Int, Int> {
    if (i == n) {
        m
    } else {
        counted(ctx, m.alter(ctx, i * 7 % 64, fn(o) => .Some(o.withDefault(0) + 1)), i + 1, n)
    }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let n = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let answer = counted(ctx, map.empty<Int, Int>(), 0, n).get(5).withDefault(0);
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// The two counts of steps [`ALTER_BOUND`] is measured between: a million
/// apart. At 100 thousand, the bound's 0.7 above the count was 70 thousand
/// instructions, which the kernel's work inside one run can reach.
const ALTER_STEPS: (u64, u64) = (10_000, 1_010_000);

/// What an `alter` step of [`ALTERS`] costs on LLVM, in instructions. It
/// measured 158.3 when `alter` copied the found value out and wrote the
/// entry back whole, 149.3 once it moved the entry out instead, with no count
/// test for a list held once, and 134.4 once the moved-out value went to the
/// update and the entry was rewritten in place.
///
/// `counted` is `alter`'s one caller, so `alter`'s body moves into it and the
/// update is a direct call LLVM inlines: 93.2. The map's small helpers it
/// calls, such as the one that reads an index word as an `Option`, are then
/// in another unit, and copied in so they inline too: 89.3, and 91.3 by
/// December 2026. The bound sits below the second-to-last.
const ALTER_BOUND: f64 = 92.0;

/// **An `alter` called from one place answers the same under `buri test`**,
/// on stencil and in release: values that count and values that don't, keys
/// found and missing, and updates that keep, replace and remove an entry.
#[test]
fn an_alter_called_from_one_place_answers_the_same_under_buri_test() {
    let prelude = r#"from "core/map" import * as map;
from "core/map" import { Map };
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };
"#;
    let test = r#"
fn tally<C: Allocator>(ctx: C, m: Map<Int, Int>, keys: [Int], i: Int): Map<Int, Int> {
    match (keys.get(i)) {
        .None => m,
        .Some(k) => {
            let altered = m.alter(ctx, k, fn(o) => {
                match (o) {
                    .None => .Some(1),
                    .Some(n) => if (n == 2) { .None } else { .Some(n + 1) },
                }
            });
            tally(ctx, altered, keys, i + 1)
        },
    }
}

fn swapped<C: Allocator>(ctx: C, m: Map<Str, Str>, words: [Str], i: Int): Map<Str, Str> {
    match (words.get(i)) {
        .None => m,
        .Some(w) => {
            let altered = m.alter(ctx, w, fn(o) => {
                match (o) {
                    .None => if (w == "-") { .None } else { .Some(w) },
                    .Some(s) => if (s == w) { .None } else { .Some(w) },
                }
            });
            swapped(ctx, altered, words, i + 1)
        },
    }
}

test "an alter called from one place" {
    let ctx = context { Allocator: alloc() };
    let counts = tally(ctx, map.empty<Int, Int>(), [3, 1, 3, 1, 3, 7, 3], 0);
    assert.equal(counts.entries(ctx), [(1, 2), (7, 1), (3, 1)]);
    let base = map.empty<Str, Str>().insert(ctx, "x", "kept");
    let words = swapped(ctx, base, ["ab", "-", "x", "ab", "cd", "x", "ab"], 0);
    assert.equal(words.entries(ctx), [("cd", "cd"), ("ab", "ab")]);
    assert.equal(base.entries(ctx), [("x", "kept")]);
}
"#;
    crate::match_moves::passes_with("alter-once-cli", prelude, test, 1);
}

/// **An `alter` of a key the map holds moves its value through the update,
/// on LLVM.** The value is moved out of its entry, so the update gets it held
/// once and no count goes up and down for it, and the answer goes back into
/// the same entry.
#[test]
fn an_alter_of_a_held_key_moves_its_value_through_the_update() {
    let (fewer, more) = ALTER_STEPS;
    // Key 5 is `i * 7 % 64` for every `i` that is 19 modulo 64.
    let answer = |n: u64| format!("{}\n", (n + 44) / 64);
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("map-alters", ALTERS);
        let n = steps_cost(backend, &binary, ALTER_STEPS, answer);
        let each = n.map(|n| n as f64 / (more - fewer) as f64);
        eprintln!("{backend}: {each:?} instructions an alter");
        if backend == "llvm" && each.is_some_and(|e| e > ALTER_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions an alter, over {ALTER_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
