//! End-to-end tests for Buri's static verifier (`buri verify`), dev runtime
//! contract traps, and `--release` verification gating + check elision.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "integration test harness"
)]

use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "buri-verify-e2e-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let me = Self { root };
        me.write("REPO.buri", "");
        me
    }

    fn write(&self, rel: &str, content: &str) {
        let p = self.root.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(p, content).unwrap();
    }

    fn buri(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_buri"))
            .args(args)
            .current_dir(&self.root)
            .output()
            .expect("spawn buri")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn write_native_app(s: &Scratch, main_buri: &str) {
    s.write(
        "cmd/app/BUILD.buri",
        r#"binary {
    outputs: [{ platform: "native" }]
}
"#,
    );
    s.write("cmd/app/main.buri", main_buri);
}

fn write_node_app(s: &Scratch, main_buri: &str) {
    s.write(
        "cmd/app/BUILD.buri",
        r#"binary {
    outputs: [{ platform: "node" }]
}
"#,
    );
    s.write("cmd/app/main.buri", main_buri);
}

fn assert_lib_verifies(label: &str, src: &str) {
    let s = Scratch::new(label);
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write("lib/m/lib.buri", src);
    let out = s.buri(&["verify", "//lib/m"]);
    assert!(
        out.status.success(),
        "{label}: expected buri verify to pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

fn assert_lib_fails_verify(label: &str, src: &str) {
    let s = Scratch::new(label);
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write("lib/m/lib.buri", src);
    let out = s.buri(&["build", "--release", "//lib/m"]);
    assert!(
        !out.status.success(),
        "{label}: expected release build to fail verification"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("verification-failed"),
        "{label}: expected [verification-failed], got:\n{stderr}"
    );
}

#[test]
fn verify_accepts_contracts_invariants_termination_and_io() {
    let s = Scratch::new("ok");
    write_native_app(
        &s,
        r#"from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout };

export struct PageSize {
    export value: Int,
    invariant (1 <= self.value && self.value <= 100),
}

export struct Span {
    export start: Int,
    export end: Int,
    invariant (self.start >= 0),
    invariant (self.start <= self.end),
}

export fn parsePageSize(raw: Int): Option<PageSize> {
    if (1 <= raw && raw <= 100) {
        .Some(PageSize { value: raw })
    } else {
        .None
    }
}

export fn clamp(x: Int, lo: Int, hi: Int): Int
    requires (lo <= hi)
    ensures (lo <= return && return <= hi)
{
    if (x < lo) {
        lo
    } else if (x > hi) {
        hi
    } else {
        x
    }
}

export fn firstOr(xs: [Int], fallback: Int): Int {
    if (xs.length() > 0) {
        xs.at(0)
    } else {
        fallback
    }
}

export fn binarySearchGo(xs: [Int], target: Int, lo: Int, hi: Int): Option<Int>
    requires (0 <= lo && lo <= hi && hi <= xs.length())
    recurses (hi - lo decreases)
    terminates (lo == hi)
{
    if (lo == hi) {
        .None
    } else {
        let mid = lo + (hi - lo) / 2;
        let v = xs.at(mid);
        if (v == target) {
            .Some(mid)
        } else if (v < target) {
            binarySearchGo(xs, target, mid + 1, hi)
        } else {
            binarySearchGo(xs, target, lo, mid)
        }
    }
}

export fn logClamped<C: Stdout>(ctx: C, x: Int, lo: Int, hi: Int): Int
    requires (lo <= hi)
    ensures (lo <= return && return <= hi)
{
    let c = clamp(x, lo, hi);
    let () = io.println(ctx, "${c}").ignore();
    c
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
    };
    let ps = parsePageSize(25);
    let sp = Span { start: 2, end: 5 };
    let v = logClamped(ctx, 150, sp.start, sp.end);
    let xs = [1, 3, 5, 7, 9];
    let hit = binarySearchGo(xs, 7, 0, xs.length());
    let first = firstOr(xs, 0);
    let () = match ((ps, hit)) {
        (.Some(p), .Some(i)) => io.println(ctx, "${p.value},${v},${i},${first}").ignore(),
        _ => io.println(ctx, "none").ignore(),
    };
    .Ok(())
}
"#,
    );

    let out = s.buri(&["verify", "//..."]);
    assert!(
        out.status.success(),
        "expected buri verify to succeed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
fn verify_rejects_unproved_requires_ensures_invariant_and_at() {
    let cases = [
        (
            "bad-at",
            r#"from "native" import { NativeHost };
export fn bad(xs: [Int], i: Int): Int {
    xs.at(i)
}
export fn main(_host: NativeHost): Result<(), Str> {
    let _ = bad([1, 2], 0);
    .Ok(())
}
"#,
        ),
        (
            "bad-ensures",
            r#"from "native" import { NativeHost };
export fn bad(x: Int): Int
    ensures (return >= 0)
{
    x
}
export fn main(_host: NativeHost): Result<(), Str> {
    let _ = bad(1);
    .Ok(())
}
"#,
        ),
        (
            "bad-invariant",
            r#"from "native" import { NativeHost };
export struct Pos {
    export value: Int,
    invariant (self.value > 0),
}
export fn make(x: Int): Pos {
    Pos { value: x }
}
export fn main(_host: NativeHost): Result<(), Str> {
    let _ = make(1);
    .Ok(())
}
"#,
        ),
        (
            "bad-requires-call",
            r#"from "native" import { NativeHost };
export fn needPos(x: Int): Int
    requires (x > 0)
{
    x
}
export fn caller(n: Int): Int {
    needPos(n)
}
export fn main(_host: NativeHost): Result<(), Str> {
    let _ = caller(1);
    .Ok(())
}
"#,
        ),
    ];

    for (name, src) in cases {
        let s = Scratch::new(name);
        write_native_app(&s, src);
        let out = s.buri(&["verify", "//..."]);
        assert!(
            !out.status.success(),
            "{name}: expected buri verify to fail"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("verification-failed"),
            "{name}: expected [verification-failed], got:\n{stderr}"
        );
    }
}

#[test]
fn dev_build_traps_on_violated_requires_invariant_and_at() {
    let s1 = Scratch::new("trap-requires");
    write_native_app(
        &s1,
        r#"from "native" import { NativeHost };
export fn needPos(x: Int): Int
    requires (x > 0)
{
    x
}
export fn main(_host: NativeHost): Result<(), Str> {
    let _ = needPos(-5);
    .Ok(())
}
"#,
    );
    let out1 = s1.buri(&["run", "//cmd/app"]);
    assert!(
        !out1.status.success(),
        "expected dev run to trap on requires"
    );
    let err1 = String::from_utf8_lossy(&out1.stderr);
    assert!(
        err1.contains("precondition violated"),
        "expected precondition violated trap, got:\n{err1}"
    );

    let s2 = Scratch::new("trap-invariant");
    write_native_app(
        &s2,
        r#"from "native" import { NativeHost };
export struct Pos {
    export value: Int,
    invariant (self.value > 0),
}
export fn main(_host: NativeHost): Result<(), Str> {
    let _ = Pos { value: 0 };
    .Ok(())
}
"#,
    );
    let out2 = s2.buri(&["run", "//cmd/app"]);
    assert!(
        !out2.status.success(),
        "expected dev run to trap on invariant"
    );
    let err2 = String::from_utf8_lossy(&out2.stderr);
    assert!(
        err2.contains("struct invariant violated"),
        "expected struct invariant violated trap, got:\n{err2}"
    );

    let s3 = Scratch::new("trap-at");
    write_native_app(
        &s3,
        r#"from "native" import { NativeHost };
export fn main(_host: NativeHost): Result<(), Str> {
    let xs = [10, 20];
    let _ = xs.at(5);
    .Ok(())
}
"#,
    );
    let out3 = s3.buri(&["run", "//cmd/app"]);
    assert!(
        !out3.status.success(),
        "expected dev run to trap on list.at"
    );
    let err3 = String::from_utf8_lossy(&out3.stderr);
    assert!(
        err3.contains("index out of bounds"),
        "expected index out of bounds trap, got:\n{err3}"
    );
}

#[test]
fn release_build_gates_on_verification_and_builds_verified_js() {
    let bad = Scratch::new("release-gate-bad");
    write_node_app(
        &bad,
        r#"from "node" import { NodeHost };
export fn bad(xs: [Int], i: Int): Int {
    xs.at(i)
}
export fn main(_host: NodeHost): Result<(), Str> {
    let _ = bad([1], 0);
    .Ok(())
}
"#,
    );
    let out = bad.buri(&["build", "--release", "--output=node", "//cmd/app"]);
    assert!(
        !out.status.success(),
        "expected release build to reject unverified list.at"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("verification-failed"),
        "expected [verification-failed], got:\n{stderr}"
    );

    let good = Scratch::new("release-gate-good");
    write_node_app(
        &good,
        r#"from "core/io" import * as io;
from "node" import { NodeHost };
from "platform/effect" import { Stdout };

export fn getChecked(xs: [Int], i: Int): Int
    requires (0 <= i && i < xs.length())
{
    xs.at(i)
}

export fn main(host: NodeHost): Result<(), Str> {
    let ctx = context {
        Stdout: host.stdout,
    };
    let xs = [10, 20, 30];
    let v = getChecked(xs, 1);
    let () = io.println(ctx, "${v}").ignore();
    .Ok(())
}
"#,
    );
    let out = good.buri(&["run", "--release", "--output=node", "//cmd/app"]);
    assert!(
        out.status.success(),
        "expected verified release JS run to succeed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "20");

    let dev_js = good.buri(&["build", "--output=node", "//cmd/app"]);
    assert!(
        dev_js.status.success(),
        "expected dev JS build to succeed:\nstderr:\n{}",
        String::from_utf8_lossy(&dev_js.stderr),
    );
}

#[test]
fn verify_arithmetic_intervals_and_differences() {
    assert_lib_verifies(
        "arith-domain",
        r#"export struct Empty {}

export fn isOk(x: Int): Bool {
    x >= 0
}

fn isPairOk(a: Int, b: Int): Bool {
    a <= b
}

export fn useArithmeticAndBounds(a: Int, b: Int, u: U64): Int
    requires (0 <= a && a <= 100 && 1 <= b && b <= 50 && u >= 1 && u <= 100)
    ensures (return >= 0)
{
    let sum = a + b;
    let diff = sum - a;
    let prodConst = 3 * a;
    let prodVar = a * b;
    let neg = -a;
    let q = a / 2;
    let q2 = a / b;
    let r = a % b;
    let uq = u / 2;
    let ur = u % 2;
    let _ = (diff, prodConst, prodVar, neg, q, q2, r, uq, ur);
    let same = if (a > 10) { 5 } else { 5 };
    let dead = if (a < 0) { -10 } else { same };
    dead
}

export fn useIntervalDiv(a: Int): Int
    requires (a >= 2 && a <= 10)
    ensures (return >= 0 && return < a)
{
    let half = a / 2;
    half
}

export fn useInlineDiv(a: Int, b: Int): Int
    requires (a >= 2 && a <= 10 && b >= 1 && b <= 5)
    ensures (a / b >= 0)
{
    let _ = a / 2;
    a
}

export fn useDiffShifted(a: Int, b: Int): Int
    requires (a <= b + 2 && b <= 10)
    ensures (return - 2 <= 10)
{
    a
}

export fn useLtConst(a: Int): Int
    requires (0 < a && a < 10)
    ensures (1 <= return && return <= 9)
{
    a
}

export fn useNegativeConst(a: Int): Int
    requires (a == -5)
    ensures (return == -5)
{
    a
}

export fn useSubBounds(a: Int, b: Int): Int
    requires (10 <= a && a <= 20 && 1 <= b && b <= 5)
    ensures (5 <= return && return <= 19)
{
    a - b
}

export fn useNonNegMul(a: Int, b: Int): Int
    requires (0 <= a && a <= 10 && 0 <= b && b <= 20)
    ensures (0 <= return && return <= 200)
{
    a * b
}

export fn useConstMul(a: Int): Int
    requires (2 <= a && a <= 5)
    ensures (6 <= return && return <= 15)
{
    3 * a
}

export fn useRightAndZeroMul(a: Int): Int
    requires (a >= 0)
    ensures (a * 3 == 3 * a && 0 * a == 0)
{
    a
}

export fn useMidVariants(lo: Int, hi: Int, a: Int, x: Int, b: Int): Int
    requires (0 <= lo && lo <= hi && x < hi && b != 0)
    ensures (return >= 0)
{
    let _m1 = lo + a / 2;
    let _m2 = if (a >= 0) { lo + a / 2 } else { 0 };
    let _m3 = lo + (hi - x) / 2;
    let _m4 = lo + (hi - lo) / 2;
    let _q1 = a / b;
    let _q2 = if (a >= 0) { a / b } else { 0 };
    let _r1 = if (a >= 0) { a % b } else { 0 };
    let _q3 = a / (b + 1);
    let _e = Empty {};
    let _eqs = "a" == "b";
    let fv: F64 = 1.5;
    let _nf = -fv;
    1
}

export fn useEqLinearTransNeLt(a: Int, b: Int, c: Int, x: Int): Int
    requires (x == a + 1 && a != b && a <= c && c <= b)
    ensures (x == 1 + a && a < b)
{
    a
}

export fn useTransLtToNe(a: Int, b: Int, c: Int): Int
    requires (a < c && c < b)
    ensures (a != b)
{
    a
}

export fn useSymLeNe(a: Int, b: Int): Int
    requires (b <= a && a != b)
    ensures (b < a)
{
    a
}

export fn useConstEq(x: Int): Int
    requires (5 == x)
    ensures (x == 5 && x >= 5 && x <= 5)
{
    x
}

export fn useBoolSubstAndCong(x: Int, y: Int, z: Int, w: Int, b1: Bool, b2: Bool): Int
    requires (x == y && z == w && isOk(x) && !isOk(z) && isPairOk(x, z) && b1 && b1 == b2)
    ensures (isOk(y) && !isOk(w) && isPairOk(y, w) && b2)
{
    x
}

export fn useContradictions(x: Int, y: Int): Int
    requires (x <= 5 && x >= 10)
    ensures (return == 42)
{
    x + y
}

export fn useEqNeContradiction(x: Int, y: Int): Int
    requires (x == y && x != y)
    ensures (return == 99)
{
    0
}

export fn useNeEqContradiction(x: Int, y: Int): Int
    requires (x != y && x == y)
    ensures (return == 99)
{
    0
}

export fn useBoolContradiction(x: Int): Int
    requires (isOk(x) && !isOk(x))
    ensures (return == 99)
{
    0
}

export fn useBoolContradictionRev(x: Int): Int
    requires (!isOk(x) && isOk(x))
    ensures (return == 99)
{
    0
}

export fn useDeadBranchAndLtSelf(x: Int, xs: [Int]): Int
    requires (x < x)
{
    xs.at(99)
}

export fn useDeadIfBranches(x: Int, xs: [Int]): Int
    requires (true)
    ensures (return >= 0)
    ensures (forall (k: Int) (k < k => k == 99))
    ensures (if (x < x) { false } else { true })
{
    if (x < x) {
        xs.at(99)
    } else if (false) {
        xs.at(88)
    } else {
        1
    }
}

export fn useUnreachableBranches(x: Int, y: Int): Int
    requires (x >= 0 && y < 0)
    ensures (return >= 0)
{
    let a = if (x < 0) { -1 } else { x };
    if (y < 0) { a } else { -2 }
}

export fn useUnreachableReturnIfThen(x: Int): Int
    requires (x >= 0)
    ensures (return >= 0)
{
    if (x < 0) { -1 } else { x }
}

export fn useUnreachableReturnIfElse(x: Int): Int
    requires (x < 0)
    ensures (return >= 0)
{
    if (x < 0) { 1 } else { -1 }
}

export fn useNegUnreachable(x: Int): Int
    requires (false)
    ensures (!isOk(x))
{
    0
}

export fn useUnitEnsures(): ()
    ensures (true)
{}
"#,
    );
}

#[test]
fn verify_quantifiers_lists_strings_and_patterns() {
    assert_lib_verifies(
        "quant-patterns",
        r#"export struct Range {
    export lo: Int,
    export hi: Int,
    invariant (self.lo >= 0),
    invariant (self.lo <= self.hi),
}

export enum Tree {
    Leaf(Int),
    Node(Tree, Tree),
}

export fn isOk(x: Int): Bool {
    x >= 0
}

export fn treeSize(t: Tree): Int {
    let _ = isOk(1);
    let dummy = 0;
    let _ = match (dummy) {
        0 => 1,
        _ => 0,
    };
    let _ = match (1 + 1) {
        _ => 0,
    };
    match (t) {
        .Leaf(_) => 1,
        .Node(l, r) => {
            let _ = match (l) {
                .Leaf(_) => 0,
                .Node(ll, _) => treeSize(ll),
            };
            treeSize(l) + treeSize(r)
        }
    }
}

export fn treeId(t: Tree): Int {
    match (t) {
        .Node(l, _) => treeId(l),
        other => 0,
    }
}

export fn listCount(xs: [Int]): Int {
    let _ = match (xs) {
        [..all] => 0,
    };
    match (xs) {
        [] => 0,
        [_, ..rest] => 1 + listCount(rest),
    }
}

export fn takeRange(r: Range): Int {
    r.lo
}

export fn rangeRec(r: Range, n: Int): Int {
    if (n <= 0) { r.lo } else { rangeRec(r, n - 1) }
}

export fn reqOnlyRec(n: Int): Int
    requires (n >= 0)
{
    if (n <= 0) { 0 } else { reqOnlyRec(n - 1) }
}

export fn useStructuralContracts(t: Tree, xs: [Int]): Int
    requires (treeSize(t) >= 0 && listCount(xs) >= 0 && treeId(t) >= 0)
{
    1
}

export fn useForallAndIsEmpty(xs: [Int], ys: [Str], s: Str, i: Int): Int
    requires (!xs.isEmpty() && !ys.isEmpty() && !s.isEmpty())
    requires (0 <= i && i < xs.length())
    requires (forall (k: Int) (0 <= k && k < xs.length() => xs.at(k) >= 0))
    ensures (return >= 0)
{
    let a = xs.at(i);
    let _ = ys.at(0);
    a
}

export fn useUnconditionalForall(xs: [Int], i: Int): Int
    requires (0 <= i && i < xs.length())
    requires (forall (k: Int) (k == k))
    ensures (forall (m: Int) (m >= 0 => m + 1 > 0))
    ensures (forall (m: Int) (m == m))
{
    xs.at(i)
}

export fn useForallTriggerSkip(xs: [Int], i: Int): Int
    requires (0 <= i && i < xs.length())
    requires (forall (k: Int) (k > 100 => xs.at(k) >= 0))
{
    xs.at(i)
}

export fn checkEmptyEnsures(xs: [Int], s: Str): Bool
    requires (xs.isEmpty() && s.isEmpty())
    ensures (xs.isEmpty() && s.isEmpty() && xs.length() == 0 && s.length() == 0)
{
    true
}

export fn useStrLen(s: Str): Int
    ensures (return >= 0)
{
    s.length()
}

export fn useGetAndPatterns(xs: [Int], i: Int, pair: (Int, Int), flag: Bool): Int
    requires (0 <= pair.0 && pair.0 <= 10)
    ensures (return >= 0)
{
    let fromGet = match (xs.get(i)) {
        .Some(_) => {
            let _ = xs.at(i);
            1
        },
        .None => 0,
    };
    let fromArr = match (xs) {
        [] => 0,
        [a] => if (a >= 0) { 1 } else { 0 },
        [_, _, ..] => 2,
    };
    let fromFlag = match (flag) {
        true => 1,
        false => 0,
    };
    let fromLit = match (pair.0) {
        -1 => 99,
        0 => 0,
        n if n > 0 => n,
        _ => 0,
    };
    let s1 = fromGet + fromArr;
    let s2 = fromFlag + fromLit;
    s1 + s2
}

export fn useEqualityAndStructs(x: Int, y: Int, z: Int): Int
    requires (x == y && y == z && isOk(x) && !isOk(-1))
    ensures (isOk(z) && !isOk(-1) && (x == z || x != z))
{
    let r = Range { lo: 1, hi: 5 };
    let r2 = Range { ..r, hi: r.hi + 1 };
    let _ = match (r2) {
        Range { lo, hi } => hi - lo,
    };
    let f = fn(rg: Range) => rg.hi - rg.lo;
    let _ = f(r2);
    let _ = isOk(z);
    if (x != z) {
        -1
    } else if (!isOk(z)) {
        -2
    } else {
        let _ = 1.5 + 2.5;
        let _ = !true;
        let _ = (x == y) || (y == z);
        0
    }
}

export fn useMatchEnsures(opt: Option<Int>): Int
    ensures (match (opt) {
        .Some(v) if v >= 0 => return >= 0,
        .Some(_) => return >= 0,
        .None => return >= 0,
    })
{
    match (opt) {
        .Some(v) if v >= 0 => v,
        .Some(_) => 0,
        .None => 0,
    }
}

export fn useIfEnsures(x: Int): Int
    ensures (if (x >= 0) { return >= 0 } else { return >= 0 })
{
    if (x >= 0) { x } else { 0 }
}

export fn useTryAndTemplate(r: Result<Range, Str>): Result<Int, Str>
    ensures (true)
{
    let rg = r?;
    let _ = "span:${rg.lo}";
    .Ok(rg.hi)
}

export fn useContractGetArrayAndOr(xs: [Int], ys: [Int], a: Int, b: Int, cond: Bool): Int
    requires (xs.get(0) == xs.get(0))
    requires (a > 0 || b > 0)
    requires (!(forall (k: Int) (k >= 0)))
    requires (!(if (cond) { xs } else { ys }).isEmpty())
    ensures (match (xs.get(0)) { .Some(_) => true, .None => true })
    ensures ([1, 2].length() == 2 && [if (cond) { 1 } else { 2 }].length() == 1)
    ensures (return >= 0 || return < -10)
    ensures (return < 0 || return >= 0)
{
    let _nonTermPrim = if (if (cond) { a } else { b } == a) { 1 } else { 2 };
    if (a < 0 || b < 0) {
        1
    } else if (match (cond) { true => true, false => false }) {
        2
    } else {
        3
    }
}

fn optInt(x: Int): Option<Int> {
    .Some(x)
}

export fn usePatternsAndUnboundedMatch(r: Range, t: Tree, x: Int, u: U128): Int
    requires (x == 1)
    ensures (return >= 0)
{
    let _ = match (r) {
        whole @ Range { lo, .. } => whole.hi + lo,
    };
    let _ = match (t) {
        .Leaf(v) => v,
        .Node(_, _) => 0,
    };
    let _ = match (optInt(x)) {
        .Some(v) => v,
        .None => 0,
    };
    let _ = match (u) {
        170141183460469231731687303715884105728 => 1,
        _ => 0,
    };
    let _uadd: U128 = u + 1;
    let _unb = match (t) {
        .Leaf(v) => v,
        .Node(_, _) => x,
    };
    match (x) {
        0 => 99,
        _ => 1,
    }
}
"#,
    );
}

#[test]
fn verify_soundness_rejects_fn_values_trait_requires_and_fake_list_fns() {
    // Passing a plain function (no `requires`) as a value and trait impls with `ensures` only pass.
    assert_lib_verifies(
        "sound-ok",
        r#"export trait NonNeg {
    fn nonNeg(self): Int;
}

export struct Boxed {
    export n: Int,
}

impl NonNeg for Boxed {
    fn nonNeg(self): Int
        ensures (return >= 0)
    {
        if (self.n >= 0) { self.n } else { 0 }
    }
}

fn plain(x: Int): Int {
    x + 1
}

export fn usePlainFnValue(x: Int): Int
    ensures (true)
{
    let f = plain;
    f(x)
}
"#,
    );

    // 1. User function named `length` is NOT confused with `core/list.length`.
    assert_lib_fails_verify(
        "sound-fake-length",
        r#"fn length(xs: [Int]): Int {
    -1
}

export fn bad(xs: [Int]): Int
    ensures (length(xs) >= 0)
{
    0
}
"#,
    );

    // 2. Passing a `requires`-bearing function as a first-class value is rejected.
    assert_lib_fails_verify(
        "sound-fn-value-requires",
        r#"export fn needPos(x: Int): Int
    requires (x > 0)
{
    x
}

export fn escape(): fn(Int) => Int {
    needPos
}
"#,
    );

    // 3. A trait `impl` method cannot declare extra `requires` clauses.
    assert_lib_fails_verify(
        "sound-trait-impl-requires",
        r#"export trait Bounds {
    fn bound(self, x: Int): Int;
}

export struct S {}

impl Bounds for S {
    fn bound(self, x: Int): Int
        requires (x >= 0)
    {
        x
    }
}
"#,
    );
}

