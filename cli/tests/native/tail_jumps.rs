//! A tail-recursive function that returns a value on one path and calls
//! itself on others, with the calls in more than one branch. The value
//! returned on the path that falls through still has to be released by
//! whoever matched it.
//!
//! Each run is a real `buri test` over a repository, under the heap check, on
//! JavaScript and on every native backend this toolchain has built in.

use std::path::Path;
use std::process::Command;

fn workspace(name: &str) -> crate::sweep::Owned {
    crate::sweep::owned("native-tail-jumps", name)
}

fn write(at: &Path, body: &str) {
    if let Some(dir) = at.parent() {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(at, body).unwrap();
}

/// `buri test //lib` on every backend, with `test` as the one test source.
/// Each run must pass all `blocks` of it.
fn passes(name: &str, test: &str, blocks: usize) {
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
    write(&repo.join("lib/test/t.buri"), &format!("{PRELUDE}{test}"));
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

/// `next(ctx, n)` fails on a multiple of three and answers `"line${n}"`
/// otherwise, which is the file read of the issue without a file.
const PRELUDE: &str = r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemRead };
from "core/path" import * as path;
from "core/path" import { Path };
from "core/str" import * as str;
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };
from "platform/effect/testing" import { fs as files };

fn next<C: Allocator>(ctx: C, n: Int): Result<Str, Str> {
    if (n % 3 == 0) { .Err(str.format(ctx, "e${n}")) } else { .Ok(str.format(ctx, "line${n}")) }
}
"#;

/// The issue's shape: an `if` in the `.Ok` arm, and both arms calling again.
#[test]
fn a_value_returned_beside_calls_in_two_arms_is_released() {
    let test = r#"
fn untilReady<C: Allocator>(ctx: C, n: Int): Str {
    match (next(ctx, n)) {
        .Ok(text) => if (n >= 5) { text } else { untilReady(ctx, n + 1) },
        .Err(_e) => untilReady(ctx, n + 1),
    }
}

test "the first ready line, past a failure and a line too early" {
    let ctx = context { Allocator: alloc() };
    assert.equal(untilReady(ctx, 1), "line5");
    assert.equal(untilReady(ctx, 5), "line5");
}
"#;
    passes("issue", test, 1);
}

/// The issue verbatim, through a file system.
#[test]
fn a_file_read_until_it_is_ready_is_released() {
    let test = r#"
fn untilReady<C: Allocator + FileSystemRead>(ctx: C, ready: Path): Str {
    match (fs.readText(ctx, ready)) {
        .Ok(text) => if (text.endsWith("\n")) { text } else { untilReady(ctx, ready) },
        .Err(_e) => untilReady(ctx, ready),
    }
}

test "a ready file is read once" {
    let ctx = context { Allocator: alloc(), FileSystemRead: files().files([("ready", "up\n")]) };
    assert.equal(untilReady(ctx, path.of(ctx, "ready")), "up\n");
}
"#;
    passes("file", test, 1);
}

/// One more `if` between the arm and the value.
#[test]
fn a_value_under_nested_ifs_is_released() {
    let test = r#"
fn untilReady<C: Allocator>(ctx: C, n: Int): Str {
    match (next(ctx, n)) {
        .Ok(text) => if (n >= 4) {
            if (n % 2 == 1) { text } else { untilReady(ctx, n + 1) }
        } else {
            untilReady(ctx, n + 1)
        },
        .Err(_e) => untilReady(ctx, n + 1),
    }
}

fn firstOdd<C: Allocator>(ctx: C, n: Int): Str {
    if (n >= 4) {
        match (next(ctx, n)) {
            .Ok(text) => if (n % 2 == 1) { text } else { firstOdd(ctx, n + 1) },
            .Err(_e) => firstOdd(ctx, n + 1),
        }
    } else {
        firstOdd(ctx, n + 1)
    }
}

test "the first odd line from four" {
    let ctx = context { Allocator: alloc() };
    assert.equal(untilReady(ctx, 1), "line5");
    assert.equal(firstOdd(ctx, 1), "line5");
}
"#;
    passes("nested", test, 1);
}

