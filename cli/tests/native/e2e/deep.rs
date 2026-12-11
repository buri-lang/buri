//! **Deep values**: recursive values a hundred thousand levels deep, built,
//! used and given back, natively under the heap check and on JavaScript.
//!
//! Each row's value is deeper than any stack holds one frame per level of,
//! so a walk over it that recursed once per level would stop the program
//! with `abort: stack exhausted`.

use super::ready;
use super::shapes::prints;

/// How deep every value here goes.
const DEPTH: usize = 100_000;

const HEAD: &str = r#"from "platform/effect" import { Allocator, Stdout };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/alloc" import * as alloc;
from "core/map" import * as map;
"#;

const CONS: &str = "enum ConsList {\n    Nil,\n    Cons(Int, ConsList),\n}\n\n\
                    derive Equal, Ordered, Hash, Show for ConsList;\n\n\
                    fn build(n: Int, acc: ConsList): ConsList {\n    \
                    if (n == 0) { acc } else { build(n - 1, .Cons(n, acc)) }\n}\n\n\
                    fn head(xs: ConsList): Int {\n    \
                    match (xs) {\n        .Nil => 0,\n        .Cons(v, _) => v,\n    }\n}\n";

const TREE: &str = "enum Tree {\n    Leaf,\n    Node(Tree, Int, Tree),\n}\n\n\
                    fn left(n: Int, acc: Tree): Tree {\n    \
                    if (n == 0) { acc } else { left(n - 1, .Node(acc, n, .Leaf)) }\n}\n\n\
                    fn right(n: Int, acc: Tree): Tree {\n    \
                    if (n == 0) { acc } else { right(n - 1, .Node(.Leaf, n, acc)) }\n}\n\n\
                    fn top(t: Tree): Int {\n    \
                    match (t) {\n        .Leaf => 0,\n        .Node(_, v, _) => v,\n    }\n}\n";

/// A program declaring `decls` whose `main` runs `body` and prints `shown`.
fn program(decls: &str, body: &str, shown: &str) -> String {
    format!(
        "{HEAD}\n{decls}\nexport fn main(host: NativeHost): Result<(), Str> {{\n    \
         let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};\n\
         {body}    let _ = io.println(ctx, \"{shown}\").ignore();\n    .Ok(())\n}}\n"
    )
}

fn deep(name: &str, decls: &str, body: &str, shown: &str, expected: &str) {
    let body = body.replace("DEPTH", &DEPTH.to_string());
    prints(
        &format!("e2e-deep-{name}"),
        &program(decls, &body, shown),
        &[expected.to_string()],
    );
}

/// **A long cons list is given back at its last use.**
#[test]
fn a_long_cons_list_is_released_at_its_last_use() {
    unless_ready!();
    deep(
        "cons",
        CONS,
        "    let xs = build(DEPTH, .Nil);\n    let first = head(xs);\n",
        "first ${first}",
        "first 1",
    );
}

/// **A long chain of structs, each holding the next in an `Option` field.**
#[test]
fn a_long_chain_through_a_struct_field_is_released() {
    unless_ready!();
    deep(
        "struct",
        "struct Node {\n    v: Int,\n    next: Option<Node>,\n}\n\n\
         fn build(n: Int, acc: Option<Node>): Option<Node> {\n    \
         if (n == 0) { acc } else { build(n - 1, .Some(Node { v: n, next: acc })) }\n}\n",
        "    let xs = build(DEPTH, .None);\n    \
         let first = match (xs) {\n        .None => 0,\n        .Some(n) => n.v,\n    };\n",
        "first ${first}",
        "first 1",
    );
}

/// **A tree whose first field is a long spine.**
#[test]
fn a_tree_with_a_long_left_spine_is_released() {
    unless_ready!();
    deep(
        "left-spine",
        TREE,
        "    let t = left(DEPTH, .Leaf);\n    let v = top(t);\n",
        "top ${v}",
        "top 1",
    );
}

/// **A tree with a long spine down each of its two recursive fields.**
#[test]
fn a_tree_with_long_spines_on_both_sides_is_released() {
    unless_ready!();
    deep(
        "both-spines",
        TREE,
        "    let t: Tree = .Node(left(DEPTH, .Leaf), 7, right(DEPTH, .Leaf));\n    \
         let v = top(t);\n",
        "top ${v}",
        "top 7",
    );
}

/// **A tree nested through a list at every level**: a list of lists of
/// lists, as deep as the tree.
#[test]
fn a_tree_nested_through_lists_is_released() {
    unless_ready!();
    deep(
        "rose",
        "enum Rose {\n    Rose(Int, [Rose]),\n}\n\n\
         fn build(n: Int, acc: Rose): Rose {\n    \
         if (n == 0) { acc } else { build(n - 1, .Rose(n, [acc])) }\n}\n",
        "    let t = build(DEPTH, .Rose(0, []));\n    \
         let v = match (t) {\n        .Rose(v, _) => v,\n    };\n",
        "top ${v}",
        "top 1",
    );
}

/// **A list holding long cons lists.**
#[test]
fn a_list_of_long_cons_lists_is_released() {
    unless_ready!();
    deep(
        "list-of-cons",
        CONS,
        "    let xss = [build(DEPTH, .Nil), build(DEPTH, .Nil)];\n    let n = xss.length();\n",
        "count ${n}",
        "count 2",
    );
}

