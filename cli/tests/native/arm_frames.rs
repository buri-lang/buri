//! A function's dev frame holds what its deepest path needs, not every arm it
//! has. Each program recurses 65,536 calls deep through a function with many
//! arms that never run, which overflowed the dev stack when each arm added to
//! the frame. Release builds already ran them.

use crate::shared::ran;

/// Builds `source` on every native backend built in and checks it prints
/// `want` and exits 0.
fn prints(name: &str, source: &str, want: &str) {
    for (backend, build) in crate::e2e::probed_backends() {
        let out = ran(&build(name, source));
        assert_eq!(
            (out.status, out.stdout.as_str()),
            (0, want),
            "{backend}: stderr {}",
            out.stderr
        );
    }
}

/// `fold` matches on four arms and has `combine` and `combineValue`, with
/// their own nested matches, written into it.
#[test]
fn a_recursion_through_match_arms_and_helpers_prints() {
    prints("arm-frames-fold", FOLD, "total 2147516416\n");
}

/// `fold` has `foldAdd` and `foldMul` written into it, each matching a pair
/// on three nested patterns. Most of its values are read only in the block
/// that makes them, and the blocks below lay theirs over them.
#[test]
fn a_recursion_through_pair_matches_prints() {
    prints("arm-frames-pairs", PAIRS, "total 1431721301\n");
}

/// Ten `else if` branches that never run, each with six values.
#[test]
fn a_recursion_past_untaken_branches_prints() {
    prints("arm-frames-branches", BRANCHES, "65536\n");
}

/// The same branches, each calling back in its tail, so `down` is a loop.
#[test]
fn a_loop_past_untaken_branches_prints() {
    prints("arm-frames-loop", LOOP, "65536\n");
}

/// Matches nested two deep in arms that never run.
#[test]
fn a_recursion_past_nested_matches_prints() {
    prints("arm-frames-nested", NESTED, "65536\n");
}

/// `mix`, `pick`, `shift` and `scale` are each called once, so their arms
/// are written into `down`.
#[test]
fn a_recursion_through_helpers_with_many_arms_prints() {
    prints("arm-frames-helpers", HELPERS, "65536\n");
}

/// `insert`'s arms share their slots, while `s.words`, read in the entry, is
/// read again in the arms below it.
#[test]
fn a_field_read_before_the_arms_reads_right_in_them() {
    prints("arm-frames-fields", FIELDS, "0 3 162466\n");
}

const FOLD: &str = r#"
from "core/io" import * as io;
from "native" import { NativeHost };

enum Expr {
    Add(Expr, Expr),
    Mul(Expr, Expr),
    Val(Int),
    Var(Int),
}

fn spine(n: Int, acc: Expr): Expr {
    if (n == 0) { acc } else { spine(n - 1, Expr.Add(Expr.Var(n), acc)) }
}

fn total(e: Expr): Int {
    match (e) {
        .Add(l, r) => total(l) + total(r),
        .Mul(l, r) => total(l) * total(r),
        .Val(v) => v,
        .Var(v) => v,
    }
}

fn combine(a: Expr, b: Expr): Expr {
    match (a) {
        .Val(x) => combineValue(x, b),
        _ => Expr.Add(a, b),
    }
}

fn combineValue(x: Int, b: Expr): Expr {
    match (b) {
        .Val(y) => Expr.Val(x + y),
        .Add(l, r) => match (l) {
            .Val(y) => Expr.Add(Expr.Val(x + y), r),
            _ => match (r) {
                .Val(y) => Expr.Add(Expr.Val(x + y), l),
                _ => Expr.Add(Expr.Val(x), b),
            },
        },
        _ => Expr.Add(Expr.Val(x), b),
    }
}

fn fold(e: Expr): Expr {
    match (e) {
        .Add(l, r) => combine(fold(l), fold(r)),
        .Mul(l, r) => Expr.Mul(fold(l), fold(r)),
        _ => e,
    }
}

export fn main(host: NativeHost): Result<(), Str> {
    let e = spine(65536, Expr.Val(0));
    let _ = io.println(host.stdout, "total ${total(fold(e))}").ignore();
    .Ok(())
}
"#;

const PAIRS: &str = r#"
from "core/io" import * as io;
from "native" import { NativeHost };

enum Expr {
    Add(Expr, Expr),
    Mul(Expr, Expr),
    Val(Int),
    Var(Int),
}

fn spine(n: Int, acc: Expr): Expr {
    if (n == 0) {
        acc
    } else if (n % 3 == 0) {
        spine(n - 1, Expr.Add(Expr.Val(n % 5), acc))
    } else {
        spine(n - 1, Expr.Add(Expr.Var(n), acc))
    }
}