/// A call as the right operand of `||` is a tail call too, and the left
/// operand's answer falls through.
#[test]
fn a_call_behind_an_or_beside_another_arm_releases_the_scrutinee() {
    let test = r#"
fn anyFive<C: Allocator>(ctx: C, n: Int): Bool {
    match (next(ctx, n)) {
        .Ok(text) => text == "line5" || (n < 9 && anyFive(ctx, n + 1)),
        .Err(_e) => anyFive(ctx, n + 1),
    }
}

test "a line five is found and a line ten is not" {
    let ctx = context { Allocator: alloc() };
    assert.equal(anyFive(ctx, 1), true);
    assert.equal(anyFive(ctx, 7), false);
}
"#;
    passes("or", test, 1);
}

/// Three arms, two of them calling, and a list rather than a string.
#[test]
fn a_list_returned_beside_calls_in_two_of_three_arms_is_released() {
    let test = r#"
enum Step {
    Done([Int]),
    Skip(Str),
    Again([Int]),
}

fn step<C: Allocator>(ctx: C, n: Int): Step {
    if (n >= 6) {
        .Done([n, n + 1])
    } else if (n % 2 == 0) {
        .Skip(str.format(ctx, "skip${n}"))
    } else {
        .Again([n])
    }
}

fn run<C: Allocator>(ctx: C, n: Int): [Int] {
    match (step(ctx, n)) {
        .Done(xs) => if (xs.length() > 1) { xs } else { run(ctx, n + 1) },
        .Skip(_s) => run(ctx, n + 1),
        .Again(_xs) => run(ctx, n + 1),
    }
}

test "the first list of two" {
    let ctx = context { Allocator: alloc() };
    assert.equal(run(ctx, 1), [6, 7]);
}
"#;
    passes("list", test, 1);
}

/// Two functions calling each other, merged into one loop.
#[test]
fn a_value_returned_beside_calls_between_two_functions_is_released() {
    let test = r#"
fn ping<C: Allocator>(ctx: C, n: Int): Str {
    match (next(ctx, n)) {
        .Ok(text) => if (n >= 5) { text } else { pong(ctx, n + 1) },
        .Err(_e) => pong(ctx, n + 1),
    }
}

fn pong<C: Allocator>(ctx: C, n: Int): Str {
    match (next(ctx, n)) {
        .Ok(text) => if (n >= 5) { text } else { ping(ctx, n + 1) },
        .Err(_e) => ping(ctx, n + 1),
    }
}

test "the first ready line, from either side" {
    let ctx = context { Allocator: alloc() };
    assert.equal(ping(ctx, 1), "line5");
    assert.equal(pong(ctx, 1), "line5");
}
"#;
    passes("mutual", test, 1);
}

/// A tree whose labels are long enough to live on the heap, three levels
/// deep, for the descents below. None of them hands back the node it was
/// given, so each only reads it.
const TREE: &str = r#"
struct Node {
    label: Str,
    kids: [Node],
}

fn grow<C: Allocator>(ctx: C, depth: Int, at: Int): Node {
    let label = str.format(ctx, "a label long enough for the heap ${depth}.${at}");
    if (depth == 0) {
        Node { label: label, kids: [] }
    } else {
        Node { label: label, kids: [grow(ctx, depth - 1, 0), grow(ctx, depth - 1, 1)] }
    }
}
"#;

