//! **Large data shapes**, each a whole program printing what the generator here
//! works out it must print, on this toolchain's native backend under the heap
//! check and on JavaScript.
//!
//! How the compiler's work grows with each shape is held in `stencil.rs`,
//! `llvm.rs` and `build/profile.rs`. These rows hold what a user sees.

use super::{heap_checked, heap_checked_run, ready};
use crate::hang::Capped;

const HEAD: &str = r#"from "platform/effect" import { Allocator, Stdout };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/map" import * as map;
from "core/map" import { Map };
from "core/str" import * as str;
"#;

const MAIN: &str = "export fn main(host: NativeHost): Result<(), Str> {\n    \
                    let ctx = context { Allocator: host.alloc, Stdout: host.stdout };\n";

fn say(expr: &str) -> String {
    format!("    let _ = io.println(ctx, {expr}).ignore();\n")
}

/// `source` prints `expected` natively, giving back every block, and on
/// JavaScript.
pub(super) fn prints(name: &str, source: &str, expected: &[String]) {
    let (stdout, stderr) = heap_checked(name, source);
    assert_eq!(stdout, expected, "native, stderr:\n{stderr}");
    prints_on_js(name, source, expected);
}

/// [`prints`], with the native program built by `buri build`, as a user's is.
fn prints_built_by_buri(name: &str, source: &str, expected: &[String]) {
    prints_built_in(&[("debug", &[])], name, source, expected);
}

/// [`prints_built_by_buri`] once for each of `modes`, a name and the `buri
/// build` flags that select it.
pub(super) fn prints_built_in(
    modes: &[(&str, &[&str])],
    name: &str,
    source: &str,
    expected: &[String],
) {
    for (mode, flags) in modes {
        let (_dir, binary) =
            crate::shared::buri_built("e2e-shapes", &format!("{name}-{mode}"), source, flags);
        let (stdout, stderr) = heap_checked_run(&binary);
        assert_eq!(stdout, expected, "{mode}, stderr:\n{stderr}");
    }
    prints_on_js(name, source, expected);
}

/// `source` prints `expected` on JavaScript.
fn prints_on_js(name: &str, source: &str, expected: &[String]) {
    crate::shared::js_engine();
    let (checked, paths) = crate::agreement::analyze(name, source);
    let js = crate::agreement::run_js(name, &checked, &paths);
    assert_eq!(
        js.status, 0,
        "javascript exited {}:\n{}",
        js.status, js.stderr
    );
    let lines: Vec<String> = js.stdout.lines().map(str::to_string).collect();
    assert_eq!(lines, expected, "javascript, stderr:\n{}", js.stderr);
}

fn join<T>(items: impl Iterator<Item = T>, sep: &str) -> String
where
    T: std::fmt::Display,
{
    items.map(|i| i.to_string()).collect::<Vec<_>>().join(sep)
}

/// `nth(i)` as an `n`-arm match from an `Int`.
fn nth(n: usize) -> String {
    let arms: String = (0..n - 1)
        .map(|i| format!("        {i} => .V{i},\n"))
        .collect();
    format!(
        "fn nth(i: Int): E {{\n    match (i) {{\n{arms}        _ => .V{},\n    }}\n}}\n",
        n - 1
    )
}

/// An enum of `n` unit variants with every derive, built from an index and
/// matched in full.
fn unit_enum(n: usize) -> (String, Vec<String>) {
    let variants: String = (0..n).map(|i| format!("    V{i},\n")).collect();
    let codes: String = (0..n)
        .map(|i| format!("        .V{i} => {},\n", i * 7 % 1000 + 3))
        .collect();
    let source = format!(
        "{HEAD}\nenum E {{\n{variants}}}\n\nderive Equal, Hash, Show, Ordered for E;\n\n{}\n\
         fn code(e: E): Int {{\n    match (e) {{\n{codes}    }}\n}}\n\n{MAIN}\
         \x20   let all = list.range(ctx, 0, {n}).map(ctx, fn(i) => nth(i));\n\
         \x20   let again = list.range(ctx, 0, {n}).map(ctx, fn(i) => nth(i));\n\
         \x20   let total = all.fold(fn(acc, e) => acc + code(e), 0);\n\
         \x20   let shown = all.mapCtx(ctx, fn(c, e) => e.show(c)).join(ctx, \",\");\n\
         \x20   let sorted = all.isSortedBy(fn(x, y) => x.compare(y));\n\
         \x20   let resorted = all.reverse(ctx).sort(ctx);\n{}{}{}    .Ok(())\n}}\n",
        nth(n),
        say("\"${total} ${all == again} ${sorted} ${resorted == all}\""),
        say(&format!(
            "\"${{nth(3) < nth(4)}} ${{nth({}) > nth(0)}} ${{nth(5).hash() == nth(5).hash()}}\"",
            n - 1
        )),
        say(&format!("\"${{shown.length()}} ${{nth({})}}\"", n / 2)),
    );
    let total: usize = (0..n).map(|i| i * 7 % 1000 + 3).sum();
    let shown = join((0..n).map(|i| format!(".V{i}")), ",");
    let expected = vec![
        format!("{total} true true true"),
        String::from("true true true"),
        format!("{} .V{}", shown.len(), n / 2),
    ];
    (source, expected)
}

/// An enum of `n` variants whose payloads cycle through a number, a string,
/// both, a record holding an option, and nothing.
fn payload_enum(n: usize) -> (String, Vec<String>) {
    let (mut decls, mut builds, mut codes) = (String::new(), String::new(), String::new());
    let (mut total, mut shown) = (0usize, Vec::new());
    for i in 0..n {
        let len = i % 3 + 1;
        let s = "s".repeat(len);
        let (decl, build, code, value, show) = match i % 5 {
            0 => (
                format!("V{i}(Int)"),
                format!(".V{i}(i * 2)"),
                format!(".V{i}(x) => x + {i}"),
                3 * i,
                format!(".V{i}({})", i * 2),
            ),
            1 => (
                format!("V{i}(Str)"),
                format!(".V{i}(s)"),
                format!(".V{i}(t) => t.length() + {i}"),
                len + i,
                format!(".V{i}(\"{s}\")"),
            ),
            2 => (
                format!("V{i}(Int, Str)"),
                format!(".V{i}(i, s)"),
                format!(".V{i}(x, t) => x + t.length()"),
                i + len,
                format!(".V{i}({i}, \"{s}\")"),
            ),
            3 => (
                format!("V{i} {{ a: Int, b: Option<Str> }}"),
                format!(".V{i} {{ a: i, b: .Some(s) }}"),
                format!(".V{i} {{ a, b: .Some(t) }} => a + t.length(),\n        .V{i} {{ a, b: .None }} => a"),
                i + len,
                format!(".V{i} {{ a: {i}, b: .Some(\"{s}\") }}"),
            ),
            _ => (format!("V{i}"), format!(".V{i}"), format!(".V{i} => {i}"), i, format!(".V{i}")),
        };
        decls.push_str(&format!("    {decl},\n"));
        builds.push_str(&format!("        {i} => {build},\n"));
        codes.push_str(&format!("        {code},\n"));
        total += value;
        shown.push(show);
    }
    let source = format!(
        "{HEAD}\nenum E {{\n{decls}}}\n\nderive Equal, Hash, Show, Ordered for E;\n\n\
         fn nth<C: Allocator>(ctx: C, i: Int): E {{\n    let s = \"s\".repeat(ctx, i % 3 + 1);\n    \
         match (i) {{\n{builds}        _ => .V0(0),\n    }}\n}}\n\n\
         fn code(e: E): Int {{\n    match (e) {{\n{codes}    }}\n}}\n\n{MAIN}\
         \x20   let all = list.range(ctx, 0, {n}).mapCtx(ctx, fn(c, i) => nth(c, i));\n\
         \x20   let again = list.range(ctx, 0, {n}).mapCtx(ctx, fn(c, i) => nth(c, i));\n\
         \x20   let total = all.fold(fn(acc, e) => acc + code(e), 0);\n\
         \x20   let shown = all.mapCtx(ctx, fn(c, e) => e.show(c)).join(ctx, \",\");\n\
         \x20   let sorted = all.isSortedBy(fn(x, y) => x.compare(y));\n\
         \x20   let resorted = all.reverse(ctx).sort(ctx);\n\
         \x20   let hashed = all.fold(fn(acc, e) => acc && e.hash() == e.hash(), true);\n{}{}    .Ok(())\n}}\n",
        say("\"${total} ${all == again} ${sorted} ${resorted == all} ${hashed}\""),
        say("\"${shown.length()} ${nth(ctx, 2)} ${nth(ctx, 3)}\""),
    );
    let joined = shown.join(",");
    let expected = vec![
        format!("{total} true true true true"),
        format!("{} {} {}", joined.len(), shown[2], shown[3]),
    ];
    (source, expected)
}

