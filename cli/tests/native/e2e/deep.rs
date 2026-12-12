//! **Deep values**: recursive values a hundred thousand levels deep, built,
//! used and given back, natively under the heap check and on JavaScript.
//!
//! Each row's value is deeper than any stack holds one frame per level of,
//! so a walk over it that recursed once per level would stop the program
//! with `abort: stack exhausted`.

use super::ready;
use super::shapes::prints_built_in;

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
    prints_built_in(
        &[("debug", &[])],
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
/// a list, through an `Option` field and on both sides of a tree, each with
/// its `build(n)`.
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
                      derive Show for Bag;\n\n\
                      enum Pine {\n    Twig,\n    Fork(Pine, Tag, Pine),\n}\n\n\
                      derive Show for Pine;\n\n\
                      fn pine(n: Int, acc: Pine): Pine {\n    \
                      if (n == 0) { acc } else { pine(n - 1, .Fork(acc, Tag { n: n }, .Twig)) }\n}\n";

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
         let e = Bag { tags: [], pairs: [] };\n    let f = pine(2, .Twig);\n",
        "${a.show(ctx)} ${b.show(ctx)} ${c.show(ctx)} ${d.show(ctx)} ${e.show(ctx)} ${f.show(ctx)}",
        ".Cons(1, .Cons(2, .Nil)) .Bush(1, [.Bush(2, [.Bush(0, [])])]) \
         .Some(Link { tag: 1, next: .Some(Link { tag: 2, next: .None }) }) \
         Bag { tags: [1, 2], pairs: [(3, 4)] } Bag { tags: [], pairs: [] } \
         .Fork(.Fork(.Twig, 2, .Twig), 1, .Twig)",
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

/// **A long cons list is read back from JSON.**
#[test]
fn a_long_cons_list_is_read_back_from_json() {
    unless_ready!();
    deep(
        "json-decode",
        &format!(
            "from \"core/json\" import * as json;\n\
             from \"core/json\" import {{ DecodeError, FromJson, ToJson }};\n\n{CONS}\n\
             derive ToJson, FromJson for ConsList;\n"
        ),
        "    let back: Result<ConsList, DecodeError> = json.decode(ctx, json.encode(ctx, build(DEPTH, .Nil)));\n    \
         let first = match (back) {\n        .Ok(xs) => head(xs),\n        .Err(_) => 0 - 1,\n    };\n",
        "first ${first}",
        "first 1",
    );
}

/// A chain of structs, each holding the next in an `Option` field, with
/// every derive: `build(n, .None)` is `n` deep.
const CHAIN: &str = "struct Node {\n    v: Int,\n    next: Option<Node>,\n}\n\n\
                     derive Equal, Ordered, Hash, Show, ToJson, FromJson for Node;\n\n\
                     fn build(n: Int, acc: Option<Node>): Option<Node> {\n    \
                     if (n == 0) { acc } else { build(n - 1, .Some(Node { v: n, next: acc })) }\n}\n\n\
                     fn head(xs: Option<Node>): Int {\n    \
                     match (xs) {\n        .None => 0,\n        .Some(n) => n.v,\n    }\n}\n";

/// A tree nested through a list at every level, with every derive:
/// `build(n, .Rose(0, []))` is `n` deep.
const ROSE: &str = "enum Rose {\n    Rose(Int, [Rose]),\n}\n\n\
                    derive Equal, Ordered, Hash, Show, ToJson, FromJson for Rose;\n\n\
                    fn build(n: Int, acc: Rose): Rose {\n    \
                    if (n == 0) { acc } else { build(n - 1, .Rose(n, [acc])) }\n}\n\n\
                    fn head(t: Rose): Int {\n    \
                    match (t) {\n        .Rose(v, _) => v,\n    }\n}\n";

/// A cons list of a type whose `Equal`, `Ordered`, `Hash` and `Show` are
/// written by hand, with every derive: `build(n, .Nil)` is `n` deep.
const TAGS: &str = "struct Tag {\n    n: Int,\n}\n\n\
                    impl Show for Tag {\n    fn show<C: Allocator>(self, ctx: C): Str {\n        \"#\"\n    }\n}\n\n\
                    impl Equal for Tag {\n    fn equal(self, other: Tag): Bool {\n        self.n == other.n\n    }\n}\n\n\
                    impl Ordered for Tag {\n    fn compare(self, other: Tag): Order {\n        self.n.compare(other.n)\n    }\n}\n\n\
                    impl Hash for Tag {\n    fn hash(self): U64 {\n        self.n.hash()\n    }\n}\n\n\
                    enum Tags {\n    Nil,\n    Cons(Tag, Tags),\n}\n\n\
                    derive Equal, Ordered, Hash, Show for Tags;\n\n\
                    fn build(n: Int, acc: Tags): Tags {\n    \
                    if (n == 0) { acc } else { build(n - 1, .Cons(Tag { n: n }, acc)) }\n}\n\n\
                    fn head(xs: Tags): Int {\n    \
                    match (xs) {\n        .Nil => 0,\n        .Cons(t, _) => t.n,\n    }\n}\n";

/// `core/json` imported, then `decls`.
fn with_json(decls: &str) -> String {
    format!(
        "from \"core/json\" import * as json;\n\
         from \"core/json\" import {{ DecodeError, FromJson, Json, ToJson }};\n\
         from \"core/order\" import {{ Order }};\n\n{decls}"
    )
}

/// The rendering of `n` levels, each `open` and its number and `between`,
/// closed by `close`, around `innermost`.
fn nested(n: usize, open: &str, between: &str, innermost: &str, close: &str) -> usize {
    digits() + n * (open.len() + between.len() + close.len()) + innermost.len()
}

/// A shape, its value at [`DEPTH`] as `build(…)`, and the empty value its
/// `build` starts from.
const SHAPES: &[(&str, &str, &str)] = &[
    ("chain", CHAIN, ".None"),
    ("rose", ROSE, ".Rose(0, [])"),
    ("tags", TAGS, ".Nil"),
];

fn shape(name: &str) -> (String, String) {
    let (_, decls, empty) = SHAPES.iter().find(|(n, _, _)| *n == name).expect("a shape");
    (with_json(decls), format!("build(DEPTH, {empty})"))
}

/// Runs `body` over shape `name` built twice, as `a` and `b`.
fn twice(test: &str, name: &str, body: &str, shown: &str, expected: &str) {
    let (decls, value) = shape(name);
    deep(
        &format!("{test}-{name}"),
        &decls,
        &format!("    let a = {value};\n    let b = {value};\n{body}"),
        shown,
        expected,
    );
}

/// **A long chain through `Option` fields compares equal.**
#[test]
fn long_chains_compare_equal() {
    unless_ready!();
    twice(
        "equal",
        "chain",
        "    let same = a == b;\n",
        "equal ${same}",
        "equal true",
    );
}

/// **A tree nested through lists compares equal.**
#[test]
fn deep_trees_through_lists_compare_equal() {
    unless_ready!();
    twice(
        "equal",
        "rose",
        "    let same = a == b;\n",
        "equal ${same}",
        "equal true",
    );
}

/// **A long cons list of a type with its own `Equal` compares equal.**
#[test]
fn long_lists_of_hand_written_equality_compare_equal() {
    unless_ready!();
    twice(
        "equal",
        "tags",
        "    let same = a == b;\n",
        "equal ${same}",
        "equal true",
    );
}

/// **A long chain through `Option` fields is ordered.**
#[test]
fn long_chains_are_ordered() {
    unless_ready!();
    twice(
        "ordered",
        "chain",
        "    let less = a < b;\n",
        "less ${less}",
        "less false",
    );
}

/// **A tree nested through lists is ordered.**
#[test]
fn deep_trees_through_lists_are_ordered() {
    unless_ready!();
    twice(
        "ordered",
        "rose",
        "    let less = a < b;\n",
        "less ${less}",
        "less false",
    );
}

/// **A long cons list of a type with its own `Ordered` is ordered.**
#[test]
fn long_lists_of_hand_written_order_are_ordered() {
    unless_ready!();
    twice(
        "ordered",
        "tags",
        "    let less = a < b;\n",
        "less ${less}",
        "less false",
    );
}

/// Hashes shape `name` as a map key, twice over the same key.
fn hashed(name: &str) {
    twice(
        "hash",
        name,
        "    let m = map.empty().insert(ctx, a, 1).insert(ctx, b, 2);\n    let n = m.size;\n",
        "size ${n}",
        "size 1",
    );
}

/// **A long chain through `Option` fields is a map key.**
#[test]
fn a_long_chain_is_hashed_as_a_map_key() {
    unless_ready!();
    hashed("chain");
}

/// **A tree nested through lists is a map key.**
#[test]
fn a_deep_tree_through_lists_is_hashed_as_a_map_key() {
    unless_ready!();
    hashed("rose");
}

/// **A long cons list of a type with its own `Hash` is a map key.**
#[test]
fn a_long_list_of_hand_written_hashes_is_a_map_key() {
    unless_ready!();
    hashed("tags");
}

/// **Values holding themselves beside a type with its own `Hash` are map
/// keys**, with the part that holds itself before that type's part or
/// before a plain one.
#[test]
fn values_holding_themselves_beside_a_hand_written_hash_are_map_keys() {
    unless_ready!();
    let (decls, _) = shape("tags");
    deep(
        "hash-rope",
        &format!(
            "{decls}\nenum Rope {{\n    End,\n    Tie(Rope, Tag),\n    Knot(Tag, Rope, Int),\n}}\n\n\
             derive Equal, Hash for Rope;\n"
        ),
        "    let a = Rope.Tie(.Knot(Tag { n: 1 }, .End, 2), Tag { n: 3 });\n    \
         let b = Rope.Tie(.Knot(Tag { n: 1 }, .End, 2), Tag { n: 3 });\n    \
         let c = Rope.Tie(.End, Tag { n: 3 });\n    \
         let m = map.empty().insert(ctx, a, 1).insert(ctx, b, 2).insert(ctx, c, 3);\n",
        "size ${m.size}",
        "size 2",
    );
}

/// Shows shape `name`, which is `expected` characters long.
fn shown_shape(name: &str, expected: usize) {
    twice(
        "show",
        name,
        "    let n = a.show(ctx).length();\n",
        "length ${n}",
        &format!("length {expected}"),
    );
}

/// **A long chain through `Option` fields is shown.**
/// `.Some(Node { v: 1, next: … .None })…`.
#[test]
fn a_long_chain_is_shown() {
    unless_ready!();
    shown_shape(
        "chain",
        nested(DEPTH, ".Some(Node { v: ", ", next: ", ".None", " })"),
    );
}

/// **A tree nested through lists is shown.** `.Rose(1, [… .Rose(0, [])])…`.
#[test]
fn a_deep_tree_through_lists_is_shown() {
    unless_ready!();
    shown_shape("rose", nested(DEPTH, ".Rose(", ", [", ".Rose(0, [])", "])"));
}

/// **A long cons list of a type with its own `Show` is shown through it.**
/// `.Cons(#, … .Nil)…`: no number is shown.
#[test]
fn a_long_list_of_hand_written_shows_is_shown() {
    unless_ready!();
    shown_shape("tags", DEPTH * ".Cons(#, )".len() + ".Nil".len());
}

/// **A long list of a type with its own `Show` is shown through it.**
#[test]
fn a_long_flat_list_of_hand_written_shows_is_shown() {
    unless_ready!();
    let (decls, _) = shape("tags");
    deep(
        "show-flat-tags",
        &format!(
            "from \"core/list\" import * as list;\n{decls}\n\
             struct Many {{\n    tags: [Tag],\n}}\n\nderive Show for Many;\n"
        ),
        "    let xs = list.range(ctx, 0, DEPTH).map(ctx, fn(i) => Tag { n: i });\n    \
         let n = Many { tags: xs }.show(ctx).length();\n",
        "length ${n}",
        &format!(
            "length {}",
            "Many { tags: [".len() + DEPTH * "#, ".len() - ", ".len() + "] }".len()
        ),
    );
}

/// Writes shape `name` as JSON text, which is `expected` characters long.
fn written(name: &str, expected: usize) {
    twice(
        "json",
        name,
        "    let n = json.stringify(ctx, a.toJson(ctx)).length();\n",
        "length ${n}",
        &format!("length {expected}"),
    );
}

/// **A long chain through `Option` fields becomes JSON text.**
/// `{"v":1,"next":… null}…`.
#[test]
fn a_long_chain_is_written_as_json() {
    unless_ready!();
    written("chain", nested(DEPTH, "{\"v\":", ",\"next\":", "null", "}"));
}

/// **A tree nested through lists becomes JSON text.**
/// `{"Rose":[1,[… {"Rose":[0,[]]}]]}…`.
#[test]
fn a_deep_tree_through_lists_is_written_as_json() {
    unless_ready!();
    written(
        "rose",
        nested(DEPTH, "{\"Rose\":[", ",[", "{\"Rose\":[0,[]]}", "]]}"),
    );
}

/// Reads shape `name` back from its own JSON.
fn read_back(name: &str, ty: &str) {
    twice(
        "decode",
        name,
        &format!(
            "    let back: Result<{ty}, DecodeError> = json.decode(ctx, json.encode(ctx, a));\n    \
             let first = match (back) {{\n        .Ok(xs) => head(xs),\n        .Err(_) => 0 - 1,\n    }};\n"
        ),
        "first ${first}",
        "first 1",
    );
}

/// **A long chain through `Option` fields is read back from JSON.**
#[test]
fn a_long_chain_is_read_back_from_json() {
    unless_ready!();
    read_back("chain", "Option<Node>");
}

/// **A tree nested through lists is read back from JSON.**
#[test]
fn a_deep_tree_through_lists_is_read_back_from_json() {
    unless_ready!();
    read_back("rose", "Rose");
}

/// **A value that holds itself fails decoding at its first failing field**,
/// in order and outermost first: a field before the next level fails before
/// anything inside it, and one after it fails only once everything inside
/// decodes. That holds through `Option`s, lists and tuples, and through
/// another type. Values holding such a type, in an `Option` field or a list,
/// are written as JSON too.
#[test]
fn a_value_that_holds_itself_fails_decoding_at_its_first_failing_field() {
    unless_ready!();
    let expected: &str = ".Ok(Link { a: 1, next: .Some(Link { a: 2, next: .None, b: 3 }), b: 4 })\n\
         .Err(.WrongType { path: \"$.next.next.a\", wanted: \"an integer from -9223372036854775808 to 9223372036854775807\", found: \"a string\" })\n\
         .Err(.WrongType { path: \"$.next.a\", wanted: \"an integer from -9223372036854775808 to 9223372036854775807\", found: \"a string\" })\n\
         .Err(.WrongType { path: \"$.a\", wanted: \"an integer from -9223372036854775808 to 9223372036854775807\", found: \"a string\" })\n\
         .Err(.WrongType { path: \"$.next.b\", wanted: \"an integer from -9223372036854775808 to 9223372036854775807\", found: \"a string\" })\n\
         .Err(.Missing { path: \"$.next.next\" })\n\
         .Err(.WrongType { path: \"$.next.next\", wanted: \"an object\", found: \"an array\" })\n\
         .Err(.Missing { path: \"$.a\" })\n\
         .Ok(.Node(1, [.Leaf, .Node(2, [], (\"s\", .Leaf))], (\"t\", .Leaf)))\n\
         .Err(.UnknownVariant { path: \"$.Node[2][1].Node[2][1]\", tag: \"Oak\" })\n\
         .Err(.WrongType { path: \"$.Node[2][0]\", wanted: \"a string\", found: \"a number\" })\n\
         .Err(.UnknownVariant { path: \"$.Node[1][0]\", tag: \"Oak\" })\n\
         .Err(.UnknownVariant { path: \"$.Node[1][0].Node[2][1]\", tag: \"Oak\" })\n\
         .Err(.WrongType { path: \"$.Node[2][1].Node[2]\", wanted: \"an array of length 2\", found: \"an array\" })\n\
         .Err(.WrongType { path: \"$.Node[2][1].Node\", wanted: \"an array of length 3\", found: \"an array\" })\n\
         .Err(.WrongType { path: \"$.Node[2][1]\", wanted: \"an object with one member, naming the variant\", found: \"an object\" })\n\
         .Ok(Pair(true, .Some(.Some(Pair(false, .Some(.None))))))\n\
         .Err(.WrongType { path: \"$[1][0][1][0][0]\", wanted: \"a boolean\", found: \"a number\" })\n\
         .Err(.WrongType { path: \"$[1]\", wanted: \"an array of length 1\", found: \"an array\" })\n\
         .Ok(Outer { n: 1, inner: Inner { back: .Some(Outer { n: 2, inner: Inner { back: .None } }) } })\n\
         .Err(.WrongType { path: \"$.inner.back.n\", wanted: \"an integer from -9223372036854775808 to 9223372036854775807\", found: \"a string\" })\n\
         {\"link\":{\"a\":1,\"next\":{\"a\":2,\"next\":null,\"b\":3},\"b\":4}}\n\
         {\"trees\":[\"Leaf\",{\"Node\":[1,[\"Leaf\"],[\"s\",\"Leaf\"]]}]}\n\
         [true,[[false,[null]]]]\n\
         [true,[null]]\n";
    let expected: Vec<String> = expected.lines().map(str::to_string).collect();
    prints_built_in(
        &[("debug", &[])],
        "e2e-deep-decode-order",
        r#"
from "core/io" import * as io;
from "core/json" import * as json;
from "core/json" import { DecodeError, FromJson, Json, ToJson };
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout };

derive FromJson, ToJson, Show for Link;
struct Link {
    a: Int,
    next: Option<Link>,
    b: Int,
}

derive FromJson, ToJson, Show for Tree;
enum Tree {
    Leaf,
    Node(Int, [Tree], (Str, Tree)),
}

derive FromJson, ToJson, Show for Pair;
struct Pair(Bool, Option<Option<Pair>>);

derive FromJson, Show for Outer;
struct Outer {
    n: Int,
    inner: Inner,
}

derive FromJson, Show for Inner;
struct Inner {
    back: Option<Outer>,
}

derive ToJson for Holder;
struct Holder {
    link: Option<Link>,
}

derive ToJson for Forest;
struct Forest {
    trees: [Tree],
}

fn doc<C: Allocator>(ctx: C, text: Str): Json {
    json.parse(ctx, text).withDefault(Json.Null)
}

fn link<C: Allocator + Stdout>(ctx: C, text: Str): () {
    let r: Result<Link, DecodeError> = json.decode(ctx, doc(ctx, text));
    io.println(ctx, "${r.show(ctx)}").ignore()
}

fn tree<C: Allocator + Stdout>(ctx: C, text: Str): () {
    let r: Result<Tree, DecodeError> = json.decode(ctx, doc(ctx, text));
    io.println(ctx, "${r.show(ctx)}").ignore()
}

fn pair<C: Allocator + Stdout>(ctx: C, text: Str): () {
    let r: Result<Pair, DecodeError> = json.decode(ctx, doc(ctx, text));
    io.println(ctx, "${r.show(ctx)}").ignore()
}

fn outer<C: Allocator + Stdout>(ctx: C, text: Str): () {
    let r: Result<Outer, DecodeError> = json.decode(ctx, doc(ctx, text));
    io.println(ctx, "${r.show(ctx)}").ignore()
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
    };
    let _ = link(ctx, "{\"a\":1,\"next\":{\"a\":2,\"next\":null,\"b\":3},\"b\":4}");
    let _ = link(ctx, "{\"a\":1,\"next\":{\"a\":2,\"next\":{\"a\":\"x\",\"next\":null,\"b\":0},\"b\":0},\"b\":0}");
    let _ = link(ctx, "{\"a\":1,\"next\":{\"a\":\"x\",\"next\":null,\"b\":0},\"b\":\"y\"}");
    let _ = link(ctx, "{\"a\":\"z\",\"next\":{\"a\":\"x\",\"next\":null,\"b\":0},\"b\":0}");
    let _ = link(ctx, "{\"a\":1,\"next\":{\"a\":2,\"next\":null,\"b\":\"x\"},\"b\":\"y\"}");
    let _ = link(ctx, "{\"a\":1,\"next\":{\"a\":2,\"b\":0},\"b\":0}");
    let _ = link(ctx, "{\"a\":1,\"next\":{\"a\":2,\"next\":[],\"b\":0},\"b\":0}");
    let _ = link(ctx, "{\"next\":{\"a\":\"x\",\"next\":null,\"b\":0},\"b\":0}");
    let _ = tree(ctx, "{\"Node\":[1,[\"Leaf\",{\"Node\":[2,[],[\"s\",\"Leaf\"]]}],[\"t\",\"Leaf\"]]}");
    let _ = tree(ctx, "{\"Node\":[1,[],[\"s\",{\"Node\":[2,[],[\"t\",\"Oak\"]]}]]}");
    let _ = tree(ctx, "{\"Node\":[1,[],[5,{\"Node\":[2,[],[\"t\",\"Oak\"]]}]]}");
    let _ = tree(ctx, "{\"Node\":[1,[\"Oak\",{\"Node\":[2,[],[\"t\",\"Oak\"]]}],[\"s\",\"Leaf\"]]}");
    let _ = tree(ctx, "{\"Node\":[1,[{\"Node\":[2,[],[\"t\",\"Oak\"]]}],[\"s\",\"Leaf\"]]}");
    let _ = tree(ctx, "{\"Node\":[1,[],[\"s\",{\"Node\":[2,[],[\"t\"]]}]]}");
    let _ = tree(ctx, "{\"Node\":[1,[],[\"s\",{\"Node\":[2,[]]}]]}");
    let _ = tree(ctx, "{\"Node\":[1,[],[\"s\",{\"Node\":[2,[],[\"t\",\"Leaf\"]],\"x\":0}]]}");
    let _ = pair(ctx, "[true,[[false,[null]]]]");
    let _ = pair(ctx, "[true,[[false,[[1,null]]]]]");
    let _ = pair(ctx, "[true,[[false,[[1,null]]],2]]");
    let _ = outer(ctx, "{\"n\":1,\"inner\":{\"back\":{\"n\":2,\"inner\":{\"back\":null}}}}");
    let _ = outer(ctx, "{\"n\":1,\"inner\":{\"back\":{\"n\":\"x\",\"inner\":{\"back\":null}}}}");
    let held = Holder { link: .Some(Link { a: 1, next: .Some(Link { a: 2, next: .None, b: 3 }), b: 4 }) };
    let _ = io.println(ctx, json.stringify(ctx, held.toJson(ctx))).ignore();
    let forest = Forest { trees: [.Leaf, .Node(1, [.Leaf], ("s", .Leaf))] };
    let _ = io.println(ctx, json.stringify(ctx, forest.toJson(ctx))).ignore();
    let _ = io.println(ctx, json.stringify(ctx, Pair(true, .Some(.Some(Pair(false, .Some(.None))))).toJson(ctx))).ignore();
    let _ = io.println(ctx, json.stringify(ctx, Pair(true, .Some(.None)).toJson(ctx))).ignore();
    .Ok(())
}
"#,
        &expected,
    );
}

