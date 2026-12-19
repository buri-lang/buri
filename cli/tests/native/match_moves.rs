//! A `match` on a value the function is done with: its arms keep some of what
//! it holds and let the rest go. What each arm answers, and that everything it
//! let go is released once, under the heap check, on JavaScript and on every
//! native backend this toolchain has built in; and what taking a value apart
//! costs against never having put it together.

use crate::collection_costs::per_op;
use std::path::Path;
use std::process::Command;

fn workspace(name: &str) -> crate::sweep::Owned {
    crate::sweep::owned("native-match-moves", name)
}

fn write(at: &Path, body: &str) {
    if let Some(dir) = at.parent() {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(at, body).unwrap();
}

/// `buri test //lib` on every backend, with `test` as the one test source.
/// Each run must pass all `blocks` of it.
pub(crate) fn passes(name: &str, test: &str, blocks: usize) {
    passes_with(name, PRELUDE, test, blocks);
}

/// [`passes`] with `prelude` in place of this file's own.
pub(crate) fn passes_with(name: &str, prelude: &str, test: &str, blocks: usize) {
    let repo = workspace(name);
    write(&repo.join("REPO.buri"), "");
    write(
        &repo.join("lib/BUILD.buri"),
        "library {\n    test {\n        sources: [\"test/t.buri\"]\n    }\n}\n",
    );
    write(
        &repo.join("lib/lib.buri"),
        "export fn unused(): Int {\n    0\n}\n",
    );
    write(&repo.join("lib/test/t.buri"), &format!("{prelude}{test}"));
    let mut modes = crate::e2e::build_modes();
    modes.push(("js", &["--output=js"]));
    for (backend, flags) in modes {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_buri"));
        cmd.current_dir(&repo)
            .arg("test")
            .args(flags)
            .arg("//lib")
            .arg("--force");
        let ran = crate::shared::ran_command(crate::shared::heap_checked(&mut cmd));
        let summary = format!("{blocks} passed, 0 failed");
        assert!(
            ran.status == 0 && ran.stdout.contains(&summary),
            "{backend}: status {}\n{}\n{}",
            ran.status,
            ran.stdout,
            ran.stderr
        );
    }
}

/// Every payload a heap `Str`, so a release too many frees one twice and a
/// release too few leaves one live at exit.
const PRELUDE: &str = r#"from "core/str" import * as str;
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };

enum Grown { Fit(Str), Split(Str, Str, Str) }

struct Pair { kept: Str, dropped: Str }

fn grow<C: Allocator>(ctx: C, n: Int): Grown {
    if (n % 2 == 0) {
        .Fit(str.format(ctx, "fit${n}"))
    } else {
        .Split(str.format(ctx, "l${n}"), str.format(ctx, "u${n}"), str.format(ctx, "r${n}"))
    }
}
"#;

/// An arm that keeps one payload and skips the others, by name and by `_`.
#[test]
fn an_arm_keeps_what_it_names_and_releases_the_rest() {
    let test = r#"
fn middle<C: Allocator>(ctx: C, n: Int): Str {
    let g = grow(ctx, n);
    match (g) {
        .Fit(one) => one,
        .Split(_, up, _) => up,
    }
}

fn outside<C: Allocator>(ctx: C, n: Int): Str {
    let g = grow(ctx, n);
    match (g) {
        .Fit(_one) => str.format(ctx, "none"),
        .Split(left, _up, right) => str.format(ctx, "${left}-${right}"),
    }
}

fn nothing<C: Allocator>(ctx: C, n: Int): Int {
    let g = grow(ctx, n);
    match (g) {
        .Fit(_) => 1,
        .Split(_, _, _) => 3,
    }
}

test "the payload an arm names" {
    let ctx = context { Allocator: alloc() };
    assert.equal(middle(ctx, 2), "fit2");
    assert.equal(middle(ctx, 3), "u3");
    assert.equal(outside(ctx, 2), "none");
    assert.equal(outside(ctx, 5), "l5-r5");
    assert.equal(nothing(ctx, 4) + nothing(ctx, 7), 4);
}
"#;
    passes("keeps", test, 1);
}

/// Payloads under payloads, a struct's fields, a tuple's places, a text
/// pattern, and the whole value under one name.
#[test]
fn nested_struct_tuple_and_text_patterns_take_a_value_apart() {
    let test = r#"
fn nested<C: Allocator>(ctx: C, n: Int): Str {
    let o: Option<Grown> = if (n > 0) { .Some(grow(ctx, n)) } else { .None };
    match (o) {
        .Some(.Split(left, _, right)) => str.format(ctx, "${right}${left}"),
        .Some(.Fit(one)) => one,
        .None => str.format(ctx, "empty"),
    }
}

fn kept<C: Allocator>(ctx: C, n: Int): Str {
    let p = Pair { kept: str.format(ctx, "k${n}"), dropped: str.format(ctx, "d${n}") };
    match (p) {
        Pair { kept, dropped: _ } => kept,
    }
}

fn second<C: Allocator>(ctx: C, n: Int): Str {
    let t = (str.format(ctx, "a${n}"), str.format(ctx, "b${n}"), n);
    match (t) {
        (_, b, 0) => b,
        (a, _, _) => a,
    }
}

fn spelled<C: Allocator>(ctx: C, n: Int): Str {
    let g = grow(ctx, n);
    match (g) {
        .Split(left, "u3", _) => left,
        .Split(_, up, _) => up,
        .Fit(one) => one,
    }
}

fn whole<C: Allocator>(ctx: C, n: Int): Grown {
    let g = grow(ctx, n);
    match (g) {
        all => all,
    }
}

test "every shape of pattern" {
    let ctx = context { Allocator: alloc() };
    assert.equal(nested(ctx, 3), "r3l3");
    assert.equal(nested(ctx, 2), "fit2");
    assert.equal(nested(ctx, 0), "empty");
    assert.equal(kept(ctx, 1), "k1");
    assert.equal(second(ctx, 0), "b0");
    assert.equal(second(ctx, 1), "a1");
    assert.equal(spelled(ctx, 3), "l3");
    assert.equal(spelled(ctx, 5), "u5");
    assert.equal(spelled(ctx, 6), "fit6");
    assert.equal(nothingOf(whole(ctx, 9)), "u9");
}

fn nothingOf(g: Grown): Str {
    match (g) {
        .Fit(one) => one,
        .Split(_, up, _) => up,
    }
}
"#;
    passes("shapes", test, 1);
}