/// A descent that hands each step a piece of the node it was given: the
/// tree it walks is the caller's, and it is whole afterwards.
#[test]
fn a_descent_into_pieces_of_its_argument_leaves_the_tree_whole() {
    let test = format!(
        "{TREE}{}",
        r#"
fn reaches(n: Node, path: [Int], at: Int, label: Str): Bool {
    match (path[at]) {
        .None => n.label == label,
        .Some(i) => match (n.kids[i]) {
            .Some(child) => reaches(child, path, at + 1, label),
            .None => n.label == label,
        },
    }
}

test "the label at the end of a path, twice, then the root" {
    let ctx = context { Allocator: alloc() };
    let tree = grow(ctx, 3, 0);
    assert.isTrue(reaches(tree, [1, 0, 1], 0, "a label long enough for the heap 0.1"));
    assert.isTrue(reaches(tree, [1, 0, 1], 0, "a label long enough for the heap 0.1"));
    assert.isTrue(reaches(tree, [0, 5], 0, "a label long enough for the heap 2.0"));
    assert.isFalse(reaches(tree, [0, 0], 0, "a label long enough for the heap 2.0"));
    assert.equal(tree.label, "a label long enough for the heap 3.0");
}
"#
    );
    passes("descent", &test, 1);
}

/// The same descent, keeping each node it passes as well as stepping into
/// it, and a piece of a piece.
#[test]
fn a_descent_that_keeps_what_it_steps_into_leaves_the_tree_whole() {
    let test = format!(
        "{TREE}{}",
        r#"
fn trail<C: Allocator>(ctx: C, n: Node, acc: [Node]): [Node] {
    match (n.kids[1]) {
        .Some(child) => trail(ctx, child, acc.push(ctx, child)),
        .None => acc,
    }
}

fn leftmost(n: Node): [Node] {
    match (n.kids[0]) {
        .Some(child) => if (child.kids.isEmpty()) { [child] } else { leftmost(child) },
        .None => [],
    }
}

fn grandchild(n: Node, label: Str): Bool {
    match (n.kids[0]) {
        .Some(child) => match (child.kids[1]) {
            .Some(g) => grandchild(g, label),
            .None => child.label == label,
        },
        .None => n.label == label,
    }
}

test "every node down the right side, the leftmost leaf, and every other one down the left" {
    let ctx = context { Allocator: alloc() };
    let tree = grow(ctx, 3, 0);
    let kept = trail(ctx, tree, []);
    assert.equal(kept.length(), 3);
    assert.equal(kept[2].map(fn(k) => k.label), .Some("a label long enough for the heap 0.1"));
    assert.equal(leftmost(tree).map(ctx, fn(k) => k.label), ["a label long enough for the heap 0.0"]);
    assert.isTrue(grandchild(tree, "a label long enough for the heap 0.0"));
    assert.equal(tree.label, "a label long enough for the heap 3.0");
}
"#
    );
    passes("kept", &test, 1);
}

/// A descent split between two functions, each stepping into a piece of
/// what the other handed it.
#[test]
fn a_descent_between_two_functions_leaves_the_tree_whole() {
    let test = format!(
        "{TREE}{}",
        r#"
fn right(n: Node, label: Str): Bool {
    match (n.kids[1]) {
        .Some(child) => left(child, label),
        .None => n.label == label,
    }
}

fn left(n: Node, label: Str): Bool {
    match (n.kids[0]) {
        .Some(child) => right(child, label),
        .None => n.label == label,
    }
}

test "a zigzag from either side" {
    let ctx = context { Allocator: alloc() };
    let tree = grow(ctx, 3, 0);
    assert.isTrue(right(tree, "a label long enough for the heap 0.1"));
    assert.isTrue(left(tree, "a label long enough for the heap 0.0"));
    assert.equal(tree.label, "a label long enough for the heap 3.0");
}
"#
    );
    passes("zigzag", &test, 1);
}