fn total(e: Expr): Int {
    match (e) {
        .Add(l, r) => total(l) + total(r),
        .Mul(l, r) => total(l) * total(r),
        .Val(v) => v,
        .Var(v) => v,
    }
}

fn foldAdd(x1: Expr, x2: Expr): Expr {
    match ((x1, x2)) {
        (.Val(a), .Val(b)) => Expr.Val(a + b),
        (.Val(a), .Add(.Val(b), x)) => Expr.Add(Expr.Val(a + b), x),
        (.Val(a), .Add(x, .Val(b))) => Expr.Add(Expr.Val(a + b), x),
        _ => Expr.Add(x1, x2),
    }
}

fn foldMul(x1: Expr, x2: Expr): Expr {
    match ((x1, x2)) {
        (.Val(a), .Val(b)) => Expr.Val(a * b),
        (.Val(a), .Mul(.Val(b), x)) => Expr.Mul(Expr.Val(a * b), x),
        (.Val(a), .Mul(x, .Val(b))) => Expr.Mul(Expr.Val(a * b), x),
        _ => Expr.Mul(x1, x2),
    }
}

fn fold(e: Expr): Expr {
    match (e) {
        .Add(l, r) => foldAdd(fold(l), fold(r)),
        .Mul(l, r) => foldMul(fold(l), fold(r)),
        _ => e,
    }
}

export fn main(host: NativeHost): Result<(), Str> {
    let e = spine(65536, Expr.Val(0));
    let _ = io.println(host.stdout, "total ${total(fold(e))}").ignore();
    .Ok(())
}
"#;

const BRANCHES: &str = r#"
from "core/io" import * as io;
from "native" import { NativeHost };

fn down(n: Int, k: Int): Int {
    if (n == 0) {
        k
    } else if (k == 1) {
        let a0 = n * 3 + 1;
        let a1 = a0 * 3 + 2;
        let a2 = a1 * 3 + 3;
        let a3 = a2 * 3 + 4;
        let a4 = a3 * 3 + 5;
        let a5 = a4 * 3 + 6;
        down(n - 1, a5 % 7) + 1
    } else if (k == 2) {
        let a0 = n * 4 + 1;
        let a1 = a0 * 4 + 2;
        let a2 = a1 * 4 + 3;
        let a3 = a2 * 4 + 4;
        let a4 = a3 * 4 + 5;
        let a5 = a4 * 4 + 6;
        down(n - 1, a5 % 7) + 1
    } else if (k == 3) {
        let a0 = n * 5 + 1;
        let a1 = a0 * 5 + 2;
        let a2 = a1 * 5 + 3;
        let a3 = a2 * 5 + 4;
        let a4 = a3 * 5 + 5;
        let a5 = a4 * 5 + 6;
        down(n - 1, a5 % 7) + 1
    } else if (k == 4) {
        let a0 = n * 6 + 1;
        let a1 = a0 * 6 + 2;
        let a2 = a1 * 6 + 3;
        let a3 = a2 * 6 + 4;
        let a4 = a3 * 6 + 5;
        let a5 = a4 * 6 + 6;
        down(n - 1, a5 % 7) + 1
    } else if (k == 5) {
        let a0 = n * 7 + 1;
        let a1 = a0 * 7 + 2;
        let a2 = a1 * 7 + 3;
        let a3 = a2 * 7 + 4;
        let a4 = a3 * 7 + 5;
        let a5 = a4 * 7 + 6;
        down(n - 1, a5 % 7) + 1
    } else if (k == 6) {
        let a0 = n * 8 + 1;
        let a1 = a0 * 8 + 2;
        let a2 = a1 * 8 + 3;
        let a3 = a2 * 8 + 4;
        let a4 = a3 * 8 + 5;
        let a5 = a4 * 8 + 6;
        down(n - 1, a5 % 7) + 1
    } else if (k == 7) {
        let a0 = n * 9 + 1;
        let a1 = a0 * 9 + 2;
        let a2 = a1 * 9 + 3;
        let a3 = a2 * 9 + 4;
        let a4 = a3 * 9 + 5;
        let a5 = a4 * 9 + 6;
        down(n - 1, a5 % 7) + 1
    } else if (k == 8) {
        let a0 = n * 10 + 1;
        let a1 = a0 * 10 + 2;
        let a2 = a1 * 10 + 3;
        let a3 = a2 * 10 + 4;
        let a4 = a3 * 10 + 5;
        let a5 = a4 * 10 + 6;
        down(n - 1, a5 % 7) + 1
    } else if (k == 9) {
        let a0 = n * 11 + 1;
        let a1 = a0 * 11 + 2;
        let a2 = a1 * 11 + 3;
        let a3 = a2 * 11 + 4;
        let a4 = a3 * 11 + 5;
        let a5 = a4 * 11 + 6;
        down(n - 1, a5 % 7) + 1
    } else if (k == 10) {
        let a0 = n * 12 + 1;
        let a1 = a0 * 12 + 2;
        let a2 = a1 * 12 + 3;
        let a3 = a2 * 12 + 4;
        let a4 = a3 * 12 + 5;
        let a5 = a4 * 12 + 6;
        down(n - 1, a5 % 7) + 1
    } else {
        down(n - 1, k) + 1
    }
}