/// A recursive enum boxes its own payload, an arm that reads the value it
/// took apart still has all of it, and an arm with a guard may not be the arm
/// that runs, on a local or on a value the match built whose every arm jumps.
#[test]
fn boxed_payloads_rereads_and_guards_keep_the_whole_value() {
    let test = r#"
enum Tree { Leaf(Str), Fork(Tree, Str) }

fn deep<C: Allocator>(ctx: C, n: Int, acc: Tree): Tree {
    if (n == 0) { acc } else { deep(ctx, n - 1, .Fork(acc, str.format(ctx, "f${n}"))) }
}

fn top(t: Tree): Str {
    match (t) {
        .Leaf(s) => s,
        .Fork(_, s) => s,
    }
}

fn bottom(t: Tree): Str {
    match (t) {
        .Leaf(s) => s,
        .Fork(under, _) => bottom(under),
    }
}

fn again<C: Allocator>(ctx: C, n: Int): Str {
    let g = grow(ctx, n);
    match (g) {
        .Fit(_one) => nameOf(ctx, g),
        .Split(left, _, _) => left,
    }
}

fn nameOf<C: Allocator>(ctx: C, g: Grown): Str {
    match (g) {
        .Fit(one) => str.format(ctx, "fit:${one}"),
        .Split(_, up, _) => str.format(ctx, "split:${up}"),
    }
}

fn guarded<C: Allocator>(ctx: C, n: Int): Str {
    let g = grow(ctx, n);
    match (g) {
        .Split(left, _, _) if left.length() > 2 => left,
        .Split(_, _, right) => right,
        .Fit(one) => one,
    }
}

fn longs(xs: [Str], at: Int, acc: Int): Int {
    if (at >= xs.length()) {
        acc
    } else {
        match (xs.get(at)) {
            .Some(x) if x.length() > 2 => longs(xs, at + 1, acc + 1),
            _ => longs(xs, at + 1, acc),
        }
    }
}

test "the parts a match keeps whole" {
    let ctx = context { Allocator: alloc() };
    assert.equal(top(deep(ctx, 3, .Leaf(str.format(ctx, "leaf")))), "f1");
    assert.equal(bottom(deep(ctx, 3, .Leaf(str.format(ctx, "leaf")))), "leaf");
    assert.equal(again(ctx, 2), "fit:fit2");
    assert.equal(again(ctx, 3), "l3");
    assert.equal(guarded(ctx, 3), "r3");
    assert.equal(guarded(ctx, 13), "l13");
    assert.equal(guarded(ctx, 4), "fit4");
    let words = [str.format(ctx, "ab"), str.format(ctx, "abc"), str.format(ctx, "abcd")];
    assert.equal(longs(words, 0, 0), 2);
}
"#;
    passes("whole", test, 1);
}

