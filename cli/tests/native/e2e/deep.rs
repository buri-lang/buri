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

/// A type whose `Show` is written by hand: its number, as a derive writes it.
const TAG: &str = "struct Tag {\n    n: Int,\n}\n\n\
                   impl Show for Tag {\n    fn show<C: Allocator>(self, ctx: C): Str {\n        \
                   self.n.show(ctx)\n    }\n}\n\n";

/// Recursive types whose derived `Show` reaches [`TAG`]'s: directly, through
/// a list, and through an `Option` field, each with its `build(n)`.
const TAGGED: &str = "enum Tags {\n    Nil,\n    Cons(Tag, Tags),\n}\n\n\
                      derive Show for Tags;\n\n\
                      fn tags(n: Int, acc: Tags): Tags {\n    \
                      if (n == 0) { acc } else { tags(n - 1, .Cons(Tag { n: n }, acc)) }\n}\n\n\
                      enum Bush {\n    Bush(Tag, [Bush]),\n}\n\n\
                      derive Show for Bush;\n\n\
                      fn bush(n: Int, acc: Bush): Bush {\n    \
                      if (n == 0) { acc } else { bush(n - 1, .Bush(Tag { n: n }, [acc])) }\n}\n\n\
                      struct Link {\n    tag: Tag,\n    next: Option<Link>,\n}\n\n\
                      derive Show for Link;\n\n\
                      fn links(n: Int, acc: Option<Link>): Option<Link> {\n    \
                      if (n == 0) { acc } else { links(n - 1, .Some(Link { tag: Tag { n: n }, next: acc })) }\n}\n\n\
                      struct Bag {\n    tags: [Tag],\n    pairs: [(Tag, Int)],\n}\n\n\
                      derive Show for Bag;\n";

/// How deep the values reaching a hand-written `Show` go. Each level is a
/// call on JavaScript, so this is deep rather than [`DEPTH`] deep;
/// `small_derives` counts what a level costs natively.
const TAGGED_DEPTH: usize = 5_000;

/// **Values reaching a hand-written `Show` are shown through it**, at every
/// level: two levels of each, written out.
#[test]
fn values_reaching_a_hand_written_show_are_shown_through_it() {
    unless_ready!();
    deep(
        "tagged",
        &format!("{TAG}{TAGGED}"),
        "    let a = tags(2, .Nil);\n    let b = bush(2, .Bush(Tag { n: 0 }, []));\n    \
         let c = links(2, .None);\n    \
         let d = Bag { tags: [Tag { n: 1 }, Tag { n: 2 }], pairs: [(Tag { n: 3 }, 4)] };\n    \
         let e = Bag { tags: [], pairs: [] };\n",
        "${a.show(ctx)} ${b.show(ctx)} ${c.show(ctx)} ${d.show(ctx)} ${e.show(ctx)}",
        ".Cons(1, .Cons(2, .Nil)) .Bush(1, [.Bush(2, [.Bush(0, [])])]) \
         .Some(Link { tag: 1, next: .Some(Link { tag: 2, next: .None }) }) \
         Bag { tags: [1, 2], pairs: [(3, 4)] } Bag { tags: [], pairs: [] }",
    );
}

/// **A long cons list reaching a hand-written `Show` is shown.**
#[test]
fn a_long_cons_list_reaching_a_hand_written_show_is_shown() {
    unless_ready!();
    deep(
        "tagged-cons",
        &format!("{TAG}{TAGGED}"),
        &format!("    let n = tags({TAGGED_DEPTH}, .Nil).show(ctx).length();\n"),
        "length ${n}",
        &format!("length {}", tagged_digits() + 9 * TAGGED_DEPTH + 4),
    );
}

/// **A tree nested through lists reaching a hand-written `Show` is shown.**
/// `.Bush(1, [… .Bush(0, [])])…`.
#[test]
fn a_deep_tree_through_lists_reaching_a_hand_written_show_is_shown() {
    unless_ready!();
    deep(
        "tagged-bush",
        &format!("{TAG}{TAGGED}"),
        &format!(
            "    let n = bush({TAGGED_DEPTH}, .Bush(Tag {{ n: 0 }}, [])).show(ctx).length();\n"
        ),
        "length ${n}",
        &format!("length {}", tagged_digits() + 11 * TAGGED_DEPTH + 12),
    );
}

/// **A long chain through `Option` fields reaching a hand-written `Show` is
/// shown.** `.Some(Link { tag: 1, next: … .None })…`.
#[test]
fn a_long_chain_reaching_a_hand_written_show_is_shown() {
    unless_ready!();
    deep(
        "tagged-links",
        &format!("{TAG}{TAGGED}"),
        &format!("    let n = links({TAGGED_DEPTH}, .None).show(ctx).length();\n"),
        "length ${n}",
        &format!("length {}", tagged_digits() + 29 * TAGGED_DEPTH + 5),
    );
}

/// **A long list of a type with a hand-written `Show` is shown.**
/// `Bag { tags: [1, …], pairs: [] }`.
#[test]
fn a_long_list_of_a_hand_written_show_is_shown() {
    unless_ready!();
    deep(
        "tagged-list",
        &format!("from \"core/list\" import * as list;\n{TAG}{TAGGED}"),
        "    let xs = list.range(ctx, 1, DEPTH + 1).map(ctx, fn(i) => Tag { n: i });\n    \
         let n = Bag { tags: xs, pairs: [] }.show(ctx).length();\n",
        "length ${n}",
        &format!("length {}", digits() + 2 * (DEPTH - 1) + 27),
    );
}

/// The digits of every number from 1 to [`TAGGED_DEPTH`].
fn tagged_digits() -> usize {
    (1..=TAGGED_DEPTH).map(|n| n.to_string().len()).sum()
}