/// A descent into a piece of something the iteration built rather than of
/// what it was given: the piece outlives the iteration that built it.
#[test]
fn a_descent_into_a_piece_of_what_it_built_keeps_the_piece() {
    let test = format!(
        "{TREE}{}",
        r#"
fn regrow<C: Allocator>(ctx: C, n: Node, depth: Int, label: Str): Bool {
    if (depth == 0) {
        n.label == label
    } else {
        let fresh = grow(ctx, depth, 7);
        match (fresh.kids[1]) {
            .Some(child) => regrow(ctx, child, depth - 1, label),
            .None => n.label == label,
        }
    }
}

test "the label of the last tree grown" {
    let ctx = context { Allocator: alloc() };
    let tree = grow(ctx, 3, 0);
    assert.isTrue(regrow(ctx, tree, 2, "a label long enough for the heap 0.1"));
    assert.equal(tree.label, "a label long enough for the heap 3.0");
}
"#
    );
    passes("built", &test, 1);
}

/// A tail call handing itself its own argument wrapped in a variant of the
/// same recursive type, which holds it behind a box: the argument boxed is the
/// one it was given, whatever the call goes on to build in its place.
#[test]
fn an_argument_wrapped_in_its_own_recursive_type_is_kept_whole() {
    let test = r#"
enum Tree { Leaf(Str), Fork(Tree, Str) }

fn deep<C: Allocator>(ctx: C, n: Int, acc: Tree): Tree {
    if (n == 0) { acc } else { deep(ctx, n - 1, .Fork(acc, str.format(ctx, "f${n}"))) }
}

fn spelled<C: Allocator>(ctx: C, t: Tree): Str {
    match (t) {
        .Leaf(s) => s,
        .Fork(under, s) => str.format(ctx, "${s}<${spelled(ctx, under)}"),
    }
}

test "every fork over the leaf it started from" {
    let ctx = context { Allocator: alloc() };
    assert.equal(spelled(ctx, deep(ctx, 3, .Leaf(str.format(ctx, "leaf")))), "f1<f2<f3<leaf");
    assert.equal(spelled(ctx, deep(ctx, 0, .Leaf(str.format(ctx, "leaf")))), "leaf");
}
"#;
    passes("boxed", test, 1);
}

/// Json arrays nested `n` deep around a leaf, and a leaf long enough for the
/// heap, for the descents below. Each descent owns the value it is given:
/// an arm hands it back whole.
const NESTED: &str = r#"
from "core/json" import { Json };

fn build(n: Int, acc: Json): Json {
    if (n == 0) { acc } else { build(n - 1, .Array([acc])) }
}

fn leaf<C: Allocator>(ctx: C): Json {
    .Str(str.format(ctx, "a leaf long enough for the heap ${1}"))
}

fn checked(j: Json): Result<Json, Str> {
    match (j) {
        .Bool(_b) => .Err("a bool"),
        _ => .Ok(j),
    }
}
"#;

/// The reproduction: a match inside the arm of a match on an element of an
/// owned list, whose arm jumps with that element. The list is released after
/// the element is retained.
#[test]
fn a_jump_with_an_element_of_a_list_a_match_inside_it_holds_keeps_the_element() {
    let test = format!(
        "{NESTED}{}",
        r#"
fn deepest(a: Json, b: Json): Json {
    match (a) {
        .Array(xs) => match (b) {
            .Array(ys) => match (xs[xs.length() - 1]) {
                .Some(x) => match (ys[ys.length() - 1]) {
                    .Some(y) => deepest(x, y),
                    _ => .Null,
                },
                _ => .Null,
            },
            _ => b,
        },
        _ => a,
    }
}

test "the leaf at the bottom of both" {
    let ctx = context { Allocator: alloc() };
    assert.isTrue(deepest(build(2, .Null), build(2, .Null)) == .Null);
    assert.isTrue(deepest(build(3, leaf(ctx)), build(3, leaf(ctx))) == leaf(ctx));
}
"#
    );
    passes("deepest", &test, 1);
}

/// The same, with the jump in an `if` inside the arm.
#[test]
fn a_jump_in_an_if_with_an_element_of_a_held_list_keeps_the_element() {
    let test = format!(
        "{NESTED}{}",
        r#"
fn bottom(a: Json): Json {
    match (a) {
        .Array(xs) => match (xs[0]) {
            .Some(x) => if (x == .Bool(true)) { .Null } else { bottom(x) },
            _ => .Null,
        },
        _ => a,
    }
}

test "the leaf at the bottom" {
    let ctx = context { Allocator: alloc() };
    assert.isTrue(bottom(build(3, leaf(ctx))) == leaf(ctx));
    assert.isTrue(bottom(build(3, .Bool(true))) == .Null);
}
"#
    );
    passes("bottom", &test, 1);
}