/// **Long cons lists are given back inside parallel steps**, on the stacks
/// the steps run on rather than the thread's own.
#[test]
fn long_cons_lists_are_released_inside_parallel_steps() {
    unless_ready!();
    deep(
        "tasks",
        &format!(
            "from \"core/list\" import * as list;\nfrom \"core/tasks\" import * as tasks;\n\
             from \"platform/effect\" import {{ Tasks }};\n\n{CONS}"
        ),
        "    let tctx = context { Allocator: host.alloc, Tasks: host.tasks };\n    \
         let ys = tasks.parallel(tctx, list.range(tctx, 0, 4), fn(c, i, x) => \
         head(build(DEPTH, .Nil)) + x);\n    let sum = ys.fold(fn(a, y) => a + y, 0);\n",
        "sum ${sum}",
        "sum 10",
    );
}

/// **A long cons list leaves a scope**, which copies it out of the scope's
/// arena.
#[test]
fn a_long_cons_list_is_copied_out_of_a_scope() {
    unless_ready!();
    deep(
        "copy",
        CONS,
        "    let xs = alloc.scoped(ctx, fn(s) => build(DEPTH, .Nil));\n    let first = head(xs);\n",
        "first ${first}",
        "first 1",
    );
}

/// **Two long cons lists compare equal.**
#[test]
fn long_cons_lists_compare_equal() {
    unless_ready!();
    deep(
        "equal",
        CONS,
        "    let a = build(DEPTH, .Nil);\n    let b = build(DEPTH, .Nil);\n    let same = a == b;\n",
        "equal ${same}",
        "equal true",
    );
}

/// **Two long cons lists are ordered.**
#[test]
fn long_cons_lists_are_ordered() {
    unless_ready!();
    deep(
        "ordered",
        CONS,
        "    let a = build(DEPTH, .Nil);\n    let b = build(DEPTH, .Nil);\n    let less = a < b;\n",
        "less ${less}",
        "less false",
    );
}

/// **A long cons list is a map key**, so it is hashed.
#[test]
fn a_long_cons_list_is_hashed_as_a_map_key() {
    unless_ready!();
    deep(
        "hash",
        CONS,
        "    let m = map.empty().insert(ctx, build(DEPTH, .Nil), 1);\n    let n = m.size;\n",
        "size ${n}",
        "size 1",
    );
}

/// The digits of every number from 1 to [`DEPTH`].
fn digits() -> usize {
    (1..=DEPTH).map(|n| n.to_string().len()).sum()
}

/// [`CONS`] with `ToJson` as well, and `core/json` imported.
fn cons_json() -> String {
    format!(
        "from \"core/json\" import * as json;\n\
         from \"core/json\" import {{ ToJson }};\n\n{CONS}\n\
         derive ToJson for ConsList;\n"
    )
}

/// **A long cons list is shown.** `.Cons(1, … .Nil)…)`: the digits of every
/// number, nine characters around each, and `.Nil`.
#[test]
fn a_long_cons_list_is_shown() {
    unless_ready!();
    deep(
        "show",
        CONS,
        "    let s = build(DEPTH, .Nil).show(ctx);\n    let n = s.length();\n",
        "length ${n}",
        &format!("length {}", digits() + 9 * DEPTH + 4),
    );
}

/// **A long cons list is shown in a string template.**
#[test]
fn a_long_cons_list_is_shown_in_a_template() {
    unless_ready!();
    deep(
        "template",
        &format!("from \"core/str\" import * as str;\n\n{CONS}"),
        "    let xs = build(DEPTH, .Nil);\n    let s = str.format(ctx, \"<${xs}>\");\n    let n = s.length();\n",
        "length ${n}",
        &format!("length {}", digits() + 9 * DEPTH + 6),
    );
}

/// **A long cons list becomes JSON text.** `{"Cons":[1,…"Nil"]}…`: twelve
/// characters around each number, and `"Nil"`.
#[test]
fn a_long_cons_list_is_written_as_json() {
    unless_ready!();
    deep(
        "json",
        &cons_json(),
        "    let s = json.stringify(ctx, build(DEPTH, .Nil).toJson(ctx));\n    \
         let n = s.length();\n",
        "length ${n}",
        &format!("length {}", digits() + 12 * DEPTH + 5),
    );
}

/// **A long cons list becomes JSON text with its keys sorted.**
#[test]
fn a_long_cons_list_is_written_as_sorted_json() {
    unless_ready!();
    deep(
        "json-sorted",
        &cons_json(),
        "    let s = json.stringifySorted(ctx, json.encode(ctx, build(DEPTH, .Nil)));\n    \
         let n = s.length();\n",
        "length ${n}",
        &format!("length {}", digits() + 12 * DEPTH + 5),
    );
}

/// **A long cons list becomes JSON text over several lines.** At an indent of
/// none, eighteen characters around each number: `{`, `"Cons": [`, `,` and
/// `]`, `}`, each with its newline.
#[test]
fn a_long_cons_list_is_written_as_laid_out_json() {
    unless_ready!();
    deep(
        "json-pretty",
        &cons_json(),
        "    let s = json.stringifyPretty(ctx, build(DEPTH, .Nil).toJson(ctx), 0);\n    \
         let n = s.length();\n",
        "length ${n}",
        &format!("length {}", digits() + 18 * DEPTH + 5),
    );
}
