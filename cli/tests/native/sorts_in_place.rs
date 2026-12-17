//! A sort of a list nothing else holds, which sorts it where it is, and
//! `bytes.toUtf8` and `bytes.fromUtf8`, which answer the block they were
//! handed: what each answers, whether or not something else still reads the
//! value, under the heap check, on JavaScript and on every native backend
//! built in; and, natively, the blocks each allocates, counted rather than
//! timed.

use crate::match_moves::passes_with;
use crate::shared::ran_command;

const PRELUDE: &str = r#"from "core/bytes" import * as bytes;
from "core/list" import * as list;
from "core/str" import * as str;
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };

struct Entry { key: Int, name: Str }

fn shuffled<C: Allocator>(ctx: C, n: Int): [Int] {
    list.range(ctx, 0, n).map(ctx, fn(i) => (i * 37) % n)
}

fn texts<C: Allocator>(ctx: C, xs: [Int]): [Str] {
    xs.mapCtx(ctx, fn(c, i) => str.format(c, "w${i + 100}"))
}

fn entries<C: Allocator>(ctx: C, n: Int): [Entry] {
    list.range(ctx, 0, n).mapCtx(ctx, fn(c, i) => Entry { key: i % 3, name: str.format(c, "e${i}") })
}

fn names<C: Allocator>(ctx: C, xs: [Entry]): Str {
    xs.map(ctx, fn(e) => e.name).join(ctx, ",")
}
"#;

const SORTS: &str = r#"
test "a list nothing else holds" {
    let ctx = context { Allocator: alloc() };
    let up = list.range(ctx, 0, 100);
    assert.equal(shuffled(ctx, 100).sort(ctx), up);
    assert.equal(list.range(ctx, 0, 100).sort(ctx), up);
    assert.equal(list.range(ctx, 0, 100).reverse(ctx).sort(ctx), up);
    assert.equal(list.range(ctx, 0, 0).sort(ctx), list.range(ctx, 0, 0));
    assert.equal(list.range(ctx, 5, 6).sort(ctx), [5]);
    assert.equal(shuffled(ctx, 7).sortBy(ctx, fn(a, b) => b.compare(a)), [6, 5, 4, 3, 2, 1, 0]);
    assert.equal(texts(ctx, shuffled(ctx, 100)).sort(ctx), texts(ctx, up));
    assert.equal(texts(ctx, up.reverse(ctx)).sort(ctx), texts(ctx, up));
    assert.equal(texts(ctx, up).sort(ctx), texts(ctx, up));
}

test "a list something else still reads" {
    let ctx = context { Allocator: alloc() };
    let xs = shuffled(ctx, 100);
    let down = list.range(ctx, 0, 100).reverse(ctx);
    let ws = texts(ctx, xs);
    let vs = texts(ctx, down);
    assert.equal(xs.sort(ctx), list.range(ctx, 0, 100));
    assert.equal(down.sort(ctx), list.range(ctx, 0, 100));
    assert.equal(ws.sort(ctx), texts(ctx, list.range(ctx, 0, 100)));
    assert.equal(vs.sort(ctx), texts(ctx, list.range(ctx, 0, 100)));
    assert.equal(xs, shuffled(ctx, 100));
    assert.equal(down, list.range(ctx, 0, 100).reverse(ctx));
    assert.equal(ws, texts(ctx, shuffled(ctx, 100)));
    assert.equal(vs, texts(ctx, list.range(ctx, 0, 100).reverse(ctx)));
}

test "a sort keeps equal elements in order" {
    let ctx = context { Allocator: alloc() };
    let es = entries(ctx, 10);
    let byKey = fn(a: Entry, b: Entry) => a.key.compare(b.key);
    assert.equal(names(ctx, entries(ctx, 10).sortBy(ctx, byKey)), "e0,e3,e6,e9,e1,e4,e7,e2,e5,e8");
    assert.equal(names(ctx, es.sortBy(ctx, byKey)), "e0,e3,e6,e9,e1,e4,e7,e2,e5,e8");
    assert.equal(names(ctx, es), "e0,e1,e2,e3,e4,e5,e6,e7,e8,e9");
}
"#;