/// A recursive enum's children, each in a box of its own, named by an arm
/// that is done with the node: rebuilt around a new child, swapped, dropped
/// unread, under a payload of a payload, two trees matched as a pair, a tree
/// matched beside a number, a node too wide to fit in registers, and a node
/// something else still holds, which keeps its children.
#[test]
fn boxed_children_move_out_of_a_node_the_arm_is_done_with() {
    let test = r#"
enum Tree { Leaf, Node(Tree, Str, Tree) }

fn insert<C: Allocator>(ctx: C, t: Tree, k: Str): Tree {
    match (t) {
        .Leaf => .Node(.Leaf, k, .Leaf),
        .Node(l, v, r) => if (k < v) {
            .Node(insert(ctx, l, k), v, r)
        } else if (v < k) {
            .Node(l, v, insert(ctx, r, k))
        } else {
            .Node(l, k, r)
        },
    }
}

fn filled<C: Allocator>(ctx: C, n: Int, t: Tree): Tree {
    if (n == 0) { t } else { filled(ctx, n - 1, insert(ctx, t, str.format(ctx, "k${n * 7 % 11}"))) }
}

fn keys<C: Allocator>(ctx: C, t: Tree): Str {
    match (t) {
        .Leaf => str.format(ctx, ""),
        .Node(l, v, r) => str.format(ctx, "${keys(ctx, l)}${v},${keys(ctx, r)}"),
    }
}

fn mirror(t: Tree): Tree {
    match (t) {
        .Leaf => .Leaf,
        .Node(l, v, r) => .Node(mirror(r), v, mirror(l)),
    }
}

fn left(t: Tree): Tree {
    match (t) {
        .Leaf => .Leaf,
        .Node(l, _v, _r) => l,
    }
}

fn grand(t: Tree): Str {
    match (t) {
        .Node(.Node(_, v, _), _, _) => v,
        .Node(_, v, _) => v,
        .Leaf => "none",
    }
}

fn nth(t: Tree, k: Int): Str {
    match ((t, k)) {
        (.Node(_, v, _), 0) => v,
        (.Node(l, _, _), n) => nth(l, n - 1),
        (.Leaf, _) => "none",
    }
}

struct Q { a: Int, b: Int, c: Int, d: Int }

struct O { x: Q, y: Q }

struct S { x: O, y: O }

struct T { x: S, y: S }

fn q(n: Int): Q {
    Q { a: n, b: n * 2, c: n * 3, d: n * 4 }
}

fn spread(n: Int): T {
    let o = O { x: q(n), y: q(n + 1) };
    let s = S { x: o, y: o };
    T { x: s, y: s }
}

fn qs(v: Q): Int {
    v.a + v.b + v.c + v.d
}

fn ts(v: T): Int {
    qs(v.x.x.x) + qs(v.x.x.y) + qs(v.x.y.x) + qs(v.x.y.y) + qs(v.y.x.x) + qs(v.y.x.y) + qs(v.y.y.x) + qs(v.y.y.y)
}

enum Wide { Tip, Fork(Wide, T, Wide) }

fn widen(n: Int): Wide {
    if (n == 0) { .Tip } else { .Fork(widen(n - 1), spread(n), .Tip) }
}

fn bumped(w: Wide): Wide {
    match (w) {
        .Tip => .Tip,
        .Fork(l, v, r) => .Fork(bumped(l), v, .Fork(.Tip, v, r)),
    }
}

fn total(w: Wide): Int {
    match (w) {
        .Tip => 0,
        .Fork(l, v, r) => ts(v) + total(l) + total(r),
    }
}

fn both<C: Allocator>(ctx: C, a: Tree, b: Tree): Tree {
    match ((a, b)) {
        (.Node(l, v, _), .Node(_, w, r)) => .Node(l, str.format(ctx, "${v}${w}"), r),
        (x, .Leaf) => x,
        (_, y) => y,
    }
}

test "children moved out of their boxes" {
    let ctx = context { Allocator: alloc() };
    let t = filled(ctx, 12, .Leaf);
    assert.equal(keys(ctx, t), "k0,k1,k10,k2,k3,k4,k5,k6,k7,k8,k9,");
    let kept = t;
    assert.equal(keys(ctx, mirror(t)), "k9,k8,k7,k6,k5,k4,k3,k2,k10,k1,k0,");
    assert.equal(keys(ctx, insert(ctx, kept, str.format(ctx, "k55"))), "k0,k1,k10,k2,k3,k4,k5,k55,k6,k7,k8,k9,");
    assert.equal(keys(ctx, kept), "k0,k1,k10,k2,k3,k4,k5,k6,k7,k8,k9,");
    assert.equal(keys(ctx, left(filled(ctx, 5, .Leaf))), "k10,");
    assert.equal(grand(filled(ctx, 5, .Leaf)), "k10");
    assert.equal(grand(filled(ctx, 1, .Leaf)), "k7");
    assert.equal(grand(.Leaf), "none");
    let joined = both(ctx, filled(ctx, 3, .Leaf), filled(ctx, 4, .Leaf));
    assert.equal(keys(ctx, joined), "k10k6,k7,");
    assert.equal(keys(ctx, both(ctx, filled(ctx, 2, .Leaf), .Leaf)), "k3,k7,");
    assert.equal(keys(ctx, both(ctx, .Leaf, filled(ctx, 1, .Leaf))), "k7,");
    assert.equal(nth(filled(ctx, 12, .Leaf), 0), "k7");
    assert.equal(nth(filled(ctx, 12, .Leaf), 1), "k0");
    assert.equal(nth(filled(ctx, 12, .Leaf), 9), "none");
    assert.equal(total(widen(3)), 600);
    assert.equal(total(bumped(widen(3))), 1200);
}
"#;
    passes("boxed-children", test, 1);
}

/// A child's own children moved out under a pattern of its variant, and a
/// tuple of two values the function is done with, each element its own
/// scrutinee: taken apart, handed back whole by an arm that names it rather
/// than the pattern, read beside a pattern that names its parts, released
/// unread, and matched beside a number. Each tree is also matched while
/// something else still holds it, which keeps every part.
#[test]
fn nested_patterns_and_matched_pairs_move_children_out() {
    let test = r#"
enum Ex { Num(Int), Name(Str), Sum(Ex, Ex) }

fn sum(a: Ex, b: Ex): Ex {
    match ((a, b)) {
        (.Num(x), .Num(y)) => .Num(x + y),
        (.Num(0), _) => b,
        (_, .Num(0)) => a,
        (.Num(x), .Sum(.Num(y), r)) => sum(.Num(x + y), r),
        (.Sum(.Name(n), l), .Sum(.Sum(p, q), r)) => .Sum(.Name(n), .Sum(l, .Sum(p, .Sum(q, r)))),
        (.Sum(l, r), _) => sum(l, sum(r, b)),
        _ => .Sum(a, b),
    }
}

fn shown<C: Allocator>(ctx: C, e: Ex): Str {
    match (e) {
        .Num(n) => str.format(ctx, "${n}"),
        .Name(s) => s,
        .Sum(l, r) => str.format(ctx, "(${shown(ctx, l)}+${shown(ctx, r)})"),
    }
}

fn named<C: Allocator>(ctx: C, s: Str): Ex {
    .Name(str.format(ctx, "${s}"))
}

fn inner(e: Ex): Str {
    match (e) {
        .Sum(.Sum(.Name(s), _), _) => s,
        .Sum(.Name(s), .Num(_)) => s,
        _ => "none",
    }
}

fn beside(e: Ex, n: Int): Ex {
    match ((e, n)) {
        (.Sum(.Num(x), r), 0) => .Sum(r, .Num(x)),
        (.Sum(l, _), 1) => l,
        (other, _) => other,
    }
}

fn reread<C: Allocator>(ctx: C, a: Ex, b: Ex): Str {
    match ((a, b)) {
        (.Sum(l, _), .Name(s)) => str.format(ctx, "${s}:${shown(ctx, l)}:${shown(ctx, a)}"),
        (_, other) => shown(ctx, other),
    }
}

test "nested patterns and matched pairs" {
    let ctx = context { Allocator: alloc() };
    assert.equal(shown(ctx, sum(.Num(1), .Num(2))), "3");
    assert.equal(shown(ctx, sum(.Num(0), named(ctx, "x"))), "x");
    assert.equal(shown(ctx, sum(named(ctx, "y"), .Num(0))), "y");
    assert.equal(shown(ctx, sum(.Num(2), .Sum(.Num(3), named(ctx, "z")))), "(5+z)");
    let left: Ex = .Sum(named(ctx, "a"), named(ctx, "b"));
    let right: Ex = .Sum(.Sum(named(ctx, "c"), named(ctx, "d")), named(ctx, "e"));
    assert.equal(shown(ctx, sum(left, right)), "(a+(b+(c+(d+e))))");
    let kept: Ex = .Sum(.Sum(named(ctx, "f"), .Num(4)), named(ctx, "g"));
    assert.equal(shown(ctx, sum(kept, named(ctx, "h"))), "(f+(4+(g+h)))");
    assert.equal(shown(ctx, kept), "((f+4)+g)");
    assert.equal(inner(kept), "f");
    assert.equal(inner(.Sum(named(ctx, "i"), .Num(1))), "i");
    assert.equal(inner(.Sum(.Num(1), .Num(1))), "none");
    assert.equal(shown(ctx, beside(.Sum(.Num(7), named(ctx, "j")), 0)), "(j+7)");
    assert.equal(shown(ctx, beside(kept, 1)), "(f+4)");
    assert.equal(shown(ctx, beside(kept, 2)), "((f+4)+g)");
    assert.equal(reread(ctx, kept, named(ctx, "k")), "k:(f+4):((f+4)+g)");
    assert.equal(reread(ctx, .Num(1), named(ctx, "m")), "m");
}
"#;
    passes("nested-pairs", test, 1);
}

