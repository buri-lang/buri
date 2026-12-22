//! A recursive enum rebuilt along one path, where an arm that takes the node
//! apart sits beside an arm that uses the node whole: what each rebuild
//! answers, on shared and unshared trees, under the heap check, on JavaScript
//! and on every native backend built in; and what a step down the path costs,
//! counted rather than timed.

use crate::collection_costs::per_op;
use crate::match_moves::passes_with;

const PRELUDE: &str = r#"from "core/str" import * as str;
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };

enum Tree {
    Leaf,
    Node { left: Tree, key: Int, name: Str, pri: Int, right: Tree },
}

fn split(t: Tree, key: Int): (Tree, Tree) {
    match (t) {
        .Leaf => (.Leaf, .Leaf),
        .Node { left, key: k, name, pri, right } => {
            if (k < key) {
                let (low, high) = split(right, key);
                (.Node { left, key: k, name, pri, right: low }, high)
            } else {
                let (low, high) = split(left, key);
                (low, .Node { left: high, key: k, name, pri, right })
            }
        },
    }
}

fn merge(low: Tree, high: Tree): Tree {
    match ((low, high)) {
        (.Leaf, _) => high,
        (_, .Leaf) => low,
        (.Node { left: ll, key: lk, name: ln, pri: lp, right: lr }, .Node { left: hl, key: hk, name: hn, pri: hp, right: hr }) => {
            if (lp > hp) {
                .Node { left: ll, key: lk, name: ln, pri: lp, right: merge(lr, high) }
            } else {
                .Node { left: merge(low, hl), key: hk, name: hn, pri: hp, right: hr }
            }
        },
    }
}

fn insert(t: Tree, key: Int, name: Str, pri: Int): Tree {
    match (t) {
        .Leaf => .Node { left: .Leaf, key, name, pri, right: .Leaf },
        .Node { left, key: k, name: n, pri: p, right } => {
            if (pri > p) {
                let (low, high) = split(t, key);
                .Node { left: low, key, name, pri, right: high }
            } else if (key < k) {
                .Node { left: insert(left, key, name, pri), key: k, name: n, pri: p, right }
            } else {
                .Node { left, key: k, name: n, pri: p, right: insert(right, key, name, pri) }
            }
        },
    }
}

fn erase(t: Tree, key: Int): Tree {
    match (t) {
        .Leaf => .Leaf,
        .Node { left, key: k, name, pri, right } => {
            if (k == key) {
                merge(left, right)
            } else if (key < k) {
                .Node { left: erase(left, key), key: k, name, pri, right }
            } else {
                .Node { left, key: k, name, pri, right: erase(right, key) }
            }
        },
    }
}

fn renamed<C: Allocator>(ctx: C, t: Tree, key: Int): Tree {
    match (t) {
        .Leaf => .Leaf,
        .Node { left, key: k, name, pri, right } => {
            if (key == k) {
                .Node { left, key: k, name: str.format(ctx, "${name}!"), pri, right }
            } else if (key < k) {
                .Node { left: renamed(ctx, left, key), key: k, name, pri, right }
            } else {
                .Node { left, key: k, name, pri, right: renamed(ctx, right, key) }
            }
        },
    }
}

fn names<C: Allocator>(ctx: C, t: Tree): Str {
    match (t) {
        .Leaf => str.format(ctx, ""),
        .Node { left, key: _, name, pri: _, right } =>
            str.format(ctx, "${names(ctx, left)}${name} ${names(ctx, right)}"),
    }
}

fn depth(t: Tree): Int {
    match (t) {
        .Leaf => 0,
        .Node { left, key: _, name: _, pri: _, right } => {
            let l = depth(left);
            let r = depth(right);
            if (l > r) { l + 1 } else { r + 1 }
        },
    }
}

fn filled<C: Allocator>(ctx: C, t: Tree, i: Int, n: Int): Tree {
    if (i >= n) {
        t
    } else {
        let key = i * 7 % n;
        filled(ctx, insert(t, key, str.format(ctx, "n${key}"), i * 31 % 17), i + 1, n)
    }
}
"#;