/// The same, with the jump behind a `&&`.
#[test]
fn a_jump_behind_an_and_with_an_element_of_a_held_list_keeps_the_element() {
    let test = format!(
        "{NESTED}{}",
        r#"
fn reaches<C: Allocator>(ctx: C, a: Json, seen: [Json]): Bool {
    match (a) {
        .Array(xs) => match (xs[0]) {
            .Some(x) => x != .Bool(true) && reaches(ctx, x, seen),
            _ => false,
        },
        _ => seen.push(ctx, a).length() == 1 && a == leaf(ctx),
    }
}

test "the leaf is reached and a bool stops the descent" {
    let ctx = context { Allocator: alloc() };
    assert.isTrue(reaches(ctx, build(3, leaf(ctx)), []));
    assert.isFalse(reaches(ctx, build(3, .Bool(true)), []));
}
"#
    );
    passes("reaches", &test, 1);
}

/// The match whose arm jumps with an element is the right operand of a `&&`
/// whose left operand reads the list too, so the list is still live after
/// the match.
#[test]
fn a_jump_in_a_match_behind_an_and_that_reads_the_list_keeps_the_element() {
    let test = format!(
        "{NESTED}{}",
        r#"
fn same<C: Allocator>(ctx: C, a: Json, b: Json, seen: [Json]): Bool {
    match (a) {
        .Array(xs) => match (b) {
            .Array(ys) => xs.length() == ys.length() && match (xs[xs.length() - 1]) {
                .Some(x) => match (ys[ys.length() - 1]) {
                    .Some(y) => same(ctx, x, y, seen),
                    _ => false,
                },
                _ => false,
            },
            _ => false,
        },
        _ => seen.push(ctx, a).push(ctx, b).length() == 2 && a == b,
    }
}

test "the same depth and leaf, and a different depth" {
    let ctx = context { Allocator: alloc() };
    assert.isTrue(same(ctx, build(3, leaf(ctx)), build(3, leaf(ctx)), []));
    assert.isFalse(same(ctx, build(3, leaf(ctx)), build(3, .Null), []));
    assert.isFalse(same(ctx, build(3, leaf(ctx)), build(2, leaf(ctx)), []));
}
"#
    );
    passes("same", &test, 1);
}

/// The same, behind a `||`.
#[test]
fn a_jump_in_a_match_behind_an_or_that_reads_the_list_keeps_the_element() {
    let test = format!(
        "{NESTED}{}",
        r#"
fn differs<C: Allocator>(ctx: C, a: Json, b: Json, seen: [Json]): Bool {
    match (a) {
        .Array(xs) => match (b) {
            .Array(ys) => xs.length() != ys.length() || match (xs[xs.length() - 1]) {
                .Some(x) => match (ys[ys.length() - 1]) {
                    .Some(y) => differs(ctx, x, y, seen),
                    _ => true,
                },
                _ => true,
            },
            _ => true,
        },
        _ => seen.push(ctx, a).push(ctx, b).length() != 2 || a != b,
    }
}

test "the same depth and leaf, and a different depth" {
    let ctx = context { Allocator: alloc() };
    assert.isFalse(differs(ctx, build(3, leaf(ctx)), build(3, leaf(ctx)), []));
    assert.isTrue(differs(ctx, build(3, leaf(ctx)), build(3, .Null), []));
    assert.isTrue(differs(ctx, build(3, leaf(ctx)), build(2, leaf(ctx)), []));
}
"#
    );
    passes("differs", &test, 1);
}