/// Pairs that can't be split into two scrutinees, and pairs whose payloads
/// sit unboxed in their variants: a pair borrowed from a value read later, one read again after the
/// match, one value matched against itself, a pair beside a number read off
/// one of them, a pair built by the match, and two text payloads.
#[test]
fn pairs_answer_the_same_however_they_are_held() {
    let test = r#"
enum Ex { Num(Int), Name(Str), Sum(Ex, Ex) }

fn named<C: Allocator>(ctx: C, s: Str): Ex {
    .Name(str.format(ctx, "${s}"))
}

fn count(e: Ex): Int {
    match (e) {
        .Sum(l, r) => count(l) + count(r),
        _ => 1,
    }
}

fn peek(w: Ex): Int {
    let n = match (w) {
        .Sum(a, b) => match ((a, b)) {
            (.Num(x), .Num(y)) => x + y,
            (.Sum(_, _), .Name(_)) => 10,
            _ => 0,
        },
        _ => 0,
    };
    n + count(w)
}

fn after(a: Ex, b: Ex): Ex {
    let n = match ((a, b)) {
        (.Num(x), .Name(_)) => x,
        _ => 0,
    };
    .Sum(a, .Num(n))
}

fn twice<C: Allocator>(ctx: C, s: Str): Int {
    let a = named(ctx, s);
    match ((a, a)) {
        (.Name(x), .Name(y)) => x.length() + y.length(),
        _ => 0,
    }
}

fn sized<C: Allocator>(ctx: C, s: Str): Int {
    let e: Ex = .Sum(named(ctx, s), named(ctx, s));
    match ((e, count(e))) {
        (.Sum(.Name(x), _), n) => x.length() + n,
        _ => 0,
    }
}

fn one(e: Ex): Ex {
    .Sum(e, .Num(1))
}

fn built<C: Allocator>(ctx: C, s: Str): Str {
    match ((one(named(ctx, s)), named(ctx, s))) {
        (.Sum(.Name(x), _), .Name(y)) => str.format(ctx, "${x}${y}"),
        _ => "none",
    }
}

fn texts<C: Allocator>(ctx: C, n: Int): Str {
    let g = grow(ctx, n);
    let h = grow(ctx, n + 1);
    match ((g, h)) {
        (.Fit(s), .Split(l, _, r)) => str.format(ctx, "${s}${l}${r}"),
        (.Split(l, _, _), .Fit(s)) => str.format(ctx, "${l}${s}"),
        _ => "none",
    }
}

test "pairs however they are held" {
    let ctx = context { Allocator: alloc() };
    assert.equal(peek(.Sum(.Num(1), .Num(2))), 5);
    assert.equal(peek(.Sum(.Sum(.Num(1), .Num(2)), named(ctx, "a"))), 13);
    assert.equal(count(after(.Num(4), named(ctx, "b"))), 2);
    assert.equal(count(after(named(ctx, "c"), named(ctx, "d"))), 2);
    assert.equal(twice(ctx, "abc"), 6);
    assert.equal(sized(ctx, "xy"), 4);
    assert.equal(built(ctx, "q"), "qq");
    assert.equal(texts(ctx, 2), "fit2l3r3");
    assert.equal(texts(ctx, 1), "l1fit2");
}
"#;
    passes("pairs-held", test, 1);
}

/// A sum folded into the number at its left, as a symbolic simplifier does:
/// `folded` adds 1 to `.Add(.Val(n), x)` each step, and `zero` adds 0, which
/// answers its right argument unchanged.
const SUMS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

enum E { Val(Int), Var(Str), Add(E, E) }

fn add(a: E, b: E): E {
  match ((a, b)) {
    (.Val(x), .Val(y)) => .Val(x + y),
    (.Val(0), _) => b,
    (_, .Val(0)) => a,
    (.Val(x), .Add(.Val(y), r)) => add(.Val(x + y), r),
    _ => .Add(a, b),
  }
}

fn folded(e: E, k: Int): E {
  if (k == 0) { e } else { folded(add(.Val(1), e), k - 1) }
}

fn zero(e: E, k: Int): E {
  if (k == 0) { e } else { zero(add(.Val(0), e), k - 1) }
}