#[test]
fn verify_termination_accepts_bounded_and_rejects_skipped_or_unbounded() {
    assert_lib_verifies(
        "term-ok",
        r#"export fn countUp(i: Int, n: Int): Int
    requires (0 <= i && i <= n)
    recurses (i increases)
    terminates (i == n)
    ensures (return >= 0)
{
    if (i == n) { 0 } else { 1 + countUp(i + 1, n) }
}

export fn callTerminatingInContract(n: Int): Int
    requires (n >= 0 && countUp(0, n) >= 0)
{
    n
}

export fn recIncLeftBound(i: Int, limit: Int): Int
    requires (0 <= i && i <= limit)
    recurses (i increases)
    terminates (limit <= i)
{
    if (limit <= i) { 0 } else { recIncLeftBound(i + 1, limit) }
}

export fn recDecRightFloor(n: Int): Int
    requires (n >= 0)
    recurses (n decreases)
    terminates (n <= 0)
{
    let _ = if (n < n) { recDecRightFloor(n - 1) } else { 0 };
    if (n <= 0) { 0 } else { recDecRightFloor(n - 1) }
}

export fn recDecLeftFloor(n: Int): Int
    requires (n >= 0)
    recurses (n decreases)
    terminates (0 >= n)
{
    if (0 >= n) { 0 } else { recDecLeftFloor(n - 1) }
}

export fn recDecEqFloor(n: Int): Int
    requires (n >= 5)
    recurses (n decreases)
    terminates (n == 5)
{
    if (n == 5) { 0 } else { recDecEqFloor(n - 1) }
}

export fn recDiffHiEqLo(lo: Int, hi: Int): Int
    requires (0 <= lo && lo <= hi)
    recurses (hi - lo decreases)
    terminates (hi == lo)
{
    if (hi == lo) { 0 } else { recDiffHiEqLo(lo + 1, hi) }
}

export fn recDiffLe(lo: Int, hi: Int): Int
    requires (0 <= lo)
    recurses (hi - lo decreases)
    terminates (hi <= lo)
{
    if (hi <= lo) { 0 } else { recDiffLe(lo + 1, hi) }
}

export fn deadRec(n: Int): Int
    requires (n < n)
    recurses (n decreases)
    terminates (n <= 0)
{
    deadRec(n - 1)
}
"#,
    );

    let bad_cases = [
        (
            "rec-no-base-check",
            r#"export fn bad(n: Int): Int
    requires (n >= 0)
    recurses (n decreases)
    terminates (n == 0)
{
    bad(n - 1)
}
"#,
        ),
        (
            "rec-wrong-direction-dec",
            r#"export fn bad(n: Int): Int
    requires (n >= 0)
    recurses (n decreases)
    terminates (n == 0)
{
    if (n == 0) { 0 } else { bad(n + 1) }
}
"#,
        ),
        (
            "rec-wrong-direction-inc",
            r#"export fn bad(i: Int, n: Int): Int
    requires (0 <= i && i <= n)
    recurses (i increases)
    terminates (i == n)
{
    if (i == n) { 0 } else { bad(i - 1, n) }
}
"#,
        ),
        (
            "rec-unbounded-inc",
            r#"export fn bad(i: Int, n: Int): Int
    recurses (i increases)
    terminates (i == n)
{
    if (i == n) { 0 } else { bad(i + 1, n) }
}
"#,
        ),
        (
            "rec-unbounded-dec",
            r#"export fn bad(i: Int, n: Int): Int
    recurses (i decreases)
    terminates (i == n)
{
    if (i == n) { 0 } else { bad(i - 1, n) }
}
"#,
        ),
        (
            "rec-skip-eq-dec",
            r#"export fn bad(n: Int): Int
    requires (n >= 5)
    recurses (n decreases)
    terminates (n == 5)
{
    if (n == 5) { 0 } else { bad(n - 2) }
}
"#,
        ),
        (
            "rec-skip-eq-inc",
            r#"export fn bad(i: Int, n: Int): Int
    requires (0 <= i && i <= n)
    recurses (i increases)
    terminates (i == n)
{
    if (i == n) { 0 } else { bad(i + 2, n) }
}
"#,
        ),
        (
            "rec-skip-eq-diff",
            r#"export fn bad(lo: Int, hi: Int): Int
    requires (0 <= lo && lo <= hi)
    recurses (hi - lo decreases)
    terminates (lo == hi)
{
    if (lo == hi) { 0 } else { bad(lo + 2, hi) }
}
"#,
        ),
        (
            "rec-moving-ceiling",
            r#"export fn bad(i: Int, n: Int): Int
    requires (0 <= i && i <= n)
    recurses (i increases)
    terminates (i >= n)
{
    if (i >= n) { 0 } else { bad(i + 1, n + 1) }
}
"#,
        ),
        (
            "rec-moving-floor",
            r#"export fn bad(n: Int, lo: Int): Int
    requires (lo <= n)
    recurses (n decreases)
    terminates (n <= lo)
{
    if (n <= lo) { 0 } else { bad(n - 1, lo - 1) }
}
"#,
        ),
        (
            "rec-non-prim-term",
            r#"fn isOk(x: Int): Bool { x >= 0 }
export fn bad(n: Int): Int
    recurses (n decreases)
    terminates (isOk(n))
{
    if (isOk(n)) { 0 } else { bad(n - 1) }
}
"#,
        ),
        (
            "rec-ne-term",
            r#"export fn bad(n: Int): Int
    recurses (n decreases)
    terminates (n != 0)
{
    if (n != 0) { 0 } else { bad(n - 1) }
}
"#,
        ),
        (
            "rec-non-term-measure",
            r#"export fn bad(n: Int): Int
    requires (n >= 0)
    recurses (if (n > 0) { n } else { 0 } decreases)
    terminates (n == 0)
{
    if (n == 0) { 0 } else { bad(n - 1) }
}
"#,
        ),
        (
            "rec-non-term-prim",
            r#"export fn bad(n: Int): Int
    requires (n >= 0)
    recurses (n decreases)
    terminates (if (n <= 0) { 0 } else { n } == 0)
{
    if (n <= 0) { 0 } else { bad(n - 1) }
}
"#,
        ),
    ];

    for (name, src) in bad_cases {
        assert_lib_fails_verify(name, src);
    }
}