/// **A sort answers the same whether or not something else still reads the
/// list**, and leaves the list it was handed as it was when something does:
/// shuffled, in order and descending, of `Int`s, of `Str`s and of records,
/// and stable.
#[test]
fn a_sort_answers_the_same_whether_or_not_the_list_is_held() {
    passes_with("sorts-in-place", PRELUDE, SORTS, 3);
}

const BYTES: &str = r#"
test "a string's bytes" {
    let ctx = context { Allocator: alloc() };
    let s = str.format(ctx, "héllo ${40 + 2}");
    let b = bytes.toUtf8(ctx, s);
    assert.equal(b, [104, 195, 169, 108, 108, 111, 32, 52, 50]);
    let c = b.replaceAt(ctx, 0, 72);
    let d = b.push(ctx, 33);
    let t = s.concat(ctx, "?");
    assert.equal(s, "héllo 42");
    assert.equal(t, "héllo 42?");
    assert.equal(b, [104, 195, 169, 108, 108, 111, 32, 52, 50]);
    assert.equal(c, [72, 195, 169, 108, 108, 111, 32, 52, 50]);
    assert.equal(d.length(), 10);
    assert.equal(bytes.toUtf8(ctx, s.slice(3, 8)), [108, 111, 32, 52, 50]);
    assert.equal(bytes.toUtf8(ctx, s.slice(0, 1)), [104]);
    assert.equal(bytes.toUtf8(ctx, "abc"), [97, 98, 99]);
    assert.equal(bytes.toUtf8(ctx, ""), list.empty<U8>());
    assert.equal(bytes.toUtf8(ctx, str.format(ctx, "${7}")).push(ctx, 56), [55, 56]);
}

test "a string from bytes" {
    let ctx = context { Allocator: alloc() };
    let b = list.range(ctx, 97, 102).map(ctx, fn(i) => i.toU8().withDefault(0));
    let s = bytes.fromUtf8(ctx, b).withDefault("");
    let c = b.replaceAt(ctx, 0, 65);
    let t = s.concat(ctx, "!");
    assert.equal(s, "abcde");
    assert.equal(t, "abcde!");
    assert.equal(b, [97, 98, 99, 100, 101]);
    assert.equal(c, [65, 98, 99, 100, 101]);
    assert.equal(s.length(), 5);
    let accented = bytes.fromUtf8(ctx, [104, 195, 169]).withDefault("");
    assert.equal(accented, "hé");
    assert.equal(accented.length(), 2);
    assert.equal(bytes.fromUtf8(ctx, [104, 195]).isErr(), true);
    assert.equal(bytes.fromUtf8(ctx, list.empty<U8>()).withDefault("x"), "");
    let lossy = bytes.fromUtf8Lossy(ctx, b.push(ctx, 255));
    assert.equal(lossy, "abcde�");
    assert.equal(bytes.fromUtf8Lossy(ctx, b), "abcde");
    assert.equal(str.format(ctx, "${bytes.fromUtf8(ctx, b.push(ctx, 33)).withDefault("")}?"), "abcde!?");
}
"#;

/// **`toUtf8` and `fromUtf8` answer the same whether or not something else
/// still reads what they were handed**, and a later change to either value
/// leaves the other as it was: a string built at run time, a view into one,
/// a literal and an empty one; bytes in order, accented, cut short, empty and
/// mended by `fromUtf8Lossy`.
#[test]
fn bytes_and_strings_answer_the_same_whether_or_not_either_is_held() {
    passes_with("shared-bytes", PRELUDE, BYTES, 2);
}

/// `main` takes a mode and builds 2,000 values, then answers one number from
/// them: `none` sorts nothing, `sorted` and `shuffled` sort a list nothing
/// else holds, `held` a shuffled one the program reads again, `texts` builds
/// `Str`s and `texts-shuffled` sorts them. `string` and `utf8` build a string of
/// 2,000 digits, and `utf8` reads it as bytes; `list` and `decoded` build
/// those bytes as a list, and `decoded` reads them as a string.
const COUNTED: &str = r#"
from "core/bytes" import * as bytes;
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn digits<C: Allocator>(ctx: C, i: Int, acc: Str): Str {
    if (i == 2000) { acc } else { digits(ctx, i + 1, acc.concat(ctx, str.fromInt(ctx, i % 10))) }
}