fn first(e: E): Int {
  match (e) {
    .Add(.Val(n), _) => n,
    _ => -1,
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let k = args[1].andThen(fn(s) => s.toInt()).withDefault(0);
  let mode = args.first().withDefault("none");
  let start: E = .Add(.Val(0), .Var("x".repeat(ctx, 3)));
  let answer = if (mode == "folded") {
    first(folded(start, k))
  } else if (mode == "zero") {
    first(zero(start, k)) + k
  } else {
    0
  };
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// The most instructions a step of adding zero may cost.
const ZERO_STEP: u64 = 65;

/// **A sum folded into its left number reuses the blocks it took apart, on
/// LLVM, and adding zero takes no count.** The match is on a pair of the two
/// arguments, and one arm names a variant inside a boxed child. The pair took
/// a count on each argument and released it after the arms: adding zero cost
/// 89 instructions a step on LLVM and 117 on the copy-and-patch backend.
/// Each element is now a scrutinee of its own, and the step is 46 and 55,
/// under [`ZERO_STEP`] with room for the machine's noise. Each fold
/// allocated the two boxes of the new sum and freed the old two. The block
/// count is exact, so that bound needs no headroom. The copy-and-patch
/// backend still frees the old boxes and allocates new ones.
#[test]
fn a_sum_folded_through_a_matched_pair_reuses_its_blocks() {
    const STEPS: u64 = 200_000;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("sums", SUMS);
        let steps = STEPS.to_string();
        let args = [steps.as_str()];
        let want = format!("{STEPS}\n");
        let (folded, blocks) = per_op(backend, &binary, "folded", &args, STEPS, &want);
        let (zero, _) = per_op(backend, &binary, "zero", &args, STEPS, &want);
        eprintln!(
            "{backend}: folded {folded:?} ({blocks} blocks), zero {zero:?} instructions a step"
        );
        if backend == "llvm" && blocks > 0 {
            failures.push(format!("{backend}: {blocks} blocks for {STEPS} folds"));
        }
        if let Some(zero) = zero.filter(|z| *z > ZERO_STEP) {
            failures.push(format!(
                "{backend}: adding zero is {zero} instructions a step, over {ZERO_STEP}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Two payloads swapped through a tail call, `ops` times, against the same two
/// carried as arguments: a value built only to be taken apart again.
const SWAPS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

enum Pair { Two(Str, Str), Gone }

fn swapped(p: Pair, k: Int, acc: Int): Int {
  match (p) {
    .Two(a, b) => if (k == 0) { acc } else {
      let n = a.length();
      swapped(.Two(b, a), k - 1, acc + n)
    },
    .Gone => acc,
  }
}

fn carried(a: Str, b: Str, k: Int, acc: Int): Int {
  if (k == 0) { acc } else { carried(b, a, k - 1, acc + a.length()) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let ops = args[1].andThen(fn(s) => s.toInt()).withDefault(0);
  let a = "ab".repeat(ctx, 3);
  let b = "cd".repeat(ctx, 2);
  let mode = args.first().withDefault("none");
  let answer = if (mode == "swapped") {
    swapped(.Two(a, b), ops, 0)
  } else if (mode == "carried") {
    carried(a, b, ops, 0)
  } else {
    0
  };
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// **Taking apart a value the function is done with costs about what never
/// building it does.** Each arm took a count on every payload it named and
/// then released the whole value, which released the payloads again: two
/// retains and a release walk a step, for counts that end where they began:
/// 172 instructions a step against 97 on the copy-and-patch backend, and 46
/// against 11 on LLVM. Moving the payloads out instead is 109 and 13.
#[test]
fn taking_apart_a_dying_value_costs_about_what_carrying_its_parts_does() {
    const STEPS: u64 = 1_000_000;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("swaps", SWAPS);
        let steps = STEPS.to_string();
        let args = [steps.as_str()];
        let want = format!("{}\n", STEPS * 5);
        let (swapped, _) = per_op(backend, &binary, "swapped", &args, STEPS, &want);
        let (carried, _) = per_op(backend, &binary, "carried", &args, STEPS, &want);
        eprintln!("{backend}: swapped {swapped:?}, carried {carried:?} instructions a step");
        let (Some(swapped), Some(carried)) = (swapped, carried) else {
            continue;
        };
        if swapped * 10 > carried * 15 + 20 {
            failures.push(format!(
                "{backend}: a step through a value taken apart is {swapped} instructions \
                 against {carried} for carrying its parts"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A tree of [`TREE_DEPTH`] built once, then bumped as many times as the
/// argument says: each bump takes apart every node on the leftmost path and
/// builds it again with its value one higher. `built` bumps it none.
const BUMPS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

enum Tree { Leaf, Node(Tree, Int, Tree) }

fn build(d: Int, v: Int): Tree {
  if (d == 0) { .Leaf } else { .Node(build(d - 1, v * 2), v, build(d - 1, v * 2 + 1)) }
}

fn bump(t: Tree): Tree {
  match (t) {
    .Leaf => .Leaf,
    .Node(l, v, r) => .Node(bump(l), v + 1, r),
  }
}

fn bumped(t: Tree, k: Int): Tree {
  if (k == 0) { t } else { bumped(bump(t), k - 1) }
}

fn first(t: Tree): Int {
  match (t) {
    .Leaf => 0,
    .Node(.Leaf, v, _) => v,
    .Node(l, _, _) => first(l),
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let k = args[1].andThen(fn(s) => s.toInt()).withDefault(0);
  let mode = args.first().withDefault("none");
  let answer = if (mode == "bump") {
    first(bumped(build(DEPTH, 1), k))
  } else if (mode == "built") {
    first(bumped(build(DEPTH, 1), 0)) + k
  } else {
    0
  };
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// The depth of [`BUMPS`]'s tree.
const TREE_DEPTH: u32 = 12;

/// **A node rebuilt in the arm that took it apart costs no block, on
/// LLVM.** Each node boxes its two children, so a bump allocated two blocks
/// a node on the path and freed the old two; the old boxes are unique, so
/// the new node is built in them. Leaves cost no block either way. The count
/// is exact, so the bound needs no headroom: an eighth of a block a node.
/// The copy-and-patch backend still frees the old boxes and allocates new
/// ones.
#[test]
fn a_node_rebuilt_from_its_own_parts_reuses_their_blocks() {
    const BUMPS_RUN: u64 = 1000;
    let path = u64::from(TREE_DEPTH);
    let program = BUMPS.replace("DEPTH", &TREE_DEPTH.to_string());
    // The value of the deepest node on the leftmost path, bumped each time.
    let want = format!("{}\n", (1u64 << (TREE_DEPTH - 1)) + BUMPS_RUN);
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("bumps", &program);
        let k = BUMPS_RUN.to_string();
        let (_, bumps) = per_op(backend, &binary, "bump", &[&k], 1, &want);
        let (_, built) = per_op(backend, &binary, "built", &[&k], 1, &want);
        let each = bumps.saturating_sub(built) * 8 / (BUMPS_RUN * path);
        eprintln!("{backend}: {bumps} blocks bumped, {built} built");
        if backend == "llvm" && each > 0 {
            failures.push(format!(
                "{backend}: {} blocks for {BUMPS_RUN} bumps of a {path}-node path",
                bumps.saturating_sub(built)
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A `match` on a value it built: a call's answer, a tuple, a branch's value
/// and an element read. Arms that keep parts of it, arms that bind nothing,
/// arms that leave early through `?`, and an array pattern, which keeps the
/// whole value.
#[test]
fn a_value_the_match_built_is_taken_apart_by_its_arms() {
    let test = r#"
fn pair<C: Allocator>(ctx: C, n: Int): (Str, Str) {
    (str.format(ctx, "a${n}"), str.format(ctx, "b${n}"))
}

fn swapped<C: Allocator>(ctx: C, n: Int): Str {
    match (pair(ctx, n)) {
        (a, b) => str.format(ctx, "${b}${a}"),
    }
}

fn kind<C: Allocator>(ctx: C, n: Int): Int {
    match (grow(ctx, n)) {
        .Fit(_) => 1,
        .Split(_, up, _) => up.length(),
    }
}

fn chosen<C: Allocator>(ctx: C, n: Int): Str {
    match (if (n > 2) { grow(ctx, n) } else { .Fit(str.format(ctx, "small")) }) {
        .Fit(one) => one,
        .Split(left, _, right) => str.format(ctx, "${left}${right}"),
    }
}

fn paired<C: Allocator>(ctx: C, xs: [Str], at: Int, acc: [(Int, Str)]): [(Int, Str)] {
    match (xs.get(at)) {
        .None => acc,
        .Some(x) => paired(ctx, xs, at + 1, acc.push(ctx, (at, x))),
    }
}

fn limit<C: Allocator>(ctx: C, n: Int): Result<Int, Str> {
    if (n > 5) { .Err(str.format(ctx, "big")) } else { .Ok(1) }
}

fn checked<C: Allocator>(ctx: C, n: Int): Result<Str, Str> {
    match (pair(ctx, n)) {
        (a, b) => {
            let k = limit(ctx, n)?;
            .Ok(str.format(ctx, "${a}${k}${b}"))
        },
    }
}

fn ends<C: Allocator>(ctx: C, n: Int): Str {
    match ([str.format(ctx, "x${n}"), str.format(ctx, "y${n}")]) {
        [first, ..] => first,
        [] => str.format(ctx, "none"),
    }
}

fn five<C: Allocator>(ctx: C, n: Int): (Str, Str, Str, Str, Str) {
    (str.format(ctx, "a${n}"), str.format(ctx, "b"), str.format(ctx, "c"), str.format(ctx, "d"), str.format(ctx, "e"))
}

fn widths<C: Allocator>(ctx: C, n: Int, acc: Int): Int {
    if (n == 0) {
        acc
    } else {
        match (five(ctx, n)) {
            (a, b, c, d, e) => widths(ctx, n - 1, acc + a.length() + b.length() + c.length() + d.length() + e.length()),
        }
    }
}

test "every arm of a match on a value it built" {
    let ctx = context { Allocator: alloc() };
    assert.equal(swapped(ctx, 1), "b1a1");
    assert.equal(kind(ctx, 2) + kind(ctx, 3), 3);
    assert.equal(chosen(ctx, 1), "small");
    assert.equal(chosen(ctx, 3), "l3r3");
    assert.equal(chosen(ctx, 4), "fit4");
    let words = [str.format(ctx, "p"), str.format(ctx, "q")];
    let got = paired(ctx, words, 0, []);
    assert.equal(got.length(), 2);
    assert.equal(got[1].map(fn(p) => p.1).withDefault(""), "q");
    assert.equal(checked(ctx, 2), .Ok("a21b2"));
    assert.equal(checked(ctx, 6), .Err("big"));
    assert.equal(ends(ctx, 7), "x7");
    assert.equal(widths(ctx, 3, 0), 18);
}
"#;
    passes("built", test, 1);
}

/// A loop whose every arm calls it again, matching on a field of a value it
/// holds: one arm hands the value on, the other only reads it. A value taken
/// out of a list's first element and one the loop built itself.
#[test]
fn a_loop_matching_on_a_field_hands_the_value_on_once() {
    let test = r#"
enum Mark { Held(Str), Passed(Str) }

struct Letter { to: Int, mark: Mark }

struct Post { queue: [Letter], seen: [Str] }

fn letter<C: Allocator>(ctx: C, n: Int): Letter {
    let mark: Mark = if (n % 2 == 0) {
        .Held(str.format(ctx, "h${n}"))
    } else {
        .Passed(str.format(ctx, "p${n}"))
    };
    Letter { to: n, mark }
}

fn read<C: Allocator>(ctx: C, post: Post, l: Letter): Post {
    let text = match (l.mark) {
        .Held(s) => s,
        .Passed(s) => s,
    };
    Post { ..post, seen: post.seen.push(ctx, text) }
}

fn sorted<C: Allocator>(ctx: C, post: Post, held: [Letter]): (Post, [Letter]) {
    match (post.queue.splitFirst(ctx)) {
        .None => (post, held),
        .Some((l, rest)) => {
            let popped = Post { ..post, queue: rest };
            match (l.mark) {
                .Held(_) => sorted(ctx, popped, held.push(ctx, l)),
                _ => sorted(ctx, read(ctx, popped, l), held),
            }
        },
    }
}

fn copied<C: Allocator>(ctx: C, post: Post, held: [Letter]): (Post, [Letter]) {
    match (post.queue.splitFirst(ctx)) {
        .None => (post, held),
        .Some((first, rest)) => {
            let l = Letter { to: first.to, mark: first.mark };
            let popped = Post { ..post, queue: rest };
            match (l.mark) {
                .Held(_) => copied(ctx, popped, held.push(ctx, l)),
                _ => copied(ctx, read(ctx, popped, l), held),
            }
        },
    }
}

fn tos<C: Allocator>(ctx: C, ls: [Letter]): [Int] {
    ls.map(ctx, fn(l: Letter) => l.to)
}

test "each letter is read or held, once" {
    let ctx = context { Allocator: alloc() };
    let letters = [letter(ctx, 1), letter(ctx, 2), letter(ctx, 3), letter(ctx, 4), letter(ctx, 5)];
    let (post, held) = sorted(ctx, Post { queue: letters, seen: [] }, []);
    assert.equal(post.seen, ["p1", "p3", "p5"]);
    assert.equal(tos(ctx, held), [2, 4]);
    let (again, kept) = copied(ctx, Post { queue: held, seen: [] }, []);
    assert.equal(again.seen, []);
    assert.equal(tos(ctx, kept), [2, 4]);
    let others = [letter(ctx, 7), letter(ctx, 8), letter(ctx, 9)];
    let (more, back) = copied(ctx, Post { queue: others, seen: post.seen }, []);
    assert.equal(more.seen, ["p1", "p3", "p5", "p7", "p9"]);
    assert.equal(tos(ctx, back), [8]);
}
"#;
    passes("handed-on", test, 1);
}

/// The last element of a list of one shared `Str`, carried through the walk,
/// against the same walk carrying what it started with. Each mode walks the
/// same 1,000-element list as many times as its argument says, so the setup
/// both runs share is small next to the walks.
///
/// The `Option` each step matches on is one `element` builds and hands back.
/// `xs.get(at)` itself lends the element, as `xs[at]` does, so a match on it
/// builds nothing, and `element` is called from both walks so that it stays
/// a call.
const LASTS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn element(xs: [Str], at: Int): Option<Str> {
    if (at < 0) { .None } else { xs.get(at) }
}

fn last(xs: [Str], at: Int, seen: Str): Str {
    match (element(xs, at)) {
        .None => seen,
        .Some(x) => last(xs, at + 1, x),
    }
}

fn skipped(xs: [Str], at: Int, seen: Str): Str {
    match (element(xs, at)) {
        .None => seen,
        .Some(_) => skipped(xs, at + 1, seen),
    }
}

fn lasts(xs: [Str], k: Int, total: Int): Int {
    if (k == 0) { total } else { lasts(xs, k - 1, total + last(xs, 0, "").length()) }
}

fn skippeds(xs: [Str], k: Int, total: Int): Int {
    if (k == 0) { total } else { skippeds(xs, k - 1, total + skipped(xs, 0, "abc").length()) }
}

fn filled<C: Allocator>(ctx: C, x: Str, k: Int, acc: [Str]): [Str] {
    if (k == 0) { acc } else { filled(ctx, x, k - 1, acc.push(ctx, x)) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let walks = args[1].andThen(fn(s) => s.toInt()).withDefault(0);
  let mode = args.first().withDefault("none");
  let xs = filled(ctx, "ab".repeat(ctx, 2), 1000, []);
  let answer = if (mode == "last") {
    lasts(xs, walks, 0)
  } else if (mode == "skipped") {
    skippeds(xs, walks, 0)
  } else {
    0
  };
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// **Keeping part of a value the match built costs no extra count.** Each
/// element `last` kept took a count of its own and the `Option` it came in
/// was released after the arm, a retain and a release a step more than
/// `skipped`, which keeps nothing: 112 instructions against 75 on the
/// copy-and-patch backend. Taken apart, `last` is 78. LLVM is 26 against 22
/// either way. Since `get` lends, the walks match on what `element` builds,
/// and they are 90 against 87.
///
/// Since `element` lends what it finds too, `skipped` takes no count at all,
/// 49 instructions on the copy-and-patch backend and none on LLVM, which
/// drops the walk. `last` still takes the one count keeping an element needs,
/// so it is held under what `skipped` cost before: 75 against 85, and 32
/// against 39.
#[test]
fn keeping_part_of_a_value_the_match_built_costs_no_extra_count() {
    // Steps are the elements walked: 500 walks of 1,000.
    const WALKS: u64 = 500;
    const STEPS: u64 = WALKS * 1000;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("lasts", LASTS);
        let walks = WALKS.to_string();
        let args = [walks.as_str()];
        let (last, _) = per_op(
            backend,
            &binary,
            "last",
            &args,
            STEPS,
            &format!("{}\n", WALKS * 4),
        );
        let (skipped, _) = per_op(
            backend,
            &binary,
            "skipped",
            &args,
            STEPS,
            &format!("{}\n", WALKS * 3),
        );
        eprintln!("{backend}: last {last:?}, skipped {skipped:?} instructions a step");
        let (Some(last), Some(skipped)) = (last, skipped) else {
            continue;
        };
        let (most_last, most_skipped) = if backend == "llvm" {
            (39, 10)
        } else {
            (85, 55)
        };
        if last > most_last {
            failures.push(format!(
                "{backend}: keeping an element is {last} instructions a step, over {most_last}"
            ));
        }
        if skipped > most_skipped {
            failures.push(format!(
                "{backend}: keeping none is {skipped} instructions a step, over {most_skipped}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A match on a value an `if` chose: made in both branches, passed in from
/// outside in one, the same variant from both, and matched again or handed
/// on whole by an arm. Each arm answers what the value holds, and every text
/// is released once.
#[test]
fn a_match_on_a_value_an_if_chose_takes_the_arm_it_holds() {
    let test = r#"
fn passed<C: Allocator>(ctx: C, o: Option<Str>, c: Bool): Str {
    let r = if (c) { Option.Some(str.format(ctx, "made")) } else { o };
    match (r) {
        .Some(s) => s,
        .None => "none",
    }
}

fn same<C: Allocator>(ctx: C, c: Bool): Str {
    let r = if (c) { Option.Some(str.format(ctx, "left")) } else { .Some(str.format(ctx, "right")) };
    match (r) {
        .Some(s) => s,
        .None => "none",
    }
}

fn whole<C: Allocator>(ctx: C, c: Bool): Option<Str> {
    let r = if (c) { Option.Some(str.format(ctx, "kept")) } else { .None };
    match (r) {
        .Some(_) => r,
        .None => .Some("empty"),
    }
}

fn counted<C: Allocator>(ctx: C, c: Bool): Int {
    let r = if (c) { Option.Some(str.format(ctx, "four")) } else { .None };
    match (r) {
        .Some(_) => size(r),
        .None => 0,
    }
}

fn size(o: Option<Str>): Int {
    o.map(fn(s) => s.length()).withDefault(-1)
}

fn chosen<C: Allocator>(ctx: C, c: Bool): Str {
    let r = if (c) { Option.Some(str.format(ctx, "x${c}")) } else { .None };
    match (r) {
        .Some(s) => str.format(ctx, "${s}${s.length()}"),
        .None => "none",
    }
}

fn guarded<C: Allocator>(ctx: C, c: Bool, n: Int): Str {
    let r = if (c) { Option.Some(str.format(ctx, "g${n}")) } else { .None };
    match (r) {
        .Some(s) if n > 0 => s,
        .Some(s) => str.format(ctx, "${s}!"),
        .None => "none",
    }
}

test "a value passed in" {
    let ctx = context { Allocator: alloc() };
    assert.equal(passed(ctx, .Some(str.format(ctx, "given")), false), "given");
    assert.equal(passed(ctx, .None, false), "none");
    assert.equal(passed(ctx, .Some(str.format(ctx, "given")), true), "made");
}

test "the same variant from both branches" {
    let ctx = context { Allocator: alloc() };
    assert.equal(same(ctx, true), "left");
    assert.equal(same(ctx, false), "right");
}

test "an arm hands the value on" {
    let ctx = context { Allocator: alloc() };
    assert.equal(whole(ctx, true), .Some("kept"));
    assert.equal(whole(ctx, false), .Some("empty"));
    assert.equal(counted(ctx, true), 4);
    assert.equal(counted(ctx, false), 0);
}

test "an arm reads the payload" {
    let ctx = context { Allocator: alloc() };
    assert.equal(chosen(ctx, true), "xtrue5");
    assert.equal(chosen(ctx, false), "none");
    assert.equal(guarded(ctx, true, 1), "g1");
    assert.equal(guarded(ctx, true, 0), "g0!");
    assert.equal(guarded(ctx, false, 1), "none");
}
"#;
    passes("joined-matches", test, 4);
}

/// A tree a loop unwraps down to its leaf, from a tree alone and from a
/// tuple of a tree and a text. `main` takes the depth and prints both
/// leaves.
const UNWRAPS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

enum Tree { Leaf(Str), Node(Tree) }

fn tree<C: Allocator>(ctx: C, depth: Int): Tree {
  if (depth == 0) { .Leaf(str.fromInt(ctx, depth)) } else { .Node(tree(ctx, depth - 1)) }
}

fn leaf(t: Tree): Str {
  match (t) {
    .Node(t) => leaf(t),
    .Leaf(x) => x,
  }
}

fn paired<C: Allocator>(ctx: C, pair: (Tree, Str)): Str {
  match (pair) {
    (.Node(t), s) => paired(ctx, (t, s)),
    (.Leaf(x), s) => x.concat(ctx, s),
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let depth = env.arguments(ctx).first().andThen(fn(a) => a.toInt()).withDefault(0);
  let alone = leaf(tree(ctx, depth));
  let beside = paired(ctx, (tree(ctx, depth), str.fromInt(ctx, depth + 1)));
  io.println(ctx, alone.concat(ctx, "/").concat(ctx, beside)).mapErr(fn(_e) => "stdout")
}
"#;

/// **A loop that unwraps a tree frees every node it took apart, on every
/// backend.** The loop returns from a block it reaches before the arm that
/// takes a node apart, at every depth, under the heap check.
#[test]
fn a_loop_that_unwraps_a_tree_frees_every_node_it_took_apart() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("unwraps", UNWRAPS);
        for depth in [0, 1, 2, 5] {
            let ran = crate::shared::ran_command(crate::shared::heap_checked(
                std::process::Command::new(&binary).arg(depth.to_string()),
            ));
            assert_eq!(ran.status, 0, "{backend} {depth}: {}", ran.stderr);
            assert_eq!(
                ran.stdout,
                format!("0/0{}\n", depth + 1),
                "{backend} {depth}"
            );
        }
    }
}