/// The `Int`s and `Str`s of a wide shape: every other one a string.
fn kinds(n: usize) -> Vec<bool> {
    (0..n).map(|i| i % 2 == 1).collect()
}

/// An enum whose `Tuple` and `Record` variants carry `n` fields each.
fn wide_payload(n: usize) -> (String, Vec<String>) {
    let strs = kinds(n);
    let types = join(strs.iter().map(|s| if *s { "Str" } else { "Int" }), ", ");
    let fields = join(
        strs.iter()
            .enumerate()
            .map(|(i, s)| format!("f{i}: {}", if *s { "Str" } else { "Int" })),
        ", ",
    );
    let values = join(
        strs.iter().enumerate().map(|(i, s)| {
            if *s {
                String::from("s")
            } else {
                format!("k + {i}")
            }
        }),
        ", ",
    );
    let named = join(
        strs.iter().enumerate().map(|(i, s)| {
            if *s {
                format!("f{i}: s")
            } else {
                format!("f{i}: k + {i}")
            }
        }),
        ", ",
    );
    let binds = join((0..n).map(|i| format!("a{i}")), ", ");
    let summed = join(
        strs.iter().enumerate().map(|(i, s)| {
            if *s {
                format!("a{i}.length()")
            } else {
                format!("a{i}")
            }
        }),
        " + ",
    );
    let last = n - 1;
    let read_last = if strs[last] {
        format!("f{last}.length()")
    } else {
        format!("f{last}")
    };
    // Equal up to the last `Int`, which is `x`.
    let late = strs.iter().rposition(|s| !*s).unwrap_or(0);
    let lates = join(
        strs.iter().enumerate().map(|(i, s)| match (*s, i == late) {
            (true, _) => String::from("\"w\""),
            (false, true) => String::from("x"),
            (false, false) => i.to_string(),
        }),
        ", ",
    );
    let source = format!(
        "{HEAD}\nenum W {{\n    Tuple({types}),\n    Record {{ {fields} }},\n    Empty,\n}}\n\n\
         derive Equal, Hash, Show, Ordered for W;\n\n\
         fn make<C: Allocator>(ctx: C, k: Int, which: Int): W {{\n    \
         let s = \"w\".repeat(ctx, k % 3 + 1);\n    match (which) {{\n        \
         0 => .Tuple({values}),\n        1 => .Record {{ {named} }},\n        _ => .Empty,\n    }}\n}}\n\n\
         fn sum(w: W): Int {{\n    match (w) {{\n        .Tuple({binds}) => {summed},\n        \
         .Record {{ f{last}, .. }} => {read_last},\n        .Empty => 0 - 1,\n    }}\n}}\n\n\
         fn late(x: Int): W {{\n    .Tuple({lates})\n}}\n\n{MAIN}\
         \x20   let ws = list.range(ctx, 0, 12).mapCtx(ctx, fn(c, i) => make(c, i, i % 3));\n\
         \x20   let again = list.range(ctx, 0, 12).mapCtx(ctx, fn(c, i) => make(c, i, i % 3));\n\
         \x20   let total = ws.fold(fn(acc, w) => acc + sum(w), 0);\n\
         \x20   let hashed = ws.fold(fn(acc, w) => acc && w.hash() == w.hash(), true);\n{}{}{}    .Ok(())\n}}\n",
        say("\"${total} ${ws == again} ${hashed} ${ws.sort(ctx).isSortedBy(fn(x, y) => x.compare(y))}\""),
        say("\"${make(ctx, 1, 0) < make(ctx, 2, 0)} ${make(ctx, 1, 1) > make(ctx, 1, 0)} ${make(ctx, 1, 0)}\""),
        say("\"${late(1) == late(1)} ${late(1) == late(2)} ${late(1) < late(2)} ${late(2) > late(1)} ${late(1).hash() == late(1).hash()} ${late(1).hash() == late(2).hash()}\""),
    );
    let total: i64 = (0..12usize)
        .map(|k| {
            let len = (k % 3 + 1) as i64;
            match k % 3 {
                0 => strs
                    .iter()
                    .enumerate()
                    .map(|(i, s)| if *s { len } else { (k + i) as i64 })
                    .sum(),
                1 => {
                    if strs[last] {
                        len
                    } else {
                        (k + last) as i64
                    }
                }
                _ => -1,
            }
        })
        .sum();
    let shown = format!(
        ".Tuple({})",
        join(
            strs.iter().enumerate().map(|(i, s)| if *s {
                String::from("\"ww\"")
            } else {
                (1 + i).to_string()
            }),
            ", "
        )
    );
    (
        source,
        vec![
            format!("{total} true true true"),
            format!("true true {shown}"),
            String::from("true false true true true false"),
        ],
    )
}

/// `Option<Result<Option<…Int…>, Str>>`, `depth` levels, in a struct, matched
/// in one pattern.
fn nested_generic(depth: usize) -> (String, Vec<String>) {
    let mut ty = String::from("Int");
    let wrap = |inner: &str| {
        let mut v = inner.to_string();
        for j in 0..depth {
            v = if j % 2 == 0 {
                format!(".Some({v})")
            } else {
                format!(".Ok({v})")
            };
        }
        v
    };
    for j in 0..depth {
        ty = if j % 2 == 0 {
            format!("Option<{ty}>")
        } else {
            format!("Result<{ty}, Str>")
        };
    }
    let source = format!(
        "{HEAD}\nstruct Deep {{\n    v: {ty},\n    tag: Str,\n}}\n\n\
         derive Equal, Hash, Show, Ordered for Deep;\n\n\
         fn wrap<C: Allocator>(ctx: C, x: Int): Deep {{\n    Deep {{ v: {}, tag: \"t\".repeat(ctx, 2) }}\n}}\n\n\
         fn open(d: Deep): Int {{\n    match (d.v) {{\n        {} => x,\n        _ => 0 - 1,\n    }}\n}}\n\n{MAIN}\
         \x20   let a = wrap(ctx, 7);\n    let b = wrap(ctx, 7);\n    let c = wrap(ctx, 9);\n{}{}    .Ok(())\n}}\n",
        wrap("x"),
        wrap("x"),
        say("\"${open(a)} ${open(c)} ${a == b} ${a == c} ${a < c} ${a.hash() == b.hash()}\""),
        say("\"${[c, a, b].sort(ctx).first() == .Some(a)} ${a}\""),
    );
    let shown = format!("Deep {{ v: {}, tag: \"tt\" }}", wrap("7"));
    (
        source,
        vec![
            String::from("7 9 true false true true"),
            format!("true {shown}"),
        ],
    )
}