export fn main(host: NativeHost): Result<(), Str> {
    let _ = io.println(host.stdout, "${down(65536, 0)}").ignore();
    .Ok(())
}
"#;

const LOOP: &str = r#"
from "core/io" import * as io;
from "native" import { NativeHost };

fn down(n: Int, k: Int): Int {
    if (n == 0) {
        k
    } else if (k == 1) {
        let a0 = n * 3 + 1;
        let a1 = a0 * 3 + 2;
        let a2 = a1 * 3 + 3;
        let a3 = a2 * 3 + 4;
        let a4 = a3 * 3 + 5;
        let a5 = a4 * 3 + 6;
        down(n + 1, a5 % 7)
    } else if (k == 2) {
        let a0 = n * 4 + 1;
        let a1 = a0 * 4 + 2;
        let a2 = a1 * 4 + 3;
        let a3 = a2 * 4 + 4;
        let a4 = a3 * 4 + 5;
        let a5 = a4 * 4 + 6;
        down(n + 1, a5 % 7)
    } else if (k == 3) {
        let a0 = n * 5 + 1;
        let a1 = a0 * 5 + 2;
        let a2 = a1 * 5 + 3;
        let a3 = a2 * 5 + 4;
        let a4 = a3 * 5 + 5;
        let a5 = a4 * 5 + 6;
        down(n + 1, a5 % 7)
    } else if (k == 4) {
        let a0 = n * 6 + 1;
        let a1 = a0 * 6 + 2;
        let a2 = a1 * 6 + 3;
        let a3 = a2 * 6 + 4;
        let a4 = a3 * 6 + 5;
        let a5 = a4 * 6 + 6;
        down(n + 1, a5 % 7)
    } else if (k == 5) {
        let a0 = n * 7 + 1;
        let a1 = a0 * 7 + 2;
        let a2 = a1 * 7 + 3;
        let a3 = a2 * 7 + 4;
        let a4 = a3 * 7 + 5;
        let a5 = a4 * 7 + 6;
        down(n + 1, a5 % 7)
    } else if (k == 6) {
        let a0 = n * 8 + 1;
        let a1 = a0 * 8 + 2;
        let a2 = a1 * 8 + 3;
        let a3 = a2 * 8 + 4;
        let a4 = a3 * 8 + 5;
        let a5 = a4 * 8 + 6;
        down(n + 1, a5 % 7)
    } else if (k == 7) {
        let a0 = n * 9 + 1;
        let a1 = a0 * 9 + 2;
        let a2 = a1 * 9 + 3;
        let a3 = a2 * 9 + 4;
        let a4 = a3 * 9 + 5;
        let a5 = a4 * 9 + 6;
        down(n + 1, a5 % 7)
    } else if (k == 8) {
        let a0 = n * 10 + 1;
        let a1 = a0 * 10 + 2;
        let a2 = a1 * 10 + 3;
        let a3 = a2 * 10 + 4;
        let a4 = a3 * 10 + 5;
        let a5 = a4 * 10 + 6;
        down(n + 1, a5 % 7)
    } else if (k == 9) {
        let a0 = n * 11 + 1;
        let a1 = a0 * 11 + 2;
        let a2 = a1 * 11 + 3;
        let a3 = a2 * 11 + 4;
        let a4 = a3 * 11 + 5;
        let a5 = a4 * 11 + 6;
        down(n + 1, a5 % 7)
    } else if (k == 10) {
        let a0 = n * 12 + 1;
        let a1 = a0 * 12 + 2;
        let a2 = a1 * 12 + 3;
        let a3 = a2 * 12 + 4;
        let a4 = a3 * 12 + 5;
        let a5 = a4 * 12 + 6;
        down(n + 1, a5 % 7)
    } else {
        down(n - 1, k) + 1
    }
}

export fn main(host: NativeHost): Result<(), Str> {
    let _ = io.println(host.stdout, "${down(65536, 0)}").ignore();
    .Ok(())
}
"#;

const NESTED: &str = r#"
from "core/io" import * as io;
from "native" import { NativeHost };

enum Shape {
    Dot,
    Pair(Int, Int),
    Many(Int, Int, Int, Int),
}