#[test]
fn verify_cli_multi_target_builds_dev_guards_and_formatting() {
    let s = Scratch::new("cli-multi");
    s.write(
        "lib/math/BUILD.buri",
        "library {\n    visibility: [\"//visibility:public\"]\n}\n",
    );
    s.write(
        "lib/math/lib.buri",
        r#"export struct Empty {}

export struct AlwaysOk {
    invariant (true),
}

export struct AllNonNeg {
    export xs: [Int],
    invariant (forall (k: Int) (k == k)),
}

export struct Range {
    export lo: Int,
    export hi: Int,
    invariant (self.lo >= 0),
    invariant (self.lo <= self.hi),
}

export trait Bounds {
    fn bound(self, x: Int): Int
        requires (x >= 0);
}

export fn useConstMul(a: Int): Int
    requires (2 <= a && a <= 5)
    ensures (6 <= return && return <= 15)
{
    3 * a
}

export fn useUnconditionalForall(xs: [Int], i: Int): Int
    requires (0 <= i && i < xs.length())
    requires (forall (k: Int) (k == k))
    ensures (forall (m: Int) (m >= 0 => m + 1 > 0))
    ensures (forall (m: Int) (m == m))
{
    xs.at(i)
}

export fn countUp(i: Int, n: Int): Int
    requires (0 <= i && i <= n)
    recurses (i increases)
    terminates (i == n)
{
    if (i == n) { 0 } else { 1 + countUp(i + 1, n) }
}

export fn countDown(n: Int): Int
    requires (n >= 0)
    recurses (n decreases)
    terminates (n == 0)
{
    if (n == 0) { 0 } else { countDown(n - 1) }
}

export fn useStrLen(s: Str): Int
    ensures (return >= 0)
{
    s.length()
}

export fn devGuardForallAndNested(xs: [Int], r: Range): Int
    requires (forall (i: Int) (i == i))
    requires (match (xs) { [_, ..rest] => rest.length() >= 0, [] => true })
    requires (Range { lo: r.lo, hi: r.hi }.lo >= 0 || true)
{
    let _ = r.hi;
    0
}
"#,
    );
    s.write(
        "lib/extra/BUILD.buri",
        "library {\n    dependencies: [\"//lib/math\"],\n    visibility: [\"//visibility:public\"]\n}\n",
    );
    s.write(
        "lib/extra/lib.buri",
        r#"from "//lib/math" import * as math;

export fn ping(): Int {
    let interface = 1;
    let temporary = 2;
    let undefined = 3;
    let invarians = 4;
    let terminated = 5;
    let unreachabls = 6;
    let _ = (interface, temporary, undefined, invarians, terminated, unreachabls);
    math.useConstMul(3)
}
"#,
    );
    s.write(
        "cmd/app/BUILD.buri",
        r#"binary {
    dependencies: ["//lib/math", "//lib/extra"],
    outputs: [{ platform: "node" }]
}
"#,
    );
    s.write(
        "cmd/app/main.buri",
        r#"from "//lib/math" import * as math;
from "//lib/extra" import * as extra;
from "node" import { NodeHost };

export fn main(_host: NodeHost): Result<(), Str> {
    let _ = extra.ping();
    let _ = math.useUnconditionalForall([1, 2], 0);
    let _ = math.useStrLen("hello");
    let r = math.Range { lo: 1, hi: 2 };
    let _ = math.devGuardForallAndNested([], r);
    let _ = math.AllNonNeg { xs: [] };
    .Ok(())
}
"#,
    );

    assert!(s.buri(&["verify", "//..."]).status.success());
    assert!(s.buri(&["verify", "//lib/math"]).status.success());
    assert!(s
        .buri(&["build", "--release", "//lib/..."])
        .status
        .success());
    assert!(s
        .buri(&["build", "--release", "//lib/math"])
        .status
        .success());
    assert!(s
        .buri(&["run", "--output=node", "//cmd/app"])
        .status
        .success());
    assert!(s
        .buri(&["build", "--release", "--output=node", "//cmd/app"])
        .status
        .success());
    assert!(s.buri(&["format", "//lib/math"]).status.success());

    // Release library builds with type errors skip verification cleanly.
    let type_err = Scratch::new("release-lib-type-err");
    type_err.write("lib/a/BUILD.buri", "library {}\n");
    type_err.write("lib/a/lib.buri", "export fn f(): Int { true }\n");
    type_err.write("lib/b/BUILD.buri", "library {}\n");
    type_err.write("lib/b/lib.buri", "export fn g(): Int { 1 }\n");
    assert!(!type_err
        .buri(&["build", "--release", "//lib/..."])
        .status
        .success());
    assert!(!type_err
        .buri(&["build", "--release", "//lib/a"])
        .status
        .success());

    // Multi-target release library build failing verification.
    let ver_err = Scratch::new("release-lib-ver-err");
    ver_err.write("lib/a/BUILD.buri", "library {}\n");
    ver_err.write(
        "lib/a/lib.buri",
        "export fn f(x: Int): Int ensures (return >= 0) { x }\n",
    );
    ver_err.write("lib/b/BUILD.buri", "library {}\n");
    ver_err.write("lib/b/lib.buri", "export fn g(): Int { 1 }\n");
    assert!(!ver_err
        .buri(&["build", "--release", "//lib/..."])
        .status
        .success());
}