/// The same, with a `let` and a `?` before the jump, in a match inside the
/// arm.
#[test]
fn a_let_before_a_jump_with_an_element_of_a_held_list_keeps_the_element() {
    let test = format!(
        "{NESTED}{}",
        r#"
fn tried(a: Json): Result<Json, Str> {
    match (a) {
        .Array(xs) => match (xs[0]) {
            .Some(x) => match (xs[xs.length() - 1]) {
                .Some(_z) => {
                    let y = checked(x)?;
                    tried(y)
                },
                _ => .Ok(.Null),
            },
            _ => .Ok(.Null),
        },
        _ => .Ok(a),
    }
}

test "the leaf at the bottom, and a bool refused" {
    let ctx = context { Allocator: alloc() };
    assert.isTrue(tried(build(3, leaf(ctx))) == .Ok(leaf(ctx)));
    assert.isTrue(tried(build(3, .Bool(true))) == .Err("a bool"));
}
"#
    );
    passes("tried", &test, 1);
}

/// A `?` that fails before a jump, in a match whose every arm jumps: the
/// list the match held is released on the way out. Directly in the arm, and
/// in an `if` inside it.
#[test]
fn a_try_that_fails_before_a_jump_releases_the_held_list() {
    let test = format!(
        "{NESTED}{}",
        r#"
fn first(a: Json): Result<Json, Str> {
    match (a) {
        .Array(xs) => match (xs[0]) {
            .Some(x) => {
                let y = checked(x)?;
                first(y)
            },
            _ => first(.Null),
        },
        _ => .Ok(a),
    }
}

fn counted(a: Json, n: Int): Result<Json, Str> {
    match (a) {
        .Array(xs) => match (xs[0]) {
            .Some(x) => if (n > 0) {
                let y = checked(x)?;
                counted(y, n - 1)
            } else {
                counted(.Null, n)
            },
            _ => counted(.Null, n),
        },
        _ => .Ok(a),
    }
}

test "the leaf at the bottom, and a bool refused" {
    let ctx = context { Allocator: alloc() };
    assert.isTrue(first(build(3, leaf(ctx))) == .Ok(leaf(ctx)));
    assert.isTrue(first(build(3, .Bool(true))) == .Err("a bool"));
    assert.isTrue(counted(build(3, leaf(ctx)), 9) == .Ok(leaf(ctx)));
    assert.isTrue(counted(build(3, .Bool(true)), 9) == .Err("a bool"));
    assert.isTrue(counted(build(3, leaf(ctx)), 1) == .Ok(.Null));
}
"#
    );
    passes("refused", &test, 1);
}

/// Ten million frames, which no stack holds: each recursion below runs only
/// because its tail calls are jumps. Under Valgrind, 100,000 frames still
/// overflows an 8 MB stack if tail calls aren't jumps, at 100x the speed.
fn frames() -> u64 {
    if crate::valgrind::asked() {
        100_000
    } else {
        10_000_000
    }
}

/// A chain and a left spine of `FRAMES` links each, built by tail calls.
const DEEP: &str = r#"
enum Chain { End, Link(Int, Chain) }

enum Tree { Leaf, Node(Tree, Int, Tree) }

fn chain(n: Int, acc: Chain): Chain {
    if (n == 0) { acc } else { chain(n - 1, .Link(n, acc)) }
}

fn spine(n: Int, acc: Tree): Tree {
    if (n == 0) { acc } else { spine(n - 1, .Node(acc, n, .Leaf)) }
}

fn total(c: Chain, acc: Int): Int {
    match (c) {
        .End => acc,
        .Link(v, rest) => total(rest, acc + v),
    }
}
"#;

/// `buri test` on every backend with `functions` after [`DEEP`] and one test
/// asserting `call` answers `answer(frames())`, at `frames()` deep. One
/// structure per run: on JavaScript each takes about 2 GB, and a run that
/// built several kept them all, past the suite's 4 GB ceiling.
fn deep(name: &str, functions: &str, call: &str, answer: impl FnOnce(u64) -> u64) {
    let n = frames();
    let want = answer(n);
    let test =
        format!("{DEEP}{functions}\ntest \"{name}\" {{\n    assert.equal({call}, {want});\n}}\n")
            .replace("FRAMES", &n.to_string());
    passes(name, &test, 1);
}