/// `n` enums, each wrapping the one before, with every derive on each.
fn enum_chain(n: usize) -> (String, Vec<String>) {
    let mut decls = String::from("enum L0 {\n    Leaf(Int),\n    Gone(Str),\n}\n\nderive Equal, Hash, Show, Ordered for L0;\n");
    for i in 1..n {
        decls.push_str(&format!(
            "\nenum L{i} {{\n    Wrap(L{}),\n    Stop(Str),\n}}\n\nderive Equal, Hash, Show, Ordered for L{i};\n",
            i - 1
        ));
    }
    let wrap = |x: &str| (1..n).fold(format!(".Leaf({x})"), |v, _| format!(".Wrap({v})"));
    let top = n - 1;
    let source = format!(
        "{HEAD}\n{decls}\nfn build(x: Int): L{top} {{\n    {}\n}}\n\n\
         fn open(l: L{top}): Int {{\n    match (l) {{\n        {} => x,\n        _ => 0 - 1,\n    }}\n}}\n\n{MAIN}\
         \x20   let a = build(3);\n    let b = build(3);\n    let c = build(4);\n\
         \x20   let stopped: L{top} = .Stop(\"s\".repeat(ctx, 3));\n{}{}    .Ok(())\n}}\n",
        wrap("x"),
        wrap("x"),
        say("\"${open(a)} ${open(stopped)} ${a == b} ${a == c} ${a < c} ${a.hash() == b.hash()} ${stopped < a}\""),
        say("\"${a} ${stopped}\""),
    );
    (
        source,
        vec![
            String::from("3 -1 true false true true false"),
            format!("{} .Stop(\"sss\")", wrap("3")),
        ],
    )
}

/// `n` structs, each holding the one before inline, built and read back
/// through a function per level.
fn struct_chain(n: usize) -> (String, Vec<String>) {
    let mut decls = String::from("struct S0 {\n    v: Int,\n}\n\nfn make0(x: Int): S0 {\n    S0 { v: x }\n}\n\nfn read0(s: S0): Int {\n    s.v\n}\n");
    for i in 1..n {
        let j = i - 1;
        decls.push_str(&format!(
            "\nstruct S{i} {{\n    inner: S{j},\n}}\n\nfn make{i}(x: Int): S{i} {{\n    S{i} {{ inner: make{j}(x) }}\n}}\n\n\
             fn read{i}(s: S{i}): Int {{\n    read{j}(s.inner)\n}}\n"
        ));
    }
    let top = n - 1;
    let source = format!(
        "{HEAD}\n{decls}\n{MAIN}\x20   let deep = make{top}(41);\n{}    .Ok(())\n}}\n",
        say(&format!("\"${{read{top}(deep) + 1}}\"")),
    );
    (source, vec![String::from("42")])
}

/// `n` structs, each read back out of a list of two by index.
fn list_reads(n: usize) -> (String, Vec<String>) {
    let decls: String = (0..n)
        .map(|i| {
            format!(
                "struct E{i} {{\n    v: Int,\n    s: Str,\n}}\n\n\
                 fn read{i}<C: Allocator>(ctx: C, k: Int): Int {{\n    \
                 let xs = [E{i} {{ v: k, s: str.format(ctx, \"a${{k}}\") }}, E{i} {{ v: k + 1, s: str.format(ctx, \"b\") }}];\n    \
                 match (xs.get(1)) {{\n        .Some(e) => e.v + e.s.length(),\n        .None => 0,\n    }}\n}}\n\n"
            )
        })
        .collect();
    let sum = join((0..n).map(|i| format!("read{i}(ctx, {i})")), " + ");
    let total: usize = (0..n).map(|i| i + 2).sum();
    let source = format!(
        "{HEAD}\n{decls}{MAIN}\x20   let total = {sum};\n{}    .Ok(())\n}}\n",
        say("\"${total}\""),
    );
    (source, vec![total.to_string()])
}

/// A tuple of `n` elements, built, taken apart, compared and shown.
fn long_tuple(n: usize) -> (String, Vec<String>) {
    let strs = kinds(n);
    let types = join(strs.iter().map(|s| if *s { "Str" } else { "Int" }), ", ");
    let values = join(
        strs.iter().enumerate().map(|(i, s)| {
            if *s {
                String::from("s")
            } else {
                format!("k + {i}")
            }
        }),
        ", ",
    );
    let binds = join((0..n).map(|i| format!("a{i}")), ", ");
    let summed = join(
        strs.iter().enumerate().map(|(i, s)| {
            if *s {
                format!("a{i}.length()")
            } else {
                format!("a{i}")
            }
        }),
        " + ",
    );
    let source = format!(
        "{HEAD}\nfn make<C: Allocator>(ctx: C, k: Int): ({types}) {{\n    \
         let s = \"u\".repeat(ctx, k % 3 + 1);\n    ({values})\n}}\n\n\
         fn sum(t: ({types})): Int {{\n    let ({binds}) = t;\n    {summed}\n}}\n\n{MAIN}\
         \x20   let a = make(ctx, 1);\n    let b = make(ctx, 1);\n    let c = make(ctx, 2);\n{}{}    .Ok(())\n}}\n",
        say(&format!("\"${{sum(a)}} ${{a == b}} ${{a == c}} ${{a < c}} ${{a.{}}}\"", n - 2)),
        say("\"${[c, a, b].sort(ctx).first() == .Some(a)} ${a}\""),
    );
    let parts: Vec<String> = strs
        .iter()
        .enumerate()
        .map(|(i, s)| {
            if *s {
                String::from("\"uu\"")
            } else {
                (1 + i).to_string()
            }
        })
        .collect();
    let total: usize = strs
        .iter()
        .enumerate()
        .map(|(i, s)| if *s { 2 } else { 1 + i })
        .sum();
    (
        source,
        vec![
            format!("{total} true false true {}", parts[n - 2]),
            format!("true ({})", parts.join(", ")),
        ],
    )
}