/// `n` levels of `Json` arrays, each holding the next, around `null`.
const JSON_NEST: &str = "fn nest(n: Int, acc: Json): Json {\n    \
                         if (n == 0) { acc } else { nest(n - 1, .Array([acc])) }\n}\n";

/// **Deep `Json` values compare equal.**
#[test]
fn deep_json_values_compare_equal() {
    unless_ready!();
    deep(
        "json-equal",
        &with_json(JSON_NEST),
        "    let same = nest(DEPTH, .Null) == nest(DEPTH, .Null);\n",
        "equal ${same}",
        "equal true",
    );
}

/// **A deep `Json` value is shown.** `.Array([… .Null])…`.
#[test]
fn a_deep_json_value_is_shown() {
    unless_ready!();
    deep(
        "json-show",
        &with_json(JSON_NEST),
        "    let n = nest(DEPTH, .Null).show(ctx).length();\n",
        "length ${n}",
        &format!("length {}", DEPTH * ".Array([])".len() + ".Null".len()),
    );
}

/// **A deep `Json` value becomes JSON text.** `[[…null…]]`.
#[test]
fn a_deep_json_value_is_written() {
    unless_ready!();
    deep(
        "json-nest-text",
        &with_json(JSON_NEST),
        "    let n = json.stringify(ctx, nest(DEPTH, .Null)).length();\n",
        "length ${n}",
        &format!("length {}", DEPTH * 2 + 4),
    );
}