#[test]
fn verify_rejects_semantic_contract_errors() {
    let sem_cases = [
        (
            "sem-duplicate-recurses",
            "unpaired-termination-clause",
            r#"export fn f(n: Int): Int
    recurses (n decreases)
    recurses (n decreases)
    terminates (n <= 0)
{
    n
}
"#,
        ),
        (
            "sem-duplicate-terminates",
            "unpaired-termination-clause",
            r#"export fn f(n: Int): Int
    recurses (n decreases)
    terminates (n <= 0)
    terminates (n == 0)
{
    n
}
"#,
        ),
        (
            "sem-non-int-recurses",
            "type-mismatch",
            r#"export fn f(b: Bool): Bool
    recurses (b decreases)
    terminates (b)
{
    b
}
"#,
        ),
        (
            "sem-effect-in-contract",
            "effect-in-contract",
            r#"from "platform/effect" import { Stdout };
from "core/io" import * as io;
export fn f<C: Stdout>(ctx: C): Int
    requires ({ let _ = io.println(ctx, "hi"); true })
{
    0
}
"#,
        ),
        (
            "sem-context-lit-in-contract",
            "effect-in-contract",
            r#"export fn f(): Int
    requires ({ let _ = context {}; true })
{
    0
}
"#,
        ),
        (
            "sem-forall-outside",
            "forall-outside-contract",
            r#"export fn f(): Bool {
    forall (x: Int) (x == x)
}
"#,
        ),
        (
            "sem-return-outside",
            "return-outside-ensures",
            r#"export fn f(): Int {
    return
}
"#,
        ),
        (
            "sem-non-terminating-in-contract",
            "non-terminating-in-contract",
            r#"fn loopForever(n: Int): Int {
    loopForever(n + 1)
}
export fn f(n: Int): Int
    requires (loopForever(n) >= 0)
{
    n
}
"#,
        ),
        (
            "sem-non-structural-match-in-contract",
            "non-terminating-in-contract",
            r#"enum Boxed { Wrap(Int) }
fn badRec(b: Boxed): Int {
    match (b) {
        .Wrap(x) => if (x > 0) { badRec(b) } else { 0 },
    }
}
export fn f(b: Boxed): Int
    requires (badRec(b) >= 0)
{
    0
}
"#,
        ),
        (
            "sem-unknown-recurses",
            "unknown-name",
            r#"export fn f(n: Int): Int
    recurses (unknownVar decreases)
    terminates (n <= 0)
{
    n
}
"#,
        ),
        (
            "parse-struct-recovery-decl",
            "unclosed-delimiter",
            r#"struct Bad {
    x: Int
export fn f(): Int {
    1
}
"#,
        ),
        (
            "parse-struct-recovery-comma",
            "unclosed-delimiter",
            r#"struct Bad2 {
    x: Int )
}
"#,
        ),
        (
            "parse-enum-variant-recovery-decl",
            "unclosed-delimiter",
            r#"enum BadEnum {
    V { x: Int
export fn f(): Int {
    1
}
"#,
        ),
    ];

    for (name, expected_code, src) in sem_cases {
        let s = Scratch::new(name);
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["verify", "//lib/m"]);
        assert!(!out.status.success(), "{name}: expected failure");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(expected_code),
            "{name}: expected `{expected_code}`, got:\n{stderr}"
        );
    }
}