/// An arm that takes apart the node it is done with, moving its boxed child
/// out, and calls itself with it.
#[test]
fn a_tail_call_with_a_child_moved_out_of_its_box_runs_ten_million_deep() {
    deep("moved-deep", "", "total(chain(FRAMES, .End), 0)", |n| {
        n * (n + 1) / 2
    });
}

/// The same between two functions.
#[test]
fn a_tail_call_between_two_functions_with_a_child_moved_out_runs_ten_million_deep() {
    let functions = r#"
fn evens(c: Chain, acc: Int): Int {
    match (c) {
        .End => acc,
        .Link(v, rest) => odds(rest, acc + v),
    }
}

fn odds(c: Chain, acc: Int): Int {
    match (c) {
        .End => acc,
        .Link(_v, rest) => evens(rest, acc),
    }
}
"#;
    deep(
        "moved-mutual-deep",
        functions,
        "evens(chain(FRAMES, .End), 0)",
        |n| (n / 2) * (n / 2),
    );
}

/// The same dropping the other child.
#[test]
fn a_tail_call_that_drops_the_other_child_runs_ten_million_deep() {
    let functions = r#"
fn leftmost(t: Tree, acc: Int): Int {
    match (t) {
        .Leaf => acc,
        .Node(l, v, _r) => leftmost(l, acc + v),
    }
}
"#;
    deep(
        "moved-dropped-deep",
        functions,
        "leftmost(spine(FRAMES, .Leaf), 0)",
        |n| n * (n + 1) / 2,
    );
}

/// An arm that builds a new node in the blocks of the one it took apart and
/// hands it to its own tail call.
#[test]
fn a_tail_call_with_a_node_rebuilt_in_reused_blocks_runs_ten_million_deep() {
    let functions = r#"
fn bumped(c: Chain, acc: Chain): Chain {
    match (c) {
        .End => acc,
        .Link(v, rest) => bumped(rest, .Link(v + 1, acc)),
    }
}
"#;
    deep(
        "reused-deep",
        functions,
        "total(bumped(chain(FRAMES, .End), .End), 0)",
        |n| n * (n + 1) / 2 + n,
    );
}

/// The same between two functions.
#[test]
fn a_tail_call_between_two_functions_with_a_node_rebuilt_runs_ten_million_deep() {
    let functions = r#"
fn ping(c: Chain, acc: Chain): Chain {
    match (c) {
        .End => acc,
        .Link(v, rest) => pong(rest, .Link(v * 2, acc)),
    }
}

fn pong(c: Chain, acc: Chain): Chain {
    match (c) {
        .End => acc,
        .Link(v, rest) => ping(rest, .Link(v, acc)),
    }
}
"#;
    deep(
        "reused-mutual-deep",
        functions,
        "total(ping(chain(FRAMES, .End), .End), 0)",
        |n| n * (n + 1) / 2 + (n / 2) * (n / 2),
    );
}

/// The same with both children's blocks rebuilt.
#[test]
fn a_tail_call_with_both_children_rebuilt_runs_ten_million_deep() {
    let functions = r#"
fn flipped(t: Tree, acc: Tree): Tree {
    match (t) {
        .Leaf => acc,
        .Node(l, v, r) => flipped(l, .Node(r, v, acc)),
    }
}

fn rightmost(t: Tree, acc: Int): Int {
    match (t) {
        .Leaf => acc,
        .Node(_l, v, r) => rightmost(r, acc + v),
    }
}
"#;
    deep(
        "reused-flipped-deep",
        functions,
        "rightmost(flipped(spine(FRAMES, .Leaf), .Leaf), 0)",
        |n| n * (n + 1) / 2,
    );
}