/// Inserts that go down past nodes and inserts that split a node whole,
/// erasures, and a rename at the end of a path, each on a tree nothing else
/// holds and on one an earlier name still holds; and arms that hand a child
/// or the whole node back as it is.
#[test]
fn a_path_rebuilt_beside_an_arm_that_keeps_the_node_whole() {
    let test = r#"
test "inserts, erasures and renames on an unshared tree" {
    let ctx = context { Allocator: alloc() };
    let t = filled(ctx, .Leaf, 0, 10);
    assert.equal(names(ctx, t), "n0 n1 n2 n3 n4 n5 n6 n7 n8 n9 ");
    let t = erase(erase(t, 3), 8);
    assert.equal(names(ctx, t), "n0 n1 n2 n4 n5 n6 n7 n9 ");
    let t = renamed(ctx, renamed(ctx, t, 9), 0);
    assert.equal(names(ctx, t), "n0! n1 n2 n4 n5 n6 n7 n9! ");
    let t = insert(t, 3, str.format(ctx, "top"), 99);
    assert.equal(names(ctx, t), "n0! n1 n2 top n4 n5 n6 n7 n9! ");
    assert.equal(depth(t) > 1, true);
}

enum Bare {
    Tip,
    Fork { left: Bare, key: Int, pri: Int, right: Bare },
}

fn bare(lo: Int, hi: Int): Bare {
    if (lo >= hi) {
        .Tip
    } else {
        let mid = (lo + hi) / 2;
        .Fork { left: bare(lo, mid), key: mid, pri: mid % 3, right: bare(mid + 1, hi) }
    }
}

fn cut(t: Bare, key: Int): (Bare, Bare) {
    match (t) {
        .Tip => (.Tip, .Tip),
        .Fork { left, key: k, pri, right } => {
            if (k < key) {
                let (low, high) = cut(right, key);
                (.Fork { left, key: k, pri, right: low }, high)
            } else {
                let (low, high) = cut(left, key);
                (low, .Fork { left: high, key: k, pri, right })
            }
        },
    }
}

fn side(t: Bare, key: Int, pri: Int): Bare {
    match (t) {
        .Tip => .Tip,
        .Fork { left, key: k, pri: p, right } => {
            if (pri > p) {
                let (low, _high) = cut(t, key);
                low
            } else if (key < k) {
                left
            } else {
                right
            }
        },
    }
}

fn pick(t: Bare): Bare {
    match (t) {
        .Tip => .Tip,
        .Fork { left, key: _, pri: 0, right: _ } => left,
        .Fork { left, key, pri, right } => .Fork { left, key, pri, right: pick(right) },
    }
}

fn count(t: Bare): Int {
    match (t) {
        .Tip => 0,
        .Fork { left, key: _, pri: _, right } => count(left) + 1 + count(right),
    }
}

fn grow(t: Bare, key: Int): Bare {
    match (t) {
        .Tip => .Fork { left: .Tip, key, pri: 0, right: .Tip },
        .Fork { left, key: k, pri, right } => {
            if (key == k) {
                t
            } else if (key < k) {
                .Fork { left: grow(left, key), key: k, pri, right }
            } else {
                let n = count(t);
                .Fork { left, key: k, pri: pri + n - n, right: grow(right, key) }
            }
        },
    }
}

fn keys<C: Allocator>(ctx: C, t: Bare): Str {
    match (t) {
        .Tip => str.format(ctx, ""),
        .Fork { left, key, pri: _, right } =>
            str.format(ctx, "${keys(ctx, left)}${key} ${keys(ctx, right)}"),
    }
}

test "arms that hand a child or the whole node back" {
    let ctx = context { Allocator: alloc() };
    let t = bare(0, 7);
    assert.equal(keys(ctx, side(t, 1, 0)), "0 1 2 ");
    assert.equal(keys(ctx, side(t, 5, 0)), "4 5 6 ");
    assert.equal(keys(ctx, side(t, 2, 9)), "0 1 ");
    assert.equal(keys(ctx, side(bare(0, 7), 4, 0)), "4 5 6 ");
    assert.equal(keys(ctx, pick(t)), "0 1 2 ");
    assert.equal(keys(ctx, pick(bare(4, 7))), "4 5 ");
    assert.equal(keys(ctx, grow(t, 9)), "0 1 2 3 4 5 6 9 ");
    assert.equal(keys(ctx, grow(t, 3)), "0 1 2 3 4 5 6 ");
    assert.equal(keys(ctx, grow(bare(0, 3), -1)), "-1 0 1 2 ");
    assert.equal(keys(ctx, grow(bare(0, 3), 7)), "0 1 2 7 ");
    assert.equal(keys(ctx, t), "0 1 2 3 4 5 6 ");
}

test "each rebuild leaves the tree an earlier name holds as it was" {
    let ctx = context { Allocator: alloc() };
    let before = filled(ctx, .Leaf, 0, 8);
    let split = insert(before, 4, str.format(ctx, "top"), 99);
    let deeper = insert(before, 9, str.format(ctx, "low"), -1);
    let erased = erase(before, 5);
    let named = renamed(ctx, before, 2);
    assert.equal(names(ctx, split), "n0 n1 n2 n3 top n4 n5 n6 n7 ");
    assert.equal(names(ctx, deeper), "n0 n1 n2 n3 n4 n5 n6 n7 low ");
    assert.equal(names(ctx, erased), "n0 n1 n2 n3 n4 n6 n7 ");
    assert.equal(names(ctx, named), "n0 n1 n2! n3 n4 n5 n6 n7 ");
    assert.equal(names(ctx, before), "n0 n1 n2 n3 n4 n5 n6 n7 ");
}
"#;
    passes_with("rebuilt-paths", PRELUDE, test, 3);
}