#[test]
fn verify_rejects_unprovable_domain_and_ensures_forms() {
    assert_lib_fails_verify(
        "fail-domain-and-ensures",
        r#"fn pred(x: Int): Bool { x >= 0 }

export fn cycleBfs(x: Int, y: Int, z: Int): Int
    requires (x < y && y < x)
    ensures (x <= z)
{
    x
}

fn needNe(x: Int, y: Int): Int
    requires (x != y)
{
    x
}

export fn negOffAndSubDiff(a: Int, b: Int, c: Int, d: Int): Int
    requires (a - 1 <= b)
    ensures (a <= b)
    ensures (a - c <= b - d)
{
    let _ = needNe(1, 1);
    a
}

export fn badBoolAndMulAndDiv(a: Int, b: Int, c: Int, d: Int, xs: [Int]): Int
    requires (pred(a) && a >= -1 && a <= 5 && b >= 0 && b <= 5 && c >= -1 && c <= 5 && d >= 0)
    ensures (pred(b))
    ensures ((-2) * b >= -10)
    ensures ((-2) * b <= 0)
    ensures (a * b >= 0)
    ensures (b * c >= 0)
    ensures (a * b <= 25)
    ensures (b * c <= 25)
    ensures (a / b >= 0)
    ensures (b / d >= 0)
{
    xs.at(xs.length())
}

export fn failDescribeExact(d: Int): Int
    requires (d == 5)
    ensures (return == 6)
{
    d
}

export fn failDescribeInterval(b: Int): Int
    requires (0 <= b && b <= 5)
    ensures (return == 6)
{
    b
}

export fn badEnsuresForms(x: Int, cond: Bool): Int
    ensures ({ let t = return; t >= 0 })
    ensures (x < 0 || x > 10)
    ensures (if (cond) { false } else { true })
    ensures (if (cond) { true } else { false })
    ensures (match (if (cond) { 1 } else { 2 }) { _ => true })
    ensures (match (x) { 0 => false, _ => true })
    ensures (if (cond) { 1 } else { 2 } == 1)
    ensures (!(if (cond) { 1 } else { 2 } == 1))
    ensures (!({ let t = true; t }))
{
    x
}
"#,
    );
}