/// A struct of `fields` fields, `count` of them in a list, a map by a field and
/// a map by the whole record.
fn records(fields: usize, count: usize) -> (String, Vec<String>) {
    let strs: Vec<bool> = (0..fields).map(|i| i % 3 == 1).collect();
    let decl: String = strs
        .iter()
        .enumerate()
        .map(|(i, s)| format!("    f{i}: {},\n", if *s { "Str" } else { "Int" }))
        .collect();
    let values = join(
        strs.iter().enumerate().map(|(i, s)| {
            if *s {
                format!("f{i}: s")
            } else {
                format!("f{i}: k * {}", i + 1)
            }
        }),
        ", ",
    );
    let last = if strs[fields - 1] {
        fields - 2
    } else {
        fields - 1
    };
    let source = format!(
        "{HEAD}\nstruct R {{\n{decl}}}\n\nderive Equal, Hash, Show, Ordered for R;\n\n\
         fn make<C: Allocator>(ctx: C, k: Int): R {{\n    let s = str.format(ctx, \"r${{k}}\");\n    R {{ {values} }}\n}}\n\n{MAIN}\
         \x20   let rs = list.range(ctx, 0, {count}).mapCtx(ctx, fn(c, i) => make(c, ({count} - i) * 7 % {count}));\n\
         \x20   let again = list.range(ctx, 0, {count}).mapCtx(ctx, fn(c, i) => make(c, ({count} - i) * 7 % {count}));\n\
         \x20   let sorted = rs.sort(ctx);\n\
         \x20   let byKey = rs.foldCtx(ctx, fn(c, m: Map<Str, R>, r) => m.insert(c, r.f1, r), map.empty<Str, R>());\n\
         \x20   let byValue = rs.foldCtx(ctx, fn(c, m: Map<R, Int>, r) => m.insert(c, r, r.f0), map.empty<R, Int>());\n\
         \x20   let found = list.range(ctx, 0, {count}).foldCtx(ctx, fn(c, acc, k) => acc + byValue.get(make(c, k)).withDefault(0 - 1000), 0);\n\
         \x20   let total = sorted.fold(fn(acc, r) => acc + r.f{last}, 0);\n{}{}    .Ok(())\n}}\n",
        say("\"${rs == again} ${sorted.isSortedBy(fn(x, y) => x.compare(y))} ${byKey.length()} ${byValue.length()} ${found} ${total}\""),
        say("\"${make(ctx, 3).hash() == make(ctx, 3).hash()} ${make(ctx, 3) < make(ctx, 4)} ${make(ctx, 3)}\""),
    );
    let keys: Vec<usize> = (0..count).map(|i| (count - i) * 7 % count).collect();
    let present: std::collections::BTreeSet<usize> = keys.iter().copied().collect();
    let distinct = present.len();
    // When 7 divides `count`, only some keys are made; each miss adds -1000.
    let found: i64 = (0..count)
        .map(|k| {
            if present.contains(&k) {
                k as i64
            } else {
                -1000
            }
        })
        .sum();
    let total: usize = keys.iter().map(|k| k * (last + 1)).sum();
    let shown = format!(
        "R {{ {} }}",
        join(
            strs.iter().enumerate().map(|(i, s)| if *s {
                format!("f{i}: \"r3\"")
            } else {
                format!("f{i}: {}", 3 * (i + 1))
            }),
            ", "
        )
    );
    (
        source,
        vec![
            format!("true true {distinct} {distinct} {found} {total}"),
            format!("true true {shown}"),
        ],
    )
}

/// Matches of `n` arms over an `n`-variant enum: a diagonal over pairs,
/// or-groups of three that leave the last three variants to `_`, string
/// literals and guards.
fn long_match(n: usize) -> (String, Vec<String>) {
    let variants: String = (0..n).map(|i| format!("    V{i},\n")).collect();
    let pairs: String = (0..n)
        .map(|i| format!("        (.V{i}, .V{i}) => {i},\n"))
        .collect();
    let groups: String = (0..n.saturating_sub(3))
        .step_by(3)
        .map(|i| format!("        .V{i} | .V{} | .V{} => {},\n", i + 1, i + 2, i / 3))
        .collect();
    let words: String = (0..n)
        .map(|i| format!("        \"w{i}\" => {i},\n"))
        .collect();
    let guards: String = (0..n)
        .map(|i| format!("        .V{i} if k > {i} => {i},\n"))
        .collect();
    let source = format!(
        "{HEAD}\nenum E {{\n{variants}}}\n\n{}\n\
         fn same(a: E, b: E): Int {{\n    match ((a, b)) {{\n{pairs}        _ => 0 - 1,\n    }}\n}}\n\n\
         fn group(e: E): Int {{\n    match (e) {{\n{groups}        _ => 0 - 1,\n    }}\n}}\n\n\
         fn word(w: Str): Int {{\n    match (w) {{\n{words}        _ => 0 - 1,\n    }}\n}}\n\n\
         fn guard(e: E, k: Int): Int {{\n    match (e) {{\n{guards}        _ => 0 - 1,\n    }}\n}}\n\n{MAIN}\
         \x20   let idx = list.range(ctx, 0, {n});\n\
         \x20   let diagonal = idx.fold(fn(acc, i) => acc + same(nth(i), nth(i)), 0);\n\
         \x20   let off = idx.fold(fn(acc, i) => acc + same(nth(i), nth((i + 1) % {n})), 0);\n\
         \x20   let groups = idx.fold(fn(acc, i) => acc + group(nth(i)), 0);\n\
         \x20   let words = idx.foldCtx(ctx, fn(c, acc, i) => acc + word(str.format(c, \"w${{i}}\")), 0);\n\
         \x20   let guards = idx.fold(fn(acc, i) => acc + guard(nth(i), {}), 0);\n{}    .Ok(())\n}}\n",
        nth(n),
        n / 2,
        say("\"${diagonal} ${off} ${groups} ${words} ${guards} ${word(\"nope\")}\""),
    );
    let all: i64 = (0..n as i64).sum();
    let mut group = vec![-1i64; n];
    for i in (0..n.saturating_sub(3)).step_by(3) {
        for slot in group.iter_mut().skip(i).take(3) {
            *slot = (i / 3) as i64;
        }
    }
    let groups: i64 = group.iter().sum();
    let guards: i64 = (0..n).map(|i| if n / 2 > i { i as i64 } else { -1 }).sum();
    (
        source,
        vec![format!("{all} {} {groups} {all} {guards} -1", -(n as i64))],
    )
}

/// A template of `n` holes, half numbers and half strings built at run time,
/// formatted and printed.
fn long_template(n: usize) -> (String, Vec<String>) {
    let lets: String = (0..n)
        .map(|i| {
            if i % 2 == 0 {
                format!("    let a{i} = {i} * 3;\n")
            } else {
                format!("    let a{i} = \"p{i}\".repeat(ctx, 2);\n")
            }
        })
        .collect();
    let holes = join((0..n).map(|i| format!("${{a{i}}}")), "|");
    let source = format!(
        "{HEAD}\n{MAIN}{lets}    let line = str.format(ctx, \"<{holes}>\");\n{}{}{}    .Ok(())\n}}\n",
        say("line"),
        say("\"${line.length()}\""),
        say(&format!("\"{holes}\"")),
    );
    let parts = join(
        (0..n).map(|i| {
            if i % 2 == 0 {
                (i * 3).to_string()
            } else {
                format!("p{i}p{i}")
            }
        }),
        "|",
    );
    let line = format!("<{parts}>");
    (source, vec![line.clone(), line.len().to_string(), parts])
}

/// **An enum of three hundred unit variants derives, sorts and matches.**
#[test]
fn an_enum_of_hundreds_of_unit_variants_derives_and_matches() {
    unless_ready!();
    let (source, expected) = unit_enum(300);
    prints("e2e-shape-unit-enum", &source, &expected);
}

/// **An enum of a hundred and twenty variants with payloads of every kind.**
#[test]
fn an_enum_of_hundreds_of_payload_variants_derives_and_matches() {
    unless_ready!();
    let (source, expected) = payload_enum(120);
    prints("e2e-shape-payload-enum", &source, &expected);
}

/// **Variants carrying twenty-four fields each, as a tuple and as a record.**
#[test]
fn an_enum_whose_variants_carry_wide_payloads_derives_and_matches() {
    unless_ready!();
    let (source, expected) = wide_payload(24);
    prints("e2e-shape-wide-payload", &source, &expected);
}