/// A balanced tree of 1024 keys, each step rebuilding the path to one key
/// through `touched`, whose first arm would split the node whole but never
/// runs. `main` takes the mode and the step count and prints the tree's key
/// count after the steps in mode `touched`, and 0 in mode `none`.
const TOUCHES: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Environment, Stdout };

enum Tree {
    Leaf,
    Node { left: Tree, key: Int, pri: Int, right: Tree },
}

fn split(t: Tree, key: Int): (Tree, Tree) {
    match (t) {
        .Leaf => (.Leaf, .Leaf),
        .Node { left, key: k, pri, right } => {
            if (k < key) {
                let (low, high) = split(right, key);
                (.Node { left, key: k, pri, right: low }, high)
            } else {
                let (low, high) = split(left, key);
                (low, .Node { left: high, key: k, pri, right })
            }
        },
    }
}

fn touched(t: Tree, key: Int, pri: Int): Tree {
    match (t) {
        .Leaf => .Leaf,
        .Node { left, key: k, pri: p, right } => {
            if (pri > p) {
                let (low, high) = split(t, key);
                .Node { left: low, key, pri, right: high }
            } else if (key < k) {
                .Node { left: touched(left, key, pri), key: k, pri: p, right }
            } else {
                .Node { left, key: k, pri: p, right: touched(right, key, pri) }
            }
        },
    }
}

fn built(lo: Int, hi: Int): Tree {
    if (lo >= hi) {
        .Leaf
    } else {
        let mid = (lo + hi) / 2;
        .Node { left: built(lo, mid), key: mid, pri: 1, right: built(mid + 1, hi) }
    }
}

fn count(t: Tree): Int {
    match (t) {
        .Leaf => 0,
        .Node { left, key: _, pri: _, right } => count(left) + 1 + count(right),
    }
}

