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