/// **Options and results nested sixteen deep, matched in one pattern.**
#[test]
fn options_and_results_nested_deep_derive_and_match() {
    unless_ready!();
    let (source, expected) = nested_generic(16);
    prints("e2e-shape-nested-generic", &source, &expected);
}

/// **A chain of sixteen enums, each wrapping the one before.**
#[test]
fn a_chain_of_enums_each_wrapping_the_last_derives_and_matches() {
    unless_ready!();
    let (source, expected) = enum_chain(16);
    prints("e2e-shape-enum-chain", &source, &expected);
}

/// **A chain of five thousand structs, each holding the last inline, is
/// built and read back.** Inline nesting has no limit of its own. Driven
/// through the command line, whose stack is the one a user's build gets.
#[test]
fn a_chain_of_thousands_of_structs_each_holding_the_last_builds_and_runs() {
    unless_ready!();
    let (source, expected) = struct_chain(5000);
    runs("struct-chain", &source, &expected);
}

/// A record holding two of an enum whose variant carries `n` fields, so the
/// variant's tag sits `n` words or more into the record.
fn wide_variant_record(n: usize) -> (String, Vec<String>) {
    let strs = kinds(n);
    let types = join(strs.iter().map(|s| if *s { "Str" } else { "Int" }), ", ");
    let values = join(
        strs.iter().enumerate().map(|(i, s)| {
            if *s {
                String::from("s")
            } else {
                format!("k + {i}")
            }
        }),
        ", ",
    );
    let binds = join((0..n).map(|i| format!("a{i}")), ", ");
    let summed = join(
        strs.iter().enumerate().map(|(i, s)| {
            if *s {
                format!("a{i}.length()")
            } else {
                format!("a{i}")
            }
        }),
        " + ",
    );
    let source = format!(
        "{HEAD}\nenum W {{\n    T({types}),\n    Empty,\n}}\n\n\
         struct Pair {{\n    a: W,\n    b: W,\n    label: Str,\n}}\n\n\
         fn make<C: Allocator>(ctx: C, k: Int): W {{\n    \
         let s = \"w\".repeat(ctx, k);\n    .T({values})\n}}\n\n\
         fn sum(w: W): Int {{\n    match (w) {{\n        \
         .T({binds}) => {summed},\n        .Empty => 0 - 1,\n    }}\n}}\n\n{MAIN}\
         \x20   let p = Pair {{ a: make(ctx, 1), b: make(ctx, 2), label: \"p\".repeat(ctx, 3) }};\n\
         \x20   let q = Pair {{ ..p, a: W.Empty }};\n\
         \x20   let both = [p, q];\n{}    .Ok(())\n}}\n",
        say("\"${sum(p.a)} ${sum(q.a)} ${sum(q.b)} ${both.length()} ${q.label}\""),
    );
    let sum = |k: usize| -> usize {
        strs.iter()
            .enumerate()
            .map(|(i, s)| if *s { k } else { k + i })
            .sum()
    };
    (source, vec![format!("{} -1 {} 2 ppp", sum(1), sum(2))])
}

/// **A record holding a variant wider than four kilobytes is built, updated,
/// listed and dropped.** Each release reads the tag through the record's
/// address, further in than one arm64 load instruction reaches.
#[test]
fn a_record_holding_a_variant_wider_than_four_kilobytes_gives_every_block_back() {
    unless_ready!();
    let (source, expected) = wide_variant_record(512);
    runs("wide-variant-record", &source, &expected);
}

