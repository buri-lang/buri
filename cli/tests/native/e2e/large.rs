//! **Large values**: types nested until one value is megabytes, built, read
//! and given back, natively under the heap check and on JavaScript.

use super::ready;
use super::shapes::{prints, prints_built_in};

const HEAD: &str = r#"from "platform/effect" import { Allocator, Stdout };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
"#;

const MAIN: &str = "export fn main(host: NativeHost): Result<(), Str> {\n    \
                    let ctx = context { Allocator: host.alloc, Stdout: host.stdout };\n";

fn say(expr: &str) -> String {
    format!("    let _ = io.println(ctx, {expr}).ignore();\n")
}

/// `n` structs, each holding the one before, an optional one before that
/// and a list of the one before that, so each is about as large as the two
/// before it together: `make{n-1}` builds one, `read{n-1}` sums it to
/// [`read`]'s answer, and `shallow{i}` builds an `S{i}` whose own fields stay
/// empty below its first.
fn chain(n: usize, derives: bool) -> String {
    let derive = |i: usize| {
        if derives {
            format!("derive Equal, Hash, Show, Ordered for S{i};\n\n")
        } else {
            String::new()
        }
    };
    let mut decls = String::new();
    for i in 0..3 {
        decls.push_str(&format!(
            "struct S{i} {{\n    a: Int,\n    b: Str,\n}}\n\n{}\
             fn make{i}<C: Allocator>(ctx: C, x: Int): S{i} {{\n    S{i} {{ a: x, b: \"s\".repeat(ctx, x % 3 + 1) }}\n}}\n\n\
             fn read{i}(s: S{i}): Int {{\n    s.a + s.b.length()\n}}\n\n",
            derive(i)
        ));
    }
    for i in 3..n {
        let (j, k, l) = (i - 1, i - 2, i - 3);
        decls.push_str(&format!(
            "struct S{i} {{\n    a: S{j},\n    b: Option<S{k}>,\n    c: [S{l}],\n}}\n\n{}\
             fn make{i}<C: Allocator>(ctx: C, x: Int): S{i} {{\n    \
             S{i} {{ a: make{j}(ctx, x), b: if (x % 2 == 0) {{ .Some(shallow{k}(ctx, x)) }} else {{ .None }}, \
             c: if (x % 3 == 0) {{ [shallow{l}(ctx, x)] }} else {{ [] }} }}\n}}\n\n\
             fn read{i}(s: S{i}): Int {{\n    read{j}(s.a) + s.c.length()\n}}\n\n",
            derive(i)
        ));
    }
    for i in 0..n {
        let body = match i {
            0..=2 => format!("make{i}(ctx, x)"),
            _ => format!("S{i} {{ a: shallow{}(ctx, x), b: .None, c: [] }}", i - 1),
        };
        decls.push_str(&format!(
            "fn shallow{i}<C: Allocator>(ctx: C, x: Int): S{i} {{\n    {body}\n}}\n\n"
        ));
    }
    decls
}

/// What `read{n-1}(make{n-1}(ctx, x))` answers.
fn read(n: usize, x: usize) -> usize {
    x + x % 3 + 1 + if x.is_multiple_of(3) { n - 3 } else { 0 }
}

/// How `make{n-1}(ctx, x)` shows, for an odd `x` not a multiple of three,
/// whose every `b` and `c` is empty.
fn shown(n: usize, x: usize) -> String {
    let s = "s".repeat(x % 3 + 1);
    (3..n).fold(format!("S2 {{ a: {x}, b: \"{s}\" }}"), |inner, i| {
        format!("S{i} {{ a: {inner}, b: .None, c: [] }}")
    })
}

/// How deep the types here go: the last is megabytes.
const DEPTH: usize = 24;