fn steps(t: Tree, i: Int, n: Int): Tree {
    if (i >= n) { t } else { steps(touched(t, i * 7 % 1024, 0), i + 1, n) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let n = args[1].andThen(fn(s) => s.toInt()).withDefault(0);
  let t = built(0, 1024);
  let answer = if (args.first().withDefault("none") == "touched") { count(steps(t, 0, n)) } else { 0 };
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// The most instructions a step of [`TOUCHES`] may cost: ten levels.
const TOUCH_STEP: u64 = 700;

/// The most instructions a step of [`TOUCHES`] may cost on copy-and-patch.
const TOUCH_STEP_STENCIL: u64 = 3_400;

/// **A node rebuilt on its way down hands its children's blocks on, on LLVM.**
/// The arm that splits the node whole kept the node alive, so each level
/// counted both children, released the node, freed its two blocks and
/// allocated two new ones: 18 blocks and 3,198 instructions a step. Now each
/// level moves the node's children out and hands the child it doesn't rebuild
/// to the new node as it is: no blocks, and about 607 instructions a step,
/// under [`TOUCH_STEP`] with room for the machine's noise. The block count is
/// exact, so that bound needs no headroom. The copy-and-patch backend still
/// frees each child's block and allocates a new one, but it unboxes a node it
/// holds the only count of without counting the node's fields up and down:
/// about 3,084 instructions a step, down from 4,292, under
/// [`TOUCH_STEP_STENCIL`].
#[test]
fn a_path_rebuilt_past_a_whole_node_arm_reuses_its_blocks() {
    const STEPS: u64 = 100_000;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("touches", TOUCHES);
        let steps = STEPS.to_string();
        let (instructions, blocks) =
            per_op(backend, &binary, "touched", &[&steps], STEPS, "1024\n");
        eprintln!("{backend}: {instructions:?} instructions a step, {blocks} blocks");
        if backend != "llvm" {
            if let Some(i) = instructions.filter(|i| *i > TOUCH_STEP_STENCIL) {
                failures.push(format!(
                    "{backend}: {i} instructions a step, over {TOUCH_STEP_STENCIL}"
                ));
            }
            continue;
        }
        if blocks > 0 {
            failures.push(format!("{backend}: {blocks} blocks for {STEPS} steps"));
        }
        if let Some(i) = instructions.filter(|i| *i > TOUCH_STEP) {
            failures.push(format!(
                "{backend}: {i} instructions a step, over {TOUCH_STEP}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A red-black tree whose path to a key is rebuilt with that key's flag
/// set, testing whether a child is red before it rebuilds the node.
const RESETS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Environment, Stdout };

enum Color {
    Red,
    Black,
}

enum Tree {
    Leaf,
    Node(Color, Tree, Int, Bool, Tree),
}

fn isRed(t: Tree): Bool {
    match (t) {
        .Node(.Red, _, _, _, _) => true,
        _ => false,
    }
}

fn reset(t: Tree, kx: Int, vx: Bool): Tree {
    match (t) {
        .Leaf => .Leaf,
        .Node(.Red, a, ky, vy, b) => {
            if (kx < ky) {
                .Node(.Red, reset(a, kx, vx), ky, vy, b)
            } else if (ky < kx) {
                .Node(.Red, a, ky, vy, reset(b, kx, vx))
            } else {
                .Node(.Red, a, ky, vx, b)
            }
        },
        .Node(.Black, a, ky, vy, b) => {
            if (kx < ky) {
                if (isRed(a)) {
                    .Node(.Black, reset(a, kx, vx), ky, vy, b)
                } else {
                    .Node(.Black, reset(a, kx, vx), ky, vy, b)
                }
            } else if (ky < kx) {
                if (isRed(b)) {
                    .Node(.Black, a, ky, vy, reset(b, kx, vx))
                } else {
                    .Node(.Black, a, ky, vy, reset(b, kx, vx))
                }
            } else {
                .Node(.Black, a, ky, vx, b)
            }
        },
    }
}

fn built(lo: Int, hi: Int, red: Bool): Tree {
    if (lo >= hi) {
        .Leaf
    } else {
        let mid = (lo + hi) / 2;
        let c = if (red) { Color.Red } else { Color.Black };
        .Node(c, built(lo, mid, !red), mid, false, built(mid + 1, hi, !red))
    }
}

fn count(t: Tree): Int {
    match (t) {
        .Leaf => 0,
        .Node(_, l, _, v, r) => count(l) + (if (v) { 1 } else { 0 }) + count(r),
    }
}

fn steps(t: Tree, i: Int, n: Int): Tree {
    if (i >= n) { t } else { steps(reset(t, i * 7 % 1024, i % 2 == 0), i + 1, n) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let n = args[1].andThen(fn(s) => s.toInt()).withDefault(0);
  let t = built(0, 1024, false);
  let answer = if (args.first().withDefault("none") == "reset") { count(steps(t, 0, n)) } else { 0 };
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// The most instructions a step of [`RESETS`] may cost on LLVM: ten levels.
const RESET_STEP: u64 = 640;

/// **A node rebuilt after testing a child's color hands its block on, on
/// LLVM.** Each black node tests whether the child it walks into is red
/// before it rebuilds the node. That test reads the node, so the node was
/// taken apart only after both of its arms joined, and each level counted the
/// node's fields up and down: about 719 instructions a step. Now the node is
/// taken apart where the arms join, past the test, and the rebuilt node
/// takes the old one's block: about 581 instructions a step, under
/// [`RESET_STEP`].
#[test]
fn a_node_rebuilt_past_a_color_test_reuses_its_block() {
    const STEPS: u64 = 100_000;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("resets", RESETS);
        let steps = STEPS.to_string();
        let (instructions, blocks) = per_op(backend, &binary, "reset", &[&steps], STEPS, "512\n");
        eprintln!("{backend}: {instructions:?} instructions a step, {blocks} blocks");
        if backend != "llvm" {
            continue;
        }
        if blocks > 0 {
            failures.push(format!("{backend}: {blocks} blocks for {STEPS} steps"));
        }
        if let Some(i) = instructions.filter(|i| *i > RESET_STEP) {
            failures.push(format!(
                "{backend}: {i} instructions a step, over {RESET_STEP}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A red-black tree that `steps` fills with one key per step, in an order
/// that rotates nodes on most steps. `balanceLeft` and `balanceRight` each
/// take what `ins` answers, and `lifted` calls them too, so neither is called
/// from one place only. `main` takes the mode and the step count and prints
/// the tree's key count after the steps in mode `insert`, and 0 in mode
/// `none`.
const INSERTS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Environment, Stdout };

enum Color {
    Red,
    Black,
}

enum Tree {
    Leaf,
    Node(Color, Tree, Int, Bool, Tree),
}

fn isRed(t: Tree): Bool {
    match (t) {
        .Node(.Red, _, _, _, _) => true,
        _ => false,
    }
}

fn blackened(t: Tree): Tree {
    match (t) {
        .Node(_, l, k, v, r) => .Node(.Black, l, k, v, r),
        .Leaf => .Leaf,
    }
}

fn reddened(t: Tree): Tree {
    match (t) {
        .Node(_, l, k, v, r) => .Node(.Red, l, k, v, r),
        .Leaf => .Leaf,
    }
}

fn ins(t: Tree, kx: Int): Tree {
    match (t) {
        .Leaf => .Node(.Red, .Leaf, kx, true, .Leaf),
        .Node(.Red, a, ky, vy, b) => {
            if (kx < ky) {
                .Node(.Red, ins(a, kx), ky, vy, b)
            } else {
                .Node(.Red, a, ky, vy, ins(b, kx))
            }
        },
        .Node(.Black, a, ky, vy, b) => {
            if (kx < ky) {
                if (isRed(a)) {
                    balanceLeft(ins(a, kx), ky, vy, b)
                } else {
                    .Node(.Black, ins(a, kx), ky, vy, b)
                }
            } else if (isRed(b)) {
                balanceRight(a, ky, vy, ins(b, kx))
            } else {
                .Node(.Black, a, ky, vy, ins(b, kx))
            }
        },
    }
}

fn balanceLeft(l: Tree, k: Int, v: Bool, r: Tree): Tree {
    match (l) {
        .Node(_, .Node(.Red, lx, kx, vx, rx), ky, vy, ry) => {
            .Node(.Red, .Node(.Black, lx, kx, vx, rx), ky, vy, .Node(.Black, ry, k, v, r))
        },
        .Node(_, ly, ky, vy, .Node(.Red, lx, kx, vx, rx)) => {
            .Node(.Red, .Node(.Black, ly, ky, vy, lx), kx, vx, .Node(.Black, rx, k, v, r))
        },
        _ => .Node(.Black, l, k, v, r),
    }
}

fn balanceRight(l: Tree, k: Int, v: Bool, r: Tree): Tree {
    match (r) {
        .Node(_, .Node(.Red, lx, kx, vx, rx), ky, vy, ry) => {
            .Node(.Red, .Node(.Black, l, k, v, lx), kx, vx, .Node(.Black, rx, ky, vy, ry))
        },
        .Node(_, lx, kx, vx, .Node(.Red, ly, ky, vy, ry)) => {
            .Node(.Red, .Node(.Black, l, k, v, lx), kx, vx, .Node(.Black, ly, ky, vy, ry))
        },
        _ => .Node(.Black, l, k, v, r),
    }
}

fn lifted(t: Tree): Tree {
    match (t) {
        .Node(_, l, k, v, r) => balanceRight(reddened(l), k, v, balanceLeft(reddened(r), k, v, .Leaf)),
        .Leaf => .Leaf,
    }
}

fn count(t: Tree): Int {
    match (t) {
        .Leaf => 0,
        .Node(_, l, _, v, r) => count(l) + (if (v) { 1 } else { 0 }) + count(r),
    }
}

fn steps(t: Tree, i: Int): Tree {
    if (i == 0) { t } else { steps(blackened(ins(t, i * 7 % 100003)), i - 1) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let n = args[1].andThen(fn(s) => s.toInt()).withDefault(0);
  let mode = args.first().withDefault("none");
  let answer = if (mode == "insert") { count(steps(.Leaf, n)) } else if (mode == "lifted") { count(lifted(steps(.Leaf, n))) } else { 0 };
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// The most instructions a step of [`INSERTS`] may cost on LLVM.
const INSERT_STEP: u64 = 1_800;

/// **A balance called with what a recursive call answers reuses the blocks
/// that call's caller took apart, on LLVM.** `ins` takes its node apart into
/// registers and hands the children to `balanceLeft`, which has callers
/// besides `ins`, so it stayed a call. `ins` freed the blocks it took apart
/// and the balance allocated new ones: about 9.6 blocks and 2,535
/// instructions a step. Now a function called with its caller's own answer
/// is pasted into that caller, so the balance builds its nodes in the blocks
/// `ins` took apart, and a step allocates only the new key's block, under
/// heap checking: about 1,598 instructions a step, under [`INSERT_STEP`].
#[test]
fn a_balance_of_a_recursive_answer_reuses_its_blocks() {
    const STEPS: u64 = 20_000;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("inserts", INSERTS);
        let steps = STEPS.to_string();
        let (instructions, blocks) =
            per_op(backend, &binary, "insert", &[&steps], STEPS, "20000\n");
        eprintln!("{backend}: {instructions:?} instructions a step, {blocks} blocks");
        if backend != "llvm" {
            continue;
        }
        // With pointer-niche representation, every `Node` (including the root)
        // is one heap block, so `STEPS` inserts allocate exactly `STEPS` blocks
        // (zero wasted allocations on rebuilt paths).
        if blocks != STEPS {
            failures.push(format!("{backend}: {blocks} blocks for {STEPS} steps"));
        }
        if let Some(i) = instructions.filter(|i| *i > INSERT_STEP) {
            failures.push(format!(
                "{backend}: {i} instructions a step, over {INSERT_STEP}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Covers pointer-niche enums with unit (`0`-byte) fields, wide (`Str`) fields,
/// shared/unique rebuilds, duplicate field uses, `alloc.copyOut`, and a
/// mutually recursive pointer-niche cycle, across every backend.
#[test]
fn a_pointer_niche_enum_rebuilds_copies_and_shares_on_every_backend() {
    let prelude = r#"from "core/alloc" import * as alloc;
from "core/str" import * as str;
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc as testAlloc };

enum RList { Cons(Int, RList, ()), Nil }
enum BinTree { Leaf, Node(Bool, BinTree, Int, Str, BinTree) }
struct WidePair { a: Str, b: Str, c: Str, d: Str, e: Str }
enum WideList { Empty, Cons(WidePair, WideList) }
enum Even { Zero, Succ(Odd) }
struct Odd { next: Even }
enum MutA { Empty, Leaf(Int), More(MutB) }
struct MutB { back: MutA }

fn rbuild(n: Int, acc: RList): RList {
    if (n <= 0) { acc } else { rbuild(n - 1, .Cons(n, acc, ())) }
}

fn rrebuild(xs: RList): RList {
    match (xs) {
        .Nil => .Nil,
        .Cons(h, t, u) => .Cons(h + 1, rrebuild(t), u),
    }
}

fn rsum(xs: RList): Int {
    match (xs) {
        .Nil => 0,
        .Cons(h, t, _) => h + rsum(t),
    }
}

fn rdropFirst(xs: RList): RList {
    match (xs) {
        .Nil => .Nil,
        .Cons(_, t, _) => t,
    }
}

fn bmake<C: Allocator>(ctx: C, d: Int, v: Int): BinTree {
    if (d <= 0) {
        .Leaf
    } else {
        let label = str.format(ctx, "n${v}");
        .Node(d % 2 == 0, bmake(ctx, d - 1, v * 2), v, label, bmake(ctx, d - 1, v * 2 + 1))
    }
}

fn binc(t: BinTree, delta: Int): BinTree {
    match (t) {
        .Leaf => .Leaf,
        .Node(f, l, k, s, r) => if (delta == 0) { t } else { .Node(!f, binc(l, delta), k + delta, s, binc(r, delta)) },
    }
}

fn bdupLeft(t: BinTree): BinTree {
    match (t) {
        .Leaf => .Leaf,
        .Node(f, l, k, s, _) => .Node(f, l, k, s, l),
    }
}

fn bsum(t: BinTree): Int {
    match (t) {
        .Leaf => 0,
        .Node(_, l, k, s, r) => k + s.length() + bsum(l) + bsum(r),
    }
}

fn evenDepth(e: Even): Int {
    match (e) {
        .Zero => 0,
        .Succ(o) => 1 + evenDepth(o.next),
    }
}

fn mutSum(a: MutA): Int {
    match (a) {
        .Empty => 0,
        .Leaf(n) => n,
        .More(b) => 1 + mutSum(b.back),
    }
}
"#;
    let test = r#"
test "pointer niche rebuild, copy, share, and mutual cycle" {
    let ctx = context { Allocator: testAlloc() };
    let rl = rrebuild(rbuild(6, .Nil));
    assert.equal(rsum(rl), 27);
    assert.equal(rsum(rdropFirst(rl)), 25);

    let shared = bmake(ctx, 3, 1);
    let updated_shared = binc(shared, 10);
    let updated_unique = binc(bmake(ctx, 3, 1), 10);
    let kept = binc(bmake(ctx, 2, 5), 0);
    let duped = bdupLeft(bmake(ctx, 2, 3));
    let copied = alloc.copyOut(bmake(ctx, 3, 2));

    assert.equal(bsum(shared), 42);
    assert.equal(bsum(updated_shared), 112);
    assert.equal(bsum(updated_unique), 112);
    assert.equal(bsum(kept), 34);
    assert.equal(bsum(duped), 21);
    assert.equal(bsum(copied), 65);

    let chain: Even = .Succ(Odd { next: .Succ(Odd { next: .Zero }) });
    assert.equal(evenDepth(chain), 2);
    let mutChain: MutA = .More(MutB { back: .Leaf(4) });
    assert.equal(mutSum(mutChain), 5);
    let wide: WideList = alloc.copyOut(
        .Cons(
            WidePair {
                a: str.format(ctx, "hi"),
                b: str.format(ctx, "there"),
                c: str.format(ctx, "a"),
                d: str.format(ctx, "bb"),
                e: str.format(ctx, "ccc"),
            },
            .Empty,
        ),
    );
    let wideLen = match (wide) {
        .Empty => 0,
        .Cons(wp, _) => wp.a.length() + wp.b.length() + wp.c.length() + wp.d.length() + wp.e.length(),
    };
    assert.equal(wideLen, 13);
}
"#;
    passes_with("pointer-niche-coverage", prelude, test, 1);

    #[cfg(feature = "backend-llvm")]
    if crate::llvm::can_execute().is_none() {
        let release_src = r#"from "core/alloc" import * as alloc;
from "core/io" import * as io;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout };

enum BinTree { Leaf, Node(Bool, BinTree, Int, Str, BinTree) }

fn bmake<C: Allocator>(ctx: C, d: Int, v: Int): BinTree {
    if (d <= 0) {
        .Leaf
    } else {
        let label = str.format(ctx, "n${v}");
        .Node(d % 2 == 0, bmake(ctx, d - 1, v * 2), v, label, bmake(ctx, d - 1, v * 2 + 1))
    }
}

fn bdupLeft(t: BinTree): (BinTree, BinTree, BinTree) {
    match (t) {
        .Leaf => (.Leaf, .Leaf, .Leaf),
        .Node(_, l, _, _, _) => (l, l, l),
    }
}

fn bsum(t: BinTree): Int {
    match (t) {
        .Leaf => 0,
        .Node(_, l, k, s, r) => k + s.length() + bsum(l) + bsum(r),
    }
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
    let (a, b, c) = bdupLeft(bmake(ctx, 2, 3));
    let copied = alloc.copyOut(bmake(ctx, 2, 2));
    io.println(ctx, "${bsum(a) + bsum(b) + bsum(c)} ${bsum(copied)}").mapErr(fn(_e) => "stdout")
}
"#;
        let (_dir, binary) = crate::shared::buri_built(
            "pointer-niche-coverage",
            "release",
            release_src,
            &["--release"],
        );
        let out = crate::shared::ran(&binary);
        assert_eq!(out.status, 0, "stderr:\n{}", out.stderr);
        assert_eq!(out.stdout, "24 17\n");
    }
}

/// Covers 3-variant boxed-field recursive enums (`size > FIELDLESS_BYTES`)
/// across `unboxes::take_apart`, `unboxes::sink`, `unboxes::leap`, nested
/// boxed tuple/variant patterns, and in-memory `Unbox`.
#[test]
fn a_three_variant_recursive_enum_unboxes_and_leaps_on_every_backend() {
    let prelude = r#"from "core/str" import * as str;
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };

enum BoxedTree {
    Leaf,
    Wrap(BoxedTree),
    Branch { left: BoxedTree, key: Int, name: Str, pri: Int, right: BoxedTree },
}

enum OuterBoxed {
    Empty,
    Held(BoxedTree),
}

fn isWrap(t: BoxedTree): Bool {
    match (t) {
        .Branch { key: 1, .. } => true,
        _ => false,
    }
}

fn outerLeftKey(o: OuterBoxed): Int {
    match (o) {
        .Held(.Branch { left: .Branch { key, .. }, .. }) => key,
        .Held(.Branch { key, .. }) => key,
        _ => 0,
    }
}

fn split(t: BoxedTree, key: Int): (BoxedTree, BoxedTree) {
    match (t) {
        .Leaf => (.Leaf, .Leaf),
        .Wrap(inner) => split(inner, key),
        .Branch { left, key: k, name, pri, right } => {
            if (k < key) {
                let (lo, hi) = split(right, key);
                (.Branch { left, key: k, name, pri, right: lo }, hi)
            } else {
                let (lo, hi) = split(left, key);
                (lo, .Branch { left: hi, key: k, name, pri, right })
            }
        },
    }
}

fn merge(low: BoxedTree, high: BoxedTree): BoxedTree {
    match ((low, high)) {
        (.Leaf, _) => high,
        (_, .Leaf) => low,
        (.Wrap(a), _) => merge(a, high),
        (_, .Wrap(b)) => merge(low, b),
        (.Branch { left: ll, key: lk, name: ln, pri: lp, right: lr }, .Branch { left: hl, key: hk, name: hn, pri: hp, right: hr }) => {
            if (lp > hp) {
                .Branch { left: ll, key: lk, name: ln, pri: lp, right: merge(lr, high) }
            } else {
                .Branch { left: merge(low, hl), key: hk, name: hn, pri: hp, right: hr }
            }
        },
    }
}

fn insert(t: BoxedTree, key: Int, name: Str, pri: Int): BoxedTree {
    match (t) {
        .Leaf => .Branch { left: .Leaf, key, name, pri, right: .Leaf },
        .Wrap(inner) => .Wrap(insert(inner, key, name, pri)),
        .Branch { left, key: k, name: n, pri: p, right } => {
            if (pri > p) {
                let (lo, hi) = split(t, key);
                .Branch { left: lo, key, name, pri, right: hi }
            } else if (key < k) {
                .Branch { left: insert(left, key, name, pri), key: k, name: n, pri: p, right }
            } else {
                .Branch { left: left, key: k, name: n, pri: p, right: insert(right, key, name, pri) }
            }
        },
    }
}

fn erase(t: BoxedTree, key: Int): BoxedTree {
    match (t) {
        .Leaf => .Leaf,
        .Wrap(inner) => .Wrap(erase(inner, key)),
        .Branch { left, key: k, name, pri, right } => {
            if (k == key) {
                merge(left, right)
            } else if (key < k) {
                .Branch { left: erase(left, key), key: k, name, pri, right }
            } else {
                .Branch { left, key: k, name, pri, right: erase(right, key) }
            }
        },
    }
}

fn leapRebuild(t: BoxedTree, flag: Bool): BoxedTree {
    match (t) {
        .Leaf => .Leaf,
        .Wrap(inner) => .Wrap(inner),
        .Branch { left, key, name, pri, right } => {
            let bump = if (flag) { 10 } else { 20 };
            if (key > 2) {
                if (isWrap(right)) {
                    .Branch { left, key: key + bump, name, pri, right: leapRebuild(right, !flag) }
                } else {
                    .Branch { left, key: key + bump, name, pri, right: leapRebuild(right, !flag) }
                }
            } else {
                if (isWrap(left)) {
                    .Branch { left: leapRebuild(left, !flag), key: key + bump, name, pri, right }
                } else {
                    .Branch { left: leapRebuild(left, !flag), key: key + bump, name, pri, right }
                }
            }
        },
    }
}

fn deepRotate(t: BoxedTree): BoxedTree {
    match (t) {
        .Branch { left: .Branch { left: a, key: lk, name: ln, pri: lp, right: b }, key: k, name: n, pri: p, right: c } =>
            .Branch { left: a, key: lk, name: ln, pri: lp, right: .Branch { left: b, key: k, name: n, pri: p, right: c } },
        _ => t,
    }
}

fn total(t: BoxedTree): Int {
    match (t) {
        .Leaf => 0,
        .Wrap(inner) => 100 + total(inner),
        .Branch { left, key, name, pri, right } => key + pri + name.length() + total(left) + total(right),
    }
}
"#;
    let test = r#"
test "three-variant boxed recursive enum unbox, sink, leap, and rotate" {
    let ctx = context { Allocator: alloc() };
    let t0: BoxedTree = .Leaf;
    let t1 = insert(t0, 3, str.format(ctx, "a3"), 5);
    let t2 = insert(t1, 1, str.format(ctx, "b1"), 2);
    let t3 = insert(t2, 5, str.format(ctx, "c5"), 8);
    let t4 = insert(t3, 2, str.format(ctx, "d2"), 1);
    let t5 = insert(t4, 4, str.format(ctx, "e4"), 4);
    let shared = t5;
    let t6 = leapRebuild(t5, true);
    let t7 = erase(shared, 3);
    let t8 = deepRotate(shared);
    let t9 = leapRebuild(.Wrap(insert(shared, 6, str.format(ctx, "f6"), 9)), false);
    assert.equal(total(shared), 45);
    assert.equal(total(t6), 55);
    assert.equal(total(t7), 35);
    assert.equal(total(t8), 45);
    assert.equal(total(t9), 162);
    assert.equal(outerLeftKey(.Held(shared)), 3);
    assert.equal(outerLeftKey(.Empty), 0);
}
"#;
    passes_with("boxed-three-variant", prelude, test, 1);

    #[cfg(feature = "backend-llvm")]
    if crate::llvm::can_execute().is_none() {
        let release_src = r#"from "core/io" import * as io;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout };

enum Mark { On, Off }
struct Pad8 { a: Int, b: Int, c: Int, d: Int, e: Int, f: Int, g: Int, h: Int }
struct Pad32 { p1: Pad8, p2: Pad8, p3: Pad8, p4: Pad8 }

enum HugeTree {
    Leaf,
    Wrap(HugeTree),
    Branch { mark: Mark, left: HugeTree, key: Int, pad: Pad32, right: HugeTree },
}

fn isOn(t: HugeTree): Bool {
    match (t) {
        .Branch { mark: .On, .. } => true,
        _ => false,
    }
}

fn leapRebuild(t: HugeTree, flag: Bool): HugeTree {
    match (t) {
        .Leaf => .Leaf,
        .Wrap(inner) => .Wrap(inner),
        .Branch { mark, left, key, pad, right } => {
            let bump = if (flag) { 10 } else { 20 };
            if (key > 2) {
                if (isOn(right)) {
                    .Branch { mark, left, key: key + bump, pad, right: leapRebuild(right, !flag) }
                } else {
                    .Branch { mark, left, key: key + bump, pad, right: leapRebuild(right, !flag) }
                }
            } else {
                if (isOn(left)) {
                    .Branch { mark, left: leapRebuild(left, !flag), key: key + bump, pad, right }
                } else {
                    .Branch { mark, left: leapRebuild(left, !flag), key: key + bump, pad, right }
                }
            }
        },
    }
}

fn total(t: HugeTree): Int {
    match (t) {
        .Leaf => 0,
        .Wrap(inner) => 100 + total(inner),
        .Branch { mark: _, left, key, pad, right } => key + pad.p1.a + total(left) + total(right),
    }
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
    let z = Pad8 { a: 1, b: 0, c: 0, d: 0, e: 0, f: 0, g: 0, h: 0 };
    let pad = Pad32 { p1: z, p2: z, p3: z, p4: z };
    let t: HugeTree = .Branch {
        mark: .On,
        left: .Branch { mark: .Off, left: .Leaf, key: 1, pad, right: .Leaf },
        key: 3,
        pad,
        right: .Wrap(.Leaf),
    };
    let t2 = leapRebuild(t, true);
    io.println(ctx, "${total(t2)}").mapErr(fn(_e) => "stdout")
}
"#;
        let (_dir, binary) = crate::shared::buri_built(
            "boxed-three-variant",
            "release",
            release_src,
            &["--release"],
        );
        let out = crate::shared::ran(&binary);
        assert_eq!(out.status, 0, "stderr:\n{}", out.stderr);
        assert_eq!(out.stdout, "116\n");
    }
}