/// `source` built and run by `buri run` on the native platform, under the heap
/// check, and on JavaScript where there is an engine, printing `expected`.
fn runs(name: &str, source: &str, expected: &[String]) {
    let root = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("e2e-shape-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    crate::shared::js_engine();
    let targets = [("native", "NativeHost"), ("node", "NodeHost")];
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("REPO.buri"), "").unwrap();
    for (platform, host) in targets {
        let dir = root.join("cmd").join(platform);
        std::fs::create_dir_all(&dir).unwrap();
        let build = format!("binary {{\n  outputs: [{{ platform: \"{platform}\" }}]\n}}\n");
        std::fs::write(dir.join("BUILD.buri"), build).unwrap();
        let program = source
            .replace("\"native\"", &format!("\"{platform}\""))
            .replace("NativeHost", host);
        std::fs::write(dir.join("main.buri"), program).unwrap();
        let ran = std::process::Command::new(env!("CARGO_BIN_EXE_buri"))
            .current_dir(&root)
            .args(["run", &format!("//cmd/{platform}")])
            .env("BURI_RT_HEAP_CHECK", "1")
            .capped_output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&ran.stdout);
        assert!(
            ran.status.success(),
            "{platform}: {}",
            String::from_utf8_lossy(&ran.stderr)
        );
        assert_eq!(stdout.lines().collect::<Vec<_>>(), expected, "{platform}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// **A type that contains itself at a bigger argument is an error, not a
/// build that never ends.** `Grow<Int>` would need `Grow<Option<Int>>`, then
/// `Grow<Option<Option<Int>>>`, without end.
#[test]
fn a_type_that_grows_its_own_argument_stops_the_run_with_an_error() {
    unless_ready!();
    let root = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("e2e-shape-grow-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("cmd").join("grow");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(root.join("REPO.buri"), "").unwrap();
    std::fs::write(
        dir.join("BUILD.buri"),
        "binary {\n  outputs: [{ platform: \"native\" }]\n}\n",
    )
    .unwrap();
    let program = format!(
        "{HEAD}\nenum Grow<T> {{\n    Deeper(Grow<Option<T>>),\n    Here(T),\n}}\n\n\
         fn depth(g: Grow<Int>): Int {{\n    match (g) {{\n        .Deeper(_) => 1,\n        .Here(_) => 0,\n    }}\n}}\n\n\
         {MAIN}{}    .Ok(())\n}}\n",
        say("\"${depth(.Here(1))}\""),
    );
    std::fs::write(dir.join("main.buri"), program).unwrap();
    let ran = std::process::Command::new(env!("CARGO_BIN_EXE_buri"))
        .current_dir(&root)
        .args(["run", "//cmd/grow"])
        .capped_output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&ran.stderr);
    assert!(
        !ran.status.success(),
        "ran: {}",
        String::from_utf8_lossy(&ran.stdout)
    );
    assert!(
        stderr.contains(
            "`Grow` needs endless instantiations: `Grow<T>` contains `Grow<Option<T>>`, which contains \
             `Grow<Option<Option<T>>>`, and so on"
        ),
        "{stderr}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// **A generic function that calls itself at a bigger type argument is an
/// error, not a build that never ends.** `nest<Int>` would need
/// `nest<Option<Int>>`, then `nest<Option<Option<Int>>>`, without end.
#[test]
fn a_function_that_grows_its_own_type_argument_stops_the_run_with_an_error() {
    unless_ready!();
    let root = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("e2e-shape-nest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("cmd").join("nest");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(root.join("REPO.buri"), "").unwrap();
    std::fs::write(
        dir.join("BUILD.buri"),
        "binary {\n  outputs: [{ platform: \"native\" }]\n}\n",
    )
    .unwrap();
    let program = format!(
        "{HEAD}\nfn nest<T>(x: T, n: Int): Int {{\n    \
         if (n == 0) {{ 0 }} else {{ nest(Option.Some(x), n - 1) + 1 }}\n}}\n\n{MAIN}{}    .Ok(())\n}}\n",
        say("\"${nest(1, 3)}\""),
    );
    std::fs::write(dir.join("main.buri"), program).unwrap();
    let ran = std::process::Command::new(env!("CARGO_BIN_EXE_buri"))
        .current_dir(&root)
        .args(["run", "//cmd/nest"])
        .capped_output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&ran.stderr);
    assert!(
        !ran.status.success(),
        "ran: {}",
        String::from_utf8_lossy(&ran.stdout)
    );
    assert!(
        stderr.contains(
            "`nest` needs endless instantiations: `nest<T>` calls `nest<Option<T>>`, which calls \
             `nest<Option<Option<T>>>`, and so on"
        ),
        "{stderr}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// **Generic functions and methods that call themselves at the same type
/// arguments, or swapped, or through each other, build and run.**
#[test]
fn generic_functions_that_call_themselves_at_their_own_type_arguments_run() {
    unless_ready!();
    let source = format!(
        "{HEAD}\nfn count<T>(x: T, n: Int): Int {{\n    if (n == 0) {{ 0 }} else {{ count(x, n - 1) + 1 }}\n}}\n\n\
         fn swap<A, B>(a: A, b: B, n: Int): Int {{\n    if (n == 0) {{ 0 }} else {{ swap(b, a, n - 1) + 2 }}\n}}\n\n\
         fn ping<T>(xs: [T], n: Int): Int {{\n    if (n == 0) {{ xs.length() }} else {{ pong(xs, n - 1) }}\n}}\n\n\
         fn pong<T>(xs: [T], n: Int): Int {{\n    if (n == 0) {{ 0 }} else {{ ping(xs, n - 1) }}\n}}\n\n\
         struct Boxed<T> {{\n    value: T,\n}}\n\n\
         impl<T> Boxed<T> {{\n    fn depth(self, n: Int): Int {{\n        \
         if (n == 0) {{ 0 }} else {{ Boxed {{ value: self.value }}.depth(n - 1) + 3 }}\n    }}\n}}\n\n\
         {MAIN}{}    .Ok(())\n}}\n",
        say("\"${count(\"a\", 4)} ${swap(1, true, 5)} ${ping([1, 2], 4)} ${Boxed { value: 1 }.depth(2)}\""),
    );
    prints(
        "e2e-shape-same-type-recursion",
        &source,
        &["4 10 2 6".to_string()],
    );
}

/// **Trait methods that call back through generic functions, the standard
/// library, arrays, tuples and derives, at the same type, a smaller one, or one
/// another `impl` takes, build and run.** `Crate<T>`'s `size` calls
/// `measure<Tray<Tray<T>>>`, bigger, but that runs `Tray`'s `size`, which never
/// comes back to `Crate`'s.
#[test]
fn trait_methods_that_call_back_at_their_own_type_run() {
    unless_ready!();
    let source = format!(
        "{HEAD}\ntrait Sizes {{\n    fn size(self, n: Int): Int;\n}}\n\n\
         struct Leaf {{\n    depth: Int,\n}}\n\n\
         impl Sizes for Leaf {{\n    fn size(self, n: Int): Int {{\n        self.depth\n    }}\n}}\n\n\
         struct Pair<T> {{\n    left: T,\n    right: T,\n}}\n\n\
         impl<T: Sizes> Sizes for Pair<T> {{\n    fn size(self, n: Int): Int {{\n        \
         if (n == 0) {{ self.left.size(0) + measure(self.right, 0) }} else {{ measure(self, n - 1) }}\n    }}\n}}\n\n\
         fn measure<T: Sizes>(x: T, n: Int): Int {{\n    x.size(n)\n}}\n\n\
         struct Crate<T> {{\n    value: T,\n}}\n\n\
         struct Tray<T> {{\n    value: T,\n}}\n\n\
         impl<T: Sizes> Sizes for Crate<T> {{\n    fn size(self, n: Int): Int {{\n        \
         if (n == 0) {{ self.value.size(0) }} else {{ measure(Tray {{ value: Tray {{ value: self.value }} }}, n - 1) }}\n    }}\n}}\n\n\
         impl<T: Sizes> Sizes for Tray<T> {{\n    fn size(self, n: Int): Int {{\n        self.value.size(0) + 1\n    }}\n}}\n\n\
         struct Shell<T> {{\n    inner: T,\n}}\n\n\
         derive Equal for Shell;\n\n\
         struct Flat<T> {{\n    value: T,\n}}\n\n\
         impl<T: Equal> Equal for Flat<T> {{\n    fn equal(self, other: Flat<T>): Bool {{\n        \
         [self.value].contains(other.value) && [self.value] == [other.value] \
         && (self.value, other.value) == (other.value, self.value) && Shell {{ inner: self.value }} == Shell {{ inner: other.value }}\n    }}\n}}\n\n\
         {MAIN}    let pair = Pair {{ left: Leaf {{ depth: 1 }}, right: Leaf {{ depth: 2 }} }};\n    \
         let boxes = Crate {{ value: Leaf {{ depth: 4 }} }};\n    \
         let same = Flat {{ value: 1 }} == Flat {{ value: 1 }};\n    \
         let other = Flat {{ value: 1 }} == Flat {{ value: 2 }};\n{}    .Ok(())\n}}\n",
        say("\"${measure(pair, 3)} ${measure(boxes, 2)} ${same} ${other}\""),
    );
    prints(
        "e2e-shape-trait-recursion",
        &source,
        &["3 6 true false".to_string()],
    );
}

/// **Lists of two hundred element types are each read by index.**
#[test]
fn lists_of_hundreds_of_element_types_are_read_by_index() {
    unless_ready!();
    let (source, expected) = list_reads(200);
    prints("e2e-shape-list-reads", &source, &expected);
}

/// **A tuple of twenty-four elements, taken apart, compared, sorted and shown.**
#[test]
fn a_long_tuple_is_taken_apart_compared_and_shown() {
    unless_ready!();
    let (source, expected) = long_tuple(24);
    prints("e2e-shape-long-tuple", &source, &expected);
}

/// **Records of twenty-four fields in a list, a map by key and a map by
/// value.**
#[test]
fn large_records_in_lists_and_maps_sort_hash_and_leak_nothing() {
    unless_ready!();
    let (source, expected) = records(24, 60);
    prints("e2e-shape-records", &source, &expected);
}

/// **Matches of three hundred arms take the arm they should.**
#[test]
fn long_matches_over_a_many_variant_enum_take_the_right_arm() {
    unless_ready!();
    let (source, expected) = long_match(300);
    prints("e2e-shape-long-match", &source, &expected);
}

/// **A template of two hundred holes reads the same as it was written.**
#[test]
fn a_template_of_hundreds_of_holes_reads_the_same_and_leaks_nothing() {
    unless_ready!();
    let (source, expected) = long_template(200);
    prints("e2e-shape-long-template", &source, &expected);
}

/// `n` structs, each holding the three before it, as `a`, inside an `Option`
/// and inside a list, so the last reaches the first along a number of paths
/// that grows exponentially with `n`. Each derives every structural trait,
/// and the last one has `extra` as its last fields.
fn shared_parts(n: usize, extra: &str) -> String {
    let mut decls = String::from("from \"core/json\" import { FromJson, ToJson };\n");
    for i in 0..n {
        let fields = if i < 3 {
            String::from("    a: Int,\n    b: Str,\n")
        } else {
            format!(
                "    a: S{},\n    b: Option<S{}>,\n    c: [S{}],\n",
                i - 1,
                i - 2,
                i - 3
            )
        };
        let extra = if i == n - 1 { extra } else { "" };
        decls.push_str(&format!(
            "\nstruct S{i} {{\n{fields}{extra}}}\n\n\
             derive Equal, Ordered, Show, Hash, ToJson, FromJson for S{i};\n"
        ));
    }
    decls
}

/// A function bounded by `tr`, asked of [`shared_parts`]'s last struct in a
/// function `main` doesn't call, so the program builds nothing of the chain.
fn shared_parts_bound(n: usize, tr: &str) -> (String, Vec<String>) {
    let top = n - 1;
    let source = format!(
        "{HEAD}{}\nfn has<T: {tr}>(x: Option<T>): Bool {{\n    match (x) {{\n        \
         .Some(_) => true,\n        .None => false,\n    }}\n}}\n\n\
         fn bound(): Bool {{\n    let none: Option<S{top}> = .None;\n    has(none)\n}}\n\n\
         {MAIN}{}    .Ok(())\n}}\n",
        shared_parts(n, ""),
        say("\"checked\""),
    );
    (source, vec![String::from("checked")])
}

/// The stderr of a native `buri build` of `source`, which must fail.
fn refused(name: &str, source: &str) -> String {
    let root = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("e2e-shape-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("cmd").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(root.join("REPO.buri"), "").unwrap();
    std::fs::write(
        dir.join("BUILD.buri"),
        "binary {\n  outputs: [{ platform: \"native\" }]\n}\n",
    )
    .unwrap();
    std::fs::write(dir.join("main.buri"), source).unwrap();
    let built = std::process::Command::new(env!("CARGO_BIN_EXE_buri"))
        .current_dir(&root)
        .args(["build", &format!("//cmd/{name}")])
        .capped_output()
        .unwrap();
    assert!(!built.status.success(), "built");
    let _ = std::fs::remove_dir_all(&root);
    String::from_utf8_lossy(&built.stderr).to_string()
}

const SHARED_PARTS: usize = 60;

/// **Sixty structs sharing their parts meet an `Equal` bound.** The last
/// reaches the first along more paths than a walk could take one at a time.
#[test]
fn structs_sharing_their_parts_meet_an_equal_bound() {
    unless_ready!();
    let (source, expected) = shared_parts_bound(SHARED_PARTS, "Equal");
    runs("shared-equal", &source, &expected);
}

/// **Sixty structs sharing their parts meet an `Ordered` bound.**
#[test]
fn structs_sharing_their_parts_meet_an_ordered_bound() {
    unless_ready!();
    let (source, expected) = shared_parts_bound(SHARED_PARTS, "Ordered");
    runs("shared-ordered", &source, &expected);
}

/// **Sixty structs sharing their parts meet a `Show` bound.**
#[test]
fn structs_sharing_their_parts_meet_a_show_bound() {
    unless_ready!();
    let (source, expected) = shared_parts_bound(SHARED_PARTS, "Show");
    runs("shared-show", &source, &expected);
}

/// **Sixty structs sharing their parts meet a `Hash` bound.**
#[test]
fn structs_sharing_their_parts_meet_a_hash_bound() {
    unless_ready!();
    let (source, expected) = shared_parts_bound(SHARED_PARTS, "Hash");
    runs("shared-hash", &source, &expected);
}

/// **Sixty structs sharing their parts meet a `ToJson` bound.**
#[test]
fn structs_sharing_their_parts_meet_a_to_json_bound() {
    unless_ready!();
    let (source, expected) = shared_parts_bound(SHARED_PARTS, "ToJson");
    runs("shared-to-json", &source, &expected);
}

/// **Sixty structs sharing their parts meet a `FromJson` bound.**
#[test]
fn structs_sharing_their_parts_meet_a_from_json_bound() {
    unless_ready!();
    let (source, expected) = shared_parts_bound(SHARED_PARTS, "FromJson");
    runs("shared-from-json", &source, &expected);
}

/// **The last of sixty structs sharing their parts goes in a hole.**
#[test]
fn structs_sharing_their_parts_go_in_a_hole() {
    unless_ready!();
    let top = SHARED_PARTS - 1;
    let source = format!(
        "{HEAD}{}\nfn render<C: Stdout>(ctx: C, x: S{top}): () {{\n    \
         io.println(ctx, \"${{x}}\").ignore()\n}}\n\n{MAIN}{}    .Ok(())\n}}\n",
        shared_parts(SHARED_PARTS, ""),
        say("\"checked\""),
    );
    runs("shared-hole", &source, &[String::from("checked")]);
}

/// **A bound that sixty structs sharing their parts fail names the part that
/// fails.** Every struct is walked before the function type is reached.
#[test]
fn structs_sharing_their_parts_name_the_part_that_fails_a_bound() {
    unless_ready!();
    let top = SHARED_PARTS - 1;
    let source = format!(
        "{HEAD}{}\nstruct Top<T> {{\n    a: S{top},\n    z: T,\n}}\n\nderive Equal for Top;\n\n\
         fn has<T: Equal>(x: Option<T>): Bool {{\n    match (x) {{\n        \
         .Some(_) => true,\n        .None => false,\n    }}\n}}\n\n\
         {MAIN}\x20   let none: Option<Top<fn() => Int>> = .None;\n{}    .Ok(())\n}}\n",
        shared_parts(SHARED_PARTS, ""),
        say("\"${has(none)}\""),
    );
    let stderr = refused("shared-unmet", &source);
    assert!(
        stderr.contains("`Top<fn() => Int>` does not implement `Equal`")
            && stderr.contains(
                "`Top<fn() => Int>` derives `Equal`, but `fn() => Int` does not satisfy it"
            ),
        "{stderr}"
    );
}

/// **A hole holding the last of sixty structs sharing their parts names the
/// hand-written `Show` that keeps it out.** It is the last field reached.
#[test]
fn structs_sharing_their_parts_name_the_hand_written_show_a_hole_cannot_render() {
    unless_ready!();
    let top = SHARED_PARTS - 1;
    let source = format!(
        "{HEAD}{}\nstruct H(Int);\n\nimpl Show for H {{\n    \
         fn show<C: Allocator>(self, ctx: C): Str {{\n        \"h\"\n    }}\n}}\n\n\
         derive Equal, Ordered, Hash, ToJson, FromJson for H;\n\n\
         fn render<C: Stdout>(ctx: C, x: S{top}): () {{\n    \
         io.println(ctx, \"${{x}}\").ignore()\n}}\n\n{MAIN}{}    .Ok(())\n}}\n",
        shared_parts(SHARED_PARTS, "    z: H,\n"),
        say("\"checked\""),
    );
    let stderr = refused("shared-hand-show", &source);
    assert!(
        stderr.contains(&format!("`S{top}` cannot be interpolated"))
            && stderr.contains("`H`'s `Show` is written by hand"),
        "{stderr}"
    );
}

/// A function whose one arm is `n` lines of arithmetic, each line read from
/// the one before, so the arm's code is longer than a conditional branch
/// reaches on arm64 and the test before it has to jump past all of it.
fn long_arm(n: usize) -> (String, Vec<String>) {
    let lines: String = (0..n)
        .map(|i| {
            format!(
                "        let a{} = a{i} * 3 % 1000 + a{i} * 5 % 997 + a{i} * 7 % 991 + {};\n",
                i + 1,
                i % 97
            )
        })
        .collect();
    let source = format!(
        "{HEAD}\nfn far(x: Int): Int {{\n    if (x > 100) {{\n        x + 1\n    }} else {{\n        \
         let a0 = x;\n{lines}        a{n}\n    }}\n}}\n\n{MAIN}{}    .Ok(())\n}}\n",
        say("\"${far(1)} ${far(101)} ${far(7)}\""),
    );
    let far = |x: i64| {
        if x > 100 {
            return x + 1;
        }
        (0..n as i64).fold(x, |a, i| a * 3 % 1000 + a * 5 % 997 + a * 7 % 991 + i % 97)
    };
    (source, vec![format!("{} {} {}", far(1), far(101), far(7))])
}

/// `n` structs, each holding the one before, an optional one before that
/// and a list of the one before that, so the last is as large as the two
/// before it together, and its size doubles every type or two.
pub(crate) fn nested_lists(n: usize) -> (String, Vec<String>) {
    let mut decls = String::new();
    for i in 0..3 {
        decls.push_str(&format!(
            "struct S{i} {{\n    a: Int,\n    b: Str,\n}}\n\n\
             fn make{i}<C: Allocator>(ctx: C, x: Int): S{i} {{\n    S{i} {{ a: x, b: \"s\".repeat(ctx, x % 3 + 1) }}\n}}\n\n\
             fn read{i}(s: S{i}): Int {{\n    s.a + s.b.length()\n}}\n\n"
        ));
    }
    for i in 3..n {
        let (j, k, l) = (i - 1, i - 2, i - 3);
        decls.push_str(&format!(
            "struct S{i} {{\n    a: S{j},\n    b: Option<S{k}>,\n    c: [S{l}],\n}}\n\n\
             fn make{i}<C: Allocator>(ctx: C, x: Int): S{i} {{\n    \
             S{i} {{ a: make{j}(ctx, x), b: if (x % 2 == 0) {{ .Some(make0to{k}(ctx, x)) }} else {{ .None }}, \
             c: if (x % 3 == 0) {{ [make0to{l}(ctx, x)] }} else {{ [] }} }}\n}}\n\n\
             fn read{i}(s: S{i}): Int {{\n    read{j}(s.a) + s.c.length()\n}}\n\n"
        ));
    }
    // A shallow value of each type, so building the list does not build a
    // tree as large as the code that gives it back.
    for i in 0..n {
        let body = match i {
            0..=2 => format!("make{i}(ctx, x)"),
            _ => format!("S{i} {{ a: make0to{}(ctx, x), b: .None, c: [] }}", i - 1),
        };
        decls.push_str(&format!(
            "fn make0to{i}<C: Allocator>(ctx: C, x: Int): S{i} {{\n    {body}\n}}\n\n"
        ));
    }
    let top = n - 1;
    let source = format!(
        "{HEAD}\n{decls}{MAIN}\
         \x20   let xs = list.range(ctx, 0, 6).mapCtx(ctx, fn(c, i) => make{top}(c, i));\n\
         \x20   let total = xs.fold(fn(acc, s) => acc + read{top}(s), 0);\n{}    .Ok(())\n}}\n",
        say("\"${xs.length()} ${total}\""),
    );
    let total: usize = (0..6)
        .map(|x| x + x % 3 + 1 + if x % 3 == 0 { n - 3 } else { 0 })
        .sum();
    (source, vec![format!("6 {total}")])
}

/// **A function arm longer than a conditional branch reaches builds, and
/// each arm answers what it should.**
#[test]
fn an_arm_longer_than_a_megabyte_of_code_is_reached_and_skipped() {
    unless_ready!();
    let (source, expected) = long_arm(6000);
    prints_built_by_buri("e2e-shape-long-arm", &source, &expected);
}

/// A list of an enum of `n` variants, each holding a `Str`, so the code that
/// gives the list back tests for each variant in turn.
fn wide_enum_list(n: usize) -> (String, Vec<String>) {
    let variants: String = (0..n).map(|i| format!("    V{i}(Str),\n")).collect();
    let last = n - 1;
    let source = format!(
        "{HEAD}\nenum E {{\n{variants}}}\n\n\
         fn pick<C: Allocator>(ctx: C, i: Int): E {{\n    let s = \"s\".repeat(ctx, i + 1);\n    \
         if (i % 2 == 0) {{\n        .V{last}(s)\n    }} else {{\n        .V0(s)\n    }}\n}}\n\n\
         fn size(e: E): Int {{\n    match (e) {{\n        .V0(s) => s.length(),\n        \
         .V{last}(s) => s.length() * 10,\n        _ => 0,\n    }}\n}}\n\n{MAIN}\
         \x20   let xs = list.range(ctx, 0, 6).mapCtx(ctx, fn(c, i) => pick(c, i));\n\
         \x20   let total = xs.fold(fn(acc, e) => acc + size(e), 0);\n{}    .Ok(())\n}}\n",
        say("\"${xs.length()} ${total}\""),
    );
    let total: usize = (0..6)
        .map(|i| if i % 2 == 0 { (i + 1) * 10 } else { i + 1 })
        .sum();
    (source, vec![format!("6 {total}")])
}

/// **Lists of a type nested so deep that one value is thousands of words are
/// built, read and given back.**
#[test]
fn a_list_of_a_type_nested_sixteen_deep_gives_every_block_back() {
    unless_ready!();
    let (source, expected) = nested_lists(16);
    prints("e2e-shape-nested-lists", &source, &expected);
}

/// **A list of an enum with so many variants that giving one back takes more
/// than a megabyte of code is built, read and given back.**
#[test]
fn a_list_whose_release_is_longer_than_a_megabyte_of_code_gives_every_block_back() {
    unless_ready!();
    let (source, expected) = wide_enum_list(9000);
    prints_built_by_buri("e2e-shape-wide-enum-list", &source, &expected);
}

/// A record of `n` strings, made at run time, copied, and read through both
/// copies before each is released.
fn shared_wide_record(n: usize) -> (String, Vec<String>) {
    let decl: String = (0..n).map(|i| format!("    f{i}: Str,\n")).collect();
    let values = join(
        (0..n).map(|i| format!("f{i}: str.format(ctx, \"v${{k + {i}}}\")")),
        ", ",
    );
    let last = n - 1;
    let source = format!(
        "{HEAD}\nstruct W {{\n{decl}}}\n\n\
         fn width(w: W): Int {{\n    w.f0.length() + w.f{last}.length()\n}}\n\n\
         fn twice<C: Allocator>(ctx: C, k: Int): Int {{\n    let w = W {{ {values} }};\n    \
         let copy = w;\n    width(copy) + width(w)\n}}\n\n{MAIN}{}    .Ok(())\n}}\n",
        say("\"${twice(ctx, list.range(ctx, 3, 4).length() + 2)}\""),
    );
    let width = 2 + format!("v{}", 3 + last).len();
    (source, vec![format!("{}", 2 * width)])
}

/// **A record of forty strings, copied and read through both copies, gives
/// every block back.** Built by `buri build`, as a user's is.
#[test]
fn a_record_of_forty_strings_shared_and_released_gives_every_block_back() {
    unless_ready!();
    let (source, expected) = shared_wide_record(40);
    prints_built_by_buri("e2e-shape-shared-wide-record", &source, &expected);
}