/// **A list of structs nested two dozen deep, each value megabytes, is
/// built, read and given back.** Built by `buri build` in each mode this
/// toolchain has, as a user's program is.
#[test]
fn a_list_of_structs_nested_two_dozen_deep_gives_every_block_back() {
    unless_ready!();
    let top = DEPTH - 1;
    let source = format!(
        "{HEAD}\n{}{MAIN}\
         \x20   let xs = list.range(ctx, 0, 6).mapCtx(ctx, fn(c, i) => make{top}(c, i));\n\
         \x20   let total = xs.fold(fn(acc, s) => acc + read{top}(s), 0);\n{}    .Ok(())\n}}\n",
        chain(DEPTH, false),
        say("\"${xs.length()} ${total}\""),
    );
    let total: usize = (0..6).map(|x| read(DEPTH, x)).sum();
    let modes = super::build_modes();
    prints_built_in(
        &modes,
        "e2e-large-nested-lists",
        &source,
        &[format!("6 {total}")],
    );
}

/// **Structs nested two dozen deep compare, order, hash and show through
/// their derived implementations.**
#[test]
fn structs_nested_two_dozen_deep_compare_order_hash_and_show() {
    unless_ready!();
    let top = DEPTH - 1;
    let source = format!(
        "{HEAD}\n{}{MAIN}\
         \x20   let a = make{top}(ctx, 1);\n    let b = make{top}(ctx, 1);\n    let c = make{top}(ctx, 6);\n{}{}    .Ok(())\n}}\n",
        chain(DEPTH, true),
        say("\"${a == b} ${a == c} ${a < c} ${c < a} ${a.hash() == b.hash()}\""),
        say("\"${[c, a, b].sort(ctx).first() == .Some(a)} ${a}\""),
    );
    let expected = [
        String::from("true false true false true"),
        format!("true {}", shown(DEPTH, 1)),
    ];
    prints("e2e-large-derives", &source, &expected);
}

/// **A struct nested two dozen deep is carried in an enum's payload, a
/// variant's named fields and a tuple, and copied out of a list.**
#[test]
fn structs_nested_two_dozen_deep_travel_in_enums_tuples_and_lists() {
    unless_ready!();
    let top = DEPTH - 1;
    let source = format!(
        "{HEAD}\nenum Held {{\n    Named {{ s: S{top}, n: Int }},\n    Empty,\n}}\n\n{}\
         fn hold<C: Allocator>(ctx: C, i: Int): Held {{\n    \
         if (i % 2 == 0) {{ .Named {{ s: make{top}(ctx, i), n: i }} }} else {{ .Empty }}\n}}\n\n\
         fn maybe<C: Allocator>(ctx: C, i: Int): Option<S{top}> {{\n    \
         if (i % 3 == 0) {{ .Some(make{top}(ctx, i)) }} else {{ .None }}\n}}\n\n\
         fn pair<C: Allocator>(ctx: C, i: Int): (S{top}, Int) {{\n    (make{top}(ctx, i), i * 10)\n}}\n\n{MAIN}\
         \x20   let opts = list.range(ctx, 0, 6).mapCtx(ctx, fn(c, i) => maybe(c, i));\n\
         \x20   let some = opts.fold(fn(acc, o) => match (o) {{\n        .Some(s) => acc + read{top}(s),\n        .None => acc,\n    }}, 0);\n\
         \x20   let helds = list.range(ctx, 0, 6).mapCtx(ctx, fn(c, i) => hold(c, i));\n\
         \x20   let named = helds.fold(fn(acc, h) => match (h) {{\n        .Named {{ s, n }} => acc + read{top}(s) + n,\n        .Empty => acc,\n    }}, 0);\n\
         \x20   let (s, n) = pair(ctx, 4);\n\
         \x20   let xs = list.range(ctx, 0, 6).mapCtx(ctx, fn(c, i) => make{top}(c, i));\n\
         \x20   let third = match (xs.get(3)) {{\n        .Some(t) => read{top}(t),\n        .None => 0,\n    }};\n{}    .Ok(())\n}}\n",
        chain(DEPTH, false),
        say(&format!("\"${{some}} ${{named}} ${{read{top}(s) + n}} ${{third}}\"")),
    );
    let some = read(DEPTH, 0) + read(DEPTH, 3);
    let named: usize = [0, 2, 4].iter().map(|&i| read(DEPTH, i) + i).sum();
    let expected = [format!(
        "{some} {named} {} {}",
        read(DEPTH, 4) + 40,
        read(DEPTH, 3)
    )];
    prints("e2e-large-carried", &source, &expected);
}