fn walk(n: Int, s: Shape): Int {
    if (n == 0) {
        0
    } else {
        match (s) {
            .Dot => 1 + walk(n - 1, s),
            .Pair(a, b) => match (a) {
                0 => 1 + walk(n - 1, .Many(b, b + 1, b + 2, b + 3)),
                1 => 2 + walk(n - 1, .Pair(b * 2, b * 3)),
                _ => match (b) {
                    0 => 3 + walk(n - 1, .Many(a, a * 2, a * 3, a * 4)),
                    _ => 4 + walk(n - 1, .Pair(a + b, a * b)),
                },
            },
            .Many(a, b, c, d) => match ((a, b)) {
                (0, _) => 5 + walk(n - 1, .Many(b, c, d, a)),
                (_, 0) => 6 + walk(n - 1, .Many(c, d, a, b)),
                _ => match ((c, d)) {
                    (0, 0) => 7 + walk(n - 1, .Pair(a * c, b * d)),
                    _ => 8 + walk(n - 1, .Many(a + b, b + c, c + d, d + a)),
                },
            },
        }
    }
}

export fn main(host: NativeHost): Result<(), Str> {
    let _ = io.println(host.stdout, "${walk(65536, .Dot)}").ignore();
    .Ok(())
}
"#;

const HELPERS: &str = r#"
from "core/io" import * as io;
from "native" import { NativeHost };

fn pick(k: Int, x: Int): Int {
    match (k) {
        0 => x + 1,
        1 => shift(x, x * 3 + 1, x * 5 + 2),
        2 => shift(x * 7 + 3, x * 11 + 4, x * 13 + 5),
        _ => scale(x, x * 17 + 6),
    }
}

fn shift(a: Int, b: Int, c: Int): Int {
    match (a % 3) {
        0 => a * b + c,
        1 => b * c + a,
        _ => c * a + b,
    }
}

fn scale(a: Int, b: Int): Int {
    match (b % 4) {
        0 => a * 19 + b * 23 + 7,
        1 => a * 29 + b * 31 + 8,
        2 => a * 37 + b * 41 + 9,
        _ => a * 43 + b * 47 + 10,
    }
}

fn mix(k: Int, x: Int): Int {
    match (k) {
        0 => x,
        1 => x * 53 + 11,
        2 => x * 59 + 12,
        3 => x * 61 + 13,
        _ => x * 67 + 14,
    }
}

fn down(n: Int, k: Int): Int {
    if (n == 0) {
        0
    } else {
        mix(k, pick(k, down(n - 1, k)))
    }
}

export fn main(host: NativeHost): Result<(), Str> {
    let _ = io.println(host.stdout, "${down(65536, 0)}").ignore();
    .Ok(())
}
"#;

const FIELDS: &str = r#"
from "core/io" import * as io;
from "core/bits" import * as bits;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator };

struct Set {
    base: Int,
    words: [U64],
}

fn wordOf(p: U64): Int {
    bits.shiftRightU64(p, 6).wrapToI64()
}

fn bitOf(p: U64): U64 {
    bits.shiftLeftU64(1, (p & 63).wrapToI64())
}

fn zeros<C: Allocator>(ctx: C, count: Int): [U64] {
    list.repeat(ctx, 0, count)
}

fn wordAt(s: Set, at: Int): U64 {
    s.words.get(at - s.base).withDefault(0)
}

fn insert<C: Allocator>(ctx: C, s: Set, p: U64): Set {
    let (at, bit) = (wordOf(p), bitOf(p));
    let i = at - s.base;
    if (s.words.isEmpty()) {
        Set { base: at, words: [bit] }
    } else if (i < 0) {
        let front = [bit].concat(ctx, zeros(ctx, -i - 1));
        Set { base: at, words: front.concat(ctx, s.words) }
    } else if (i >= s.words.length()) {
        let grown = s.words.concat(ctx, zeros(ctx, i - s.words.length()));
        Set { base: s.base, words: grown.push(ctx, bit) }
    } else {
        let old = wordAt(s, at);
        if (old & bit != 0) {
            s
        } else {
            Set { base: s.base, words: s.words.replaceAt(ctx, i, old | bit) }
        }
    }
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc };
    let ps: [U64] = [130, 3, 64, 3, 63, 65, 0, 130];
    let s = ps.foldCtx(ctx, fn(c, acc: Set, m) => insert(c, acc, m), Set { base: 0, words: list.empty<U64>() });
    let w = s.words.fold(fn(acc, x) => acc * 7 + bits.popCountU64(x) * 1000 + (x & 1023).wrapToI64(), 0);
    let _ = io.println(host.stdout, "${s.base} ${s.words.length()} ${w}").ignore();
    .Ok(())
}
"#;