fn octets<C: Allocator>(ctx: C, i: Int, acc: [U8]): [U8] {
    if (i == 2000) { acc } else { octets(ctx, i + 1, acc.push(ctx, (48 + i % 10).toU8().withDefault(0))) }
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
    let mode = env.arguments(ctx).first().withDefault("none");
    let up = list.range(ctx, 0, 2000);
    let xs = up.map(ctx, fn(i) => (i * 7919) % 2000);
    let answer = match (mode) {
        "sorted" => up.sort(ctx).get(1999).withDefault(0),
        "shuffled" => xs.sort(ctx).get(1999).withDefault(0),
        "held" => xs.sort(ctx).get(1999).withDefault(0) + xs.get(0).withDefault(0),
        "texts" => xs.mapCtx(ctx, fn(c, i) => str.fromInt(c, i)).length(),
        "texts-shuffled" => xs.mapCtx(ctx, fn(c, i) => str.fromInt(c, i)).sort(ctx).length(),
        "string" => digits(ctx, 0, "").utf8Length(),
        "utf8" => bytes.toUtf8(ctx, digits(ctx, 0, "")).length(),
        "list" => octets(ctx, 0, []).length(),
        "decoded" => bytes.fromUtf8(ctx, octets(ctx, 0, [])).withDefault("").utf8Length(),
        _ => 1999,
    };
    io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// The allocations [`COUNTED`] reports in `mode`, after checking its answer.
fn allocations(backend: &str, binary: &std::path::Path, mode: &str, answer: &str) -> u64 {
    let ran = ran_command(
        std::process::Command::new(binary)
            .arg(mode)
            .env("BURI_RT_COUNTS", "1"),
    );
    assert_eq!(ran.status, 0, "{backend} {mode}: {}", ran.stderr);
    assert_eq!(ran.stdout, format!("{answer}\n"), "{backend} {mode}");
    let line = ran
        .stderr
        .lines()
        .find(|l| l.starts_with("buri counts: "))
        .unwrap_or_default();
    line.split_whitespace()
        .find_map(|w| w.strip_prefix("allocations="))
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("{backend} {mode}: no allocations in {line:?}"))
}

/// **A sort of a list nothing else holds allocates only its scratch block,
/// and none for a list already in order**, while one of a list the program
/// reads again copies it first. **`toUtf8` of a string and `fromUtf8` of
/// bytes allocate nothing**: the answer is the block they were handed.
#[test]
fn a_sort_of_a_list_nothing_else_holds_and_utf8_allocate_no_copy() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("sorts-in-place-counted", COUNTED);
        let base = allocations(backend, &binary, "none", "1999");
        let extra = |mode: &str, answer: &str| {
            allocations(backend, &binary, mode, answer).saturating_sub(base)
        };
        assert_eq!(extra("sorted", "1999"), 0, "{backend}: a list in order");
        assert_eq!(extra("shuffled", "1999"), 1, "{backend}: the scratch block");
        assert_eq!(
            extra("held", "1999"),
            2,
            "{backend}: a copy and the scratch"
        );
        let texts = allocations(backend, &binary, "texts", "2000");
        assert_eq!(
            allocations(backend, &binary, "texts-shuffled", "2000") - texts,
            1,
            "{backend}: texts, the scratch block"
        );
        let string = allocations(backend, &binary, "string", "2000");
        assert_eq!(
            allocations(backend, &binary, "utf8", "2000"),
            string,
            "{backend}: toUtf8"
        );
        let octets = allocations(backend, &binary, "list", "2000");
        assert_eq!(
            allocations(backend, &binary, "decoded", "2000"),
            octets,
            "{backend}: fromUtf8"
        );
    }
}
