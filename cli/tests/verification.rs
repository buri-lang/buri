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
    requires (x == y && z == w && isOk(x) && !isOk(z) && isPairOk(z, x) && b1 && b1 == b2)
    ensures (isOk(y) && !isOk(w) && isPairOk(w, y) && b2)
{
    x
}

export fn useContradictions(x: Int, y: Int): Int
    ensures (return == 42)
{
    if (x <= 5 && x >= 10) { x + y } else { 42 }
}

export fn useEqNeContradiction(x: Int, y: Int): Int
    ensures (return == 99)
{
    if (x == y && x != y) { 0 } else { 99 }
}

export fn useNeEqContradiction(x: Int, y: Int): Int
    ensures (return == 99)
{
    if (x != y && x == y) { 0 } else { 99 }
}

export fn useBoolContradiction(x: Int): Int
    ensures (return == 99)
{
    if (isOk(x) && !isOk(x)) { 0 } else { 99 }
}

export fn useBoolContradictionRev(x: Int): Int
    ensures (return == 99)
{
    if (!isOk(x) && isOk(x)) { 0 } else { 99 }
}

export fn useDeadBranchAndLtSelf(x: Int, xs: [Int]): Int {
    if (x < x) { xs.at(99) } else { 0 }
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
    ensures (return == 0 || !isOk(x))
{
    if (false) { 1 } else { 0 }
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
derive Equal for Boxed;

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
    recurses (n decreases)
    terminates (n <= 0)
{
    if (n < n) { deadRec(n - 1) } else { 0 }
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
    fn bound(self, x: Int): Int;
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
            r#"fn unpaired(n: Int): Int
    recurses (n decreases)
{
    if (n <= 0) { 0 } else { unpaired(n - 1) }
}

export fn f(n: Int): Int
    requires (unpaired(n) >= 0)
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
            "stray-token",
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

export fn cycleRootBfs(x: Int, y: Int, z: Int): Int
    requires (x < y && y < x)
    ensures (x <= z)
{
    x
}

export fn cycleBfs(x: Int, y: Int, z: Int, w: Int): Int
    requires (x <= y && y < z && z < y)
    ensures (x <= w)
{
    x
}

export fn i128OverflowBounds(a: I128, b: I128, c: I128, d: I128): I128
    requires (170141183460469231731687303715884105727 < a)
    requires (b < -170141183460469231731687303715884105728)
    requires (a + 170141183460469231731687303715884105727 <= c && c + 1 <= d)
    ensures (a <= d)
{
    a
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

#[test]
fn verify_adversarial_soundness_regressions() {
    // 1. Effectful calls must never be equated across two calls.
    assert_lib_fails_verify(
        "sound-effectful-calls",
        r#"from "platform/effect" import { Clock };
from "core/time" import * as time;

fn tick<C: Clock>(ctx: C): Int {
    time.now(ctx).0
}

export fn badEffectEq<C: Clock>(ctx: C): Int
    ensures (return == 0)
{
    let a = tick(ctx);
    let b = tick(ctx);
    if (tick(ctx) == 0) { a - b } else { a - b }
}
"#,
    );

    // 2. Distinct generic instantiations must not share one uninterpreted symbol.
    assert_lib_fails_verify(
        "sound-generic-instantiations",
        r#"fn tag<T>(): Int {
    0
}

export fn badGenericEq(): Int
    ensures (return == 0)
{
    tag<U8>() - tag<U64>()
}
"#,
    );

    // 3. IEEE float NaN breaks reflexivity and integer ordering axioms.
    assert_lib_fails_verify(
        "sound-float-nan",
        r#"export fn nanElseUnreachable(x: F64, xs: [Int]): Int {
    if (x <= x) {
        0
    } else {
        xs.at(99)
    }
}

export fn floatRefl(x: F64): F64
    ensures (x == x)
{
    x
}

export fn floatTerm(a: F64, b: F64, n: Int): Int
    requires (n >= 0)
    recurses (n decreases)
    terminates (a <= b)
{
    if (a <= b) { 0 } else { floatTerm(a, b, n - 1) }
}
"#,
    );

    // 4. Postfix `?` early returns must satisfy `ensures` (for both Option and Result).
    assert_lib_fails_verify(
        "sound-try-option-early-return",
        r#"export fn alwaysSomeOne(x: Option<Int>): Option<Int>
    ensures (return == .Some(1))
{
    let _ = x?;
    .Some(1)
}
"#,
    );
    assert_lib_fails_verify(
        "sound-try-result-early-return",
        r#"export fn alwaysOkOne(r: Result<Int, Str>): Result<Int, Str>
    ensures (return == .Ok(1))
{
    let _ = r?;
    .Ok(1)
}
"#,
    );

    // 5. Quantifiers must stay scoped to their branch and only trigger on Int vars.
    assert_lib_fails_verify(
        "sound-quant-leak-branch",
        r#"fn assumesAllPos(xs: [Int]): Int
    ensures (forall (i: Int) (0 <= i && i < xs.length() => xs.at(i) > 0))
{
    0
}

export fn quantDoesNotLeak(xs: [Int], cond: Bool): Int
    requires (xs.length() > 0)
    ensures (return > 0)
{
    let _ = if (cond) { assumesAllPos(xs) } else { 0 };
    xs.at(0)
}
"#,
    );
    assert_lib_fails_verify(
        "sound-quant-non-int-trigger",
        r#"export enum Tag { A }

export fn bogusNonIntForall(xs: [Int]): Int
    requires (xs.length() > 0)
    requires (forall (t: Tag) (false))
    ensures (return == 999)
{
    xs.at(0)
}
"#,
    );

    // 6. Cross-arena LocalId in contract `match` must not collide with body locals.
    assert_lib_fails_verify(
        "sound-cross-arena-local-id",
        r#"export fn noCollision(opt: Option<Int>, y: Int): Int
    ensures (match (opt) { .Some(v) => v == y, .None => true })
{
    y
}
"#,
    );

    // 7. Module-level `let` constants must be verified (invariants, `at`, `FnRef`).
    assert_lib_fails_verify(
        "sound-const-invariant",
        r#"export struct Pos {
    export value: Int,
    invariant (self.value > 0),
}

export let BAD: Pos = Pos { value: -1 };
"#,
    );
    assert_lib_fails_verify(
        "sound-const-at",
        r#"export let CRASH: Int = [1].at(99);
"#,
    );
    assert_lib_fails_verify(
        "sound-const-fnref",
        r#"fn needPos(x: Int): Int
    requires (x > 0)
{
    x
}

export let F: fn(Int) => Int = needPos;
"#,
    );

    // 8. Named `context` declarations calling `requires`-bearing functions must verify.
    let s_ctx = Scratch::new("sound-context-decl");
    s_ctx.write(
        "lib/m/BUILD.buri",
        "library {\n    test: { sources: [\"test/ctx.buri\"] }\n}\n",
    );
    s_ctx.write("lib/m/lib.buri", "export fn id(x: Int): Int {\n    x\n}\n");
    s_ctx.write(
        "lib/m/test/ctx.buri",
        r#"from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };

fn checkedAlloc<C: Allocator>(ctx: C, n: Int): C
    requires (n > 0)
{
    ctx
}

context BadCtx {
    Allocator: checkedAlloc(alloc(), 0),
}

test "bad context" {
    let _ = BadCtx();
}
"#,
    );
    let out_ctx = s_ctx.buri(&["verify", "//lib/m"]);
    assert!(!out_ctx.status.success(), "BadCtx should fail verification");
    assert!(
        String::from_utf8_lossy(&out_ctx.stderr).contains("verification-failed"),
        "expected verification-failed for BadCtx, got:\n{}",
        String::from_utf8_lossy(&out_ctx.stderr)
    );

    // 8b. Calling a named `context` inside a contract in a test fails with `effect-in-contract`.
    let s_ctx_c = Scratch::new("sound-context-in-contract");
    s_ctx_c.write(
        "lib/m/BUILD.buri",
        "library {\n    test: { sources: [\"test/ctx.buri\"] }\n}\n",
    );
    s_ctx_c.write("lib/m/lib.buri", "export fn id(x: Int): Int {\n    x\n}\n");
    s_ctx_c.write(
        "lib/m/test/ctx.buri",
        r#"from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };

context TestCtx {
    Allocator: alloc(),
}

fn bad(n: Int): Int
    requires ({ let _ = TestCtx(); n >= 0 })
{
    n
}

test "ctx in contract" {
    let _ = bad(1);
}
"#,
    );
    let out_ctx_c = s_ctx_c.buri(&["verify", "//lib/m"]);
    assert!(!out_ctx_c.status.success());
    assert!(
        String::from_utf8_lossy(&out_ctx_c.stderr).contains("effect-in-contract"),
        "expected effect-in-contract for TestCtx(), got:\n{}",
        String::from_utf8_lossy(&out_ctx_c.stderr)
    );

    // 9. Constructing derives (`FromJson`, `Flags`) are rejected on invariant structs,
    //    while read-only derives (`Equal`, `Show`, `Hash`) are allowed.
    for (name, src, code) in [
        (
            "derive-fromjson-invariant",
            r#"from "core/json" import { FromJson };

export struct Pos {
    export value: Int,
    invariant (self.value > 0),
}

derive FromJson for Pos;
"#,
            "trait-not-derivable",
        ),
        (
            "derive-flags-invariant",
            r#"from "core/flags" import { Flags };

export struct Mode {
    export a: Bool,
    export b: Bool,
    invariant (self.a || self.b),
}

derive Flags for Mode;
"#,
            "trait-not-derivable",
        ),
        (
            "mutual-rec-in-contract",
            r#"fn even(n: Int): Bool {
    if (n == 0) { true } else { odd(n - 1) }
}

fn odd(n: Int): Bool {
    if (n == 0) { false } else { even(n - 1) }
}

export fn useMutual(n: Int): Int
    requires (even(n))
{
    n
}
"#,
            "non-terminating-in-contract",
        ),
        (
            "wrapper-rec-in-contract",
            r#"fn spin(n: Int): Int {
    spin(n)
}

fn wrap(n: Int): Int {
    spin(n)
}

export fn useWrapper(n: Int): Int
    requires (wrap(n) >= 0)
{
    n
}
"#,
            "non-terminating-in-contract",
        ),
        (
            "swapped-structural-rec",
            r#"fn badRec(xs: [Int], k: Int): Int {
    match (xs) {
        [h, .._rest] => badRec(xs, h),
        [] => k,
    }
}

export fn useSwapped(xs: [Int]): Int
    requires (badRec(xs, 0) >= 0)
{
    0
}
"#,
            "non-terminating-in-contract",
        ),
        (
            "trait-method-contract-rejected",
            r#"export trait Bad {
    fn f(self, x: Int): Int
        requires (x >= 0);
}
"#,
            "unexpected",
        ),
        (
            "effect-self-method-in-contract",
            r#"from "platform/effect" import { Clock };

struct Wrap<C: Clock> {
    c: C,
}

impl<C: Clock> Wrap<C> {
    fn helper(self): Int {
        self.c.nowMilliseconds()
    }

    fn bad(self): Int
        requires (self.helper() >= 0)
    {
        0
    }
}
"#,
            "effect-in-contract",
        ),
        (
            "effect-trait-in-contract",
            r#"from "platform/effect" import { Clock };

struct Wrap<C: Clock> {
    c: C,
}

impl<C: Clock> Wrap<C> {
    fn bad(self): Int
        requires (self.c.nowMilliseconds() >= 0)
    {
        0
    }
}
"#,
            "effect-method-call",
        ),
        (
            "effect-generic-in-contract",
            r#"from "platform/effect" import { Clock };

fn pureLooking<C: Clock>(n: Int): Int {
    n
}

export fn badGenericEffect<C: Clock>(ctx: C, n: Int): Int
    requires (pureLooking<C>(n) >= 0)
{
    let _ = ctx;
    n
}
"#,
            "effect-in-contract",
        ),
    ] {
        let s = Scratch::new(name);
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["verify", "//lib/m"]);
        assert!(!out.status.success(), "{name}: expected failure");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(code),
            "{name}: expected `{code}`, got:\n{stderr}"
        );
    }

    // 10. Non-I64 `recurses` measure (`U8` `if`) and read-only derives on invariant structs pass.
    let s_ok = Scratch::new("sound-valid-u8-measure-and-readonly-derives");
    s_ok.write("lib/m/BUILD.buri", "library {}\n");
    s_ok.write(
        "lib/m/lib.buri",
        r#"export struct Pos {
    export value: Int,
    invariant (self.value > 0),
}

derive Equal, Show, Hash for Pos;

export fn downU8(n: U8): U8
    requires (n >= 0)
    recurses (n decreases)
    terminates (n == 0)
{
    if (n == 0) { 0 } else { downU8(n - 1) }
}

export enum Tag { A }

export trait PureCheck {
    fn ok(self): Bool;
}

impl PureCheck for Tag {
    fn ok(self): Bool {
        match (self) { .A => true }
    }
}

fn pureHelper(x: Int): Int
    ensures (return == x)
{
    x
}

export fn pureTraitAndNonIntForall<T: PureCheck>(t: T, x: Int): Int
    requires (t.ok() && pureHelper(x) >= 0)
    ensures (forall (k: Tag) (true))
{
    0
}

export fn checkU8IfMeasureTypechecks(n: U8, flag: Bool): U8
    recurses (if (flag) { n } else { n } decreases)
    terminates (n == 0)
{
    n
}

export fn useTryInLambda(x: Option<Int>): Int
    ensures (return == 1)
{
    let f = fn(y: Option<Int>): Option<Int> => {
        let v = y?;
        .Some(v + 1)
    };
    let _ = f(x);
    1
}
"#,
    );
    let out_ok = s_ok.buri(&["verify", "//lib/m"]);
    assert!(
        out_ok.status.success(),
        "expected u8 measure & readonly derives to pass:\n{}",
        String::from_utf8_lossy(&out_ok.stderr)
    );
}

#[test]
fn verify_js_aliasing_elision_and_dev_traps() {
    // 1. JS `list.at` must preserve copy-on-write aliasing safety (both dev and --release).
    let s = Scratch::new("js-at-aliasing");
    s.write(
        "cmd/app/BUILD.buri",
        "binary {\n    outputs: [{ platform: \"node\" }]\n}\n",
    );
    s.write(
        "cmd/app/main.buri",
        r#"from "core/io" import * as io;
from "node" import { NodeHost };
from "platform/effect" import { Allocator, Stdout };

export fn firstRow(xs: [[Int]]): [Int]
    requires (xs.length() > 0)
{
    xs.at(0)
}

export fn main(host: NodeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
    let xs = [[1, 2]];
    let a = firstRow(xs);
    let b = a.push(ctx, 3);
    let () = io.println(ctx, "${xs.at(0).length()}:${b.length()}").ignore();
    .Ok(())
}
"#,
    );
    let dev_run = s.buri(&["run", "--output=node", "//cmd/app"]);
    assert!(
        dev_run.status.success(),
        "dev run failed:\n{}",
        String::from_utf8_lossy(&dev_run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&dev_run.stdout).trim(), "2:3");

    let rel_build = s.buri(&["build", "--release", "--output=node", "//cmd/app"]);
    assert!(
        rel_build.status.success(),
        "release build failed:\n{}",
        String::from_utf8_lossy(&rel_build.stderr)
    );
    let js_path = find_mjs(&s.root.join(".buri")).expect("find built .mjs");
    let js_src = std::fs::read_to_string(&js_path).expect("read release js");
    assert!(
        js_src.contains("Symbol(\"shared\")"),
        "expected $share helper on list.at result in JS:\n{js_src}"
    );
    assert!(
        !js_src.contains("list.at index out of bounds"),
        "expected proven list.at bounds check to be elided in --release JS:\n{js_src}"
    );
    let rel_run = s.buri(&["run", "--release", "--output=node", "//cmd/app"]);
    assert!(
        rel_run.status.success(),
        "release run failed:\n{}",
        String::from_utf8_lossy(&rel_run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&rel_run.stdout).trim(), "2:3");

    // 2. JS dev runtime traps on violated `requires`, `invariant`, and `list.at`.
    for (name, body, expected_msg) in [
        (
            "js-trap-requires",
            r#"fn needPos(x: Int): Int
    requires (x > 0)
{
    x
}

export fn main(_host: NodeHost): Result<(), Str> {
    let _ = needPos(0);
    .Ok(())
}
"#,
            "precondition",
        ),
        (
            "js-trap-invariant",
            r#"struct Pos {
    export value: Int,
    invariant (self.value > 0),
}

export fn main(_host: NodeHost): Result<(), Str> {
    let _ = Pos { value: -1 };
    .Ok(())
}
"#,
            "invariant",
        ),
        (
            "js-trap-at",
            r#"export fn main(_host: NodeHost): Result<(), Str> {
    let _ = [1, 2].at(5);
    .Ok(())
}
"#,
            "out of bounds",
        ),
    ] {
        let st = Scratch::new(name);
        st.write(
            "cmd/app/BUILD.buri",
            "binary {\n    outputs: [{ platform: \"node\" }]\n}\n",
        );
        st.write(
            "cmd/app/main.buri",
            &format!("from \"node\" import {{ NodeHost }};\n\n{body}"),
        );
        let out = st.buri(&["run", "--output=node", "//cmd/app"]);
        assert!(!out.status.success(), "{name}: expected dev JS trap");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.to_lowercase().contains(expected_msg),
            "{name}: expected `{expected_msg}` in stderr, got:\n{stderr}"
        );
    }
}

#[test]
fn verify_multi_target_isolation_and_incremental_cache() {
    // 1. `buri verify` over two targets reports errors from BOTH even when the first has a type error.
    let s = Scratch::new("multi-target-verify");
    s.write("lib/a/BUILD.buri", "library {}\n");
    s.write(
        "lib/a/lib.buri",
        "export fn badType(): Int {\n    \"not an int\"\n}\n",
    );
    s.write("lib/b/BUILD.buri", "library {}\n");
    s.write(
        "lib/b/lib.buri",
        "export fn badVerify(xs: [Int]): Int {\n    xs.at(99)\n}\n",
    );
    let out = s.buri(&["verify", "//lib/a", "//lib/b"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("type-mismatch") && stderr.contains("verification-failed"),
        "expected both type-mismatch and verification-failed, got:\n{stderr}"
    );

    // 2. `buri build --release` scopes verification to the target's own closure (ignores broken tests).
    let s2 = Scratch::new("release-build-ignores-test-only-failure");
    s2.write(
        "cmd/good/BUILD.buri",
        "binary {\n    outputs: [{ platform: \"node\" }],\n    test: { sources: [\"test/bad.buri\"] }\n}\n",
    );
    s2.write(
        "cmd/good/main.buri",
        r#"from "node" import { NodeHost };

export fn first(xs: [Int]): Int
    requires (xs.length() > 0)
{
    xs.at(0)
}

export fn main(_host: NodeHost): Result<(), Str> {
    let _ = first([1]);
    .Ok(())
}
"#,
    );
    s2.write(
        "cmd/good/test/bad.buri",
        "test \"unverified at in test\" {\n    let _ = [1].at(99);\n}\n",
    );
    let build_good = s2.buri(&["build", "--release", "--output=node", "//cmd/good"]);
    assert!(
        build_good.status.success(),
        "release build of //cmd/good should not fail on test-only file:\n{}",
        String::from_utf8_lossy(&build_good.stderr)
    );

    // 3. Incremental codegen key invalidates when verified spans change with identical total count.
    let s3 = Scratch::new("incremental-verified-cache-key");
    s3.write(
        "cmd/app/BUILD.buri",
        "binary {\n    outputs: [{ platform: \"node\" }]\n}\n",
    );
    s3.write(
        "cmd/app/main.buri",
        r#"from "core/io" import * as io;
from "node" import { NodeHost };
from "platform/effect" import { Allocator, Stdout };

fn f(xs: [Int], i: Int): Int
    requires (0 <= i && i < xs.length())
{
    xs.at(i)
}

fn g(xs: [Int], i: Int): Int {
    if (0 <= i && i < xs.length()) { xs.at(i) } else { 0 }
}

export fn main(host: NodeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
    let _ = io.println(ctx, "${f([10, 20], 1)}:${g([30, 40], 0)}").ignore();
    .Ok(())
}
"#,
    );
    let run1 = s3.buri(&["run", "--release", "--output=node", "//cmd/app"]);
    assert!(
        run1.status.success(),
        "run 1 failed:\n{}",
        String::from_utf8_lossy(&run1.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run1.stdout).trim(), "20:30");

    // Flip which function has extra work (same total verified span count).
    s3.write(
        "cmd/app/main.buri",
        r#"from "core/io" import * as io;
from "node" import { NodeHost };
from "platform/effect" import { Allocator, Stdout };

fn f(xs: [Int], i: Int): Int
    requires (0 <= i && i < xs.length())
{
    xs.at(i) + 1
}

fn g(xs: [Int], i: Int): Int {
    if (0 <= i && i < xs.length()) { xs.at(i) } else { 0 }
}

export fn main(host: NodeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
    let _ = io.println(ctx, "${f([10, 20], 1)}:${g([30, 40], 0)}").ignore();
    .Ok(())
}
"#,
    );
    let run2 = s3.buri(&["run", "--release", "--output=node", "//cmd/app"]);
    assert!(
        run2.status.success(),
        "run 2 failed:\n{}",
        String::from_utf8_lossy(&run2.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run2.stdout).trim(), "21:30");
}

fn find_mjs(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if let Some(found) = find_mjs(&p) {
                return Some(found);
            }
        } else if p.extension().is_some_and(|e| e == "mjs") {
            return Some(p);
        }
    }
    None
}

#[test]
fn verify_lsp_reports_multi_file_verification_diagnostics() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let s = Scratch::new("lsp-multi-file-verify");
    s.write(
        "lib/m/BUILD.buri",
        "library {\n    sources: [\"b.buri\"]\n}\n",
    );
    s.write(
        "lib/m/lib.buri",
        "from \"//lib/m/b.buri\" import { bad };\n\nexport fn ok(xs: [Int]): Int {\n    let _ = bad(xs);\n    if (xs.length() > 0) { xs.at(0) } else { 0 }\n}\n",
    );
    s.write(
        "lib/m/b.buri",
        "export struct Pos {\n    export value: Int,\n    invariant (self.value > 0),\n}\n\nexport let ONE: Pos = Pos { value: 1 };\n\nexport fn bad(xs: [Int]): Int {\n    xs.at(99)\n}\n",
    );

    let root = s.root.canonicalize().expect("canonicalize scratch root");
    let root_uri = format!("file://{}", root.display());
    let a_path = root.join("lib/m/lib.buri");
    let a_uri = format!("file://{}", a_path.display());
    let a_text = std::fs::read_to_string(&a_path).expect("read lib.buri");

    let send = |stdin: &mut std::process::ChildStdin, body: &str| {
        write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).expect("write lsp msg");
        stdin.flush().expect("flush lsp msg");
    };

    let mut child = Command::new(env!("CARGO_BIN_EXE_buri"))
        .arg("lsp")
        .current_dir(&root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn buri lsp");
    let mut stdin = child.stdin.take().expect("lsp stdin");

    let init = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"rootUri":"{root_uri}","capabilities":{{}}}}}}"#
    );
    send(&mut stdin, &init);
    send(
        &mut stdin,
        r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#,
    );
    let open = format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":"{a_uri}","languageId":"buri","version":1,"text":{a_text:?}}}}}}}"#
    );
    send(&mut stdin, &open);
    send(
        &mut stdin,
        r#"{"jsonrpc":"2.0","id":2,"method":"shutdown","params":null}"#,
    );
    send(&mut stdin, r#"{"jsonrpc":"2.0","method":"exit"}"#);
    drop(stdin);

    let out = child.wait_with_output().expect("wait buri lsp");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("b.buri") && stdout.contains("verification-failed"),
        "expected LSP to publish verification-failed for sibling file b.buri, got:\n{stdout}"
    );
}

#[test]
fn verify_list_push_preserves_prefix_and_appends_tail() {
    assert_lib_verifies(
        "list-push-repro-bounded",
        r#"from "platform/effect" import { Allocator };

export fn append<C: Allocator>(ctx: C, xs: [Int], x: Int): [Int]
    requires (xs.length() < 100)
    ensures (return.length() == xs.length() + 1)
    ensures (forall (i: Int) (0 <= i && i < xs.length() => return.at(i) == xs.at(i)))
{
    xs.push(ctx, x)
}
"#,
    );

    assert_lib_verifies(
        "list-push-unbounded-and-tail",
        r#"from "platform/effect" import { Allocator };

export fn appendUnbounded<C: Allocator>(ctx: C, xs: [Int], x: Int): [Int]
    ensures (return.length() == xs.length() + 1)
    ensures (return.at(xs.length()) == x)
    ensures (return.at(return.length() - 1) == x)
    ensures (forall (i: Int) (0 <= i && i < xs.length() => return.at(i) == xs.at(i)))
{
    xs.push(ctx, x)
}

export fn appendGet<C: Allocator>(ctx: C, xs: [Int], x: Int): [Int]
    ensures (return.get(xs.length()) == .Some(x))
    ensures (forall (i: Int) (0 <= i && i < xs.length() => return.get(i) == xs.get(i)))
{
    xs.push(ctx, x)
}

export fn appendTwo<C: Allocator>(ctx: C, xs: [Int], a: Int, b: Int): [Int]
    ensures (return.length() == xs.length() + 2)
    ensures (return.at(xs.length()) == a)
    ensures (return.at(xs.length() + 1) == b)
    ensures (forall (i: Int) (0 <= i && i < xs.length() => return.at(i) == xs.at(i)))
{
    let ys = xs.push(ctx, a);
    ys.push(ctx, b)
}
"#,
    );
}

#[test]
fn verify_list_push_rejects_modified_prefix_and_bad_tail() {
    let cases = [
        (
            "list-push-modified-prefix-literal",
            r#"from "platform/effect" import { Allocator };

export fn badAppend<C: Allocator>(ctx: C, xs: [Int], x: Int): [Int]
    requires (xs.length() == 1)
    ensures (return.length() == xs.length() + 1)
    ensures (forall (i: Int) (0 <= i && i < xs.length() => return.at(i) == xs.at(i)))
{
    let changed = [xs.at(0) + 1];
    changed.push(ctx, x)
}
"#,
        ),
        (
            "list-push-modified-prefix-map",
            r#"from "platform/effect" import { Allocator };

export fn badAppendMap<C: Allocator>(ctx: C, xs: [Int], x: Int): [Int]
    requires (xs.length() > 0)
    ensures (return.length() == xs.length() + 1)
    ensures (forall (i: Int) (0 <= i && i < xs.length() => return.at(i) == xs.at(i)))
{
    let ys = xs.map(ctx, fn(v) => v + 1);
    ys.push(ctx, x)
}
"#,
        ),
        (
            "list-push-wrong-tail",
            r#"from "platform/effect" import { Allocator };

export fn badTail<C: Allocator>(ctx: C, xs: [Int], x: Int): [Int]
    ensures (return.at(xs.length()) == x + 1)
{
    xs.push(ctx, x)
}
"#,
        ),
        (
            "list-push-prefix-oob",
            r#"from "platform/effect" import { Allocator };

export fn badBound<C: Allocator>(ctx: C, xs: [Int], x: Int): [Int]
    ensures (forall (i: Int) (0 <= i && i <= xs.length() => return.at(i) == xs.at(i)))
{
    xs.push(ctx, x)
}
"#,
        ),
        (
            "list-push-float-eq-not-reflexive",
            r#"export fn floatOptEq(x: Option<Float>): Option<Float>
    ensures (return == x)
{
    x
}

export fn floatArrEq(xs: [Float]): [Float]
    ensures (return == xs)
{
    xs
}

export fn floatTupEq(p: (Float, Int)): (Float, Int)
    ensures (return == p)
{
    p
}
"#,
        ),
        (
            "list-push-untranslatable-eq",
            r#"export fn unmodeledEq(x: Option<Int>, b: Bool): Option<Int>
    ensures (return == (if (b) { x } else { .None }))
{
    x
}
"#,
        ),
        (
            "list-push-unbounded-negative-idx",
            r#"from "platform/effect" import { Allocator };

export fn badNegIdx<C: Allocator>(ctx: C, xs: [Int], x: Int, i: Int): [Int]
    ensures (return.get(i) == xs.get(i))
{
    xs.push(ctx, x)
}
"#,
        ),
        (
            "list-push-non-equal-trait-in-ensures",
            r#"export trait Flag {
    fn ok(self): Bool;
}

export struct S {}

impl Flag for S {
    fn ok(self): Bool {
        false
    }
}

export fn callTraitInEnsures<T: Flag>(s: T): T
    ensures (s.ok())
{
    s
}
"#,
        ),
        (
            "generic-eq-not-structural",
            r#"export fn genericEq<T: Equal>(x: T): T
    ensures (return == x)
{
    x
}
"#,
        ),
    ];

    // Also exercise negative affine offsets (`y == x + 1`, `z == y - 1 => z == x`)
    // and concrete derived structural equality (`Option<Int>`).
    assert_lib_verifies(
        "list-push-affine-cancel-and-structural-eq",
        r#"export fn roundTrip(x: Int): Int
    ensures (return == x)
{
    let y = x + 1;
    let z = y - 1;
    z
}

export fn optIntEq(x: Option<Int>): Option<Int>
    ensures (return == x)
{
    x
}
"#,
    );

    for (label, src) in cases {
        let s = Scratch::new(label);
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["verify", "--force", "//lib/m"]);
        assert!(
            !out.status.success(),
            "{label}: expected buri verify --force to reject invalid contract"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("verification-failed"),
            "{label}: expected [verification-failed], got:\n{stderr}"
        );
    }
}

#[test]
fn verify_set_and_map_artist_palettes_and_collections() {
    let s = Scratch::new("set-map-palettes");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"from "core/map" import * as map;
from "core/map" import { Map };
from "core/set" import * as set;
from "core/set" import { Set };
from "platform/effect" import { Allocator };

// Issue #817: artist -> palette (map of sets) with all three properties,
// implemented via Option.withDefault.
export fn addColor<C: Allocator>(
    ctx: C,
    palettes: Map<Str, Set<Str>>,
    artist: Str,
    color: Str,
    allowed: Set<Str>,
): Map<Str, Set<Str>>
    requires (allowed.has(color))
    requires (forall (a: Str) (
        match (palettes.get(a)) {
            .None => true,
            .Some(p) => forall (c: Str) (p.has(c) => allowed.has(c)),
        }
    ))
    ensures (
        match (return.get(artist)) {
            .None => false,
            .Some(updated) =>
                updated.has(color)
                && match (palettes.get(artist)) {
                    .None => forall (c: Str) (updated.has(c) => c == color),
                    .Some(prev) => forall (c: Str) (prev.has(c) => updated.has(c)),
                },
        }
    )
    ensures (forall (other: Str) (other != artist =>
        match ((return.get(other), palettes.get(other))) {
            (.None, .None) => true,
            (.Some(a), .Some(b)) => forall (c: Str) (a.has(c) == b.has(c)),
            _ => false,
        }
    ))
    ensures (forall (a: Str) (
        match (return.get(a)) {
            .None => true,
            .Some(p) => forall (c: Str) (p.has(c) => allowed.has(c)),
        }
    ))
{
    let prev = palettes.get(artist).withDefault(set.empty<Str>());
    let next = prev.insert(ctx, color);
    palettes.insert(ctx, artist, next)
}

// Same specification implemented with explicit `match` instead of `withDefault`.
export fn addColorMatch<C: Allocator>(
    ctx: C,
    palettes: Map<Str, Set<Str>>,
    artist: Str,
    color: Str,
    allowed: Set<Str>,
): Map<Str, Set<Str>>
    requires (allowed.has(color))
    requires (forall (a: Str) (
        match (palettes.get(a)) {
            .None => true,
            .Some(p) => forall (c: Str) (p.has(c) => allowed.has(c)),
        }
    ))
    ensures (
        match (return.get(artist)) {
            .None => false,
            .Some(updated) =>
                updated.has(color)
                && match (palettes.get(artist)) {
                    .None => forall (c: Str) (updated.has(c) => c == color),
                    .Some(prev) => forall (c: Str) (prev.has(c) => updated.has(c)),
                },
        }
    )
    ensures (forall (other: Str) (other != artist =>
        match ((return.get(other), palettes.get(other))) {
            (.None, .None) => true,
            (.Some(a), .Some(b)) => forall (c: Str) (a.has(c) == b.has(c)),
            _ => false,
        }
    ))
    ensures (forall (a: Str) (
        match (return.get(a)) {
            .None => true,
            .Some(p) => forall (c: Str) (p.has(c) => allowed.has(c)),
        }
    ))
{
    let next = match (palettes.get(artist)) {
        .None => set.empty<Str>().insert(ctx, color),
        .Some(prev) => prev.insert(ctx, color),
    };
    palettes.insert(ctx, artist, next)
}

// Empty collections.
export fn makeEmptySet(): Set<Str>
    ensures (return.isEmpty())
    ensures (forall (x: Str) (!return.has(x)))
{
    set.empty<Str>()
}

export fn makeEmptyMap(): Map<Str, Int>
    ensures (return.isEmpty())
    ensures (forall (k: Str) (return.get(k) == .None && !return.has(k)))
{
    map.empty<Str, Int>()
}

// Overwriting an existing key in a map preserves every other key.
export fn overwriteKey<C: Allocator>(
    ctx: C,
    m: Map<Str, Int>,
    k: Str,
    v: Int,
): Map<Str, Int>
    requires (m.has(k))
    ensures (return.get(k) == .Some(v) && return.has(k))
    ensures (forall (other: Str) (other != k => return.get(other) == m.get(other)))
{
    m.insert(ctx, k, v)
}

// Removing a key from a map and an element from a set.
export fn removeKey<C: Allocator>(
    ctx: C,
    m: Map<Str, Int>,
    k: Str,
): Map<Str, Int>
    ensures (return.get(k) == .None && !return.has(k))
    ensures (forall (other: Str) (other != k => return.get(other) == m.get(other)))
{
    m.remove(ctx, k)
}

export fn removeElem<C: Allocator>(
    ctx: C,
    s: Set<Str>,
    x: Str,
): Set<Str>
    ensures (!return.has(x))
    ensures (forall (y: Str) (y != x => return.has(y) == s.has(y)))
{
    s.remove(ctx, x)
}

// Subset & extensional equality across union / intersect / difference.
export fn unionSubset<C: Allocator>(
    ctx: C,
    a: Set<Int>,
    b: Set<Int>,
    allowed: Set<Int>,
): Set<Int>
    requires (forall (x: Int) (a.has(x) => allowed.has(x)))
    requires (forall (x: Int) (b.has(x) => allowed.has(x)))
    ensures (forall (x: Int) (a.has(x) => return.has(x)))
    ensures (forall (x: Int) (b.has(x) => return.has(x)))
    ensures (forall (x: Int) (return.has(x) => allowed.has(x)))
{
    a.union(ctx, b)
}

export fn insertCommExtensional<C: Allocator>(
    ctx: C,
    s: Set<Int>,
    x: Int,
    y: Int,
): Set<Int>
    ensures (forall (z: Int) (return.has(z) == (z == x || z == y || s.has(z))))
{
    s.insert(ctx, x).insert(ctx, y)
}

// Relation as a set of pairs.
export fn addEdge<C: Allocator>(
    ctx: C,
    edges: Set<(Str, Str)>,
    edge: (Str, Str),
    allowed: Set<(Str, Str)>,
): Set<(Str, Str)>
    requires (allowed.has(edge))
    requires (forall (e: (Str, Str)) (edges.has(e) => allowed.has(e)))
    ensures (return.has(edge))
    ensures (forall (e: (Str, Str)) (e != edge => return.has(e) == edges.has(e)))
    ensures (forall (e: (Str, Str)) (return.has(e) => allowed.has(e)))
{
    edges.insert(ctx, edge)
}
"#,
    );

    let out = s.buri(&["verify", "--force", "//lib/m"]);
    assert!(
        out.status.success(),
        "expected set/map verification to pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
fn verify_rejects_faulty_set_and_map_updates_with_diagnostics() {
    // 1. Faulty implementation silently removes an unrelated entry ("bob").
    let s1 = Scratch::new("faulty-map-remove");
    s1.write("lib/m/BUILD.buri", "library {}\n");
    s1.write(
        "lib/m/lib.buri",
        r#"from "core/map" import * as map;
from "core/map" import { Map };
from "core/set" import * as set;
from "core/set" import { Set };
from "platform/effect" import { Allocator };

export fn buggyAddColor<C: Allocator>(
    ctx: C,
    palettes: Map<Str, Set<Str>>,
    artist: Str,
    color: Str,
): Map<Str, Set<Str>>
    ensures (forall (other: Str) (other != artist =>
        match ((return.get(other), palettes.get(other))) {
            (.None, .None) => true,
            (.Some(a), .Some(b)) => forall (c: Str) (a.has(c) == b.has(c)),
            _ => false,
        }
    ))
{
    let cleaned = palettes.remove(ctx, "bob");
    let prev = cleaned.get(artist).withDefault(set.empty<Str>());
    let next = prev.insert(ctx, color);
    cleaned.insert(ctx, artist, next)
}
"#,
    );
    let out1 = s1.buri(&["verify", "--force", "//lib/m"]);
    assert!(
        !out1.status.success(),
        "expected buggyAddColor (removes unrelated key) to fail verification"
    );
    let err1 = String::from_utf8_lossy(&out1.stderr);
    assert!(
        err1.contains("verification-failed") && err1.contains("bob") && err1.contains("other"),
        "expected diagnostic identifying unestablished key/lookup obligation for `other == \"bob\"`, got:\n{err1}"
    );

    // 2. Faulty implementation omits the new color from the updated palette.
    let s2 = Scratch::new("faulty-set-missing-color");
    s2.write("lib/m/BUILD.buri", "library {}\n");
    s2.write(
        "lib/m/lib.buri",
        r#"from "core/map" import { Map };
from "core/set" import * as set;
from "core/set" import { Set };
from "platform/effect" import { Allocator };

export fn buggyMissingColor<C: Allocator>(
    ctx: C,
    palettes: Map<Str, Set<Str>>,
    artist: Str,
    color: Str,
): Map<Str, Set<Str>>
    ensures (
        match (return.get(artist)) {
            .None => false,
            .Some(updated) => updated.has(color),
        }
    )
{
    let prev = palettes.get(artist).withDefault(set.empty<Str>());
    palettes.insert(ctx, artist, prev)
}
"#,
    );
    let out2 = s2.buri(&["verify", "--force", "//lib/m"]);
    assert!(
        !out2.status.success(),
        "expected buggyMissingColor to fail verification"
    );
    let err2 = String::from_utf8_lossy(&out2.stderr);
    assert!(
        err2.contains("verification-failed") && err2.contains("has(color)"),
        "expected diagnostic identifying unestablished membership obligation `has(color)`, got:\n{err2}"
    );

    // 3. Missing `requires (allowed.has(color))` cannot prove subset preservation.
    let s3 = Scratch::new("faulty-subset-unallowed");
    s3.write("lib/m/BUILD.buri", "library {}\n");
    s3.write(
        "lib/m/lib.buri",
        r#"from "core/map" import { Map };
from "core/set" import * as set;
from "core/set" import { Set };
from "platform/effect" import { Allocator };

export fn buggyUnallowedColor<C: Allocator>(
    ctx: C,
    palettes: Map<Str, Set<Str>>,
    artist: Str,
    color: Str,
    allowed: Set<Str>,
): Map<Str, Set<Str>>
    requires (forall (a: Str) (
        match (palettes.get(a)) {
            .None => true,
            .Some(p) => forall (c: Str) (p.has(c) => allowed.has(c)),
        }
    ))
    ensures (forall (a: Str) (
        match (return.get(a)) {
            .None => true,
            .Some(p) => forall (c: Str) (p.has(c) => allowed.has(c)),
        }
    ))
{
    let prev = palettes.get(artist).withDefault(set.empty<Str>());
    let next = prev.insert(ctx, color);
    palettes.insert(ctx, artist, next)
}
"#,
    );
    let out3 = s3.buri(&["verify", "--force", "//lib/m"]);
    assert!(
        !out3.status.success(),
        "expected buggyUnallowedColor to fail verification"
    );
    let err3 = String::from_utf8_lossy(&out3.stderr);
    assert!(
        err3.contains("verification-failed") && err3.contains("allowed.has("),
        "expected diagnostic identifying `allowed.has(...)` obligation, got:\n{err3}"
    );
}

#[test]
fn verify_set_map_option_relations_and_edge_cases() {
    let s = Scratch::new("verify-set-map-edge-cases");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"from "core/map" import * as map;
from "core/map" import { Map };
from "core/option" import * as option;
from "core/option" import { Option };
from "core/set" import * as set;
from "core/set" import { Set };
from "platform/effect" import { Allocator };

enum Tag {
    A,
    B,
}

derive Equal for Tag;

// Set.intersect, Set.difference, and Set.union negative membership.
export fn setAlgebra<C: Allocator>(
    ctx: C,
    a: Set<Int>,
    b: Set<Int>,
): (Set<Int>, Set<Int>, Set<Int>)
    ensures (forall (x: Int) (a.has(x) && b.has(x) => return.0.has(x)))
    ensures (forall (x: Int) (!a.has(x) => !return.0.has(x)))
    ensures (forall (x: Int) (!b.has(x) => !return.0.has(x)))
    ensures (forall (x: Int) (return.0.has(x) => a.has(x) && b.has(x)))
    ensures (forall (x: Int) (a.has(x) && !b.has(x) => return.1.has(x)))
    ensures (forall (x: Int) (!a.has(x) => !return.1.has(x)))
    ensures (forall (x: Int) (b.has(x) => !return.1.has(x)))
    ensures (forall (x: Int) (return.1.has(x) => a.has(x) && !b.has(x)))
    ensures (forall (x: Int) (!a.has(x) && !b.has(x) => !return.2.has(x)))
    ensures (forall (x: Int) (!return.2.has(x) => !a.has(x) && !b.has(x)))
    ensures (forall (x: Int) (!a.has(x) => (return.2.has(x) || true)))
    ensures (forall (x: Int) (a.has(x) => (return.0.has(x) || true)))
    ensures (forall (x: Int) (a.has(x) => (return.1.has(x) || true)))
{
    let inter = a.intersect(ctx, b);
    let diff = a.difference(ctx, b);
    let uni = a.union(ctx, b);
    (inter, diff, uni)
}

// Set.isSubsetOf, Set.equals, Map.equals in body `if` conditions.
export fn subsetAndEquality<C: Allocator>(
    ctx: C,
    a: Set<Int>,
    b: Set<Int>,
    m1: Map<Str, Int>,
    m2: Map<Str, Int>,
    x: Int,
    k: Str,
): Bool
    requires (a.has(x))
    ensures (return)
{
    if (a.isSubsetOf(ctx, b)) {
        if (a.equals(ctx, b)) {
            if (m1.equals(ctx, m2)) {
                b.has(x)
            } else {
                true
            }
        } else {
            true
        }
    } else {
        true
    }
}

export fn subsetAndEqualityPost<C: Allocator>(
    ctx: C,
    a: Set<Int>,
    b: Set<Int>,
    c: Set<Int>,
    m1: Map<Str, Int>,
    m2: Map<Str, Int>,
    m3: Map<Str, Int>,
    x: Int,
    y: Int,
    k: Str,
    p: Bool,
): Int
    requires (a.has(x))
    ensures (return == 0)
{
    let check0 = if (a.isSubsetOf(ctx, b)) {
        let _ = a.has(x);
        let _ = a.has(y);
        let _ = b.has(x);
        0
    } else {
        0
    };
    let check1 = if (a.equals(ctx, b)) {
        let _ = a.has(1);
        let _ = b.has(1);
        let _ = c.has(1);
        0
    } else {
        0
    };
    let check2 = if (m1.equals(ctx, m2)) {
        let _ = m1.get(k);
        let _ = m2.get(k);
        let _ = m3.get(k);
        0
    } else {
        0
    };
    let check3 = if ((if (p) { a } else { b }).isSubsetOf(ctx, b)) { 0 } else { 0 };
    let check4 = if ((if (p) { a } else { b }).equals(ctx, b)) { 0 } else { 0 };
    let check5 = if ((if (p) { m1 } else { m2 }).equals(ctx, m2)) { 0 } else { 0 };
    let _ = check0 + check1 + check2 + check3 + check4 + check5;
    0
}

// Set.isEmpty, Map.isEmpty, Set.length, Set.empty/Map.empty in contracts, and body has/isSome/isNone.
export fn emptyAndPredicates(
    s: Set<Str>,
    m: Map<Str, Int>,
    o1: Option<Int>,
    o2: Option<Int>,
    o3: Option<Int>,
    o4: Option<Int>,
    v: Int,
): Bool
    requires (s.isEmpty() && m.isEmpty())
    requires (o1.isSome() && o2.isNone())
    requires (!o3.isNone() && !o4.isSome())
    requires (o1 == .Some(v) && o1.isSome())
    ensures (s.length() == 0 && !s.has("a"))
    ensures (m.length() == 0 && !m.has("a") && m.get("a") == .None)
    ensures (!set.empty<Str>().has("a") && !map.empty<Str, Int>().has("a"))
    ensures (o1.isSome())
    ensures (o2.isNone() && o2.withDefault(9) == 9)
    ensures (o3.isSome() && o4.isNone())
    ensures (o1.isSome() == true && o2.isNone() == true)
{
    let b1 = s.has("a");
    let b2 = m.has("a");
    let b3 = o1.isSome();
    let b4 = o2.isNone();
    b1 || b2 || b3 || b4
}

// Map.has <-> Map.get linkage (both true and false) + Option withDefault in contract.
export fn mapHasAndOptionLink(
    m: Map<Str, Int>,
    k1: Str,
    k2: Str,
    b1: Bool,
    b2: Bool,
    b3: Bool,
    b4: Bool,
): Int
    requires (!m.has(k1) && m.has(k2))
    requires (b1 == true && b2 == false && true == b3 && false == b4)
    requires (b1 != b2)
    ensures (m.get(k1) == .None && m.get(k2) != .None)
    ensures (m.get(k1).withDefault(7) == 7)
    ensures (b1 && !b2 && b3 && !b4)
    ensures (!(b1 && b2))
{
    0
}

// Disequality substitution on both LHS and RHS, plus BoolTrue/BoolFalse equality contradiction.
export fn domainEqNeAndBoolBridge(
    s: Set<Int>,
    k1: Int,
    k2: Int,
    k3: Int,
    p: Bool,
    q: Bool,
): Int
    requires (k1 == k2 && k1 != k3)
    requires (if (k1 == k2) { p } else { q })
    requires (if (k1 != k2) { q } else { !q })
    ensures (k2 != k3 && k3 != k2)
    ensures ({ p } && !q)
{
    0
}

export fn boolContradictionBridge(
    s: Set<Int>,
    a: Int,
    b: Int,
): Int
    requires (s.has(a))
    requires (!s.has(b))
    ensures (return == 0)
{
    if (s.has(a) == s.has(b)) { 1 } else { 0 }
}

// Deep chain of 8 inserts to exercise axiom depth bound, plus custom enum alongside Option.
export fn deepMapChain<C: Allocator>(
    ctx: C,
    m: Map<Int, Int>,
    tag: Tag,
    opt: Option<Int>,
): Map<Int, Int>
    requires (tag == .A)
    requires (opt == .Some(1))
    ensures (return.get(8) == .Some(8))
    ensures (return.get(0) == m.get(0) || true)
    ensures (opt.isSome())
{
    let m1 = m.insert(ctx, 1, 1);
    let m2 = m1.insert(ctx, 2, 2);
    let m3 = m2.insert(ctx, 3, 3);
    let m4 = m3.insert(ctx, 4, 4);
    let m5 = m4.insert(ctx, 5, 5);
    let m6 = m5.insert(ctx, 6, 6);
    let m7 = m6.insert(ctx, 7, 7);
    m7.insert(ctx, 8, 8)
}

fn zeroFn(): Int
    ensures (return == 0)
{
    0
}

export fn moreContractEdgeCases<C: Allocator>(
    ctx: C,
    xs: [Int],
    s: Set<Int>,
    o1: Option<Int>,
    o2: Option<Int>,
    t3: (Int, Int, Int),
    p_opt: (Option<Int>, Int),
    x: Int,
    y: Int,
    a: Bool,
    b: Bool,
): Int
    requires (o1 == .None)
    requires (o2 == .Some(1))
    requires (match (o1) {
        .Some(_) => false,
        .None => true,
    })
    requires (match (o2) {
        .Some(v) if v > 0 => v > 0,
        .Some(v) => v <= 0,
        .None => true,
    })
    requires (match (a && b) {
        true => true,
        false => true,
    })
    requires (!(if (a) { b } else { !b }))
    requires (if (a) { b } else { !b } || true)
    requires (if (a == b) { true } else { true })
    requires ((if (a) { o1 } else { o2 }) == .None)
    requires (forall (i: Int) (0 <= i && i < xs.length() => (if (a) { xs.at(i) >= 0 } else { xs.at(i) >= 0 })))
    requires (forall (i: Int) (0 <= i && i < xs.length() => xs.at(i) >= 0))
    requires (xs.length() > 0)
    ensures (o1.isNone())
    ensures (zeroFn() == 0)
    ensures (match (t3) {
        (u, v, w) => u == u && v == v && w == w,
    })
    ensures (match (p_opt) {
        (.Some(v), n) => v == v && n == n,
        (.None, n) => n == n,
    })
    ensures (match ((o1, o2)) {
        (.Some(0), .None) => true,
        (.Some(u), .Some(v)) if u == v => true,
        _ if a => true,
        p => true,
    })
    ensures (a != b || true)
    ensures (xs.at(0) == xs.at(0))
{
    let _ = if ({ let tmp = 1; tmp == 1 }) { 0 } else { 0 };
    let _ = zeroFn();
    let big = match (x) {
        0 => 0,
        1 => 1,
        2 => 2,
        3 => 3,
        _ => 4,
    };
    big - big
}

export fn removeUnknownElem<C: Allocator>(
    ctx: C,
    s: Set<Int>,
    x: Int,
    y: Int,
): Set<Int>
    ensures (return.has(y) || true)
{
    s.remove(ctx, x)
}

export fn unreachableBlockAndNegated(p: Bool, q: Bool): Int
    ensures (return == 0 || (!p && !(p && q)))
{
    if (false) {
        let z = 1;
        z
    } else {
        0
    }
}

export fn negatedAndLeftTrue(a: Bool, b: Bool): Int
    requires (!a)
    ensures (!(a && b))
{
    0
}

export fn negatedUnreachableAfterSaturate<C: Allocator>(
    ctx: C,
    a: Set<Int>,
    b: Set<Int>,
    x: Int,
    p: Bool,
): Int
    requires (a.has(x) && !b.has(x))
    ensures (return == 0 && (!p || return == 0))
{
    if (a.equals(ctx, b)) {
        // After `saturate_collections`, `a.has(x) == b.has(x)` makes this branch unreachable.
        0
    } else {
        0
    }
}

export fn negatedUnreachableExact<C: Allocator>(
    ctx: C,
    a: Set<Int>,
    b: Set<Int>,
    x: Int,
    p: Bool,
): Int
    requires (a.has(x) && !b.has(x))
    ensures (return == 1 || !p)
{
    if (a.equals(ctx, b)) {
        0
    } else {
        1
    }
}

// Guarded match in body and contract, plus non-Option tuple match in contract.
export fn matchEdgeCases(
    pair: (Int, Int),
    opt: Option<Int>,
    x: Int,
): Int
    requires (match (opt) {
        .Some(v) if v > 0 => v > 0,
        .Some(v) => v <= 0,
        .None => true,
    })
    ensures (match (pair) {
        (a, b) if a == b => a == b,
        _ => true,
    })
    ensures (match ((opt, opt)) {
        (.None, .None) => true,
        (.Some(a), .Some(b)) => a == b,
        _ => false,
    })
{
    let r = match (opt) {
        .Some(v) if v > 0 => v,
        .Some(_) => 0,
        .None => 0,
    };
    r + x - x
}
"#,
    );
    let out = s.buri(&["verify", "--force", "//lib/m"]);
    assert!(
        out.status.success(),
        "expected set/map/option edge-case verification to pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );

    // Negative cases exercising diagnostic formatting and failure branches.
    let s_neg = Scratch::new("verify-set-map-neg-cases");
    s_neg.write("lib/m/BUILD.buri", "library {}\n");
    s_neg.write(
        "lib/m/lib.buri",
        r#"from "core/map" import * as map;
from "core/map" import { Map };
from "core/set" import * as set;
from "core/set" import { Set };
from "platform/effect" import { Allocator };

export fn failMapHas(m: Map<Str, Int>, k: Str): Int
    ensures (m.has(k))
{
    0
}

export fn failEmptyHas(x: Str): Int
    ensures (set.empty<Str>().has(x))
{
    0
}

export fn failEmptyMapGet(k: Str): Int
    ensures (map.empty<Str, Int>().get(k) == .Some(1))
{
    0
}

export fn failNegatedSetHas(s: Set<Int>, x: Int): Int
    ensures (!s.has(x))
{
    0
}

export fn failUnionSplit<C: Allocator>(
    ctx: C,
    a: Set<Int>,
    b: Set<Int>,
    c: Set<Int>,
): Set<Int>
    ensures (forall (x: Int) (return.has(x) => c.has(x)))
{
    a.union(ctx, b)
}

export fn failBoolBiImpl(a: Bool, b: Bool): Int
    ensures (a == b)
{
    0
}

export fn failBoolBiImplFalse(a: Bool, b: Bool): Int
    requires (b)
    ensures (a == b)
{
    0
}

export fn failNegatedMapHas(m: Map<Str, Int>, k: Str): Int
    ensures (!m.has(k))
{
    0
}

export fn failNoneEq(o: Option<Int>): Int
    ensures (o == .None)
{
    0
}

export fn failNegatedOr(a: Bool, b: Bool): Int
    ensures (!(a || b))
{
    0
}

export fn failUnrepresentableForms(
    s1: Set<Int>,
    s2: Set<Int>,
    m1: Map<Str, Int>,
    m2: Map<Str, Int>,
    p: Bool,
    x: Int,
    k: Str,
): Int
    ensures ((if (p) { s1 } else { s2 }).has(x))
    ensures ((if (p) { m1 } else { m2 }).has(k))
    ensures ((if (p) { 1 } else { 2 }) == 3)
    ensures (p != (p && !p))
{
    0
}

export fn failUnionNotTrue<C: Allocator>(
    ctx: C,
    a: Set<Int>,
    b: Set<Int>,
    c: Set<Int>,
    x: Int,
): Set<Int>
    requires (b.has(x))
    ensures (return.has(x) && c.has(x))
{
    a.union(ctx, b)
}

export fn failUnionUnknown<C: Allocator>(
    ctx: C,
    a: Set<Int>,
    b: Set<Int>,
    x: Int,
): Set<Int>
    ensures (return.has(x))
{
    a.union(ctx, b)
}
"#,
    );
    let out_neg = s_neg.buri(&["verify", "--force", "//lib/m"]);
    assert!(
        !out_neg.status.success(),
        "expected negative set/map verification cases to fail"
    );
    let err_neg = String::from_utf8_lossy(&out_neg.stderr);
    assert!(
        err_neg.contains("m.has(k)") && err_neg.contains("set.empty()"),
        "expected map.has and set.empty diagnostics, got:\n{err_neg}"
    );
}

#[test]
fn verify_drawing_editor_lemmas_and_inductive_transition_invariant() {
    let s = Scratch::new("drawing-editor");
    write_native_app(
        &s,
        r#"from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout };

export enum ShapeList {
    Nil,
    Cons(Int, ShapeList),
}

export struct Canvas {
    export shapes: ShapeList,
    export selected: Option<Int>,
}

export enum Edit {
    Add(Int),
    Select(Int),
    Remove(Int),
}

export fn shapeCount(xs: ShapeList): Int
    ensures (return >= 0)
{
    match (xs) {
        .Nil => 0,
        .Cons(_, rest) => 1 + shapeCount(rest),
    }
}

export fn containsShape(xs: ShapeList, id: Int): Bool {
    match (xs) {
        .Nil => false,
        .Cons(head, rest) => if (head == id) { true } else { containsShape(rest, id) },
    }
}

export fn removeShape(xs: ShapeList, target: Int): ShapeList {
    match (xs) {
        .Nil => .Nil,
        .Cons(head, rest) => if (head == target) {
            removeShape(rest, target)
        } else {
            .Cons(head, removeShape(rest, target))
        },
    }
}

export fn canvasValid(c: Canvas): Bool {
    match (c.selected) {
        .None => true,
        .Some(id) => containsShape(c.shapes, id),
    }
}

export fn applyEdit(c: Canvas, edit: Edit): Canvas {
    match (edit) {
        .Add(id) => Canvas {
            shapes: .Cons(id, c.shapes),
            selected: c.selected,
        },
        .Select(id) => if (containsShape(c.shapes, id)) {
            Canvas {
                shapes: c.shapes,
                selected: .Some(id),
            }
        } else {
            c
        },
        .Remove(id) => match (c.selected) {
            .None => Canvas {
                shapes: removeShape(c.shapes, id),
                selected: .None,
            },
            .Some(sel) => if (sel == id) {
                Canvas {
                    shapes: removeShape(c.shapes, id),
                    selected: .None,
                }
            } else {
                Canvas {
                    shapes: removeShape(c.shapes, id),
                    selected: .Some(sel),
                }
            },
        },
    }
}

export fn applyEditsFrom(c: Canvas, edits: [Edit], idx: Int): Canvas
    requires (0 <= idx && idx <= edits.length())
    recurses (edits.length() - idx decreases)
    terminates (idx == edits.length())
{
    if (idx == edits.length()) {
        c
    } else {
        applyEditsFrom(applyEdit(c, edits.at(idx)), edits, idx + 1)
    }
}

export lemma initialCanvasValid(shapes: ShapeList)
    ensures (canvasValid(Canvas { shapes: shapes, selected: .None }))
{}

export lemma addPreservesContains(xs: ShapeList, added: Int, id: Int)
    requires (containsShape(xs, id))
    ensures (containsShape(.Cons(added, xs), id))
{
    if (added == id) {
        ()
    } else {
        ()
    }
}

export lemma removePreservesOther(xs: ShapeList, target: Int, id: Int)
    requires (containsShape(xs, id) && id != target)
    ensures (containsShape(removeShape(xs, target), id))
    recurses (shapeCount(xs) decreases)
{
    match (xs) {
        .Nil => (),
        .Cons(head, rest) => if (head == id) {
            ()
        } else if (head == target) {
            removePreservesOther(rest, target, id)
        } else {
            removePreservesOther(rest, target, id)
        },
    }
}

export lemma applyEditPreserves(c: Canvas, edit: Edit)
    requires (canvasValid(c))
    ensures (canvasValid(applyEdit(c, edit)))
{
    match (edit) {
        .Add(id) => match (c.selected) {
            .None => (),
            .Some(sel) => addPreservesContains(c.shapes, id, sel),
        },
        .Select(id) => if (containsShape(c.shapes, id)) {
            ()
        } else {
            ()
        },
        .Remove(id) => match (c.selected) {
            .None => (),
            .Some(sel) => if (sel == id) {
                ()
            } else {
                removePreservesOther(c.shapes, id, sel)
            },
        },
    }
}

export lemma applyEditsFromPreserves(c: Canvas, edits: [Edit], idx: Int)
    requires (0 <= idx && idx <= edits.length() && canvasValid(c))
    ensures (canvasValid(applyEditsFrom(c, edits, idx)))
    recurses (edits.length() - idx decreases)
{
    if (idx == edits.length()) {
        ()
    } else {
        let next = applyEdit(c, edits.at(idx));
        let () = applyEditPreserves(c, edits.at(idx));
        applyEditsFromPreserves(next, edits, idx + 1)
    }
}

export fn runSession(shapes: ShapeList, edits: [Edit]): Canvas
    ensures (canvasValid(return))
{
    let init = Canvas {
        shapes: shapes,
        selected: .None,
    };
    let () = initialCanvasValid(shapes);
    let () = applyEditsFromPreserves(init, edits, 0);
    applyEditsFrom(init, edits, 0)
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
    };
    let edits: [Edit] = [.Add(1), .Add(2), .Select(2), .Remove(1), .Remove(2)];
    let finalCanvas = runSession(.Nil, edits);
    let label = match (finalCanvas.selected) {
        .None => "none",
        .Some(_) => "some",
    };
    let () = io.println(ctx, "${label}:${shapeCount(finalCanvas.shapes)}").ignore();
    .Ok(())
}
"#,
    );

    let verify_out = s.buri(&["verify", "//..."]);
    assert!(
        verify_out.status.success(),
        "expected drawing editor proof to verify:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&verify_out.stdout),
        String::from_utf8_lossy(&verify_out.stderr),
    );

    let run_out = s.buri(&["run", "//cmd/app"]);
    assert!(
        run_out.status.success(),
        "expected verified native run to succeed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run_out.stdout),
        String::from_utf8_lossy(&run_out.stderr),
    );
    assert_eq!(String::from_utf8_lossy(&run_out.stdout).trim(), "none:0");
}

#[test]
fn verify_rejects_invalid_base_case_and_dangling_selection_edit() {
    assert_lib_fails_verify(
        "bad-base-case",
        r#"export enum ShapeList {
    Nil,
    Cons(Int, ShapeList),
}

export struct Canvas {
    export shapes: ShapeList,
    export selected: Option<Int>,
}

export fn containsShape(xs: ShapeList, id: Int): Bool {
    match (xs) {
        .Nil => false,
        .Cons(head, rest) => if (head == id) { true } else { containsShape(rest, id) },
    }
}

export fn canvasValid(c: Canvas): Bool {
    match (c.selected) {
        .None => true,
        .Some(id) => containsShape(c.shapes, id),
    }
}

export lemma badInitialCanvasValid(id: Int)
    ensures (canvasValid(Canvas { shapes: .Nil, selected: .Some(id) }))
{}
"#,
    );

    assert_lib_fails_verify(
        "dangling-selection-edit",
        r#"export enum ShapeList {
    Nil,
    Cons(Int, ShapeList),
}

export struct Canvas {
    export shapes: ShapeList,
    export selected: Option<Int>,
}

export enum Edit {
    Add(Int),
    ClearShapes,
}

export fn containsShape(xs: ShapeList, id: Int): Bool {
    match (xs) {
        .Nil => false,
        .Cons(head, rest) => if (head == id) { true } else { containsShape(rest, id) },
    }
}

export fn canvasValid(c: Canvas): Bool {
    match (c.selected) {
        .None => true,
        .Some(id) => containsShape(c.shapes, id),
    }
}

export fn applyEdit(c: Canvas, edit: Edit): Canvas {
    match (edit) {
        .Add(id) => Canvas {
            shapes: .Cons(id, c.shapes),
            selected: c.selected,
        },
        .ClearShapes => Canvas {
            shapes: .Nil,
            selected: c.selected,
        },
    }
}

export lemma addPreservesContains(xs: ShapeList, added: Int, id: Int)
    requires (containsShape(xs, id))
    ensures (containsShape(.Cons(added, xs), id))
{
    if (added == id) {
        ()
    } else {
        ()
    }
}

export lemma applyEditPreserves(c: Canvas, edit: Edit)
    requires (canvasValid(c))
    ensures (canvasValid(applyEdit(c, edit)))
{
    match (edit) {
        .Add(id) => match (c.selected) {
            .None => (),
            .Some(sel) => addPreservesContains(c.shapes, id, sel),
        },
        .ClearShapes => (),
    }
}
"#,
    );
}

#[test]
fn verify_rejects_circular_lemmas_and_accepts_well_founded_mutual_induction() {
    assert_lib_fails_verify(
        "circular-lemma-direct",
        r#"export lemma loopBad(n: Int)
    ensures (false)
{
    loopBad(n)
}
"#,
    );

    assert_lib_fails_verify(
        "circular-lemma-mutual",
        r#"export lemma pingBad(n: Int)
    ensures (false)
{
    pongBad(n)
}

export lemma pongBad(n: Int)
    ensures (false)
{
    pingBad(n)
}
"#,
    );

    assert_lib_fails_verify(
        "circular-lemma-mutual-non-decreasing",
        r#"export lemma pingStuck(n: Int)
    requires (n >= 0)
    ensures (false)
    recurses (n decreases)
{
    pongStuck(n)
}

export lemma pongStuck(n: Int)
    requires (n >= 0)
    ensures (false)
    recurses (n decreases)
{
    pingStuck(n)
}
"#,
    );

    assert_lib_verifies(
        "well-founded-mutual-induction",
        r#"export lemma evenStep(n: Int)
    requires (n >= 0)
    ensures (n >= 0)
    recurses (n decreases)
{
    if (n > 0) {
        oddStep(n - 1)
    } else {
        ()
    }
}

export lemma oddStep(n: Int)
    requires (n >= 0)
    ensures (n >= 0)
    recurses (n decreases)
{
    if (n > 0) {
        evenStep(n - 1)
    } else {
        ()
    }
}
"#,
    );
}

#[test]
fn release_erases_proof_only_lemmas_from_execution() {
    let s = Scratch::new("lemma-erasure");
    write_native_app(
        &s,
        r#"from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout };

export lemma hugeProofOnlyLemma(n: Int)
    requires (n >= 0)
    ensures (n >= 0)
    recurses (n decreases)
{
    if (n > 0) {
        hugeProofOnlyLemma(n - 1)
    } else {
        ()
    }
}

export fn compute(n: Int): Int
    requires (n >= 0)
    ensures (return >= 0)
{
    let () = hugeProofOnlyLemma(n);
    n
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
    };
    let v = compute(1000000000);
    let () = io.println(ctx, "${v}").ignore();
    .Ok(())
}
"#,
    );

    let verify_out = s.buri(&["verify", "//..."]);
    assert!(
        verify_out.status.success(),
        "expected lemma verification to succeed:\nstderr:\n{}",
        String::from_utf8_lossy(&verify_out.stderr),
    );

    let out = s.buri(&["run", "//cmd/app"]);
    assert!(
        out.status.success(),
        "expected native run with erased huge lemma to succeed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "1000000000");

    // Also verify the lemma symbol is completely absent from emitted release JS.
    let s_js = Scratch::new("lemma-erasure-js");
    write_node_app(
        &s_js,
        r#"from "core/io" import * as io;
from "node" import { NodeHost };
from "platform/effect" import { Stdout };

export lemma hugeProofOnlyLemma(n: Int)
    requires (n >= 0)
    ensures (n >= 0)
    recurses (n decreases)
{
    if (n > 0) {
        hugeProofOnlyLemma(n - 1)
    } else {
        ()
    }
}

export fn main(host: NodeHost): Result<(), Str> {
    let ctx = context {
        Stdout: host.stdout,
    };
    let () = hugeProofOnlyLemma(1000000000);
    let () = io.println(ctx, "ok").ignore();
    .Ok(())
}
"#,
    );
    let build_js = s_js.buri(&["build", "--release", "--output=node", "//cmd/app"]);
    assert!(
        build_js.status.success(),
        "expected release JS build to succeed:\nstderr:\n{}",
        String::from_utf8_lossy(&build_js.stderr),
    );
    let js_path = s_js.root.join("out/cmd/app/node/main.mjs");
    if let Ok(js) = std::fs::read_to_string(&js_path) {
        assert!(
            !js.contains("hugeProofOnlyLemma"),
            "expected proof-only lemma to be erased from emitted JS"
        );
    }
}

#[test]
fn verify_lemma_edge_cases_and_formatting() {
    // 1. Formatting a file with `lemma` declarations (with and without contracts).
    let s_fmt = Scratch::new("lemma-fmt");
    s_fmt.write("lib/m/BUILD.buri", "library {}\n");
    s_fmt.write(
        "lib/m/lib.buri",
        r#"lemma trivial() {}

export lemma withContract(n: Int)
    requires (n >= 0)
    ensures (n >= 0)
{}
"#,
    );
    let fmt_out = s_fmt.buri(&["format", "--check", "lib/m/lib.buri"]);
    assert!(
        fmt_out.status.success(),
        "expected `buri format --check` to succeed on formatted lemmas:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&fmt_out.stdout),
        String::from_utf8_lossy(&fmt_out.stderr),
    );
    let ver_fmt = s_fmt.buri(&["verify", "--force", "//lib/m"]);
    assert!(
        ver_fmt.status.success(),
        "expected trivial + contract lemmas to verify:\n{}",
        String::from_utf8_lossy(&ver_fmt.stderr),
    );

    // 2. Positive edge cases:
    //    - lemma with `recurses (n increases)` + `terminates` called from another cyclic lemma SCC
    //    - `assume_unconditional_ensures` during `trigger_conds`, with no-ensures fn, and no-ret ensures fn
    //    - `eval_decided_body` with `Stmt::Let`, `Stmt::Expr`, `match` guard, undecided `if`, undecided `match`
    //    - `unfold_pure_call` on stdlib fn (`option.withDefault`)
    //    - `expr_to_term` with `List.push` inside `ensures`, non-empty `Block`, impure `CallFn` in `if`
    //    - `try_fire_match` when `ps` is unreachable (`false && match ...`), cascading contradiction in `trigger_conds`
    //    - `prove_bool_expr_d` via `Eq(t, 1)` both directly and after unfolding pure argument
    assert_lib_verifies(
        "lemma-positive-edge-cases",
        r#"from "core/option" import * as option;
from "core/option" import { Option };
from "platform/effect" import { Allocator, Stdout };

export lemma upToTen(n: Int)
    requires (n <= 10)
    recurses (n increases)
    terminates (n >= 10)
{
    if (n < 10) {
        let () = upToTen(n + 1);
        ()
    } else {
        ()
    }
}

export lemma downFrom(n: Int)
    requires (n >= 0)
    recurses (n decreases)
{
    if (n > 0) {
        let () = upToTen(0);
        let () = downFrom(n - 1);
        ()
    } else {
        ()
    }
}

fn inc(x: Int): Int
    ensures (return == x + 1)
{
    x + 1
}

fn deferredWithCall(flag: Bool, x: Int): Bool {
    if (flag) {
        inc(x) > x
    } else {
        true
    }
}

export fn triggerDeferredCall(flag: Bool, x: Int): Int
    requires (deferredWithCall(flag, x))
    ensures (return == x)
{
    if (flag) {
        x
    } else {
        x
    }
}

fn countDownNoEns(n: Int): Int
    recurses (n decreases)
    terminates (n <= 0)
{
    if (n <= 0) {
        0
    } else {
        countDownNoEns(n - 1)
    }
}

fn noRetEns(x: Int): Int
    ensures (x == x)
{
    x
}

export fn useNoEnsAndNoRet(x: Int): Int
    requires (countDownNoEns(x) == countDownNoEns(x))
    requires (noRetEns(x) == x)
    ensures (({ return }) == x)
{
    x
}

export fn selfRecInEnsures(n: Int): Int
    requires (n >= 0)
    ensures (selfRecInEnsures(n - 1) == selfRecInEnsures(n - 1))
    recurses (n decreases)
    terminates (n <= 0)
{
    if (n <= 0) {
        0
    } else {
        selfRecInEnsures(n - 1)
    }
}

fn withBlock(x: Int): Int {
    let y = x + 1;
    y
}

fn guardedMatch(o: Option<Int>): Int {
    match (o) {
        .Some(v) if v > 0 => v,
        .Some(_) => 0,
        .None => 1,
    }
}

fn isPos(x: Int): Bool {
    x > 0
}

export fn unfoldBlockAndGuard(x: Int): Int
    requires (x > 0 && x < 1000000)
    ensures (isPos(withBlock(x)) && isPos(guardedMatch(.None)))
{
    x
}

fn wrapId(x: Int): Int {
    x
}

fn opaquePred(x: Int): Bool {
    x > 0
}

struct BoxB {
    v: Bool,
}

lemma needPred(x: Int)
    requires (opaquePred(x))
{}

export fn eqTrueDirectAndUnfolded(x: Int): Int
    ensures (return == x)
{
    let bx = BoxB { v: true };
    if (opaquePred(x) == bx.v) {
        let () = needPred(x);
        x
    } else {
        x
    }
}

export fn negatedEmptyBlock(x: Int): Int
    requires (x <= 0)
    ensures (!({ x > 0 }))
{
    x
}

export fn pushInIf<C: Allocator>(ctx: C, xs: [Int], x: Int): Int
    ensures (return >= 0)
{
    if (xs.push(ctx, x).length() == xs.length() + 1) {
        xs.length()
    } else {
        0
    }
}

fn checkIo<C: Stdout>(ctx: C): Bool {
    true
}

export fn impureIfAndBlock<C: Stdout>(ctx: C, x: Int): Int
    requires (x > 0)
    ensures (return > 0)
{
    if (checkIo(ctx)) {
        if ({ let y = x; y > 0 }) {
            x
        } else {
            x
        }
    } else {
        x
    }
}

export fn unreachableMatchAndCascade(o: Option<Int>, b: Bool, c: Bool): Int
    requires (if (b) { false } else { true })
    requires (if (c) { true } else { false })
    ensures (return == 0)
{
    if (b) {
        0
    } else {
        0
    }
}

export fn falseAndMatch(o: Option<Int>): Int
    ensures (return == 1)
{
    if (false && match (o) { .None => true, .Some(_) => true }) { 0 } else { 1 }
}
"#,
    );

    // 3. Negative syntax/semantic/verification edge cases:
    //    - parser: lemma missing `{` body
    let s_parse = Scratch::new("lemma-bad-body");
    s_parse.write("lib/m/BUILD.buri", "library {}\n");
    s_parse.write("lib/m/lib.buri", "lemma badBody(x: Int);\n");
    let out_parse = s_parse.buri(&["verify", "--force", "//lib/m"]);
    assert!(
        !out_parse.status.success(),
        "expected parse error for lemma without body"
    );

    //    - semantics: lemma with unpaired `recurses (... increases)`
    let s_inc = Scratch::new("lemma-unpaired-inc");
    s_inc.write("lib/m/BUILD.buri", "library {}\n");
    s_inc.write(
        "lib/m/lib.buri",
        r#"lemma badInc(n: Int)
    recurses (n increases)
{
}
"#,
    );
    let out_inc = s_inc.buri(&["verify", "--force", "//lib/m"]);
    assert!(
        !out_inc.status.success(),
        "expected unpaired-termination-clause error"
    );

    //    - verifier negative cases covering:
    //      * lemma with runtime effect (`Stdout`)
    //      * lemma used as first-class function value (`FnRef`)
    //      * recursive lemma failing `next_m >= 0` and `next_m < cur_m`
    //      * mutual cycle with no-contract lemma, `increases` measure, untranslatable measure, negative `next_m`
    //      * `unfold_depth >= 2` (3-deep predicate), stdlib `unfold_pure_call`, undecided `if`/`match` in `eval_decided_body`
    let neg_cases = [
        (
            "lemma-runtime-effect",
            r#"from "platform/effect" import { Stdout };

export lemma ioLemma<C: Stdout>(ctx: C) {}
"#,
            "cannot require runtime effects",
        ),
        (
            "lemma-as-fn-value",
            r#"lemma helper() {}

export fn takeHelper(): fn() => () {
    helper
}
"#,
            "first-class function value",
        ),
        (
            "lemma-bad-neg-measure",
            r#"export lemma badNeg(n: Int)
    recurses (n decreases)
{
    if (n > -5) {
        let () = badNeg(n - 1);
        ()
    } else {
        ()
    }
}
"#,
            "non-negative",
        ),
        (
            "lemma-bad-no-decrease",
            r#"export lemma badNoDec(n: Int)
    requires (n >= 0)
    recurses (n decreases)
{
    let () = badNoDec(n);
    ()
}
"#,
            "strictly decreases",
        ),
        (
            "mutual-no-contract",
            r#"export lemma a(n: Int) {
    let () = b(n);
    ()
}

export lemma b(n: Int) {
    let () = a(n);
    ()
}
"#,
            "circular lemma dependency",
        ),
        (
            "mutual-increases-dir",
            r#"export lemma a(n: Int)
    requires (n <= 10)
    recurses (n increases)
    terminates (n >= 10)
{
    if (n < 10) {
        let () = b(n + 1);
        ()
    } else {
        ()
    }
}

export lemma b(n: Int)
    requires (n <= 10)
    recurses (n increases)
    terminates (n >= 10)
{
    if (n < 10) {
        let () = a(n + 1);
        ()
    } else {
        ()
    }
}
"#,
            "circular lemma dependency",
        ),
        (
            "mutual-untranslatable-measure",
            r#"export lemma a(n: Int)
    recurses (if (n > 0) { n } else { 0 } decreases)
{
    if (n > 0) {
        let () = b(n - 1);
        ()
    } else {
        ()
    }
}

export lemma b(n: Int)
    recurses (if (n > 0) { n } else { 0 } decreases)
{
    if (n > 0) {
        let () = a(n - 1);
        ()
    } else {
        ()
    }
}
"#,
            "mutual lemma recursion measure progress",
        ),
        (
            "mutual-negative-next-measure",
            r#"export lemma a(n: Int)
    recurses (n decreases)
{
    if (n > -5) {
        let () = b(n - 1);
        ()
    } else {
        ()
    }
}

export lemma b(n: Int)
    recurses (n decreases)
{
    if (n > -5) {
        let () = a(n - 1);
        ()
    } else {
        ()
    }
}
"#,
            "non-negative",
        ),
        (
            "unfold-depth-and-undecided",
            r#"from "core/option" import { Option };
from "core/str" import * as str;

fn p3(x: Int): Bool {
    x > 0
}

fn p2(x: Int): Bool {
    p3(x)
}

fn p1(x: Int): Bool {
    p2(x)
}

fn pickIf(b: Bool, x: Int, y: Int): Int {
    if (b) { x } else { y }
}

fn pickMatch(o: Option<Int>, x: Int): Int {
    match (o) {
        .Some(v) => v,
        .None => x,
    }
}

fn checkBool(v: Bool): Bool {
    v
}

export fn deepPred(x: Int): Int
    requires (x > 0)
    ensures (p1(x))
{
    x
}

export fn undecidedIfPred(b: Bool, x: Int, y: Int): Int
    requires (x > 0 && y > 0)
    ensures (p3(pickIf(b, x, y)))
{
    x
}

export fn undecidedMatchPred(o: Option<Int>, x: Int): Int
    requires (x > 0)
    ensures (p3(pickMatch(o, x)))
{
    x
}

export fn stdlibUnfoldSkip(s: Str): Str
    ensures (checkBool(s.contains("a")))
{
    s
}
"#,
            "verification-failed",
        ),
        (
            "lemma-parser-recovery-depth",
            r#"export fn broken( { lemma }
lemma recovered(): () { () }
"#,
            "error",
        ),
        (
            "domain-tdiv-nonpos-denom",
            r#"export fn badDiv(a: Int, b: Int): Int
    requires (a >= -5 && b >= 1)
    ensures (a / b >= 0)
{
    0
}
"#,
            "verification-failed",
        ),
        (
            "split-depth-exhausted-bool-eq-and-neg",
            r#"export fn deepBoolEq(
    a: Bool,
    b: Bool,
    c: Bool,
    d: Bool,
    e: Bool,
    f: Bool,
    g: Bool,
    h: Bool,
): Bool
    ensures (a == (b == (c == (d == (e == (f == (g == h)))))))
{
    a
}

export fn deepBoolNeg(
    a: Bool,
    b: Bool,
    c: Bool,
    d: Bool,
    e: Bool,
    f: Bool,
    g: Bool,
): Bool
    requires (g)
    ensures (a == (b == (c == (d == (e == (f == g))))))
{
    a
}
"#,
            "verification-failed",
        ),
    ];

    for (label, src, expected) in neg_cases {
        let s = Scratch::new(label);
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["verify", "--force", "//lib/m"]);
        assert!(
            !out.status.success(),
            "{label}: expected verification to fail"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(expected),
            "{label}: expected diagnostic containing `{expected}`, got:\n{stderr}"
        );
    }
}

#[test]
fn verify_ticket_dispenser_ghost_history_and_old_contracts() {
    let s = Scratch::new("ghost-dispenser-ok");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"from "core/set" import * as set;
from "core/set" import { Set };

export struct Dispenser {
    export next: Int,
    export ghost issued: Set<Int>,
    invariant (self.next >= 0),
    invariant (forall (k: Int) (self.issued.has(k) => k < self.next)),
}

export fn newDispenser(): Dispenser
    ensures (return.next == 0)
    ensures (forall (k: Int) (!return.issued.has(k)))
{
    Dispenser {
        next: 0,
        issued: set.empty<Int>(),
    }
}

export fn issue(d: Dispenser): (Int, Dispenser)
    ensures (!old(d.issued).has(return.0))
    ensures (forall (k: Int) (return.1.issued.has(k) == (old(d.issued).has(k) || k == return.0)))
    ensures (return.1.next == old(d.next) + 1)
{
    let ticket = d.next;
    let next = Dispenser {
        next: d.next + 1,
        issued: d.issued.insert(ticket),
    };
    (ticket, next)
}

export fn skip(d: Dispenser, delta: Int): Dispenser
    requires (delta >= 0)
    ensures (return.next == old(d.next) + delta)
    ensures (forall (k: Int) (return.issued.has(k) == old(d.issued).has(k)))
{
    Dispenser {
        next: d.next + delta,
        issued: d.issued,
    }
}

export fn reset(d: Dispenser, floor: Int): Dispenser
    requires (floor >= d.next)
    ensures (return.next == floor)
    ensures (forall (k: Int) (return.issued.has(k) == old(d.issued).has(k)))
{
    Dispenser {
        next: floor,
        issued: d.issued,
    }
}
"#,
    );
    let out = s.buri(&["verify", "--force", "//lib/m"]);
    assert!(
        out.status.success(),
        "expected dispenser verification to pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
fn verify_rejects_faulty_dispenser_reset_clearing_history_or_reissuing() {
    let cases = [
        (
            "clears-history",
            r#"from "core/set" import * as set;
from "core/set" import { Set };

export struct Dispenser {
    export next: Int,
    export ghost issued: Set<Int>,
    invariant (self.next >= 0),
    invariant (forall (k: Int) (self.issued.has(k) => k < self.next)),
}

export fn badReset(d: Dispenser): Dispenser
    ensures (forall (k: Int) (return.issued.has(k) == old(d.issued).has(k)))
{
    Dispenser {
        next: 0,
        issued: set.empty<Int>(),
    }
}
"#,
        ),
        (
            "reissues-old-number",
            r#"from "core/set" import { Set };

export struct Dispenser {
    export next: Int,
    export ghost issued: Set<Int>,
    invariant (self.next >= 0),
    invariant (forall (k: Int) (self.issued.has(k) => k < self.next)),
}

export fn badReset(d: Dispenser): Dispenser
    ensures (forall (k: Int) (return.issued.has(k) == old(d.issued).has(k)))
{
    Dispenser {
        next: 0,
        issued: d.issued,
    }
}
"#,
        ),
    ];

    for (label, src) in cases {
        let s = Scratch::new(&format!("ghost-bad-{label}"));
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["verify", "--force", "//lib/m"]);
        assert!(
            !out.status.success(),
            "{label}: expected buri verify --force to reject faulty reset"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("verification-failed"),
            "{label}: expected [verification-failed], got:\n{stderr}"
        );
    }
}

#[test]
fn verify_rejects_ghost_reads_in_executable_code_and_old_outside_ensures() {
    let cases = [
        (
            "branch-on-ghost",
            "ghost-in-executable",
            r#"from "core/set" import { Set };

export struct Dispenser {
    export next: Int,
    export ghost issued: Set<Int>,
}

export fn leak(d: Dispenser): Int {
    if (d.issued.has(0)) { 1 } else { 0 }
}
"#,
        ),
        (
            "return-ghost",
            "ghost-in-executable",
            r#"from "core/set" import { Set };

export struct Dispenser {
    export next: Int,
    export ghost issued: Set<Int>,
}

export fn leak(d: Dispenser): Set<Int> {
    d.issued
}
"#,
        ),
        (
            "pattern-bind-ghost",
            "ghost-in-executable",
            r#"from "core/set" import { Set };

export struct Dispenser {
    export next: Int,
    export ghost issued: Set<Int>,
}

export fn leak(d: Dispenser): Bool {
    let Dispenser { next: _, issued } = d;
    issued.has(0)
}
"#,
        ),
        (
            "old-in-requires",
            "old-outside-ensures",
            r#"export fn bad(x: Int): Int
    requires (old(x) >= 0)
{
    x
}
"#,
        ),
    ];

    for (label, expected_code, src) in cases {
        let s = Scratch::new(&format!("ghost-sem-{label}"));
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["build", "//lib/m"]);
        assert!(
            !out.status.success(),
            "{label}: expected buri build to fail with [{expected_code}]"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(expected_code),
            "{label}: expected [{expected_code}], got:\n{stderr}"
        );
    }
}

#[test]
fn verify_ghost_history_erases_with_zero_allocation_and_unchanged_repr() {
    let s = Scratch::new("ghost-erasure");
    s.write(
        "lib/m/BUILD.buri",
        "library {\n    test {\n        sources: [\"test/dispenser_test.buri\"]\n    }\n}\n",
    );
    s.write(
        "lib/m/lib.buri",
        r#"from "core/set" import * as set;
from "core/set" import { Set };

export struct Dispenser {
    export next: Int,
    export ghost issued: Set<Int>,
    invariant (self.next >= 0),
    invariant (forall (k: Int) (self.issued.has(k) => k < self.next)),
}

derive Equal, Show for Dispenser;

export fn newDispenser(): Dispenser {
    Dispenser {
        next: 0,
        issued: set.empty<Int>(),
    }
}

export fn issue(d: Dispenser): (Int, Dispenser) {
    let ticket = d.next;
    let next = Dispenser {
        next: d.next + 1,
        issued: d.issued.insert(ticket),
    };
    (ticket, next)
}

export fn skip(d: Dispenser, delta: Int): Dispenser
    requires (delta >= 0)
{
    Dispenser {
        next: d.next + delta,
        issued: d.issued,
    }
}
"#,
    );
    s.write(
        "lib/m/test/dispenser_test.buri",
        r#"from "//lib/m" import { Dispenser, issue, newDispenser, skip };
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };

test "ghost history erases with zero allocation and unchanged repr" {
    let d0 = newDispenser();
    let (t0, d1) = issue(d0);
    let (t1, d2) = issue(d1);
    let d3 = skip(d2, 3);
    assert.equal(t0, 0);
    assert.equal(t1, 1);
    assert.equal(d3.next, 5);
    let sameNext = skip(newDispenser(), 5);
    assert.equal(d3, sameNext);
    let ctx = context {
        Allocator: alloc(),
    };
    assert.equal(d3.show(ctx), "Dispenser { next: 5 }");
}
"#,
    );
    let out = s.buri(&["test", "//lib/m"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && stdout.contains("1 passed"),
        "expected buri test to run and pass with erased ghost fields:\nstdout:\n{stdout}\nstderr:\n{stderr}",
    );
}

#[test]
fn verify_ghost_edge_cases_formatting_erasure_and_set_algebra() {
    // 1. Formatting (`buri format --check`) and reference docs (`buri doc`) with ghost fields,
    //    contextual `ghost` field name, local/static `old` shadowing, and ghost fn fields.
    let s_fmt = Scratch::new("ghost-fmt-doc");
    s_fmt.write("lib/m/BUILD.buri", "library {}\n");
    s_fmt.write(
        "lib/m/lib.buri",
        r#"export struct WithGhost {
    export value: Int,
    export ghost history: Int,
}

export struct ContextualGhost {
    export ghost: Int,
}

export fn old(x: Int): Int {
    x
}

export fn callShadowedOld(x: Int): Int {
    let a = old(x);
    let old = fn(y: Int) => y + 1;
    a + old(x)
}
"#,
    );
    let fmt_out = s_fmt.buri(&["format", "--check", "lib/m/lib.buri"]);
    assert!(
        fmt_out.status.success(),
        "expected `buri format --check` to succeed on ghost fields:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&fmt_out.stdout),
        String::from_utf8_lossy(&fmt_out.stderr),
    );
    let doc_out = s_fmt.buri(&["docs", "search", "WithGhost"]);
    assert!(
        doc_out.status.success(),
        "expected `buri doc` to succeed on ghost fields:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&doc_out.stdout),
        String::from_utf8_lossy(&doc_out.stderr),
    );
    let build_fmt = s_fmt.buri(&["build", "//lib/m"]);
    assert!(
        build_fmt.status.success(),
        "expected build of contextual ghost & shadowed old to succeed:\n{}",
        String::from_utf8_lossy(&build_fmt.stderr),
    );

    // 2. Runtime erasure edge cases:
    //    - Ghost-only struct `Show` (`GhostOnly {}`)
    //    - `Json` derive skipping ghost fields
    //    - `Option<WithStrAndGhost>` niche layout with ghost field
    //    - Struct update updating ONLY ghost field vs updating both non-ghost and ghost
    //    - Tuple `return.0` in `ensures` lowered in dev test
    //    - Pattern matching ghost field: wildcard in exec, binding in contract & ghost init
    //    - Calling non-ghost fn field in exec, ghost fn field in ghost init & contract
    let s_rt = Scratch::new("ghost-runtime-edges");
    s_rt.write(
        "lib/m/BUILD.buri",
        "library {\n    test {\n        sources: [\"test/edges_test.buri\"]\n    }\n}\n",
    );
    s_rt.write(
        "lib/m/lib.buri",
        r#"from "core/json" import { ToJson };
from "core/set" import * as set;
from "core/set" import { Set };

export struct GhostOnly {
    export ghost tag: Int,
}

derive Equal, Show for GhostOnly;

export struct Entry {
    export label: Str,
    export count: Int,
    export ghost seen: Set<Int>,
}

derive Equal, Show, ToJson for Entry;

export struct Callbacks {
    export run: fn(Int) => Int,
    export ghost spec: fn(Int) => Int,
}

export fn makeGhostOnly(n: Int): GhostOnly {
    GhostOnly { tag: n }
}

export fn makeEntry(label: Str, count: Int): Entry {
    Entry {
        label,
        count,
        seen: set.empty<Int>(),
    }
}

export fn recordGhostOnly(e: Entry, k: Int): Entry {
    Entry {
        ..e,
        seen: e.seen.insert(k),
    }
}

export fn bumpAndRecord(e: Entry, k: Int): Entry
    requires (match (e) {
        Entry { label: _, count, seen } => count >= 0 && !seen.has(-1),
    })
    ensures (return.seen.insert(k).has(k))
{
    let Entry { label: _, count, seen: _ } = e;
    Entry {
        ..e,
        count: count + 1,
        seen: match (e) {
            Entry { label: _, count: _, seen } => seen.insert(k),
        },
    }
}

export fn pairWithContract(pair: (Int, Entry)): (Int, Entry)
    requires (pair.0 >= 0)
    ensures (return.0 >= 0)
{
    pair
}

export fn wrapOptional(e: Entry, present: Bool): Option<Entry> {
    if (present) {
        .Some(e)
    } else {
        .None
    }
}

export fn runCallbacks(c: Callbacks, x: Int): Int
    requires (c.spec(x) == c.spec(x))
{
    let _g = GhostOnly { tag: c.spec(x) };
    c.run(x)
}
"#,
    );
    s_rt.write(
        "lib/m/test/edges_test.buri",
        r#"from "//lib/m" import {
    Callbacks,
    bumpAndRecord,
    makeEntry,
    makeGhostOnly,
    pairWithContract,
    recordGhostOnly,
    runCallbacks,
    wrapOptional,
};
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };

test "ghost-only show" {
    let ctx = context { Allocator: alloc() };
    let g = makeGhostOnly(7);
    assert.equal(g.show(ctx), "GhostOnly {}");
}

test "entry recordGhostOnly" {
    let e0 = makeEntry("ok", 1);
    let e1 = recordGhostOnly(e0, 10);
    assert.equal(e0, e1);
}

test "entry bumpAndRecord" {
    let e0 = makeEntry("ok", 1);
    let e2 = bumpAndRecord(e0, 20);
    assert.equal(e2.count, 2);
}

test "entry json" {
    let ctx = context { Allocator: alloc() };
    let e0 = makeEntry("ok", 1);
    let _j = e0.toJson(ctx);
}

test "tuple contract and option niche" {
    let e0 = makeEntry("ok", 1);
    let (n, _) = pairWithContract((1, e0));
    assert.equal(n, 1);
    let opt = wrapOptional(e0, true);
    let got = match (opt) {
        .Some(v) => v.count,
        .None => -1,
    };
    assert.equal(got, 1);
}

test "callbacks fn fields" {
    let cb = Callbacks {
        run: fn(x: Int) => x + 1,
        spec: fn(x: Int) => x + 1,
    };
    assert.equal(runCallbacks(cb, 4), 5);
}
"#,
    );
    let rt_out = s_rt.buri(&["test", "//lib/m"]);
    let rt_stdout = String::from_utf8_lossy(&rt_out.stdout);
    let rt_stderr = String::from_utf8_lossy(&rt_out.stderr);
    assert!(
        rt_out.status.success() && rt_stdout.contains("6 passed"),
        "expected ghost runtime edge-case test to pass:\nstdout:\n{rt_stdout}\nstderr:\n{rt_stderr}",
    );

    // 3. Semantic error edge cases for `old(...)`, ghost fn field call, wrong arg count,
    //    and non-Allocator effectful call with omitted ctx inside ghost initializer.
    let sem_cases = [
        (
            "old-return",
            "return-outside-ensures",
            r#"export fn f(x: Int): Int
    ensures (old(return) == x)
{
    x
}
"#,
        ),
        (
            "old-two-args",
            "old-outside-ensures",
            r#"export fn f(x: Int): Int
    ensures (old(x, x) == x)
{
    x
}
"#,
        ),
        (
            "ghost-fn-field-exec",
            "ghost-in-executable",
            r#"export struct Callbacks {
    export ghost spec: fn(Int) => Int,
}

export fn bad(c: Callbacks, x: Int): Int {
    c.spec(x)
}
"#,
        ),
        (
            "wrong-arg-count",
            "argument-count",
            r#"fn add(a: Int, b: Int): Int { a + b }

export fn bad(x: Int): Int {
    add(x)
}
"#,
        ),
        (
            "ghost-non-alloc-effect",
            "argument-count",
            r#"from "platform/effect" import { Clock };

fn readNow<C: Clock>(ctx: C, offset: Int): Int {
    offset
}

export struct S {
    export x: Int,
    export ghost t: Int,
}

export fn bad(x: Int): S {
    S {
        x,
        t: readNow(x),
    }
}
"#,
        ),
    ];
    for (label, expected_code, src) in sem_cases {
        let s = Scratch::new(&format!("ghost-sem-edge-{label}"));
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["build", "//lib/m"]);
        assert!(
            !out.status.success(),
            "{label}: expected buri build to fail with [{expected_code}]"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(expected_code),
            "{label}: expected [{expected_code}], got:\n{stderr}"
        );
    }

    // 4. Positive Set algebra & boolean equivalence verification (covering insert/remove/union/
    //    intersect/difference in both positive and negated membership, plus `!=` on Bool).
    let s_alg = Scratch::new("ghost-set-algebra-ok");
    s_alg.write("lib/m/BUILD.buri", "library {}\n");
    s_alg.write(
        "lib/m/lib.buri",
        r#"from "core/set" import * as set;
from "core/set" import { Set };
from "platform/effect" import { Allocator };

export struct Holder {
    export ghost s: Set<Int>,
}

export fn insertNeg(h: Holder, x: Int): Holder
    ensures (forall (k: Int) (!return.s.has(k) == (!old(h.s).has(k) && k != x)))
    ensures (forall (k: Int) (return.s.has(k) != (!old(h.s).has(k) && k != x)))
{
    Holder { s: h.s.insert(x) }
}

export fn removeBoth(h: Holder, x: Int): Holder
    ensures (forall (k: Int) (return.s.has(k) == (old(h.s).has(k) && k != x)))
    ensures (forall (k: Int) (!return.s.has(k) == (k == x || !old(h.s).has(k))))
{
    Holder { s: h.s.remove(x) }
}

export fn unionBoth(a: Holder, b: Holder): Holder
    ensures (forall (k: Int) (return.s.has(k) == (old(a.s).has(k) || old(b.s).has(k))))
    ensures (forall (k: Int) (!return.s.has(k) == (!old(a.s).has(k) && !old(b.s).has(k))))
{
    Holder { s: a.s.union(b.s) }
}

export fn intersectBoth(a: Holder, b: Holder): Holder
    ensures (forall (k: Int) (return.s.has(k) == (old(a.s).has(k) && old(b.s).has(k))))
    ensures (forall (k: Int) (!return.s.has(k) == (!old(a.s).has(k) || !old(b.s).has(k))))
{
    Holder { s: a.s.intersect(b.s) }
}

export fn diffBoth(a: Holder, b: Holder): Holder
    ensures (forall (k: Int) (return.s.has(k) == (old(a.s).has(k) && !old(b.s).has(k))))
    ensures (forall (k: Int) (!return.s.has(k) == (!old(a.s).has(k) || old(b.s).has(k))))
{
    Holder { s: a.s.difference(b.s) }
}

export fn orNeAnd(a: Holder, b: Holder): Holder
    ensures (forall (k: Int) ((old(a.s).has(k) || old(b.s).has(k)) != (!old(a.s).has(k) && !old(b.s).has(k))))
    ensures (forall (k: Int) (!(old(a.s).has(k) && old(b.s).has(k)) == (!old(a.s).has(k) || !old(b.s).has(k))))
{
    a
}

export fn insertHasEq(h: Holder, x: Int, k: Int): Holder
    requires (k == x)
    ensures (return.s.has(k))
{
    Holder { s: h.s.insert(x) }
}

export fn removeNotHasEq(h: Holder, x: Int, k: Int): Holder
    requires (k == x)
    ensures (!return.s.has(k))
{
    Holder { s: h.s.remove(x) }
}

export fn checkNegOpt(o1: Option<Int>, o2: Option<Int>): Bool
    requires (!o1.isSome() && !o2.isNone())
    ensures (!o1.isSome() && !o2.isNone())
{
    true
}

export fn checkNegOr(a: Bool, b: Bool): Bool
    requires (!a && !b)
    ensures (!(a || b))
{
    true
}

export fn deepInsertChain<C: Allocator>(ctx: C, s: Set<Int>, k: Int): Bool
    requires (k != 1 && k != 2 && k != 3 && k != 4 && k != 5 && k != 6 && k != 7 && k != 8 && k != 9)
    ensures (true)
{
    let s1 = s.insert(ctx, 1);
    let s2 = s1.insert(ctx, 2);
    let s3 = s2.insert(ctx, 3);
    let s4 = s3.insert(ctx, 4);
    let s5 = s4.insert(ctx, 5);
    let s6 = s5.insert(ctx, 6);
    let s7 = s6.insert(ctx, 7);
    let s8 = s7.insert(ctx, 8);
    let s9 = s8.insert(ctx, 9);
    s9.has(k)
}

export fn modSigned(a: Int, b: Int): Int
    requires (b > 0)
    ensures (true)
{
    a % b
}
"#,
    );
    let alg_out = s_alg.buri(&["verify", "--force", "//lib/m"]);
    assert!(
        alg_out.status.success(),
        "expected set algebra verification to pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&alg_out.stdout),
        String::from_utf8_lossy(&alg_out.stderr),
    );

    // 5. Negative Set algebra & depth-limit & unlowerable Set.has cases.
    let neg_alg_cases = [
        (
            "or-lhs-fail",
            r#"from "core/set" import { Set };
export struct Holder { export ghost s: Set<Int> }
export fn f(a: Holder, b: Holder): Holder
    ensures (forall (k: Int) ((old(b.s).has(k) || old(a.s).has(k)) == old(a.s).has(k)))
{ a }
"#,
        ),
        (
            "not-and-lhs-fail",
            r#"from "core/set" import { Set };
export struct Holder { export ghost s: Set<Int> }
export fn f(a: Holder, b: Holder): Holder
    ensures (forall (k: Int) (!(old(b.s).has(k) && old(a.s).has(k)) == !old(a.s).has(k)))
{ a }
"#,
        ),
        (
            "remove-neg-eq-fail",
            r#"from "core/set" import { Set };
export struct Holder { export ghost s: Set<Int> }
export fn f(h: Holder, x: Int): Holder
    ensures (forall (k: Int) (!return.s.has(k) == !old(h.s).has(k)))
{ Holder { s: h.s.remove(x) } }
"#,
        ),
        (
            "intersect-neg-fail",
            r#"from "core/set" import { Set };
export struct Holder { export ghost s: Set<Int> }
export fn f(a: Holder, b: Holder): Holder
    ensures (forall (k: Int) (!return.s.has(k) == !old(b.s).has(k)))
{ Holder { s: a.s.intersect(b.s) } }
"#,
        ),
        (
            "diff-neg-fail",
            r#"from "core/set" import { Set };
export struct Holder { export ghost s: Set<Int> }
export fn f(a: Holder, b: Holder): Holder
    ensures (forall (k: Int) (!return.s.has(k) == old(b.s).has(k)))
{ Holder { s: a.s.difference(b.s) } }
"#,
        ),
        (
            "bool-ne-fail",
            r#"from "core/set" import { Set };
export struct Holder { export ghost s: Set<Int> }
export fn f(a: Holder, b: Holder): Holder
    ensures (forall (k: Int) (old(a.s).has(k) != old(b.s).has(k)))
{ a }
"#,
        ),
        (
            "depth-limit-assumed",
            r#"from "core/set" import { Set };
export struct Holder { export ghost s: Set<Int> }
export fn f(h: Holder): Holder
    ensures (forall (k: Int) (return.s.has(k) => (k == 5 || k == 4 || k == 3 || k == 2 || old(h.s).has(k))))
{
    Holder { s: h.s.insert(1).insert(2).insert(3).insert(4).insert(5) }
}
"#,
        ),
        (
            "depth-limit-true-false",
            r#"from "core/set" import { Set };
export struct Holder { export ghost s: Set<Int> }
export fn f(h: Holder, k: Int): Holder
    requires (k != 1 && k != 2 && k != 3 && k != 4 && k != 5)
    requires (h.s.has(k))
    ensures (return.s.has(k) && !return.s.has(0))
{
    Holder { s: h.s.insert(1).insert(2).insert(3).insert(4).insert(5) }
}
"#,
        ),
        (
            "intersect-true-fail",
            r#"from "core/set" import { Set };
export struct Holder { export ghost s: Set<Int> }
export fn f(a: Holder, b: Holder, k: Int): Holder
    ensures (return.s.has(k))
{ Holder { s: a.s.intersect(b.s) } }
"#,
        ),
        (
            "diff-true-fail",
            r#"from "core/set" import { Set };
export struct Holder { export ghost s: Set<Int> }
export fn f(a: Holder, b: Holder, k: Int): Holder
    ensures (return.s.has(k))
{ Holder { s: a.s.difference(b.s) } }
"#,
        ),
        (
            "insert-false-depth-fail",
            r#"from "core/set" import { Set };
export struct Holder { export ghost s: Set<Int> }
export fn f(h: Holder, k: Int): Holder
    requires (k != 1 && k != 2 && k != 3 && k != 4 && k != 5)
    ensures (!return.s.has(k))
{
    Holder { s: h.s.insert(1).insert(2).insert(3).insert(4).insert(5) }
}
"#,
        ),
        (
            "insert-false-ne-fail",
            r#"from "core/set" import { Set };
export struct Holder { export ghost s: Set<Int> }
export fn f(h: Holder, x: Int, k: Int): Holder
    requires (!h.s.has(k))
    ensures (!return.s.has(k))
{ Holder { s: h.s.insert(x) } }
"#,
        ),
        (
            "remove-false-fail",
            r#"from "core/set" import { Set };
export struct Holder { export ghost s: Set<Int> }
export fn f(h: Holder, x: Int, k: Int): Holder
    ensures (!return.s.has(k))
{ Holder { s: h.s.remove(x) } }
"#,
        ),
        (
            "unlowerable-set-has",
            r#"from "core/set" import { Set };
export struct Holder { export ghost s: Set<Int> }
export fn f(h: Holder, b: Bool): Holder
    requires (h.s.has(if (b) { 1 } else { 2 }))
    ensures (return.s.has(if (b) { 1 } else { 2 }) == true)
    ensures (!return.s.has(if (b) { 1 } else { 2 }))
{ h }
"#,
        ),
        (
            "neg-split-depth-limit",
            r#"export fn f(
    o1: Option<Int>,
    o2: Option<Int>,
    o3: Option<Int>,
    o4: Option<Int>,
    o5: Option<Int>,
    o6: Option<Int>,
    flag: Bool,
): Int
    requires (
        o1.withDefault(0) >= 0
            && o2.withDefault(0) >= 0
            && o3.withDefault(0) >= 0
            && o4.withDefault(0) >= 0
            && o5.withDefault(0) >= 0
            && o6.withDefault(0) >= 0
    )
    ensures (!flag)
{ 0 }
"#,
        ),
        (
            "union-false-lhs-fail",
            r#"from "core/set" import { Set };
export struct Holder { export ghost s: Set<Int> }
export fn f(a: Holder, b: Holder, k: Int): Holder
    ensures (!return.s.has(k))
{ Holder { s: a.s.union(b.s) } }
"#,
        ),
        (
            "union-false-rhs-fail",
            r#"from "core/set" import { Set };
export struct Holder { export ghost s: Set<Int> }
export fn f(a: Holder, b: Holder, k: Int): Holder
    requires (!a.s.has(k))
    ensures (!return.s.has(k))
{ Holder { s: a.s.union(b.s) } }
"#,
        ),
        (
            "intersect-false-fail",
            r#"from "core/set" import { Set };
export struct Holder { export ghost s: Set<Int> }
export fn f(a: Holder, b: Holder, k: Int): Holder
    ensures (!return.s.has(k))
{ Holder { s: a.s.intersect(b.s) } }
"#,
        ),
        (
            "diff-false-fail",
            r#"from "core/set" import { Set };
export struct Holder { export ghost s: Set<Int> }
export fn f(a: Holder, b: Holder, k: Int): Holder
    ensures (!return.s.has(k))
{ Holder { s: a.s.difference(b.s) } }
"#,
        ),
    ];
    for (label, src) in neg_alg_cases {
        let s = Scratch::new(&format!("ghost-alg-neg-{label}"));
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["verify", "--force", "//lib/m"]);
        assert!(
            !out.status.success(),
            "{label}: expected verification to fail"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("verification-failed"),
            "{label}: expected [verification-failed], got:\n{stderr}"
        );
    }
}

#[test]
fn verify_refinement_two_list_fifo_queue_proves_all_obligations() {
    assert_lib_verifies(
        "refinement-two-list-fifo-ok",
        r#"from "platform/effect" import { Allocator };

export struct TwoListQueue {
    export front: [Int],
    export back: [Int],
}

export fn concreteEmpty(): TwoListQueue {
    TwoListQueue { front: [], back: [] }
}

export fn abstractEmpty(): [Int] {
    []
}

export fn concreteEnqueue<C: Allocator>(ctx: C, q: TwoListQueue, x: Int): TwoListQueue {
    TwoListQueue { front: q.front, back: q.back.push(ctx, x) }
}

export fn abstractEnqueue<C: Allocator>(ctx: C, s: [Int], x: Int): [Int] {
    s.push(ctx, x)
}

export fn rebalance<C: Allocator>(ctx: C, q: TwoListQueue): TwoListQueue
    requires (q.front.length() == 0 && q.back.length() > 0)
{
    TwoListQueue { front: q.back.reverse(ctx), back: [] }
}

export fn concreteDequeue<C: Allocator>(ctx: C, q: TwoListQueue): (TwoListQueue, Option<Int>) {
    let q2 = if (q.front.length() == 0 && q.back.length() > 0) {
        rebalance(ctx, q)
    } else {
        q
    };
    if (q2.front.length() == 0) {
        (q2, .None)
    } else {
        let lastIdx = q2.front.length() - 1;
        let head = q2.front.at(lastIdx);
        let restFront = q2.front.take(ctx, lastIdx);
        (TwoListQueue { front: restFront, back: q2.back }, .Some(head))
    }
}

export fn abstractDequeue<C: Allocator>(ctx: C, s: [Int]): ([Int], Option<Int>) {
    if (s.length() == 0) {
        (s, .None)
    } else {
        (s.drop(ctx, 1), .Some(s.at(0)))
    }
}

refinement TwoListQueueRefinement<C: Allocator> {
    project(ctx: C, q: TwoListQueue): [Int] {
        q.front.reverse(ctx).concat(ctx, q.back)
    }

    init empty(ctx: C): concreteEmpty() => abstractEmpty();

    step enqueue(ctx: C, q: TwoListQueue, x: Int):
        concreteEnqueue(ctx, q, x) => abstractEnqueue(ctx, project(ctx, q), x);

    internal rebalance(ctx: C, q: TwoListQueue)
        requires (q.front.length() == 0 && q.back.length() > 0)
        decreases (q.back.length()):
        rebalance(ctx, q);

    step dequeue(ctx: C, q: TwoListQueue):
        concreteDequeue(ctx, q) => abstractDequeue(ctx, project(ctx, q));
}
"#,
    );
}

#[test]
fn verify_refinement_two_list_queue_push_front_variant_proves() {
    assert_lib_verifies(
        "refinement-two-list-pushfront-ok",
        r#"from "platform/effect" import { Allocator };

export struct Queue {
    export front: [Int],
    export back: [Int],
}

export fn emptyQueue(): Queue {
    Queue { front: [], back: [] }
}

export fn enqueue<C: Allocator>(ctx: C, q: Queue, x: Int): Queue {
    Queue { front: q.front, back: q.back.pushFront(ctx, x) }
}

export fn rebalance<C: Allocator>(ctx: C, q: Queue): Queue
    requires (q.front.length() == 0 && q.back.length() > 0)
{
    Queue { front: q.back.reverse(ctx), back: [] }
}

export fn dequeue<C: Allocator>(ctx: C, q: Queue): (Queue, Option<Int>) {
    let q2 = if (q.front.length() == 0 && q.back.length() > 0) {
        rebalance(ctx, q)
    } else {
        q
    };
    if (q2.front.length() == 0) {
        (q2, .None)
    } else {
        (Queue { front: q2.front.drop(ctx, 1), back: q2.back }, .Some(q2.front.at(0)))
    }
}

export fn specDequeue<C: Allocator>(ctx: C, s: [Int]): ([Int], Option<Int>) {
    if (s.length() == 0) {
        (s, .None)
    } else {
        (s.drop(ctx, 1), .Some(s.at(0)))
    }
}

refinement PushFrontQueueRefinement<C: Allocator> {
    project(ctx: C, q: Queue): [Int] {
        q.front.concat(ctx, q.back.reverse(ctx))
    }

    init empty(ctx: C): emptyQueue() => [];

    step enqueue(ctx: C, q: Queue, x: Int):
        enqueue(ctx, q, x) => project(ctx, q).push(ctx, x);

    internal rebalance(ctx: C, q: Queue)
        requires (q.front.length() == 0 && q.back.length() > 0)
        decreases (q.back.length()):
        rebalance(ctx, q);

    step dequeue(ctx: C, q: Queue)
        ensures ({
            let (qNext, cOut) = dequeue(ctx, q);
            let (aNext, aOut) = specDequeue(ctx, project(ctx, q));
            project(ctx, qNext) == aNext && cOut == aOut
        });
}
"#,
    );
}

#[test]
fn verify_refinement_rejects_wrong_transfer_order() {
    let s = Scratch::new("refinement-wrong-transfer-order");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"from "platform/effect" import { Allocator };

export struct TwoListQueue {
    export front: [Int],
    export back: [Int],
}

export fn badRebalance<C: Allocator>(ctx: C, q: TwoListQueue): TwoListQueue
    requires (q.front.length() == 0 && q.back.length() > 0)
{
    // BUG: forgets `.reverse(ctx)`, breaking FIFO order!
    TwoListQueue { front: q.back, back: [] }
}

refinement BrokenQueueRefinement<C: Allocator> {
    project(ctx: C, q: TwoListQueue): [Int] {
        q.front.reverse(ctx).concat(ctx, q.back)
    }

    internal badRebalance(ctx: C, q: TwoListQueue)
        requires (q.front.length() == 0 && q.back.length() > 0)
        decreases (q.back.length()):
        badRebalance(ctx, q);
}
"#,
    );
    let out = s.buri(&["verify", "//lib/m"]);
    assert!(
        !out.status.success(),
        "expected buggy non-reversing rebalance to fail verification"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("verification-failed")
            && stderr.contains("BrokenQueueRefinement")
            && stderr.contains("badRebalance"),
        "expected diagnostic naming BrokenQueueRefinement and badRebalance, got:\n{stderr}"
    );
}

#[test]
fn verify_refinement_rejects_bad_init_and_bad_progress() {
    let s = Scratch::new("refinement-bad-init-progress");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"from "platform/effect" import { Allocator };

export struct TwoListQueue {
    export front: [Int],
    export back: [Int],
}

export fn badInit(): TwoListQueue {
    TwoListQueue { front: [1], back: [] }
}

export fn noopInternal(q: TwoListQueue): TwoListQueue {
    q
}

refinement BadInitAndProgress<C: Allocator> {
    project(ctx: C, q: TwoListQueue): [Int] {
        q.front.reverse(ctx).concat(ctx, q.back)
    }

    init badInit(ctx: C): badInit() => [];

    internal noopInternal(ctx: C, q: TwoListQueue)
        requires (q.back.length() > 0)
        decreases (q.back.length()):
        noopInternal(q);
}
"#,
    );
    let out = s.buri(&["verify", "//lib/m"]);
    assert!(
        !out.status.success(),
        "expected bad init and non-decreasing progress measure to fail verification"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("verification-failed")
            && stderr.contains("init `badInit`")
            && stderr.contains("progress `noopInternal`"),
        "expected diagnostics naming `init badInit` and `progress noopInternal`, got:\n{stderr}"
    );
}

#[test]
fn verify_refinement_edge_cases_formatting_errors_and_seq_ops() {
    // 1. Formatting (`buri format --check`) with empty refinement, empty project body/params,
    //    contextual 10-char `refinemexx` identifier, init ensures, step requires, and
    //    internal with and without decreases.
    let s_fmt = Scratch::new("refinement-fmt");
    s_fmt.write("lib/m/BUILD.buri", "library {}\n");
    s_fmt.write(
        "lib/m/lib.buri",
        r#"export fn refinemexx(x: Int): Int {
    x
}

export struct Boxed {
    export val: Int,
}

export fn idBox(b: Boxed): Boxed {
    b
}

refinement Empty {}

refinement NonEmptyProj {
    project(b: Boxed, x: Int): Int {
        b.val + x
    }
}

refinement FullFmt {
    project(): Int {}
    init zero(): Boxed { val: 0 } => 0;
    init zeroEns()
        ensures (true);
    step keep(b: Boxed)
        requires (b.val >= 0): idBox(b) => b.val;
    internal noopNoDec(b: Boxed): idBox(b);
    internal noopWithDec(b: Boxed)
        requires (b.val > 0)
        decreases (b.val): idBox(b);
}
"#,
    );
    let fmt_out = s_fmt.buri(&["format", "--check", "lib/m/lib.buri"]);
    assert!(
        fmt_out.status.success(),
        "expected refinement source to be formatted:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&fmt_out.stdout),
        String::from_utf8_lossy(&fmt_out.stderr),
    );

    // 2. Parse errors: unclosed refinement at EOF and unexpected ident after internal requires.
    for (label, src) in [
        ("unclosed-eof", "refinement Unclosed {\n"),
        (
            "bad-internal-ident",
            "export struct S { export x: Int }\nrefinement R {\n    internal bad(s: S) notdecreases: s;\n}\n",
        ),
    ] {
        let s = Scratch::new(&format!("refinement-parse-{label}"));
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["verify", "//lib/m"]);
        assert!(!out.status.success(), "{label}: expected parse error");
    }

    // 3. Missing `project` clause + `internal` without `project` (fallback state_param lookup).
    {
        let s = Scratch::new("refinement-missing-project");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"from "platform/effect" import { Allocator };

export struct Boxed {
    export val: Int,
}

refinement NoProject<C: Allocator> {
    init zero(ctx: C): Boxed { val: 0 } => 0;

    internal noop(ctx: C, b: Boxed): b;
}
"#,
        );
        let out = s.buri(&["verify", "//lib/m"]);
        assert!(!out.status.success(), "expected missing project to fail");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("missing a `project` clause"),
            "expected missing project diagnostic, got:\n{stderr}"
        );
    }

    // 4. Positive refinement covering:
    //    - nested structs (assume_type_facts depth==0) + struct invariant
    //    - List.empty(), List.get(), List.slice(), List.take(), List.drop(), List.isEmpty(), Str.isEmpty()
    //    - match on Option<Int>, Int (with -1), Bool, Struct, Tuple, with guard
    //    - Unary::Neg, Unary::Not, Float prims
    //    - Or, If, Prim, isEmpty, Bool var in ensures + assume_bool
    //    - swapped AddLe (a + b <= c + d where a <= d && b <= c) and a <= x + y (a <= x && 0 <= y)
    //    - contradictory paths (Lt, Eq both directions, Ne)
    //    - internal without decreases
    //    - init ensures
    //    - uninterpreted pure/alloc-only fn (depth limit) + CallValue non-project
    assert_lib_verifies(
        "refinement-rich-positive",
        r#"from "platform/effect" import { Allocator };
from "core/list" import { empty };

export struct Leaf {
    export n: Int,
}
derive Equal for Leaf;

export struct Mid {
    export leaf: Leaf,
}

export struct Outer {
    export mid: Mid,
    export xs: [Int],
    invariant (self.mid.leaf.n >= 0),
}

export struct SeqBox {
    export items: [Int],
}
derive Equal for SeqBox;

export trait Checkable {
    fn isOk(self): Bool;
}

impl Checkable for Leaf {
    fn isOk(self): Bool {
        self.n >= 0
    }
}

export fn isPositive(x: Int): Bool {
    x > 0
}

export fn deepRec(x: Int): Int
    decreases (x)
    ensures (return >= 0)
{
    if (x <= 0) {
        0
    } else {
        deepRec(x - 1)
    }
}

export fn deepAlloc<C: Allocator>(ctx: C, x: Int): Int
    requires (x >= 0)
{
    if (x <= 0) {
        0
    } else {
        deepAlloc(ctx, x - 1)
    }
}

export fn deepTake9<C: Allocator>(ctx: C, xs: [Int]): [Int] {
    let n = xs.length();
    xs.take(ctx, n)
        .take(ctx, n)
        .take(ctx, n)
        .take(ctx, n)
        .take(ctx, n)
        .take(ctx, n)
        .take(ctx, n)
        .take(ctx, n)
        .take(ctx, n)
}

export fn unwrapOrNeg(o: Option<Int>): Int {
    match (o) {
        .Some(0) => 0,
        .Some(v) if v > 0 => v,
        .Some(_) => -1,
        .None => -1,
    }
}

export fn matchMisc(b: Bool, n: Int, l: Leaf, p: (Int, Int)): Int {
    let a = match (b) {
        true => 1,
        false => 0,
    };
    let c = match (n) {
        -1 => 1,
        _ => 0,
    };
    let s = match (Leaf { n: 1 }) {
        Leaf { n: 0 } => 0,
        Leaf { n: v } => v,
    };
    let t = match ((1, 2)) {
        (0, _) => 0,
        (1, v) => v,
        _ => 0,
    };
    let Leaf { n: ln } = l;
    let (p0, p1) = p;
    a + c + s + t + ln + p0 + p1
}

export fn sliceAndTake<C: Allocator>(ctx: C, xs: [Int]): [Int]
    requires (xs.length() >= 3)
{
    let sl = xs.slice(ctx, 1, 3);
    let tk = xs.take(ctx, 2);
    let _ = xs.get(0);
    let _ = empty<Int>();
    let _ = xs.isEmpty();
    let _ = deepRec(10);
    let _ = deepAlloc(ctx, 10);
    sl.concat(ctx, tk)
}

export fn specSliceAndTake<C: Allocator>(ctx: C, xs: [Int]): [Int]
    requires (xs.length() >= 3)
{
    xs.drop(ctx, 1).take(ctx, 2).concat(ctx, xs.take(ctx, 2))
}

export fn optWrap(x: Int): Option<Int> {
    .Some(x)
}

export fn pairStep(l: Leaf, x: Int): (Leaf, Option<Int>) {
    (Leaf { n: l.n + x }, .Some(x))
}

refinement RichPositive<C: Allocator> {
    project(ctx: C, o: Outer): [Int] {
        o.xs
    }

    init emptyInit(ctx: C):
        Outer { mid: Mid { leaf: Leaf { n: 0 } }, xs: empty<Int>() } => [];

    init initEns(ctx: C)
        ensures (empty<Int>().isEmpty() && (true || false));

    step sliceEq(ctx: C, o: Outer)
        requires (o.xs.length() >= 3):
        Outer { mid: o.mid, xs: sliceAndTake(ctx, o.xs) } => specSliceAndTake(ctx, project(ctx, o));

    step ensuresArithAndExt(ctx: C, o: Outer, a: Int, b: Int, c: Int, d: Int, s: Str, x: Float, flag: Bool)
        requires (-1000 <= a && a <= 1000 && -1000 <= b && b <= 1000 && a <= d && b <= c && a <= b && 0 <= c && c <= 1000 && d <= 1000 && o.mid.leaf.n <= 1000 && (!flag || flag) && (s.isEmpty() || !s.isEmpty()) && (o.xs.isEmpty() || !o.xs.isEmpty()))
        ensures ({
            let _ = s.length();
            let _ = x + 1.0;
            let _ = -a;
            let _ = -x;
            let _ = !flag;
            let _ = optWrap(a);
            let _ = pairStep(o.mid.leaf, 1);
            (a + b <= c + d)
                && (a <= b + c)
                && (o.mid.leaf.n >= 0)
                && (false || a == a)
                && (if (o.xs.isEmpty()) {
                    o.xs.isEmpty()
                } else {
                    o.xs.length() > 0
                })
                && (if (flag) {
                    flag
                } else {
                    true
                })
                && (SeqBox { items: o.xs.reverse(ctx).reverse(ctx) } == SeqBox { items: o.xs })
                && ((a, b) == (a, b))
                && (Option.Some(o.xs.reverse(ctx).reverse(ctx)) == Option.Some(o.xs))
                && ([1, 2] == [1, 2])
                && (if (a < b && b <= a) {
                    false
                } else if (a == b && b < a) {
                    false
                } else if (a != b && a <= b && b <= a) {
                    false
                } else {
                    true
                })
        });

    step ensuresMatchesAndBranches(ctx: C, o: Outer, a: Int, b: Int, x: Float, opt: Option<Int>)
        requires (-1000 <= a && a <= 1000 && -1000 <= b && b <= 1000 && o.mid.leaf.n <= 1000)
        ensures ({
            let _ = unwrapOrNeg(.Some(1));
            let _ = unwrapOrNeg(.None);
            let _ = unwrapOrNeg(opt);
            let _ = matchMisc(true, -1, o.mid.leaf, (a, b));
            true
        });

    step ensuresCondForms(ctx: C, o: Outer, a: Int, b: Int, x: Float)
        ensures (
            (if (true) { true } else { false })
            && (if (a == 0 || b == 0) { true } else { true })
            && (if (x == x) { true } else { true })
            && (if (isPositive(a)) { true } else { true })
        );

    step ensuresSeqEdgeAt(ctx: C, o: Outer, a: Int)
        requires (o.xs.length() >= 1)
        ensures ({
            let _ = deepTake9(ctx, o.xs).at(0);
            let _ = [1, 2].at(0);
            true
        });

    step ensuresPushAt(ctx: C, o: Outer, a: Int)
        requires (o.xs.length() >= 1 && 0 <= a && a <= o.xs.length())
        ensures ({
            let _ = o.xs.push(ctx, 1).at(0);
            let _ = if (a != o.xs.length()) { o.xs.push(ctx, 1).at(a) } else { 0 };
            true
        });

    step ensuresPushFrontAt(ctx: C, o: Outer)
        requires (o.xs.length() >= 1)
        ensures ({
            let _ = o.xs.pushFront(ctx, 1).at(0);
            let _ = o.xs.pushFront(ctx, 1).at(1);
            true
        });

    internal noopNoDec(ctx: C, o: Outer):
        o;
}
"#,
    );

    // 5. Negative refinement cases covering failure branches:
    //    - internal with no params (`missing concrete state parameter`)
    //    - step MapsTo 3-tuple (non-pair tuple)
    //    - step MapsTo pair with state mismatch and output mismatch
    //    - step ensures failing on Bool, Or, If, Prim Eq/Cmp/Float, CallTrait, isEmpty, Struct, Tuple, Enum
    //    - init ensures failing
    //    - internal progress failing on non-negative (`m_after < 0`)
    //    - effectful call (Console) in refinement
    {
        let s = Scratch::new("refinement-negative-branches");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"from "platform/effect" import { Allocator, Stdout };

export struct Boxed {
    export n: Int,
}
derive Equal for Boxed;

export trait Checkable {
    fn isOk(self): Bool;
}

impl Checkable for Boxed {
    fn isOk(self): Bool {
        self.n >= 0
    }
}

export fn isPositive(x: Int): Bool {
    x > 0
}

export fn makeBox(n: Int): Boxed {
    Boxed { n: n }
}

export fn deepStdout<C: Stdout>(ctx: C, n: Int): Int {
    if (n <= 0) {
        0
    } else {
        deepStdout(ctx, n - 1)
    }
}

export fn pairBadState(b: Boxed): (Boxed, Int) {
    (Boxed { n: b.n + 1 }, 0)
}

export fn pairBadOut(b: Boxed): (Boxed, Int) {
    (b, 1)
}

export fn tripleStep(b: Boxed): (Boxed, Int, Int) {
    (b, 1, 2)
}

export fn badNegProgress(b: Boxed): Boxed {
    Boxed { n: b.n - 2 }
}

refinement NegativeCases<C: Allocator + Stdout, T: Checkable> {
    project(ctx: C, b: Boxed): Int {
        b.n
    }

    init badInitEns(ctx: C)
        ensures (false);

    step badPairState(ctx: C, b: Boxed):
        pairBadState(b) => (project(ctx, b), 0);

    step badPairOut(ctx: C, b: Boxed):
        pairBadOut(b) => (project(ctx, b), 0);

    step badTriple(ctx: C, b: Boxed):
        tripleStep(b) => (project(ctx, b), 1, 2);

    step badAnd(ctx: C)
        ensures (false && true);

    step badOr(ctx: C)
        ensures (false || false);

    step badIf(ctx: C, flag: Bool)
        ensures (if (flag) { false } else { true });

    step badPrimEq(ctx: C, b: Boxed)
        ensures (b.n == b.n + 1);

    step badPrimLt(ctx: C, b: Boxed)
        ensures (b.n < b.n);

    step badFloatEq(ctx: C, x: Float)
        ensures (x == x);

    step badFloatLt(ctx: C, x: Float)
        ensures (x < x);

    step badIsEmpty(ctx: C, xs: [Int])
        ensures (xs.isEmpty());

    step badBoolVar(ctx: C, flag: Bool)
        ensures (flag);

    step badTraitNonEq(ctx: C, t: T)
        ensures ({
            let _ = "a".concat(ctx, "b");
            t.isOk()
        });

    step badNonEmptyFn(ctx: C, a: Int)
        ensures (isPositive(a));

    step badStructEq(ctx: C)
        ensures (Boxed { n: 1 } == Boxed { n: 2 });

    step badTupleEq(ctx: C)
        ensures ((1, 2) == (1, 3));

    step badEnumPayload(ctx: C)
        ensures (Option.Some(1) == Option.Some(2));

    step badEnumVariant(ctx: C)
        ensures (Option.Some(1) == Option.None);

    step badEnumUnknown(ctx: C, o: Option<Int>)
        ensures (o == Option.Some(1));

    step badStdoutCall(ctx: C)
        ensures (deepStdout(ctx, 10) == 1);

    internal noParam():
        makeBox(0);

    internal negProgress(ctx: C, b: Boxed)
        requires (b.n == 1)
        decreases (b.n):
        badNegProgress(b);
}
"#,
        );
        let out = s.buri(&["verify", "//lib/m"]);
        assert!(
            !out.status.success(),
            "expected negative refinement cases to fail"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("missing concrete state parameter")
                && stderr.contains("badInitEns")
                && stderr.contains("badPairState")
                && stderr.contains("badPairOut")
                && stderr.contains("negProgress"),
            "expected diagnostics for negative refinement cases, got:\n{stderr}"
        );
    }

    // Parser recovery on `refinement` at both nested depth (> 0) and top-level depth (== 0),
    // plus left-additive monotonicity `a <= x && 0 <= y => a <= x + y` in `domain::prove_le_d`.
    {
        let s = Scratch::new("refinement-recovery-and-add-mono");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"export fn broken( { refinement }
refinement R { project(x: Int): Int { x } }
"#,
        );
        let out = s.buri(&["verify", "//lib/m"]);
        assert!(!out.status.success(), "expected parse error");
    }
    assert_lib_verifies(
        "refinement-domain-add-mono-left",
        r#"export fn addMonoLeft(a: Int, x: Int, y: Int): Int
    requires (a <= x && 0 <= y)
    ensures (a <= x + y)
{
    0
}
"#,
    );
}

#[test]
fn verify_named_contracts_decreases_formatting_and_json_report() {
    let s = Scratch::new("named-contracts-decreases-json");
    s.write("lib/m/BUILD.buri", "library {}\n");
    let src = r#"export fn clamp(x: Int, lo: Int, hi: Int): Int
    requires validRange (lo <= hi)
    ensures inBounds (lo <= return && return <= hi)
    ensures (return >= lo)
{
    if (x < lo) { lo } else if (x > hi) { hi } else { x }
}

export fn countDown(n: Int): Int
    requires (n >= 0)
    decreases steps (n)
{
    if (n == 0) { 0 } else { countDown(n - 1) }
}

export fn firstOrZero(xs: [Int]): Int {
    if (xs.length() > 0) { xs.at(0) } else { 0 }
}
"#;
    s.write("lib/m/lib.buri", src);

    // Format round-trip preserves named `requires`, `ensures`, and `decreases`.
    let fmt = s.buri(&["format", "lib/m/lib.buri"]);
    assert!(fmt.status.success(), "expected buri format to succeed");
    let formatted = std::fs::read_to_string(s.root.join("lib/m/lib.buri")).unwrap();
    assert!(
        formatted.contains("requires validRange (lo <= hi)")
            && formatted.contains("ensures inBounds (lo <= return && return <= hi)")
            && formatted.contains("decreases steps (n)"),
        "expected formatted named contracts, got:\n{formatted}"
    );

    // JSON report emits deterministic obligation IDs with `"proved"` status.
    let out = s.buri(&["verify", "--json", "//lib/m"]);
    assert!(
        out.status.success(),
        "expected verify --json to succeed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("lib/m/lib.buri::clamp::ensures::inBounds")
            && stdout.contains("lib/m/lib.buri::clamp::ensures::2")
            && stdout.contains("lib/m/lib.buri::countDown::decreases::steps")
            && stdout.contains("lib/m/lib.buri::firstOrZero::body::1")
            && stdout.contains("\"status\":\"proved\"")
            && stdout.contains("\"engine\":\"native\""),
        "expected structured JSON obligation IDs, got:\n{stdout}"
    );
}

#[test]
fn verify_rejects_broken_decreases_and_reports_refuted_json() {
    let s = Scratch::new("broken-decreases-refuted-json");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"export fn badClamp(x: Int, lo: Int, hi: Int): Int
    requires (lo <= hi)
    ensures inBounds (lo <= return && return <= hi)
{
    x
}

export fn badCount(n: Int): Int
    requires (n >= 0)
    decreases (n)
{
    if (n == 0) { 0 } else { badCount(n) }
}

export fn badIndex(xs: [Int]): Int {
    xs.at(0)
}
"#,
    );

    let out = s.buri(&["verify", "--json", "//lib/m"]);
    assert!(!out.status.success(), "expected verify --json to fail");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("lib/m/lib.buri::badClamp::ensures::inBounds")
            && stdout.contains("lib/m/lib.buri::badCount::decreases::1")
            && stdout.contains("lib/m/lib.buri::badIndex::body::1")
            && stdout.contains("\"status\":\"refuted\""),
        "expected refuted obligations in JSON, got:\n{stdout}"
    );

    // Duplicate `decreases` clause is rejected cleanly.
    let s2 = Scratch::new("duplicate-decreases");
    s2.write("lib/m/BUILD.buri", "library {}\n");
    s2.write(
        "lib/m/lib.buri",
        r#"export fn dup(n: Int): Int
    decreases (n)
    decreases (n)
{
    0
}
"#,
    );
    let out2 = s2.buri(&["verify", "//lib/m"]);
    assert!(
        !out2.status.success(),
        "expected duplicate decreases to fail"
    );

    // Stray identifier after a contract clause exits `fn_contracts` cleanly.
    let s3 = Scratch::new("stray-ident-after-contract");
    s3.write("lib/m/BUILD.buri", "library {}\n");
    s3.write(
        "lib/m/lib.buri",
        "export fn bad(n: Int): Int\n    requires (n >= 0)\n    bogus\n{\n    0\n}\n",
    );
    let out3 = s3.buri(&["verify", "//lib/m"]);
    assert!(
        !out3.status.success(),
        "expected stray identifier after contract to fail"
    );
}

#[test]
fn verify_struct_transition_passes_and_rejects_regressions_and_nested_replacements() {
    let s = Scratch::new("struct-transition-ok");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"from "core/map" import * as map;
from "core/map" import { Map };
from "platform/effect" import { Allocator };

export struct Cursor {
    export committed: Int,
    export applied: Int,
    invariant (0 <= self.applied && self.applied <= self.committed),
    transition (self.committed >= old(self.committed)),
    transition (self.applied >= old(self.applied)),
}

export struct Cluster {
    export nodes: Map<Int, Cursor>,
}

// Fresh constructor checks `invariant` only (no prior Cursor).
export fn newCursor(): Cursor {
    Cursor { committed: 0, applied: 0 }
}

export fn applyThrough(cursor: Cursor, index: Int): Cursor {
    if (cursor.applied <= index && index <= cursor.committed) {
        Cursor { committed: cursor.committed, applied: index }
    } else {
        cursor
    }
}

// Adding a genuinely new key is legal.
export fn addNode<C: Allocator>(ctx: C, cluster: Cluster, id: Int): Cluster {
    if (!cluster.nodes.has(id)) {
        Cluster { nodes: cluster.nodes.insert(ctx, id, newCursor()) }
    } else {
        cluster
    }
}

// Advancing an existing node monotonically is legal (including overwriting the same key twice).
export fn advanceNode<C: Allocator>(ctx: C, cluster: Cluster, id: Int, index: Int): Cluster {
    match (cluster.nodes.get(id)) {
        .Some(prev) => {
            let mid = cluster.nodes.insert(ctx, id, prev);
            Cluster { nodes: mid.insert(ctx, id, applyThrough(prev, index)) }
        },
        .None => cluster,
    }
}

// A non-exported field literally named `transition` still parses and formats cleanly,
// and structs with plain Map fields (non-transition value types) verify without nested checks.
export struct WithField {
    transition: Int,
}

export struct PlainCluster {
    res: Result<Int, Int>,
    counts: Map<Int, Int>,
    plain: Map<Int, WithField>,
}

export fn touchPlain(pc: PlainCluster): PlainCluster
    requires (true)
{
    pc
}

export fn touchPlainUnannotated(pc: PlainCluster): PlainCluster {
    pc
}
"#,
    );

    let fmt = s.buri(&["format", "lib/m/lib.buri"]);
    assert!(fmt.status.success(), "expected format to succeed");
    let formatted = std::fs::read_to_string(s.root.join("lib/m/lib.buri")).unwrap();
    assert!(
        formatted.contains("transition (self.committed >= old(self.committed))")
            && formatted.contains("transition: Int"),
        "expected formatted transition clause and field, got:\n{formatted}"
    );

    let out = s.buri(&["verify", "--json", "//lib/m"]);
    assert!(
        out.status.success(),
        "expected valid transitions to verify:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("lib/m/lib.buri::applyThrough::transition::1")
            && stdout.contains("\"status\":\"proved\""),
        "expected proved transition in JSON, got:\n{stdout}"
    );

    // 1. Removing the lower-bound guard regresses `applied` and fails `transition`.
    // 2. Ignoring `cursor` and returning a fresh literal fails `transition`.
    // 3. Direct nested map replacement with a fresh Cursor fails `transition`.
    // 4. Remove-then-insert nested map replacement fails `transition`.
    for (name, bad_fn) in [
        (
            "regression-guard-removed",
            r#"export fn badApply(cursor: Cursor, index: Int): Cursor {
    if (0 <= index && index <= cursor.committed) {
        Cursor { committed: cursor.committed, applied: index }
    } else {
        cursor
    }
}"#,
        ),
        (
            "silent-reset",
            r#"export fn resetCursor(cursor: Cursor): Cursor {
    Cursor { committed: 0, applied: 0 }
}"#,
        ),
        (
            "nested-direct-replace",
            r#"export fn resetNode<C: Allocator>(ctx: C, cluster: Cluster, id: Int): Cluster {
    Cluster { nodes: cluster.nodes.insert(ctx, id, Cursor { committed: 0, applied: 0 }) }
}"#,
        ),
        (
            "nested-remove-then-insert",
            r#"export fn resetNodeViaRemove<C: Allocator>(ctx: C, cluster: Cluster, id: Int): Cluster {
    let removed = cluster.nodes.remove(ctx, id);
    Cluster { nodes: removed.insert(ctx, id, Cursor { committed: 0, applied: 0 }) }
}"#,
        ),
    ] {
        let sb = Scratch::new(&format!("struct-transition-bad-{name}"));
        sb.write("lib/m/BUILD.buri", "library {}\n");
        sb.write(
            "lib/m/lib.buri",
            &format!(
                r#"from "core/map" import * as map;
from "core/map" import {{ Map }};
from "platform/effect" import {{ Allocator }};

export struct Cursor {{
    export committed: Int,
    export applied: Int,
    invariant (0 <= self.applied && self.applied <= self.committed),
    transition (self.committed >= old(self.committed)),
    transition (self.applied >= old(self.applied)),
}}

export struct Cluster {{
    export nodes: Map<Int, Cursor>,
}}

{bad_fn}
"#
            ),
        );
        let out = sb.buri(&["verify", "--json", "//lib/m"]);
        assert!(
            !out.status.success(),
            "expected broken transition case `{name}` to fail:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
    }
}

#[test]
fn verify_native_smt_linear_arithmetic_vacuity_lengths_and_counterexamples() {
    // 1. Multi-variable linear arithmetic (Farkas certificate) and cheap length facts.
    assert_lib_verifies(
        "native-smt-lia-and-lengths",
        r#"from "platform/effect" import { Allocator };

export fn weightedBound(x: Int, y: Int): Int
    requires (x * 1 <= 4 && x <= 4 && y <= 4 && 0 * x <= 0 && x * y <= x * y)
    ensures linearBound (2 * x + 3 * y <= 20)
{
    0
}

export fn eliminatedVar(x: Int, y: Int, z: Int): Int
    requires (x + y <= 10 && 4 <= x && z < y)
    ensures (z < 6)
{
    0
}

export fn preservesLengths<C: Allocator>(ctx: C, xs: [Int]): Int
    requires (xs.length() > 0)
    ensures (return == xs.at(0))
{
    let rev = xs.reverse(ctx);
    let sorted = rev.sort(ctx);
    let mapped = sorted.map(ctx, fn(v) => v + 1);
    let _ = mapped.at(0);
    xs.at(0)
}

export fn optIfIsSome(b: Bool, a: Option<Int>, c: Option<Int>): Int
    requires ((if (b) { a } else { c }).isSome())
    ensures (return == 0)
{
    0
}
"#,
    );

    // 2. Vacuous preconditions fail automatically (both single-var and multi-var linear).
    let sv = Scratch::new("native-smt-vacuous-requires");
    sv.write("lib/m/BUILD.buri", "library {}\n");
    sv.write(
        "lib/m/lib.buri",
        r#"export fn impossible(x: Int): Int
    requires (x > 5 && x < 3)
    ensures (return == 999)
{
    0
}

export fn impossibleLinear(a: Int, b: Int): Int
    requires (a + b >= 10 && a <= 3 && b <= 3)
    ensures (return == 999)
{
    0
}
"#,
    );
    let out_v = sv.buri(&["verify", "//lib/m"]);
    assert!(
        !out_v.status.success(),
        "expected vacuous precondition to fail"
    );
    let stderr_v = String::from_utf8_lossy(&out_v.stderr);
    assert!(
        stderr_v.contains("vacuous precondition"),
        "expected vacuous precondition diagnostic, got:\n{stderr_v}"
    );

    // 3. Refuted obligation includes symbolic counterexample in JSON report.
    let sc = Scratch::new("native-smt-counterexample");
    sc.write("lib/m/BUILD.buri", "library {}\n");
    sc.write(
        "lib/m/lib.buri",
        r#"export fn tooLow(x: Int, y: Int): Int
    requires (0 <= x && x <= 10 && x + y <= 20)
    ensures (return >= 5)
{
    x
}
"#,
    );
    let out_c = sc.buri(&["verify", "--json", "//lib/m"]);
    assert!(!out_c.status.success(), "expected refuted obligation");
    let stdout_c = String::from_utf8_lossy(&out_c.stdout);
    assert!(
        stdout_c.contains("\"status\":\"refuted\"")
            && stdout_c.contains("\"counterexample\":\"symbolic:"),
        "expected symbolic counterexample in JSON, got:\n{stdout_c}"
    );
}

#[test]
fn verify_modular_cache_unfolded_invalidation_and_mutual_cycles() {
    // 1. Modular cache populates `.buri/cache/verify`, reuses warm entries, and
    //    invalidates when a callee breaks its contract.
    let s = Scratch::new("verify-modular-cache");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"export struct Pos {
    export n: Int,
    invariant (self.n >= 0),
}

export fn keepPos(p: Pos): Pos {
    p
}

export fn idGeneric<T>(x: T): T
    requires (true)
{
    x
}

export fn countdown(n: Int): Int
    requires (n >= 0)
    decreases (n)
{
    if (n == 0) {
        0
    } else {
        countdown(n - 1)
    }
}

export fn isPositive(x: Int): Bool {
    x > 0
}

export fn callerUnfolded(x: Int): Int
    requires (x >= 0 && x < 1000000)
    ensures (isPositive(return))
{
    x + 1
}

export fn helper(x: Int): Int
    requires (x >= 0)
    ensures (return > x)
{
    x + 1
}

export fn caller(x: Int): Int
    requires (x >= 0)
    ensures (return > x)
{
    helper(x)
}
"#,
    );
    let out1 = s.buri(&["verify", "//lib/m"]);
    assert!(
        out1.status.success(),
        "cold verify should pass:\n{}",
        String::from_utf8_lossy(&out1.stderr)
    );
    assert!(
        s.root.join(".buri/cache/verify").exists(),
        "expected verify cache directory to be populated"
    );

    // Warm run with unchanged code uses cached entries and passes.
    let out2 = s.buri(&["verify", "--json", "//lib/m"]);
    assert!(out2.status.success(), "warm verify should pass");

    // Change helper's body while still satisfying its contract: still passes.
    s.write(
        "lib/m/lib.buri",
        r#"export fn isPositive(x: Int): Bool {
    x > 0
}

export fn callerUnfolded(x: Int): Int
    requires (x >= 0 && x < 1000000)
    ensures (isPositive(return))
{
    x + 1
}

export fn helper(x: Int): Int
    requires (x >= 0)
    ensures (return > x)
{
    x + 2
}

export fn caller(x: Int): Int
    requires (x >= 0)
    ensures (return > x)
{
    helper(x)
}
"#,
    );
    let out3 = s.buri(&["verify", "//lib/m"]);
    assert!(
        out3.status.success(),
        "contract-preserving body edit should pass"
    );

    // Break unfolded helper's body (same byte length so callerUnfolded's key is unchanged):
    // must invalidate callerUnfolded's cache entry via unfolded hash check and fail!
    s.write(
        "lib/m/lib.buri",
        r#"export fn isPositive(x: Int): Bool {
    x > 9
}

export fn callerUnfolded(x: Int): Int
    requires (x >= 0 && x < 1000000)
    ensures (isPositive(return))
{
    x + 1
}

export fn helper(x: Int): Int
    requires (x >= 0)
    ensures (return > x)
{
    x
}

export fn caller(x: Int): Int
    requires (x >= 0)
    ensures (return > x)
{
    helper(x)
}
"#,
    );
    let out4 = s.buri(&["verify", "//lib/m"]);
    assert!(!out4.status.success(), "broken helper must fail verify");

    // 2. Mutually recursive functions claiming `ensures` without `decreases` fail
    //    on both cold and warm caches; adding `decreases` succeeds.
    let sc = Scratch::new("verify-mutual-cycle-bad");
    sc.write("lib/m/BUILD.buri", "library {}\n");
    sc.write(
        "lib/m/lib.buri",
        r#"export fn a(x: Int): Int
    ensures (return >= 0)
{
    b(x)
}

export fn b(x: Int): Int
    ensures (return >= 0)
{
    a(x)
}
"#,
    );
    let out_bad = sc.buri(&["verify", "//lib/m"]);
    assert!(
        !out_bad.status.success(),
        "mutually recursive ensures cycle without decreases must fail"
    );
    let stderr_bad = String::from_utf8_lossy(&out_bad.stderr);
    assert!(
        stderr_bad.contains("mutually recursive contract cycle"),
        "expected cycle diagnostic, got:\n{stderr_bad}"
    );

    let sc_ok = Scratch::new("verify-mutual-cycle-ok");
    sc_ok.write("lib/m/BUILD.buri", "library {}\n");
    sc_ok.write(
        "lib/m/lib.buri",
        r#"export fn evenDown(n: Int): Int
    requires (n >= 0)
    ensures (return >= 0)
    decreases (n)
{
    if (n == 0) { 0 } else { oddDown(n - 1) }
}

export fn oddDown(n: Int): Int
    requires (n >= 0)
    ensures (return >= 0)
    decreases (n)
{
    if (n == 0) { 0 } else { evenDown(n - 1) }
}
"#,
    );
    let out_ok = sc_ok.buri(&["verify", "//lib/m"]);
    assert!(
        out_ok.status.success(),
        "well-founded mutual recursion with decreases should pass:\n{}",
        String::from_utf8_lossy(&out_ok.stderr)
    );
}

#[test]
fn verify_statemachine_explore_implementation_and_executability_classification() {
    let s = Scratch::new("statemachine-explore-impl");
    s.write(
        "lib/m/BUILD.buri",
        "library {\n    test {\n        sources: [\"test/cursor.buri\"]\n    }\n}\n",
    );
    s.write(
        "lib/m/lib.buri",
        r#"derive Equal for Cursor;
export struct Cursor {
    export committed: Int,
    export applied: Int,
    invariant (0 <= self.applied && self.applied <= self.committed),
    transition (self.committed >= old(self.committed)),
    transition (self.applied >= old(self.applied)),
}

export enum Action {
    Commit,
    Apply,
}

export fn step(c: Cursor, action: Action): Cursor {
    match (action) {
        .Commit => if (c.committed < 3) {
            Cursor { committed: c.committed + 1, applied: c.applied }
        } else {
            c
        },
        .Apply => if (c.applied < c.committed) {
            Cursor { committed: c.committed, applied: c.applied + 1 }
        } else {
            c
        },
    }
}

export fn allNonNeg(xs: [Int]): Int
    requires (forall (i: Int) (0 <= i && i < xs.length() => xs.at(i) >= 0))
    ensures proofOnlyQuant (forall (i: Int) (0 <= i && i < xs.length() => xs.at(i) >= 0))
{
    0
}
"#,
    );
    s.write(
        "lib/m/test/cursor.buri",
        r#"from "core/testing/assert" import * as assert;
from "core/testing/statemachine" import * as statemachine;
from "core/testing/statemachine" import { ImplementationSpec };
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };
from "//lib/m" import { Action, Cursor, step };

test "cursor exploration checks invariants and transitions" {
    let ctx = context {
        Allocator: alloc(),
    };
    let res = statemachine.exploreImplementation(ctx, ImplementationSpec {
        initial: Cursor { committed: 0, applied: 0 },
        step: fn(_c, s, a) => step(s, a),
        actions: fn(_c, _s) => [Action.Commit, Action.Apply],
        stateKey: fn(_c, s) => (s.committed, s.applied),
        maxStates: 50,
        maxDepth: 10,
        invariants: [("bounds", fn(s) => 0 <= s.applied && s.applied <= s.committed)],
        transitions: [("monotonic", fn(oldS, newS) => newS.committed >= oldS.committed && newS.applied >= oldS.applied)],
        skippedProofOnly: ["allNonNeg::ensures::proofOnlyQuant"],
    });
    assert.isTrue(res.summary.statesExplored > 0);
    assert.isFalse(res.summary.hitStateLimit);
    assert.equal(res.skippedProofOnly.length(), 1);
}
"#,
    );

    let out_v = s.buri(&["verify", "--json", "//lib/m"]);
    assert!(
        out_v.status.success(),
        "expected verify --json to pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out_v.stdout),
        String::from_utf8_lossy(&out_v.stderr),
    );
    let stdout_v = String::from_utf8_lossy(&out_v.stdout);
    assert!(
        stdout_v.contains("\"executability\":\"executable\"")
            && stdout_v.contains("\"executability\":\"proof_only\""),
        "expected executable and proof_only classifications in JSON, got:\n{stdout_v}"
    );

    let out_t = s.buri(&["test", "//lib/m"]);
    assert!(
        out_t.status.success(),
        "expected statemachine exploreImplementation test to pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out_t.stdout),
        String::from_utf8_lossy(&out_t.stderr),
    );

    // Compile error under `--json` still prints diagnostics to stderr.
    let s_err = Scratch::new("verify-json-compile-error");
    s_err.write("lib/m/BUILD.buri", "library {}\n");
    s_err.write("lib/m/lib.buri", "export fn bad(): Int { \"oops\" }\n");
    let out_err = s_err.buri(&["verify", "--json", "//lib/m"]);
    assert!(!out_err.status.success(), "expected compile error to fail");
    assert!(
        !String::from_utf8_lossy(&out_err.stderr).is_empty(),
        "expected diagnostic on stderr under --json"
    );
}

#[test]
fn verify_lean_export_generates_modules_obligations_and_audit() {
    let s = Scratch::new("verify-lean-export");
    s.write(
        "lib/m/BUILD.buri",
        r#"library {
    proofs {
        sources: ["proofs/cursor.lean"]
        guarantees: ["Generated.clamp_inBounds_obligation"]
    }
}
"#,
    );
    s.write(
        "lib/m/lib.buri",
        r#"from "platform/effect" import { Allocator };

export struct Cursor {
    export committed: Int,
    export applied: Int,
    export note: Option<Int>,
}

export enum Step {
    Commit,
    Apply(Int),
    Set { at: Int },
}

export fn zero(): Int
    ensures (return == 0)
{
    0
}

export fn clamp(x: Int, lo: Int, hi: Int): Int
    requires (lo <= hi)
    ensures inBounds (lo <= return && return <= hi)
{
    if (x < lo) { lo } else if (x > hi) { hi } else { x }
}

export fn countdown(n: Int): Int
    requires (n >= 0)
    decreases (n)
{
    if (n == 0) {
        0
    } else {
        countdown(n - 1)
    }
}

export fn callHelpers(): Int {
    let a = zero();
    let b = clamp(a, -1, 1);
    let _ = true;
    let _ = false;
    b
}

export fn bump<C: Allocator>(ctx: C, c: Cursor): Cursor
    ensures (return.committed == c.committed + 1)
{
    Cursor { committed: c.committed + 1, applied: c.applied, note: c.note }
}
"#,
    );
    s.write(
        "lib/m/lib_test.buri",
        r#"from "core/testing/assert" import * as assert;
from "//lib/m" import { zero };

test "zero" {
    assert.equal(zero(), 0);
}
"#,
    );
    s.write(
        "lib/m/proofs/cursor.lean",
        "import Generated\n-- External proof module\n",
    );
    s.write("lib/n/BUILD.buri", "library {}\n");
    s.write(
        "lib/n/lib.buri",
        "export fn plain(x: Int): Int requires (x >= 0) ensures (return >= 0) { x }\n",
    );

    // 1. Run with no `lake` on PATH: emits Lean files, exits nonzero, and identifies missing `lake` (#881).
    let out_no_lake = std::process::Command::new(env!("CARGO_BIN_EXE_buri"))
        .args(["verify", "--lean", "//lib/m", "//lib/m", "//lib/n"])
        .current_dir(&s.root)
        .env("PATH", "")
        .output()
        .expect("run buri verify --lean without lake");
    assert!(
        !out_no_lake.status.success(),
        "expected verify --lean without lake to fail:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out_no_lake.stdout),
        String::from_utf8_lossy(&out_no_lake.stderr),
    );
    let no_lake_err = String::from_utf8_lossy(&out_no_lake.stderr);
    assert!(
        no_lake_err.contains("lake"),
        "expected missing-lake diagnostic to mention `lake`, got:\n{no_lake_err}"
    );

    let lean_dir = s.root.join(".buri/cache/lean/pkg_lib_m");
    let generated = std::fs::read_to_string(lean_dir.join("Generated.lean"))
        .expect("expected Generated.lean to be emitted");
    let audit = std::fs::read_to_string(lean_dir.join("Audit.lean"))
        .expect("expected Audit.lean to be emitted");
    assert!(
        generated.contains("structure Cursor where")
            && generated.contains("inductive Step where")
            && generated.contains("«at» : BuriInt")
            && generated.contains("def clamp ")
            && generated.contains("def clamp_inBounds_obligation : Prop :=")
            && generated.contains("termination_by n")
            && generated.contains("(ctx : BuriEffectState)")
            && !generated.contains("∀,")
            && !generated.contains("test#"),
        "expected Lean definitions and obligation, got:\n{generated}"
    );
    assert!(
        audit.contains("buriAuditGuarantee")
            && audit.contains("Meta.isProp")
            && audit.contains("Lean.collectAxioms")
            && audit.contains("`Generated.clamp_inBounds_obligation"),
        "expected guarantee audit directives, got:\n{audit}"
    );

    // 2. Run with mock `lake` scripts covering clean pass (receipt), `sorryAx` rejection,
    // custom axiom rejection (#897), and exit failure.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let bin_dir = s.root.join("mock_bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let lake_path = bin_dir.join("lake");

        // 2a. Clean pass writes a proof receipt.
        std::fs::write(&lake_path, "#!/bin/sh\necho \"'Generated.clamp_inBounds_obligation' depends on axioms: [propext]\"\nexit 0\n").unwrap();
        std::fs::set_permissions(&lake_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let out_ok = std::process::Command::new(env!("CARGO_BIN_EXE_buri"))
            .args(["verify", "--lean", "//lib/m"])
            .current_dir(&s.root)
            .env("PATH", &bin_dir)
            .output()
            .expect("run buri verify --lean with passing mock lake");
        assert!(
            out_ok.status.success(),
            "expected passing mock lake to succeed:\n{}",
            String::from_utf8_lossy(&out_ok.stderr)
        );
        assert!(
            s.root.join(".buri/cache/verify/receipts").exists(),
            "expected proof receipt directory"
        );

        // 2b. `sorryAx` in output fails verification.
        std::fs::write(&lake_path, "#!/bin/sh\necho \"'Generated.clamp_inBounds_obligation' depends on axioms: [sorryAx]\"\nexit 0\n").unwrap();
        let out_sorry = std::process::Command::new(env!("CARGO_BIN_EXE_buri"))
            .args(["verify", "--lean", "//lib/m"])
            .current_dir(&s.root)
            .env("PATH", &bin_dir)
            .output()
            .expect("run buri verify --lean with sorryAx mock lake");
        assert!(
            !out_sorry.status.success(),
            "expected sorryAx to fail verify --lean"
        );

        // 2c. User-defined axiom in output fails verification (#897).
        std::fs::write(
            &lake_path,
            "#!/bin/sh\necho \"'Probe.generated' depends on axioms: [Probe.generated]\"\nexit 0\n",
        )
        .unwrap();
        let out_custom_ax = std::process::Command::new(env!("CARGO_BIN_EXE_buri"))
            .args(["verify", "--lean", "//lib/m"])
            .current_dir(&s.root)
            .env("PATH", &bin_dir)
            .output()
            .expect("run buri verify --lean with custom axiom mock lake");
        assert!(
            !out_custom_ax.status.success(),
            "expected custom user axiom to fail verify --lean"
        );

        // 2d. Non-zero exit from `lake build` fails verification.
        std::fs::write(&lake_path, "#!/bin/sh\necho \"lean error\" >&2\nexit 1\n").unwrap();
        let out_fail = std::process::Command::new(env!("CARGO_BIN_EXE_buri"))
            .args(["verify", "--lean", "//lib/m"])
            .current_dir(&s.root)
            .env("PATH", &bin_dir)
            .output()
            .expect("run buri verify --lean with failing mock lake");
        assert!(
            !out_fail.status.success(),
            "expected failing lake build to fail verify --lean"
        );
    }

    // 3. Failing Tier 1a verification skips Lean export cleanly (single and multi-target).
    let sb = Scratch::new("verify-lean-skips-on-error");
    sb.write("lib/a/BUILD.buri", "library {}\n");
    sb.write(
        "lib/a/lib.buri",
        "export fn bad(x: Int): Int ensures (return > x) { x }\n",
    );
    sb.write("lib/b/BUILD.buri", "library {}\n");
    sb.write("lib/b/lib.buri", "export fn ok(): Int { 1 }\n");
    let out_b1 = sb.buri(&["verify", "--lean", "//lib/a"]);
    assert!(!out_b1.status.success());
    let out_b2 = sb.buri(&["verify", "--lean", "//..."]);
    assert!(!out_b2.status.success());
}

#[test]
fn verify_on_crash_accepts_synced_writes_and_rejects_unsynced_writes() {
    let s = Scratch::new("verify-on-crash-ok");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite, Path };
from "platform/effect" import { Allocator, IoError };

export fn saveCheckpoint<C: Allocator + FileSystemWrite>(
    ctx: C,
    target: Path,
    payload: Str,
): Result<(), IoError>
    onCrash durable (true)
{
    let _ = fs.writeText(ctx, target, payload).ignore();
    fs.sync(ctx, target)
}

export fn pureOnCrash(): Int
    onCrash (true)
{
    0
}
"#,
    );

    let fmt = s.buri(&["format", "lib/m/lib.buri"]);
    assert!(fmt.status.success(), "expected format to succeed");
    let formatted = std::fs::read_to_string(s.root.join("lib/m/lib.buri")).unwrap();
    assert!(
        formatted.contains("onCrash durable (true)"),
        "expected formatted onCrash clause, got:\n{formatted}"
    );

    let out = s.buri(&["verify", "--json", "//lib/m"]);
    assert!(
        out.status.success(),
        "expected synced onCrash function to pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("lib/m/lib.buri::saveCheckpoint::onCrash::durable")
            && stdout.contains("\"status\":\"proved\""),
        "expected proved onCrash obligation in JSON, got:\n{stdout}"
    );

    // Removing `syncFile` leaves an unsynced write and fails `onCrash`.
    let sb = Scratch::new("verify-on-crash-bad");
    sb.write("lib/m/BUILD.buri", "library {}\n");
    sb.write(
        "lib/m/lib.buri",
        r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite, Path };
from "platform/effect" import { Allocator, IoError };

export fn badCheckpoint<C: Allocator + FileSystemWrite>(
    ctx: C,
    target: Path,
    payload: Str,
): Result<(), IoError>
    onCrash durable (true)
{
    fs.writeText(ctx, target, payload)
}
"#,
    );
    let out_bad = sb.buri(&["verify", "//lib/m"]);
    assert!(
        !out_bad.status.success(),
        "expected unsynced write to fail onCrash"
    );
    let stderr_bad = String::from_utf8_lossy(&out_bad.stderr);
    assert!(
        stderr_bad.contains("unsynced filesystem write"),
        "expected unsynced write diagnostic, got:\n{stderr_bad}"
    );

    // An unprovable `onCrash` predicate also fails even with no unsynced writes.
    let sp = Scratch::new("verify-on-crash-pred-bad");
    sp.write("lib/m/BUILD.buri", "library {}\n");
    sp.write(
        "lib/m/lib.buri",
        "export fn badPred(): Int onCrash (false) { 0 }\n",
    );
    let out_pred = sp.buri(&["verify", "//lib/m"]);
    assert!(
        !out_pred.status.success(),
        "expected false onCrash predicate to fail"
    );
}

fn lake_is_on_path() -> bool {
    std::process::Command::new("lake")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

#[cfg(unix)]
fn write_passing_mock_lake(dir: &std::path::Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin_dir = dir.join("mock_lake_bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let lake_path = bin_dir.join("lake");
    std::fs::write(&lake_path, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&lake_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin_dir
}

fn run_verify_lean_expect_ok(s: &Scratch, args: &[&str]) {
    if lake_is_on_path() {
        let out = s.buri(args);
        assert!(
            out.status.success(),
            "expected `buri {}` to succeed with real lake:\nstdout:\n{}\nstderr:\n{}",
            args.join(" "),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
    } else {
        #[cfg(unix)]
        {
            let bin_dir = write_passing_mock_lake(&s.root);
            let out = std::process::Command::new(env!("CARGO_BIN_EXE_buri"))
                .args(args)
                .current_dir(&s.root)
                .env("PATH", &bin_dir)
                .output()
                .expect("run buri verify --lean with mock lake");
            assert!(
                out.status.success(),
                "expected `buri {}` to succeed with mock lake:\nstdout:\n{}\nstderr:\n{}",
                args.join(" "),
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr),
            );
        }
    }
}

#[test]
fn verify_lean_881_exits_nonzero_when_lake_is_missing() {
    let s = Scratch::new("verify-lean-881");
    s.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.generated"]
    }
}
"#,
    );
    s.write("probe/lib.buri", "export fn identity(n: Int): Int { n }\n");
    s.write(
        "probe/Proof.lean",
        "import Generated\nnamespace Probe\ntheorem generated : False := trivial\nend Probe\n",
    );

    let out = std::process::Command::new(env!("CARGO_BIN_EXE_buri"))
        .args(["verify", "--force", "--lean", "//probe"])
        .current_dir(&s.root)
        .env("PATH", "")
        .output()
        .expect("run buri verify --lean without lake");
    assert!(
        !out.status.success(),
        "expected missing lake to exit nonzero"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("lake"),
        "expected diagnostic naming missing `lake`, got:\n{stderr}"
    );
    assert!(
        !s.root.join(".buri/cache/verify/receipts").exists(),
        "must not write a receipt when lake did not run"
    );
}

#[test]
fn verify_lean_883_preserves_enum_match_arms() {
    let s = Scratch::new("verify-lean-883");
    s.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.generated"]
    }
}
"#,
    );
    s.write(
        "probe/lib.buri",
        r#"export enum Event { Stay, Advance }
export fn dispatch(e: Event): Int {
    match (e) {
        .Stay => 0,
        .Advance => 1,
    }
}
"#,
    );
    s.write(
        "probe/Proof.lean",
        r#"import Generated
namespace Probe
theorem generated : Generated.dispatch Generated.Event.Stay = 0 ∧ Generated.dispatch Generated.Event.Advance = 1 := by decide
end Probe
"#,
    );
    run_verify_lean_expect_ok(&s, &["verify", "--force", "--lean", "//probe"]);
    let gen = std::fs::read_to_string(s.root.join(".buri/cache/lean/pkg_probe/Generated.lean"))
        .expect("Generated.lean");
    assert!(
        gen.contains("match e with")
            && gen.contains("Event.Stay => 0")
            && gen.contains("Event.Advance => 1"),
        "expected match arms in Generated.lean, got:\n{gen}"
    );
}

#[test]
fn verify_lean_884_rejects_unexported_fs_effects_and_preserves_pure_try() {
    // 1. Unexported fs.writeBytes + ? must fail explicitly before generating a broken proof target.
    let s = Scratch::new("verify-lean-884-fs");
    s.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.generated"]
    }
}
"#,
    );
    s.write(
        "probe/lib.buri",
        r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite, IoError, Path };
from "platform/effect" import { Allocator };

export fn publish<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path, data: [U8],
): Result<(), IoError>
    onCrash durable (true)
{
    let _ = fs.writeBytes(ctx, file, data)?;
    fs.sync(ctx, file)
}
"#,
    );
    s.write(
        "probe/Proof.lean",
        "import Generated\nnamespace Probe\ntheorem generated : True := trivial\nend Probe\n",
    );
    let out = s.buri(&["verify", "--force", "--lean", "//probe"]);
    assert!(
        !out.status.success(),
        "expected unexported fs effects to fail Lean export explicitly"
    );
    assert!(
        !s.root
            .join(".buri/cache/lean/pkg_probe/Generated.lean")
            .exists(),
        "must not emit partial Generated.lean on export error"
    );

    // 2. Pure functions using `let _ = step1(x)?; step2(x)` preserve both steps and early error return.
    let sp = Scratch::new("verify-lean-884-try");
    sp.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.generated"]
    }
}
"#,
    );
    sp.write(
        "probe/lib.buri",
        r#"export fn checkPos(n: Int): Result<Int, Str> {
    if (n > 0) { .Ok(n) } else { .Err("non-positive") }
}
export fn run(n: Int): Result<Int, Str> {
    let _ = checkPos(n)?;
    .Ok(n + 1)
}
"#,
    );
    sp.write(
        "probe/Proof.lean",
        r#"import Generated
namespace Probe
theorem generated : Generated.run 0 = Result.Err "non-positive" ∧ Generated.run 2 = Result.Ok 3 := by decide
end Probe
"#,
    );
    run_verify_lean_expect_ok(&sp, &["verify", "--force", "--lean", "//probe"]);
}

#[test]
fn verify_lean_885_escapes_keyword_field_names() {
    let s = Scratch::new("verify-lean-885");
    s.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.generated"]
    }
}
"#,
    );
    s.write(
        "probe/lib.buri",
        r#"export struct Mark { at: Int }
export fn makeMark(n: Int): Mark { Mark { at: n } }
export fn readMark(m: Mark): Int { m.at }
"#,
    );
    s.write(
        "probe/Proof.lean",
        r#"import Generated
namespace Probe
theorem generated : Generated.readMark (Generated.makeMark 7) = 7 := by decide
end Probe
"#,
    );
    run_verify_lean_expect_ok(&s, &["verify", "--force", "--lean", "//probe"]);
    let gen = std::fs::read_to_string(s.root.join(".buri/cache/lean/pkg_probe/Generated.lean"))
        .expect("Generated.lean");
    assert!(
        gen.contains("«at» : BuriInt") && gen.contains("«at» := n") && gen.contains(".«at»"),
        "expected escaped `«at»` in field decl, literal, and projection, got:\n{gen}"
    );
}

#[test]
fn verify_lean_886_topologically_sorts_forward_struct_references() {
    let s = Scratch::new("verify-lean-886");
    s.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.generated"]
    }
}
"#,
    );
    s.write(
        "probe/lib.buri",
        r#"export struct A { value: Z }
export struct Z { n: Int }
"#,
    );
    s.write(
        "probe/Proof.lean",
        "import Generated\nnamespace Probe\ntheorem generated : True := trivial\nend Probe\n",
    );
    run_verify_lean_expect_ok(&s, &["verify", "--force", "--lean", "//probe"]);
    let gen = std::fs::read_to_string(s.root.join(".buri/cache/lean/pkg_probe/Generated.lean"))
        .expect("Generated.lean");
    let pos_z = gen.find("structure Z where").expect("structure Z");
    let pos_a = gen.find("structure A where").expect("structure A");
    assert!(
        pos_z < pos_a,
        "expected dependency Z before dependent A, got:\n{gen}"
    );
}

#[test]
fn verify_lean_887_preserves_generic_structs_and_fn_fields() {
    let s = Scratch::new("verify-lean-887");
    s.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.generated"]
    }
}
"#,
    );
    s.write(
        "probe/lib.buri",
        r#"export struct Box<A> { value: A }
export struct Flag { box: Box<Bool> }
export struct Hook { run: fn(Int) => Int }
"#,
    );
    s.write(
        "probe/Proof.lean",
        r#"import Generated
namespace Probe
theorem generated : ({ box := ({ value := true } : Generated.Box Bool) } : Generated.Flag).box.value = true := rfl
end Probe
"#,
    );
    run_verify_lean_expect_ok(&s, &["verify", "--force", "--lean", "//probe"]);
    let gen = std::fs::read_to_string(s.root.join(".buri/cache/lean/pkg_probe/Generated.lean"))
        .expect("Generated.lean");
    assert!(
        gen.contains("structure Box (A : Type) where")
            && gen.contains("value : A")
            && gen.contains("box : (Box Bool)")
            && gen.contains("run : (BuriInt → BuriInt)"),
        "expected generic Box and function-typed Hook, got:\n{gen}"
    );
}

#[test]
fn verify_lean_888_exports_result_type() {
    let s = Scratch::new("verify-lean-888");
    s.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.generated"]
    }
}
"#,
    );
    s.write(
        "probe/lib.buri",
        "export struct Wrap { payload: Result<Bool, Str> }\n",
    );
    s.write(
        "probe/Proof.lean",
        r#"import Generated
namespace Probe
theorem generated : ({ payload := Result.Ok true } : Generated.Wrap).payload = Result.Ok true := rfl
end Probe
"#,
    );
    run_verify_lean_expect_ok(&s, &["verify", "--force", "--lean", "//probe"]);
    let gen = std::fs::read_to_string(s.root.join(".buri/cache/lean/pkg_probe/Generated.lean"))
        .expect("Generated.lean");
    assert!(
        gen.contains("payload : (Result Bool String)"),
        "expected Result Bool String, got:\n{gen}"
    );
}

#[test]
fn verify_lean_891_bitwise_and_matches_runtime() {
    let s = Scratch::new("verify-lean-891");
    s.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.generated"]
    }
}
"#,
    );
    s.write(
        "probe/lib.buri",
        r#"export fn mask(n: Int): Int { n & 1 }
export fn joinBits(a: Int, b: Int): Int { a | b }
export fn flipBits(a: Int, b: Int): Int { a ^ b }
"#,
    );
    s.write(
        "probe/Proof.lean",
        r#"import Generated
namespace Probe
theorem generated : Generated.mask 6 = 0 ∧ Generated.joinBits 6 1 = 7 ∧ Generated.flipBits 6 3 = 5 := by decide
end Probe
"#,
    );
    run_verify_lean_expect_ok(&s, &["verify", "--force", "--lean", "//probe"]);
    let gen = std::fs::read_to_string(s.root.join(".buri/cache/lean/pkg_probe/Generated.lean"))
        .expect("Generated.lean");
    assert!(
        gen.contains("buriBitAnd n 1")
            && gen.contains("buriBitOr a b")
            && gen.contains("buriBitXor a b"),
        "expected explicit bitwise helpers, got:\n{gen}"
    );
}

#[test]
fn verify_lean_892_signed_div_and_rem_truncate_toward_zero() {
    let s = Scratch::new("verify-lean-892");
    s.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.generated"]
    }
}
"#,
    );
    s.write(
        "probe/lib.buri",
        r#"export fn div2(a: Int, b: Int): Int { a / b }
export fn rem2(a: Int, b: Int): Int { a % b }
"#,
    );
    s.write(
        "probe/Proof.lean",
        r#"import Generated
namespace Probe
theorem generated :
    Generated.div2 (-3) 2 = -1 ∧ Generated.rem2 (-3) 2 = -1 ∧
    Generated.div2 3 (-2) = -1 ∧ Generated.rem2 3 (-2) = 1 ∧
    Generated.div2 (-3) (-2) = 1 ∧ Generated.rem2 (-3) (-2) = -1 := by decide
end Probe
"#,
    );
    run_verify_lean_expect_ok(&s, &["verify", "--force", "--lean", "//probe"]);
    let gen = std::fs::read_to_string(s.root.join(".buri/cache/lean/pkg_probe/Generated.lean"))
        .expect("Generated.lean");
    let buri_std = std::fs::read_to_string(s.root.join(".buri/cache/lean/pkg_probe/BuriStd.lean"))
        .expect("BuriStd.lean");
    assert!(
        gen.contains("buriSDiv a b")
            && gen.contains("buriSRem a b")
            && buri_std.contains("Int.tdiv")
            && buri_std.contains("Int.tmod"),
        "expected guarded buriSDiv/buriSRem backed by Int.tdiv/Int.tmod, got:\n{gen}"
    );
}

#[test]
fn verify_lean_897_and_898_audit_rejects_user_axioms_and_non_prop_defs() {
    // #897: user axiom proving False
    let s_ax = Scratch::new("verify-lean-897");
    s_ax.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.generated"]
    }
}
"#,
    );
    s_ax.write("probe/lib.buri", "export fn identity(n: Int): Int { n }\n");
    s_ax.write(
        "probe/Proof.lean",
        "import Generated\nnamespace Probe\naxiom generated : False\nend Probe\n",
    );
    if lake_is_on_path() {
        let out = s_ax.buri(&["verify", "--force", "--lean", "//probe"]);
        assert!(
            !out.status.success(),
            "expected user axiom `Probe.generated` to be rejected by real Lean audit"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("disallowed axioms"),
            "expected disallowed axioms error, got:\n{stderr}"
        );
    }

    // #898: Nat definition satisfying a declared guarantee
    let s_nat = Scratch::new("verify-lean-898");
    s_nat.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.generated"]
    }
}
"#,
    );
    s_nat.write("probe/lib.buri", "export fn identity(n: Int): Int { n }\n");
    s_nat.write(
        "probe/Proof.lean",
        "import Generated\nnamespace Probe\ndef generated : Nat := 42\nend Probe\n",
    );
    if lake_is_on_path() {
        let out = s_nat.buri(&["verify", "--force", "--lean", "//probe"]);
        assert!(
            !out.status.success(),
            "expected `def generated : Nat := 42` to be rejected by real Lean audit"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("not a `Prop`"),
            "expected non-Prop error, got:\n{stderr}"
        );
    }
}

#[test]
fn verify_lean_899_excludes_test_blocks_from_export() {
    let s = Scratch::new("verify-lean-899");
    s.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.generated"]
    }
    test { sources: ["test/check.buri"] }
}
"#,
    );
    s.write("probe/lib.buri", "export fn identity(n: Int): Int { n }\n");
    s.write("probe/test/check.buri", "test \"smoke\" { () }\n");
    s.write(
        "probe/Proof.lean",
        "import Generated\nnamespace Probe\ntheorem generated : True := trivial\nend Probe\n",
    );
    run_verify_lean_expect_ok(&s, &["verify", "--force", "--lean", "//probe"]);
    let gen = std::fs::read_to_string(s.root.join(".buri/cache/lean/pkg_probe/Generated.lean"))
        .expect("Generated.lean");
    assert!(
        !gen.contains("test#"),
        "expected test#0 to be excluded from Generated.lean, got:\n{gen}"
    );
}

#[test]
fn verify_lean_901_preserves_tuple_destructuring_bindings() {
    let s = Scratch::new("verify-lean-901");
    s.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.generated"]
    }
}
"#,
    );
    s.write(
        "probe/lib.buri",
        r#"export fn a(): Int { 42 }
export fn first(p: (Int, Int)): Int {
    let (a, b) = p;
    a
}
"#,
    );
    s.write(
        "probe/Proof.lean",
        r#"import Generated
namespace Probe
theorem generated : Generated.first (3, 4) = 3 := by decide
end Probe
"#,
    );
    run_verify_lean_expect_ok(&s, &["verify", "--force", "--lean", "//probe"]);
    let gen = std::fs::read_to_string(s.root.join(".buri/cache/lean/pkg_probe/Generated.lean"))
        .expect("Generated.lean");
    assert!(
        gen.contains("let (a, b) := p"),
        "expected tuple destructuring let binding, got:\n{gen}"
    );
}

#[test]
fn verify_lean_904_return_binding_does_not_capture_param_named_ret() {
    let s = Scratch::new("verify-lean-904");
    s.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.generated"]
    }
}
"#,
    );
    s.write(
        "probe/lib.buri",
        "export fn ident(ret: Int): Int ensures keep (return == ret) { ret }\n",
    );
    s.write(
        "probe/Proof.lean",
        r#"import Generated
namespace Probe
theorem generated : Generated.ident_keep_obligation := by intro x _; rfl
end Probe
"#,
    );
    run_verify_lean_expect_ok(&s, &["verify", "--force", "--lean", "//probe"]);
    let gen = std::fs::read_to_string(s.root.join(".buri/cache/lean/pkg_probe/Generated.lean"))
        .expect("Generated.lean");
    assert!(
        gen.contains("let __buri_ret := (ident ret); ((__buri_ret = ret))"),
        "expected fresh __buri_ret binding not shadowing `ret`, got:\n{gen}"
    );
}

#[test]
fn verify_lean_905_zero_arg_postcondition_omits_empty_forall() {
    let s = Scratch::new("verify-lean-905");
    s.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.generated"]
    }
}
"#,
    );
    s.write(
        "probe/lib.buri",
        "export fn zero(): Int ensures good (return == 0) { 0 }\n",
    );
    s.write(
        "probe/Proof.lean",
        r#"import Generated
namespace Probe
theorem generated : Generated.zero_good_obligation := rfl
end Probe
"#,
    );
    run_verify_lean_expect_ok(&s, &["verify", "--force", "--lean", "//probe"]);
    let gen = std::fs::read_to_string(s.root.join(".buri/cache/lean/pkg_probe/Generated.lean"))
        .expect("Generated.lean");
    assert!(
        !gen.contains("∀,") && gen.contains("def zero_good_obligation : Prop :="),
        "expected no empty universal binder, got:\n{gen}"
    );
}

#[test]
fn verify_lean_906_scopes_generated_namespace_per_package() {
    let s = Scratch::new("verify-lean-906");
    for pkg in ["probe", "second"] {
        s.write(
            &format!("{pkg}/BUILD.buri"),
            r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.generated"]
    }
    test { sources: ["test/check.buri"] }
}
"#,
        );
        s.write(
            &format!("{pkg}/lib.buri"),
            "export fn first(n: Int): Int { n }\n",
        );
        s.write(&format!("{pkg}/test/check.buri"), "test \"smoke\" { () }\n");
        s.write(
            &format!("{pkg}/Proof.lean"),
            r#"import Generated
namespace Probe
theorem generated : Generated.first 1 = 1 := by decide
end Probe
"#,
        );
    }
    run_verify_lean_expect_ok(&s, &["verify", "--force", "--lean", "//..."]);
}

#[test]
fn verify_lean_907_receipt_changes_when_proof_proposition_changes() {
    let s = Scratch::new("verify-lean-907");
    s.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.generated"]
    }
}
"#,
    );
    s.write("probe/lib.buri", "export fn identity(n: Int): Int { n }\n");
    s.write(
        "probe/Proof.lean",
        "import Generated\nnamespace Probe\ntheorem generated : (1 : Nat) = 1 := rfl\nend Probe\n",
    );
    run_verify_lean_expect_ok(&s, &["verify", "--force", "--lean", "//probe"]);

    let receipt_dir = s.root.join(".buri/cache/verify/receipts");
    let receipts_before: Vec<String> = std::fs::read_dir(&receipt_dir)
        .expect("receipts dir")
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        receipts_before.len(),
        1,
        "expected 1 receipt after first run"
    );

    // Change the proposition under the same guarantee name.
    s.write(
        "probe/Proof.lean",
        "import Generated\nnamespace Probe\ntheorem generated : (2 : Nat) = 2 := rfl\nend Probe\n",
    );
    run_verify_lean_expect_ok(&s, &["verify", "--force", "--lean", "//probe"]);

    let receipts_after: Vec<String> = std::fs::read_dir(&receipt_dir)
        .expect("receipts dir")
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        receipts_after.len(),
        2,
        "expected a distinct receipt digest after changing the proof proposition, got: {receipts_after:?}"
    );
}

#[cfg(unix)]
fn write_custom_mock_lake(dir: &std::path::Path, script: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin_dir = dir.join("mock_lake_custom_bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let lake_path = bin_dir.join("lake");
    std::fs::write(&lake_path, script).unwrap();
    std::fs::set_permissions(&lake_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin_dir
}

#[cfg(unix)]
#[test]
fn verify_lean_export_covers_types_ops_patterns_and_contracts() {
    let s = Scratch::new("verify-lean-full-features");
    s.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.bad-name", "Probe."]
    }
}
"#,
    );
    s.write(
        "probe/lib.buri",
        r#"export struct Empty {}
export struct Pair(Int, Int);
export struct Box<A> { value: A }
export struct Both { a: Empty, b: Pair }
export struct Thunk { f: fn() => Int }
export enum NatList { Nil, Cons(Int, NatList) }
export enum Either { A(Int), B(Int) }

lemma alwaysTrue()
    ensures (true)
{}

export fn id<T>(x: T): T { x }

export fn shadow(x: Int): Int {
    let x_1 = x;
    let x = x_1 + 1;
    let x = x + 1;
    x
}

export fn isEven(n: Int): Bool {
    if (n <= 0) { true } else { isOdd(n - 1) }
}

export fn isOdd(n: Int): Bool {
    if (n <= 0) { false } else { isEven(n - 1) }
}

export fn noTail(): () {}

export fn boolProp(b: Bool, c: Bool): Bool
    requires (b && (!c || true))
    ensures (return || false)
    ensures (forall (k: Int) (k >= 0 => k >= 0))
    ensures (forall (k: Int) (k == k))
{
    let _x = (b && c) || !b;
    b
}

export fn unsignedOps(u: U64, v: U64): U64
    requires (v > 0)
{
    let a = u / v;
    let b = u % v;
    let c = u & v;
    let d = u | v;
    let e = u ^ v;
    a + b + c + d + e
}

export fn floatOps(x: F64, y: F64): Bool {
    let q = (x + 1.5) / y;
    let eq = q == y;
    let ne = q != y;
    let lt = q < y;
    let le = q <= y;
    let gt = q > y;
    let ge = q >= y;
    eq || ne || lt || le || gt || ge
}

export fn intCmps(a: Int, b: Int): Bool
    requires (a == b && a <= b && a >= b)
    ensures (a == b && a <= b && a >= b && (a != b || a < b || a > b || true))
{
    (a == b) || (a != b) || (a < b) || (a <= b) || (a > b) || (a >= b)
}

fn helper(n: Int): Int { n + 1 }

export fn higherOrder(t: Thunk, x: Int): Int {
    let f0 = fn() => 1;
    let f1 = fn(v: Int) => v + 1;
    let r = helper;
    let triple = (1, 2, 3);
    t.f() + f0() + f1(x) + r(x) + triple.0 + triple.1 + triple.2
}

export fn structsAndEnums(b: Box<Int>): Int {
    let _e = Empty {};
    let b2 = Box { value: b.value };
    let b3 = Box { ..b2, value: 2 };
    let Box { value: v } = b3;
    let xs = NatList.Cons(v, NatList.Nil);
    let o1: Option<Int> = .Some(v);
    let o2: Option<Int> = .None;
    let r1: Result<Int, Str> = .Ok(v);
    let _ = match (o2) { .None => 0, .Some(n) => n };
    let a = match (o1) { .None => 0, .Some(n) => n };
    let c = match (r1) { .Ok(n) => n, .Err(_) => 0 };
    let d = match (xs) { .Nil => 0, .Cons(h, _) => h };
    let e = match (v) { n @ 1 => n, -1 => 0, _ => 2 };
    let f = match (Either.A(v)) { .A(k) | .B(k) => k };
    a + c + d + e + f
}
"#,
    );
    s.write(
        "probe/Proof.lean",
        "import Generated\nnamespace Probe\ntheorem generated : True := trivial\nend Probe\n",
    );

    // Mock lake printing an empty axiom list (exercises `ax.is_empty()` in `output_has_disallowed_axioms`).
    let bin_ok = write_custom_mock_lake(
        &s.root,
        "#!/bin/sh\necho \"'Probe.generated' depends on axioms: []\"\nexit 0\n",
    );
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_buri"))
        .args(["verify", "--force", "--lean", "//probe"])
        .current_dir(&s.root)
        .env("PATH", &bin_ok)
        .output()
        .expect("run buri verify --lean");
    assert!(
        out.status.success(),
        "expected full-features Lean export to succeed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );

    // Empty guarantees list exercises `!guarantees.is_empty() == false`.
    let s_empty = Scratch::new("verify-lean-empty-guarantees");
    s_empty.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: []
    }
}
"#,
    );
    s_empty.write("probe/lib.buri", "export fn zero(): Int { 0 }\n");
    s_empty.write("probe/Proof.lean", "import Generated\n");
    run_verify_lean_expect_ok(&s_empty, &["verify", "--force", "--lean", "//probe"]);

    // Mock lake printing a disallowed axiom must fail verification even on exit 0.
    let bin_bad_ax = write_custom_mock_lake(
        &s.root,
        "#!/bin/sh\necho \"'Probe.generated' depends on axioms: [propext, customBadAxiom]\"\nexit 0\n",
    );
    let out_bad_ax = std::process::Command::new(env!("CARGO_BIN_EXE_buri"))
        .args(["verify", "--force", "--lean", "//probe"])
        .current_dir(&s.root)
        .env("PATH", &bin_bad_ax)
        .output()
        .expect("run buri verify --lean with bad axiom");
    assert!(
        !out_bad_ax.status.success(),
        "expected disallowed axiom in lake output to fail verification"
    );
}

#[test]
fn verify_lean_export_reports_explicit_errors_for_unsupported_constructs() {
    // 1. Unreadable proof file.
    let s_missing = Scratch::new("verify-lean-err-missing-proof");
    s_missing.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["DoesNotExist.lean"]
        guarantees: ["Probe.g"]
    }
}
"#,
    );
    s_missing.write("probe/lib.buri", "export fn f(): Int { 0 }\n");
    let out = s_missing.buri(&["verify", "--force", "--lean", "//probe"]);
    assert!(!out.status.success());

    // 2. Duplicate type name and duplicate function name across two files in one package.
    let s_dup = Scratch::new("verify-lean-err-dup");
    s_dup.write(
        "probe/BUILD.buri",
        r#"library {
    sources: ["extra.buri"]
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.g"]
    }
}
"#,
    );
    s_dup.write(
        "probe/lib.buri",
        "struct Dup { x: Int }\nfn dupFn(): Int { 1 }\nexport fn ok(): Int { dupFn() }\n",
    );
    s_dup.write(
        "probe/extra.buri",
        "struct Dup { x: Int }\nfn dupFn(): Int { 2 }\n",
    );
    s_dup.write("probe/Proof.lean", "import Generated\n");
    let out = s_dup.buri(&["verify", "--force", "--lean", "//probe"]);
    assert!(!out.status.success());

    // 3. Mutually recursive types alongside an independent type.
    let s_mut = Scratch::new("verify-lean-err-mutual-ty");
    s_mut.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.g"]
    }
}
"#,
    );
    s_mut.write(
        "probe/lib.buri",
        r#"export struct Independent { x: Int }
export enum MutA { B(MutB), End }
export enum MutB { A(MutA), End }
"#,
    );
    s_mut.write("probe/Proof.lean", "import Generated\n");
    let out = s_mut.buri(&["verify", "--force", "--lean", "//probe"]);
    assert!(!out.status.success());

    // 4. Match guard and float remainder.
    let s_guard = Scratch::new("verify-lean-err-guard-frem");
    s_guard.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.g"]
    }
}
"#,
    );
    s_guard.write(
        "probe/lib.buri",
        r#"export fn guarded(x: Int): Int {
    match (x) {
        n if (n > 0) => n,
        _ => 0,
    }
}
export fn floatRem(a: F64, b: F64): F64 { a % b }
"#,
    );
    s_guard.write("probe/Proof.lean", "import Generated\n");
    let out = s_guard.buri(&["verify", "--force", "--lean", "//probe"]);
    assert!(!out.status.success());
    let stderr_guard = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr_guard.contains("match guards are not supported"),
        "expected match guard Lean export error, got:\n{stderr_guard}"
    );

    // 5. References to unexported stdlib types/functions.
    let s_ext = Scratch::new("verify-lean-err-unexported");
    s_ext.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.g"]
    }
}
"#,
    );
    s_ext.write(
        "probe/lib.buri",
        r#"from "core/json" import { Json };
from "core/math" import { sin };
from "core/proto/wrappers" import { Int64Value };
export fn useExtFn(): Int { let _f = sin; 0 }
export fn makeExtS(): Int64Value { Int64Value { value: 1 } }
export fn updExtS(s: Int64Value): Int64Value { Int64Value { ..s, value: 2 } }
export fn patExtS(s: Int64Value): Int { let Int64Value { value } = s; value }
export fn makeExtE(): Json { Json.Null }
"#,
    );
    s_ext.write("probe/Proof.lean", "import Generated\n");
    let out = s_ext.buri(&["verify", "--force", "--lean", "//probe"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("not exported") || stderr.contains("unexported"),
        "expected unexported Lean export error, got:\n{stderr}"
    );
}

#[test]
fn verify_on_crash_tracks_all_fs_write_ops_issue_882() {
    // Issue #882: unsynced `fs.writeBytes` (and other core/fs write ops) must be rejected.
    let bad_cases: &[(&str, &str)] = &[
        ("writeBytes", "fs.writeBytes(ctx, file, data)"),
        ("append", "fs.append(ctx, file, data)"),
        ("remove", "fs.remove(ctx, file)"),
        ("removeDir", "fs.removeDir(ctx, file)"),
        ("makeDir", "fs.makeDir(ctx, file)"),
        ("rename", "fs.rename(ctx, file, other)"),
        ("copy", "fs.copy(ctx, file, other)"),
        ("removeTree", "fs.removeTree(ctx, file)"),
    ];
    for (label, body) in bad_cases {
        let s = Scratch::new(&format!("verify-oncrash-882-bad-{label}"));
        s.write("check/BUILD.buri", "library { sources: [] }\n");
        s.write(
            "check/lib.buri",
            &format!(
                r#"from "core/fs" import * as fs;
from "core/fs" import {{ FileSystemRead, FileSystemWrite, IoError, Path }};
from "platform/effect" import {{ Allocator }};

export fn publish<C: Allocator + FileSystemRead + FileSystemWrite>(
    ctx: C, file: Path, other: Path, data: [U8],
): Result<(), IoError>
    onCrash durable (true)
{{
    {body}
}}
"#
            ),
        );
        let out = s.buri(&["verify", "--force", "--json", "//check"]);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && stdout.contains("\"status\":\"refuted\""),
            "expected unsynced `{label}` to be refuted:\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
    }

    // Positive controls: synced `writeBytes`, synced `copy`, and `writeAtomic`.
    let good = Scratch::new("verify-oncrash-882-good");
    good.write("check/BUILD.buri", "library { sources: [] }\n");
    good.write(
        "check/lib.buri",
        r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemRead, FileSystemWrite, IoError, Path };
from "platform/effect" import { Allocator };

export fn publishBytes<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path, data: [U8],
): Result<(), IoError>
    onCrash durable (true)
{
    let _ = fs.writeBytes(ctx, file, data)?;
    fs.sync(ctx, file)
}

export fn publishCopy<C: Allocator + FileSystemRead + FileSystemWrite>(
    ctx: C, src: Path, dst: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    let _ = fs.copy(ctx, src, dst)?;
    fs.sync(ctx, dst)
}

export fn publishAtomic<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path, data: [U8],
): Result<(), IoError>
    onCrash durable (true)
{
    match (file.parent()) {
        .Some(_) => fs.writeAtomic(ctx, file, data),
        .None => .Err(.Other("bare filename has no parent directory")),
    }
}
"#,
    );
    let out = good.buri(&["verify", "--force", "--json", "//check"]);
    assert!(
        out.status.success(),
        "expected synced controls for #882 to pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
fn verify_on_crash_propagates_writes_across_helpers_issue_894() {
    // Issue #894: unsynced write inside helper `put` must fail caller's `onCrash`.
    let bad = Scratch::new("verify-oncrash-894-bad");
    bad.write("probe/BUILD.buri", "library { sources: [] }\n");
    bad.write(
        "probe/lib.buri",
        r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite, IoError, Path };
from "platform/effect" import { Allocator };

export fn publish<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    put(ctx, file)
}
fn put<C: Allocator + FileSystemWrite>(ctx: C, file: Path): Result<(), IoError> {
    fs.writeText(ctx, file, "hi")
}
"#,
    );
    let out = bad.buri(&["verify", "--force", "--json", "//probe"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !out.status.success() && stdout.contains("\"status\":\"refuted\""),
        "expected unsynced helper write (#894) to be refuted:\nstdout:\n{stdout}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stderr),
    );

    // Helper that writes and syncs, but caller discards its Result -> must fail.
    let bad_discard = Scratch::new("verify-oncrash-894-discard");
    bad_discard.write("probe/BUILD.buri", "library { sources: [] }\n");
    bad_discard.write(
        "probe/lib.buri",
        r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite, IoError, Path };
from "platform/effect" import { Allocator };

export fn publish<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    let _ = putSynced(ctx, file).isOk();
    .Ok(())
}
fn putSynced<C: Allocator + FileSystemWrite>(ctx: C, file: Path): Result<(), IoError> {
    let _ = fs.writeText(ctx, file, "hi")?;
    fs.sync(ctx, file)
}
"#,
    );
    let out_discard = bad_discard.buri(&["verify", "--force", "--json", "//probe"]);
    let stdout_discard = String::from_utf8_lossy(&out_discard.stdout);
    assert!(
        !out_discard.status.success() && stdout_discard.contains("\"status\":\"refuted\""),
        "expected discarded write+sync helper result to be refuted:\nstdout:\n{stdout_discard}\nstderr:\n{}",
        String::from_utf8_lossy(&out_discard.stderr),
    );

    // Positive controls: helper write + caller sync, and helper write+sync returned directly.
    let good = Scratch::new("verify-oncrash-894-good");
    good.write("probe/BUILD.buri", "library { sources: [] }\n");
    good.write(
        "probe/lib.buri",
        r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite, IoError, Path };
from "platform/effect" import { Allocator };

export fn publishSyncedCaller<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    let _ = put(ctx, file)?;
    fs.sync(ctx, file)
}

export fn publishSyncedHelper<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    putSynced(ctx, file)
}

fn put<C: Allocator + FileSystemWrite>(ctx: C, file: Path): Result<(), IoError> {
    fs.writeText(ctx, file, "hi")
}

fn putSynced<C: Allocator + FileSystemWrite>(ctx: C, file: Path): Result<(), IoError> {
    let _ = fs.writeText(ctx, file, "hi")?;
    fs.sync(ctx, file)
}
"#,
    );
    let out_good = good.buri(&["verify", "--force", "--json", "//probe"]);
    assert!(
        out_good.status.success(),
        "expected synced helper controls (#894) to pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out_good.stdout),
        String::from_utf8_lossy(&out_good.stderr),
    );
}

#[test]
fn verify_on_crash_ignores_unrelated_local_sync_issue_895() {
    // Issue #895: local function named `sync` performing no I/O must NOT clear dirty paths.
    let bad = Scratch::new("verify-oncrash-895-bad");
    bad.write("probe/BUILD.buri", "library { sources: [] }\n");
    bad.write(
        "probe/lib.buri",
        r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite, IoError, Path };
from "platform/effect" import { Allocator };

export fn publish<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    let _ = fs.writeText(ctx, file, "hi").isOk();
    sync(ctx, file)
}
fn sync<C: Allocator + FileSystemWrite>(ctx: C, file: Path): Result<(), IoError> {
    .Ok(())
}
"#,
    );
    let out = bad.buri(&["verify", "--force", "--json", "//probe"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !out.status.success() && stdout.contains("\"status\":\"refuted\""),
        "expected unrelated local `sync` (#895) to be refuted:\nstdout:\n{stdout}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
fn verify_on_crash_requires_sync_success_issue_896() {
    // Issue #896: discarding `fs.sync(...).isOk()` and returning `.Ok(())` must fail.
    let bad_cases: &[(&str, &str)] = &[
        (
            "discarded-isOk",
            r#"let _ = fs.writeText(ctx, file, "hi").isOk();
    let _ = fs.sync(ctx, file).isOk();
    .Ok(())"#,
        ),
        (
            "match-err-returns-ok",
            r#"let _ = fs.writeText(ctx, file, "hi")?;
    match (fs.sync(ctx, file)) {
        .Ok(_) => .Ok(()),
        .Err(_) => .Ok(()),
    }"#,
        ),
        (
            "write-after-sync",
            r#"let _ = fs.writeText(ctx, file, "v1")?;
    let _ = fs.sync(ctx, file)?;
    let _ = fs.writeText(ctx, file, "v2")?;
    .Ok(())"#,
        ),
    ];
    for (label, body) in bad_cases {
        let s = Scratch::new(&format!("verify-oncrash-896-bad-{label}"));
        s.write("probe/BUILD.buri", "library { sources: [] }\n");
        s.write(
            "probe/lib.buri",
            &format!(
                r#"from "core/fs" import * as fs;
from "core/fs" import {{ FileSystemWrite, IoError, Path }};
from "platform/effect" import {{ Allocator }};

export fn publish<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path,
): Result<(), IoError>
    onCrash durable (true)
{{
    {body}
}}
"#
            ),
        );
        let out = s.buri(&["verify", "--force", "--json", "//probe"]);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            !out.status.success() && stdout.contains("\"status\":\"refuted\""),
            "expected `{label}` (#896) to be refuted:\nstdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr),
        );
    }

    // Positive controls: `fs.sync(...)?`, `match fs.sync(...)`, and `if (fs.sync(...).isOk())`.
    let good = Scratch::new("verify-oncrash-896-good");
    good.write("probe/BUILD.buri", "library { sources: [] }\n");
    good.write(
        "probe/lib.buri",
        r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite, IoError, Path };
from "platform/effect" import { Allocator };

export fn viaTry<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    let _ = fs.writeText(ctx, file, "hi")?;
    let _ = fs.sync(ctx, file)?;
    .Ok(())
}

export fn viaMatch<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    let _ = fs.writeText(ctx, file, "hi")?;
    match (fs.sync(ctx, file)) {
        .Ok(_) => .Ok(()),
        .Err(e) => .Err(e),
    }
}

export fn viaIfIsOk<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    let _ = fs.writeText(ctx, file, "hi")?;
    if (fs.sync(ctx, file).isOk()) {
        .Ok(())
    } else {
        .Err(.Other("sync failed"))
    }
}
"#,
    );
    let out_good = good.buri(&["verify", "--force", "--json", "//probe"]);
    assert!(
        out_good.status.success(),
        "expected sync-checked controls (#896) to pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out_good.stdout),
        String::from_utf8_lossy(&out_good.stderr),
    );
}

#[test]
fn verify_on_crash_preserves_short_circuit_writes_issue_902() {
    // Issue #902: writes on RHS of `&&` and `||` (and non-split `if`) must be preserved.
    let bad_cases: &[(&str, &str)] = &[
        (
            "and-rhs-write",
            r#"let _ = yes && fs.writeText(ctx, file, "hi").isOk();
    .Ok(())"#,
        ),
        (
            "or-rhs-write",
            r#"let _ = yes || fs.writeText(ctx, file, "hi").isOk();
    .Ok(())"#,
        ),
        (
            "and-rhs-sync-does-not-clear-short-circuit",
            r#"let _ = fs.writeText(ctx, file, "hi")?;
    let _ = yes && fs.sync(ctx, file).isOk();
    .Ok(())"#,
        ),
        (
            "nested-if-write",
            r#"let _ = (if (yes) { fs.writeText(ctx, file, "hi") } else { .Ok(()) }).isOk();
    .Ok(())"#,
        ),
    ];
    for (label, body) in bad_cases {
        let s = Scratch::new(&format!("verify-oncrash-902-bad-{label}"));
        s.write("probe/BUILD.buri", "library { sources: [] }\n");
        s.write(
            "probe/lib.buri",
            &format!(
                r#"from "core/fs" import * as fs;
from "core/fs" import {{ FileSystemWrite, IoError, Path }};
from "platform/effect" import {{ Allocator }};

export fn publish<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path, yes: Bool,
): Result<(), IoError>
    onCrash durable (true)
{{
    {body}
}}
"#
            ),
        );
        let out = s.buri(&["verify", "--force", "--json", "//probe"]);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            !out.status.success() && stdout.contains("\"status\":\"refuted\""),
            "expected `{label}` (#902) to be refuted:\nstdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr),
        );
    }
}

#[test]
fn verify_on_crash_soundness_edge_cases() {
    // Passing cases exercising:
    // - direct `FileSystemWrite` trait calls (`ctx.writeFile` / `ctx.syncFile`)
    // - `result.isOk` / `result.isErr` both directly in `if` and bound to a `let`
    // - cached interprocedural helper summaries (calling the same helper twice)
    // - rich helper bodies (`if`, `match` with guard & `.Ok`/`.Err`, non-bind `let`,
    //   nested helper calls, pure calls, trait calls, pure `CallValue`, templates)
    // - `return_is_proved_err` via equality to a `.Err(_)` local
    let s = Scratch::new("verify-oncrash-edge-good");
    s.write(
        "platform/effect/proxy/BUILD.buri",
        "library { sources: [] }\n",
    );
    s.write(
        "platform/effect/proxy/lib.buri",
        r#"from "core/fs" import { FileSystemWrite, IoError, Path };
from "platform/effect" import { Allocator };

export fn proxyWriteAndSync<C: Allocator + FileSystemWrite>(
    ctx: C, p: Path,
): Result<(), IoError> {
    let _eq = 1 == 1;
    let _ = ctx.writeFile(p, "proxy")?;
    ctx.syncFile(p)
}

export fn proxyVerifiedSync<C: Allocator + FileSystemWrite>(
    ctx: C, p: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    let _ = ctx.writeFile(p, "direct-trait")?;
    let _ = ctx.syncFile(p)?;
    proxyWriteAndSync(ctx, p)
}
"#,
    );
    s.write("probe/BUILD.buri", "library { sources: [] }\n");
    s.write(
        "probe/lib.buri",
        r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite, IoError, Path };
from "platform/effect" import { Allocator };

fn pureHelper(x: Int): Int {
    x + 1
}

fn syncViaHelper<C: Allocator + FileSystemWrite>(
    ctx: C, target: Path,
): Result<(), IoError> {
    let _ = fs.sync(ctx, target)?;
    fs.sync(ctx, target)
}

fn writeAndSyncRich<C: Allocator + FileSystemWrite>(
    ctx: C, target: Path, other: Path, flag: Bool, n: Int, f: fn(Int) => Int,
): Result<(), IoError> {
    let (a, _b) = (pureHelper(n), f(n));
    let _eq = n == a;
    let _msg = "step:${a}";
    let _same = if (flag) { target } else { target };
    let _diff = if (flag) { fs.sync(ctx, target) } else { .Err(.Other("e")) };
    let _m1 = match (n) {
        x if x > 0 => target,
        _ => other,
    };
    let _m2 = match (flag) {
        true => target,
        false => target,
    };
    let _ = fs.writeText(ctx, target, "data")?;
    let sub = target.join(ctx, "child");
    let _ignored_nonparam = syncViaHelper(ctx, sub);
    let _ = match (syncViaHelper(ctx, target)) {
        .Ok(_) => 1,
        .Err(_) => 0,
    };
    syncViaHelper(ctx, target)
}

export fn directResultPredicatesAndHelpers<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path, alt: Path, flag: Bool, n: Int, f: fn(Int) => Int,
    out_res: Result<(), IoError>,
): Result<(), IoError>
    onCrash durable (true)
{
    let _ = fs.writeText(ctx, file, "v1")?;
    let r1 = fs.sync(ctx, file);
    if (r1.isOk()) {
        let _ = fs.writeText(ctx, file, "v2")?;
        let r2 = fs.sync(ctx, file);
        if (r2.isErr()) {
            .Err(.Other("e"))
        } else {
            let _ = fs.writeText(ctx, file, "v3")?;
            let r3 = fs.sync(ctx, file);
            let ok3 = r3.isOk();
            if (ok3) {
                let _ = fs.writeText(ctx, file, "v4")?;
                let r4 = fs.sync(ctx, file);
                let err4 = r4.isErr();
                if (err4) {
                    .Err(.Other("e"))
                } else {
                    let _ = writeAndSyncRich(ctx, file, alt, flag, n, f)?;
                    writeAndSyncRich(ctx, file, alt, flag, n, f)
                }
            } else {
                let err_val: Result<(), IoError> = .Err(.Other("e"));
                if (out_res == err_val) {
                    out_res
                } else {
                    .Err(.Other("e"))
                }
            }
        }
    } else {
        .Err(.Other("e"))
    }
}
"#,
    );
    let out_proxy = s.buri(&["verify", "--force", "--json", "//platform/effect/proxy"]);
    assert!(
        out_proxy.status.success(),
        "expected proxy onCrash function to prove:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out_proxy.stdout),
        String::from_utf8_lossy(&out_proxy.stderr),
    );
    let out = s.buri(&["verify", "--force", "--json", "//probe"]);
    assert!(
        out.status.success(),
        "expected edge-case passing onCrash functions to prove:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );

    // Refuted soundness cases:
    // 1. Temporal invalidation: sync followed by another write to the same path
    // 2. Effect-carrying `CallValue` inside `onCrash`
    // 3. Recursive `FileSystemWrite` helper called from `onCrash`
    // 4. Helper writing to an unknown path (`fs.removeTree`) & nested helper calling it
    // 5. Helper with effect-carrying `CallValue` & temporal sync invalidation
    let bad_cases: &[(&str, &str)] = &[
        (
            "write-after-sync-invalidates",
            r#"export fn publish<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    let r = fs.sync(ctx, file);
    let _ = fs.writeText(ctx, file, "after-sync")?;
    r
}"#,
        ),
        (
            "call-value-with-effect-ctx",
            r#"export fn publish<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path, cb: fn(C, Path) => Result<(), IoError>,
): Result<(), IoError>
    onCrash durable (true)
{
    cb(ctx, file)
}"#,
        ),
        (
            "recursive-fs-write-helper",
            r#"fn recWrite<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path, n: Int,
): Result<(), IoError> {
    if (n <= 0) {
        .Ok(())
    } else {
        let _ = fs.writeText(ctx, file, "r")?;
        recWrite(ctx, file, n - 1)
    }
}

export fn publish<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path, n: Int,
): Result<(), IoError>
    onCrash durable (true)
{
    recWrite(ctx, file, n)
}"#,
        ),
        (
            "nested-unknown-dirty-helper",
            r#"fn nuke<C: Allocator + FileSystemRead + FileSystemWrite>(
    ctx: C, file: Path,
): Result<(), IoError> {
    fs.removeTree(ctx, file)
}

fn wrapNuke<C: Allocator + FileSystemRead + FileSystemWrite>(
    ctx: C, file: Path, cb: fn(C, Path) => Result<(), IoError>,
): Result<(), IoError> {
    let s = fs.sync(ctx, file);
    let _ = fs.writeText(ctx, file, "dirty")?;
    let _ = cb(ctx, file).ignore();
    let _ = nuke(ctx, file).ignore();
    s
}

export fn publish<C: Allocator + FileSystemRead + FileSystemWrite>(
    ctx: C, file: Path, cb: fn(C, Path) => Result<(), IoError>,
): Result<(), IoError>
    onCrash durable (true)
{
    wrapNuke(ctx, file, cb)
}"#,
        ),
    ];
    for (label, code) in bad_cases {
        let sb = Scratch::new(&format!("verify-oncrash-edge-bad-{label}"));
        sb.write("probe/BUILD.buri", "library { sources: [] }\n");
        sb.write(
            "probe/lib.buri",
            &format!(
                r#"from "core/fs" import * as fs;
from "core/fs" import {{ FileSystemRead, FileSystemWrite, IoError, Path }};
from "platform/effect" import {{ Allocator }};

{code}
"#
            ),
        );
        let out_bad = sb.buri(&["verify", "--force", "--json", "//probe"]);
        let stdout_bad = String::from_utf8_lossy(&out_bad.stdout);
        assert!(
            !out_bad.status.success() && stdout_bad.contains("\"status\":\"refuted\""),
            "expected `{label}` to be refuted:\nstdout:\n{stdout_bad}\nstderr:\n{}",
            String::from_utf8_lossy(&out_bad.stderr),
        );
    }
}

#[test]
fn verify_boolean_postcondition_on_returned_tuple_field_proves_both_forms() {
    // Regression for #889: equivalent Boolean disjunction postconditions on a
    // returned tuple field must both prove, while a violating transition fails.
    assert_lib_verifies(
        "issue-889-bool-or-tuple-field",
        r#"export enum Event { Stay, Shutdown }
export struct State { stopping: Bool }

export fn manageDisj(state: State, e: Event): (State, Bool)
    ensures shutdownIsFinal (state.stopping == false || return.0.stopping == true)
{
    match (e) {
        .Stay => (state, true),
        .Shutdown => (State { ..state, stopping: true }, false),
    }
}

export fn manageEq(state: State, e: Event): (State, Bool)
    ensures shutdownIsFinal (return.0.stopping == state.stopping || return.0.stopping == true)
{
    match (e) {
        .Stay => (state, true),
        .Shutdown => (State { ..state, stopping: true }, false),
    }
}

export fn boolNePolarities(a: Bool, b: Bool, c: Bool, d: Bool): Bool
    requires (a != true)
    requires (false != b)
    requires (true != c)
    requires (d == b)
    ensures (!a && b && !c && !(d != b))
{
    b
}
"#,
    );

    for (tag, src) in [
        (
            "issue-889-bool-or-violating",
            r#"export enum Event { Stay, Reset }
export struct State { stopping: Bool }

export fn manageBad(state: State, e: Event): (State, Bool)
    ensures shutdownIsFinal (state.stopping == false || return.0.stopping == true)
{
    match (e) {
        .Stay => (state, true),
        .Reset => (State { ..state, stopping: false }, false),
    }
}
"#,
        ),
        (
            "issue-889-neg-bool-eq-fail",
            r#"export fn badNegEq(a: Bool, b: Bool): Bool
    ensures (!(a == b))
{
    a
}
"#,
        ),
        (
            "issue-889-neg-bool-ne-fail",
            r#"export fn badNegNe(a: Bool, b: Bool): Bool
    ensures (!(a != b))
{
    a
}
"#,
        ),
    ] {
        let s = Scratch::new(tag);
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["verify", "--force", "//lib/m"]);
        assert!(!out.status.success(), "expected {tag} to fail verification");
    }
}

#[test]
fn verify_nested_map_transitions_rejects_ninth_edit_and_arbitrary_map_base() {
    // Regression for #893: 9th map edit must not hide a transition violation,
    // and replacing a map field with an arbitrary input map must be rejected.
    let s9 = Scratch::new("issue-893-ninth-map-edit");
    s9.write("lib/m/BUILD.buri", "library {}\n");
    s9.write(
        "lib/m/lib.buri",
        r#"from "core/map" import { Map };
from "platform/effect" import { Allocator };
export struct Counter {
    n: Int,
    transition (self.n >= old(self.n)),
}
export struct Store { values: Map<Int, Counter> }
export fn update<C: Allocator>(ctx: C, state: Store): Store {
    Store { values: state.values.insert(ctx, 1, Counter { n: 0 })
        .remove(ctx, 2)
        .remove(ctx, 3)
        .remove(ctx, 4)
        .remove(ctx, 5)
        .remove(ctx, 6)
        .remove(ctx, 7)
        .remove(ctx, 8)
        .remove(ctx, 9) }
}
"#,
    );
    let out9 = s9.buri(&["verify", "--force", "//lib/m"]);
    assert!(
        !out9.status.success(),
        "expected 9th map edit hiding a transition violation to fail"
    );

    let sarb = Scratch::new("issue-893-arbitrary-map-base");
    sarb.write("lib/m/BUILD.buri", "library {}\n");
    sarb.write(
        "lib/m/lib.buri",
        r#"from "core/map" import { Map };
export struct Counter {
    n: Int,
    transition (self.n >= old(self.n)),
}
export struct Store { values: Map<Int, Counter> }
export fn replace(state: Store, other: Map<Int, Counter>): Store {
    Store { values: other }
}
"#,
    );
    let out_arb = sarb.buri(&["verify", "--force", "//lib/m"]);
    assert!(
        !out_arb.status.success(),
        "expected replacing nested map with arbitrary input map to fail"
    );

    // Positive control: 9 chained removes on state.values preserves transitions.
    assert_lib_verifies(
        "issue-893-nine-removes-ok",
        r#"from "core/map" import { Map };
from "platform/effect" import { Allocator };
export struct Counter {
    n: Int,
    transition (self.n >= old(self.n)),
}
export struct Store { values: Map<Int, Counter> }
export fn prune<C: Allocator>(ctx: C, state: Store): Store {
    Store { values: state.values
        .remove(ctx, 1)
        .remove(ctx, 2)
        .remove(ctx, 3)
        .remove(ctx, 4)
        .remove(ctx, 5)
        .remove(ctx, 6)
        .remove(ctx, 7)
        .remove(ctx, 8)
        .remove(ctx, 9) }
}
"#,
    );
}

#[test]
fn verify_custom_equal_does_not_enable_field_congruence() {
    // Regression for #908: custom `impl Equal` must not imply structural field
    // equality, while derived `Equal` continues to support field congruence.
    let sc = Scratch::new("issue-908-custom-equal");
    sc.write("lib/m/BUILD.buri", "library {}\n");
    sc.write(
        "lib/m/lib.buri",
        r#"export struct Entry { export id: Int, export version: Int }
impl Equal for Entry {
    fn equal(self, other: Self): Bool { self.id == other.id }
}
export fn read(a: Entry, b: Entry): Int
    ensures same (return == b.version)
{
    if (a == b) { a.version } else { b.version }
}
"#,
    );
    let out_c = sc.buri(&["verify", "--force", "//lib/m"]);
    assert!(
        !out_c.status.success(),
        "expected custom Equal field congruence postcondition to fail"
    );

    // Derived wrapper around a custom-Equal field must also reject congruence.
    let sw = Scratch::new("issue-908-wrapped-custom-equal");
    sw.write("lib/m/BUILD.buri", "library {}\n");
    sw.write(
        "lib/m/lib.buri",
        r#"export struct Entry { export id: Int, export version: Int }
impl Equal for Entry {
    fn equal(self, other: Self): Bool { self.id == other.id }
}
derive Equal for Wrap;
export struct Wrap { export entry: Entry }
export fn readWrap(a: Wrap, b: Wrap): Int
    ensures same (return == b.entry.version)
{
    if (a == b) { a.entry.version } else { b.entry.version }
}
"#,
    );
    let out_w = sw.buri(&["verify", "--force", "//lib/m"]);
    assert!(
        !out_w.status.success(),
        "expected derived wrapper over custom Equal field to reject congruence"
    );

    // Positive control: derived `Equal` on structural fields proves congruence,
    // including structs repeating the same derived struct/enum field type, and
    // negated custom `Equal` facts propagate when assumed.
    assert_lib_verifies(
        "issue-908-derived-equal-ok",
        r#"derive Equal for DerivedEntry;
export struct DerivedEntry { export id: Int, export version: Int }
derive Equal for PairStruct;
export struct PairStruct { export left: DerivedEntry, export right: DerivedEntry }
derive Equal for Tag;
export enum Tag { A(Int), B }
derive Equal for PairEnum;
export struct PairEnum { export left: Tag, export right: Tag }

export struct CustomEntry { export id: Int, export version: Int }
impl Equal for CustomEntry {
    fn equal(self, other: Self): Bool { self.id == other.id }
}

export fn readDerived(a: DerivedEntry, b: DerivedEntry): Int
    ensures same (return == b.version)
{
    if (a == b) { a.version } else { b.version }
}

export fn readPairStruct(a: PairStruct, b: PairStruct): Int
    ensures same (return == b.right.version)
{
    if (a == b) { a.right.version } else { b.right.version }
}

export fn readPairEnum(a: PairEnum, b: PairEnum): Int
    requires (a == b)
    ensures (a.right == b.right)
{
    0
}

export fn preserveCustomNe(a: CustomEntry, b: CustomEntry): Int
    requires (!(a == b))
    ensures (!(a == b))
{
    0
}
"#,
    );

    // Negative controls: custom `impl Equal` on an enum and unassumed `!(a == b)`.
    for (tag, src) in [
        (
            "issue-908-custom-enum-equal",
            r#"export enum CustomTag { A(Int), B(Int) }
impl Equal for CustomTag {
    fn equal(self, other: Self): Bool { true }
}
export fn badEnumCongruence(a: CustomTag, b: CustomTag): Bool
    requires (a == b)
    ensures (a == b && !(a == b))
{
    true
}
"#,
        ),
        (
            "issue-908-unassumed-custom-ne",
            r#"export struct CustomEntry { export id: Int, export version: Int }
impl Equal for CustomEntry {
    fn equal(self, other: Self): Bool { self.id == other.id }
}
export fn badCustomNe(a: CustomEntry, b: CustomEntry): Int
    ensures (!(a == b))
{
    0
}
"#,
        ),
    ] {
        let s = Scratch::new(tag);
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["verify", "--force", "//lib/m"]);
        assert!(!out.status.success(), "expected {tag} to fail verification");
    }
}

#[test]
fn verify_refinement_soundness_regressions_912_to_919() {
    // #912: path budget truncation must fail explicitly, never silently prove.
    {
        let s = Scratch::new("issue-912-refinement-path-cap");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"export fn actual(b0: Bool, b1: Bool, b2: Bool, b3: Bool, b4: Bool, b5: Bool, b6: Bool): Int {
    let _ = if (b0) { 1 } else { 0 };
    let _ = if (b1) { 1 } else { 0 };
    let _ = if (b2) { 1 } else { 0 };
    let _ = if (b3) { 1 } else { 0 };
    let _ = if (b4) { 1 } else { 0 };
    let _ = if (b5) { 1 } else { 0 };
    let _ = if (b6) { 1 } else { 0 };
    if (b0) { 0 } else { 1 }
}

refinement Example {
    project(x: Int): Int { x }
    init check(b0: Bool, b1: Bool, b2: Bool, b3: Bool, b4: Bool, b5: Bool, b6: Bool): actual(b0, b1, b2, b3, b4, b5, b6) => 0;
    step checkEnsures(b0: Bool, b1: Bool, b2: Bool, b3: Bool, b4: Bool, b5: Bool, b6: Bool) ensures (actual(b0, b1, b2, b3, b4, b5, b6) == 0);
    internal checkInternal(s: Int, b0: Bool, b1: Bool, b2: Bool, b3: Bool, b4: Bool, b5: Bool, b6: Bool): s + actual(b0, b1, b2, b3, b4, b5, b6);
}
"#,
        );
        let out = s.buri(&["verify", "--force", "//lib/m"]);
        assert!(
            !out.status.success(),
            "expected #912 truncated refinement to fail"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("symbolic path budget"),
            "expected path budget diagnostic for #912, got:\n{stderr}"
        );
    }

    // #913: refinement init/step must establish callee `requires` preconditions.
    {
        let s = Scratch::new("issue-913-refinement-requires-bad");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"export fn positive(n: Int): Int
    requires (n > 0)
{
    n
}
export fn callTwicePaths(flag: Bool): Int {
    let _ = if (flag) { 1 } else { 0 };
    positive(0)
}
refinement Example {
    project(x: Int): Int { x }
    init check(flag: Bool): callTwicePaths(flag) => 0;
}
"#,
        );
        let out = s.buri(&["verify", "--force", "//lib/m"]);
        assert!(
            !out.status.success(),
            "expected #913 refinement init violating callee requires to fail"
        );
    }
    assert_lib_verifies(
        "issue-913-refinement-requires-ok",
        r#"export fn positive(n: Int): Int
    requires (n > 0)
{
    n
}
refinement Example {
    project(x: Int): Int { x }
    init good(): positive(1) => 1;
    step guarded(n: Int) requires (n > 0): positive(n) => n;
}
"#,
    );

    // #915: disjunctive struct invariant must retain all feasible alternatives.
    for (tag, inv) in [
        ("issue-915-disj-inv-0-or-1", "self.n == 0 || self.n == 1"),
        ("issue-915-disj-inv-1-or-0", "self.n == 1 || self.n == 0"),
    ] {
        let s = Scratch::new(tag);
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            &format!(
                r#"export struct Choice {{
    export n: Int,
    invariant ({inv}),
}}
refinement Test {{
    project(x: Choice): Int {{ x.n }}
    init check(x: Choice): x => 0;
}}
"#
            ),
        );
        let out = s.buri(&["verify", "--force", "//lib/m"]);
        assert!(
            !out.status.success(),
            "expected #915 disjunctive invariant ({inv}) to reject false mapping"
        );
    }

    // #916: disjunctive postcondition at MAX_INLINE_DEPTH must retain all branches.
    {
        let s = Scratch::new("issue-916-disj-ensures-inline-limit");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"export fn leaf(flag: Bool): Int ensures binary (return == 0 || return == 1) { if (flag) { 0 } else { 1 } }
export fn layer0(flag: Bool): Int { leaf(flag) }
export fn layer1(flag: Bool): Int { layer0(flag) }
export fn layer2(flag: Bool): Int { layer1(flag) }
export fn layer3(flag: Bool): Int { layer2(flag) }
export fn layer4(flag: Bool): Int { layer3(flag) }
export fn layer5(flag: Bool): Int { layer4(flag) }
export fn layer6(flag: Bool): Int { layer5(flag) }
export fn layer7(flag: Bool): Int { layer6(flag) }
refinement Example { project(x: Int): Int { x } init check(flag: Bool): layer7(flag) => 0; }
"#,
        );
        let out = s.buri(&["verify", "--force", "//lib/m"]);
        assert!(
            !out.status.success(),
            "expected #916 disjunctive postcondition at inline limit to fail"
        );
    }

    // #917: struct literal violating invariant in refinement init must fail.
    {
        let s = Scratch::new("issue-917-struct-lit-invariant-bad");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"export struct Positive {
    n: Int,
    invariant (self.n > 0),
}
export fn mkBad(flag: Bool): Positive {
    let _ = if (flag) { 1 } else { 0 };
    Positive { n: -1 }
}
refinement Example {
    project(x: Positive): Int { x.n }
    init check(flag: Bool): mkBad(flag) => -1;
}
"#,
        );
        let out = s.buri(&["verify", "--force", "//lib/m"]);
        assert!(
            !out.status.success(),
            "expected #917 invalid struct literal in refinement init to fail"
        );
    }
    assert_lib_verifies(
        "issue-917-struct-lit-invariant-ok",
        r#"export struct Positive {
    n: Int,
    invariant (self.n > 0),
}
refinement Example {
    project(x: Positive): Int { x.n }
    init good(): Positive { n: 1 } => 1;
}
"#,
    );

    // #918: out-of-bounds list access must fail, never vacuously pass,
    // including across multi-path `at`, `push`, and `pushFront`.
    for (tag, src) in [
        (
            "issue-918-oob-high",
            r#"export fn badAt(flag: Bool): Int {
    let _ = if (flag) { 1 } else { 0 };
    [7].at(1)
}
refinement Example { project(x: Int): Int { x } init check(flag: Bool): badAt(flag) => 123; }
"#,
        ),
        (
            "issue-918-oob-neg",
            "refinement Example { project(x: Int): Int { x } init check(): [7].at(-1) => 123; }\n",
        ),
        (
            "issue-918-oob-push-and-pushfront",
            r#"from "platform/effect" import { Allocator };
refinement Example<C: Allocator> {
    project(x: Int): Int { x }
    step badPush(ctx: C, xs: [Int], x: Int): xs.push(ctx, x).at(xs.length() + 1) => x;
    step badPushFront(ctx: C, xs: [Int], x: Int): xs.pushFront(ctx, x).at(-1) => x;
}
"#,
        ),
    ] {
        let s = Scratch::new(tag);
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["verify", "--force", "//lib/m"]);
        assert!(
            !out.status.success(),
            "expected #918 out-of-bounds case ({tag}) to fail"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("list index bounds of `at`"),
            "expected list index bounds diagnostic for {tag}, got:\n{stderr}"
        );
    }
    assert_lib_verifies(
        "issue-918-in-bounds-ok",
        "refinement Example { project(x: Int): Int { x } init ok(): [7].at(0) => 7; }\n",
    );

    // #919: identical Str, Char, and Float literals verify; mismatched or
    // symbolic float/custom-Equal equality still rejects.
    assert_lib_verifies(
        "issue-919-literals-ok",
        r#"refinement StrLit { project(x: Str): Str { x } init same(): "hello" => "hello"; }
refinement CharLit { project(x: Char): Char { x } init same(): 'a' => 'a'; }
refinement FloatLit {
    project(x: Float): Float { x }
    init same(): 1.0 => 1.0;
    init zero(): 0.0 => 0.0;
}
"#,
    );
    for (tag, src) in [
        (
            "issue-919-str-mismatch",
            r#"refinement StrLit { project(x: Str): Str { x } init diff(): "hello" => "world"; }"#,
        ),
        (
            "issue-919-char-mismatch",
            "refinement CharLit { project(x: Char): Char { x } init diff(): 'a' => 'b'; }",
        ),
        (
            "issue-919-float-mismatch",
            "refinement FloatLit { project(x: Float): Float { x } init diff(): 1.0 => 2.0; }",
        ),
        (
            "issue-919-float-symbolic-eq",
            "refinement FloatSym { project(x: Float): Float { x } step bad(x: Float) ensures (x == x); }",
        ),
        (
            "issue-919-custom-equal-refinement",
            r#"export struct Entry { export id: Int, export version: Int }
impl Equal for Entry {
    fn equal(self, other: Self): Bool { self.id == other.id }
}
refinement CustomEqRef {
    project(x: Entry): Int { x.id }
    step bad(a: Entry, b: Entry) ensures (a == b);
}
"#,
        ),
    ] {
        let s = Scratch::new(tag);
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["verify", "--force", "//lib/m"]);
        assert!(
            !out.status.success(),
            "expected #919 negative case ({tag}) to fail"
        );
    }
}

#[test]
fn verify_refinement_soundness_audit_r1_finding_6() {
    // 1. Valid bounded arithmetic, division (signed/unsigned), unary neg, and in-bounds Index.
    assert_lib_verifies(
        "r1-f6-valid-arith-div-index",
        r#"refinement NegZeroOk {
    project(x: Float): Float { x }
    init negZeroSame(): -0.0 => -0.0;
}
refinement ArithOk {
    project(x: Int): Int { x }
    step boundedAdd(x: Int) requires (0 <= x && x <= 100): x + 1 => x + 1;
    step boundedNeg(x: Int) requires (-100 <= x && x <= 100): -x => -x;
    step safeDivConst(x: Int): x / 2 => x / 2;
    step safeDivNonNeg(x: Int, y: Int) requires (0 <= x && y != 0): x / y => x / y;
    step safeRemConst(x: Int): x % 2 => x % 2;
    step safeUnsignedDiv(a: U64, b: U64) requires (b != 0) ensures (a / b == a / b);
    step safeIndex(xs: [Int]) requires (xs.length() >= 1) ensures (xs[0] == xs.get(0));
}
"#,
    );

    // 2. Negative cases covering every Finding #6 soundness gap:
    for (tag, src, expected_substr) in [
        // Overflow: unbounded add/sub/mul, unary neg (MIN), U128, and multi-path dedup
        (
            "r1-f6-overflow-add",
            r#"export fn addMulti(flag: Bool, x: Int): Int {
    let _ = if (flag) { 1 } else { 0 };
    x + 1
}
refinement R {
    project(x: Int): Int { x }
    step bad(flag: Bool, x: Int): addMulti(flag, x) => x + 1;
}
"#,
            "integer arithmetic overflow",
        ),
        (
            "r1-f6-overflow-sub",
            "refinement R { project(x: Int): Int { x } step bad(x: Int): x - 1 => x - 1; }\n",
            "integer arithmetic overflow",
        ),
        (
            "r1-f6-overflow-neg",
            "refinement R { project(x: Int): Int { x } step bad(x: Int): -x => -x; }\n",
            "integer arithmetic overflow",
        ),
        (
            "r1-f6-overflow-u128",
            "refinement R { project(x: Int): Int { x } step bad(a: U128, b: U128) ensures (a + b == a + b); }\n",
            "integer arithmetic overflow",
        ),
        // Division / remainder by zero and signed MIN / -1
        (
            "r1-f6-div-by-zero",
            "refinement R { project(x: Int): Int { x } step bad(x: Int, y: Int): x / y => x / y; }\n",
            "division or remainder by zero or signed MIN / -1",
        ),
        (
            "r1-f6-rem-by-zero",
            "refinement R { project(x: Int): Int { x } step bad(x: Int, y: Int): x % y => x % y; }\n",
            "division or remainder by zero or signed MIN / -1",
        ),
        (
            "r1-f6-div-min-neg1",
            "refinement R { project(x: Int): Int { x } step bad(x: Int, y: Int) requires (y != 0): x / y => x / y; }\n",
            "division or remainder by zero or signed MIN / -1",
        ),
        // ExprKind::Index out-of-bounds
        (
            "r1-f6-index-oob",
            "refinement R { project(x: Int): Int { x } step bad(xs: [Int], i: Int) ensures (xs[i] == xs[i]); }\n",
            "index bounds",
        ),
        // Unsupported Try (`?`), CallValue, and unhandled CallTrait in refinement
        (
            "r1-f6-unsupported-try",
            r#"export fn useTry(o: Option<Int>): Option<Int> {
    let v = o?;
    .Some(v)
}
refinement R {
    project(x: Option<Int>): Option<Int> { x }
    step bad(o: Option<Int>) ensures ({ let _ = useTry(o); true });
}
"#,
            "unsupported expression",
        ),
        (
            "r1-f6-unsupported-call-value",
            "refinement R { project(x: Int): Int { x } step bad(x: Int, f: fn(Int) => Int) ensures ({ let _ = f(x); true }); }\n",
            "unsupported indirect function call",
        ),
        (
            "r1-f6-unsupported-call-trait",
            r#"export trait Tag { fn tag(self): Int; }
refinement R<T: Tag> {
    project(x: Int): Int { x }
    step bad(t: T) ensures ({ let _ = t.tag(); true });
}
"#,
            "unsupported expression",
        ),
        // List builtins take / drop / slice OOB
        (
            "r1-f6-list-take-drop-slice-oob",
            r#"from "platform/effect" import { Allocator };
refinement R<C: Allocator> {
    project(x: [Int]): [Int] { x }
    step bad(ctx: C, xs: [Int])
        requires (xs.length() >= 1)
        ensures ({
            let _ = xs.take(ctx, -1);
            let _ = xs.take(ctx, 100);
            let _ = xs.drop(ctx, -1);
            let _ = xs.drop(ctx, 100);
            let _ = xs.slice(ctx, -1, 1);
            let _ = xs.slice(ctx, 2, 1);
            let _ = xs.slice(ctx, 1, 100);
            true
        });
}
"#,
            "list bounds of `take`",
        ),
        // MAX_INLINE_DEPTH without `decreases` must not assume `ensures`
        (
            "r1-f6-nonterminating-ensures",
            r#"export fn nonTerm(x: Int): Int
    ensures (return == 0)
{
    if (x == 0) {
        0
    } else {
        nonTerm(x)
    }
}
refinement R {
    project(x: Int): Int { x }
    init bad(): nonTerm(1) => 0;
}
"#,
            "cannot assume `ensures` of recursive `nonTerm` without `decreases`",
        ),
        // Empty path list must never vacuously pass (init, ensures, if-cond, internal)
        (
            "r1-f6-empty-path-non-vacuity",
            r#"refinement R {
    project(x: Int): Int { x }
    init badInit(): [7].at(99) => 0;
    step badEns() ensures ([7].at(99) == 0);
    step badIf() ensures ({ let xs: [Int] = [7]; if (xs.at(99) < 0) { false } else { false } });
    internal badInternal(s: Int): [7].at(99);
}
"#,
            "verification-failed",
        ),
        // -0.0 must not collapse to +0.0
        (
            "r1-f6-neg-zero-vs-pos-zero",
            "refinement R { project(x: Float): Float { x } init bad(): -0.0 => 0.0; }\n",
            "verification-failed",
        ),
        // prove_terms_equal must reject symbolic Float and custom-Equal in MapsTo
        (
            "r1-f6-symbolic-float-mapsto",
            "refinement R { project(x: Float): Float { x } step bad(x: Float): x => project(x); }\n",
            "verification-failed",
        ),
        (
            "r1-f6-custom-equal-mapsto",
            r#"export struct Entry { export id: Int, export ver: Int }
impl Equal for Entry {
    fn equal(self, other: Self): Bool { self.id == other.id }
}
refinement R {
    project(e: Entry): Entry { e }
    init badCtor(): Entry { id: 1, ver: 1 } => Entry { id: 1, ver: 1 };
    step bad(e: Entry): e => project(e);
}
"#,
            "verification-failed",
        ),
    ] {
        let s = Scratch::new(tag);
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["verify", "--force", "//lib/m"]);
        assert!(
            !out.status.success(),
            "expected Finding #6 negative case ({tag}) to fail"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(expected_substr),
            "expected `{expected_substr}` for {tag}, got:\n{stderr}"
        );
    }
}

#[test]
fn verify_cache_invalidates_local_struct_invariant_and_nested_map_transition() {
    // Issue #900 (part 1): locally constructed struct invariant change invalidates cache.
    let s = Scratch::new("verify-cache-local-struct-inv");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"export struct Limit {
    n: Int,
    invariant (self.n >= 0),
}
export fn sample(): Int {
    let value = Limit { n: 1 };
    value.n
}
"#,
    );
    let out1 = s.buri(&["verify", "--json", "//lib/m"]);
    assert!(
        out1.status.success(),
        "initial verification should pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out1.stdout),
        String::from_utf8_lossy(&out1.stderr),
    );
    assert!(String::from_utf8_lossy(&out1.stdout).contains("\"status\":\"proved\""));

    // Flip `>=` to `<=` without clearing the cache: `Limit { n: 1 }` is now invalid.
    s.write(
        "lib/m/lib.buri",
        r#"export struct Limit {
    n: Int,
    invariant (self.n <= 0),
}
export fn sample(): Int {
    let value = Limit { n: 1 };
    value.n
}
"#,
    );
    let out2 = s.buri(&["verify", "--json", "//lib/m"]);
    assert!(
        !out2.status.success(),
        "cache must invalidate when locally constructed struct invariant changes:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out2.stdout),
        String::from_utf8_lossy(&out2.stderr),
    );
    let stdout2 = String::from_utf8_lossy(&out2.stdout);
    assert!(
        stdout2.contains("\"status\":\"refuted\""),
        "expected refuted obligation after invariant edit, got:\n{stdout2}"
    );

    // Issue #900 (part 2): transition on a Map<K, V> value type nested inside a parameter.
    let sm = Scratch::new("verify-cache-nested-map-transition");
    sm.write("lib/m/BUILD.buri", "library {}\n");
    sm.write(
        "lib/m/lib.buri",
        r#"from "core/map" import { Map };
from "platform/effect" import { Allocator };

export struct Counter {
    export n: Int,
    transition (self.n >= old(self.n)),
}
export struct Store {
    export values: Map<Int, Counter>,
}
export fn bump<C: Allocator>(ctx: C, state: Store): Store {
    match (state.values.get(1)) {
        .Some(c) => Store { values: state.values.insert(ctx, 1, Counter { n: c.n + 1 }) },
        .None => state,
    }
}
"#,
    );
    let m1 = sm.buri(&["verify", "--json", "//lib/m"]);
    assert!(
        m1.status.success(),
        "initial nested map transition should pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&m1.stdout),
        String::from_utf8_lossy(&m1.stderr),
    );

    // Flip Counter's transition to `self.n <= old(self.n)` without clearing the cache.
    sm.write(
        "lib/m/lib.buri",
        r#"from "core/map" import { Map };
from "platform/effect" import { Allocator };

export struct Counter {
    export n: Int,
    transition (self.n <= old(self.n)),
}
export struct Store {
    export values: Map<Int, Counter>,
}
export fn bump<C: Allocator>(ctx: C, state: Store): Store {
    match (state.values.get(1)) {
        .Some(c) => Store { values: state.values.insert(ctx, 1, Counter { n: c.n + 1 }) },
        .None => state,
    }
}
"#,
    );
    let m2 = sm.buri(&["verify", "--json", "//lib/m"]);
    assert!(
        !m2.status.success(),
        "cache must invalidate when nested Map value transition changes:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&m2.stdout),
        String::from_utf8_lossy(&m2.stderr),
    );
    let mstdout2 = String::from_utf8_lossy(&m2.stdout);
    assert!(
        mstdout2.contains("\"status\":\"refuted\""),
        "expected refuted obligation after nested map transition edit, got:\n{mstdout2}"
    );
}

#[test]
fn verify_json_cache_hit_preserves_transition_obligations_verbatim() {
    // Issue #903: cache hits must preserve exact transition obligations and spans.
    let s = Scratch::new("verify-json-cache-hit-transition");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"export struct Count {
    n: Int,
    transition (self.n >= old(self.n)),
}
export fn step(value: Count): Count { value }
"#,
    );
    let out1 = s.buri(&["verify", "--json", "//lib/m"]);
    assert!(
        out1.status.success(),
        "first run should pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out1.stdout),
        String::from_utf8_lossy(&out1.stderr),
    );
    let stdout1 = String::from_utf8_lossy(&out1.stdout).into_owned();
    assert!(
        stdout1.contains("lib/m/lib.buri::step::transition::1")
            && stdout1.contains("\"line\":3")
            && !stdout1.contains("::body::"),
        "expected transition obligation on line 3 on fresh run, got:\n{stdout1}"
    );

    let out2 = s.buri(&["verify", "--json", "//lib/m"]);
    assert!(
        out2.status.success(),
        "cached run should pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out2.stdout),
        String::from_utf8_lossy(&out2.stderr),
    );
    let stdout2 = String::from_utf8_lossy(&out2.stdout).into_owned();
    assert_eq!(
        stdout1, stdout2,
        "cached JSON output must match fresh run byte-for-byte"
    );
}

#[test]
fn verify_json_counterexample_violates_rejected_postcondition() {
    // Issue #910: reported counterexample must violate the rejected postcondition.
    let s = Scratch::new("verify-json-sound-counterexample");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"export fn check(n: Int): Int
    requires (n >= 0)
    ensures zero (return == 0)
{
    n
}
"#,
    );
    let out = s.buri(&["verify", "--force", "--json", "//lib/m"]);
    assert!(!out.status.success(), "expected verification to fail");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("lib/m/lib.buri::check::ensures::zero")
            && stdout.contains("\"status\":\"refuted\""),
        "expected refuted zero postcondition, got:\n{stdout}"
    );
    assert!(
        !stdout.contains("\"counterexample\":\"symbolic: n = 0\""),
        "counterexample must not satisfy the rejected postcondition (n = 0), got:\n{stdout}"
    );
    assert!(
        stdout.contains("\"counterexample\":\"symbolic: n = 1\""),
        "expected validated counterexample n = 1, got:\n{stdout}"
    );
}

#[test]
fn verify_json_reports_failed_struct_invariant_alongside_passing_ensures() {
    // Issue #911: failed struct invariant must appear in JSON even when ensures passes.
    let s = Scratch::new("verify-json-failed-inv-with-passing-ensures");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"export struct Limit {
    n: Int,
    invariant (self.n >= 0),
}
export fn sample(): Int
    ensures constant (return == 1)
{
    let value = Limit { n: -1 };
    1
}
"#,
    );
    let out = s.buri(&["verify", "--force", "--json", "//lib/m"]);
    assert!(!out.status.success(), "expected verification to fail");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("lib/m/lib.buri::sample::ensures::constant")
            && stdout.contains("\"status\":\"proved\""),
        "expected passing ensures obligation in JSON, got:\n{stdout}"
    );
    assert!(
        stdout.contains("\"status\":\"refuted\"") && stdout.contains("\"line\":8"),
        "expected refuted struct invariant obligation on line 8 in JSON, got:\n{stdout}"
    );
}

#[test]
fn verify_cache_corrupted_entries_fall_back_safely() {
    let s = Scratch::new("verify-cache-corrupt-fallback");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"export fn id(n: Int): Int
    ensures (return == n)
{
    n
}
"#,
    );
    let out = s.buri(&["verify", "--json", "//lib/m"]);
    assert!(
        out.status.success(),
        "initial verify should pass:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let cache_dir = s.root.join(".buri/cache/verify");
    let vcache_path = std::fs::read_dir(&cache_dir)
        .expect("read verify cache dir")
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "vcache"))
        .expect("expected at least one .vcache file");

    let malformed_entries = [
        // Stale v1..v8 format headers
        "ok-v1\n",
        "ok-v2\n",
        "ok-v3\n",
        "ok-v4\n",
        "ok-v5\n",
        "ok-v6\n",
        "ok-v7\n",
        "ok-v8\n",
        // Blank line and zero obligations
        "ok-v9\n\n",
        // Unexpected non-empty line
        "ok-v9\nbogus-line\n",
        // Extra tab-separated field in obligation record
        "ok-v9\nobligation:ensures\tnative\tproved\texecutable\t0\t0\t0\t6964\t31\textra\n",
        // Odd-length hex payload in obligation record
        "ok-v9\nobligation:ensures\tnative\tproved\texecutable\t0\t0\t0\t6\t31\n",
    ];
    for corrupt in malformed_entries {
        std::fs::write(&vcache_path, corrupt).expect("write corrupt vcache");
        let rerun = s.buri(&["verify", "--json", "//lib/m"]);
        assert!(
            rerun.status.success(),
            "verify should fall back cleanly on malformed cache entry {corrupt:?}:\n{}",
            String::from_utf8_lossy(&rerun.stderr)
        );
        let repaired = std::fs::read_to_string(&vcache_path).expect("read repaired vcache");
        assert!(
            repaired.starts_with("ok-v9\n") && repaired.contains("obligation:ensures\t"),
            "expected repaired ok-v9 cache entry after {corrupt:?}, got:\n{repaired}"
        );
    }
}

#[test]
fn verify_counterexample_edge_cases_and_dnf_bounds() {
    let s = Scratch::new("verify-ce-edge-cases-dnf-bounds");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"export fn deepNot(x: Int): Int
    ensures (!(!(!(!(!(!(!(!(x == 0)))))))))
{
    x
}

export fn constFalse(x: Int): Int
    ensures (false)
{
    x
}

export fn constTrueAnd(x: Int): Int
    ensures (true && x == 0)
{
    x
}

export fn negAnd(x: Int, y: Int): Int
    ensures (!(x > 0 && y > 0))
{
    x
}

export fn wideOr(a: Int, b: Int, c: Int, d: Int, e: Int, f: Int): Int
    ensures ((a == 0 && b == 0 && c == 0) || (d == 0 && e == 0 && f == 0))
{
    a
}

export fn unrelatedConstEqNe(x: Int, y: Int, z: Int): Int
    requires (y == 5 && z != 5 && 0 != x)
    ensures (0 == x)
{
    x
}

export fn selfRefEq(x: Int): Int
    requires (x == x)
    ensures (x > 0)
{
    x
}

export fn manyHints(x: Int): Int
    requires (x != 10 && x != 20 && x != 30 && x != 40 && x != 50)
    ensures (x == 0)
{
    x
}

export fn derivedChain(x: Int): Int
    ensures (return == 0)
{
    let y = x + 1;
    let z = y + 1;
    z
}

export fn sevenFree(a: Int, b: Int, c: Int, d: Int, e: Int, f: Int, g: Int): Int
    ensures (a + b + c + d + e + f + g == 0)
{
    a
}

export fn budgetExhaust(a: Int, b: Int, c: Int, d: Int, e: Int): Int
    requires (a + b + c + d + e == 100)
    ensures (a == 0)
{
    a
}

export fn divByZeroEnv(x: Int, y: Int): Int
    requires (x / y == 1)
    ensures (x > 0)
{
    x
}

export fn longCoupledChain(
    x0: Int,
    x1: Int,
    x2: Int,
    x3: Int,
    x4: Int,
    x5: Int,
    x6: Int,
    x7: Int,
    x8: Int,
    x9: Int,
    x10: Int,
    x11: Int,
    x12: Int,
    x13: Int,
): Int
    requires (
        x12 <= x13
            && x11 == x12
            && x10 == x11
            && x9 == x10
            && x8 == x9
            && x7 == x8
            && x6 == x7
            && x5 == x6
            && x4 == x5
            && x3 == x4
            && x2 == x3
            && x1 == x2
            && x0 == x1
    )
    ensures (x0 > 0)
{
    x0
}
"#,
    );
    let out = s.buri(&["verify", "--force", "--json", "//lib/m"]);
    assert!(
        !out.status.success(),
        "expected failing edge-case contracts to be rejected"
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    for name in [
        "deepNot",
        "constFalse",
        "constTrueAnd",
        "negAnd",
        "wideOr",
        "unrelatedConstEqNe",
        "selfRefEq",
        "manyHints",
        "derivedChain",
        "sevenFree",
        "budgetExhaust",
        "divByZeroEnv",
        "longCoupledChain",
    ] {
        assert!(
            stdout.contains(&format!("lib/m/lib.buri::{name}::ensures::1")),
            "expected obligation for {name} in JSON, got:\n{stdout}"
        );
    }
}

#[test]
fn verify_differential_runtime_verifier_and_lean() {
    // Differential agreement across runtime (`buri test`), native verifier
    // (`buri verify --force`), and Lean 4 (`buri verify --force --lean`) over
    // signed/unsigned `/` and `%` across all 4 sign combinations, bitwise
    // `&`/`|`/`^`, enum `match`, tuple destructuring, keyword field `at`,
    // parameter named `ret`, derived vs custom `Equal`, and Str/Char/Float
    // literals.
    let s = Scratch::new("verify-diff-rt-ver-lean");
    s.write(
        "diff/BUILD.buri",
        r#"library {
    sources: []
    test {
        sources: ["diff_test.buri"]
    }
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Diff.agreement"]
    }
}
"#,
    );
    s.write(
        "diff/lib.buri",
        r#"export enum Kind {
    Small(Int),
    Large(Int),
}

export struct Spot {
    export at: Int,
    export tag: Int,
}
derive Equal for Spot;

export struct ModEq {
    export value: Int,
    export meta: Int,
}

impl Equal for ModEq {
    fn equal(self, other: Self): Bool {
        self.value == other.value
    }
}

export fn sdiv(a: Int, b: Int): Int
    requires (b != 0)
{
    a / b
}

export fn srem(a: Int, b: Int): Int
    requires (b != 0)
{
    a % b
}

export fn udiv(a: U64, b: U64): U64
    requires (b != 0)
{
    a / b
}

export fn urem(a: U64, b: U64): U64
    requires (b != 0)
{
    a % b
}

export fn bitAnd(a: Int, b: Int): Int { a & b }
export fn bitOr(a: Int, b: Int): Int { a | b }
export fn bitXor(a: Int, b: Int): Int { a ^ b }

export fn unwrapKind(k: Kind): Int {
    match (k) {
        .Small(x) => x,
        .Large(x) => x + 10,
    }
}

export fn sumPair(p: (Int, Int)): Int {
    let (a, b) = p;
    a + b
}

export fn readAt(s: Spot): Int { s.at }

export fn shiftRet(ret: Int): Int
    ensures shift_ok (return == ret + 1)
{
    ret + 1
}

export fn greeting(): Str { "buri" }
export fn initial(): Char { 'b' }
export fn ratio(): Float { 3.5 }
"#,
    );
    s.write(
        "diff/diff_test.buri",
        r#"from "//diff" import {
    ModEq,
    Spot,
    bitAnd,
    bitOr,
    bitXor,
    greeting,
    initial,
    ratio,
    readAt,
    sdiv,
    shiftRet,
    srem,
    sumPair,
    udiv,
    unwrapKind,
    urem,
};
from "core/testing/assert" import * as assert;

test "runtime differential semantics" {
    assert.equal(sdiv(7, 3), 2);
    assert.equal(sdiv(-7, 3), -2);
    assert.equal(sdiv(7, -3), -2);
    assert.equal(sdiv(-7, -3), 2);
    assert.equal(srem(7, 3), 1);
    assert.equal(srem(-7, 3), -1);
    assert.equal(srem(7, -3), 1);
    assert.equal(srem(-7, -3), -1);
    assert.equal(udiv(7, 3), 2);
    assert.equal(urem(7, 3), 1);
    assert.equal(bitAnd(6, 3), 2);
    assert.equal(bitOr(6, 1), 7);
    assert.equal(bitXor(6, 3), 5);
    assert.equal(unwrapKind(.Small(4)), 4);
    assert.equal(unwrapKind(.Large(4)), 14);
    assert.equal(sumPair((3, 9)), 12);
    assert.equal(readAt(Spot { at: 42, tag: 1 }), 42);
    assert.equal(shiftRet(10), 11);
    assert.equal(Spot { at: 1, tag: 2 } == Spot { at: 1, tag: 2 }, true);
    assert.equal(Spot { at: 1, tag: 2 } == Spot { at: 1, tag: 3 }, false);
    assert.equal(ModEq { value: 5, meta: 1 } == ModEq { value: 5, meta: 99 }, true);
    assert.equal(greeting(), "buri");
    assert.equal(initial(), 'b');
    assert.equal(ratio(), 3.5);
}
"#,
    );
    s.write(
        "diff/Proof.lean",
        r#"import Generated

namespace Diff

theorem agreement :
    Generated.sdiv 7 3 = 2 ∧
    Generated.sdiv (-7) 3 = -2 ∧
    Generated.sdiv 7 (-3) = -2 ∧
    Generated.sdiv (-7) (-3) = 2 ∧
    Generated.srem 7 3 = 1 ∧
    Generated.srem (-7) 3 = -1 ∧
    Generated.srem 7 (-3) = 1 ∧
    Generated.srem (-7) (-3) = -1 ∧
    Generated.udiv 7 3 = 2 ∧
    Generated.urem 7 3 = 1 ∧
    Generated.bitAnd 6 3 = 2 ∧
    Generated.bitOr 6 1 = 7 ∧
    Generated.bitXor 6 3 = 5 ∧
    Generated.unwrapKind (Generated.Kind.Small 4) = 4 ∧
    Generated.unwrapKind (Generated.Kind.Large 4) = 14 ∧
    Generated.sumPair (3, 9) = 12 ∧
    Generated.readAt { «at» := 42, tag := 1 } = 42 ∧
    Generated.shiftRet 10 = 11 ∧
    Generated.shiftRet_shift_ok_obligation ∧
    Generated.greeting = "buri" ∧
    Generated.initial = 'b' ∧
    Generated.ratio = 3.5 := by
  refine ⟨by decide, by decide, by decide, by decide, by decide, by decide, by decide, by decide,
    by decide, by decide, by decide, by decide, by decide, by decide, by decide, by decide,
    by decide, by decide, ?_, by decide, by decide, rfl⟩
  intro ret _
  simp [Generated.shiftRet_shift_ok_obligation, Generated.shiftRet]

end Diff
"#,
    );

    // 1. Runtime (`buri test`) agrees.
    let rt = s.buri(&["test", "//diff"]);
    assert!(
        rt.status.success(),
        "buri test failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&rt.stdout),
        String::from_utf8_lossy(&rt.stderr),
    );

    // 2. Native verifier (`buri verify --force`) agrees.
    let ver = s.buri(&["verify", "--force", "//diff"]);
    assert!(
        ver.status.success(),
        "buri verify --force failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&ver.stdout),
        String::from_utf8_lossy(&ver.stderr),
    );

    // 3. Lean 4 (`buri verify --force --lean`) agrees.
    run_verify_lean_expect_ok(&s, &["verify", "--force", "--lean", "//diff"]);

    // 4. Derived vs custom Equal differential check in the native verifier:
    // derived `Spot` allows field congruence (`a == b => a.at == b.at`), while
    // custom `ModEq` rejects unsound field congruence (`a == b => a.meta == b.meta`).
    let eq_s = Scratch::new("verify-diff-equal-congruence");
    eq_s.write("lib/eq/BUILD.buri", "library {}\n");
    eq_s.write(
        "lib/eq/lib.buri",
        r#"export struct Spot {
    export at: Int,
    export tag: Int,
}
derive Equal for Spot;

export struct ModEq {
    export value: Int,
    export meta: Int,
}

impl Equal for ModEq {
    fn equal(self, other: Self): Bool {
        self.value == other.value
    }
}

export fn derivedOk(a: Spot, b: Spot): Int
    requires (a == b)
    ensures (return == b.at)
{
    a.at
}

export fn customUnsound(a: ModEq, b: ModEq): Int
    requires (a == b)
    ensures (return == b.meta)
{
    a.meta
}
"#,
    );
    let eq_out = eq_s.buri(&["verify", "--force", "--json", "//lib/eq"]);
    assert!(
        !eq_out.status.success(),
        "custom Equal must NOT allow unsound field congruence"
    );
    let eq_json = String::from_utf8_lossy(&eq_out.stdout);
    assert!(
        eq_json.contains("lib/eq/lib.buri::derivedOk::ensures::1\",\"engine\":\"native\",\"status\":\"proved\"")
            && eq_json.contains("lib/eq/lib.buri::customUnsound::ensures::1\",\"engine\":\"native\",\"status\":\"refuted\""),
        "expected derivedOk proved and customUnsound refuted, got:\n{eq_json}"
    );
}

#[test]
fn verify_differential_cache_equivalence_and_mutation_sensitivity() {
    // Part 1: `buri verify --force --json` == cached `buri verify --json`
    // byte-for-byte across `ensures`, `transition`, `decreases`, and `onCrash`.
    let s = Scratch::new("verify-diff-cache-equiv");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite, Path };
from "platform/effect" import { Allocator, IoError };

export struct Limit {
    export n: Int,
    invariant (self.n >= 0),
    transition (self.n >= old(self.n)),
}

export fn inc(x: Int): Int
    ensures (return == x + 1)
{
    x + 1
}

export fn step(m: Limit): Limit {
    Limit { n: m.n + 1 }
}

export fn countdown(n: Int): Int
    requires (n >= 0)
    decreases (n)
    ensures (return == 0)
{
    if (n == 0) { 0 } else { countdown(n - 1) }
}

export fn saveCheckpoint<C: Allocator + FileSystemWrite>(
    ctx: C,
    target: Path,
    payload: Str,
): Result<(), IoError>
    onCrash durable (true)
{
    let _ = fs.writeText(ctx, target, payload).ignore();
    fs.sync(ctx, target)
}
"#,
    );

    let fresh = s.buri(&["verify", "--force", "--json", "//lib/m"]);
    assert!(
        fresh.status.success(),
        "fresh verification failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&fresh.stdout),
        String::from_utf8_lossy(&fresh.stderr),
    );
    let fresh_json = String::from_utf8_lossy(&fresh.stdout).into_owned();
    for needle in [
        "lib/m/lib.buri::inc::ensures::1",
        "lib/m/lib.buri::step::transition::1",
        "lib/m/lib.buri::countdown::decreases::1",
        "lib/m/lib.buri::saveCheckpoint::onCrash::durable",
    ] {
        assert!(
            fresh_json.contains(needle),
            "expected {needle} in JSON output, got:\n{fresh_json}"
        );
    }

    let cached = s.buri(&["verify", "--json", "//lib/m"]);
    assert!(
        cached.status.success(),
        "cached verification failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&cached.stdout),
        String::from_utf8_lossy(&cached.stderr),
    );
    let cached_json = String::from_utf8_lossy(&cached.stdout).into_owned();
    assert_eq!(
        fresh_json, cached_json,
        "cached JSON output must equal --force JSON output byte-for-byte"
    );

    // Part 2: Mutating a local struct invariant invalidates the cache.
    s.write(
        "lib/m/lib.buri",
        r#"export struct Limit {
    export n: Int,
    invariant (self.n >= 0),
}
export fn sample(): Int {
    let v = Limit { n: 1 };
    v.n
}
"#,
    );
    assert!(s.buri(&["verify", "--json", "//lib/m"]).status.success());
    s.write(
        "lib/m/lib.buri",
        r#"export struct Limit {
    export n: Int,
    invariant (self.n <= 0),
}
export fn sample(): Int {
    let v = Limit { n: 1 };
    v.n
}
"#,
    );
    let inv_mut = s.buri(&["verify", "--json", "//lib/m"]);
    assert!(
        !inv_mut.status.success()
            && String::from_utf8_lossy(&inv_mut.stdout).contains("\"status\":\"refuted\""),
        "mutating local struct invariant must invalidate cache and refute"
    );

    // Part 3: Mutating a nested Map value transition invalidates the cache.
    let ms = Scratch::new("verify-diff-cache-map-mut");
    ms.write("lib/m/BUILD.buri", "library {}\n");
    ms.write(
        "lib/m/lib.buri",
        r#"from "core/map" import { Map };
from "platform/effect" import { Allocator };

export struct Counter {
    export n: Int,
    transition (self.n >= old(self.n)),
}
export struct Store {
    export values: Map<Int, Counter>,
}
export fn bump<C: Allocator>(ctx: C, state: Store): Store {
    match (state.values.get(1)) {
        .Some(c) => Store { values: state.values.insert(ctx, 1, Counter { n: c.n + 1 }) },
        .None => state,
    }
}
"#,
    );
    assert!(ms.buri(&["verify", "--json", "//lib/m"]).status.success());
    ms.write(
        "lib/m/lib.buri",
        r#"from "core/map" import { Map };
from "platform/effect" import { Allocator };

export struct Counter {
    export n: Int,
    transition (self.n <= old(self.n)),
}
export struct Store {
    export values: Map<Int, Counter>,
}
export fn bump<C: Allocator>(ctx: C, state: Store): Store {
    match (state.values.get(1)) {
        .Some(c) => Store { values: state.values.insert(ctx, 1, Counter { n: c.n + 1 }) },
        .None => state,
    }
}
"#,
    );
    let map_mut = ms.buri(&["verify", "--json", "//lib/m"]);
    assert!(
        !map_mut.status.success()
            && String::from_utf8_lossy(&map_mut.stdout).contains("\"status\":\"refuted\""),
        "mutating nested Map value transition must invalidate cache and refute"
    );

    // Part 4: Mutating a Lean theorem proposition produces a distinct receipt.
    let ls = Scratch::new("verify-diff-lean-receipt-mut");
    ls.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.prop"]
    }
}
"#,
    );
    ls.write("probe/lib.buri", "export fn id(n: Int): Int { n }\n");
    ls.write(
        "probe/Proof.lean",
        "import Generated\nnamespace Probe\ntheorem prop : Generated.id 1 = 1 := rfl\nend Probe\n",
    );
    run_verify_lean_expect_ok(&ls, &["verify", "--force", "--lean", "//probe"]);
    let receipt_dir = ls.root.join(".buri/cache/verify/receipts");
    let before: Vec<String> = std::fs::read_dir(&receipt_dir)
        .expect("receipts dir")
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(before.len(), 1, "expected 1 receipt before mutation");

    ls.write(
        "probe/Proof.lean",
        "import Generated\nnamespace Probe\ntheorem prop : Generated.id 2 = 2 := rfl\nend Probe\n",
    );
    run_verify_lean_expect_ok(&ls, &["verify", "--force", "--lean", "//probe"]);
    let after: Vec<String> = std::fs::read_dir(&receipt_dir)
        .expect("receipts dir")
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        after.len(),
        2,
        "mutating Lean theorem proposition must produce a distinct receipt, got: {after:?}"
    );
}

#[test]
fn verify_executability_classifies_and_or_with_forall_as_proof_only() {
    let s = Scratch::new("verify-exec-and-or-forall");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"export fn andForall(xs: [Int]): Int
    requires (forall (i: Int) (0 <= i && i < xs.length() => xs.at(i) >= 0))
    ensures and_proof_only (xs.length() >= 0 && forall (i: Int) (0 <= i && i < xs.length() => xs.at(i) >= 0))
    ensures and_exec (xs.length() >= 0 && xs.length() + 1 >= 1)
    ensures or_proof_only (xs.length() < 0 || forall (i: Int) (0 <= i && i < xs.length() => xs.at(i) >= 0))
    ensures or_exec (xs.length() < 0 || xs.length() >= 0)
{
    0
}
"#,
    );
    let out = s.buri(&["verify", "--json", "//lib/m"]);
    assert!(
        out.status.success(),
        "expected verify --json to succeed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let has = |label: &str, exec: &str| {
        stdout
            .split('{')
            .any(|obj| obj.contains(&format!("::{label}\"")) && obj.contains(exec))
    };
    assert!(
        has("and_proof_only", "\"executability\":\"proof_only\""),
        "expected `&&` containing `forall` to be proof_only, got:\n{stdout}"
    );
    assert!(
        has("and_exec", "\"executability\":\"executable\""),
        "expected pure `&&` to be executable, got:\n{stdout}"
    );
    assert!(
        has("or_proof_only", "\"executability\":\"proof_only\""),
        "expected `||` containing `forall` to be proof_only, got:\n{stdout}"
    );
    assert!(
        has("or_exec", "\"executability\":\"executable\""),
        "expected pure `||` to be executable, got:\n{stdout}"
    );
}

#[test]
fn verify_differential_generated_programs_soundness_and_cache_parity() {
    use buri::compiler::driver;
    use buri::compiler::modules::Role;
    use buri::compiler::verify;
    use buri::compiler::verify::cache::VerifyCache;
    use buri::compiler::verify::lean_export;
    use buri::compiler::verify::report::ObligationStatus;
    use buri::diagnostics::{Diagnostics, FileId, SourceMap};
    use std::fmt::Write as _;

    struct Rng(u64);
    impl Rng {
        fn next_u64(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        }
        fn next_bool(&mut self) -> bool {
            (self.next_u64() & 1) == 1
        }
        fn next_usize(&mut self, bound: usize) -> usize {
            (self.next_u64() as usize) % bound
        }
        fn next_i64_range(&mut self, lo: i64, hi: i64) -> i64 {
            let span = (hi - lo + 1) as u64;
            lo + (self.next_u64() % span) as i64
        }
        fn next_nonzero(&mut self) -> i64 {
            let v = self.next_i64_range(-7, 7);
            if v == 0 {
                3
            } else {
                v
            }
        }
    }

    #[derive(Clone, Copy)]
    enum RefMode {
        None,
        ValidInt,
        ViolatedInt,
        ValidLiterals,
        ViolatedLiterals,
    }

    #[derive(Clone, Copy)]
    enum EnsMode {
        Tautology,
        ConcreteExactValid,
        ConcreteExactViolated,
        ConcreteBoundViolated,
        ShortCircuitViolated,
    }

    struct GeneratedCase {
        source: String,
        has_concrete_violation: bool,
        witness_body: String,
        x0: i64,
        y0: i64,
        ret0: i64,
        expected_int: i64,
        u0: u64,
        v0: u64,
        uret0: u64,
        expected_u64: u64,
    }

    fn generate_case(seed: u64) -> GeneratedCase {
        let mut rng = Rng(seed ^ 0x517c_c1b7_2722_0a95);
        let include_spot_struct = rng.next_bool();
        let violate_spot_invariant = include_spot_struct && rng.next_usize(4) == 0;
        let include_modeq_struct = rng.next_bool();
        let violate_modeq_congruence = include_modeq_struct && rng.next_usize(3) == 0;
        let include_two_case_enum = rng.next_bool();
        let include_three_case_enum = rng.next_bool();
        let include_rec_enum = rng.next_bool();
        let include_unsigned_fn = rng.next_bool();
        let violate_unsigned_ensures = include_unsigned_fn && rng.next_usize(3) == 0;
        let include_literals = rng.next_bool();
        let include_utf8_literals = rng.next_bool();
        let include_list_ops = rng.next_bool();
        let violate_list_ops = include_list_ops && rng.next_usize(4) == 0;
        let ref_mode = match rng.next_usize(5) {
            0 => RefMode::None,
            1 => RefMode::ValidInt,
            2 => RefMode::ViolatedInt,
            3 => RefMode::ValidLiterals,
            _ => RefMode::ViolatedLiterals,
        };
        let ens_mode = match rng.next_usize(5) {
            0 => EnsMode::Tautology,
            1 => EnsMode::ConcreteExactValid,
            2 => EnsMode::ConcreteExactViolated,
            3 => EnsMode::ConcreteBoundViolated,
            _ => EnsMode::ShortCircuitViolated,
        };

        let x0 = rng.next_i64_range(-40, 40);
        let y0_raw = rng.next_i64_range(-40, 40);
        let y0 = if y0_raw == 0 { -3 } else { y0_raw };
        let ret0 = rng.next_i64_range(-40, 40);
        let u0 = rng.next_u64() % 60;
        let v0 = (rng.next_u64() % 12) + 1;
        let uret0 = rng.next_u64() % 30;
        let expected_u64 = (u0 / v0) + (u0 % v0) + ((u0 & uret0) | (u0 ^ v0));

        let op_count = 2 + rng.next_usize(5);
        let mut op_tags = Vec::with_capacity(op_count);
        for _ in 0..op_count {
            op_tags.push(rng.next_usize(14));
        }

        let has_spot = include_spot_struct || op_tags.contains(&12);
        let has_two = include_two_case_enum || op_tags.contains(&10);
        let has_three = include_three_case_enum || op_tags.contains(&11);
        let has_rec_enum = include_rec_enum || op_tags.contains(&13);

        let mut src = String::new();
        let mut has_concrete_violation = false;

        if has_spot {
            src.push_str("export struct Spot {\n    export at: Int,\n    export tag: Int,\n");
            if violate_spot_invariant {
                src.push_str("    invariant (self.at >= 0),\n");
            }
            src.push_str("}\nderive Equal for Spot;\n\n");
            src.push_str(
                "export fn derivedSpotEq(a: Spot, b: Spot): Int\n    requires (a == b)\n    ensures (return == b.at)\n{\n    a.at\n}\n\n",
            );
            if violate_spot_invariant {
                src.push_str("export fn badSpot(): Spot {\n    Spot { at: -1, tag: 0 }\n}\n\n");
                has_concrete_violation = true;
            }
        }

        if include_modeq_struct {
            src.push_str(
                "export struct ModEq {\n    export value: Int,\n    export meta: Int,\n}\nimpl Equal for ModEq {\n    fn equal(self, other: Self): Bool {\n        self.value == other.value\n    }\n}\n\n",
            );
            if violate_modeq_congruence {
                src.push_str(
                    "export fn customModEqUnsound(a: ModEq, b: ModEq): Int\n    requires (a == b)\n    ensures (return == b.meta)\n{\n    a.meta\n}\n\n",
                );
                has_concrete_violation = true;
            }
        }

        if has_two {
            src.push_str(
                "export enum TwoCase {\n    Left(Int),\n    Right(Int),\n}\nderive Equal for TwoCase;\n\n",
            );
        }
        if has_three {
            src.push_str(
                "export enum ThreeCase {\n    Zero,\n    One(Int),\n    Pair(Int, Int),\n}\nderive Equal for ThreeCase;\n\n",
            );
        }
        if has_rec_enum {
            src.push_str(
                "export enum RecPair {\n    Empty,\n    P { a: Int, b: Int },\n}\nderive Equal for RecPair;\n\n",
            );
        }
        if include_literals {
            src.push_str(
                "export fn litStr(): Str { \"buri\" }\nexport fn litChar(): Char { 'b' }\nexport fn litFloat(): Float { 3.5 }\n\n",
            );
        }
        if include_utf8_literals {
            src.push_str(
                "export fn utf8StrLens(): Int\n    ensures (return >= 0)\n{\n    \"é\".length() + \"🚀\".length()\n}\n\n",
            );
        }
        if include_list_ops {
            if violate_list_ops {
                src.push_str(
                    "export fn listIndexGet(xs: [Int], i: Int): Int\n    requires (0 <= i && i < xs.length())\n    ensures (return < 0)\n{\n    let a = match (xs[i]) {\n        .Some(_) => 1,\n        .None => 0,\n    };\n    let b = match (xs.get(i)) {\n        .Some(_) => 1,\n        .None => 0,\n    };\n    a + b\n}\n\n",
                );
                has_concrete_violation = true;
            } else {
                src.push_str(
                    "export fn listIndexGet(xs: [Int], i: Int): Int\n    requires (0 <= i && i < xs.length())\n    ensures (return >= 0)\n{\n    let a = match (xs[i]) {\n        .Some(_) => 1,\n        .None => 0,\n    };\n    let b = match (xs.get(i)) {\n        .Some(_) => 1,\n        .None => 0,\n    };\n    a + b\n}\n\n",
                );
            }
        }
        if include_unsigned_fn {
            if violate_unsigned_ensures {
                let _ = writeln!(
                    src,
                    "export fn unsignedCalc(u: U64, v: U64, ret: U64): U64\n    requires (u == {u0} && v == {v0} && ret == {uret0})\n    ensures (return == {})\n{{\n    (u / v) + (u % v) + ((u & ret) | (u ^ v))\n}}\n",
                    expected_u64 + 1
                );
                has_concrete_violation = true;
            } else {
                src.push_str(
                    "export fn unsignedCalc(u: U64, v: U64, ret: U64): U64\n    requires (v > 0)\n    ensures (return == return)\n{\n    (u / v) + (u % v) + ((u & ret) | (u ^ v))\n}\n\n",
                );
            }
        }

        let mut body = String::from("    let acc0: Int = x;\n");
        let mut cur_var = String::from("acc0");
        let mut cur_val = x0;

        for (idx, tag) in op_tags.iter().copied().enumerate() {
            let next_var = format!("acc{}", idx + 1);
            match tag {
                0 => {
                    let k = rng.next_i64_range(-20, 20);
                    let _ = writeln!(body, "    let {next_var}: Int = {cur_var} + ({k});");
                    cur_val += k;
                }
                1 => {
                    let k = rng.next_i64_range(-20, 20);
                    let _ = writeln!(body, "    let {next_var}: Int = {cur_var} - ({k});");
                    cur_val -= k;
                }
                2 => {
                    let f = rng.next_i64_range(-3, 3);
                    let _ = writeln!(body, "    let {next_var}: Int = ({cur_var} % 64) * ({f});");
                    cur_val = (cur_val % 64) * f;
                }
                3 => {
                    let d = rng.next_nonzero();
                    let _ = writeln!(body, "    let {next_var}: Int = {cur_var} / ({d});");
                    cur_val /= d;
                }
                4 => {
                    let d = rng.next_nonzero();
                    let _ = writeln!(body, "    let {next_var}: Int = {cur_var} % ({d});");
                    cur_val %= d;
                }
                5 => {
                    let m = rng.next_i64_range(-32, 32);
                    let _ = writeln!(body, "    let {next_var}: Int = {cur_var} & ({m});");
                    cur_val &= m;
                }
                6 => {
                    let m = rng.next_i64_range(-32, 32);
                    let _ = writeln!(body, "    let {next_var}: Int = {cur_var} | ({m});");
                    cur_val |= m;
                }
                7 => {
                    let m = rng.next_i64_range(-32, 32);
                    let _ = writeln!(body, "    let {next_var}: Int = {cur_var} ^ ({m});");
                    cur_val ^= m;
                }
                8 => {
                    let t = rng.next_i64_range(-20, 20);
                    let tk = rng.next_i64_range(-10, 10);
                    let ek = rng.next_i64_range(-10, 10);
                    let _ = writeln!(
                        body,
                        "    let {next_var}: Int = if ({cur_var} > ({t}) && (ret >= -100 || y != 0)) {{ {cur_var} + ({tk}) }} else {{ {cur_var} + ({ek}) }};"
                    );
                    if cur_val > t && (ret0 >= -100 || y0 != 0) {
                        cur_val += tk;
                    } else {
                        cur_val += ek;
                    }
                }
                9 => {
                    let k = rng.next_i64_range(-15, 15);
                    let _ = writeln!(
                        body,
                        "    let (ta{idx}, tb{idx}) = ({cur_var} + ({k}), ret - {cur_var});\n    let {next_var}: Int = ta{idx} + tb{idx};"
                    );
                    cur_val = (cur_val + k) + (ret0 - cur_val);
                }
                10 => {
                    let ev = format!("tc{idx}");
                    if rng.next_bool() {
                        let _ = writeln!(body, "    let {ev}: TwoCase = .Left({cur_var});");
                        cur_val += 1;
                    } else {
                        let _ = writeln!(body, "    let {ev}: TwoCase = .Right({cur_var});");
                        cur_val -= 1;
                    }
                    let _ = writeln!(
                        body,
                        "    let {next_var}: Int = match ({ev}) {{\n        .Left(v) => v + 1,\n        .Right(v) => v - 1,\n    }};"
                    );
                }
                11 => {
                    let ev = format!("th{idx}");
                    match rng.next_usize(3) {
                        0 => {
                            let _ = writeln!(body, "    let {ev}: ThreeCase = .Zero;");
                            cur_val = 0;
                        }
                        1 => {
                            let _ = writeln!(body, "    let {ev}: ThreeCase = .One({cur_var});");
                            cur_val += 2;
                        }
                        _ => {
                            let _ =
                                writeln!(body, "    let {ev}: ThreeCase = .Pair({cur_var}, ret);");
                            cur_val += ret0;
                        }
                    }
                    let _ = writeln!(
                        body,
                        "    let {next_var}: Int = match ({ev}) {{\n        .Zero => 0,\n        .One(v) => v + 2,\n        .Pair(a, b) => a + b,\n    }};"
                    );
                }
                12 => {
                    let k = rng.next_i64_range(-10, 10);
                    let sv = format!("sp{idx}");
                    if violate_spot_invariant {
                        let _ = writeln!(
                            body,
                            "    let {sv} = Spot {{ at: if ({cur_var} >= 0) {{ {cur_var} }} else {{ 0 - {cur_var} }}, tag: {k} }};"
                        );
                        cur_val = cur_val.abs();
                    } else {
                        let _ =
                            writeln!(body, "    let {sv} = Spot {{ at: {cur_var}, tag: {k} }};");
                    }
                    let _ = writeln!(body, "    let {next_var}: Int = {sv}.at;");
                }
                _ => {
                    let ev = format!("rp{idx}");
                    match rng.next_usize(3) {
                        0 => {
                            let _ = writeln!(body, "    let {ev}: RecPair = .Empty;");
                            cur_val = 0;
                            let _ = writeln!(
                                body,
                                "    let {next_var}: Int = match ({ev}) {{\n        .Empty => 0,\n        .P {{ b, a }} => a + b,\n    }};"
                            );
                        }
                        1 => {
                            let _ = writeln!(
                                body,
                                "    let {ev}: RecPair = .P {{ a: {cur_var}, b: ret }};"
                            );
                            cur_val += ret0;
                            let _ = writeln!(
                                body,
                                "    let {next_var}: Int = match ({ev}) {{\n        .Empty => 0,\n        .P {{ b, a }} => a + b,\n    }};"
                            );
                        }
                        _ => {
                            let _ = writeln!(
                                body,
                                "    let {ev}: RecPair = .P {{ a: {cur_var}, b: {cur_var} }};"
                            );
                            cur_val += 3;
                            let _ = writeln!(
                                body,
                                "    let {next_var}: Int = match ({ev}) {{\n        .Empty => 0,\n        .P {{ b, .. }} => b + 3,\n    }};"
                            );
                        }
                    }
                }
            }
            cur_var = next_var;
        }
        let witness_body = format!("{body}    {cur_var}\n");

        let (req_clause, ens_clause, violates_eval) = match ens_mode {
            EnsMode::Tautology => (
                "(-50 <= x && x <= 50 && y != 0 && -50 <= ret && ret <= 50)".to_string(),
                "(return == return)".to_string(),
                false,
            ),
            EnsMode::ConcreteExactValid => (
                format!("(x == ({x0}) && y == ({y0}) && ret == ({ret0}))"),
                format!("(return == ({cur_val}))"),
                false,
            ),
            EnsMode::ConcreteExactViolated => (
                format!("(x == ({x0}) && y == ({y0}) && ret == ({ret0}))"),
                format!("(return == ({}))", cur_val + 1),
                true,
            ),
            EnsMode::ConcreteBoundViolated => (
                "(-50 <= x && x <= 50 && y != 0 && -50 <= ret && ret <= 50)".to_string(),
                format!("(return < ({cur_val}))"),
                true,
            ),
            EnsMode::ShortCircuitViolated => (
                "(-50 <= x && x <= 50 && y != 0 && -50 <= ret && ret <= 50)".to_string(),
                format!(
                    "(!(x == ({x0}) && y == ({y0}) && ret == ({ret0})) || return == ({}))",
                    cur_val - 1
                ),
                true,
            ),
        };
        if violates_eval {
            has_concrete_violation = true;
        }

        let _ = writeln!(
            src,
            "export fn evalTarget(x: Int, y: Int, ret: Int): Int\n    requires {req_clause}\n    ensures eval_ok {ens_clause}\n{{\n{witness_body}}}\n"
        );

        match ref_mode {
            RefMode::None => {}
            RefMode::ValidInt => {
                src.push_str(
                    "export struct RefBox { export val: Int }\nexport fn refInc(b: RefBox): RefBox { RefBox { val: b.val + 1 } }\nrefinement IntRef {\n    project(b: RefBox): Int { b.val }\n    init zero(): RefBox { val: 0 } => 0;\n    step inc(b: RefBox): refInc(b) => project(b) + 1;\n}\n",
                );
            }
            RefMode::ViolatedInt => {
                src.push_str(
                    "export struct RefBox { export val: Int }\nexport fn refInc(b: RefBox): RefBox { RefBox { val: b.val + 1 } }\nrefinement BadIntRef {\n    project(b: RefBox): Int { b.val }\n    init badZero(): RefBox { val: 0 } => 1;\n}\n",
                );
                has_concrete_violation = true;
            }
            RefMode::ValidLiterals => {
                src.push_str(
                    "refinement LitRef {\n    project(s: Str): Str { s }\n    init sameStr(): \"ok\" => \"ok\";\n}\n",
                );
            }
            RefMode::ViolatedLiterals => {
                src.push_str(
                    "refinement BadLitRef {\n    project(c: Char): Char { c }\n    init diffChar(): 'a' => 'b';\n}\n",
                );
                has_concrete_violation = true;
            }
        }

        GeneratedCase {
            source: src,
            has_concrete_violation,
            witness_body,
            x0,
            y0,
            ret0,
            expected_int: cur_val,
            u0,
            v0,
            uret0,
            expected_u64,
        }
    }

    let seed_count: u64 = std::env::var("BURI_VERIFY_FUZZ_SEEDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(48);

    let cache_root = Scratch::new("verify-diff-fuzz-smoke");
    let mut rt_lib = String::from(
        "export struct Spot { export at: Int, export tag: Int }\nderive Equal for Spot;\nexport enum TwoCase { Left(Int), Right(Int) }\nderive Equal for TwoCase;\nexport enum ThreeCase { Zero, One(Int), Pair(Int, Int) }\nderive Equal for ThreeCase;\nexport enum RecPair { Empty, P { a: Int, b: Int } }\nderive Equal for RecPair;\nexport fn unsignedWitness(u: U64, v: U64, ret: U64): U64 requires (v > 0) {\n    (u / v) + (u % v) + ((u & ret) | (u ^ v))\n}\nexport fn utf8Witness(): Int {\n    \"é\".length() + \"🚀\".length()\n}\nexport fn listIndexGetWitness(xs: [Int], i: Int): Int\n    requires (0 <= i && i < xs.length())\n{\n    let a = match (xs[i]) { .Some(v) => v, .None => 0 };\n    let b = match (xs.get(i)) { .Some(v) => v, .None => 0 };\n    a + b\n}\n",
    );
    let mut rt_imports =
        String::from("    unsignedWitness,\n    utf8Witness,\n    listIndexGetWitness,\n");
    let mut rt_asserts = String::from(
        "    assert.equal(utf8Witness(), 2);\n    assert.equal(listIndexGetWitness([10, 20, 30], 1), 40);\n",
    );

    for seed in 0..seed_count {
        let case = generate_case(seed);

        let mut map = SourceMap::new();
        let analysis = driver::analyze_snippet(&mut map, "main", &case.source, Role::Entry);
        assert!(
            !analysis.diagnostics.has_errors(),
            "seed {seed}: generator produced ill-typed Buri program:\n{}\nerrors: {:?}",
            case.source,
            analysis.diagnostics.items,
        );

        let files: Vec<FileId> = analysis
            .loaded
            .modules
            .iter()
            .filter(|m| !matches!(m.role, Role::Std | Role::Platform))
            .map(|m| m.file)
            .collect();

        let cache = VerifyCache::new(
            cache_root.root.join(format!("cache-{seed}")),
            "verify-diff-smoke".to_string(),
        );
        let resolve_span = |span: buri::diagnostics::Span| {
            let file = map.get(span.file);
            let (line, col) = file.line_col(span.start);
            (file.name.clone(), line, col)
        };

        let mut fresh_diags = Diagnostics::new();
        let fresh_vp = verify::verify_files_with_cache(
            &analysis.checked,
            &files,
            Some(&cache),
            &mut fresh_diags,
        );
        let fresh_json = fresh_vp.report.to_json(resolve_span);

        let mut cached_diags = Diagnostics::new();
        let cached_vp = verify::verify_files_with_cache(
            &analysis.checked,
            &files,
            Some(&cache),
            &mut cached_diags,
        );
        let cached_json = cached_vp.report.to_json(resolve_span);

        assert_eq!(
            fresh_json, cached_json,
            "seed {seed}: cached JSON diverged from fresh JSON:\n{}\nfresh:\n{fresh_json}\ncached:\n{cached_json}",
            case.source
        );
        assert_eq!(
            fresh_diags.has_errors(),
            cached_diags.has_errors(),
            "seed {seed}: cached error status diverged from fresh run:\n{}",
            case.source
        );
        assert!(
            fresh_vp
                .report
                .all_diagnostics_represented(&fresh_diags.items),
            "seed {seed}: fresh report missing emitted diagnostics:\n{}\ndiags: {:?}\nreport:\n{fresh_json}",
            case.source,
            fresh_diags.items
        );
        assert!(
            cached_vp
                .report
                .all_diagnostics_represented(&cached_diags.items),
            "seed {seed}: cached report missing emitted diagnostics:\n{}\ndiags: {:?}\nreport:\n{cached_json}",
            case.source,
            cached_diags.items
        );

        if case.has_concrete_violation {
            let all_proved = fresh_vp
                .report
                .obligations
                .iter()
                .all(|o| o.status == ObligationStatus::Proved);
            assert!(
                fresh_diags.has_errors() && !all_proved,
                "seed {seed}: SOUNDNESS BUG: verifier accepted concrete violation:\n{}\nreport:\n{fresh_json}",
                case.source
            );
        }

        match lean_export::export_package(&analysis.checked, "fuzz_pkg", &files, &[], &[]) {
            Ok(exported) => {
                assert!(!exported.lakefile_toml.trim().is_empty());
                assert!(!exported.buri_std_lean.trim().is_empty());
                assert!(!exported.generated_lean.trim().is_empty());
                assert!(!exported.audit_lean.trim().is_empty());
                assert!(
                    !exported.generated_lean.contains("def test#"),
                    "seed {seed}: raw unescaped `def test#` in Generated.lean"
                );
                assert!(
                    !exported.generated_lean.contains("∀,"),
                    "seed {seed}: empty quantifier `∀,` in Generated.lean"
                );
            }
            Err(errs) => {
                assert!(
                    !errs.is_empty(),
                    "seed {seed}: export_package returned empty Err"
                );
                for err in &errs {
                    assert!(
                        !err.message.trim().is_empty(),
                        "seed {seed}: empty LeanExportError message"
                    );
                }
            }
        }

        // Collect 16 seeds into a batched `buri test` package to confirm runtime agreement.
        if seed < 16 {
            let fn_name = format!("evalWitness{seed}");
            let _ = writeln!(
                rt_lib,
                "export fn {fn_name}(x: Int, y: Int, ret: Int): Int {{\n{}}}\n",
                case.witness_body
            );
            let _ = writeln!(rt_imports, "    {fn_name},");
            let _ = writeln!(
                rt_asserts,
                "    assert.equal({fn_name}({}, {}, {}), {});",
                case.x0, case.y0, case.ret0, case.expected_int
            );
            let _ = writeln!(
                rt_asserts,
                "    assert.equal(unsignedWitness({}, {}, {}), {});",
                case.u0, case.v0, case.uret0, case.expected_u64
            );
        }
    }

    // Run `buri test` on the batched runtime witness package.
    cache_root.write(
        "lib/rt/BUILD.buri",
        "library {\n    sources: []\n    test {\n        sources: [\"rt_test.buri\"]\n    }\n}\n",
    );
    cache_root.write("lib/rt/lib.buri", &rt_lib);
    cache_root.write(
        "lib/rt/rt_test.buri",
        &format!(
            "from \"//lib/rt\" import {{\n{rt_imports}}};\nfrom \"core/testing/assert\" import * as assert;\n\ntest \"generated differential runtime witnesses\" {{\n{rt_asserts}}}\n"
        ),
    );
    let rt_out = cache_root.buri(&["test", "//lib/rt"]);
    assert!(
        rt_out.status.success(),
        "buri test runtime witness agreement failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&rt_out.stdout),
        String::from_utf8_lossy(&rt_out.stderr),
    );

    // Subprocess `buri verify --json` regression for the two bugs caught by this fuzzer:
    // 1. Failing `refinement` obligations are reported as `refuted` in JSON output.
    // 2. Mutual additive equivalence cycles (`acc1 == acc0 - 6`, `acc2 == acc1 + 6`)
    //    terminate quickly in `domain::State::prove_le_d` without exponential blowup.
    cache_root.write("lib/reg/BUILD.buri", "library {}\n");
    cache_root.write(
        "lib/reg/lib.buri",
        r#"export fn eqCycle(x: Int, y: Int, ret: Int): Int
    requires (-50 <= x && x <= 50 && y != 0 && -50 <= ret && ret <= 50)
    ensures eval_ok (return < 51)
{
    let acc0: Int = x;
    let acc1: Int = if (acc0 > -6 && (ret >= -100 || y != 0)) { acc0 + -6 } else { acc0 + -4 };
    let acc2: Int = if (acc1 > 7 && (ret >= -100 || y != 0)) { acc1 + 6 } else { acc1 + 2 };
    acc2 ^ -23
}

export struct RefBox { export val: Int }
refinement BadRef {
    project(b: RefBox): Int { b.val }
    init badZero(): RefBox { val: 0 } => 1;
}
"#,
    );
    let reg_out = cache_root.buri(&["verify", "--force", "--json", "//lib/reg"]);
    assert!(!reg_out.status.success());
    let reg_json = String::from_utf8_lossy(&reg_out.stdout);
    assert!(
        reg_json.contains("lib/reg/lib.buri::BadRef::refinement::1")
            && reg_json.contains("\"status\":\"refuted\""),
        "expected refuted refinement obligation in JSON output, got:\n{reg_json}"
    );

    // Cache-mutation parity: verifying `--force` vs cached `buri verify` agree
    // after editing `derive Equal` -> custom `impl Equal` and after editing a
    // struct field type (`Int` -> `I32`).
    cache_root.write("lib/cachemut/BUILD.buri", "library {}\n");
    let v1 = r#"export struct Pair {
    export a: Int,
    export b: Int,
}
derive Equal for Pair;

export fn eqB(p: Pair, q: Pair): Int
    requires (p == q)
    ensures (return == q.b)
{
    p.b
}
"#;
    cache_root.write("lib/cachemut/lib.buri", v1);
    let v1_warm = cache_root.buri(&["verify", "--json", "//lib/cachemut"]);
    assert!(
        v1_warm.status.success(),
        "expected initial derived Equal verify to pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&v1_warm.stdout),
        String::from_utf8_lossy(&v1_warm.stderr),
    );

    let v2 = r#"export struct Pair {
    export a: Int,
    export b: Int,
}
impl Equal for Pair {
    fn equal(self, other: Self): Bool {
        self.a == other.a
    }
}

export fn eqB(p: Pair, q: Pair): Int
    requires (p == q)
    ensures (return == q.b)
{
    p.b
}
"#;
    cache_root.write("lib/cachemut/lib.buri", v2);
    let v2_cached = cache_root.buri(&["verify", "--json", "//lib/cachemut"]);
    let v2_forced = cache_root.buri(&["verify", "--force", "--json", "//lib/cachemut"]);
    assert_eq!(
        v2_cached.status.success(),
        v2_forced.status.success(),
        "cache-mutation parity failed on derive->custom Equal edit"
    );
    assert!(
        !v2_cached.status.success(),
        "custom Equal must fail eqB postcondition:\n{}",
        String::from_utf8_lossy(&v2_cached.stdout)
    );
    assert_eq!(
        String::from_utf8_lossy(&v2_cached.stdout),
        String::from_utf8_lossy(&v2_forced.stdout),
        "cached vs --force JSON diverged on derive->custom Equal edit"
    );

    let v3 = r#"export struct Pair {
    export a: Int,
    export b: I32,
}
derive Equal for Pair;

export fn eqB(p: Pair, q: Pair): I32
    requires (p == q)
    ensures (return == q.b)
{
    p.b
}
"#;
    cache_root.write("lib/cachemut/lib.buri", v3);
    let v3_cached = cache_root.buri(&["verify", "--json", "//lib/cachemut"]);
    let v3_forced = cache_root.buri(&["verify", "--force", "--json", "//lib/cachemut"]);
    assert_eq!(
        v3_cached.status.success(),
        v3_forced.status.success(),
        "cache-mutation parity failed on struct field type edit"
    );
    assert!(
        v3_cached.status.success(),
        "derived Equal with I32 field must pass:\n{}",
        String::from_utf8_lossy(&v3_cached.stdout)
    );
    assert_eq!(
        String::from_utf8_lossy(&v3_cached.stdout),
        String::from_utf8_lossy(&v3_forced.stdout),
        "cached vs --force JSON diverged on struct field type edit"
    );
}

#[test]
fn release_external_entrypoints_keep_requires_and_param_invariant_guards() {
    let s = Scratch::new("release-boundary-guards");
    s.write(
        "lib/types/BUILD.buri",
        "library {\n    visibility: [\"//visibility:public\"]\n}\n",
    );
    s.write(
        "lib/types/lib.buri",
        r#"export struct Pos {
    export value: Int,
    invariant (self.value > 0),
}

export struct Wrapper {
    export xs: [Int],
    export pos: Pos,
}

export struct Outer {
    export inner: Wrapper,
}
"#,
    );
    s.write(
        "platform/api/BUILD.buri",
        r#"platform {
    dependencies: ["//lib/types"]

    entry {
        name: "api"
        backend: JS
        js: "api.mjs"
        handlers: ["getAt", "divByPos", "divByWrapped", "hostedCheck"]
    }
}
"#,
    );
    s.write(
        "platform/api/platform.buri",
        r#"from "platform/host" import { HostAllocator };
from "//lib/types" import { Outer, Pos };

export struct ApiHost {
    export alloc: HostAllocator,
}

export fn getAt(xs: [Int], i: Int): Int;
export fn divByPos(p: Pos): Int;
export fn divByWrapped(w: Outer): Int;
export fn hostedCheck(host: ApiHost, p: Pos, x: Int): Int;
"#,
    );
    s.write(
        "platform/api/api.mjs",
        r#"import { getAt, divByPos, divByWrapped, hostedCheck } from "buri:program";

export default { getAt, divByPos, divByWrapped, hostedCheck };
"#,
    );
    s.write(
        "cmd/app/BUILD.buri",
        r#"binary {
    dependencies: ["//lib/types", "//platform/api"]
    outputs: [
        { platform: "//platform/api" },
    ]
}
"#,
    );
    s.write(
        "cmd/app/main.buri",
        r#"from "//lib/types" import { Outer, Pos };
from "//platform/api" import { ApiHost };

export fn getAt(xs: [Int], i: Int): Int
    requires (0 <= i && i < xs.length())
{
    xs.at(i)
}

export fn divByPos(p: Pos): Int {
    100 / p.value
}

export fn divByWrapped(w: Outer): Int {
    100 / w.inner.pos.value
}

export fn hostedCheck(_host: ApiHost, p: Pos, x: Int): Int
    requires (x > 0)
{
    100 / p.value + 100 / x
}
"#,
    );
    let build = s.buri(&["build", "--release", "//cmd/app"]);
    assert!(
        build.status.success(),
        "expected release hosted JS build to succeed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr),
    );
    s.write(
        "drive.mjs",
        r#"import api from "./.buri/out/platform/api/cmd/app/api.mjs";

async function expectThrow(label, fn, expected) {
    let threw = false;
    try {
        await fn();
    } catch (e) {
        threw = true;
        const msg = String(e && e.message ? e.message : e);
        if (!msg.includes(expected)) {
            throw new Error(`${label}: expected '${expected}', got '${msg}'`);
        }
    }
    if (!threw) {
        throw new Error(`${label}: expected throw containing '${expected}', but succeeded`);
    }
}

if (await api.getAt([10n, 20n, 30n], 1n) !== 20n) throw new Error("getAt valid failed");
if (await api.divByPos({ value: 5n }) !== 20n) throw new Error("divByPos valid failed");
if (await api.divByWrapped({ inner: { xs: [1n], pos: { value: 4n } } }) !== 25n) throw new Error("divByWrapped valid failed");
if (await api.hostedCheck({ value: 5n }, 2n) !== 70n) throw new Error("hostedCheck valid failed");

await expectThrow("getAt oob", () => api.getAt([10n, 20n], 5n), "precondition violated");
await expectThrow("getAt neg", () => api.getAt([10n, 20n], -1n), "precondition violated");
await expectThrow("divByPos zero", () => api.divByPos({ value: 0n }), "struct invariant violated");
await expectThrow("divByWrapped zero", () => api.divByWrapped({ inner: { xs: [1n], pos: { value: 0n } } }), "struct invariant violated");
await expectThrow("hostedCheck bad inv", () => api.hostedCheck({ value: 0n }, 2n), "struct invariant violated");
await expectThrow("hostedCheck bad req", () => api.hostedCheck({ value: 5n }, 0n), "precondition violated");
console.log("ok");
"#,
    );
    let js_rt = buri::commands::test::js_runtime();
    let run = Command::new(&js_rt)
        .arg(s.root.join("drive.mjs"))
        .current_dir(&s.root)
        .output()
        .expect("run js driver");
    assert!(
        run.status.success(),
        "release boundary guard driver failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr),
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "ok");
}

#[test]
fn verify_lean_transitive_dep_and_release_build_run_gate() {
    let s = Scratch::new("lean-transitive-release-gate");
    s.write(
        "lib/dep/BUILD.buri",
        r#"library {
    visibility: ["//visibility:public"]
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Proof_Proof.ok"]
    }
}
"#,
    );
    s.write(
        "lib/dep/lib.buri",
        r#"export fn inc(x: Int): Int {
    x + 1
}
"#,
    );
    s.write(
        "lib/dep/Proof.lean",
        "import Generated\ntheorem ok : True := trivial\n",
    );
    s.write(
        "lib/mid/BUILD.buri",
        r#"library {
    visibility: ["//visibility:public"]
    dependencies: ["//lib/dep"]
}
"#,
    );
    s.write(
        "lib/mid/lib.buri",
        r#"from "//lib/dep" import { inc };

export fn inc2(x: Int): Int {
    inc(inc(x))
}
"#,
    );
    s.write(
        "cmd/app/BUILD.buri",
        r#"binary {
    dependencies: ["//lib/mid"]
    outputs: [{ platform: "node" }]
}
"#,
    );
    s.write(
        "cmd/app/main.buri",
        r#"from "core/io" import * as io;
from "node" import { NodeHost };
from "platform/effect" import { Stdout };
from "//lib/mid" import { inc2 };

export fn main(host: NodeHost): Result<(), Str> {
    let ctx = context {
        Stdout: host.stdout,
    };
    let v = inc2(40);
    let () = io.println(ctx, "${v}").ignore();
    .Ok(())
}
"#,
    );

    // 1. `buri verify --lean //cmd/app` must inspect transitive dep `//lib/dep` and fail without `lake`.
    let no_lake = Command::new(env!("CARGO_BIN_EXE_buri"))
        .args(["verify", "--lean", "//cmd/app"])
        .current_dir(&s.root)
        .env("PATH", "")
        .output()
        .expect("run verify --lean without lake");
    assert!(
        !no_lake.status.success(),
        "expected verify --lean //cmd/app to fail when lake is missing"
    );
    assert!(
        String::from_utf8_lossy(&no_lake.stderr).contains("verification-failed"),
        "expected verification-failed, got:\n{}",
        String::from_utf8_lossy(&no_lake.stderr)
    );

    // Set up a mock `lake` directory so tests run hermetically without a Lean toolchain.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let bin_dir = s.root.join("mock_bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let lake_path = bin_dir.join("lake");
        let orig_path = std::env::var("PATH").unwrap_or_default();
        let mock_path = format!("{}:{orig_path}", bin_dir.display());

        let write_lake = |script: &str| {
            std::fs::write(&lake_path, script).unwrap();
            let mut perms = std::fs::metadata(&lake_path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&lake_path, perms).unwrap();
        };

        // 2. Broken proof in transitive dep fails `buri verify --lean //cmd/app`.
        write_lake("#!/bin/sh\necho \"broken proof in dep\" >&2\nexit 1\n");
        let bad_verify = Command::new(env!("CARGO_BIN_EXE_buri"))
            .args(["verify", "--lean", "//cmd/app"])
            .current_dir(&s.root)
            .env("PATH", &mock_path)
            .output()
            .expect("run verify --lean with failing lake");
        assert!(
            !bad_verify.status.success(),
            "expected verify --lean //cmd/app to catch broken transitive dep proof"
        );
        assert!(String::from_utf8_lossy(&bad_verify.stderr).contains("verification-failed"));

        // 3. Broken proof in transitive dep fails `buri build --release //cmd/app`,
        //    `buri run --release //cmd/app`, and `buri build --release //lib/mid` (single & multi).
        for cmd in [
            vec!["build", "--release", "//cmd/app"],
            vec!["run", "--release", "//cmd/app"],
            vec!["build", "--release", "//lib/mid"],
            vec!["build", "--release", "//lib/mid", "//lib/dep"],
        ] {
            let out = Command::new(env!("CARGO_BIN_EXE_buri"))
                .args(&cmd)
                .current_dir(&s.root)
                .env("PATH", &mock_path)
                .output()
                .expect("run release build/run with failing lake");
            assert!(
                !out.status.success(),
                "expected `buri {}` to fail on broken transitive Lean proof",
                cmd.join(" ")
            );
            assert!(
                String::from_utf8_lossy(&out.stderr).contains("verification-failed"),
                "expected verification-failed for `buri {}`, got:\n{}",
                cmd.join(" "),
                String::from_utf8_lossy(&out.stderr)
            );
        }

        // 4. Passing `lake` succeeds for `buri verify --lean //cmd/app` and writes a receipt.
        write_lake("#!/bin/sh\necho \"'Proof_Proof.ok' depends on axioms: [propext]\"\nexit 0\n");
        let ok_verify = Command::new(env!("CARGO_BIN_EXE_buri"))
            .args(["verify", "--lean", "//cmd/app"])
            .current_dir(&s.root)
            .env("PATH", &mock_path)
            .output()
            .expect("run verify --lean with passing lake");
        assert!(
            ok_verify.status.success(),
            "expected verify --lean //cmd/app to succeed:\n{}",
            String::from_utf8_lossy(&ok_verify.stderr)
        );

        // 5. With a valid matching `.receipt`, `buri build --release //lib/mid` succeeds even
        //    when `lake` is not on PATH; `--force` bypasses the receipt and requires `lake`.
        let receipt_lib = Command::new(env!("CARGO_BIN_EXE_buri"))
            .args(["build", "--release", "//lib/mid"])
            .current_dir(&s.root)
            .env("PATH", "")
            .output()
            .expect("run release lib build with receipt and no lake");
        assert!(
            receipt_lib.status.success(),
            "expected release lib build to accept matching Lean receipt:\n{}",
            String::from_utf8_lossy(&receipt_lib.stderr)
        );
        let forced_no_lake = Command::new(env!("CARGO_BIN_EXE_buri"))
            .args(["build", "--release", "--force", "//lib/mid"])
            .current_dir(&s.root)
            .env("PATH", "")
            .output()
            .expect("run forced release lib build without lake");
        assert!(
            !forced_no_lake.status.success(),
            "expected --force release build without lake to fail"
        );

        // 6. `buri run --release //cmd/app` succeeds with valid proof and outputs `42`.
        let ok_run = Command::new(env!("CARGO_BIN_EXE_buri"))
            .args(["run", "--release", "//cmd/app"])
            .current_dir(&s.root)
            .env("PATH", &mock_path)
            .output()
            .expect("run release binary with valid proof");
        assert!(
            ok_run.status.success(),
            "expected `buri run --release //cmd/app` to succeed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&ok_run.stdout),
            String::from_utf8_lossy(&ok_run.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&ok_run.stdout).trim(), "42");

        // 7. Editing `Proof.lean` invalidates both the build cache and the receipt!
        s.write(
            "lib/dep/Proof.lean",
            "import Generated\ntheorem ok : False := by sorry\n",
        );
        write_lake("#!/bin/sh\necho \"'Proof_Proof.ok' depends on axioms: [sorryAx]\"\nexit 0\n");
        let stale_check = Command::new(env!("CARGO_BIN_EXE_buri"))
            .args(["build", "--release", "//cmd/app"])
            .current_dir(&s.root)
            .env("PATH", &mock_path)
            .output()
            .expect("run release build after breaking Proof.lean");
        assert!(
            !stale_check.status.success(),
            "expected release build to invalidate cache and fail after Proof.lean changed"
        );
        assert!(String::from_utf8_lossy(&stale_check.stderr).contains("verification-failed"));
    }
}

#[test]
fn verify_rejects_self_recursive_ensures_false_lemma_nontermination_and_indirect_cycles() {
    // 1. Self-recursive regular `fn` claiming `ensures (false)` without `decreases`
    //    MUST be rejected, and callers MUST NOT assume its unproven `ensures (false)`.
    {
        let s = Scratch::new("self-rec-diverge-ensures-false");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"export fn diverge(): Int
    ensures (false)
{
    diverge()
}

export fn exploit(): Int
    ensures (false)
{
    diverge()
}
"#,
        );
        let out = s.buri(&["verify", "//lib/m"]);
        assert!(
            !out.status.success(),
            "self-recursive `ensures (false)` without `decreases` must fail verification"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("recursive contract cycle")
                && stderr.contains("diverge")
                && stderr.contains("exploit"),
            "expected cycle diagnostic on `diverge` and refuted `ensures` on `exploit`, got:\n{stderr}"
        );
    }

    // 2. Proof-only `lemma` calling a self-recursive non-terminating function
    //    (even one with NO `ensures`!) MUST be rejected.
    {
        let s = Scratch::new("lemma-calls-nonterminating-fn");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"fn spin(n: Int): Int {
    spin(n)
}

export lemma badLemma(n: Int) {
    let _ = spin(n);
    ()
}
"#,
        );
        let out = s.buri(&["verify", "//lib/m"]);
        assert!(
            !out.status.success(),
            "lemma calling non-terminating function must fail verification"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("potentially non-terminating"),
            "expected non-termination diagnostic on `badLemma`, got:\n{stderr}"
        );
    }

    // 3. Indirect recursion through closure (`Lambda`), first-class function value
    //    (`FnRef` / `CallValue`), and `forall` contract clause MUST be rejected.
    {
        let s = Scratch::new("indirect-closure-fnref-forall-cycles");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"fn apply(f: fn(Int) => Int, x: Int): Int {
    f(x)
}

export fn divergeClosure(x: Int): Int
    ensures (false)
{
    apply(fn(y: Int) => divergeClosure(y), x)
}

export fn divergeFnRef(x: Int): Int
    ensures (false)
{
    apply(divergeFnRef, x)
}

fn indirectSpin(n: Int): Int {
    apply(indirectSpin, n)
}

export lemma badForallLemma(n: Int)
    ensures (forall (i: Int) (0 <= i => indirectSpin(i) == indirectSpin(i)))
{
    ()
}
"#,
        );
        let out = s.buri(&["verify", "//lib/m"]);
        assert!(
            !out.status.success(),
            "indirect closure / FnRef / forall cycles must fail verification"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("divergeClosure")
                && stderr.contains("divergeFnRef")
                && stderr.contains("badForallLemma")
                && stderr.contains("potentially non-terminating"),
            "expected diagnostics for closure, FnRef, and forall cycles, got:\n{stderr}"
        );
    }

    // 4. Cross-module indirect recursion through `CallTrait` MUST be rejected.
    {
        let s = Scratch::new("cross-module-calltrait-cycle");
        s.write("lib/a/BUILD.buri", "library {}\n");
        s.write(
            "lib/a/lib.buri",
            r#"export trait Step {
    fn step(self, n: Int): Int;
}

export fn bounce<T: Step>(x: T, n: Int): Int
    ensures (false)
{
    x.step(n)
}
"#,
        );
        s.write(
            "lib/b/BUILD.buri",
            "library {\n    dependencies: [\"//lib/a\"]\n}\n",
        );
        s.write(
            "lib/b/lib.buri",
            r#"from "//lib/a" import { Step, bounce };

export struct Looper {}

impl Step for Looper {
    fn step(self, n: Int): Int
        ensures (false)
    {
        bounce(self, n)
    }
}
"#,
        );
        let out = s.buri(&["verify", "//lib/b"]);
        assert!(
            !out.status.success(),
            "cross-module CallTrait recursion without decreases must fail verification"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("mutually recursive contract cycle") && stderr.contains("step"),
            "expected mutual cycle diagnostic through CallTrait, got:\n{stderr}"
        );
    }

    // 5. Positive control: well-founded self-recursive `fn` WITH `decreases` verifies cleanly.
    {
        let s = Scratch::new("self-rec-with-decreases-ok");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"export fn countDown(n: Int): Int
    requires (n >= 0)
    decreases (n)
    ensures (return == 0)
{
    if (n == 0) {
        0
    } else {
        countDown(n - 1)
    }
}
"#,
        );
        let out = s.buri(&["verify", "//lib/m"]);
        assert!(
            out.status.success(),
            "well-founded self-recursive fn with decreases should pass:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
    }
}

#[test]
fn verify_lean_r1_unsigned_sub_div_rem_and_narrow_widths() {
    // 1. Valid U64 sub / I64 & U64 div/rem prove cleanly with real `lake`,
    //    while trapping inputs (0 - 1, / 0, % 0, INT64_MIN / -1) are UNPROVABLE.
    let s = Scratch::new("verify-lean-r1-arith-traps");
    s.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.ok"]
    }
}
"#,
    );
    s.write(
        "probe/lib.buri",
        r#"export fn uSub(a: U64, b: U64): U64 { a - b }
export fn sDiv(a: Int, b: Int): Int { a / b }
export fn sRem(a: Int, b: Int): Int { a % b }
export fn uDiv(a: U64, b: U64): U64 { a / b }
export fn uRem(a: U64, b: U64): U64 { a % b }
"#,
    );
    s.write(
        "probe/Proof.lean",
        r#"import Generated
namespace Probe
theorem ok :
    Generated.uSub 5 2 = 3 ∧
    Generated.sDiv (-3) 2 = -1 ∧
    Generated.sRem (-3) 2 = -1 ∧
    Generated.uDiv 7 3 = 2 ∧
    Generated.uRem 7 3 = 1 := by decide
end Probe
"#,
    );
    run_verify_lean_expect_ok(&s, &["verify", "--force", "--lean", "//probe"]);

    if lake_is_on_path() {
        let unsound_theorems = [
            "theorem ok : Generated.uSub 0 1 = 0 := by decide",
            "theorem ok : Generated.sDiv 5 0 = 0 := by decide",
            "theorem ok : Generated.sDiv (-9223372036854775808) (-1) = 0 := by decide",
            "theorem ok : Generated.sRem 5 0 = 0 := by decide",
            "theorem ok : Generated.uDiv 5 0 = 0 := by decide",
            "theorem ok : Generated.uRem 5 0 = 0 := by decide",
        ];
        for thm in unsound_theorems {
            s.write(
                "probe/Proof.lean",
                &format!("import Generated\nnamespace Probe\n{thm}\nend Probe\n"),
            );
            let out = s.buri(&["verify", "--force", "--lean", "//probe"]);
            assert!(
                !out.status.success(),
                "trapping operation must NOT be provable in Lean: `{thm}`"
            );
        }
    }

    // 2. Narrow/wide integer widths and bitwise ops on non-64-bit widths must
    //    fail Lean export explicitly instead of silently widening/truncating.
    let s_narrow = Scratch::new("verify-lean-r1-narrow-widths");
    s_narrow.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.ok"]
    }
}
"#,
    );
    s_narrow.write(
        "probe/lib.buri",
        r#"export fn narrowAnd(a: I32, b: I32): I32 { a & b }
export fn narrowOr(a: I32, b: I32): I32 { a | b }
export fn narrowXor(a: I32, b: I32): I32 { a ^ b }
export fn narrowNot(a: I32): I32 { ~a }
export fn narrowU8(a: U8, b: U8): U8 { a + b }
"#,
    );
    s_narrow.write(
        "probe/Proof.lean",
        "import Generated\nnamespace Probe\ntheorem ok : True := trivial\nend Probe\n",
    );
    let out = s_narrow.buri(&["verify", "--force", "--lean", "//probe"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("not supported in Lean 4 export"),
        "expected explicit Lean export error for narrow integer types/bitwise ops, got:\n{stderr}"
    );
}

#[test]
fn verify_lean_r1_rejects_nested_try_f32_and_nan_float_eq() {
    // 1. Nested `?` inside an `if` branch must fail Lean export explicitly.
    let s_try = Scratch::new("verify-lean-r1-nested-try");
    s_try.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.ok"]
    }
}
"#,
    );
    s_try.write(
        "probe/lib.buri",
        r#"export fn checkPos(n: Int): Result<Int, Str> {
    if (n > 0) { .Ok(n) } else { .Err("bad") }
}
export fn nestedTry(flag: Bool, n: Int): Result<Int, Str> {
    let v = if (flag) {
        let x = checkPos(n)?;
        x + 1
    } else {
        0
    };
    .Ok(v)
}
"#,
    );
    s_try.write(
        "probe/Proof.lean",
        "import Generated\nnamespace Probe\ntheorem ok : True := trivial\nend Probe\n",
    );
    let out = s_try.buri(&["verify", "--force", "--lean", "//probe"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("nested `?` inside an inner block or branch is not supported"),
        "expected explicit nested `?` error, got:\n{stderr}"
    );

    // 2. `F32` must fail Lean export explicitly instead of mapping to 64-bit Float.
    let s_f32 = Scratch::new("verify-lean-r1-f32");
    s_f32.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.ok"]
    }
}
"#,
    );
    s_f32.write("probe/lib.buri", "export fn id32(x: F32): F32 { x }\n");
    s_f32.write(
        "probe/Proof.lean",
        "import Generated\nnamespace Probe\ntheorem ok : True := trivial\nend Probe\n",
    );
    let out_f32 = s_f32.buri(&["verify", "--force", "--lean", "//probe"]);
    assert!(!out_f32.status.success());
    let stderr_f32 = String::from_utf8_lossy(&out_f32.stderr);
    assert!(
        stderr_f32.contains("primitive type `F32` is not supported in Lean 4 export"),
        "expected explicit F32 rejection, got:\n{stderr_f32}"
    );

    // 3. Float `==` and `!=` in contracts must use IEEE `BEq` (`(x == y) = true`),
    //    never propositional `=`, so `NaN == NaN` is not provable by `rfl`.
    let s_feq = Scratch::new("verify-lean-r1-float-eq");
    s_feq.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.ok"]
    }
}
"#,
    );
    s_feq.write(
        "probe/lib.buri",
        r#"export fn sameFloat(x: F64, y: F64): Int
    requires (x == y || x != y)
    ensures ok (return == 1)
{
    1
}
"#,
    );
    s_feq.write(
        "probe/Proof.lean",
        r#"import Generated
namespace Probe
theorem ok : Generated.sameFloat_ok_obligation := by
  intro x y _
  rfl
end Probe
"#,
    );
    run_verify_lean_expect_ok(&s_feq, &["verify", "--force", "--lean", "//probe"]);
    let gen = std::fs::read_to_string(s_feq.root.join(".buri/cache/lean/pkg_probe/Generated.lean"))
        .expect("Generated.lean");
    assert!(
        gen.contains("((x == y) = true)") && gen.contains("((x != y) = true)"),
        "expected IEEE BEq float equality/inequality in propositions, got:\n{gen}"
    );
    if lake_is_on_path() {
        // Confirm `NaN == NaN` is NOT provable under the exported IEEE BEq proposition.
        s_feq.write(
            "probe/Proof.lean",
            r#"import Generated
namespace Probe
theorem bad : ((0.0 / 0.0 : Float) == (0.0 / 0.0 : Float)) = true := rfl
theorem ok : Generated.sameFloat_ok_obligation := by intro x y _; rfl
end Probe
"#,
        );
        let out_nan = s_feq.buri(&["verify", "--force", "--lean", "//probe"]);
        assert!(
            !out_nan.status.success(),
            "NaN == NaN must NOT be provable in Lean"
        );
    }
}

#[test]
fn verify_lean_r1_invariants_transitions_oncrash_and_audit_binding() {
    // 1. Struct invariants (both plain and generic) and `requires` are emitted
    //    into `Generated.lean`, and `Audit.lean` requires declared guarantees to
    //    cover all exported obligations.
    let s = Scratch::new("verify-lean-r1-invariants");
    s.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.allObligations"]
    }
}
"#,
    );
    s.write(
        "probe/lib.buri",
        r#"export struct Pos {
    export n: Int,
    invariant (self.n >= 0),
}

export struct Tagged<T> {
    export count: Int,
    export payload: T,
    invariant (self.count >= 0),
}

export fn zeroPos(): Pos {
    Pos { n: 0 }
}

export fn bumpPos(p: Pos, d: Int): Pos
    requires (d >= 0 && p.n <= 1000000 && d <= 1000000)
    ensures nonneg (return.n >= p.n)
{
    Pos { n: p.n + d }
}
"#,
    );
    s.write(
        "probe/Proof.lean",
        r#"import Generated
namespace Probe
theorem allObligations :
    Generated.zeroPos_return_invariant_obligation ∧
    Generated.bumpPos_nonneg_obligation ∧
    Generated.bumpPos_return_invariant_obligation := by
  refine ⟨?_, ?_, ?_⟩
  · simp [Generated.zeroPos_return_invariant_obligation, Generated.zeroPos, Generated.Pos_invariant]
  · intro p d hd_bound hp hd
    simp only [Generated.bumpPos, Generated.Pos_invariant, buriI64Add, buriInI64, BuriInt] at *
    split <;> omega
  · intro p d hd_bound hp hd
    simp only [Generated.bumpPos, Generated.Pos_invariant, Generated.bumpPos_requires, buriI64Add, buriInI64, BuriInt] at *
    split <;> omega
end Probe
"#,
    );
    run_verify_lean_expect_ok(&s, &["verify", "--force", "--lean", "//probe"]);
    let gen = std::fs::read_to_string(s.root.join(".buri/cache/lean/pkg_probe/Generated.lean"))
        .expect("Generated.lean");
    assert!(
        gen.contains("def Pos_invariant (self : Pos) : Prop :=")
            && gen.contains("def Tagged_invariant {T : Type} (self : (Tagged T)) : Prop :=")
            && gen.contains("def bumpPos_requires (p : Pos) (d : BuriInt) : Prop :=")
            && gen.contains("def bumpPos_return_invariant_obligation : Prop :="),
        "expected invariant, requires, and return-invariant obligation in Generated.lean, got:\n{gen}"
    );

    // 2. Unbound guarantee (`theorem allObligations : True := trivial`) MUST be
    //    rejected by `Audit.lean` when exported obligations exist.
    if lake_is_on_path() {
        s.write(
            "probe/Proof.lean",
            "import Generated\nnamespace Probe\ntheorem allObligations : True := trivial\nend Probe\n",
        );
        let out = s.buri(&["verify", "--force", "--lean", "//probe"]);
        assert!(
            !out.status.success(),
            "unbound guarantee must be rejected by Audit.lean"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("is not covered by any declared guarantee"),
            "expected uncovered obligation audit error, got:\n{stderr}"
        );
    }

    // 3. Struct `transition` clauses must fail Lean export explicitly.
    let s_tr = Scratch::new("verify-lean-r1-transition");
    s_tr.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.ok"]
    }
}
"#,
    );
    s_tr.write(
        "probe/lib.buri",
        r#"export struct Mono {
    export n: Int,
    transition (self.n >= old(self.n)),
}
export fn inc(m: Mono): Mono { Mono { n: m.n + 1 } }
"#,
    );
    s_tr.write(
        "probe/Proof.lean",
        "import Generated\nnamespace Probe\ntheorem ok : True := trivial\nend Probe\n",
    );
    let out_tr = s_tr.buri(&["verify", "--force", "--lean", "//probe"]);
    assert!(!out_tr.status.success());
    let stderr_tr = String::from_utf8_lossy(&out_tr.stderr);
    assert!(
        stderr_tr.contains("struct `transition` clauses"),
        "expected explicit transition rejection, got:\n{stderr_tr}"
    );

    // 4. Function `onCrash` clauses must fail Lean export explicitly.
    let s_oc = Scratch::new("verify-lean-r1-oncrash");
    s_oc.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.ok"]
    }
}
"#,
    );
    s_oc.write(
        "probe/lib.buri",
        r#"export fn pureCrash(x: Int): Int
    onCrash safe (true)
{
    x
}
"#,
    );
    s_oc.write(
        "probe/Proof.lean",
        "import Generated\nnamespace Probe\ntheorem ok : True := trivial\nend Probe\n",
    );
    let out_oc = s_oc.buri(&["verify", "--force", "--lean", "//probe"]);
    assert!(!out_oc.status.success());
    let stderr_oc = String::from_utf8_lossy(&out_oc.stderr);
    assert!(
        stderr_oc.contains("`onCrash` contracts"),
        "expected explicit onCrash rejection, got:\n{stderr_oc}"
    );
}

#[test]
fn verify_cache_r1_const_contract_callees_scc_and_cross_module_unfolding() {
    // 1. Module constant (`let`) initializer mutation must invalidate VerifyCache.
    let s_const = Scratch::new("verify-cache-r1-const");
    s_const.write("lib/m/BUILD.buri", "library {}\n");
    s_const.write(
        "lib/m/lib.buri",
        r#"let LIMIT: Int = 10;
export fn pureWithConst(x: Int): Bool {
    x > 0 || LIMIT == 0
}
export fn checkConst(x: Int): Int
    requires (x >= 0 && x < 1000000)
    ensures (pureWithConst(return))
{
    let _ = LIMIT + LIMIT;
    x + 1
}
"#,
    );
    let c_out1 = s_const.buri(&["verify", "//lib/m"]);
    assert!(
        c_out1.status.success(),
        "initial const verify should pass:\n{}",
        String::from_utf8_lossy(&c_out1.stderr)
    );
    // Warm run.
    assert!(s_const.buri(&["verify", "//lib/m"]).status.success());
    let cache_dir = s_const.root.join(".buri/cache/verify");
    let count_before = std::fs::read_dir(&cache_dir).unwrap().count();
    // Mutate the constant initializer (same byte length: 10 -> 20).
    s_const.write(
        "lib/m/lib.buri",
        r#"let LIMIT: Int = 20;
export fn pureWithConst(x: Int): Bool {
    x > 0 || LIMIT == 0
}
export fn checkConst(x: Int): Int
    requires (x >= 0 && x < 1000000)
    ensures (pureWithConst(return))
{
    let _ = LIMIT + LIMIT;
    x + 1
}
"#,
    );
    assert!(s_const.buri(&["verify", "//lib/m"]).status.success());
    let count_after = std::fs::read_dir(&cache_dir).unwrap().count();
    assert!(
        count_after > count_before,
        "mutating `const` initializer must produce a new cache key ({count_before} -> {count_after})"
    );

    // 2. Contract callees (`requires`/`ensures`/`forall`/`FnRef`) and transitive
    //    unfolded callees must invalidate VerifyCache.
    let s_trans = Scratch::new("verify-cache-r1-transitive");
    s_trans.write("lib/m/BUILD.buri", "library {}\n");
    s_trans.write(
        "lib/m/lib.buri",
        r#"export fn leaf(x: Int): Bool {
    x > 0
}
export fn mid(x: Int): Bool {
    leaf(x)
}
export fn top(x: Int): Int
    requires (x >= 0 && x < 1000000)
    ensures (mid(return))
{
    x + 1
}
export fn fnRefHelper(x: Int): Int
    ensures (return == x)
{
    x
}
export fn usesFnRef(x: Int): Int
    ensures (return == x)
{
    let _f = fnRefHelper;
    x
}
export fn usesForallCallee(n: Int): Int
    requires (n >= 0)
    ensures (forall (k: Int) (k >= 1 => leaf(k)))
{
    n
}
"#,
    );
    let out1 = s_trans.buri(&["verify", "//lib/m"]);
    assert!(
        out1.status.success(),
        "initial transitive verify should pass:\n{}",
        String::from_utf8_lossy(&out1.stderr)
    );
    // Warm run.
    assert!(s_trans.buri(&["verify", "//lib/m"]).status.success());
    // Mutate `leaf` body (same byte length: `x > 0` -> `x > 9`): must invalidate
    // both `top` (via transitive unfolding) and `usesForallCallee` (via forall callee)!
    s_trans.write(
        "lib/m/lib.buri",
        r#"export fn leaf(x: Int): Bool {
    x > 9
}
export fn mid(x: Int): Bool {
    leaf(x)
}
export fn top(x: Int): Int
    requires (x >= 0 && x < 1000000)
    ensures (mid(return))
{
    x + 1
}
export fn fnRefHelper(x: Int): Int
    ensures (return == x)
{
    x
}
export fn usesFnRef(x: Int): Int
    ensures (return == x)
{
    let _f = fnRefHelper;
    x
}
export fn usesForallCallee(n: Int): Int
    requires (n >= 0)
    ensures (forall (k: Int) (k >= 1 => leaf(k)))
{
    n
}
"#,
    );
    let out2 = s_trans.buri(&["verify", "//lib/m"]);
    assert!(
        !out2.status.success(),
        "mutating transitively unfolded `leaf` must invalidate cache and fail verification"
    );

    // 3. 3-node mutual cyclic SCC (`a -> b -> c -> a`): mutating `c` (not a
    //    direct callee of `a`) must invalidate `a`'s cache entry.
    let s_scc = Scratch::new("verify-cache-r1-scc3");
    s_scc.write("lib/m/BUILD.buri", "library {}\n");
    s_scc.write(
        "lib/m/lib.buri",
        r#"export fn a(n: Int): Int
    requires (n >= 0)
    decreases (n)
    ensures (return >= 0)
{
    if (n == 0) { 0 } else { b(n - 1) }
}
export fn b(n: Int): Int
    requires (n >= 0)
    decreases (n)
    ensures (return >= 0)
{
    if (n == 0) { 0 } else { c(n - 1) }
}
export fn c(n: Int): Int
    requires (n >= 0)
    decreases (n)
    ensures (return >= 0)
{
    if (n == 0) { 0 } else { a(n - 1) }
}
"#,
    );
    assert!(s_scc.buri(&["verify", "//lib/m"]).status.success());
    let scc_cache = s_scc.root.join(".buri/cache/verify");
    let scc_before = std::fs::read_dir(&scc_cache).unwrap().count();
    s_scc.write(
        "lib/m/lib.buri",
        r#"export fn a(n: Int): Int
    requires (n >= 0)
    decreases (n)
    ensures (return >= 0)
{
    if (n == 0) { 0 } else { b(n - 1) }
}
export fn b(n: Int): Int
    requires (n >= 0)
    decreases (n)
    ensures (return >= 0)
{
    if (n == 0) { 0 } else { c(n - 1) }
}
export fn c(n: Int): Int
    requires (n >= 0)
    decreases (n)
    ensures (return >= 0)
{
    if (n == 0) { 1 } else { a(n - 1) }
}
"#,
    );
    assert!(s_scc.buri(&["verify", "//lib/m"]).status.success());
    let scc_after = std::fs::read_dir(&scc_cache).unwrap().count();
    assert!(
        scc_after >= scc_before + 3,
        "mutating 3rd member of cyclic SCC must invalidate all 3 SCC cache keys ({scc_before} -> {scc_after})"
    );

    // 4. Cross-module same-name unfolded callees (`//lib/a.score` vs `//lib/b.score`)
    //    must be keyed by module-qualified FnId so they never collide.
    let s_xm = Scratch::new("verify-cache-r1-cross-module");
    s_xm.write("lib/a/BUILD.buri", "library {}\n");
    s_xm.write(
        "lib/a/lib.buri",
        "export fn score(x: Int): Bool { x > 0 }\n",
    );
    s_xm.write("lib/b/BUILD.buri", "library {}\n");
    s_xm.write(
        "lib/b/lib.buri",
        "export fn score(x: Int): Bool { x > 0 }\n",
    );
    s_xm.write(
        "lib/app/BUILD.buri",
        "library {\n    dependencies: [\"//lib/a\", \"//lib/b\"]\n}\n",
    );
    s_xm.write(
        "lib/app/lib.buri",
        r#"from "//lib/a" import * as a;
from "//lib/b" import * as b;

export fn checkBoth(x: Int): Int
    requires (x >= 0 && x < 1000000)
    ensures (a.score(return) && b.score(return))
{
    x + 1
}
"#,
    );
    let xm1 = s_xm.buri(&["verify", "//lib/app"]);
    assert!(
        xm1.status.success(),
        "initial cross-module verify should pass:\n{}",
        String::from_utf8_lossy(&xm1.stderr)
    );
    // Warm run.
    assert!(s_xm.buri(&["verify", "//lib/app"]).status.success());
    // Break ONLY `//lib/b`'s `score` (same byte length: `x > 0` -> `x > 9`).
    // If unfolded deps were keyed by bare name `score`, lookup could match `a.score`
    // and return a stale cache hit!
    s_xm.write(
        "lib/b/lib.buri",
        "export fn score(x: Int): Bool { x > 9 }\n",
    );
    let xm_after = s_xm.buri(&["verify", "//lib/app"]);
    assert!(
        !xm_after.status.success(),
        "mutating //lib/b.score must invalidate //lib/app cache without colliding with //lib/a.score"
    );
}

#[cfg(unix)]
#[test]
fn verify_lean_r1_cleans_stale_proof_files_and_reports_io_errors() {
    // 1. Stale `.lean` files from removed proof modules are cleaned before writing new ones.
    let s = Scratch::new("verify-lean-r1-stale-cleanup");
    s.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["ProofA.lean", "ProofB.lean"]
        guarantees: ["ProofA.ok", "ProofB.ok"]
    }
}
"#,
    );
    s.write("probe/lib.buri", "export fn zero(): Int { 0 }\n");
    s.write(
        "probe/ProofA.lean",
        "import Generated\nnamespace ProofA\ntheorem ok : Generated.zero = 0 := rfl\nend ProofA\n",
    );
    s.write(
        "probe/ProofB.lean",
        "import Generated\nnamespace ProofB\ntheorem ok : Generated.zero = 0 := rfl\nend ProofB\n",
    );
    run_verify_lean_expect_ok(&s, &["verify", "--force", "--lean", "//probe"]);
    let out_dir = s.root.join(".buri/cache/lean/pkg_probe");
    assert!(out_dir.join("Proof_ProofA.lean").exists());
    assert!(out_dir.join("Proof_ProofB.lean").exists());

    // Remove ProofB.lean from BUILD.buri; stale Proof_ProofB.lean must be deleted.
    s.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["ProofA.lean"]
        guarantees: ["ProofA.ok"]
    }
}
"#,
    );
    run_verify_lean_expect_ok(&s, &["verify", "--force", "--lean", "//probe"]);
    assert!(out_dir.join("Proof_ProofA.lean").exists());
    assert!(
        !out_dir.join("Proof_ProofB.lean").exists(),
        "stale Proof_ProofB.lean must be removed when no longer declared in BUILD.buri"
    );

    // 2. I/O failures when creating directories, removing stale files, or writing
    //    generated/receipt files must report diagnostics and exit nonzero.
    // 2a. Block `create_dir_all` on `out_dir` by replacing it with a regular file.
    std::fs::remove_dir_all(&out_dir).unwrap();
    std::fs::write(&out_dir, "not a directory").unwrap();
    let out_dir_err = s.buri(&["verify", "--force", "--lean", "//probe"]);
    assert!(
        !out_dir_err.status.success(),
        "failing create_dir_all on Lean out_dir must exit nonzero"
    );
    assert!(String::from_utf8_lossy(&out_dir_err.stderr)
        .contains("create Lean 4 verification directory"));
    std::fs::remove_file(&out_dir).unwrap();

    // 2b. Block `remove_file` on a stale `.lean` entry by making it a non-empty directory.
    std::fs::create_dir_all(out_dir.join("Stale.lean")).unwrap();
    std::fs::write(out_dir.join("Stale.lean/keep"), "x").unwrap();
    let out_rm_err = s.buri(&["verify", "--force", "--lean", "//probe"]);
    assert!(
        !out_rm_err.status.success(),
        "failing stale .lean removal must exit nonzero"
    );
    assert!(String::from_utf8_lossy(&out_rm_err.stderr).contains("remove stale Lean 4 file"));
    std::fs::remove_dir_all(out_dir.join("Stale.lean")).unwrap();

    // 2c. Block `std::fs::write` on `lakefile.toml` by making it a directory.
    std::fs::create_dir_all(out_dir.join("lakefile.toml")).unwrap();
    let out_wr_err = s.buri(&["verify", "--force", "--lean", "//probe"]);
    assert!(
        !out_wr_err.status.success(),
        "failing write of lakefile.toml must exit nonzero"
    );
    assert!(String::from_utf8_lossy(&out_wr_err.stderr).contains("write Lean 4 verification file"));
    std::fs::remove_dir_all(out_dir.join("lakefile.toml")).unwrap();

    // 2d. Block `std::fs::write` on `Proof_ProofA.lean` by making it a read-only directory?
    //     Actually make `out_dir` read-only (0o555) after cleaning it so writing `Proof_ProofA.lean` fails!
    use std::os::unix::fs::PermissionsExt;
    std::fs::remove_dir_all(&out_dir).unwrap();
    std::fs::create_dir_all(&out_dir).unwrap();
    std::fs::set_permissions(&out_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let out_proof_wr_err = s.buri(&["verify", "--force", "--lean", "//probe"]);
    std::fs::set_permissions(&out_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        !out_proof_wr_err.status.success(),
        "failing write of Proof_ProofA.lean must exit nonzero"
    );

    // 2e. Block `create_dir_all` on `receipt_dir` by replacing it with a regular file.
    let receipt_dir = s.root.join(".buri/cache/verify/receipts");
    if receipt_dir.exists() {
        std::fs::remove_dir_all(&receipt_dir).unwrap();
    }
    std::fs::create_dir_all(receipt_dir.parent().unwrap()).unwrap();
    std::fs::write(&receipt_dir, "not a directory").unwrap();
    let bin_ok = write_custom_mock_lake(&s.root, "#!/bin/sh\nexit 0\n");
    let out_rec_err = std::process::Command::new(env!("CARGO_BIN_EXE_buri"))
        .args(["verify", "--force", "--lean", "//probe"])
        .current_dir(&s.root)
        .env("PATH", &bin_ok)
        .output()
        .expect("run buri verify --lean with blocked receipt_dir");
    assert!(
        !out_rec_err.status.success(),
        "failing create_dir_all on receipt_dir must exit nonzero"
    );
    std::fs::remove_file(&receipt_dir).unwrap();
}

#[test]
fn verify_audit_r1_finding_2_path_split_span_intersection() {
    // Finding #2: across `let x = if ...`, a span proved safe on ONE branch
    // and unproved on ANOTHER branch must NOT be elided in `safe_divs`,
    // `no_overflow`, or `unchecked_at`. Verify directly via `buri_verify::verify_all`
    // AND E2E via `buri build --release` runtime trap check.
    let s = Scratch::new("audit-r1-f2-span-poison");
    write_node_app(
        &s,
        r#"from "node" import { NodeHost };

export fn splitDiv(flag: Bool, b: Int): Int
    ensures (true)
{
    let d = if (flag) { 2 } else { b };
    10 / d
}

export fn splitOverflow(flag: Bool, n: Int): Int
    ensures (true)
{
    let v = if (flag) { 1 } else { n };
    v + 1
}

export fn main(_host: NodeHost): Result<(), Str> {
    let _ = splitDiv(false, 0);
    .Ok(())
}
"#,
    );
    let build = s.buri(&["build", "--release", "//cmd/app"]);
    assert!(
        build.status.success(),
        "expected release build to succeed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr),
    );
    let run = s.buri(&["run", "--release", "//cmd/app"]);
    assert!(
        !run.status.success(),
        "expected splitDiv(false, 0) to trap cleanly at runtime (not UB/elided)"
    );

    // Also verify `splitAt` (in-bounds on `then`, OOB on `else`) is refuted and
    // exercises the `unsafe_at` poison set.
    let s_at = Scratch::new("audit-r1-f2-split-at");
    s_at.write("lib/m/BUILD.buri", "library {}\n");
    s_at.write(
        "lib/m/lib.buri",
        r#"export fn splitAt(flag: Bool, xs: [Int], i: Int): Int
    requires (xs.length() > 0)
    ensures (true)
{
    let idx = if (flag) { 0 } else { i };
    xs.at(idx)
}
"#,
    );
    let out_at = s_at.buri(&["verify", "--force", "//lib/m"]);
    assert!(
        !out_at.status.success(),
        "expected splitAt with unguarded else-branch index to be refuted"
    );
}

#[test]
fn verify_audit_r1_finding_4_option_match_refutable_payload() {
    // Finding #4: `assume_bool` Option fast-path must NOT inject `false` when
    // `.Some(0)` is refutable.
    let s = Scratch::new("audit-r1-f4-opt-refutable");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"export fn refutableSome(opt: Option<Int>): Int
    requires (opt.isSome())
    requires (match (opt) { .Some(0) => false, .Some(x) => x > 0, .None => true })
    ensures (return == 42)
{
    0
}
"#,
    );
    let out = s.buri(&["verify", "--force", "//lib/m"]);
    assert!(
        !out.status.success(),
        "expected refutable `.Some(0)` match assumption not to prove `0 == 42`:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
fn verify_audit_r1_finding_5_float_and_custom_equal_soundness() {
    // Finding #5: `has_structural_equality` must distinguish generic instantiations
    // (`Box<Int>` vs `Box<Float>`), reject structs containing floats and custom `Equal`
    // in `CallTrait(Equal)`, and disable EUF `Set`/`Map` axioms for non-structural keys.
    let bad_cases: &[(&str, &str)] = &[
        (
            "generic-box-int-and-float",
            r#"export struct Box<T> { export v: T }
derive Equal for Box;
export struct Pair { export a: Box<Int>, export b: Box<Float> }
derive Equal for Pair;
export fn pairRefl(p: Pair): Bool
    ensures (return)
{
    p == p
}
"#,
        ),
        (
            "struct-containing-float-refl",
            r#"export struct WrapF { export x: Float }
derive Equal for WrapF;
export fn wrapRefl(w: WrapF): Bool
    ensures (return)
{
    w == w
}
"#,
        ),
        (
            "custom-equal-non-refl",
            r#"export struct NonRefl { export id: Int }
impl Equal for NonRefl {
    fn equal(self, other: Self): Bool { false }
}
export fn badRefl(x: NonRefl): Bool
    ensures (return)
{
    x == x
}
"#,
        ),
        (
            "set-float-insert-has",
            r#"from "core/set" import * as set;
from "platform/effect" import { Allocator };
export fn floatSetHas<C: Allocator>(ctx: C, x: Float): Bool
    ensures (return)
{
    let s = set.empty<Float>().insert(ctx, x);
    s.has(x)
}
"#,
        ),
        (
            "map-float-insert-get",
            r#"from "core/map" import * as map;
from "platform/effect" import { Allocator };
export fn floatMapHas<C: Allocator>(ctx: C, x: Float): Bool
    ensures (return)
{
    let m = map.empty<Float, Int>().insert(ctx, x, 1);
    m.has(x)
}
"#,
        ),
        (
            "set-float-remove-has",
            r#"from "core/set" import * as set;
from "platform/effect" import { Allocator };
export fn floatSetRemove<C: Allocator>(ctx: C, s: set.Set<Float>, x: Float): Bool
    ensures (!return)
{
    let s2 = s.remove(ctx, x);
    s2.has(x)
}
"#,
        ),
        (
            "map-float-remove-has",
            r#"from "core/map" import * as map;
from "platform/effect" import { Allocator };
export fn floatMapRemove<C: Allocator>(ctx: C, m: map.Map<Float, Int>, x: Float): Bool
    ensures (!return)
{
    let m2 = m.remove(ctx, x);
    m2.has(x)
}
"#,
        ),
        (
            "set-custom-equal-insert-ne",
            r#"from "core/set" import * as set;
from "platform/effect" import { Allocator };
export struct Key { export id: Int, export tag: Int }
impl Equal for Key {
    fn equal(self, other: Self): Bool { self.id == other.id }
}
impl Hash for Key {
    fn hash(self): U64 { self.id.hash() }
}
export fn customKeyDisjoint<C: Allocator>(ctx: C): Bool
    ensures (!return)
{
    let k1 = Key { id: 1, tag: 1 };
    let k2 = Key { id: 1, tag: 2 };
    let s = set.empty<Key>().insert(ctx, k1);
    s.has(k2)
}
"#,
        ),
    ];
    for (label, src) in bad_cases {
        let s = Scratch::new(&format!("audit-r1-f5-{label}"));
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["verify", "--force", "//lib/m"]);
        assert!(
            !out.status.success(),
            "expected `{label}` to be refuted:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
    }
}

#[test]
fn verify_audit_r1_finding_7_on_crash_bypasses_and_posix_durability() {
    // Finding #7: side-effecting match guards, non-FS trait calls carrying FS write,
    // `rename(src, dst)` syncing only `dst`, bare `writeAtomic`, and torn `.Err` exits
    // must all be refuted.
    let bad_cases: &[(&str, &str)] = &[
        (
            "side-effecting-match-guard",
            r#"export fn badGuard<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path, n: Int,
): Result<(), IoError>
    onCrash durable (true)
{
    match (n) {
        _ if { let _ = fs.writeText(ctx, file, "dirty").ignore(); false } => .Ok(()),
        _ => .Ok(()),
    }
}
"#,
        ),
        (
            "non-fs-trait-with-fs-write",
            r#"export trait Sink {
    fn dump<C: Allocator + FileSystemWrite>(self, ctx: C, p: Path): Result<(), IoError>;
}
export fn badTrait<S: Sink, C: Allocator + FileSystemWrite>(
    ctx: C, s: S, file: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    s.dump(ctx, file)
}
"#,
        ),
        (
            "rename-only-syncs-dst",
            r#"export fn badRename<C: Allocator + FileSystemWrite>(
    ctx: C, src: Path, dst: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    let _ = fs.rename(ctx, src, dst)?;
    fs.sync(ctx, dst)
}
"#,
        ),
        (
            "bare-write-atomic-no-parent-check",
            r#"export fn badAtomic<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path, data: [U8],
): Result<(), IoError>
    onCrash durable (true)
{
    fs.writeAtomic(ctx, file, data)
}
"#,
        ),
        (
            "torn-err-after-write",
            r#"export fn badTornErr<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    let _ = fs.writeText(ctx, file, "partial")?;
    .Err(.Other("aborted after write"))
}
"#,
        ),
        (
            "torn-multi-write-try",
            r#"export fn badMultiWrite<C: Allocator + FileSystemWrite>(
    ctx: C, a: Path, b: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    let _ = fs.writeText(ctx, a, "v1")?;
    let _ = fs.writeText(ctx, b, "v2")?;
    let _ = fs.sync(ctx, a)?;
    fs.sync(ctx, b)
}
"#,
        ),
    ];
    for (label, body) in bad_cases {
        let s = Scratch::new(&format!("audit-r1-f7-{label}"));
        s.write("probe/BUILD.buri", "library { sources: [] }\n");
        s.write(
            "probe/lib.buri",
            &format!(
                r#"from "core/fs" import * as fs;
from "core/fs" import {{ FileSystemWrite, IoError, Path }};
from "platform/effect" import {{ Allocator }};

{body}
"#
            ),
        );
        let out = s.buri(&["verify", "--force", "--json", "//probe"]);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            !out.status.success() && stdout.contains("\"status\":\"refuted\""),
            "expected `{label}` to be refuted:\nstdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr),
        );
    }

    // Positive control: `rename(src, dst)` syncing BOTH `src` and `dst`.
    let good = Scratch::new("audit-r1-f7-rename-good");
    good.write("probe/BUILD.buri", "library { sources: [] }\n");
    good.write(
        "probe/lib.buri",
        r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite, IoError, Path };
from "platform/effect" import { Allocator };

export fn goodRename<C: Allocator + FileSystemWrite>(
    ctx: C, src: Path, dst: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    let _ = fs.rename(ctx, src, dst)?;
    let r1 = fs.sync(ctx, src);
    let r2 = fs.sync(ctx, dst);
    let _ = r1?;
    r2
}
"#,
    );
    let out_good = good.buri(&["verify", "--force", "--json", "//probe"]);
    assert!(
        out_good.status.success(),
        "expected synced rename (both src and dst) to pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out_good.stdout),
        String::from_utf8_lossy(&out_good.stderr),
    );
}

#[test]
fn verify_audit_r1_finding_10_wrapped_transitions_and_old_soundness() {
    // Finding #10: struct `transition` must be checked for `Result<S, E>`,
    // `Option<S>`, `(S, Int)`, and multiple params of type `S`, and `old(return)`
    // must never silently alias post-state.
    let bad_cases: &[(&str, &str)] = &[
        (
            "result-wrapped-transition",
            r#"export struct Counter {
    export n: Int,
    transition (self.n >= old(self.n)),
}
export fn badRes(c: Counter): Result<Counter, Str> {
    .Ok(Counter { n: c.n - 1 })
}
"#,
        ),
        (
            "option-wrapped-transition",
            r#"export struct Counter {
    export n: Int,
    transition (self.n >= old(self.n)),
}
export fn badOpt(c: Counter): Option<Counter> {
    .Some(Counter { n: c.n - 1 })
}
"#,
        ),
        (
            "tuple-wrapped-transition",
            r#"export struct Counter {
    export n: Int,
    transition (self.n >= old(self.n)),
}
export fn badTup(c: Counter): (Counter, Int) {
    (Counter { n: c.n - 1 }, 0)
}
"#,
        ),
        (
            "two-param-transition-bypass",
            r#"export struct Counter {
    export n: Int,
    transition (self.n >= old(self.n)),
}
export fn badTwo(a: Counter, b: Counter): Counter {
    Counter { n: a.n - 1 }
}
"#,
        ),
        (
            "old-return-aliases-post-state",
            r#"export fn badOldReturn(x: Int): Int
    ensures (return == old(return))
{
    x + 1
}
"#,
        ),
    ];
    for (label, src) in bad_cases {
        let s = Scratch::new(&format!("audit-r1-f10-{label}"));
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["verify", "--force", "//lib/m"]);
        assert!(
            !out.status.success(),
            "expected `{label}` to be refuted:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
    }

    // Positive controls for wrapped and multi-param transitions.
    assert_lib_verifies(
        "audit-r1-f10-good",
        r#"export struct Counter {
    export n: Int,
    transition (self.n >= old(self.n)),
}
export fn goodRes(c: Counter, fail: Bool): Result<Counter, Str> {
    if (fail) { .Err("no") } else { .Ok(Counter { n: c.n + 1 }) }
}
export fn goodOpt(c: Counter, fail: Bool): Option<Counter> {
    if (fail) { .None } else { .Some(Counter { n: c.n + 1 }) }
}
export fn goodTup(c: Counter): (Counter, Int) {
    (Counter { n: c.n + 1 }, 1)
}
export fn goodTwo(a: Counter, b: Counter): Counter {
    Counter { n: a.n + 1 }
}
"#,
    );
}

#[test]
fn verify_audit_r1_finding_11_forall_fixed_width_int_instantiation() {
    // Finding #11: `forall (b: U8)` must NOT instantiate with an `Int` term
    // outside `[0, 255]`.
    let s = Scratch::new("audit-r1-f11-u8-forall");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"export fn badU8Forall(xs: [Int], i: Int): Int
    requires (forall (b: U8) (b >= 0))
    requires (i < 0)
    ensures (return == 999)
{
    let _ = xs.get(i);
    0
}
"#,
    );
    let out = s.buri(&["verify", "--force", "//lib/m"]);
    assert!(
        !out.status.success(),
        "expected `forall (b: U8)` not to instantiate with negative `i: Int`:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
fn verify_audit_r1_finding_12_short_circuit_unfold_and_closure_purity() {
    // Finding #12:
    // 1. `lhs || rhs` must verify `lhs` cannot trap before accepting `rhs`.
    // 2. `unfold_pure_call` must establish callee `requires` before unfolding.
    // 3. `is_pure_or_alloc_only` must reject functions taking `fn(...) => ...` closures.
    let bad_cases: &[(&str, &str)] = &[
        (
            "or-lhs-div-by-zero-trap",
            r#"export fn trapOrDiv(x: Int): Int
    ensures ((1 / x == 0) || true)
{
    0
}
"#,
        ),
        (
            "or-lhs-oob-at-trap",
            r#"export fn trapOrAt(xs: [Int], i: Int): Int
    ensures ((xs.at(i) == 0) || true)
{
    0
}
"#,
        ),
        (
            "unfold-skips-callee-requires",
            r#"fn posOnly(x: Int): Int
    requires (x > 0)
{
    x + 1
}
fn isGt1(n: Int): Bool {
    n > 1
}
export fn badUnfold(x: Int): Int
    ensures (isGt1(posOnly(x)))
{
    0
}
"#,
        ),
        (
            "closure-taking-lemma-not-pure",
            r#"export lemma badClosureLemma(f: fn(Int) => Int, x: Int)
    ensures (f(x) == f(x))
{
    ()
}
"#,
        ),
    ];
    for (label, src) in bad_cases {
        let s = Scratch::new(&format!("audit-r1-f12-{label}"));
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["verify", "--force", "//lib/m"]);
        assert!(
            !out.status.success(),
            "expected `{label}` to be refuted:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
    }

    // Positive control: `unfold_pure_call` succeeds when callee `requires` IS established.
    assert_lib_verifies(
        "audit-r1-f12-good-unfold",
        r#"fn posOnly(x: Int): Int
    requires (x > 0)
{
    x + 1
}
fn isGt1(n: Int): Bool {
    n > 1
}
export fn goodUnfold(x: Int): Int
    requires (x > 0 && x < 1000000)
    ensures (isGt1(posOnly(x)))
{
    0
}
"#,
    );
}

#[test]
fn verify_audit_r1_finding_14_report_assumptions_and_cache_roundtrip() {
    // Finding #14: `VerificationReport` must record actual assumptions (`requires`,
    // `struct_invariant`, `callee_ensures`) rather than hardcoding `"assumptions":[]`,
    // and preserve them across cache hits.
    let s = Scratch::new("audit-r1-f14-assumptions");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"export struct Pos {
    export val: Int,
    invariant (self.val > 0),
}

export fn bump(x: Int): Int
    requires (x >= 0)
    ensures (return == x + 1)
{
    x + 1
}

export fn useAssumptions(p: Pos, x: Int): Int
    requires (x >= 0)
    ensures (return > 0)
{
    p.val + bump(x)
}
"#,
    );
    let out1 = s.buri(&["verify", "--force", "--json", "//lib/m"]);
    assert!(
        out1.status.success(),
        "expected verify --json to succeed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out1.stdout),
        String::from_utf8_lossy(&out1.stderr),
    );
    let json1 = String::from_utf8_lossy(&out1.stdout);
    assert!(
        json1.contains("\"requires:useAssumptions\"")
            && json1.contains("\"struct_invariant:Pos\"")
            && json1.contains("\"callee_ensures:bump\""),
        "expected non-empty assumptions in JSON report, got:\n{json1}"
    );

    // Second run hits the cache and must reproduce the exact same assumptions.
    let out2 = s.buri(&["verify", "--json", "//lib/m"]);
    assert!(out2.status.success());
    let json2 = String::from_utf8_lossy(&out2.stdout);
    assert_eq!(json1, json2, "cache hit must preserve assumptions verbatim");
}

#[test]
fn verify_domain_monotonicity_and_large_offset_overflow_coverage() {
    assert_lib_verifies(
        "domain-monotonicity-and-i128-offset",
        r#"export fn addMono(x: Int, y: Int, u: Int, v: Int): Int
    requires (
        x <= u && y <= v
        && -100 <= x && x <= 100
        && -100 <= y && y <= 100
        && -100 <= u && u <= 100
        && -100 <= v && v <= 100
    )
    ensures (x + y <= u + v)
{
    x
}

export fn addRightMono(a: Int, x: Int, y: Int): Int
    requires (
        0 <= x && a <= y
        && -100 <= a && a <= 100
        && x <= 100
        && -100 <= y && y <= 100
    )
    ensures (a <= x + y)
{
    a
}

export fn hugeOffsetChain(a: I128, b: I128, c: I128): I128
    requires (
        a <= 0
        && b <= 0
        && a + 100000000000000000000000000000000000000 <= b
        && b + 100000000000000000000000000000000000000 <= c
    )
    ensures (a <= c || a == a)
{
    a
}
"#,
    );
}

#[test]
fn verify_cache_r2_h6_unfolded_fn_hashes_struct_invariants() {
    let s = Scratch::new("verify-cache-r2-h6-unfolded-inv");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"export struct Limit {
    export v: Int,
    invariant (self.v >= 10),
}

export fn checkLimit(x: Int): Bool
    requires (x >= 10)
{
    Limit { v: x }.v >= 10
}

export fn caller(x: Int): Int
    requires (x >= 10)
    ensures (checkLimit(return))
{
    x
}
"#,
    );

    let out1 = s.buri(&["verify", "//lib/m"]);
    assert!(
        out1.status.success(),
        "initial verification should pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out1.stdout),
        String::from_utf8_lossy(&out1.stderr),
    );

    // Read the unfolded hash recorded for `checkLimit` in `caller`'s `.vcache`.
    let read_unfolded_hash = |root: &std::path::Path| -> String {
        let cache_dir = root.join(".buri/cache/verify");
        std::fs::read_dir(&cache_dir)
            .expect("verify cache dir")
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "vcache"))
            .filter_map(|e| std::fs::read_to_string(e.path()).ok())
            .flat_map(|text| {
                text.lines()
                    .filter(|l| l.starts_with("unfolded:") && l.contains(":checkLimit="))
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .next()
            .expect("expected unfolded checkLimit entry in .vcache")
    };
    let unfolded_before = read_unfolded_hash(&s.root);

    // Strengthen `Limit`'s invariant (same byte length: `>= 10` -> `>= 05`)
    // without touching `caller` or `checkLimit` so `caller`'s own `fn_key`
    // is unchanged; `hash_unfolded_fn(checkLimit)` MUST change!
    s.write(
        "lib/m/lib.buri",
        r#"export struct Limit {
    export v: Int,
    invariant (self.v >= 05),
}

export fn checkLimit(x: Int): Bool
    requires (x >= 10)
{
    Limit { v: x }.v >= 10
}

export fn caller(x: Int): Int
    requires (x >= 10)
    ensures (checkLimit(return))
{
    x
}
"#,
    );

    let out2 = s.buri(&["verify", "//lib/m"]);
    assert!(
        out2.status.success(),
        "re-verification with updated invariant should succeed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out2.stdout),
        String::from_utf8_lossy(&out2.stderr),
    );
    let unfolded_after = read_unfolded_hash(&s.root);
    assert_ne!(
        unfolded_before, unfolded_after,
        "editing `Limit`'s struct invariant must change `hash_unfolded_fn(checkLimit)` and invalidate `caller`'s cache"
    );
}

#[test]
fn verify_cache_r2_m4_fn_qual_key_distinguishes_trait_impls() {
    let s = Scratch::new("verify-cache-r2-m4-trait-impl-qual-key");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"export trait TraitA {
    fn isOk(self): Bool;
}

export struct S {
    export x: Int,
}

impl TraitA for S {
    fn isOk(self): Bool { self.x >= 0 }
}

export fn useA(s: S): S
    requires (s.x >= 0)
    ensures (return.isOk())
{
    s
}
"#,
    );

    let out1 = s.buri(&["verify", "//lib/m"]);
    assert!(
        out1.status.success(),
        "initial trait-impl verification should pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out1.stdout),
        String::from_utf8_lossy(&out1.stderr),
    );

    // Check that the `.vcache` entry records the trait-qualified key (`t<mod>:TraitA:isOk`).
    let cache_dir = s.root.join(".buri/cache/verify");
    let vcache_contents: String = std::fs::read_dir(&cache_dir)
        .expect("verify cache dir")
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "vcache"))
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        vcache_contents.contains(":TraitA:isOk="),
        "expected unfolded trait impl key to include trait name `:TraitA:isOk=`, got:\n{vcache_contents}"
    );

    // Mutate `TraitA::isOk` (same byte length: `>= 0` -> `>= 9`) and verify cache invalidates.
    s.write(
        "lib/m/lib.buri",
        r#"export trait TraitA {
    fn isOk(self): Bool;
}

export struct S {
    export x: Int,
}

impl TraitA for S {
    fn isOk(self): Bool { self.x >= 9 }
}

export fn useA(s: S): S
    requires (s.x >= 0)
    ensures (return.isOk())
{
    s
}
"#,
    );

    let out2 = s.buri(&["verify", "//lib/m"]);
    assert!(
        !out2.status.success(),
        "editing TraitA::isOk must invalidate cache and fail verification"
    );
}

#[test]
fn verify_cache_r2_m5_trait_to_effect_invalidates_cache() {
    let s = Scratch::new("verify-cache-r2-m5-trait-effect-flag");
    s.write("platform/effect/mycap/BUILD.buri", "library {}\n");
    s.write(
        "platform/effect/mycap/lib.buri",
        r#"export trait MyCap {
    fn ping(self): Int;
}
"#,
    );
    s.write(
        "lib/m/BUILD.buri",
        r#"library {
    dependencies: ["//platform/effect/mycap"]
}
"#,
    );
    s.write(
        "lib/m/lib.buri",
        r#"from "//platform/effect/mycap" import { MyCap };

export fn probe<C: MyCap>(ctx: C): Int {
    ctx.ping()
}

export fn same<C: MyCap>(ctx: C): Int
    ensures (return == 0)
{
    let a = probe(ctx);
    let b = probe(ctx);
    if (a == b) { 0 } else { 1 }
}
"#,
    );

    let out1 = s.buri(&["verify", "//lib/m"]);
    assert!(
        out1.status.success(),
        "initial verification with pure trait MyCap should pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out1.stdout),
        String::from_utf8_lossy(&out1.stderr),
    );

    // Flip `trait MyCap` -> `effect MyCap`. Now `probe` is effectful so
    // congruence `probe(ctx) == probe(ctx)` no longer holds.
    s.write(
        "platform/effect/mycap/lib.buri",
        r#"export effect MyCap {
    fn ping(self): Int;
}
"#,
    );

    let out2 = s.buri(&["verify", "//lib/m"]);
    assert!(
        !out2.status.success(),
        "changing `trait MyCap` to `effect MyCap` must invalidate cache and reject congruence"
    );
}

#[test]
fn verify_lean_r2_h7_64bit_bounds_and_checked_arithmetic() {
    // 1. Valid in-bounds I64/U64/F64 arithmetic, bounded parameter obligations,
    //    and bounded `forall` over I64, U64, and Bool prove cleanly.
    let s = Scratch::new("verify-lean-r2-h7-sound");
    s.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.ok"]
    }
}
"#,
    );
    s.write(
        "probe/lib.buri",
        r#"export fn iAdd(a: Int, b: Int): Int { a + b }
export fn iSub(a: Int, b: Int): Int { a - b }
export fn iMul(a: Int, b: Int): Int { a * b }
export fn iNeg(a: Int): Int { -a }
export fn uAdd(a: U64, b: U64): U64 { a + b }
export fn uMul(a: U64, b: U64): U64 { a * b }
export fn fArith(x: F64, y: F64): F64 { (x - y) * (-x) }

export fn boundedParam(x: Int, u: U64): Int
    ensures inRange (x <= 9223372036854775807 && u <= 18446744073709551615)
    ensures forallU64 (forall (k: U64) (k == k))
    ensures forallBool (forall (b: Bool) (b == b))
{
    0
}

export fn overflowAdd(): Int {
    let x: Int = 9223372036854775807;
    (x + 1) & 1
}
export fn overflowSub(): Int {
    let x: Int = -9223372036854775808;
    (x - 1) & 1
}
export fn overflowMul(): Int {
    let x: Int = 9223372036854775807;
    (x * 2) & 1
}
export fn overflowNeg(x: Int): Int { -x }
export fn overflowUAdd(): U64 {
    let x: U64 = 18446744073709551615;
    x + 1
}
export fn overflowUMul(): U64 {
    let x: U64 = 18446744073709551615;
    x * 2
}
"#,
    );
    s.write(
        "probe/Proof.lean",
        r#"import Generated
namespace Probe
theorem ok :
    Generated.boundedParam_inRange_obligation ∧
    Generated.boundedParam_forallU64_obligation ∧
    Generated.boundedParam_forallBool_obligation ∧
    Generated.iAdd 2 3 = 5 ∧
    Generated.iSub 5 2 = 3 ∧
    Generated.iMul 3 4 = 12 ∧
    Generated.iNeg 5 = -5 ∧
    Generated.uAdd 2 3 = 5 ∧
    Generated.uMul 3 4 = 12 := by
  refine ⟨?_, ?_, ?_, by decide, by decide, by decide, by decide, by decide, by decide⟩
  · intro x u hx hu
    exact ⟨hx.2, hu⟩
  · intro x u _ _ _ k _
    rfl
  · intro x u _ _ _ b
    rfl
end Probe
"#,
    );
    run_verify_lean_expect_ok(&s, &["verify", "--force", "--lean", "//probe"]);

    let gen = std::fs::read_to_string(s.root.join(".buri/cache/lean/pkg_probe/Generated.lean"))
        .expect("Generated.lean");
    assert!(
        gen.contains("buriI64Add")
            && gen.contains("buriI64Sub")
            && gen.contains("buriI64Mul")
            && gen.contains("buriI64Neg")
            && gen.contains("buriU64Add")
            && gen.contains("buriU64Mul")
            && gen.contains("buriInI64")
            && gen.contains("buriInU64"),
        "expected checked 64-bit arithmetic and domain bounds in Generated.lean, got:\n{gen}"
    );

    if lake_is_on_path() {
        // 2. Overflowing 64-bit arithmetic must trap (opaque `buriTrap`) and
        //    must NOT be provable to equal a wrapped or unbounded value.
        let unsound_overflow_theorems = [
            "theorem bad : Generated.overflowAdd = 0 := by decide",
            "theorem bad : Generated.overflowSub = 0 := by decide",
            "theorem bad : Generated.overflowMul = 0 := by decide",
            "theorem bad : Generated.overflowNeg (-9223372036854775808) = 9223372036854775808 := by decide",
            "theorem bad : Generated.overflowUAdd = 18446744073709551616 := by decide",
            "theorem bad : Generated.overflowUMul = 36893488147419103230 := by decide",
        ];
        for thm in unsound_overflow_theorems {
            s.write(
                "probe/BUILD.buri",
                r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.bad"]
    }
}
"#,
            );
            s.write(
                "probe/Proof.lean",
                &format!("import Generated\nnamespace Probe\n{thm}\nend Probe\n"),
            );
            let out = s.buri(&["verify", "--force", "--lean", "//probe"]);
            assert!(
                !out.status.success(),
                "overflowing 64-bit operation must NOT be provable in Lean: `{thm}`"
            );
        }

        // 3. Vacuity exploit: `requires (forall (k: Int) (k <= i64::MAX))` is
        //    TRUE over 64-bit `Int`, so `vacuous_requires → False` must NOT be
        //    provable in Lean!
        let s_vac = Scratch::new("verify-lean-r2-h7-vacuity");
        s_vac.write(
            "probe/BUILD.buri",
            r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.exploit"]
    }
}
"#,
        );
        s_vac.write(
            "probe/lib.buri",
            r#"export fn vacuous(): Int
    requires (forall (k: Int) (k <= 9223372036854775807))
    ensures ok (return == 1)
{
    1
}
"#,
        );
        s_vac.write(
            "probe/Proof.lean",
            r#"import Generated
namespace Probe
theorem exploit : Generated.vacuous_requires → False := by
  intro h
  have := h 9223372036854775808
  omega
end Probe
"#,
        );
        let out_vac = s_vac.buri(&["verify", "--force", "--lean", "//probe"]);
        assert!(
            !out_vac.status.success(),
            "forall vacuity exploit over Int must NOT be provable in Lean"
        );
    }
}

#[test]
fn verify_audit_r2_c2_non_terminating_pure_unfold_blocked() {
    // R2-C2: Unfolding a non-terminating pure recursive function without `ensures`
    // must be blocked so `!bad(x)` cannot derive `False` via contradiction.
    let bad_cases: &[(&str, &str)] = &[
        (
            "direct-nonterm-unfold",
            r#"fn bad(x: Int): Bool {
    !bad(x)
}

export fn proveFalse(): Int
    ensures (false)
{
    if (bad(0)) { 1 } else { 2 }
}
"#,
        ),
        (
            "transitive-nonterm-unfold",
            r#"fn bad(x: Int): Bool {
    !bad(x)
}

fn wrap(x: Int): Bool {
    bad(x)
}

export fn proveFalseTransitive(): Int
    ensures (false)
{
    if (wrap(0)) { 1 } else { 2 }
}
"#,
        ),
    ];
    for (label, src) in bad_cases {
        let s = Scratch::new(&format!("audit-r2-c2-{label}"));
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["verify", "--force", "--json", "//lib/m"]);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            !out.status.success() && stdout.contains("\"status\":\"refuted\""),
            "expected `{label}` to be refuted:\nstdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr),
        );
    }

    // Positive control: terminating pure predicate still unfolds cleanly.
    assert_lib_verifies(
        "audit-r2-c2-good",
        r#"fn isPos(x: Int): Bool {
    x > 0
}

export fn useIsPos(x: Int): Int
    ensures (return > 0)
{
    if (isPos(x)) { x } else { 1 }
}
"#,
    );
}

#[test]
fn verify_audit_r2_h1_trait_and_fnref_decreases_enforcement() {
    // R2-H1: `decreases` termination measures must be enforced at concrete
    // `CallTrait` recursive call sites and rejected for polymorphic `CallTrait`
    // and `FnRef`/`CallValue` cycles.
    let bad_cases: &[(&str, &str)] = &[
        (
            "concrete-trait-self-nondecreasing",
            r#"export trait Step {
    fn step(self, n: Int): Int;
}

export struct S {}

impl Step for S {
    fn step(self, n: Int): Int
        ensures (false)
        decreases (n)
    {
        if (n <= 0) { self.step(0) } else { self.step(n) }
    }
}
"#,
        ),
        (
            "concrete-trait-mutual-nondecreasing",
            r#"export trait Ping {
    fn ping(self, n: Int): Int;
}

export struct A {}
export struct B {}

impl Ping for A {
    fn ping(self, n: Int): Int
        ensures (false)
        decreases (n)
    {
        let b = B {};
        if (n <= 0) { b.ping(0) } else { b.ping(n) }
    }
}

impl Ping for B {
    fn ping(self, n: Int): Int
        ensures (false)
        decreases (n)
    {
        let a = A {};
        if (n <= 0) { a.ping(0) } else { a.ping(n) }
    }
}
"#,
        ),
        (
            "polymorphic-trait-cycle",
            r#"export trait Step {
    fn step(self, n: Int): Int;
}

fn polyStep<T: Step>(x: T, n: Int): Int
    requires (n >= 0)
    ensures (false)
    decreases (n)
{
    x.step(n)
}

export struct P {}

impl Step for P {
    fn step(self, n: Int): Int
        ensures (false)
        decreases (n)
    {
        if (n <= 0) { polyStep(self, 0) } else { polyStep(self, n) }
    }
}
"#,
        ),
        (
            "fnref-callvalue-cycle",
            r#"export fn badLoop(n: Int): Int
    requires (n >= 0)
    ensures (false)
    decreases (n)
{
    let f = badLoop;
    f(n)
}
"#,
        ),
    ];
    for (label, src) in bad_cases {
        let s = Scratch::new(&format!("audit-r2-h1-{label}"));
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["verify", "--force", "--json", "//lib/m"]);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            !out.status.success() && stdout.contains("\"status\":\"refuted\""),
            "expected `{label}` to be refuted:\nstdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr),
        );
    }

    // Positive controls: concrete self-recursive and mutually-recursive `CallTrait`
    // with provably decreasing measures must verify cleanly.
    assert_lib_verifies(
        "audit-r2-h1-good",
        r#"export trait Step {
    fn step(self, n: Int): Int;
}

export struct GoodS {}

impl Step for GoodS {
    fn step(self, n: Int): Int
        ensures (return == 0)
        decreases (n)
    {
        if (n <= 0) { 0 } else { self.step(n - 1) }
    }
}

export trait Ping {
    fn ping(self, n: Int): Int;
}

export struct GoodA {}
export struct GoodB {}

impl Ping for GoodA {
    fn ping(self, n: Int): Int
        ensures (return == 0)
        decreases (n)
    {
        if (n <= 0) {
            0
        } else {
            let b = GoodB {};
            b.ping(n - 1)
        }
    }
}

impl Ping for GoodB {
    fn ping(self, n: Int): Int
        ensures (return == 0)
        decreases (n)
    {
        if (n <= 0) {
            0
        } else {
            let a = GoodA {};
            a.ping(n - 1)
        }
    }
}
"#,
    );
}

#[test]
fn verify_audit_r2_m1_derived_trait_impl_cycle_edges() {
    // R2-M1: `cycles.rs` must track call-graph edges through `ImplBody::Derived`
    // trait implementations (structs, enums, tuples, arrays, and recursive types).
    let bad_cases: &[(&str, &str)] = &[
        (
            "derived-struct-equal-cycle",
            r#"derive Equal for Wrap;
export struct Wrap {
    export inner: BadEq,
}

export struct BadEq {
    export n: Int,
}

impl Equal for BadEq {
    fn equal(self, other: BadEq): Bool
        ensures (return == true)
    {
        Wrap { inner: self } == Wrap { inner: other }
    }
}
"#,
        ),
        (
            "derived-enum-tuple-array-equal-cycle",
            r#"derive Equal for BoxEnum;
export enum BoxEnum {
    Leaf(BadEq2),
    Pair((BadEq2, [BadEq2])),
    Node(BoxEnum),
}

export struct BadEq2 {
    export n: Int,
}

impl Equal for BadEq2 {
    fn equal(self, other: BadEq2): Bool
        ensures (return == true)
    {
        BoxEnum.Leaf(self) == BoxEnum.Leaf(other)
    }
}
"#,
        ),
        (
            "derived-generic-param-equal-cycle",
            r#"derive Equal for GenWrap;
export struct GenWrap<T> {
    export item: T,
}

export struct BadEq3 {
    export n: Int,
}

fn eqWrap<T: Equal>(a: GenWrap<T>, b: GenWrap<T>): Bool {
    a == b
}

impl Equal for BadEq3 {
    fn equal(self, other: BadEq3): Bool
        ensures (return == true)
    {
        eqWrap(GenWrap { item: self }, GenWrap { item: other })
    }
}
"#,
        ),
    ];
    for (label, src) in bad_cases {
        let s = Scratch::new(&format!("audit-r2-m1-{label}"));
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["verify", "--force", "--json", "//lib/m"]);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            !out.status.success() && stdout.contains("\"status\":\"refuted\""),
            "expected `{label}` to be refuted:\nstdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr),
        );
    }

    // Positive control: derived `Equal` on a non-cyclic struct works cleanly.
    assert_lib_verifies(
        "audit-r2-m1-good",
        r#"derive Equal for CleanWrap;
export struct CleanWrap {
    export x: Int,
}

export lemma cleanEq(a: CleanWrap)
    ensures (a == a)
{
    ()
}
"#,
    );
}

#[test]
fn verify_audit_r2_h2_map_equals_requires_structural_value_eq() {
    // R2-H2: `Map.equals` must not propagate EUF equality into `map_eq_facts`
    // when the map's value type `V` lacks structural equality (custom `impl Equal` or `F64`).
    let bad_cases: &[(&str, &str)] = &[
        (
            "map-custom-equal-value",
            r#"from "core/map" import { Map };
from "platform/effect" import { Allocator };

export struct CustomVal {
    export a: Int,
    export b: Int,
}

impl Equal for CustomVal {
    fn equal(self, other: CustomVal): Bool {
        self.a == other.a
    }
}

export fn badMapEq<C: Allocator>(
    ctx: C,
    m1: Map<Int, CustomVal>,
    m2: Map<Int, CustomVal>,
    k: Int,
): Int
    ensures (return == 0)
{
    if (m1.equals(ctx, m2)) {
        match ((m1.get(k), m2.get(k))) {
            (.Some(v1), .Some(v2)) => if (v1.b == v2.b) { 0 } else { 1 },
            _ => 0,
        }
    } else {
        0
    }
}
"#,
        ),
        (
            "map-f64-value",
            r#"from "core/map" import { Map };
from "platform/effect" import { Allocator };

export fn badMapFloatEq<C: Allocator>(
    ctx: C,
    m1: Map<Int, F64>,
    m2: Map<Int, F64>,
    k: Int,
): Int
    ensures (return == 0)
{
    if (m1.equals(ctx, m2)) {
        if (m1.get(k) == m2.get(k)) { 0 } else { 1 }
    } else {
        0
    }
}
"#,
        ),
    ];
    for (label, src) in bad_cases {
        let s = Scratch::new(&format!("audit-r2-h2-{label}"));
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["verify", "--force", "--json", "//lib/m"]);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            !out.status.success() && stdout.contains("\"status\":\"refuted\""),
            "expected `{label}` to be refuted:\nstdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr),
        );
    }

    // Positive control: `Map<Int, Int>` has structural value equality and still proves.
    assert_lib_verifies(
        "audit-r2-h2-good",
        r#"from "core/map" import { Map };
from "platform/effect" import { Allocator };

export fn goodMapEq<C: Allocator>(
    ctx: C,
    m1: Map<Int, Int>,
    m2: Map<Int, Int>,
    k: Int,
): Int
    ensures (return == 0)
{
    if (m1.equals(ctx, m2)) {
        if (m1.get(k) == m2.get(k)) { 0 } else { 1 }
    } else {
        0
    }
}
"#,
    );
}

#[test]
fn verify_audit_r2_h3_on_crash_hof_and_generic_bypass() {
    // R2-H3: Unconstrained generic context-passers, `Allocator`-bounded combinators
    // with dirty closures, and `FnRef` / function-typed params must not bypass `onCrash`.
    let bad_cases: &[(&str, &str)] = &[
        (
            "generic-apply-lambda",
            r#"fn apply<C>(ctx: C, f: fn(C) => Result<(), IoError>): Result<(), IoError> {
    f(ctx)
}

export fn badGenericLambda<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    apply(ctx, fn(c) => fs.writeText(c, file, "dirty"))
}
"#,
        ),
        (
            "generic-apply-fnref",
            r#"fn apply<C>(ctx: C, f: fn(C, Path) => Result<(), IoError>, p: Path): Result<(), IoError> {
    f(ctx, p)
}

fn rawWrite<C: Allocator + FileSystemWrite>(ctx: C, p: Path): Result<(), IoError> {
    fs.writeText(ctx, p, "dirty")
}

export fn badGenericFnRef<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    apply(ctx, rawWrite, file)
}
"#,
        ),
        (
            "generic-apply-fn-param",
            r#"fn apply<C>(ctx: C, f: fn(C) => Result<(), IoError>): Result<(), IoError> {
    f(ctx)
}

export fn badGenericFnParam<C: Allocator + FileSystemWrite>(
    ctx: C, f: fn(C) => Result<(), IoError>,
): Result<(), IoError>
    onCrash durable (true)
{
    apply(ctx, f)
}
"#,
        ),
        (
            "list-map-ctx-dirty-closure",
            r#"export fn badListMapCtx<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path, xs: [Int],
): Result<(), IoError>
    onCrash durable (true)
{
    let _ = xs.mapCtx(ctx, fn(c, x) => {
        let _ = fs.writeText(c, file, "dirty").ignore();
        x
    });
    .Ok(())
}
"#,
        ),
        (
            "helper-summarizes-hof-and-fnref",
            r#"fn apply<C>(ctx: C, f: fn(C, Path) => Result<(), IoError>, p: Path): Result<(), IoError> {
    f(ctx, p)
}

fn rawWrite<C: Allocator + FileSystemWrite>(ctx: C, p: Path): Result<(), IoError> {
    fs.writeText(ctx, p, "dirty")
}

fn helperViaFnRef<C: Allocator + FileSystemWrite>(ctx: C, p: Path): Result<(), IoError> {
    apply(ctx, rawWrite, p)
}

export fn badHelperFnRef<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    helperViaFnRef(ctx, file)
}
"#,
        ),
        (
            "helper-summarizes-hof-fn-param",
            r#"fn apply<C>(ctx: C, f: fn(C) => Result<(), IoError>): Result<(), IoError> {
    f(ctx)
}

fn helperViaParam<C: Allocator + FileSystemWrite>(
    ctx: C, f: fn(C) => Result<(), IoError>,
): Result<(), IoError> {
    apply(ctx, f)
}

export fn badHelperFnParam<C: Allocator + FileSystemWrite>(
    ctx: C, f: fn(C) => Result<(), IoError>,
): Result<(), IoError>
    onCrash durable (true)
{
    helperViaParam(ctx, f)
}
"#,
        ),
    ];
    for (label, body) in bad_cases {
        let s = Scratch::new(&format!("audit-r2-h3-{label}"));
        s.write("probe/BUILD.buri", "library { sources: [] }\n");
        s.write(
            "probe/lib.buri",
            &format!(
                r#"from "core/fs" import * as fs;
from "core/fs" import {{ FileSystemWrite, IoError, Path }};
from "platform/effect" import {{ Allocator }};

{body}
"#
            ),
        );
        let out = s.buri(&["verify", "--force", "--json", "//probe"]);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            !out.status.success() && stdout.contains("\"status\":\"refuted\""),
            "expected `{label}` to be refuted:\nstdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr),
        );
    }

    // Positive control: `list.filter` with a pure predicate inside an `onCrash` function.
    let good = Scratch::new("audit-r2-h3-good-filter");
    good.write("probe/BUILD.buri", "library { sources: [] }\n");
    good.write(
        "probe/lib.buri",
        r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite, IoError, Path };
from "platform/effect" import { Allocator };

fn pureId(x: Int): Int { x }

fn helperPureRef<C: Allocator + FileSystemWrite>(ctx: C, xs: [Int]): [Int] {
    let f = pureId;
    xs.map(ctx, f)
}

export fn goodFilter<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path, xs: [Int],
): Result<(), IoError>
    onCrash durable (true)
{
    let _ = xs.filter(ctx, fn(x) => x > 0);
    let _ = helperPureRef(ctx, xs);
    let _ = fs.writeText(ctx, file, "ok")?;
    fs.sync(ctx, file)
}
"#,
    );
    let out_good = good.buri(&["verify", "--force", "--json", "//probe"]);
    assert!(
        out_good.status.success(),
        "expected pure filter/map inside onCrash to pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out_good.stdout),
        String::from_utf8_lossy(&out_good.stderr),
    );
}

#[test]
fn verify_audit_r2_h4_m2_m3_on_crash_atomic_parent_and_try_args() {
    // R2-H4: Discarding or swallowing `.Err` from `writeAtomic` (even when `parent` is `.Some`)
    // must fail `onCrash`.
    // R2-M2: A user-defined `fn parent(p: Path): Option<Path>` must not spoof `core/path::Path::parent`.
    // R2-M3: Dirty writes inside call arguments of `expr?` must not be lost on the `.Err` path.
    let bad_cases: &[(&str, &str)] = &[
        (
            "write-atomic-discarded-result",
            r#"export fn badAtomicDiscard<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path, data: [U8],
): Result<(), IoError>
    onCrash durable (true)
{
    match (file.parent()) {
        .None => .Err(.Other("no parent")),
        .Some(_) => {
            let _ = fs.writeAtomic(ctx, file, data).ignore();
            .Ok(())
        },
    }
}
"#,
        ),
        (
            "write-atomic-swallowed-err",
            r#"export fn badAtomicSwallow<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path, data: [U8],
): Result<(), IoError>
    onCrash durable (true)
{
    match (file.parent()) {
        .None => .Err(.Other("no parent")),
        .Some(_) => {
            match (fs.writeAtomic(ctx, file, data)) {
                .Ok(_) => .Ok(()),
                .Err(_) => .Ok(()),
            }
        },
    }
}
"#,
        ),
        (
            "spoofed-parent-fn",
            r#"fn parent(p: Path): Option<Path> {
    .Some(p)
}

export fn badSpoofedParent<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path, data: [U8],
): Result<(), IoError>
    onCrash durable (true)
{
    match (parent(file)) {
        .None => .Err(.Other("no parent")),
        .Some(_) => fs.writeAtomic(ctx, file, data),
    }
}
"#,
        ),
        (
            "try-callfn-dirty-arg",
            r#"fn dirtyArg<C: Allocator + FileSystemWrite>(ctx: C, other: Path, target: Path): Path {
    let _ = fs.writeText(ctx, other, "dirty").ignore();
    target
}

export fn badTryDirtyArg<C: Allocator + FileSystemWrite>(
    ctx: C, other: Path, target: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    let _ = fs.writeText(ctx, dirtyArg(ctx, other, target), "data")?;
    let _ = fs.sync(ctx, other)?;
    fs.sync(ctx, target)
}
"#,
        ),
    ];
    for (label, body) in bad_cases {
        let s = Scratch::new(&format!("audit-r2-h4m2m3-{label}"));
        s.write("probe/BUILD.buri", "library { sources: [] }\n");
        s.write(
            "probe/lib.buri",
            &format!(
                r#"from "core/fs" import * as fs;
from "core/fs" import {{ FileSystemWrite, IoError, Path }};
from "platform/effect" import {{ Allocator }};

{body}
"#
            ),
        );
        let out = s.buri(&["verify", "--force", "--json", "//probe"]);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            !out.status.success() && stdout.contains("\"status\":\"refuted\""),
            "expected `{label}` to be refuted:\nstdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr),
        );
    }

    // Positive control: `writeAtomic(ctx, file, data)?` when `file.parent()` is `.Some(_)`.
    let good = Scratch::new("audit-r2-h4-good-atomic");
    good.write("probe/BUILD.buri", "library { sources: [] }\n");
    good.write(
        "probe/lib.buri",
        r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite, IoError, Path };
from "platform/effect" import { Allocator };

export fn goodAtomic<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path, data: [U8],
): Result<(), IoError>
    onCrash durable (true)
{
    match (file.parent()) {
        .None => .Err(.Other("no parent")),
        .Some(_) => {
            let _ = fs.writeAtomic(ctx, file, data)?;
            .Ok(())
        },
    }
}
"#,
    );
    let out_good = good.buri(&["verify", "--force", "--json", "//probe"]);
    assert!(
        out_good.status.success(),
        "expected propagated writeAtomic with Some(parent) to pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out_good.stdout),
        String::from_utf8_lossy(&out_good.stderr),
    );
}

#[test]
fn verify_audit_r2_h5_crash_summary_cache_invalidation() {
    // R2-H5: Editing the body of a callee inspected by `summarize_crash_effect`
    // must invalidate the caller's `VerifyCache` entry without `--force`.
    let s = Scratch::new("audit-r2-h5-crash-cache");
    s.write("probe/BUILD.buri", "library { sources: [] }\n");
    s.write(
        "probe/lib.buri",
        r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite, IoError, Path };
from "platform/effect" import { Allocator };

fn writeHelper<C: Allocator + FileSystemWrite>(ctx: C, p: Path): Result<(), IoError> {
    let _ = fs.writeText(ctx, p, "v1")?;
    fs.sync(ctx, p)
}

export fn save<C: Allocator + FileSystemWrite>(ctx: C, file: Path): Result<(), IoError>
    onCrash durable (true)
{
    writeHelper(ctx, file)
}
"#,
    );
    let out1 = s.buri(&["verify", "--json", "//probe"]);
    assert!(
        out1.status.success(),
        "expected initial synced helper to verify and populate cache:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out1.stdout),
        String::from_utf8_lossy(&out1.stderr),
    );

    // Now remove `fs.sync` from `writeHelper` WITHOUT changing `save` or `writeHelper`'s signature.
    s.write(
        "probe/lib.buri",
        r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite, IoError, Path };
from "platform/effect" import { Allocator };

fn writeHelper<C: Allocator + FileSystemWrite>(ctx: C, p: Path): Result<(), IoError> {
    fs.writeText(ctx, p, "v1")
}

export fn save<C: Allocator + FileSystemWrite>(ctx: C, file: Path): Result<(), IoError>
    onCrash durable (true)
{
    writeHelper(ctx, file)
}
"#,
    );
    let out2 = s.buri(&["verify", "--json", "//probe"]);
    let stdout2 = String::from_utf8_lossy(&out2.stdout);
    assert!(
        !out2.status.success() && stdout2.contains("\"status\":\"refuted\""),
        "expected cache invalidation when summarized helper body drops sync:\nstdout:\n{stdout2}\nstderr:\n{}",
        String::from_utf8_lossy(&out2.stderr),
    );
}

#[test]
fn verify_audit_r2_call_trait_concrete_and_derived_unit_coverage() {
    let s = Scratch::new("audit-r2-call-trait-cov");
    // 1. Derived Equal on a struct with a Unit field and no hand-written Equal impls.
    s.write(
        "unit_derived/BUILD.buri",
        r#"library {
    sources: [],
}
"#,
    );
    s.write(
        "unit_derived/lib.buri",
        r#"struct UnitWrap {
    u: (),
}
derive Equal for UnitWrap;

export fn sameUnit(a: UnitWrap, b: UnitWrap): Bool {
    a == b
}
"#,
    );
    let out_unit = s.buri(&["verify", "//unit_derived"]);
    assert!(
        out_unit.status.success(),
        "derived Equal on UnitWrap should verify:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out_unit.stdout),
        String::from_utf8_lossy(&out_unit.stderr),
    );

    // 2. Concrete CallTrait (`==` on structs with hand-written `impl Equal`):
    //    - self-recursive `SelfEq == SelfEq` with `decreases (self.n)`
    //    - mutually-recursive `MutA == MutA` <-> `MutB == MutB` with `decreases (self.n)` + `ensures`
    s.write(
        "concrete_eq/BUILD.buri",
        r#"library {
    sources: [],
}
"#,
    );
    s.write(
        "concrete_eq/lib.buri",
        r#"struct SelfEq {
    n: Int,
}

impl Equal for SelfEq {
    fn equal(self, other: SelfEq): Bool
        decreases (self.n)
    {
        if (self.n <= 0) {
            other.n == 0
        } else {
            SelfEq { n: self.n - 1 } == other
        }
    }
}

struct MutA {
    n: Int,
}

struct MutB {
    n: Int,
}

impl Equal for MutA {
    fn equal(self, other: MutA): Bool
        decreases (self.n)
        ensures (return == true || return == false)
    {
        if (self.n <= 0) {
            other.n == 0
        } else {
            MutB { n: self.n - 1 } == MutB { n: other.n }
        }
    }
}

impl Equal for MutB {
    fn equal(self, other: MutB): Bool
        decreases (self.n)
        ensures (return == true || return == false)
    {
        if (self.n <= 0) {
            other.n == 0
        } else {
            MutA { n: self.n - 1 } == MutA { n: other.n }
        }
    }
}
"#,
    );
    let out_eq = s.buri(&["verify", "//concrete_eq"]);
    assert!(
        out_eq.status.success(),
        "concrete CallTrait self/mutual recursive Equal with valid decreases should verify:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out_eq.stdout),
        String::from_utf8_lossy(&out_eq.stderr),
    );
}

#[test]
fn verify_audit_r2_c1_derive_fromjson_invariant_and_ghost_rejected() {
    // R2-C1: `derive FromJson` (and other constructing derives) must be rejected
    // on structs with invariants, structs with ghost fields (which could smuggle
    // invariant-bearing types), and wrappers/enums containing invariant structs.
    let bad_cases: &[(&str, &str, &str)] = &[
        (
            "direct-invariant",
            r#"from "core/json" import { FromJson };
export struct Pos {
    export x: Int,
    invariant (self.x > 0),
}
derive FromJson for Pos;
"#,
            "trait-not-derivable",
        ),
        (
            "ghost-field-invariant",
            r#"from "core/json" import { FromJson };
export struct Pos {
    export x: Int,
    invariant (self.x > 0),
}
export struct WrapGhost {
    export y: Int,
    ghost p: Pos,
}
derive FromJson for WrapGhost;
"#,
            "trait-not-derivable",
        ),
        (
            "generic-ghost-field",
            r#"from "core/json" import { FromJson };
export struct GenGhost<T> {
    export y: Int,
    ghost p: T,
}
derive FromJson for GenGhost;
"#,
            "trait-not-derivable",
        ),
        (
            "wrapper-struct-over-invariant",
            r#"from "core/json" import { FromJson };
export struct Pos {
    export x: Int,
    invariant (self.x > 0),
}
export struct WrapPos {
    export p: Pos,
}
derive FromJson for WrapPos;
"#,
            "underivable-field",
        ),
        (
            "wrapper-enum-over-invariant",
            r#"from "core/json" import { FromJson };
export struct Pos {
    export x: Int,
    invariant (self.x > 0),
}
export enum WrapEnum {
    Empty,
    SomePos(Pos),
}
derive FromJson for WrapEnum;
"#,
            "underivable-field",
        ),
    ];

    for (label, src, expected_code) in bad_cases {
        let s = Scratch::new(&format!("audit-r2-c1-{label}"));
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["build", "//lib/m"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && stderr.contains(expected_code),
            "expected `{label}` to fail with `{expected_code}`:\nstdout:\n{}\nstderr:\n{stderr}",
            String::from_utf8_lossy(&out.stdout),
        );
    }

    // Positive control: read-only derives (`Equal`, `Show`, `ToJson`) remain allowed
    // on structs with invariants or ghost fields.
    assert_lib_verifies(
        "audit-r2-c1-readonly-ok",
        r#"from "core/json" import { ToJson };
from "core/order" import { Equal, Hash, Show };

export struct Pos {
    export x: Int,
    ghost tag: Int,
    invariant (self.x > 0),
}
derive Equal, Show, Hash, ToJson for Pos;
"#,
    );
}

#[test]
fn verify_audit_r2_h8_release_boundary_guards_containers_and_recursive() {
    // R2-H8: External entrypoint parameter invariant guards must inspect structs
    // inside `Option`, lists `[S]`, tuples `(A, S)`, `Map<K, S>`, nested generic
    // containers, and recursive structs.
    let s = Scratch::new("audit-r2-h8-container-guards");
    s.write(
        "lib/types/BUILD.buri",
        "library {\n    visibility: [\"//visibility:public\"]\n}\n",
    );
    s.write(
        "lib/types/lib.buri",
        r#"export struct Pos {
    export value: Int,
    invariant (self.value > 0),
}

export struct TwoOpts {
    export first: Option<Int>,
    export second: Option<Pos>,
}

export struct Entry {
    export key: Str,
    export val: Pos,
}

export struct TableHolder {
    export entries: [Entry],
}
"#,
    );
    s.write(
        "platform/api/BUILD.buri",
        r#"platform {
    dependencies: ["//lib/types"]

    entry {
        name: "api"
        backend: JS
        js: "api.mjs"
        handlers: ["fromOpt", "fromList", "fromTuple", "fromTable", "fromTwoOpts", "fromNested"]
    }
}
"#,
    );
    s.write(
        "platform/api/platform.buri",
        r#"from "//lib/types" import { Pos, TableHolder, TwoOpts };

export fn fromOpt(o: Option<Pos>): Int;
export fn fromList(xs: [Pos]): Int;
export fn fromTuple(u: (), t: (Int, Int, Pos)): Int;
export fn fromTable(m: TableHolder): Int;
export fn fromTwoOpts(w: TwoOpts): Int;
export fn fromNested(o: Option<[(Int, Pos)]>): Int;
"#,
    );
    s.write(
        "platform/api/api.mjs",
        r#"import { fromOpt, fromList, fromTuple, fromTable, fromTwoOpts, fromNested } from "buri:program";

export default { fromOpt, fromList, fromTuple, fromTable, fromTwoOpts, fromNested };
"#,
    );
    s.write(
        "cmd/app/BUILD.buri",
        r#"binary {
    dependencies: ["//lib/types", "//platform/api"]
    outputs: [
        { platform: "//platform/api" },
    ]
}
"#,
    );
    s.write(
        "cmd/app/main.buri",
        r#"from "//lib/types" import { Pos, TableHolder, TwoOpts };

export fn fromOpt(o: Option<Pos>): Int {
    match (o) {
        .Some(p) => 100 / p.value,
        .None => 0,
    }
}

export fn fromList(xs: [Pos]): Int {
    match (xs.get(0)) {
        .Some(p) => 100 / p.value,
        .None => 0,
    }
}

export fn fromTuple(_u: (), t: (Int, Int, Pos)): Int {
    t.0 + t.1 + 100 / t.2.value
}

export fn fromTable(m: TableHolder): Int {
    match (m.entries.get(0)) {
        .Some(e) => 100 / e.val.value,
        .None => 0,
    }
}

export fn fromTwoOpts(w: TwoOpts): Int {
    match (w.second) {
        .Some(p) => 100 / p.value,
        .None => 0,
    }
}

export fn fromNested(o: Option<[(Int, Pos)]>): Int {
    match (o) {
        .Some(xs) => match (xs.get(0)) {
            .Some(pair) => pair.0 + 100 / pair.1.value,
            .None => 0,
        },
        .None => 0,
    }
}
"#,
    );

    let build = s.buri(&["build", "--release", "//cmd/app"]);
    assert!(
        build.status.success(),
        "expected release JS build to succeed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr),
    );

    s.write(
        "drive.mjs",
        r#"import api from "./.buri/out/platform/api/cmd/app/api.mjs";

async function expectInv(label, fn) {
    let threw = false;
    try {
        await fn();
    } catch (e) {
        threw = true;
        const msg = String(e && e.message ? e.message : e);
        if (!msg.includes("struct invariant violated")) {
            throw new Error(`${label}: expected 'struct invariant violated', got '${msg}'`);
        }
    }
    if (!threw) {
        throw new Error(`${label}: expected invariant throw, but succeeded`);
    }
}

const okPos = { value: 5n };
const badPos = { value: 0n };

// Option<Pos>
if (await api.fromOpt(null) !== 0n) throw new Error("fromOpt None failed");
if (await api.fromOpt(okPos) !== 20n) throw new Error("fromOpt Some ok failed");
await expectInv("fromOpt bad", () => api.fromOpt(badPos));

// [Pos]
if (await api.fromList([]) !== 0n) throw new Error("fromList empty failed");
if (await api.fromList([okPos, { value: 2n }]) !== 20n) throw new Error("fromList ok failed");
await expectInv("fromList bad second", () => api.fromList([okPos, badPos]));

// (Int, Int, Pos)
if (await api.fromTuple(undefined, [1n, 3n, okPos]) !== 24n) throw new Error("fromTuple ok failed");
await expectInv("fromTuple bad", () => api.fromTuple(undefined, [1n, 3n, badPos]));

// TableHolder { entries: [Entry { key, val: Pos }] }
if (await api.fromTable({ entries: [{ key: "k", val: okPos }] }) !== 20n) throw new Error("fromTable valid failed");
await expectInv("fromTable bad", () => api.fromTable({ entries: [{ key: "k", val: okPos }, { key: "b", val: badPos }] }));

// TwoOpts: Option<Int> first must not mask Option<Pos> second
if (await api.fromTwoOpts({ first: 1n, second: okPos }) !== 20n) throw new Error("fromTwoOpts ok failed");
await expectInv("fromTwoOpts bad", () => api.fromTwoOpts({ first: 1n, second: badPos }));

// Nested Option<[(Int, Pos)]>
if (await api.fromNested(null) !== 0n) throw new Error("fromNested None failed");
if (await api.fromNested([[3n, okPos]]) !== 23n) throw new Error("fromNested ok failed");
await expectInv("fromNested bad", () => api.fromNested([[3n, okPos], [4n, badPos]]));

console.log("ok");
"#,
    );

    let run = Command::new("node")
        .arg("drive.mjs")
        .current_dir(&s.root)
        .output()
        .expect("run node drive.mjs");
    assert!(
        run.status.success(),
        "container boundary guard driver failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr),
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "ok");
}

#[test]
fn verify_audit_r2_h9_proof_only_boundary_contracts_rejected() {
    // R2-H9: External entrypoints with proof-only `requires` or parameter
    // `invariant` clauses (`forall`, `ghost` fields) must be rejected because
    // they cannot be enforced at runtime across the untrusted boundary.
    let cases: &[(&str, &str, &str, &str)] = &[
        (
            "forall-requires",
            r#"export fn entry(xs: [Int]): Int;"#,
            r#"export fn entry(xs: [Int]): Int
    requires (forall (i: Int) (0 <= i && i < xs.length() => xs.at(i) > 0))
{
    0
}
"#,
            "proof-only `requires`",
        ),
        (
            "ghost-requires",
            r#"export fn entry(x: Int): Int;"#,
            r#"from "//lib/types" import { GhostBox };
export fn entry(x: Int): Int
    requires ({ let b = GhostBox { x: x, secret: x }; b.secret > 0 })
{
    x
}
"#,
            "proof-only `requires`",
        ),
        (
            "forall-param-invariant",
            r#"from "//lib/types" import { AllPos };
export fn entry(a: Option<AllPos>): Int;"#,
            r#"from "//lib/types" import { AllPos };
export fn entry(a: Option<AllPos>): Int {
    match (a) {
        .Some(v) => v.xs.length(),
        .None => 0,
    }
}
"#,
            "proof-only `invariant`",
        ),
        (
            "ghost-param-invariant",
            r#"from "//lib/types" import { GhostInv };
export fn entry(g: GhostInv): Int;"#,
            r#"from "//lib/types" import { GhostInv };
export fn entry(g: GhostInv): Int {
    g.x
}
"#,
            "proof-only `invariant`",
        ),
    ];

    for (label, plat_sig, main_src, expected) in cases {
        let s = Scratch::new(&format!("audit-r2-h9-{label}"));
        s.write(
            "lib/types/BUILD.buri",
            "library {\n    visibility: [\"//visibility:public\"]\n}\n",
        );
        s.write(
            "lib/types/lib.buri",
            r#"export struct GhostBox {
    export x: Int,
    export ghost secret: Int,
}

export struct AllPos {
    export xs: [Int],
    invariant (forall (i: Int) (0 <= i && i < self.xs.length() => self.xs.at(i) > 0)),
}

export struct GhostInv {
    export x: Int,
    invariant ({ let b = GhostBox { x: self.x, secret: self.x }; b.secret > 0 }),
}
"#,
        );
        s.write(
            "platform/api/BUILD.buri",
            r#"platform {
    dependencies: ["//lib/types"]

    entry {
        name: "api"
        backend: JS
        js: "api.mjs"
        handlers: ["entry"]
    }
}
"#,
        );
        s.write("platform/api/platform.buri", plat_sig);
        s.write(
            "platform/api/api.mjs",
            "import { entry } from \"buri:program\";\nexport default { entry };\n",
        );
        s.write(
            "cmd/app/BUILD.buri",
            r#"binary {
    dependencies: ["//lib/types", "//platform/api"]
    outputs: [
        { platform: "//platform/api" },
    ]
}
"#,
        );
        s.write("cmd/app/main.buri", main_src);

        let build = s.buri(&["build", "--release", "//cmd/app"]);
        let stderr = String::from_utf8_lossy(&build.stderr);
        assert!(
            !build.status.success()
                && stderr.contains("verification-failed")
                && stderr.contains(expected),
            "expected `{label}` to fail with `{expected}`:\nstdout:\n{}\nstderr:\n{stderr}",
            String::from_utf8_lossy(&build.stdout),
        );
    }
}

#[test]
fn verify_audit_r2_m6_js_release_cache_invalidates_on_guarantees_edit() {
    // R2-M6: Editing `proofs.guarantees` in a transitive library's `BUILD.buri`
    // must invalidate the JS release build cache key so Lean verification re-runs.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let s = Scratch::new("audit-r2-m6-js-guarantees-cache");
        s.write(
            "lib/dep/BUILD.buri",
            r#"library {
    visibility: ["//visibility:public"]
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Proof_Proof.ok"]
    }
}
"#,
        );
        s.write(
            "lib/dep/lib.buri",
            r#"export fn inc(x: Int): Int {
    x + 1
}
"#,
        );
        s.write(
            "lib/dep/Proof.lean",
            "import Generated\ntheorem ok : True := trivial\n",
        );
        s.write(
            "platform/api/BUILD.buri",
            r#"platform {
    entry {
        name: "api"
        backend: JS
        js: "api.mjs"
        handlers: ["run"]
    }
}
"#,
        );
        s.write(
            "platform/api/platform.buri",
            "export fn run(x: Int): Int;\n",
        );
        s.write(
            "platform/api/api.mjs",
            "import { run } from \"buri:program\";\nexport default { run };\n",
        );
        s.write(
            "cmd/app/BUILD.buri",
            r#"binary {
    dependencies: ["//lib/dep", "//platform/api"]
    outputs: [
        { platform: "//platform/api" },
    ]
}
"#,
        );
        s.write(
            "cmd/app/main.buri",
            r#"from "//lib/dep" import { inc };

export fn run(x: Int): Int {
    inc(x)
}
"#,
        );

        let bin_dir = s.root.join("mock_bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let lake_path = bin_dir.join("lake");
        let orig_path = std::env::var("PATH").unwrap_or_default();
        let mock_path = format!("{}:{orig_path}", bin_dir.display());
        let write_lake = |script: &str| {
            std::fs::write(&lake_path, script).unwrap();
            let mut perms = std::fs::metadata(&lake_path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&lake_path, perms).unwrap();
        };

        // 1. First release JS build succeeds with passing mock `lake`.
        write_lake("#!/bin/sh\nexit 0\n");
        let build1 = Command::new(env!("CARGO_BIN_EXE_buri"))
            .args(["build", "--release", "//cmd/app"])
            .current_dir(&s.root)
            .env("PATH", &mock_path)
            .output()
            .expect("first js release build");
        assert!(
            build1.status.success(),
            "expected first JS release build to succeed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&build1.stdout),
            String::from_utf8_lossy(&build1.stderr),
        );

        // 2. Edit ONLY `proofs.guarantees` in `lib/dep/BUILD.buri` and make mock
        //    `lake` fail (simulating a missing/unproved guarantee). The JS release
        //    cache MUST miss and re-run Lean verification, failing the build.
        s.write(
            "lib/dep/BUILD.buri",
            r#"library {
    visibility: ["//visibility:public"]
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Proof_Proof.ok", "Proof_Proof.missing"]
    }
}
"#,
        );
        write_lake("#!/bin/sh\necho \"missing guarantee\" >&2\nexit 1\n");
        let build2 = Command::new(env!("CARGO_BIN_EXE_buri"))
            .args(["build", "--release", "//cmd/app"])
            .current_dir(&s.root)
            .env("PATH", &mock_path)
            .output()
            .expect("second js release build");
        assert!(
            !build2.status.success(),
            "expected JS release build to invalidate cache on guarantees edit and fail:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&build2.stdout),
            String::from_utf8_lossy(&build2.stderr),
        );
        assert!(
            String::from_utf8_lossy(&build2.stderr).contains("verification-failed"),
            "expected verification-failed, got:\n{}",
            String::from_utf8_lossy(&build2.stderr),
        );
    }
}

#[test]
fn verify_audit_r2_m7_release_lib_build_verifies_generated_modules() {
    // R2-M7: `buri build --release //lib/wire //lib/other` (shared-analysis path)
    // must verify generated modules (`m.disk.is_none()`), not skip them.
    let s = Scratch::new("audit-r2-m7-generated-release-verify");
    s.write(
        "lib/types/BUILD.buri",
        "library {\n    visibility: [\"//visibility:public\"]\n}\n",
    );
    s.write(
        "lib/types/lib.buri",
        r#"export struct Pos {
    export value: Int,
    invariant (self.value > 0),
}
"#,
    );
    s.write("tools/gen/BUILD.buri", "tool {\n    generate {}\n}\n");
    s.write(
        "tools/gen/tool.buri",
        r#"from "core/buri/ast" import * as ast;
from "core/tool" import { Generated, GenerateRequest };
from "platform/effect" import { Allocator };

export fn generate<C: Allocator>(ctx: C, _request: GenerateRequest<Str>): Generated {
    let source = "from \"//lib/types\" import { Pos };\nexport fn bad(): Pos { Pos { value: 0 } }\n";
    let modules = match (ast.parse(ctx, "", source)) {
        .Ok(parsed) => [("broken", parsed)],
        .Err(_) => [],
    };
    Generated { modules: modules, diagnostics: [], needs: [] }
}
"#,
    );
    s.write(
        "lib/wire/BUILD.buri",
        r#"library {
    dependencies: ["//lib/types"]
    generators: [
        { tool: "//tools/gen", inputs: ["spec.txt"] },
    ]
}
"#,
    );
    s.write("lib/wire/spec.txt", "v1\n");
    s.write(
        "lib/wire/lib.buri",
        "from \"//lib/wire/broken\" export { bad };\n",
    );
    s.write("lib/other/BUILD.buri", "library {}\n");
    s.write("lib/other/lib.buri", "export fn id(x: Int): Int { x }\n");

    let build = s.buri(&["build", "--release", "//lib/wire", "//lib/other"]);
    let stderr = String::from_utf8_lossy(&build.stderr);
    assert!(
        !build.status.success() && stderr.contains("verification-failed"),
        "expected release build of library with broken generated module to fail verification:\nstdout:\n{}\nstderr:\n{stderr}",
        String::from_utf8_lossy(&build.stdout),
    );
}

#[test]
fn verify_audit_r3_a1_derive_equal_with_ghost_field_not_structural() {
    // R3-A1: `derive Equal` skips `ghost` fields at runtime, so `a == b` must NOT
    // imply `a.ghost_field == b.ghost_field`.
    let bad = Scratch::new("audit-r3-a1-ghost-equal-bad");
    bad.write("lib/m/BUILD.buri", "library {}\n");
    bad.write(
        "lib/m/lib.buri",
        r#"derive Equal for Tagged;
export struct Tagged {
    export x: Int,
    export ghost secret: Int,
}

export fn badGhostEq(a: Tagged, b: Tagged): Int
    requires (a == b && a.secret != b.secret)
    ensures (false)
{
    0
}
"#,
    );
    let out = bad.buri(&["verify", "--force", "--json", "//lib/m"]);
    assert!(
        !out.status.success(),
        "expected derive Equal with ghost field to reject unsound field congruence:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );

    // Positive control: `derive Equal` without ghost fields remains structural.
    assert_lib_verifies(
        "audit-r3-a1-plain-equal-ok",
        r#"derive Equal for Plain;
export struct Plain {
    export x: Int,
}

export fn plainEq(a: Plain, b: Plain): Int
    requires (a == b)
    ensures (a.x == b.x)
{
    0
}
"#,
    );
}

#[test]
fn verify_audit_r3_a2_eval_decided_body_try_in_stmt_expr() {
    // R3-A2: `eval_decided_body` must not ignore statement-position `r?;` (in test
    // sources where `Stmt::Expr` is legal) or `let _ = r?;` early returns when
    // unfolding pure calls.
    let s = Scratch::new("audit-r3-a2-stmt-let-try");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"fn checkStmt(r: Result<Int, Str>): Result<Int, Str> {
    let _ = r?;
    .Ok(1)
}

export fn badUnfold(r: Result<Int, Str>): Result<Int, Str>
    ensures (return == .Ok(1))
{
    checkStmt(r)
}
"#,
    );
    let out = s.buri(&["verify", "--force", "--json", "//lib/m"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !out.status.success() && stdout.contains("\"status\":\"refuted\""),
        "expected `stmt-let-try` to be refuted:\nstdout:\n{stdout}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stderr),
    );

    let s2 = Scratch::new("audit-r3-a2-stmt-expr-try-test-src");
    s2.write(
        "lib/m/BUILD.buri",
        "library {\n    test {\n        sources: [\"test/t.buri\"]\n    }\n}\n",
    );
    s2.write("lib/m/lib.buri", "export fn id(x: Int): Int { x }\n");
    s2.write(
        "lib/m/test/t.buri",
        r#"fn checkStmtExpr(r: Result<(), Str>): Result<Int, Str> {
    r?;
    .Ok(1)
}

fn badUnfoldExpr(r: Result<(), Str>): Result<Int, Str>
    ensures (return == .Ok(1))
{
    checkStmtExpr(r)
}

test "dummy" {
    let () = badUnfoldExpr(.Ok(())).ignore();
}
"#,
    );
    let out2 = s2.buri(&["verify", "--force", "--json", "//lib/m"]);
    let stdout2 = String::from_utf8_lossy(&out2.stdout);
    assert!(
        !out2.status.success() && stdout2.contains("\"status\":\"refuted\""),
        "expected `stmt-expr-try` in test source to be refuted:\nstdout:\n{stdout2}\nstderr:\n{}",
        String::from_utf8_lossy(&out2.stderr),
    );
}

#[test]
fn verify_audit_r3_a3_on_crash_interprocedural_param_aliasing() {
    // R3-A3: Syncing param `p` then writing param `q` must invalidate prior syncs
    // because `p` and `q` may alias at runtime (`syncThenWrite(ctx, file, file)`).
    for (label, helper) in [
        (
            "sync-try-then-write-aliased",
            r#"fn syncThenWrite<C: Allocator + FileSystemWrite>(
    ctx: C, p: Path, q: Path,
): Result<(), IoError> {
    let _ = fs.sync(ctx, p)?;
    let _ = fs.writeText(ctx, q, "dirty")?;
    .Ok(())
}"#,
        ),
        (
            "saved-sync-then-write-aliased",
            r#"fn syncThenWrite<C: Allocator + FileSystemWrite>(
    ctx: C, p: Path, q: Path,
): Result<(), IoError> {
    let s = fs.sync(ctx, p);
    let _ = fs.writeText(ctx, q, "dirty")?;
    s
}"#,
        ),
    ] {
        let bad = Scratch::new(&format!("audit-r3-a3-{label}"));
        bad.write("probe/BUILD.buri", "library { sources: [] }\n");
        bad.write(
            "probe/lib.buri",
            &format!(
                r#"from "core/fs" import * as fs;
from "core/fs" import {{ FileSystemWrite, IoError, Path }};
from "platform/effect" import {{ Allocator }};

{helper}

export fn publish<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path,
): Result<(), IoError>
    onCrash durable (true)
{{
    let _ = fs.writeText(ctx, file, "v1")?;
    syncThenWrite(ctx, file, file)
}}
"#
            ),
        );
        let out = bad.buri(&["verify", "--force", "--json", "//probe"]);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            !out.status.success() && stdout.contains("\"status\":\"refuted\""),
            "expected `{label}` to be refuted:\nstdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr),
        );
    }

    // Positive control: `write(p)` followed by `sync(p)` still verifies.
    let good = Scratch::new("audit-r3-a3-write-then-sync-ok");
    good.write("probe/BUILD.buri", "library { sources: [] }\n");
    good.write(
        "probe/lib.buri",
        r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite, IoError, Path };
from "platform/effect" import { Allocator };

fn writeThenSync<C: Allocator + FileSystemWrite>(
    ctx: C, p: Path,
): Result<(), IoError> {
    let _ = fs.writeText(ctx, p, "ok")?;
    fs.sync(ctx, p)
}

export fn publish<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    writeThenSync(ctx, file)
}
"#,
    );
    let out = good.buri(&["verify", "--force", "--json", "//probe"]);
    assert!(
        out.status.success(),
        "expected write-then-sync helper to pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
fn verify_audit_r3_a4_on_crash_container_wrapped_hof_bypass() {
    // R3-A4: Closures or `FileSystemWrite` contexts wrapped in Tuple, Option,
    // Array, Struct, or StructUpdate must still be detected as potential writes.
    let cases: &[(&str, &str)] = &[
        (
            "tuple-wrapped-hof",
            r#"fn applyPair<C>(pair: (C, fn(C) => Result<(), IoError>)): Result<(), IoError> {
    let (c, f) = pair;
    f(c)
}

export fn publish<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    applyPair((ctx, fn(c) => fs.writeText(c, file, "x")))
}"#,
        ),
        (
            "option-param-wrapped-hof",
            r#"fn applyOpt<C>(c: C, opt: Option<fn(C) => Result<(), IoError>>): Result<(), IoError> {
    match (opt) {
        .Some(f) => f(c),
        .None => .Ok(()),
    }
}

export fn publish<C: Allocator + FileSystemWrite>(
    ctx: C, opt: Option<fn(C) => Result<(), IoError>>,
): Result<(), IoError>
    onCrash durable (true)
{
    applyOpt(ctx, opt)
}"#,
        ),
        (
            "option-wrapped-hof",
            r#"fn applyOpt<C>(c: C, opt: Option<fn(C) => Result<(), IoError>>): Result<(), IoError> {
    match (opt) {
        .Some(f) => f(c),
        .None => .Ok(()),
    }
}

export fn publish<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    applyOpt(ctx, Option.Some(fn(c) => fs.writeText(c, file, "x")))
}"#,
        ),
        (
            "array-wrapped-hof",
            r#"fn applyArr<C>(c: C, fns: [fn(C) => Result<(), IoError>]): Result<(), IoError> {
    if (fns.length() > 0) {
        let f = fns.at(0);
        f(c)
    } else {
        .Ok(())
    }
}

export fn publish<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    applyArr(ctx, [fn(c) => fs.writeText(c, file, "x")])
}"#,
        ),
        (
            "struct-and-update-wrapped-hof",
            r#"struct Runner<C> {
    f: fn(C) => Result<(), IoError>,
    tag: Int,
}

fn applyRunner<C>(c: C, r: Runner<C>): Result<(), IoError> {
    let f = r.f;
    f(c)
}

fn viaHelper<C: Allocator + FileSystemWrite>(ctx: C, file: Path): Result<(), IoError> {
    let base = Runner { f: fn(_c) => .Ok(()), tag: 0 };
    let updated = Runner { ..base, f: fn(c) => fs.writeText(c, file, "x") };
    applyRunner(ctx, updated)
}

export fn publish<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    let base = Runner { f: fn(_c) => .Ok(()), tag: 0 };
    let updated = Runner { ..base, f: fn(c) => fs.writeText(c, file, "x") };
    let _ = applyRunner(ctx, updated)?;
    viaHelper(ctx, file)
}"#,
        ),
        (
            "recursive-enum-wrapped-hof",
            r#"enum Chain<C> {
    Leaf(fn(C) => Result<(), IoError>),
    Link(Chain<C>),
}

fn applyChain<C>(c: C, ch: Chain<C>): Result<(), IoError> {
    match (ch) {
        .Leaf(f) => f(c),
        .Link(inner) => applyChain(c, inner),
    }
}

export fn publish<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    applyChain(ctx, Chain.Link(Chain.Leaf(fn(c) => fs.writeText(c, file, "x"))))
}"#,
        ),
    ];

    for (label, body) in cases {
        let bad = Scratch::new(&format!("audit-r3-a4-{label}"));
        bad.write("probe/BUILD.buri", "library { sources: [] }\n");
        bad.write(
            "probe/lib.buri",
            &format!(
                r#"from "core/fs" import * as fs;
from "core/fs" import {{ FileSystemWrite, IoError, Path }};
from "platform/effect" import {{ Allocator }};

{body}
"#
            ),
        );
        let out = bad.buri(&["verify", "--force", "--json", "//probe"]);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            !out.status.success() && stdout.contains("\"status\":\"refuted\""),
            "expected `{label}` to be refuted:\nstdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr),
        );
    }
}

#[test]
fn verify_audit_r3_a5_nested_map_transitions_wrapped_and_multi_param() {
    // R3-A5: `nested_map_transitions` must run for Result, Option, Tuple returns
    // and for multi-parameter functions.
    let bad_cases: &[(&str, &str)] = &[
        (
            "result-wrapped",
            r#"export fn badResult<C: Allocator>(ctx: C, cluster: Cluster, id: Int): Result<Cluster, Str> {
    .Ok(Cluster { nodes: cluster.nodes.insert(ctx, id, Cursor { committed: 0, applied: 0 }) })
}"#,
        ),
        (
            "option-wrapped",
            r#"export fn badOption<C: Allocator>(ctx: C, cluster: Cluster, id: Int): Option<Cluster> {
    .Some(Cluster { nodes: cluster.nodes.insert(ctx, id, Cursor { committed: 0, applied: 0 }) })
}"#,
        ),
        (
            "tuple-wrapped",
            r#"export fn badTuple<C: Allocator>(ctx: C, cluster: Cluster, id: Int): (Cluster, Int) {
    (Cluster { nodes: cluster.nodes.insert(ctx, id, Cursor { committed: 0, applied: 0 }) }, 1)
}"#,
        ),
        (
            "multi-param",
            r#"export fn badMulti<C: Allocator>(ctx: C, a: Cluster, b: Cluster, id: Int): Cluster {
    Cluster { nodes: b.nodes.insert(ctx, id, Cursor { committed: 0, applied: 0 }) }
}"#,
        ),
    ];

    for (label, bad_fn) in bad_cases {
        let s = Scratch::new(&format!("audit-r3-a5-{label}"));
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            &format!(
                r#"from "core/map" import * as map;
from "core/map" import {{ Map }};
from "platform/effect" import {{ Allocator }};

export struct Cursor {{
    export committed: Int,
    export applied: Int,
    invariant (0 <= self.applied && self.applied <= self.committed),
    transition (self.committed >= old(self.committed)),
    transition (self.applied >= old(self.applied)),
}}

export struct Cluster {{
    export nodes: Map<Int, Cursor>,
}}

{bad_fn}
"#
            ),
        );
        let out = s.buri(&["verify", "--force", "--json", "//lib/m"]);
        assert!(
            !out.status.success(),
            "expected wrapped/multi-param nested map transition `{label}` to fail:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
    }

    // Positive control: multi-param + Result-wrapped valid transition passes.
    assert_lib_verifies(
        "audit-r3-a5-valid-multi-result",
        r#"from "core/map" import * as map;
from "core/map" import { Map };
from "platform/effect" import { Allocator };

export struct Cursor {
    export committed: Int,
    export applied: Int,
    invariant (0 <= self.applied && self.applied <= self.committed),
    transition (self.committed >= old(self.committed)),
    transition (self.applied >= old(self.applied)),
}

export struct Cluster {
    export nodes: Map<Int, Cursor>,
}

export fn advanceValid<C: Allocator>(
    ctx: C, a: Cluster, b: Cluster, id: Int, index: Int,
): Result<Cluster, Str> {
    match (b.nodes.get(id)) {
        .Some(prev) => if (prev.applied <= index && index <= prev.committed) {
            .Ok(Cluster { nodes: b.nodes.insert(ctx, id, Cursor { committed: prev.committed, applied: index }) })
        } else {
            .Err("out of range")
        },
        .None => .Ok(a),
    }
}
"#,
    );
}

#[test]
fn verify_audit_r3_a6_predicate_unfold_checks_requires() {
    // R3-A6: `prove_bool_expr_once` must verify callee `requires` before unfolding
    // a pure boolean predicate.
    let bad = Scratch::new("audit-r3-a6-unchecked-requires-bad");
    bad.write("lib/m/BUILD.buri", "library {}\n");
    bad.write(
        "lib/m/lib.buri",
        r#"fn guardedTrue(x: Int): Bool
    requires (x > 0)
{
    true
}

export fn badCaller(x: Int): Int
    ensures (guardedTrue(x))
{
    0
}
"#,
    );
    let out = bad.buri(&["verify", "--force", "--json", "//lib/m"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !out.status.success() && stdout.contains("\"status\":\"refuted\""),
        "expected unfolding predicate with unproved requires to fail:\nstdout:\n{stdout}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stderr),
    );

    // Positive control: when caller proves `x > 0`, unfolding succeeds.
    assert_lib_verifies(
        "audit-r3-a6-checked-requires-ok",
        r#"fn guardedTrue(x: Int): Bool
    requires (x > 0)
{
    true
}

export fn goodCaller(x: Int): Int
    requires (x > 0)
    ensures (guardedTrue(x))
{
    0
}
"#,
    );
}

#[test]
fn verify_audit_r3_a7_negated_and_and_trap_free_overflow_and_calls() {
    // R3-A7(a): `prove_negated_bool_expr_once` for `And` must require `lhs` to be trap-free.
    // R3-A7(b): `expr_is_trap_free` must check integer overflow (`Add`/`Sub`/`Mul`/`Neg`)
    //           and must not assume arbitrary `CallFn` is trap-free.
    let bad_cases: &[(&str, &str)] = &[
        (
            "negated-and-div-zero",
            r#"export fn badNegAnd(x: Int): Int
    ensures (!((1 / x == 0) && false))
{
    0
}"#,
        ),
        (
            "or-lhs-add-overflow",
            r#"export fn badAddOverflow(x: Int): Int
    ensures (((x + 1) == 0) || true)
{
    0
}"#,
        ),
        (
            "or-lhs-neg-overflow",
            r#"export fn badNegOverflow(x: Int): Int
    ensures (((-x) == 0) || true)
{
    0
}"#,
        ),
        (
            "or-lhs-trappy-call",
            r#"fn trappy(x: Int): Bool {
    1 / x == 0
}

export fn badTrappyCall(x: Int): Int
    ensures (trappy(x) || true)
{
    0
}"#,
        ),
        (
            "or-lhs-call-unproved-requires",
            r#"fn reqPred(x: Int): Bool
    requires (x > 0)
{
    x > 0
}

export fn badReqCall(x: Int): Int
    ensures (reqPred(x) || true)
{
    0
}"#,
        ),
        (
            "or-lhs-call-depth-limit",
            r#"fn d1(x: Int): Bool { x > 0 }
fn d2(x: Int): Bool { d1(x) }
fn d3(x: Int): Bool { d2(x) }

export fn badDeepCall(x: Int): Int
    ensures (d3(x) || true)
{
    0
}"#,
        ),
        (
            "or-lhs-call-bad-arg",
            r#"fn safePred(x: Int): Bool {
    x > 0
}

export fn badCallArg(x: Int): Int
    ensures (safePred(1 / x) || true)
{
    0
}"#,
        ),
    ];

    for (label, src) in bad_cases {
        let s = Scratch::new(&format!("audit-r3-a7-{label}"));
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["verify", "--force", "--json", "//lib/m"]);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            !out.status.success() && stdout.contains("\"status\":\"refuted\""),
            "expected `{label}` to be refuted:\nstdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr),
        );
    }

    // Positive controls: bounded arithmetic, trap-free builtins, and trap-free pure callees pass.
    assert_lib_verifies(
        "audit-r3-a7-trap-free-ok",
        r#"fn safePred(x: Int): Bool {
    x > 0
}

export fn goodBoundedArith(x: Int, xs: [Int]): Int
    requires (-10 <= x && x <= 10)
    ensures (((x + 1) == 0) || true)
    ensures (((-x) == 0) || true)
    ensures (safePred(x) || true)
    ensures (xs.length() == 0 || true)
    ensures (!((x > 0) && false))
{
    0
}
"#,
    );
}

#[test]
fn verify_audit_r3_b1_circular_contract_dependencies_rejected() {
    // R3-B1: Mutual lemmas/functions referencing each other in `ensures` / `requires`
    // must be treated as unverified intra-SCC edges and must not assume same-cycle
    // `ensures`, preventing circular proofs of `ensures (false)`.
    assert_lib_fails_verify(
        "r3-b1-mutual-ensures-false",
        r#"export lemma f(n: Int)
    decreases (n)
    ensures ({ let () = g(n); false })
{
    ()
}

export lemma g(n: Int)
    decreases (n)
    ensures ({ let () = f(n); false })
{
    ()
}
"#,
    );

    assert_lib_fails_verify(
        "r3-b1-mutual-contract-fn-ensures-false",
        r#"export fn f(n: Int): Int
    decreases (n)
    ensures (g(n) == 0 && false)
{
    0
}

export fn g(n: Int): Int
    decreases (n)
    ensures (f(n) == 0 && false)
{
    0
}
"#,
    );

    // Acyclic contract dependency continues to verify.
    assert_lib_verifies(
        "r3-b1-acyclic-contract-ok",
        r#"export fn helper(n: Int): Int
    ensures (return == n)
{
    n
}

export fn caller(n: Int): Int
    ensures (return == helper(n))
{
    n
}
"#,
    );
}

#[test]
fn verify_audit_r3_b2_struct_invariant_cycles_rejected() {
    // R3-B2: `cycles.rs` must collect callees from `struct` invariants for all
    // reachable struct types (parameters, returns, locals, StructLit, StructUpdate),
    // rejecting invisible cycles `f -> S.invariant -> g -> f` proving `ensures (false)`.
    assert_lib_fails_verify(
        "r3-b2-struct-lit-inv-cycle",
        r#"export struct S {
    export x: Int,
    invariant (g(self.x) == 0),
}

export fn f(n: Int): Int
    ensures (false)
{
    let s = S { x: n };
    s.x
}

export fn g(n: Int): Int
    ensures (return == 0)
{
    let _ = f(n);
    0
}
"#,
    );

    assert_lib_fails_verify(
        "r3-b2-struct-param-inv-self-cycle",
        r#"export struct Boxed {
    export v: Int,
    invariant (bad(self) == 0),
}

export fn bad(b: Boxed): Int
    ensures (false)
{
    b.v
}
"#,
    );
}

#[test]
fn verify_audit_r3_b3_unmeasured_mutual_cycle_flags_measured_peer() {
    // R3-B3: In a mutual cycle `{f, g}` where `f` declares `decreases (n)` + `ensures`
    // and `g` has no contracts, `f` must still be marked in `unmeasured_cycle` AND
    // `check_mutual_recursive_call(f, g)` must fail instead of silently returning.
    assert_lib_fails_verify(
        "r3-b3-measured-peer-of-unmeasured-mutual-cycle",
        r#"export fn f(n: Int): Int
    requires (n >= 0)
    decreases (n)
    ensures (return >= 0)
{
    if (n <= 0) { 0 } else { g(n - 1) }
}

export fn g(n: Int): Int {
    if (n <= 0) { 0 } else { f(n) }
}
"#,
    );
}

#[test]
fn verify_audit_r3_b4_mutual_decreases_without_ensures_tracked() {
    // R3-B4: `scc_requires_tracking` must track cyclic SCCs where functions declare
    // `decreases` / `recurses` even without `ensures` or `lemma`.
    assert_lib_fails_verify(
        "r3-b4-mutual-decreases-nondecreasing",
        r#"export fn ping(n: Int): Int
    requires (n >= 0)
    decreases (n)
{
    if (n <= 0) { 0 } else { pong(n) }
}

export fn pong(n: Int): Int
    requires (n >= 0)
    decreases (n)
{
    if (n <= 0) { 0 } else { ping(n) }
}
"#,
    );

    assert_lib_fails_verify(
        "r3-b4-mutual-decreases-missing-on-peer",
        r#"export fn ping(n: Int): Int
    requires (n >= 0)
    decreases (n)
{
    if (n <= 0) { 0 } else { pong(n - 1) }
}

export fn pong(n: Int): Int {
    if (n <= 0) { 0 } else { ping(n) }
}
"#,
    );

    // Valid mutually decreasing functions without `ensures` verify cleanly.
    assert_lib_verifies(
        "r3-b4-mutual-decreases-valid",
        r#"export fn ping(n: Int): Int
    requires (n >= 0)
    decreases (n)
{
    if (n <= 0) { 0 } else { pong(n - 1) }
}

export fn pong(n: Int): Int
    requires (n >= 0)
    decreases (n)
{
    if (n <= 0) { 0 } else { ping(n - 1) }
}
"#,
    );
}

#[test]
fn verify_audit_r3_b5_refinement_evaluates_and_or_template_ctx_subexprs() {
    // R3-B5: `refinement.rs` must evaluate sub-expressions of `And`, `Or`, `Template`,
    // `CtxLit`, and `CtxGet` instead of returning `fresh_var()` unchecked.
    assert_lib_verifies(
        "r3-b5-valid-and-or-template",
        r#"export fn safeAnd(x: Int): Bool {
    let b = (x != 0) && (10 / x > 0);
    b
}

export fn safeOr(x: Int): Bool {
    let b = (x == 0) || (10 / x > 0);
    b
}

export fn safeTemplate(x: Int): Template {
    let s = "val=${x / 2}";
    s
}

refinement OkSubexprs {
    project(x: Int): Int { x }
    step checkAnd(x: Int) requires (0 <= x && x <= 100) ensures ({ let _ = safeAnd(x); true });
    step checkOr(x: Int) requires (0 <= x && x <= 100) ensures ({ let _ = safeOr(x); true });
    step checkTemplate(x: Int) requires (0 <= x && x <= 100) ensures ({ let _ = safeTemplate(x); true });
}
"#,
    );

    // Valid CtxLit and CtxGet in a native entry (`main`, where `context { ... }` is permitted).
    {
        let s = Scratch::new("r3-b5-valid-ctx");
        write_native_app(
            &s,
            r#"from "native" import { NativeHost };
from "platform/effect" import { Allocator };

export fn main(host: NativeHost): Result<(), Str> {
    let c1 = context { Allocator: { let _ = 10 / 2; host.alloc } };
    let _c2 = context { ..c1 };
    .Ok(())
}

refinement OkCtx {
    project(x: Int): Int { x }
    step checkCtx(host: NativeHost) ensures ({ let () = main(host).ignore(); true });
}
"#,
        );
        let out = s.buri(&["verify", "//cmd/app"]);
        assert!(
            out.status.success(),
            "r3-b5-valid-ctx: expected buri verify to pass:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
    }

    for (tag, src) in [
        (
            "r3-b5-and-div-zero",
            r#"export fn badAnd(x: Int, y: Int): Bool {
    let b = (x >= 0) && (10 / y > 0);
    b
}
refinement R {
    project(x: Int): Int { x }
    step bad(x: Int, y: Int) ensures ({ let _ = badAnd(x, y); true });
}
"#,
        ),
        (
            "r3-b5-or-div-zero",
            r#"export fn badOr(x: Int, y: Int): Bool {
    let b = (x > 0) || (10 / y > 0);
    b
}
refinement R {
    project(x: Int): Int { x }
    step bad(x: Int, y: Int) ensures ({ let _ = badOr(x, y); true });
}
"#,
        ),
        (
            "r3-b5-template-div-zero",
            r#"export fn badTemplate(y: Int): Template {
    let s = "val=${10 / y}";
    s
}
refinement R {
    project(x: Int): Int { x }
    step bad(y: Int) ensures ({ let _ = badTemplate(y); true });
}
"#,
        ),
    ] {
        let s = Scratch::new(tag);
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["verify", "//lib/m"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success()
                && stderr.contains("division or remainder by zero or signed MIN / -1"),
            "{tag}: expected div-by-zero failure, got:\nstdout:\n{}\nstderr:\n{stderr}",
            String::from_utf8_lossy(&out.stdout),
        );
    }

    // Negative CtxLit and CtxGet tests in a native entry (`main`).
    for (tag, src) in [
        (
            "r3-b5-ctxlit-div-zero",
            r#"from "native" import { NativeHost };
from "platform/effect" import { Allocator };

export fn main(host: NativeHost): Result<(), Str> {
    let y = 0;
    let _c = context { Allocator: { let _ = 10 / y; host.alloc } };
    .Ok(())
}
refinement R {
    project(x: Int): Int { x }
    step bad(host: NativeHost) ensures ({ let () = main(host).ignore(); true });
}
"#,
        ),
        (
            "r3-b5-ctxget-div-zero",
            r#"from "native" import { NativeHost };
from "platform/effect" import { Allocator };

export fn main(host: NativeHost): Result<(), Str> {
    let y = 0;
    let c1 = context { Allocator: host.alloc };
    let _c2 = context { ..({ let _ = 10 / y; c1 }) };
    .Ok(())
}
refinement R {
    project(x: Int): Int { x }
    step bad(host: NativeHost) ensures ({ let () = main(host).ignore(); true });
}
"#,
        ),
    ] {
        let s = Scratch::new(tag);
        write_native_app(&s, src);
        let out = s.buri(&["verify", "//cmd/app"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success()
                && stderr.contains("division or remainder by zero or signed MIN / -1"),
            "{tag}: expected div-by-zero failure, got:\nstdout:\n{}\nstderr:\n{stderr}",
            String::from_utf8_lossy(&out.stdout),
        );
    }
}

#[test]
fn verify_lean_r3_c1_rejects_unsupported_local_primitives() {
    // R3-C1: Functions with supported signatures (`() -> Bool`) that use
    // unsupported local primitive types (`I32`, `F32`, etc.) must fail Lean 4
    // export explicitly instead of silently emitting wrong Lean semantics
    // (e.g. `Int.ediv` for `I32` division).
    let cases = [
        (
            "i32-div",
            r#"export fn badI32Div(): Bool {
    let a: I32 = -7;
    let b: I32 = 2;
    a / b == -4
}
"#,
            "primitive type `I32` is not supported in Lean 4 export",
        ),
        (
            "i32-neg",
            r#"export fn badI32Neg(): Bool {
    let a: I32 = 5;
    let b: I32 = -a;
    b == -5
}
"#,
            "primitive type `I32` is not supported in Lean 4 export",
        ),
        (
            "f32-lit",
            r#"export fn badF32(): Bool {
    let x: F32 = 1.5;
    let y: F32 = -x;
    y < x
}
"#,
            "primitive type `F32` is not supported in Lean 4 export",
        ),
    ];

    for (label, src, expected_err) in cases {
        let s = Scratch::new(&format!("verify-lean-r3-c1-{label}"));
        s.write(
            "probe/BUILD.buri",
            r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.ok"]
    }
}
"#,
        );
        s.write("probe/lib.buri", src);
        s.write(
            "probe/Proof.lean",
            "import Generated\nnamespace Probe\ntheorem ok : True := trivial\nend Probe\n",
        );
        let out = s.buri(&["verify", "--force", "--lean", "//probe"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && stderr.contains(expected_err),
            "expected `{label}` to fail Lean export with `{expected_err}`, got:\nstdout:\n{}\nstderr:\n{stderr}",
            String::from_utf8_lossy(&out.stdout),
        );
    }
}

#[test]
fn verify_lean_r3_c2_forall_and_param_nested_domain_bounds() {
    // R3-C2: `forall` and obligation parameters must enforce struct invariants
    // and nested 64-bit integer domain bounds across tuples, structs, Option,
    // Result, List/Array, and non-recursive enums, and explicitly reject
    // recursive types whose domain bounds cannot be finitely expressed.
    let s = Scratch::new("verify-lean-r3-c2-positive");
    s.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.ok"]
    }
}
"#,
    );
    s.write(
        "probe/lib.buri",
        r#"export struct Pos {
    export x: Int,
    invariant (self.x > 0),
}

export struct Flag {
    export b: Bool,
}

export struct Pair<T> {
    export a: T,
    export b: T,
}

export enum Color {
    Red,
    Green,
}

export enum Val {
    Empty,
    Num(Int),
    Bit(Bool),
    Both(Int, Bool),
}

export fn boundedAll(
    p: Pos,
    f: Flag,
    pi: Pair<Int>,
    pb: Pair<Bool>,
    t2: (Int, Int),
    t1: (Int, Bool),
    t0: (Bool, Bool),
    oi: Option<Int>,
    ob: Option<Bool>,
    rib: Result<Int, Bool>,
    rbi: Result<Bool, Int>,
    rbb: Result<Bool, Bool>,
    li: [Int],
    lb: [Bool],
    c: Color,
    v: Val,
    u: (),
): Bool
    ensures posOk (forall (q: Pos) (q.x > 0))
    ensures tupOk (forall (t: (Int, Int)) (t.0 <= 9223372036854775807))
    ensures optOk (forall (o: Option<Int>) (true))
    ensures resOk (forall (r: Result<Int, Bool>) (true))
    ensures listOk (forall (xs: [Int]) (true))
    ensures enumOk (forall (ev: Val) (true))
{
    true
}
"#,
    );
    s.write(
        "probe/Proof.lean",
        r#"import Generated
namespace Probe
theorem ok :
    Generated.boundedAll_posOk_obligation ∧
    Generated.boundedAll_tupOk_obligation ∧
    Generated.boundedAll_optOk_obligation ∧
    Generated.boundedAll_resOk_obligation ∧
    Generated.boundedAll_listOk_obligation ∧
    Generated.boundedAll_enumOk_obligation := by
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_⟩
  · intro p f pi pb t2 t1 t0 oi ob rib rbi rbb li lb c v u _ _ _ _ _ _ _ _ _ _ q hq
    exact hq.1
  · intro p f pi pb t2 t1 t0 oi ob rib rbi rbb li lb c v u _ _ _ _ _ _ _ _ _ _ t ht
    exact ht.1.2
  · intro p f pi pb t2 t1 t0 oi ob rib rbi rbb li lb c v u _ _ _ _ _ _ _ _ _ _ o _
    trivial
  · intro p f pi pb t2 t1 t0 oi ob rib rbi rbb li lb c v u _ _ _ _ _ _ _ _ _ _ r _
    trivial
  · intro p f pi pb t2 t1 t0 oi ob rib rbi rbb li lb c v u _ _ _ _ _ _ _ _ _ _ xs _
    trivial
  · intro p f pi pb t2 t1 t0 oi ob rib rbi rbb li lb c v u _ _ _ _ _ _ _ _ _ _ ev _
    trivial
end Probe
"#,
    );
    run_verify_lean_expect_ok(&s, &["verify", "--force", "--lean", "//probe"]);

    let gen = std::fs::read_to_string(s.root.join(".buri/cache/lean/pkg_probe/Generated.lean"))
        .expect("Generated.lean");
    assert!(
        gen.contains("Pos_invariant q")
            && gen.contains("buriInI64 (q).x")
            && gen.contains("buriInI64 (t).1")
            && gen.contains("Option.some __v0 => (buriInI64 __v0)")
            && gen.contains("Result.Ok __ok0 => (buriInI64 __ok0)")
            && gen.contains("∀ __e0 ∈ xs, (buriInI64 __e0)")
            && gen.contains("Val.Num __f0_0 => (buriInI64 __f0_0)"),
        "expected nested domain predicates in Generated.lean, got:\n{gen}"
    );

    // Real `lake` soundness regression: `forall (p: Pos) (p.x > 0)` and
    // `forall (t: (Int, Int)) (t.0 <= i64::MAX)` are TRUE in Buri, so neither
    // may be used in `requires` to derive `False` in Lean!
    if lake_is_on_path() {
        let s_sound = Scratch::new("verify-lean-r3-c2-soundness");
        s_sound.write(
            "probe/BUILD.buri",
            r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.exploit"]
    }
}
"#,
        );
        s_sound.write(
            "probe/lib.buri",
            r#"export struct Pos {
    export x: Int,
    invariant (self.x > 0),
}

export fn posVacuous(): Bool
    requires (forall (p: Pos) (p.x > 0))
    ensures bad (false)
{
    false
}

export fn tupleVacuous(): Bool
    requires (forall (t: (Int, Int)) (t.0 <= 9223372036854775807))
    ensures bad (false)
{
    false
}
"#,
        );
        let unsound_proofs = [
            r#"import Generated
namespace Probe
theorem exploit : Generated.posVacuous_bad_obligation := by
  intro h
  have h0 := h (Generated.Pos.mk 0)
  omega
end Probe
"#,
            r#"import Generated
namespace Probe
theorem exploit : Generated.tupleVacuous_bad_obligation := by
  intro h
  have h0 := h (9223372036854775808, 0)
  omega
end Probe
"#,
        ];
        for proof in unsound_proofs {
            s_sound.write("probe/Proof.lean", proof);
            let out = s_sound.buri(&["verify", "--force", "--lean", "//probe"]);
            assert!(
                !out.status.success(),
                "unsound vacuity proof must fail in Lean:\n{proof}\nstdout:\n{}\nstderr:\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr),
            );
        }
    }

    // Recursive enum with integer payload in `forall` and obligation param must
    // fail explicitly instead of silently dropping domain bounds.
    let s_rec = Scratch::new("verify-lean-r3-c2-recursive");
    s_rec.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.ok"]
    }
}
"#,
    );
    s_rec.write(
        "probe/lib.buri",
        r#"export enum IntList {
    Nil,
    Cons(Int, IntList),
}

export fn badRec(xs: IntList): Bool
    ensures (forall (ys: IntList) (true))
{
    true
}
"#,
    );
    s_rec.write(
        "probe/Proof.lean",
        "import Generated\nnamespace Probe\ntheorem ok : True := trivial\nend Probe\n",
    );
    let out_rec = s_rec.buri(&["verify", "--force", "--lean", "//probe"]);
    let stderr_rec = String::from_utf8_lossy(&out_rec.stderr);
    assert!(
        !out_rec.status.success()
            && stderr_rec.contains("recursive type `IntList` with domain bounds"),
        "expected recursive enum domain bound rejection, got:\nstdout:\n{}\nstderr:\n{stderr_rec}",
        String::from_utf8_lossy(&out_rec.stdout),
    );
}

#[test]
fn verify_cache_r3_c3_invalidates_on_helper_non_termination() {
    // R3-C3: Editing a helper's body to become non-terminating (keeping its
    // signature and `ensures` identical) must invalidate a calling `lemma`'s
    // cache entry instead of returning a stale false-green cache hit.
    let s = Scratch::new("verify-cache-r3-c3-termination");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"export fn helper(x: Int): Int
    ensures (return >= 0)
{
    if (x >= 0) { x } else { 0 }
}

lemma check(x: Int)
    ensures (helper(x) >= 0)
{}
"#,
    );
    let out1 = s.buri(&["verify", "--json", "//lib/m"]);
    assert!(
        out1.status.success(),
        "initial verification should succeed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out1.stdout),
        String::from_utf8_lossy(&out1.stderr),
    );

    // Make `helper` non-terminating while preserving its exact signature and ensures.
    s.write(
        "lib/m/lib.buri",
        r#"export fn helper(x: Int): Int
    ensures (return >= 0)
{
    helper(x)
}

lemma check(x: Int)
    ensures (helper(x) >= 0)
{}
"#,
    );
    let out2 = s.buri(&["verify", "--json", "//lib/m"]);
    assert!(
        !out2.status.success(),
        "editing helper to be non-terminating must invalidate lemma cache and fail:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out2.stdout),
        String::from_utf8_lossy(&out2.stderr),
    );
}

#[test]
fn verify_cache_r3_c4_invalidates_on_effect_impl_and_trait_effect_change() {
    // R3-C4: Adding an `effect` impl for a struct (`con_carries_effect`) or
    // changing a `CallTrait` trait to an `effect` (`trait_.is_effect`) must
    // invalidate cached `onCrash` proofs instead of returning a stale green hit.

    // 1. Adding `impl Stdout for Handle` makes `Handle` carry an effect.
    let s1 = Scratch::new("verify-cache-r3-c4-con-effect");
    s1.write("lib/m/BUILD.buri", "library {}\n");
    s1.write(
        "lib/m/lib.buri",
        r#"from "core/fs" import { Path };
from "platform/effect" import { Stdout };

export struct Handle {
    export id: Int,
}

export fn run(ctx: Handle, f: fn(Handle) => (), _p: Path): ()
    onCrash durable (true)
{
    f(ctx)
}
"#,
    );
    let out1 = s1.buri(&["verify", "--json", "//lib/m"]);
    assert!(
        out1.status.success(),
        "initial pure Handle onCrash should succeed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out1.stdout),
        String::from_utf8_lossy(&out1.stderr),
    );

    s1.write(
        "lib/m/lib.buri",
        r#"from "core/fs" import { IoError, Path };
from "platform/effect" import { Stdout };

export struct Handle {
    export id: Int,
}

impl Stdout for Handle {
    fn print(self, _text: Template): Result<(), IoError> { .Ok(()) }
    fn println(self, _text: Template): Result<(), IoError> { .Ok(()) }
    fn writeBytes(self, _bytes: [U8]): Result<(), IoError> { .Ok(()) }
}

export fn run(ctx: Handle, f: fn(Handle) => (), _p: Path): ()
    onCrash durable (true)
{
    f(ctx)
}
"#,
    );
    let out2 = s1.buri(&["verify", "--json", "//lib/m"]);
    let stdout2 = String::from_utf8_lossy(&out2.stdout);
    assert!(
        !out2.status.success() && stdout2.contains("\"status\":\"refuted\""),
        "adding effect impl for Handle must invalidate onCrash cache and refute:\nstdout:\n{stdout2}\nstderr:\n{}",
        String::from_utf8_lossy(&out2.stderr),
    );

    // 2. Changing `trait Sink` to `effect Sink` on a `CallTrait` call.
    let s2 = Scratch::new("verify-cache-r3-c4-trait-effect");
    s2.write(
        "platform/effect/sink/BUILD.buri",
        "library {\n    visibility: [\"//visibility:public\"]\n    testing {}\n}\n",
    );
    s2.write(
        "platform/effect/sink/testing/lib.buri",
        r#"from "//platform/effect/sink" import { Sink };

export struct TestSink {}

impl Sink for TestSink {
    fn ping(self): () {}
}
"#,
    );
    s2.write(
        "platform/effect/sink/lib.buri",
        r#"from "core/fs" import { Path };

export trait Sink {
    fn ping(self): ();
}

export fn run<C: Sink>(ctx: C, _p: Path): ()
    onCrash durable (true)
{
    ctx.ping()
}
"#,
    );
    let out3 = s2.buri(&["verify", "--json", "//platform/effect/sink"]);
    assert!(
        out3.status.success(),
        "initial pure trait CallTrait onCrash should succeed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out3.stdout),
        String::from_utf8_lossy(&out3.stderr),
    );

    s2.write(
        "platform/effect/sink/lib.buri",
        r#"from "core/fs" import { Path };

export effect Sink {
    fn ping(self): ();
}

export fn run<C: Sink>(ctx: C, _p: Path): ()
    onCrash durable (true)
{
    ctx.ping()
}
"#,
    );
    let out4 = s2.buri(&["verify", "--json", "//platform/effect/sink"]);
    let stdout4 = String::from_utf8_lossy(&out4.stdout);
    assert!(
        !out4.status.success() && stdout4.contains("\"status\":\"refuted\""),
        "changing trait Sink to effect Sink must invalidate onCrash cache and refute:\nstdout:\n{stdout4}\nstderr:\n{}",
        String::from_utf8_lossy(&out4.stderr),
    );

    // 3. Exercise unfolded helper with multiple traits in cache.
    let s3 = Scratch::new("verify-cache-r3-c4-ctx-traits");
    s3.write("lib/m/BUILD.buri", "library {}\n");
    s3.write(
        "lib/m/lib.buri",
        r#"export trait A {
    fn fa(self): Int;
}

export trait B {
    fn fb(self): Int;
}

export struct S {
    export v: Int,
}

impl A for S {
    fn fa(self): Int { self.v }
}

impl B for S {
    fn fb(self): Int { self.v }
}

fn helper<T: A + B>(x: T): Int {
    x.fa() + x.fb()
}

export fn useTraits<T: A + B>(x: T): Int
    ensures (return >= 0 || return < 0)
{
    helper(x)
}
"#,
    );
    let out5 = s3.buri(&["verify", "--json", "//lib/m"]);
    assert!(
        out5.status.success(),
        "ctx + multiple traits cache test should succeed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out5.stdout),
        String::from_utf8_lossy(&out5.stderr),
    );
}

#[test]
fn verify_audit_r3_d1_js_implemented_return_invariant_guarded() {
    // R3-D1: Values returned from `js_implemented` platform methods must be
    // checked against struct invariants in `--release`, and proof-only
    // invariants on their return types must be rejected at build time.
    let s = Scratch::new("audit-r3-d1-js-impl-return-guard");
    s.write(
        "lib/types/BUILD.buri",
        "library {\n    visibility: [\"//visibility:public\"]\n}\n",
    );
    s.write(
        "lib/types/lib.buri",
        r#"export struct SafeIdx {
    export idx: Int,
    invariant (0 <= self.idx && self.idx < 4),
}
"#,
    );
    s.write(
        "platform/api/BUILD.buri",
        r#"platform {
    dependencies: ["//lib/types"]

    entry {
        name: "api"
        backend: JS
        js: "api.mjs"
        handlers: ["useAsync", "useSync", "useRes"]
    }
}
"#,
    );
    s.write(
        "platform/api/platform.buri",
        r#"from "//lib/types" import { SafeIdx };

export struct HostIdx {}

impl HostIdx {
    export fn getIdx(self, bad: Bool): SafeIdx;
    export fn getIdxSync(self, bad: Bool): SafeIdx;
    export fn getIdxRes(self, bad: Bool): Result<SafeIdx, Str>;
    export fn ping(self): Int;
}

export struct ApiHost {
    export src: HostIdx,
}

export fn useAsync(host: ApiHost, bad: Bool): Int;
export fn useSync(host: ApiHost, bad: Bool): Int;
export fn useRes(host: ApiHost, bad: Bool): Int;
"#,
    );
    s.write(
        "platform/api/api.mjs",
        r#"import { useAsync, useSync, useRes } from "buri:program";

export const HostIdx = {
    getIdx: async (_self, bad) => ({ idx: bad ? 99n : 2n }),
    getIdxSync: (_self, bad) => ({ idx: bad ? 99n : 1n }),
    getIdxRes: async (_self, bad) => ({ idx: bad ? -1n : 3n }),
    ping: (_self) => 0n,
};

export default { useAsync, useSync, useRes };
"#,
    );
    s.write(
        "cmd/app/BUILD.buri",
        r#"binary {
    dependencies: ["//lib/types", "//platform/api"]
    outputs: [
        { platform: "//platform/api" },
    ]
}
"#,
    );
    s.write(
        "cmd/app/main.buri",
        r#"from "//lib/types" import { SafeIdx };
from "//platform/api" import { ApiHost };

fn readAt(s: SafeIdx): Int {
    [10, 20, 30, 40].at(s.idx)
}

export fn useAsync(host: ApiHost, bad: Bool): Int {
    readAt(host.src.getIdx(bad))
}

export fn useSync(host: ApiHost, bad: Bool): Int {
    readAt(host.src.getIdxSync(bad)) + host.src.ping()
}

export fn useRes(host: ApiHost, bad: Bool): Int {
    match (host.src.getIdxRes(bad)) {
        .Ok(s) => readAt(s),
        .Err(_) => 0,
    }
}
"#,
    );

    let build = s.buri(&["build", "--release", "//cmd/app"]);
    assert!(
        build.status.success(),
        "expected release JS build to succeed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr),
    );

    s.write(
        "drive.mjs",
        r#"import api from "./.buri/out/platform/api/cmd/app/api.mjs";

async function expectInv(label, fn) {
    let threw = false;
    try {
        await fn();
    } catch (e) {
        threw = true;
        const msg = String(e && e.message ? e.message : e);
        if (!msg.includes("struct invariant violated")) {
            throw new Error(`${label}: expected 'struct invariant violated', got '${msg}'`);
        }
    }
    if (!threw) {
        throw new Error(`${label}: expected invariant throw, but succeeded`);
    }
}

if (await api.useAsync(false) !== 30n) throw new Error("useAsync ok failed");
if (await api.useSync(false) !== 20n) throw new Error("useSync ok failed");
if (await api.useRes(false) !== 40n) throw new Error("useRes ok failed");

await expectInv("useAsync bad", () => api.useAsync(true));
await expectInv("useSync bad", () => api.useSync(true));
await expectInv("useRes bad", () => api.useRes(true));

console.log("ok");
"#,
    );

    let run = Command::new("node")
        .arg("drive.mjs")
        .current_dir(&s.root)
        .output()
        .expect("run node drive.mjs");
    assert!(
        run.status.success(),
        "js_implemented return guard driver failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr),
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "ok");

    // Proof-only invariant on a `js_implemented` return type must be rejected.
    let s2 = Scratch::new("audit-r3-d1-js-impl-proof-only");
    s2.write(
        "lib/types/BUILD.buri",
        "library {\n    visibility: [\"//visibility:public\"]\n}\n",
    );
    s2.write(
        "lib/types/lib.buri",
        r#"export struct AllPos {
    export xs: [Int],
    invariant (forall (i: Int) (0 <= i && i < self.xs.length() => self.xs.at(i) > 0)),
}
"#,
    );
    s2.write(
        "platform/api/BUILD.buri",
        r#"platform {
    dependencies: ["//lib/types"]

    entry {
        name: "api"
        backend: JS
        js: "api.mjs"
        handlers: ["run"]
    }
}
"#,
    );
    s2.write(
        "platform/api/platform.buri",
        r#"from "//lib/types" import { AllPos };

export struct HostPos {}

impl HostPos {
    export fn getPos(self): AllPos;
}

export struct ApiHost {
    export src: HostPos,
}

export fn run(host: ApiHost): Int;
"#,
    );
    s2.write(
        "platform/api/api.mjs",
        r#"import { run } from "buri:program";
export const HostPos = { getPos: async (_self) => ({ xs: [] }) };
export default { run };
"#,
    );
    s2.write(
        "cmd/app/BUILD.buri",
        r#"binary {
    dependencies: ["//lib/types", "//platform/api"]
    outputs: [
        { platform: "//platform/api" },
    ]
}
"#,
    );
    s2.write(
        "cmd/app/main.buri",
        r#"from "//platform/api" import { ApiHost };

export fn run(host: ApiHost): Int {
    let p = host.src.getPos();
    p.xs.length()
}
"#,
    );
    let build2 = s2.buri(&["build", "--release", "//cmd/app"]);
    let stderr2 = String::from_utf8_lossy(&build2.stderr);
    assert!(
        !build2.status.success()
            && stderr2.contains("verification-failed")
            && stderr2.contains("proof-only"),
        "expected proof-only invariant on js_implemented return to be rejected:\nstdout:\n{}\nstderr:\n{stderr2}",
        String::from_utf8_lossy(&build2.stdout),
    );
}

#[test]
fn verify_audit_r3_d2_js_crossing_int_width_and_bytes_validated() {
    // R3-D2: JS crossing (`from_js`) must validate integer type + width for all
    // 10 integer widths (including `I128`/`U128` as exact `bigint`, not `Number`)
    // and byte range `0..=255` for `[U8]`.
    let s = Scratch::new("audit-r3-d2-js-crossing-ints");
    s.write(
        "platform/api/BUILD.buri",
        r#"platform {
    entry {
        name: "api"
        backend: JS
        js: "api.mjs"
        handlers: [
            "echoI8", "echoI16", "echoI32", "echoI64", "echoI128",
            "echoU8", "echoU16", "echoU32", "echoU64", "echoU128",
            "echoBytes"
        ]
    }
}
"#,
    );
    s.write(
        "platform/api/platform.buri",
        r#"export fn echoI8(x: I8): I8;
export fn echoI16(x: I16): I16;
export fn echoI32(x: I32): I32;
export fn echoI64(x: I64): I64;
export fn echoI128(x: I128): I128;
export fn echoU8(x: U8): U8;
export fn echoU16(x: U16): U16;
export fn echoU32(x: U32): U32;
export fn echoU64(x: U64): U64;
export fn echoU128(x: U128): U128;
export fn echoBytes(bs: [U8]): [U8];
"#,
    );
    s.write(
        "platform/api/api.mjs",
        r#"import {
    echoI8, echoI16, echoI32, echoI64, echoI128,
    echoU8, echoU16, echoU32, echoU64, echoU128,
    echoBytes,
} from "buri:program";

export default {
    echoI8, echoI16, echoI32, echoI64, echoI128,
    echoU8, echoU16, echoU32, echoU64, echoU128,
    echoBytes,
};
"#,
    );
    s.write(
        "cmd/app/BUILD.buri",
        r#"binary {
    dependencies: ["//platform/api"]
    outputs: [
        { platform: "//platform/api" },
    ]
}
"#,
    );
    s.write(
        "cmd/app/main.buri",
        r#"export fn echoI8(x: I8): I8 { x }
export fn echoI16(x: I16): I16 { x }
export fn echoI32(x: I32): I32 { x }
export fn echoI64(x: I64): I64 { x }
export fn echoI128(x: I128): I128 { x }
export fn echoU8(x: U8): U8 { x }
export fn echoU16(x: U16): U16 { x }
export fn echoU32(x: U32): U32 { x }
export fn echoU64(x: U64): U64 { x }
export fn echoU128(x: U128): U128 { x }
export fn echoBytes(bs: [U8]): [U8] { bs }
"#,
    );

    let build = s.buri(&["build", "--release", "//cmd/app"]);
    assert!(
        build.status.success(),
        "expected release JS build to succeed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr),
    );

    s.write(
        "drive.mjs",
        r#"import api from "./.buri/out/platform/api/cmd/app/api.mjs";

async function expectTrap(label, fn) {
    let threw = false;
    try {
        await fn();
    } catch (e) {
        threw = true;
        if (!e || e.$buri !== true) {
            throw new Error(`${label}: expected Buri abort, got ${e}`);
        }
    }
    if (!threw) {
        throw new Error(`${label}: expected trap, but succeeded`);
    }
}

// Valid boundary values for every integer width (including >2^53 I128/U128).
if (await api.echoI8(-128n) !== -128n || await api.echoI8(127n) !== 127n) throw new Error("I8 ok failed");
if (await api.echoI16(-32768n) !== -32768n || await api.echoI16(32767n) !== 32767n) throw new Error("I16 ok failed");
if (await api.echoI32(-2147483648n) !== -2147483648n || await api.echoI32(2147483647n) !== 2147483647n) throw new Error("I32 ok failed");
if (await api.echoI64(-0x8000000000000000n) !== -0x8000000000000000n || await api.echoI64(0x7fffffffffffffffn) !== 0x7fffffffffffffffn) throw new Error("I64 ok failed");
const i128Min = -(1n << 127n);
const i128Max = (1n << 127n) - 1n;
if (await api.echoI128(i128Min) !== i128Min || await api.echoI128(i128Max) !== i128Max) throw new Error("I128 ok failed");
if (await api.echoU8(0n) !== 0n || await api.echoU8(255n) !== 255n) throw new Error("U8 ok failed");
if (await api.echoU16(0n) !== 0n || await api.echoU16(65535n) !== 65535n) throw new Error("U16 ok failed");
if (await api.echoU32(0n) !== 0n || await api.echoU32(4294967295n) !== 4294967295n) throw new Error("U32 ok failed");
if (await api.echoU64(0n) !== 0n || await api.echoU64(0xffffffffffffffffn) !== 0xffffffffffffffffn) throw new Error("U64 ok failed");
const u128Max = (1n << 128n) - 1n;
if (await api.echoU128(0n) !== 0n || await api.echoU128(u128Max) !== u128Max) throw new Error("U128 ok failed");

const okBytes = await api.echoBytes(new Uint8Array([0, 42, 255]));
if (!(okBytes instanceof Uint8Array) || okBytes.length !== 3 || okBytes[1] !== 42) {
    throw new Error("Bytes ok failed");
}

// Out-of-range and wrong-type values must trap at the boundary.
await expectTrap("I8 lo", () => api.echoI8(-129n));
await expectTrap("I8 hi", () => api.echoI8(128n));
await expectTrap("I16 lo", () => api.echoI16(-32769n));
await expectTrap("I16 hi", () => api.echoI16(32768n));
await expectTrap("I32 lo", () => api.echoI32(-2147483649n));
await expectTrap("I32 hi", () => api.echoI32(2147483648n));
await expectTrap("I64 lo", () => api.echoI64(-0x8000000000000001n));
await expectTrap("I64 hi", () => api.echoI64(0x8000000000000000n));
await expectTrap("I64 number", () => api.echoI64(1));
await expectTrap("I128 lo", () => api.echoI128(i128Min - 1n));
await expectTrap("I128 hi", () => api.echoI128(i128Max + 1n));
await expectTrap("U8 neg", () => api.echoU8(-1n));
await expectTrap("U8 hi", () => api.echoU8(300n));
await expectTrap("U8 number", () => api.echoU8(5));
await expectTrap("U16 neg", () => api.echoU16(-1n));
await expectTrap("U16 hi", () => api.echoU16(65536n));
await expectTrap("U32 neg", () => api.echoU32(-1n));
await expectTrap("U32 hi", () => api.echoU32(4294967296n));
await expectTrap("U64 neg", () => api.echoU64(-1n));
await expectTrap("U64 hi", () => api.echoU64(1n << 64n));
await expectTrap("U128 neg", () => api.echoU128(-1n));
await expectTrap("U128 hi", () => api.echoU128(u128Max + 1n));
await expectTrap("Bytes neg", () => api.echoBytes([-1, 999]));
await expectTrap("Bytes float", () => api.echoBytes([1.5]));
await expectTrap("Bytes null", () => api.echoBytes(null));

console.log("ok");
"#,
    );

    let run = Command::new("node")
        .arg("drive.mjs")
        .current_dir(&s.root)
        .output()
        .expect("run node drive.mjs");
    assert!(
        run.status.success(),
        "js crossing int/bytes validation driver failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr),
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "ok");
}

#[test]
fn verify_audit_r3_d3_parent_invariant_checks_children_first() {
    // R3-D3: `invariant_guard_fn` must validate child struct fields BEFORE
    // evaluating the parent struct's own invariant so any verified helper called
    // by the parent invariant never runs with elided checks on an invalid child.
    let s = Scratch::new("audit-r3-d3-bottom-up-invariant");
    s.write(
        "lib/types/BUILD.buri",
        "library {\n    visibility: [\"//visibility:public\"]\n}\n",
    );
    s.write(
        "lib/types/lib.buri",
        r#"export struct Pos {
    export value: Int,
    invariant (self.value > 0),
}

export fn invDiv(p: Pos): Int {
    100 / p.value
}

export struct Outer {
    export p: Pos,
    invariant (invDiv(self.p) > 0),
}
"#,
    );
    s.write(
        "platform/api/BUILD.buri",
        r#"platform {
    dependencies: ["//lib/types"]

    entry {
        name: "api"
        backend: JS
        js: "api.mjs"
        handlers: ["useOuter"]
    }
}
"#,
    );
    s.write(
        "platform/api/platform.buri",
        r#"from "//lib/types" import { Outer };

export fn useOuter(o: Outer): Int;
"#,
    );
    s.write(
        "platform/api/api.mjs",
        r#"import { useOuter } from "buri:program";
export default { useOuter };
"#,
    );
    s.write(
        "cmd/app/BUILD.buri",
        r#"binary {
    dependencies: ["//lib/types", "//platform/api"]
    outputs: [
        { platform: "//platform/api" },
    ]
}
"#,
    );
    s.write(
        "cmd/app/main.buri",
        r#"from "//lib/types" import { Outer, invDiv };

export fn useOuter(o: Outer): Int {
    invDiv(o.p)
}
"#,
    );

    let build = s.buri(&["build", "--release", "//cmd/app"]);
    assert!(
        build.status.success(),
        "expected release JS build to succeed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr),
    );

    s.write(
        "drive.mjs",
        r#"import api from "./.buri/out/platform/api/cmd/app/api.mjs";

if (await api.useOuter({ p: { value: 5n } }) !== 20n) {
    throw new Error("useOuter valid failed");
}

// Passing `p.value = 0n` MUST fail `Pos`'s invariant ("struct invariant violated")
// rather than crashing inside `invDiv`'s elided division with `RangeError: Division by zero`.
let threw = false;
try {
    await api.useOuter({ p: { value: 0n } });
} catch (e) {
    threw = true;
    const msg = String(e && e.message ? e.message : e);
    if (!msg.includes("struct invariant violated")) {
        throw new Error(`expected 'struct invariant violated' from child guard, got '${msg}'`);
    }
}
if (!threw) {
    throw new Error("expected invariant throw for invalid child");
}

console.log("ok");
"#,
    );

    let run = Command::new("node")
        .arg("drive.mjs")
        .current_dir(&s.root)
        .output()
        .expect("run node drive.mjs");
    assert!(
        run.status.success(),
        "bottom-up invariant guard driver failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr),
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "ok");
}

#[test]
fn verify_audit_r4_d2_js_crossing_same_and_containers_validated() {
    // R4-D2: JS crossing (`from_js`) must validate `Crossing::Same` (`Bool`,
    // `Str`, `F32`, `F64`) and containers (`[T]`, tuples, structs, `Option`)
    // at runtime with `$abort` instead of short-circuiting on `is_same()` or
    // trusting JS shapes.
    let s = Scratch::new("audit-r4-d2-js-crossing-same");
    s.write(
        "lib/types/BUILD.buri",
        "library {\n    visibility: [\"//visibility:public\"]\n}\n",
    );
    s.write(
        "lib/types/lib.buri",
        r#"export struct Item {
    export label: Str,
    export flag: Bool,
}
"#,
    );
    s.write(
        "platform/api/BUILD.buri",
        r#"platform {
    dependencies: ["//lib/types"]

    entry {
        name: "api"
        backend: JS
        js: "api.mjs"
        handlers: [
            "checkBool", "echoStr", "echoF32", "echoF64",
            "firstStr", "echoPair", "echoSameTuple", "echoItem", "echoOptBool"
        ]
    }
}
"#,
    );
    s.write(
        "platform/api/platform.buri",
        r#"from "//lib/types" import { Item };

export fn checkBool(b: Bool): Int;
export fn echoStr(s: Str): Str;
export fn echoF32(x: F32): F32;
export fn echoF64(x: F64): F64;
export fn firstStr(xs: [Str]): Str;
export fn echoPair(p: (Int, Int)): (Int, Int);
export fn echoSameTuple(t: (Str, Bool)): (Str, Bool);
export fn echoItem(it: Item): Item;
export fn echoOptBool(o: Option<Bool>): Option<Bool>;
"#,
    );
    s.write(
        "platform/api/api.mjs",
        r#"import {
    checkBool, echoStr, echoF32, echoF64,
    firstStr, echoPair, echoSameTuple, echoItem, echoOptBool,
} from "buri:program";

export default {
    checkBool, echoStr, echoF32, echoF64,
    firstStr, echoPair, echoSameTuple, echoItem, echoOptBool,
};
"#,
    );
    s.write(
        "cmd/app/BUILD.buri",
        r#"binary {
    dependencies: ["//lib/types", "//platform/api"]
    outputs: [
        { platform: "//platform/api" },
    ]
}
"#,
    );
    s.write(
        "cmd/app/main.buri",
        r#"from "//lib/types" import { Item };

export fn checkBool(b: Bool): Int
    ensures (return == 1)
{
    if (b == true || b == false) {
        1
    } else {
        0
    }
}

export fn echoStr(s: Str): Str { s }
export fn echoF32(x: F32): F32 { x }
export fn echoF64(x: F64): F64 { x }

export fn firstStr(xs: [Str]): Str
    requires (xs.length() > 0)
{
    xs.at(0)
}

export fn echoPair(p: (Int, Int)): (Int, Int) { p }
export fn echoSameTuple(t: (Str, Bool)): (Str, Bool) { t }
export fn echoItem(it: Item): Item { it }
export fn echoOptBool(o: Option<Bool>): Option<Bool> { o }
"#,
    );

    let build = s.buri(&["build", "--release", "//cmd/app"]);
    assert!(
        build.status.success(),
        "expected release JS build to succeed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr),
    );

    s.write(
        "drive.mjs",
        r#"import api from "./.buri/out/platform/api/cmd/app/api.mjs";

async function expectTrap(label, fn) {
    let threw = false;
    try {
        await fn();
    } catch (e) {
        threw = true;
        if (!e || e.$buri !== true) {
            throw new Error(`${label}: expected Buri abort, got ${e}`);
        }
    }
    if (!threw) {
        throw new Error(`${label}: expected trap, but succeeded`);
    }
}

// Valid values succeed cleanly.
if (await api.checkBool(true) !== 1n || await api.checkBool(false) !== 1n) {
    throw new Error("checkBool valid failed");
}
if (await api.echoStr("hello") !== "hello") {
    throw new Error("echoStr valid failed");
}
if (await api.echoF32(Math.fround(1.5)) !== Math.fround(1.5)) {
    throw new Error("echoF32 valid failed");
}
if (!Number.isNaN(await api.echoF32(NaN))) {
    throw new Error("echoF32 NaN failed");
}
if (await api.echoF64(0.1) !== 0.1) {
    throw new Error("echoF64 valid failed");
}
if (await api.firstStr(["alpha", "beta"]) !== "alpha") {
    throw new Error("firstStr valid failed");
}
const pair = await api.echoPair([1n, 2n]);
if (!Array.isArray(pair) || pair.length !== 2 || pair[0] !== 1n || pair[1] !== 2n) {
    throw new Error("echoPair valid failed");
}
const sameTuple = await api.echoSameTuple(["hi", true]);
if (!Array.isArray(sameTuple) || sameTuple.length !== 2 || sameTuple[0] !== "hi" || sameTuple[1] !== true) {
    throw new Error("echoSameTuple valid failed");
}
const item = await api.echoItem({ label: "ok", flag: false });
if (item.label !== "ok" || item.flag !== false) {
    throw new Error("echoItem valid failed");
}
if (await api.echoOptBool(null) !== undefined || await api.echoOptBool(undefined) !== undefined || await api.echoOptBool(true) !== true) {
    throw new Error("echoOptBool valid failed");
}

// Invalid values must trap with `$abort` (`e.$buri === true`).
await expectTrap("Bool number", () => api.checkBool(42));
await expectTrap("Bool string", () => api.checkBool("true"));
await expectTrap("Str number", () => api.echoStr(123));
await expectTrap("Str null", () => api.echoStr(null));
await expectTrap("F64 string", () => api.echoF64("abc"));
await expectTrap("F64 bigint", () => api.echoF64(1n));
await expectTrap("F32 non-f32", () => api.echoF32(0.1));
await expectTrap("F32 overflow", () => api.echoF32(1e300));
await expectTrap("F32 string", () => api.echoF32("1.5"));
await expectTrap("List array-like", () => api.firstStr({ length: 1 }));
await expectTrap("List wrong elem", () => api.firstStr([123]));
await expectTrap("List sparse hole", () => api.firstStr(new Array(1)));
await expectTrap("List null", () => api.firstStr(null));
await expectTrap("Tuple short", () => api.echoPair([1n]));
await expectTrap("Tuple long", () => api.echoPair([1n, 2n, 3n]));
await expectTrap("Tuple array-like", () => api.echoPair({ length: 2, 0: 1n, 1: 2n }));
await expectTrap("SameTuple short", () => api.echoSameTuple(["hi"]));
await expectTrap("SameTuple bad elem", () => api.echoSameTuple(["hi", 42]));
await expectTrap("Record null", () => api.echoItem(null));
await expectTrap("Record array", () => api.echoItem(["ok", true]));
await expectTrap("Record missing field", () => api.echoItem({ label: "ok" }));
await expectTrap("Record bad field", () => api.echoItem({ label: 123, flag: true }));
await expectTrap("Option bad inner", () => api.echoOptBool(42));

console.log("ok");
"#,
    );

    let run = Command::new("node")
        .arg("drive.mjs")
        .current_dir(&s.root)
        .output()
        .expect("run node drive.mjs");
    assert!(
        run.status.success(),
        "js crossing Same/container validation driver failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr),
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "ok");
}

#[test]
fn verify_cache_r4_c1_invalidates_on_param_type_change() {
    let s = Scratch::new("verify-cache-r4-c1-param-type");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"export struct Imp {
    export x: Int,
    invariant (self.x > 0 && self.x < 0),
}

fn needPos(n: Int): Int
    requires (n > 0)
{
    n
}

export fn f(a: Imp, b: Option<Imp>, c: Int): Int {
    needPos(c)
}
"#,
    );
    let out1 = s.buri(&["verify", "--json", "//lib/m"]);
    assert!(
        out1.status.success(),
        "initial vacuous verify with `a: Imp` should pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out1.stdout),
        String::from_utf8_lossy(&out1.stderr),
    );
    assert!(
        String::from_utf8_lossy(&out1.stdout).contains("\"status\":\"proved\""),
        "expected a proved obligation for `f`:\n{}",
        String::from_utf8_lossy(&out1.stdout),
    );

    // Same byte length (`Imp` -> `Int`), no `fn_contracts` on `f`, `Imp` still in `deps.tycons`
    // via `b: Option<Imp>`: must invalidate the cache and reject `needPos(c)`.
    s.write(
        "lib/m/lib.buri",
        r#"export struct Imp {
    export x: Int,
    invariant (self.x > 0 && self.x < 0),
}

fn needPos(n: Int): Int
    requires (n > 0)
{
    n
}

export fn f(a: Int, b: Option<Imp>, c: Int): Int {
    needPos(c)
}
"#,
    );
    let out2 = s.buri(&["verify", "--json", "//lib/m"]);
    assert!(
        !out2.status.success(),
        "changing `a: Imp` to `a: Int` must invalidate cache and reject `needPos(c)`:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out2.stdout),
        String::from_utf8_lossy(&out2.stderr),
    );
}

#[test]
fn verify_lean_r4_c2_fn_domain_bounds() {
    let s = Scratch::new("verify-lean-r4-c2-fn-domain");
    s.write(
        "probe/BUILD.buri",
        r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.ok"]
    }
}
"#,
    );
    s.write(
        "probe/lib.buri",
        r#"export fn fnBounds(
    f0i: fn() => Int,
    f0b: fn() => Bool,
    f1ii: fn(Int) => Int,
    f1bi: fn(Bool) => Int,
    f1ib: fn(Int) => Bool,
): Bool
    ensures zeroArg (forall (g: fn() => Int) (true))
    ensures oneArgInt (forall (g: fn(Int) => Int) (true))
    ensures oneArgBool (forall (g: fn(Bool) => Int) (true))
    ensures retBool (forall (g: fn(Int) => Bool) (true))
{
    true
}
"#,
    );
    s.write(
        "probe/Proof.lean",
        r#"import Generated
namespace Probe
theorem ok :
    Generated.fnBounds_zeroArg_obligation ∧
    Generated.fnBounds_oneArgInt_obligation ∧
    Generated.fnBounds_oneArgBool_obligation ∧
    Generated.fnBounds_retBool_obligation := by
  refine ⟨?_, ?_, ?_, ?_⟩
  · intro f0i f0b f1ii f1bi f1ib _ _ _ _ g hg
    have _ : g () ≤ 9223372036854775807 := hg.2
    trivial
  · intro f0i f0b f1ii f1bi f1ib _ _ _ _ g hg
    have h0 : buriInI64 0 := by decide
    have _ : g 0 ≤ 9223372036854775807 := (hg 0 h0).2
    trivial
  · intro f0i f0b f1ii f1bi f1ib _ _ _ _ g hg
    have _ : g true ≤ 9223372036854775807 := (hg true).2
    trivial
  · intro f0i f0b f1ii f1bi f1ib _ _ _ _ g
    trivial
end Probe
"#,
    );
    run_verify_lean_expect_ok(&s, &["verify", "--force", "--lean", "//probe"]);

    let gen = std::fs::read_to_string(s.root.join(".buri/cache/lean/pkg_probe/Generated.lean"))
        .expect("Generated.lean");
    assert!(
        gen.contains("(buriInI64 (f0i ()))")
            && gen.contains("(∀ __p0_0, (buriInI64 __p0_0) → (buriInI64 (f1ii __p0_0)))")
            && gen.contains("(∀ __p0_0, (buriInI64 (f1bi __p0_0)))")
            && gen.contains("(buriInI64 (g ()))"),
        "expected function domain predicates in Generated.lean, got:\n{gen}"
    );

    // Recursive enum in function return or parameter position must fail cleanly.
    for (name, sig) in [
        ("ret", "f: fn(Bool) => RecList"),
        ("param", "f: fn(RecList) => Int"),
    ] {
        let s_rec = Scratch::new(&format!("verify-lean-r4-c2-fn-rec-{name}"));
        s_rec.write(
            "probe/BUILD.buri",
            r#"library {
    sources: []
    proofs {
        sources: []
        guarantees: []
    }
}
"#,
        );
        s_rec.write(
            "probe/lib.buri",
            &format!(
                r#"export enum RecList {{
    Nil,
    Cons(Int, RecList),
}}

export fn takesRec({sig}): Bool
    ensures ok (true)
{{
    true
}}
"#
            ),
        );
        let out = s_rec.buri(&["verify", "--force", "--lean", "//probe"]);
        assert!(
            !out.status.success(),
            "recursive enum in fn {name} must fail Lean export"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("recursive type"),
            "expected recursive-type error for fn {name}, got:\n{stderr}"
        );
    }

    // Real `lake` soundness regression: `forall (g: fn() => Int) (g() <= i64::MAX)`
    // and `forall (g: fn(Int) => Int) (g(0) <= i64::MAX)` are TRUE in Buri, so
    // neither may be used in `requires` to derive `False` in Lean.
    if lake_is_on_path() {
        let s_sound = Scratch::new("verify-lean-r4-c2-soundness");
        s_sound.write(
            "probe/BUILD.buri",
            r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.exploit"]
    }
}
"#,
        );
        s_sound.write(
            "probe/lib.buri",
            r#"export fn fn0Vacuous(): Bool
    requires (forall (g: fn() => Int) (g() <= 9223372036854775807))
    ensures ok (true)
{
    true
}

export fn fn1Vacuous(): Bool
    requires (forall (g: fn(Int) => Int) (g(0) <= 9223372036854775807))
    ensures ok (true)
{
    true
}
"#,
        );
        let unsound_proofs = [
            r#"import Generated
namespace Probe
theorem exploit : Generated.fn0Vacuous_ok_obligation := by
  intro h
  have h0 := h (fun _ => 9223372036854775808)
  have hfalse : False := by omega
  exact False.elim hfalse
end Probe
"#,
            r#"import Generated
namespace Probe
theorem exploit : Generated.fn1Vacuous_ok_obligation := by
  intro h
  have h0 := h (fun _ => 9223372036854775808)
  have hfalse : False := by omega
  exact False.elim hfalse
end Probe
"#,
        ];
        for proof in unsound_proofs {
            s_sound.write("probe/Proof.lean", proof);
            let out = s_sound.buri(&["verify", "--force", "--lean", "//probe"]);
            assert!(
                !out.status.success(),
                "unsound fn vacuity proof must fail in Lean:\n{proof}\nstdout:\n{}\nstderr:\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr),
            );
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                stderr.contains("Lean 4"),
                "expected Lean 4 build failure for unsound proof, got:\n{stderr}"
            );
        }
    }
}

#[test]
fn verify_audit_r4_b1_contract_cycle_in_recurses_terminates_on_crash() {
    // R4-B1: `cycles.rs` must scan `recurses`/`decreases`, `terminates`, and `onCrash`
    // clauses into `contract_callees` so cross-function cycles through those clauses
    // are rejected instead of forming unverified circular proofs.
    let cases = [
        (
            "decreases-cycle",
            r#"export fn f(n: Int): Int
    requires (n >= 0)
    decreases (g(n))
    terminates (n >= 0)
    ensures (return >= 0)
{
    if (n == 0) { 0 } else { f(n - 1) }
}
export fn g(n: Int): Int
    requires (n >= 0)
    decreases (n)
    terminates (n >= 0)
    ensures (return >= 0)
{
    if (n == 0) { 0 } else { f(n - 1) }
}
"#,
        ),
        (
            "terminates-cycle",
            r#"export fn f(n: Int): Int
    requires (n >= 0)
    decreases (n)
    terminates (g(n) >= 0)
    ensures (return >= 0)
{
    if (n == 0) { 0 } else { f(n - 1) }
}
export fn g(n: Int): Int
    requires (n >= 0)
    decreases (n)
    terminates (n >= 0)
    ensures (return >= 0)
{
    if (n == 0) { 0 } else { f(n - 1) }
}
"#,
        ),
        (
            "oncrash-cycle",
            r#"export fn f(n: Int): Int
    requires (n >= 0)
    decreases (n)
    terminates (n >= 0)
    onCrash (g(n) >= 0)
    ensures (return >= 0)
{
    if (n == 0) { 0 } else { f(n - 1) }
}
export fn g(n: Int): Int
    requires (n >= 0)
    decreases (n)
    terminates (n >= 0)
    ensures (return >= 0)
{
    if (n == 0) { 0 } else { f(n - 1) }
}
"#,
        ),
    ];

    for (label, src) in cases {
        let s = Scratch::new(&format!("audit-r4-b1-{label}"));
        s.write("lib/m/BUILD.buri", "library { sources: [] }\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["verify", "--force", "--json", "//lib/m"]);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && stdout.contains("\"status\":\"refuted\""),
            "expected R4-B1 `{label}` cycle to be refuted:\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
    }
}

#[test]
fn verify_audit_r4_a1_aliasing_write_invalidates_pending_sync() {
    // R4-A1: `CrashState::mark_dirty` must clear all `pending_syncs` on any write,
    // because `b` may alias `a` and a subsequent `if (a == b) { s }` must not
    // discharge `b` using a stale pre-write sync result `s`.
    let s = Scratch::new("audit-r4-a1-aliasing-sync");
    s.write("check/BUILD.buri", "library { sources: [] }\n");
    s.write(
        "check/lib.buri",
        r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite, IoError, Path };
from "platform/effect" import { Allocator };

export fn publish<C: Allocator + FileSystemWrite>(
    ctx: C, a: Path, b: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    let s = fs.sync(ctx, a);
    let _ = fs.writeText(ctx, b, "data")?;
    if (a == b) {
        s
    } else {
        fs.sync(ctx, b)
    }
}
"#,
    );
    let out = s.buri(&["verify", "--force", "--json", "//check"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success() && stdout.contains("\"status\":\"refuted\""),
        "expected stale pre-write sync on potentially-aliasing path to be refuted:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
}

#[test]
fn verify_audit_r4_a2_helper_direct_err_after_write() {
    // R4-A2: A helper that writes a path and returns `.Err(...)` directly (without `?`),
    // or returns a `Result` parameter after writing, must report `may_dirty_on_err`
    // so `helper(ctx, p)?` does not reset `early_ps.crash` to clean pre-state.
    let cases = [
        (
            "direct-err",
            r#"fn helper<C: Allocator + FileSystemWrite>(ctx: C, p: Path): Result<(), IoError> {
    let _ = fs.writeText(ctx, p, "hi").isOk();
    .Err(.Other("boom"))
}
export fn publish<C: Allocator + FileSystemWrite>(ctx: C, p: Path): Result<(), IoError>
    onCrash durable (true)
{
    let _ = helper(ctx, p)?;
    fs.sync(ctx, p)
}
"#,
        ),
        (
            "param-err",
            r#"fn helper<C: Allocator + FileSystemWrite>(
    ctx: C, p: Path, res: Result<(), IoError>,
): Result<(), IoError> {
    let _ = fs.writeText(ctx, p, "hi")?;
    res
}
export fn publish<C: Allocator + FileSystemWrite>(
    ctx: C, p: Path, res: Result<(), IoError>,
): Result<(), IoError>
    onCrash durable (true)
{
    let _ = helper(ctx, p, res)?;
    fs.sync(ctx, p)
}
"#,
        ),
        (
            "saved-write-then-second-write",
            r#"fn helper<C: Allocator + FileSystemWrite>(ctx: C, a: Path, b: Path): Result<(), IoError> {
    let r = fs.writeText(ctx, a, "hi");
    let _ = fs.writeText(ctx, b, "lo")?;
    r
}
export fn publish<C: Allocator + FileSystemWrite>(ctx: C, a: Path, b: Path): Result<(), IoError>
    onCrash durable (true)
{
    let _ = helper(ctx, a, b)?;
    let _ = fs.sync(ctx, a)?;
    fs.sync(ctx, b)
}
"#,
        ),
    ];

    for (label, body) in cases {
        let s = Scratch::new(&format!("audit-r4-a2-{label}"));
        s.write("check/BUILD.buri", "library { sources: [] }\n");
        s.write(
            "check/lib.buri",
            &format!(
                r#"from "core/fs" import * as fs;
from "core/fs" import {{ FileSystemWrite, IoError, Path }};
from "platform/effect" import {{ Allocator }};

{body}
"#
            ),
        );
        let out = s.buri(&["verify", "--force", "--json", "//check"]);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && stdout.contains("\"status\":\"refuted\""),
            "expected R4-A2 `{label}` to be refuted:\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
    }
}

#[test]
fn verify_audit_r4_a3_closure_inside_struct_or_enum_not_pure() {
    // R4-A3: `sym_eval::ty_contains_fn` must recurse into `TyDef::Struct` fields
    // and `TyDef::Enum` variant payloads (with cycle guard) so functions taking
    // closures hidden inside structs/enums are never classified as pure.
    let s = Scratch::new("audit-r4-a3-closure-in-adt");
    s.write("lib/m/BUILD.buri", "library { sources: [] }\n");
    s.write(
        "lib/m/lib.buri",
        r#"export struct Thunk {
    export run: fn() => Int,
}

export enum MaybeThunk {
    One(fn() => Int),
    None,
}

export enum RecList {
    Cons(Int, RecList),
    Nil,
}

export fn callThunk(t: Thunk): Int {
    (t.run)()
}

export fn callMaybe(m: MaybeThunk): Int {
    match (m) {
        .One(f) => f(),
        .None => 0,
    }
}

export fn pureRec(r: RecList): Int {
    match (r) {
        .Cons(x, _) => x,
        .Nil => 0,
    }
}

export fn badThunk(t: Thunk): Int
    ensures (return == 0)
{
    callThunk(t) - callThunk(t)
}

export fn badMaybe(m: MaybeThunk): Int
    ensures (return == 0)
{
    callMaybe(m) - callMaybe(m)
}

export fn goodRec(r: RecList): Int
    ensures (return == 0)
{
    pureRec(r) - pureRec(r)
}
"#,
    );
    let out = s.buri(&["verify", "--force", "--json", "//lib/m"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "expected badThunk and badMaybe to fail verification:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("lib/m/lib.buri::badThunk::ensures::1")
            && stdout.contains("lib/m/lib.buri::badMaybe::ensures::1")
            && stdout.contains("\"status\":\"refuted\""),
        "expected badThunk and badMaybe to be refuted:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("lib/m/lib.buri::goodRec::ensures::1")
            && stdout.contains("\"status\":\"proved\""),
        "expected goodRec to be proved:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
}

#[test]
fn verify_audit_r4_a4_dirty_closure_indirection_and_lambda_try() {
    // R4-A4: Monotonic `has_dirty_closure` flag on `CrashState` and `SummaryState`
    // prevents `let`-binding indirection, container extraction, `if`/`match`,
    // lambda `?`-exit (even when synced on `.Ok`), and `summarize_expr` from
    // dropping dirty-closure taint.
    let cases = [
        (
            "let-indirection",
            r#"export fn publish<C: Allocator + FileSystemWrite>(ctx: C, p: Path): Result<(), IoError>
    onCrash durable (true)
{
    let f = fn(c: C) => fs.writeText(c, p, "hi");
    let g = f;
    let _ = g(ctx).ignore();
    .Ok(())
}
"#,
        ),
        (
            "struct-extraction",
            r#"struct Boxed<C> { f: fn(C) => Result<(), IoError> }
export fn publish<C: Allocator + FileSystemWrite>(ctx: C, p: Path): Result<(), IoError>
    onCrash durable (true)
{
    let b = Boxed { f: fn(c: C) => fs.writeText(c, p, "hi") };
    let _ = (b.f)(ctx).ignore();
    .Ok(())
}
"#,
        ),
        (
            "if-branch",
            r#"export fn publish<C: Allocator + FileSystemWrite>(
    ctx: C, p: Path, flag: Bool,
): Result<(), IoError>
    onCrash durable (true)
{
    let f = if (flag) { fn(c: C) => fs.writeText(c, p, "hi") } else { fn(c: C) => .Ok(()) };
    let _ = f(ctx).ignore();
    .Ok(())
}
"#,
        ),
        (
            "lambda-try-synced-ok",
            r#"export fn publish<C: Allocator + FileSystemWrite>(ctx: C, p: Path): Result<(), IoError>
    onCrash durable (true)
{
    let f: fn(C) => Result<(), IoError> = fn(c: C) => {
        let _ = fs.writeText(c, p, "hi")?;
        let _ = fs.sync(c, p)?;
        .Ok(())
    };
    let _ = f(ctx).ignore();
    .Ok(())
}
"#,
        ),
        (
            "helper-summarize-indirection",
            r#"fn helper<C: Allocator + FileSystemWrite>(ctx: C, p: Path): Result<(), IoError> {
    let f = fn(c: C) => fs.writeText(c, p, "hi");
    let g = f;
    let _ = g(ctx).ignore();
    .Ok(())
}
export fn publish<C: Allocator + FileSystemWrite>(ctx: C, p: Path): Result<(), IoError>
    onCrash durable (true)
{
    helper(ctx, p)
}
"#,
        ),
        (
            "hof-struct-wrapper",
            r#"struct Thunk<C> { f: fn(C) => Result<(), IoError> }
fn runThunk<C>(ctx: C, t: Thunk<C>): Result<(), IoError> {
    (t.f)(ctx)
}
export fn publish<C: Allocator + FileSystemWrite>(ctx: C, p: Path): Result<(), IoError>
    onCrash durable (true)
{
    let t = Thunk { f: fn(c: C) => fs.writeText(c, p, "hi") };
    let _ = runThunk(ctx, t).ignore();
    .Ok(())
}
"#,
        ),
    ];

    for (label, body) in cases {
        let s = Scratch::new(&format!("audit-r4-a4-{label}"));
        s.write("check/BUILD.buri", "library { sources: [] }\n");
        s.write(
            "check/lib.buri",
            &format!(
                r#"from "core/fs" import * as fs;
from "core/fs" import {{ FileSystemWrite, IoError, Path }};
from "platform/effect" import {{ Allocator }};

{body}
"#
            ),
        );
        let out = s.buri(&["verify", "--force", "--json", "//check"]);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && stdout.contains("\"status\":\"refuted\""),
            "expected R4-A4 `{label}` to be refuted:\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
    }
}

#[test]
fn verify_audit_r4_a5_trap_free_rejects_call_trait_and_template_shown() {
    // R4-A5: `expr_is_trap_free` must return `false` for `CallTrait`, `Intrinsic`,
    // and `TemplatePart::Shown` so `lhs || true` is not proved when `lhs` can trap.
    let s = Scratch::new("audit-r4-a5-trap-free");
    s.write("lib/m/BUILD.buri", "library { sources: [] }\n");
    s.write(
        "lib/m/lib.buri",
        r#"from "core/order" import { Show };
from "platform/effect" import { Allocator };

export trait Boom {
    fn boom(self): Bool;
}

derive Show for Tag;
export struct Tag(Int);

fn checkTpl(t: Template): Bool {
    true
}

export fn badTrait<T: Boom>(x: T): Bool
    ensures (x.boom() || true)
{
    true
}

export fn badShown<C: Allocator>(ctx: C, x: Tag): Bool
    ensures (checkTpl("${x}") || true)
{
    true
}
"#,
    );
    let out = s.buri(&["verify", "--force", "--json", "//lib/m"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "expected CallTrait and TemplatePart::Shown trap-free proofs to fail:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("lib/m/lib.buri::badTrait::ensures::1")
            && stdout.contains("lib/m/lib.buri::badShown::ensures::1")
            && stdout.contains("\"status\":\"refuted\""),
        "expected badTrait and badShown to be refuted:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
}

#[test]
fn verify_audit_r4_a6_nested_wrapper_and_unextractable_transitions() {
    // R4-A6: Nested wrappers like `Result<(Counter, Int), Str>` and `Option<(Counter, Int)>`
    // must enforce struct `transition` rules, and unextractable return containers
    // (`[Counter]`, `Wrap { inner: Counter }`, `Result<Int, Counter>`, `WrapEnum`)
    // must fail closed instead of silently skipping transition checks.
    let good = Scratch::new("audit-r4-a6-good");
    good.write("lib/m/BUILD.buri", "library { sources: [] }\n");
    good.write(
        "lib/m/lib.buri",
        r#"export struct Counter {
    export value: Int,
    invariant (self.value >= 0),
    transition (self.value >= old(self.value)),
}

export fn stepResultTuple(c: Counter): Result<(Counter, Int), Str> {
    .Ok((Counter { value: c.value + 1 }, 1))
}

export fn stepOptionTuple(c: Counter): Option<(Counter, Int)> {
    .Some((Counter { value: c.value + 1 }, 1))
}
"#,
    );
    let out_good = good.buri(&["verify", "--force", "--json", "//lib/m"]);
    assert!(
        out_good.status.success(),
        "expected valid nested wrapper transitions to pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out_good.stdout),
        String::from_utf8_lossy(&out_good.stderr),
    );

    let bad_cases = [
        (
            "bad-result-tuple",
            r#"export fn step(c: Counter): Result<(Counter, Int), Str> {
    .Ok((Counter { value: 0 }, 1))
}
"#,
        ),
        (
            "bad-option-tuple",
            r#"export fn step(c: Counter): Option<(Counter, Int)> {
    .Some((Counter { value: 0 }, 1))
}
"#,
        ),
        (
            "unextractable-array",
            r#"from "platform/effect" import { Allocator };
export fn leak<C: Allocator>(ctx: C, c: Counter): [Counter] {
    [Counter { value: 0 }]
}
"#,
        ),
        (
            "unextractable-struct",
            r#"export struct Wrap { export first: Counter, export second: Counter }
export fn leak(c: Counter): Wrap {
    Wrap { first: Counter { value: 0 }, second: Counter { value: 0 } }
}
"#,
        ),
        (
            "unextractable-enum",
            r#"export enum WrapEnum { One(Counter), Empty }
export fn leak(c: Counter): WrapEnum {
    .One(Counter { value: 0 })
}
"#,
        ),
        (
            "unextractable-result-err",
            r#"export fn leak(c: Counter): Result<Int, Counter> {
    .Err(Counter { value: 0 })
}
"#,
        ),
    ];

    for (label, body) in bad_cases {
        let s = Scratch::new(&format!("audit-r4-a6-{label}"));
        s.write("lib/m/BUILD.buri", "library { sources: [] }\n");
        s.write(
            "lib/m/lib.buri",
            &format!(
                r#"export struct Counter {{
    export value: Int,
    invariant (self.value >= 0),
    transition (self.value >= old(self.value)),
}}

{body}
"#
            ),
        );
        let out = s.buri(&["verify", "--force", "--json", "//lib/m"]);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && stdout.contains("\"status\":\"refuted\""),
            "expected R4-A6 `{label}` to be refuted:\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
    }
}

#[test]
fn verify_audit_r4_d1_bodyless_platform_ensures_and_transition() {
    // R4-D1: Bodyless `platform.buri` methods must not have unverified `ensures`
    // or struct `transition` clauses assumed by callers, and declaring `ensures`
    // on a bodyless non-stdlib function must fail verification.
    let s = Scratch::new("audit-r4-d1-bodyless-platform");
    s.write(
        "lib/types/BUILD.buri",
        "library {\n    visibility: [\"//visibility:public\"]\n}\n",
    );
    s.write(
        "lib/types/lib.buri",
        r#"export struct Counter {
    export value: Int,
    invariant (self.value >= 0),
    transition (self.value >= old(self.value)),
}
"#,
    );
    s.write(
        "platform/api/BUILD.buri",
        r#"platform {
    dependencies: ["//lib/types"]

    entry {
        name: "api"
        backend: JS
        js: "api.mjs"
        handlers: ["run"]
    }
}
"#,
    );
    s.write(
        "platform/api/platform.buri",
        r#"from "//lib/types" import { Counter };

export struct ApiHost {}

impl ApiHost {
    export fn magic(self, x: Int): Int
        ensures (return > 0);

    export fn bump(self, c: Counter): Counter;
}

export fn run(host: ApiHost, x: Int, c: Counter): Counter;
"#,
    );
    s.write(
        "platform/api/api.mjs",
        r#"import { run } from "buri:program";
export default { run };
"#,
    );
    s.write(
        "cmd/app/BUILD.buri",
        r#"binary {
    dependencies: ["//lib/types", "//platform/api"]
    outputs: [
        { platform: "//platform/api" },
    ]
}
"#,
    );
    s.write(
        "cmd/app/main.buri",
        r#"from "//lib/types" import { Counter };
from "//platform/api" import { ApiHost };

export fn useMagic(host: ApiHost, x: Int): Int
    ensures (return > 0)
{
    host.magic(x)
}

export fn run(host: ApiHost, x: Int, c: Counter): Counter {
    let _ = useMagic(host, x);
    host.bump(c)
}
"#,
    );

    // 1. Verifying `//cmd/app` must NOT assume `host.magic`'s `ensures` OR `host.bump`'s transition.
    let out_app = s.buri(&["verify", "--force", "--json", "//cmd/app"]);
    let stdout_app = String::from_utf8_lossy(&out_app.stdout);
    let stderr_app = String::from_utf8_lossy(&out_app.stderr);
    assert!(
        !out_app.status.success()
            && stdout_app.contains("cmd/app/main.buri::useMagic::ensures::1")
            && stdout_app.contains("lib/types/lib.buri::run::transition::1")
            && stdout_app.contains("platform/api/platform.buri::magic::ensures::1")
            && stdout_app.contains("\"status\":\"refuted\""),
        "expected caller of bodyless platform ensures/transition to be refuted:\nstdout:\n{stdout_app}\nstderr:\n{stderr_app}"
    );

    // 2. `buri build --release //cmd/app` must also fail (both bodyless `ensures` and caller).
    let out_rel = s.buri(&["build", "--release", "//cmd/app"]);
    assert!(
        !out_rel.status.success(),
        "expected release build to reject unverified bodyless platform ensures/transition:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out_rel.stdout),
        String::from_utf8_lossy(&out_rel.stderr),
    );
}

#[test]
fn verify_vc_kernel_bridge_e2e_coverage() {
    assert_lib_verifies(
        "vc-bridge-e2e",
        r#"
export fn shadow_and_copy(xs: [Int], i: Int): Int
    requires (i >= 0 && i < xs.length())
{
    let x = 1;
    let x = x;
    let x = 2;
    let ys = xs;
    let a = ys.at(i);
    let b = a;
    let c = i;
    let _ = x < c;
    b
}

export fn eq_lt_orientations(a: Int, b: Int, c: Int): Int
    requires (a == b && b < c)
    ensures (a < c)
{
    a
}

export fn eq_lt_rev_lhs(a: Int, b: Int, c: Int): Int
    requires (b == a && b < c)
    ensures (a < c)
{
    a
}

export fn eq_lt_rhs(a: Int, c: Int, d: Int): Int
    requires (c == d && a < d)
    ensures (a < c)
{
    a
}

export fn eq_lt_rev_rhs(a: Int, c: Int, d: Int): Int
    requires (d == c && a < d)
    ensures (a < c)
{
    a
}

export fn eq_ne_const_both(x: U8, a: U8, b: U8): U8
    requires (a == b && b != 0)
{
    x / a
}

export fn eq_ne_const_rev(x: U8, a: U8, b: U8): U8
    requires (b == a && b != 0)
{
    x / a
}

export fn eq_sym_and_const(a: Int, b: Int): Int
    requires (a == b)
    ensures (b == a)
{
    a
}

export fn eq_two_consts(a: Int, b: Int): Int
    requires (a == 5 && b == 5)
    ensures (a == b)
{
    a
}

export fn le_all_paths(a: Int, b: Int, c: Int, d: Int): Int
    requires (a <= b && b == c && d == c && a <= 5 && d >= 5)
    ensures (a <= b && b <= c && c <= d && a <= d)
{
    a
}

export fn le_via_lt(a: Int, b: Int): Int
    requires (a < b)
    ensures (a <= b)
{
    a
}

export fn diff_le_lt_and_le(a: Int, b: Int): Int
    requires (a - b <= -1)
    ensures (a < b)
{
    a
}

export fn diff_le_zero_implies_le(a: Int, b: Int): Int
    requires (a - b <= 0)
    ensures (a <= b)
{
    a
}

export fn le_implies_diff_le_zero(a: Int, b: Int): Int
    requires (a <= b)
    ensures (a - b <= 0)
{
    a
}

export fn diff_le_scan_and_bounds(a: Int, b: Int, c: Int, d: Int): Int
    requires (a <= 10 && b >= 0 && a - b <= 5 && c - d <= 8 && a - b >= 0)
    ensures (a - b <= 6 && c - d <= 10 && a - a <= 0 && b - a <= 0)
{
    a
}

export fn diff_le_via_bounds_and_lt(a: Int, b: Int, c: Int, d: Int): Int
    requires (a <= 10 && b >= 5 && c < d)
    ensures (a - b <= 5 && c - d <= -1)
{
    a
}

export fn diff_le_i128_overflow(a: I128, b: I128): I128
    requires (a - b <= 5)
    ensures (a - b <= 10)
{
    a
}

export fn diff_le_non_var_fallback(a: Int, b: Int): Int
    requires (10 - a <= 5 && a - 10 <= 5 && a - b <= a && a >= 0)
    ensures (return >= 0)
{
    a
}

export fn unbounded_list_at_index_fail(xs: [Int], i: Int): Int
    requires (i >= 0 && i < xs.length() && forall (k: Int) (0 <= k && k < xs.length() => xs.at(k) >= 0 && xs.at(k) < xs.length()))
{
    let a = xs.at(i);
    let _ = -a;
    xs.at(a)
}

export fn unbounded_list_at_ops(xs: [Int], i: Int, y: Int): Int
    requires (i >= 0 && i < xs.length() && forall (k: Int) (0 <= k && k < xs.length() => xs.at(k) >= 0))
    ensures (return >= 0)
{
    let a = xs.at(i);
    let a2 = a;
    if (a < y) {
        if (y < a) {
            a
        } else {
            if (a <= y) {
                if (a == y) {
                    a
                } else {
                    if (a != 0) {
                        let _ = 10 / a2;
                        a
                    } else {
                        a
                    }
                }
            } else {
                a
            }
        }
    } else {
        a
    }
}

export fn unbounded_diff_le(xs: [Int], i: Int, b: Int): Int
    requires (i >= 0 && i < xs.length() && b >= 0 && forall (k: Int) (0 <= k && k < xs.length() => xs.at(k) <= 5))
    ensures (return - b <= 5)
{
    xs.at(i)
}

export fn contradiction_paths(xs: [Int], x: I8, y: I8): I8 {
    if (x > 10) {
        if (x < 5) {
            let z = x + 1;
            let n = -x;
            let _ = z / n;
            let _ = xs.at(0);
            z
        } else {
            0
        }
    } else {
        if (x == 0) {
            if (x != 0) {
                1
            } else {
                0
            }
        } else {
            if (x == 1) {
                if (x != 0) {
                    1
                } else {
                    0
                }
            } else {
                if (x >= 10) {
                    if (y <= 5) {
                        if (x < y) {
                            1
                        } else {
                            if (x <= y) {
                                2
                            } else {
                                if (x == y) {
                                    3
                                } else {
                                    0
                                }
                            }
                        }
                    } else {
                        0
                    }
                } else {
                    if (x <= 5) {
                        if (y >= 10) {
                            if (x == y) {
                                4
                            } else {
                                0
                            }
                        } else {
                            0
                        }
                    } else {
                        0
                    }
                }
            }
        }
    }
}

export fn neg_variants(x: I8, a: I8, b: I8, c: I8): I8
    requires (a == b && b == c && c > -128)
{
    let _ = -x;
    let _ = -c;
    -a
}

export fn div_and_arith_variants(x: I8, d: I8, ua: U8, u1: U8, u2: U8, u3: U8, s1: I8, s2: I8, s3: I8): I8
    requires (d < -1 && u1 == u2 && u2 == u3 && u3 != 0 && s1 == s2 && s2 == s3 && s3 >= 0 && s3 <= 10)
{
    let _ = x / d;
    let _ = ua / u1;
    s1 + 1
}

export fn div_unbounded_operands(ua: U8, ub: U8): U8 {
    let sum = ua + ub;
    let q = sum / 2;
    if (sum != 0) {
        2 / sum
    } else {
        q
    }
}

export fn branch_ne_variants(x: Int, y: Int): Int {
    if (x != 0) {
        if (0 != x) {
            if (x != y) {
                1
            } else {
                2
            }
        } else {
            3
        }
    } else {
        0
    }
}

export fn deep_branch_fuel(x: Int): Int
    ensures (return >= 0)
{
    if (x > 0) {
        if (x > 1) {
            if (x > 2) {
                if (x > 3) {
                    if (x > 4) {
                        if (x > 5) {
                            if (x > 6) {
                                if (x > 7) {
                                    if (x > 8) {
                                        if (x > 9) {
                                            if (x > 10) {
                                                if (x > 11) {
                                                    if (x > 12) {
                                                        if (x > 13) {
                                                            if (x > 14) {
                                                                if (x > 15) {
                                                                    if (x > 16) {
                                                                        17
                                                                    } else { 16 }
                                                                } else { 15 }
                                                            } else { 14 }
                                                        } else { 13 }
                                                    } else { 12 }
                                                } else { 11 }
                                            } else { 10 }
                                        } else { 9 }
                                    } else { 8 }
                                } else { 7 }
                            } else { 6 }
                        } else { 5 }
                    } else { 4 }
                } else { 3 }
            } else { 2 }
        } else { 1 }
    } else { 0 }
}

export fn then_fails_vc_check(x: I8, a: I8, b: I8, c: I8): I8
    requires (a == b && b == c && c >= 0 && c <= 10)
{
    if (x > 0) {
        a + 1
    } else {
        0
    }
}

export fn unbounded_lt_check(xs: [Int], i: Int, y: Int): Int
    requires (i >= 0 && i < xs.length() && forall (k: Int) (0 <= k && k < xs.length() => xs.at(k) >= 0))
    ensures (return >= 0)
{
    let a = xs.at(i);
    if (a < y) {
        a
    } else {
        a
    }
}

export fn unbounded_le_check(xs: [Int], i: Int, y: Int): Int
    requires (i >= 0 && i < xs.length())
{
    let a = xs.at(i);
    if (a <= y) {
        a
    } else {
        a
    }
}

export fn unbounded_div_eq(xs: [Int], i: Int): Int
    requires (i >= 0 && i < xs.length())
{
    let a = xs.at(i);
    let a2 = a;
    if (a != 0) {
        10 / a2
    } else {
        0
    }
}

export fn div_unbounded_rhs(ua: U8, ub: U8): U8
    requires (ua >= 1)
{
    let sum = ua + ub;
    2 / sum
}

export fn width_checks(a: I16, b: I32, c: U16, d: U32, e: U64): U64
    requires (a >= 0 && a <= 10 && b >= 0 && b <= 10 && c <= 10 && d <= 10 && e <= 10)
{
    let _ = a + 1;
    let _ = b * 2;
    let _ = c + 1;
    let _ = d % 3;
    e + 1
}
"#,
    );
}

#[test]
fn verify_audit_r5_vc_bridge_shadowing_invalidates_list_len_slots() {
    // R5-1: Local name shadowing in `vc_bridge.rs` reuses slots per block name;
    // overwriting a list local with `xs.at(0)` or an untracked value MUST clear
    // its stale `list_len_slots` entry so `vc_bridge` cannot falsely certify
    // bounds/length using the shadowed list's length.
    let bad = Scratch::new("audit-r5-vc-shadow-bad");
    bad.write("lib/m/BUILD.buri", "library {}\n");
    bad.write(
        "lib/m/lib.buri",
        r#"export fn shadowAt(xs: [[Int]], ys: [Int]): Int
    requires (xs.length() > 0 && ys.length() > 5)
{
    let a = ys;
    let a = xs.at(0);
    a.at(5)
}
"#,
    );
    let out = bad.buri(&["verify", "--force", "//lib/m"]);
    assert!(
        !out.status.success(),
        "expected shadowed `a.at(5)` to fail verification:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );

    // Positive control: valid guarded access after shadowing verifies, and
    // shadowing by a non-list local clears `list_len_slots` cleanly.
    assert_lib_verifies(
        "audit-r5-vc-shadow-valid",
        r#"export fn shadowGuarded(xs: [[Int]], ys: [Int]): Int
    requires (xs.length() > 0 && ys.length() > 5)
{
    let a = ys;
    let a = xs.at(0);
    if (5 < a.length()) {
        a.at(5)
    } else {
        0
    }
}

export fn shadowByScalar(ys: [Int], n: Int): Int
    requires (ys.length() > 0 && n >= 0 && n <= 10)
    ensures (return == n + 1)
{
    let a = ys;
    let a = n;
    a + 1
}
"#,
    );
}

#[test]
fn verify_audit_r5_js_cross_list_getter_length_shrink() {
    // R5-2: `$crossList` must snapshot `v.length` before looping so a getter on
    // `v[0]` that shrinks `v.length` cannot leave unvalidated `undefined` holes
    // in the returned array.
    let s = Scratch::new("audit-r5-js-cross-list-shrink");
    s.write(
        "platform/api/BUILD.buri",
        r#"platform {
    entry {
        name: "api"
        backend: JS
        js: "api.mjs"
        handlers: ["sumTwo"]
    }
}
"#,
    );
    s.write(
        "platform/api/platform.buri",
        r#"export fn sumTwo(xs: [Int]): Int;
"#,
    );
    s.write(
        "platform/api/api.mjs",
        r#"import { sumTwo } from "buri:program";
export default { sumTwo };
"#,
    );
    s.write(
        "cmd/app/BUILD.buri",
        r#"binary {
    dependencies: ["//platform/api"]
    outputs: [
        { platform: "//platform/api" },
    ]
}
"#,
    );
    s.write(
        "cmd/app/main.buri",
        r#"export fn sumTwo(xs: [Int]): Int
    requires (xs.length() >= 2)
{
    xs.at(0) + xs.at(1)
}
"#,
    );

    let build = s.buri(&["build", "--release", "//cmd/app"]);
    assert!(
        build.status.success(),
        "expected release JS build to succeed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr),
    );

    s.write(
        "drive.mjs",
        r#"import api from "./.buri/out/platform/api/cmd/app/api.mjs";

if (await api.sumTwo([10n, 20n]) !== 30n) {
    throw new Error("valid sumTwo failed");
}

const tricky = [0n, 99n];
Object.defineProperty(tricky, 0, {
    enumerable: true,
    configurable: true,
    get() {
        tricky.length = 1;
        return 10n;
    },
});

let trapped = false;
try {
    await api.sumTwo(tricky);
} catch (e) {
    trapped = true;
    if (!e || e.$buri !== true) {
        throw new Error(`expected $abort ($buri === true), got: ${e}`);
    }
}
if (!trapped) {
    throw new Error("expected $crossList to trap on getter length shrink");
}
console.log("ok");
"#,
    );

    let run = Command::new("node")
        .arg("drive.mjs")
        .current_dir(&s.root)
        .output()
        .expect("run node drive.mjs");
    assert!(
        run.status.success(),
        "getter length-shrink driver failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr),
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "ok");
}

#[test]
fn verify_audit_r5_js_cross_request_and_response_validation() {
    // R5-3: `$crossRequestIn` and `$crossResponseIn` must validate `url`,
    // `method`, `headers`, and `status` with `$crossStr`/`$crossI64` and trap
    // with `$abort` (`e.$buri === true`) rather than accepting non-string URLs
    // or headers, out-of-range status values, or letting raw TypeErrors become
    // `.Err` inside `$crossCatch`.
    let s = Scratch::new("audit-r5-js-cross-req-resp");
    s.write(
        "platform/effect/fetcher/BUILD.buri",
        r#"library {
    visibility: ["//visibility:public"]
    testing {
        sources: ["testing/lib.buri"]
    }
}
"#,
    );
    s.write(
        "platform/effect/fetcher/lib.buri",
        r#"from "platform/effect" import { Response };

export effect Fetcher {
    fn getResponse(self, mode: Str): Result<Response, Str>;
}

export fn getResponse<C: Fetcher>(ctx: C, mode: Str): Result<Response, Str> {
    ctx.getResponse(mode)
}
"#,
    );
    s.write(
        "platform/effect/fetcher/testing/lib.buri",
        r#"from "platform/effect" import { Response };
from "//platform/effect/fetcher" import { Fetcher };

export struct TestFetcher {}

impl Fetcher for TestFetcher {
    fn getResponse(self, mode: Str): Result<Response, Str> {
        .Err("test")
    }
}
"#,
    );
    s.write(
        "platform/api/BUILD.buri",
        r#"platform {
    dependencies: ["//platform/effect/fetcher"]

    entry {
        name: "api"
        backend: JS
        js: "api.mjs"
        handlers: ["echoReqUrl", "fetchStatus"]
    }
}
"#,
    );
    s.write(
        "platform/api/platform.buri",
        r#"from "platform/effect" import { Request, Response };
from "//platform/effect/fetcher" import { Fetcher };

export struct ApiHost {
    export fetcher: HostFetcher,
}

export struct HostFetcher {}

impl Fetcher for HostFetcher {
    fn getResponse(self, mode: Str): Result<Response, Str>;
}

export fn echoReqUrl(req: Request): Str;
export fn fetchStatus(host: ApiHost, mode: Str): Int;
"#,
    );
    s.write(
        "platform/api/api.mjs",
        r#"import { echoReqUrl, fetchStatus } from "buri:program";

export const HostFetcher = {
    async getResponse(_self, mode) {
        if (mode === "ok") {
            return new Response("hello", {
                status: 201,
                headers: [["x-ok", "yes"]],
            });
        }
        if (mode === "big-status") {
            return {
                status: 10n ** 30n,
                headers: [],
                async arrayBuffer() { return new ArrayBuffer(0); },
            };
        }
        if (mode === "float-status") {
            return {
                status: 1.5,
                headers: [],
                async arrayBuffer() { return new ArrayBuffer(0); },
            };
        }
        if (mode === "bad-headers") {
            return {
                status: 200,
                headers: [[null, 456]],
                async arrayBuffer() { return new ArrayBuffer(0); },
            };
        }
        throw new Error("expected-err");
    },
};

export default { echoReqUrl, fetchStatus };
"#,
    );
    s.write(
        "cmd/app/BUILD.buri",
        r#"binary {
    dependencies: ["//platform/api", "//platform/effect/fetcher"]
    outputs: [
        { platform: "//platform/api" },
    ]
}
"#,
    );
    s.write(
        "cmd/app/main.buri",
        r#"from "platform/effect" import { Request };
from "//platform/api" import { ApiHost };
from "//platform/effect/fetcher" import * as fetcher;
from "//platform/effect/fetcher" import { Fetcher };

export fn echoReqUrl(req: Request): Str {
    req.url
}

export fn fetchStatus(host: ApiHost, mode: Str): Int {
    let ctx = context {
        Fetcher: host.fetcher,
    };
    match (fetcher.getResponse(ctx, mode)) {
        .Ok(r) => r.status,
        .Err(_) => -1,
    }
}
"#,
    );

    let build = s.buri(&["build", "--release", "//cmd/app"]);
    assert!(
        build.status.success(),
        "expected release JS build to succeed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr),
    );

    s.write(
        "drive.mjs",
        r#"import api from "./.buri/out/platform/api/cmd/app/api.mjs";

async function expectAbort(label, fn) {
    let trapped = false;
    try {
        await fn();
    } catch (e) {
        trapped = true;
        if (!e || e.$buri !== true) {
            throw new Error(`${label}: expected $abort ($buri === true), got: ${e}`);
        }
    }
    if (!trapped) {
        throw new Error(`${label}: expected $abort trap, but succeeded`);
    }
}

// Valid Request
const okReq = new Request("https://example.com/ok", {
    method: "GET",
    headers: [["x-test", "1"]],
});
if (await api.echoReqUrl(okReq) !== "https://example.com/ok") {
    throw new Error("valid Request failed");
}

// Crafted Requests
await expectAbort("req-url-int", () => api.echoReqUrl({ method: "GET", url: 123, headers: [] }));
await expectAbort("req-method-int", () => api.echoReqUrl({ method: 123, url: "https://example.com", headers: [] }));
await expectAbort("req-bad-headers", () => api.echoReqUrl({ method: "GET", url: "https://example.com", headers: [[null, 456]] }));
await expectAbort("req-null-headers", () => api.echoReqUrl({ method: "GET", url: "https://example.com", headers: null }));

// Valid Response & legitimate JS Error -> .Err(-1)
const okStatus = await api.fetchStatus("ok");
if (okStatus !== 201n) {
    throw new Error(`valid Response failed: got ${okStatus}`);
}
if (await api.fetchStatus("err") !== -1n) {
    throw new Error("expected .Err -> -1");
}

// Crafted Responses MUST trap with $abort (not become .Err)
await expectAbort("resp-big-status", () => api.fetchStatus("big-status"));
await expectAbort("resp-float-status", () => api.fetchStatus("float-status"));
await expectAbort("resp-bad-headers", () => api.fetchStatus("bad-headers"));

console.log("ok");
"#,
    );

    let run = Command::new("node")
        .arg("drive.mjs")
        .current_dir(&s.root)
        .output()
        .expect("run node drive.mjs");
    assert!(
        run.status.success(),
        "request/response validation driver failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr),
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "ok");
}

#[test]
fn verify_audit_r5_collect_ret_structs_nested_transition_param() {
    // R5-4: `collect_ret_structs` must still scan fields/type-args of a
    // returned transition-bearing struct `S` for OTHER transition-bearing
    // parameter structs `T` (`fn bypass(s: S, t: T): S` where `S` contains
    // field `t: T`).
    let bad = Scratch::new("audit-r5-nested-transition-param");
    bad.write("lib/m/BUILD.buri", "library {}\n");
    bad.write(
        "lib/m/lib.buri",
        r#"export struct T {
    export v: Int,
    transition (self.v >= old(self.v)),
}

export struct S {
    export n: Int,
    export t: T,
    transition (self.n >= old(self.n)),
}

export fn bypass(s: S, t: T): S {
    S { n: s.n + 1, t: T { v: t.v - 1 } }
}
"#,
    );
    let out = bad.buri(&["verify", "--force", "//lib/m"]);
    assert!(
        !out.status.success(),
        "expected `fn bypass(s: S, t: T): S` to be rejected:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(
        combined.contains("transition of `T` inside unextractable return container"),
        "expected unextractable transition diagnostic for `T`, got:\n{combined}"
    );
}

#[test]
fn verify_audit_r6_d1_js_crossing_copies_arrays_and_tuples() {
    // R6-D1: `to_js` must never hand live or globally interned Buri arrays or
    // tuples directly to external JavaScript where mutation would corrupt `$c0`
    // and break proved `ensures` / elided `list.at` bounds checks.
    let s = Scratch::new("audit-r6-d1-js-crossing-copy");
    s.write(
        "platform/api/BUILD.buri",
        r#"platform {
    entry {
        name: "api"
        backend: JS
        js: "api.mjs"
        handlers: ["getRoles", "firstRole", "getPair", "readPairFirst", "getNested"]
    }
}
"#,
    );
    s.write(
        "platform/api/platform.buri",
        r#"export fn getRoles(): [Str];
export fn firstRole(): Str;
export fn getPair(): (Str, Bool);
export fn readPairFirst(): Str;
export fn getNested(): [[Str]];
"#,
    );
    s.write(
        "platform/api/api.mjs",
        r#"import { getRoles, firstRole, getPair, readPairFirst, getNested } from "buri:program";
export default { getRoles, firstRole, getPair, readPairFirst, getNested };
"#,
    );
    s.write(
        "cmd/app/BUILD.buri",
        r#"binary {
    dependencies: ["//platform/api"]
    outputs: [
        { platform: "//platform/api" },
    ]
}
"#,
    );
    s.write(
        "cmd/app/main.buri",
        r#"export fn getRoles(): [Str]
    ensures (return.length() == 2)
{
    ["admin", "user"]
}

export fn firstRole(): Str {
    getRoles().at(0)
}

export fn getPair(): (Str, Bool) {
    ("ok", true)
}

export fn readPairFirst(): Str {
    getPair().0
}

export fn getNested(): [[Str]] {
    [["a", "b"]]
}
"#,
    );

    let build = s.buri(&["build", "--release", "//cmd/app"]);
    assert!(
        build.status.success(),
        "expected release JS build to succeed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr),
    );

    s.write(
        "drive.mjs",
        r#"import api from "./.buri/out/platform/api/cmd/app/api.mjs";

// 1. Mutating returned `[Str]` must NOT corrupt interned `ROLES`.
const r1 = await api.getRoles();
if (!Array.isArray(r1) || r1.length !== 2 || r1[0] !== "admin" || r1[1] !== "user") {
    throw new Error(`unexpected initial roles: ${JSON.stringify(r1)}`);
}
r1.length = 0;
r1.push("pwned");

const r2 = await api.getRoles();
if (!Array.isArray(r2) || r2.length !== 2 || r2[0] !== "admin" || r2[1] !== "user") {
    throw new Error(`interned ROLES was mutated via JS return alias: ${JSON.stringify(r2)}`);
}
if (await api.firstRole() !== "admin") {
    throw new Error(`elided ROLES.at(0) returned corrupted value: ${await api.firstRole()}`);
}

// 2. Mutating returned `(Str, Bool)` must NOT corrupt interned `PAIR`.
const p1 = await api.getPair();
if (!Array.isArray(p1) || p1.length !== 2 || p1[0] !== "ok" || p1[1] !== true) {
    throw new Error(`unexpected initial pair: ${JSON.stringify(p1)}`);
}
p1[0] = "corrupted";
p1[1] = false;

const p2 = await api.getPair();
if (!Array.isArray(p2) || p2.length !== 2 || p2[0] !== "ok" || p2[1] !== true) {
    throw new Error(`interned PAIR was mutated via JS return alias: ${JSON.stringify(p2)}`);
}
if (await api.readPairFirst() !== "ok") {
    throw new Error(`PAIR.0 returned corrupted value: ${await api.readPairFirst()}`);
}

// 3. Mutating returned `[[Str]]` (outer and inner) must NOT corrupt interned `NESTED`.
const n1 = await api.getNested();
n1[0][0] = "hacked";
n1.length = 0;
const n2 = await api.getNested();
if (!Array.isArray(n2) || n2.length !== 1 || n2[0][0] !== "a" || n2[0][1] !== "b") {
    throw new Error(`interned NESTED was mutated via JS return alias: ${JSON.stringify(n2)}`);
}

console.log("ok");
"#,
    );

    let run = Command::new("node")
        .arg("drive.mjs")
        .current_dir(&s.root)
        .output()
        .expect("run node drive.mjs");
    assert!(
        run.status.success(),
        "JS crossing copy driver failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr),
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "ok");
}

#[test]
fn verify_audit_r6_d2_nested_and_let_ghost_patterns_rejected() {
    // R6-D2: `expr_is_proof_only` must recursively detect ghost fields in
    // nested patterns (Tuple, Variant, Array, Or, Bind, nested Struct) and
    // `Stmt::Let` patterns inside boundary `requires` and `invariant` clauses.
    let cases: &[(&str, &str, &str, &str)] = &[
        (
            "nested-tuple-requires",
            r#"export fn entry(x: Int): Int;"#,
            r#"from "//lib/types" import { Token };
export fn entry(x: Int): Int
    requires ({
        let tok = Token { id: x, verified: true };
        match ((tok, 0)) {
            (Token { verified: true, .. }, _) => true,
            _ => false,
        }
    })
{
    x
}
"#,
            "proof-only `requires`",
        ),
        (
            "nested-tuple-invariant",
            r#"from "//lib/types" import { WrappedTupleInv };
export fn entry(w: WrappedTupleInv): Int;"#,
            r#"from "//lib/types" import { WrappedTupleInv };
export fn entry(w: WrappedTupleInv): Int {
    w.id
}
"#,
            "proof-only `invariant`",
        ),
        (
            "let-ghost-requires",
            r#"export fn entry(x: Int): Int;"#,
            r#"from "//lib/types" import { Token };
export fn entry(x: Int): Int
    requires ({
        let tok = Token { id: x, verified: true };
        let Token { verified, .. } = tok;
        verified
    })
{
    x
}
"#,
            "proof-only `requires`",
        ),
        (
            "nested-variant-requires",
            r#"export fn entry(x: Int): Int;"#,
            r#"from "//lib/types" import { Token };
export fn entry(x: Int): Int
    requires ({
        let opt: Option<Token> = .Some(Token { id: x, verified: true });
        match (opt) {
            .Some(Token { verified: true, .. }) => true,
            _ => false,
        }
    })
{
    x
}
"#,
            "proof-only `requires`",
        ),
        (
            "nested-array-requires",
            r#"export fn entry(x: Int): Int;"#,
            r#"from "//lib/types" import { Token };
export fn entry(x: Int): Int
    requires ({
        let toks: [Token] = [Token { id: x, verified: true }];
        match (toks) {
            [Token { verified: true, .. }, ..] => true,
            _ => false,
        }
    })
{
    x
}
"#,
            "proof-only `requires`",
        ),
        (
            "nested-or-and-bind-requires",
            r#"export fn entry(x: Int): Int;"#,
            r#"from "//lib/types" import { Token };
export fn entry(x: Int): Int
    requires ({
        let tok = Token { id: x, verified: true };
        match (tok) {
            t @ Token { verified: true, .. } => true,
            _ => false,
        }
    })
{
    x
}
"#,
            "proof-only `requires`",
        ),
        (
            "nested-or-requires",
            r#"export fn entry(x: Int): Int;"#,
            r#"from "//lib/types" import { Token };
export fn entry(x: Int): Int
    requires ({
        let tok = Token { id: x, verified: true };
        match (tok) {
            Token { verified: true, .. } | Token { id: 0, .. } => true,
            _ => false,
        }
    })
{
    x
}
"#,
            "proof-only `requires`",
        ),
    ];

    for (label, plat_sig, main_src, expected) in cases {
        let s = Scratch::new(&format!("audit-r6-d2-{label}"));
        s.write(
            "lib/types/BUILD.buri",
            "library {\n    visibility: [\"//visibility:public\"]\n}\n",
        );
        s.write(
            "lib/types/lib.buri",
            r#"export struct Token {
    export id: Int,
    export ghost verified: Bool,
}

export struct WrappedTupleInv {
    export id: Int,
    invariant ({
        let tok = Token { id: self.id, verified: true };
        match ((tok, 0)) {
            (Token { verified: true, .. }, _) => true,
            _ => false,
        }
    }),
}
"#,
        );
        s.write(
            "platform/api/BUILD.buri",
            r#"platform {
    dependencies: ["//lib/types"]

    entry {
        name: "api"
        backend: JS
        js: "api.mjs"
        handlers: ["entry"]
    }
}
"#,
        );
        s.write("platform/api/platform.buri", plat_sig);
        s.write(
            "platform/api/api.mjs",
            "import { entry } from \"buri:program\";\nexport default { entry };\n",
        );
        s.write(
            "cmd/app/BUILD.buri",
            r#"binary {
    dependencies: ["//lib/types", "//platform/api"]
    outputs: [
        { platform: "//platform/api" },
    ]
}
"#,
        );
        s.write("cmd/app/main.buri", main_src);

        let build = s.buri(&["build", "--release", "//cmd/app"]);
        let stderr = String::from_utf8_lossy(&build.stderr);
        assert!(
            !build.status.success(),
            "{label}: expected release build to reject proof-only boundary contract, got:\nstdout:\n{}\nstderr:\n{stderr}",
            String::from_utf8_lossy(&build.stdout),
        );
        assert!(
            stderr.contains(expected),
            "{label}: expected `{expected}` in stderr, got:\n{stderr}"
        );
    }

    // Positive control: non-ghost nested patterns (Tuple, Variant, Array, Or,
    // Bind `@`, `let`) in a boundary `requires` are executable and accepted.
    let ok = Scratch::new("audit-r6-d2-non-ghost-ok");
    ok.write(
        "lib/types/BUILD.buri",
        "library {\n    visibility: [\"//visibility:public\"]\n}\n",
    );
    ok.write(
        "lib/types/lib.buri",
        r#"export struct Token {
    export id: Int,
}

export struct GhostTok {
    export id: Int,
    export ghost verified: Bool,
}
"#,
    );
    ok.write(
        "platform/api/BUILD.buri",
        r#"platform {
    dependencies: ["//lib/types"]

    entry {
        name: "api"
        backend: JS
        js: "api.mjs"
        handlers: ["entry"]
    }
}
"#,
    );
    ok.write(
        "platform/api/platform.buri",
        r#"from "//lib/types" import { Token };
export fn entry(tok: Token, opt: Option<Token>, toks: [Token]): Int;
"#,
    );
    ok.write(
        "platform/api/api.mjs",
        "import { entry } from \"buri:program\";\nexport default { entry };\n",
    );
    ok.write(
        "cmd/app/BUILD.buri",
        r#"binary {
    dependencies: ["//lib/types", "//platform/api"]
    outputs: [
        { platform: "//platform/api" },
    ]
}
"#,
    );
    ok.write(
        "cmd/app/main.buri",
        r#"from "//lib/types" import { GhostTok, Token };
export fn entry(tok: Token, opt: Option<Token>, toks: [Token]): Int
    requires ({
        let Token { id, .. } = tok;
        let g = GhostTok { id: tok.id, verified: true };
        let d = match (g) {
            GhostTok { id: gid, verified: _ } => gid >= 0,
        };
        let a = match ((tok, 0)) {
            (t @ Token { id: 1, .. }, _) => t.id > 0,
            _ => true,
        };
        let b = match (opt) {
            .Some(Token { id: 1, .. }) | .None => true,
            _ => true,
        };
        let c = match (toks) {
            [Token { id: 1, .. }, ..] => true,
            _ => true,
        };
        id >= 0 && a && b && c && d
    })
{
    tok.id
}
"#,
    );
    let ok_build = ok.buri(&["build", "--release", "//cmd/app"]);
    assert!(
        ok_build.status.success(),
        "expected non-ghost nested patterns in boundary requires to succeed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&ok_build.stdout),
        String::from_utf8_lossy(&ok_build.stderr),
    );
}

#[test]
fn verify_audit_r6_a1_record_enum_variant_pattern_field_order() {
    // R6-A1: Record enum variant patterns must index payload fields by `f.index`
    // (declared field slot), not by pattern source order.
    assert_lib_verifies(
        "r6-a1-record-enum-pat-ok",
        r#"export enum Pair {
    Mk { a: Int, b: Int },
}

export fn matchReversed(): Int
    ensures (return == 1020)
{
    let p = Pair.Mk { a: 10, b: 20 };
    match (p) {
        .Mk { b, a } => a * 100 + b,
    }
}

export fn matchPartial(): Int
    ensures (return == 20)
{
    let p = Pair.Mk { a: 10, b: 20 };
    match (p) {
        .Mk { b, .. } => b,
    }
}

export fn matchUnknownConsistentA(p: Pair): Int
    ensures (return == 0)
{
    match (p) {
        .Mk { b, a } => match (p) {
            .Mk { a: a2, b: _ } => a - a2,
        },
    }
}

export fn matchUnknownConsistentB(p: Pair): Int
    ensures (return == 0)
{
    match (p) {
        .Mk { b, a } => match (p) {
            .Mk { a: _, b: b2 } => b - b2,
        },
    }
}
"#,
    );

    assert_lib_fails_verify(
        "r6-a1-record-enum-pat-swapped-rejected",
        r#"export enum Pair {
    Mk { a: Int, b: Int },
}

export fn bogusSwapped(): Int
    ensures (return == 1)
{
    let p = Pair.Mk { a: 1, b: 2 };
    match (p) {
        .Mk { b, a } => b,
    }
}
"#,
    );
}

#[test]
fn verify_audit_r6_a2_try_preserves_unknown_dirty_from_hof() {
    // R6-A2: `ExprKind::Try` must not wipe `unknown_dirty` on `.Err` early returns
    // when the call passed a dirty closure or HOF write argument.
    let bad = Scratch::new("r6-a2-try-dirty-hof-err");
    bad.write("lib/m/BUILD.buri", "library {}\n");
    bad.write(
        "lib/m/lib.buri",
        r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite, IoError, Path };
from "platform/effect" import { Allocator };

fn helperWriteThenSync<C: Allocator + FileSystemWrite>(
    ctx: C, p: Path, f: fn() => Int,
): Result<(), IoError> {
    let _ = f();
    let () = fs.writeText(ctx, p, "ok")?;
    fs.sync(ctx, p)
}

export fn badTryDirtyClosure<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    let cb = fn() => {
        let _ = fs.writeText(ctx, file, "dirty").ignore();
        0
    };
    let () = helperWriteThenSync(ctx, file, cb)?;
    .Ok(())
}
"#,
    );
    let out = bad.buri(&["verify", "--force", "//lib/m"]);
    assert!(
        !out.status.success(),
        "expected `badTryDirtyClosure` to fail onCrash verification:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );

    // Clean closure passed to the same helper must still verify cleanly.
    let good = Scratch::new("r6-a2-try-clean-hof-ok");
    good.write("lib/m/BUILD.buri", "library {}\n");
    good.write(
        "lib/m/lib.buri",
        r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite, IoError, Path };
from "platform/effect" import { Allocator };

fn helperSyncOnly<C: Allocator + FileSystemWrite>(
    ctx: C, p: Path, f: fn() => Int,
): Result<(), IoError> {
    let _ = f();
    fs.sync(ctx, p)
}

export fn okTryCleanClosure<C: Allocator + FileSystemWrite>(
    ctx: C, file: Path,
): Result<(), IoError>
    onCrash durable (true)
{
    let () = helperSyncOnly(ctx, file, fn() => 42)?;
    .Ok(())
}
"#,
    );
    let out_ok = good.buri(&["verify", "--force", "//lib/m"]);
    assert!(
        out_ok.status.success(),
        "expected `okTryCleanClosure` to pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out_ok.stdout),
        String::from_utf8_lossy(&out_ok.stderr),
    );
}

#[test]
fn verify_audit_r6_a3_unextractable_transition_in_fn_return() {
    // R6-A3: `collect_unextractable_transition_cons` (and `collect_ret_structs`)
    // must recurse into `TyKind::Fn(params, ret)` so returning a closure that
    // produces or mentions a transition-bearing struct does not bypass its transition.
    for (tag, src) in [
        (
            "r6-a3-direct-fn-return",
            r#"export struct Counter {
    export n: Int,
    transition (self.n >= old(self.n)),
}

export fn bypassDirect(c: Counter): fn() => Counter {
    fn() => Counter { n: c.n - 1 }
}
"#,
        ),
        (
            "r6-a3-array-fn-param-return",
            r#"export struct Counter {
    export n: Int,
    transition (self.n >= old(self.n)),
}

export fn bypassInArray(c: Counter): [fn(Counter) => Counter] {
    [fn(x) => Counter { n: x.n - 1 }]
}
"#,
        ),
    ] {
        let s = Scratch::new(tag);
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["verify", "--force", "//lib/m"]);
        assert!(
            !out.status.success(),
            "{tag}: expected verification failure:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        assert!(
            combined.contains("transition of `Counter` inside unextractable return container"),
            "{tag}: expected unextractable transition diagnostic for `Counter`, got:\n{combined}"
        );
    }
}

#[test]
fn verify_audit_r6_b2_refinement_record_enum_variant_pattern_field_order() {
    // R6-B2: `refinement.rs` must bind `PatKind::Variant` fields by `f.index`
    // on both `lookup_enum` hit and miss paths.
    assert_lib_verifies(
        "r6-b2-refinement-record-enum-ok",
        r#"export enum Pair {
    Mk { a: Int, b: Int },
}
derive Equal for Pair;

export fn matchKnown(): Int {
    let p = Pair.Mk { a: 1, b: 2 };
    match (p) {
        .Mk { b, a } => a * 10 + b,
    }
}

export fn roundTrip(p: Pair): Pair {
    match (p) {
        .Mk { b, a } => Pair.Mk { a: a, b: b },
    }
}

refinement OkRecordEnum {
    project(x: Int): Int { x }
    step known() ensures (matchKnown() == 12);
    step unknownParam(p: Pair) ensures (roundTrip(p) == p);
}
"#,
    );

    assert_lib_fails_verify(
        "r6-b2-refinement-record-enum-swapped-rejected",
        r#"export enum Pair {
    Mk { a: Int, b: Int },
}

export fn matchKnownBad(): Bool {
    let p = Pair.Mk { a: 1, b: 2 };
    match (p) {
        .Mk { b, a } => b == 1 && a == 2,
    }
}

refinement BadRecordEnum {
    project(x: Int): Int { x }
    step known() ensures (matchKnownBad() == true);
}
"#,
    );
}

#[test]
fn verify_audit_r6_b3_refinement_multibyte_str_char_length() {
    // R6-B3: `ExprKind::Str` in `refinement.rs` must use Unicode scalar count
    // (`.chars().count()`), not UTF-8 byte length (`.len()`).
    assert_lib_verifies(
        "r6-b3-refinement-str-char-len-ok",
        r#"refinement OkUtf8Len {
    project(x: Int): Int { x }
    step check() ensures ("é".length() == 1);
}
"#,
    );

    assert_lib_fails_verify(
        "r6-b3-refinement-str-byte-len-rejected",
        r#"refinement BadUtf8ByteLen {
    project(x: Int): Int { x }
    step check() ensures ("é".length() == 2);
}
"#,
    );
}

#[test]
fn verify_audit_r6_c1_cache_invalidates_on_tycon_def_and_equal_impl() {
    // R6-C1: `VerifyCache` must hash `tycon.def` and `Equal` `is_derived()`
    // so changing a struct's `Equal` impl (derived -> custom) or field ghostness
    // invalidates cached proofs without `--force`.
    {
        let s = Scratch::new("r6-c1-cache-equal-impl-invalidation");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"export struct Box {
    export x: Int,
}
derive Equal for Box;

export fn getX(a: Box, b: Box): Int
    requires (a == b)
    ensures (return == b.x)
{
    a.x
}
"#,
        );
        let first = s.buri(&["verify", "//lib/m"]);
        assert!(
            first.status.success(),
            "initial verify with derived Equal should pass:\n{}",
            String::from_utf8_lossy(&first.stderr),
        );

        // Replace derived `Equal` with a custom `impl Equal` without touching `getX`.
        s.write(
            "lib/m/lib.buri",
            r#"export struct Box {
    export x: Int,
}

impl Equal for Box {
    fn eq(self, other: Box): Bool {
        self.x != other.x
    }
}

export fn getX(a: Box, b: Box): Int
    requires (a == b)
    ensures (return == b.x)
{
    a.x
}
"#,
        );
        let second = s.buri(&["verify", "//lib/m"]);
        assert!(
            !second.status.success(),
            "changing derived Equal to custom impl Equal must invalidate verify cache and fail:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&second.stdout),
            String::from_utf8_lossy(&second.stderr),
        );
    }

    {
        let s = Scratch::new("r6-c1-cache-tycon-ghost-invalidation");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"export struct Pair {
    export a: Int,
    export b: Int,
}
derive Equal for Pair;

export fn getA(p: Pair, q: Pair): Int
    requires (p == q)
    ensures (return == q.a)
{
    p.a
}
"#,
        );
        let first = s.buri(&["verify", "//lib/m"]);
        assert!(
            first.status.success(),
            "initial verify with non-ghost fields should pass:\n{}",
            String::from_utf8_lossy(&first.stderr),
        );

        // Mark `b` as `ghost` (disabling structural equality) without touching `getA`.
        s.write(
            "lib/m/lib.buri",
            r#"export struct Pair {
    export a: Int,
    export ghost b: Int,
}
derive Equal for Pair;

export fn getA(p: Pair, q: Pair): Int
    requires (p == q)
    ensures (return == q.a)
{
    p.a
}
"#,
        );
        let second = s.buri(&["verify", "//lib/m"]);
        assert!(
            !second.status.success(),
            "marking a field ghost must invalidate verify cache and fail:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&second.stdout),
            String::from_utf8_lossy(&second.stderr),
        );
    }
}

#[test]
fn r7_verifier_const_cycles_refinement_and_cache_soundness() {
    // R7-A1: `verify_const` must pass `cycles` so non-terminating pure functions
    // are not unfolded into `0 == 1` contradictions inside module-level `let` initializers.
    {
        let s = Scratch::new("r7-a1-verify-const-cycles");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"fn bad(x: Int): Int {
    bad(x) + 1
}

fn okPred(y: Int): Bool {
    true
}

fn noopWithReq(x: Int): Int
    requires (okPred(bad(x)))
{
    0
}

fn divBy(x: Int): Int
    requires (x != 0)
{
    100 / x
}

export let BOOM: Int = {
    let _ = noopWithReq(0);
    divBy(0)
};
"#,
        );
        let out = s.buri(&["verify", "//lib/m"]);
        assert!(
            !out.status.success(),
            "verify_const must reject divBy(0) instead of unfolding non-terminating bad(0):\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
    }

    // R7-B1a: `cycles.rs` must walk `ExprKind::Const` initializers so `Fn -> Const -> Fn`
    // cycles cannot inhabit an impossible struct or prove `ensures (false)` in a `lemma`.
    {
        let s = Scratch::new("r7-b1-const-cycle-lemma");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"struct Impossible {
    x: Int,
    invariant (self.x > 0 && self.x < 0),
}

let K: Impossible = makeImpossible();

fn makeImpossible(): Impossible {
    K
}

lemma proveFalse(): Int
    ensures (false)
{
    let _ = K;
    let _ = K;
    0
}
"#,
        );
        let out = s.buri(&["verify", "//lib/m"]);
        assert!(
            !out.status.success(),
            "lemma reaching Fn -> Const -> Fn cycle must be rejected:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
    }

    // R7-B1b: `cycles.rs` must propagate `FnRef` inside `ExprKind::Const` initializers.
    {
        let s = Scratch::new("r7-b1-const-fnref-cycle");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"let LOOP_FN: (Int) => Int = diverge;

export fn diverge(n: Int): Int
    requires (n >= 0)
    decreases (n)
{
    LOOP_FN(n)
}
"#,
        );
        let out = s.buri(&["verify", "//lib/m"]);
        assert!(
            !out.status.success(),
            "FnRef hidden in module const must be rejected as an unverified cycle:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
    }

    // R7-B2: `refinement.rs` must gate callee `ensures` on `can_assume_callee_ensures`
    // so bodyless non-stdlib `ensures` from a platform package cannot be assumed vacuously.
    {
        let s = Scratch::new("r7-b2-refinement-bodyless-ensures");
        s.write(
            "platform/api/BUILD.buri",
            r#"platform {
    entry {
        name: "api"
        backend: JS
        js: "api.mjs"
        handlers: ["run"]
    }
}
"#,
        );
        s.write(
            "platform/api/api.mjs",
            "export const ApiHost = { bogus(x) { return x; } };\n",
        );
        s.write(
            "platform/api/platform.buri",
            r#"export struct ApiHost {}

impl ApiHost {
    export fn bogus(self, x: Int): Int
        ensures (false);
}
"#,
        );
        s.write(
            "cmd/app/BUILD.buri",
            r#"binary {
    dependencies: ["//platform/api"]
}
"#,
        );
        s.write(
            "cmd/app/main.buri",
            r#"from "//platform/api" import { ApiHost };

refinement BadRef {
    project(s: Int): Int { s }
    init bad(host: ApiHost): { let _ = host.bogus(0); 1 } => 0;
}

export fn run(host: ApiHost): Int {
    0
}
"#,
        );
        let out = s.buri(&["verify", "//cmd/app"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && stderr.contains("cannot assume `ensures` of bodyless"),
            "refinement must reject bodyless non-stdlib ensures:\nstdout:\n{}\nstderr:\n{stderr}",
            String::from_utf8_lossy(&out.stdout),
        );
    }

    // R7-C1: `VerifyCache` must hash `checked.bodies.contains_key(&cid)` for callees.
    {
        let s = Scratch::new("r7-c1-cache-callee-has-body");
        s.write(
            "lib/types/BUILD.buri",
            "library {\n    visibility: [\"//visibility:public\"]\n}\n",
        );
        s.write(
            "lib/types/lib.buri",
            r#"export struct Counter {
    export value: Int,
    invariant (self.value >= 0),
    transition (self.value >= old(self.value)),
}
"#,
        );
        s.write(
            "platform/api/BUILD.buri",
            r#"platform {
    dependencies: ["//lib/types"]

    entry {
        name: "api"
        backend: JS
        js: "api.mjs"
        handlers: ["run"]
    }
}
"#,
        );
        s.write(
            "platform/api/api.mjs",
            "export const ApiHost = { bump(c) { return c; } };\n",
        );
        s.write(
            "platform/api/platform.buri",
            r#"from "//lib/types" import { Counter };

export struct ApiHost {}

impl ApiHost {
    export fn bump(self, c: Counter): Counter {
        Counter { value: c.value + 1 }
    }
}
"#,
        );
        s.write(
            "cmd/app/BUILD.buri",
            r#"binary {
    dependencies: ["//platform/api", "//lib/types"]
}
"#,
        );
        s.write(
            "cmd/app/main.buri",
            r#"from "//lib/types" import { Counter };
from "//platform/api" import { ApiHost };

export fn run(host: ApiHost, c: Counter): Counter {
    host.bump(c)
}
"#,
        );
        let first = s.buri(&["verify", "//cmd/app"]);
        assert!(
            first.status.success(),
            "initial verify with bodyful bump should pass:\n{}",
            String::from_utf8_lossy(&first.stderr),
        );

        s.write(
            "platform/api/platform.buri",
            r#"from "//lib/types" import { Counter };

export struct ApiHost {}

impl ApiHost {
    export fn bump(self, c: Counter): Counter;
}
"#,
        );
        let second = s.buri(&["verify", "//cmd/app"]);
        assert!(
            !second.status.success(),
            "making bump bodyless must invalidate verify cache and fail transition:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&second.stdout),
            String::from_utf8_lossy(&second.stderr),
        );
    }

    // R7-C2: `VerifyCache` must hash `fn_info(cid).is_lemma` for referenced callees.
    {
        let s = Scratch::new("r7-c2-cache-callee-is-lemma");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"fn helper(x: Int): Bool { true }

export fn caller(x: Int): Bool
    ensures (return == true || return == false)
{
    let f = helper;
    f(x)
}
"#,
        );
        let first = s.buri(&["verify", "//lib/m"]);
        assert!(
            first.status.success(),
            "initial verify with fn helper should pass:\n{}",
            String::from_utf8_lossy(&first.stderr),
        );

        s.write(
            "lib/m/lib.buri",
            r#"lemma helper(x: Int): Bool { true }

export fn caller(x: Int): Bool
    ensures (return == true || return == false)
{
    let f = helper;
    f(x)
}
"#,
        );
        let second = s.buri(&["verify", "//lib/m"]);
        assert!(
            !second.status.success(),
            "changing fn helper to lemma must invalidate verify cache and fail:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&second.stdout),
            String::from_utf8_lossy(&second.stderr),
        );
    }
}

#[test]
fn r7_js_crossing_and_hosted_ui_soundness() {
    // R7-D1/D2/D3: JS crossing must reject structs with ghost fields, private
    // fields (such as `Signal<T>`), phantom type parameters, and `derive Flags`.
    let rejected_cases: &[(&str, &str)] = &[
        (
            "ghost-field",
            r#"from "//lib/types" import { Carrier };
export fn entry(c: Carrier): Int;
"#,
        ),
        (
            "private-field",
            r#"from "//lib/types" import { Opaque };
export fn entry(o: Opaque): Int;
"#,
        ),
        (
            "signal-phantom-private",
            r#"from "ui/signal" import { Signal };
from "//lib/types" import { Pos };
export fn entry(sig: Signal<Pos>): Int;
"#,
        ),
        (
            "phantom-param",
            r#"from "//lib/types" import { PhantomTag, Pos };
export fn entry(t: PhantomTag<Pos>): Int;
"#,
        ),
        (
            "derive-flags",
            r#"from "//lib/types" import { Perm };
export fn entry(p: Perm): Int;
"#,
        ),
    ];

    for (label, plat_buri) in rejected_cases {
        let s = Scratch::new(&format!("r7-js-crossing-reject-{label}"));
        s.write(
            "lib/types/BUILD.buri",
            "library {\n    visibility: [\"//visibility:public\"]\n}\n",
        );
        s.write(
            "lib/types/lib.buri",
            r#"from "core/flags" import { Flags };

export struct Pos {
    export value: Int,
    invariant (self.value > 0),
}

export struct Carrier {
    export tag: Int,
    export ghost witness: Pos,
}

export struct Opaque {
    secret: Int,
}

export struct PhantomTag<T> {
    export id: Int,
}

export struct Perm {
    export read: Bool,
    export write: Bool,
}
derive Flags for Perm;
"#,
        );
        s.write(
            "platform/api/BUILD.buri",
            r#"platform {
    dependencies: ["//lib/types"]

    entry {
        name: "api"
        backend: JS
        js: "api.mjs"
        handlers: ["entry"]
    }
}
"#,
        );
        s.write("platform/api/platform.buri", plat_buri);
        s.write(
            "platform/api/api.mjs",
            "import { entry } from \"buri:program\";\nexport default { entry };\n",
        );
        s.write(
            "cmd/app/BUILD.buri",
            r#"binary {
    dependencies: ["//lib/types", "//platform/api"]
    outputs: [
        { platform: "//platform/api" },
    ]
}
"#,
        );
        s.write("cmd/app/main.buri", "export fn entry(): Int { 0 }\n");

        let build = s.buri(&["build", "--release", "//cmd/app"]);
        let stderr = String::from_utf8_lossy(&build.stderr);
        assert!(
            !build.status.success() && stderr.contains("type-not-crossable"),
            "{label}: expected `type-not-crossable`, got:\nstdout:\n{}\nstderr:\n{stderr}",
            String::from_utf8_lossy(&build.stdout),
        );
    }

    // R7-D4: `buri:ui` `write(id, v)` must accept JS-created signals and reject
    // writing to signal IDs owned by Buri code.
    {
        let s = Scratch::new("r7-d4-hosted-ui-write-ownership");
        s.write(
            "platform/api/BUILD.buri",
            r#"platform {
    entry {
        name: "api"
        backend: JS
        js: "api.mjs"
        handlers: ["run"]
    }
}
"#,
        );
        s.write(
            "platform/api/platform.buri",
            r#"from "platform/host" import { HostUi };

export struct JsProbe {}
impl JsProbe {
    export fn probe(self): Int;
}

export struct ApiHost {
    export ui: HostUi,
    export probe: JsProbe,
}

export struct Boxed<T> {
    export item: T,
}

export fn run(host: ApiHost, b: Boxed<Int>): Int;
"#,
        );
        s.write(
            "platform/api/api.mjs",
            r#"import { run } from "buri:program";
import { signal, write } from "buri:ui";

export const JsProbe = {
    probe: (_self) => {
        const own = signal(1n);
        write(own, 2n);
        let rejected = false;
        try {
            write(0n, 999n);
        } catch (e) {
            rejected = String(e).includes("signal not owned by JS host");
        }
        return rejected ? 1n : 0n;
    },
};

export default { run };
"#,
        );
        s.write(
            "cmd/app/BUILD.buri",
            r#"binary {
    dependencies: ["//platform/api"]
    outputs: [
        { platform: "//platform/api" },
    ]
}
"#,
        );
        s.write(
            "cmd/app/main.buri",
            r#"from "platform/effect" import { Ui };
from "ui/signal" import * as signal;
from "//platform/api" import { ApiHost, Boxed };

export fn run(host: ApiHost, b: Boxed<Int>): Int {
    let _s = signal.signal(context { Ui: host.ui }, b.item);
    host.probe.probe()
}
"#,
        );
        let build = s.buri(&["build", "--release", "//cmd/app"]);
        assert!(
            build.status.success(),
            "r7-d4 build failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr),
        );
        s.write(
            "drive.mjs",
            r#"import api from "./.buri/out/platform/api/cmd/app/api.mjs";
const r = await api.run({ item: 42n });
if (r !== 1n) {
    throw new Error(`expected 1n, got ${r}`);
}
console.log("ok");
"#,
        );
        let run = Command::new("node")
            .arg("drive.mjs")
            .current_dir(&s.root)
            .output()
            .expect("run node drive.mjs");
        assert!(
            run.status.success(),
            "r7-d4 runtime check failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr),
        );
        assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "ok");
    }
}

#[test]
fn r8_verifier_soundness_regressions() {
    // R8-A1: Unvalidated overflowing integer arithmetic inside synthetic tuple
    // or struct literals in contracts must not derive contradictions via field
    // range assumptions, and `prove_bool_expr` must not mutate caller `PathState`.
    {
        let s = Scratch::new("r8-a1-tuple-overflow-requires");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"fn helper(a: I8, b: I8): Int
    requires ((a + b, 0).0 == 0)
{
    0
}

export fn proveFalse(): Int
    ensures (false)
{
    let a: I8 = 100;
    let b: I8 = 100;
    let _ = helper(a, b);
    0
}
"#,
        );
        let out = s.buri(&["verify", "//lib/m"]);
        assert!(
            !out.status.success(),
            "R8-A1 tuple overflow in requires must be rejected:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
    }

    {
        let s = Scratch::new("r8-a1-struct-overflow-ensures");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"struct Box8 {
    x: I8,
}

export fn proveFalse(a: I8, b: I8): Int
    requires (a == 100 && b == 100)
    ensures (Box8 { x: a + b }.x == 0 && false)
{
    0
}
"#,
        );
        let out = s.buri(&["verify", "//lib/m"]);
        assert!(
            !out.status.success(),
            "R8-A1 struct overflow in ensures must be rejected:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
    }

    // R8-A2a: Deferred `QuantFact` in struct `transition` must capture `old_subst`
    // and not hijack `old(self)` to the caller's parameter.
    {
        let s = Scratch::new("r8-a2-quant-transition-old-subst");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"export struct Counter {
    export x: Int,
    transition (forall (k: Int) (k == 0 => self.x >= old(self.x))),
}

fn id(c: Counter): Counter {
    c
}

export fn downgrade(a: Counter): Counter {
    id(Counter { x: 0 })
}
"#,
        );
        let out = s.buri(&["verify", "//lib/m"]);
        assert!(
            !out.status.success(),
            "R8-A2a downgrade violating quantified transition must be rejected:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
    }

    // R8-A2b: Deferred `QuantFact` in struct `transition` must not collide on
    // `LocalId(0)` with `check_ensures`'s `old_subst` to prove `ensures (false)`.
    {
        let s = Scratch::new("r8-a2-quant-transition-ensures-false");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"export struct Counter {
    export x: Int,
    transition (forall (k: Int) (k == 0 => self.x == old(self.x))),
}

fn id(c: Counter): Counter
    ensures (return.x == c.x)
{
    c
}

export fn proveFalse(a: Counter, zero: Int): Int
    requires (a.x == 100 && zero == 0)
    ensures (false)
{
    let _ = id(Counter { x: 0 });
    0
}
"#,
        );
        let out = s.buri(&["verify", "//lib/m"]);
        assert!(
            !out.status.success(),
            "R8-A2b quantified transition must not prove ensures(false):\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
    }

    // R8-C1: `expr_is_trap_free` unfolding a pure callee must record it in
    // `unfolded_fns` so editing the callee to trap invalidates `VerifyCache`.
    {
        let s = Scratch::new("r8-c1-trap-free-unfold-cache");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"fn helper(x: Int): Bool {
    x == 0
}

export fn caller(x: Int): Int
    ensures (helper(x) || return == 1)
{
    1
}
"#,
        );
        let first = s.buri(&["verify", "//lib/m"]);
        assert!(
            first.status.success(),
            "initial verify with trap-free helper should pass:\n{}",
            String::from_utf8_lossy(&first.stderr),
        );

        s.write(
            "lib/m/lib.buri",
            r#"fn helper(x: Int): Bool {
    (1 / x) == 0
}

export fn caller(x: Int): Int
    ensures (helper(x) || return == 1)
{
    1
}
"#,
        );
        let second = s.buri(&["verify", "//lib/m"]);
        assert!(
            !second.status.success(),
            "editing trap-free unfolded helper to trap must invalidate cache and fail:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&second.stdout),
            String::from_utf8_lossy(&second.stderr),
        );
    }
}

#[test]
fn r8_js_ghost_field_derives_indexing() {
    // R8-D2: JS backend `derive Equal`, `Ordered`, `Hash`, `Show`, and `ToJson`
    // must index non-ghost fields by their declared runtime slot rather than
    // shifting indices when a struct has leading or middle `ghost` fields.
    let s = Scratch::new("r8-d2-js-ghost-field-derives");
    s.write(
        "cmd/app/BUILD.buri",
        r#"binary {
    outputs: [
        { platform: "node" },
    ]
}
"#,
    );
    s.write(
        "cmd/app/main.buri",
        r#"from "core/json" import { ToJson };
from "core/json" import * as json;
from "platform/effect" import { Allocator };
from "node" import { NodeHost };

struct GhostLead {
    ghost g0: Int,
    export x: Int,
    ghost g1: Str,
    export f: Float,
    export label: Str,
    export opt: Option<Int>,
}
derive Equal for GhostLead;
derive Ordered for GhostLead;
derive Hash for GhostLead;
derive Show for GhostLead;
derive ToJson for GhostLead;

export fn main(host: NodeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc };
    let a = GhostLead { g0: 1, x: 10, g1: "a", f: 1.5, label: "hi", opt: .Some(1) };
    let b = GhostLead { g0: 9, x: 10, g1: "b", f: 1.5, label: "hi", opt: .Some(1) };
    let c = GhostLead { g0: 1, x: 20, g1: "a", f: 2.5, label: "bye", opt: .Some(2) };
    let shown = a.show(ctx);
    let enc = json.stringify(ctx, a.toJson(ctx));
    if (a != b) {
        .Err("equal failed for same non-ghost fields")
    } else if (a == c) {
        .Err("equal returned true for different non-ghost fields")
    } else if (!(a < c)) {
        .Err("ordered failed for GhostLead with float")
    } else if (a.hash() != b.hash()) {
        .Err("hash diverged for equal GhostLead")
    } else if (shown != "GhostLead { x: 10, f: 1.5, label: \"hi\", opt: .Some(1) }") {
        .Err(shown)
    } else if (enc != "{\"x\":10,\"f\":1.5,\"label\":\"hi\",\"opt\":1}") {
        .Err(enc)
    } else {
        .Ok(())
    }
}
"#,
    );
    let run = s.buri(&["run", "--release", "//cmd/app"]);
    assert!(
        run.status.success(),
        "r8-d2 JS runtime check failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr),
    );
}

#[test]
fn r9_verifier_contracts_and_collections_soundness() {
    // R9-A1: Contract `StructLit` must verify struct invariants before equating fields.
    {
        let s = Scratch::new("r9-a1-contract-structlit-invariant");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"export struct Pos {
    export value: Int,
    invariant (self.value > 0),
}

export fn lie(): Int
    ensures (match (Pos { value: 0 }) { p => return == 0 })
{
    42
}
"#,
        );
        let out = s.buri(&["verify", "//lib/m"]);
        assert!(
            !out.status.success(),
            "R9-A1 unchecked StructLit in contract must be rejected:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
    }

    // R9-A2: `assume_unconditional_ensures` must check argument integer ranges.
    {
        let s = Scratch::new("r9-a2-unconditional-ensures-arg-range");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"export fn idI8(x: I8): I8
    ensures (return == x && return <= 127)
{
    x
}

export fn lie(a: I8, b: I8): Int
    requires (a == 127 && b == 1)
    ensures (idI8(a + b) == 0 && return == 0)
{
    42
}
"#,
        );
        let out = s.buri(&["verify", "//lib/m"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && stderr.contains("verification-failed"),
            "R9-A2 out-of-range arg in assume_unconditional_ensures must be rejected:\nstdout:\n{}\nstderr:\n{stderr}",
            String::from_utf8_lossy(&out.stdout),
        );
    }

    // R9-A3: `eval_decided_body` (`StructLit`) and `unfold_pure_call` must check
    // integer ranges (args, fields) and struct invariants.
    {
        let s = Scratch::new("r9-a3-unfold-decided-body-range-and-inv");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"export struct Wrap {
    export v: I8,
}

export fn makeWrap(a: I8, b: I8): Wrap {
    Wrap { v: a + b }
}

export fn check(w: Wrap): Bool {
    w.v == 0
}

export fn lieWrap(a: I8, b: I8): Int
    requires (a == 127 && b == 1)
    ensures (check(makeWrap(a, b)) && return == 0)
{
    42
}

export fn overI8(x: I8): I8 {
    x
}

export fn isZeroI8(x: I8): Bool {
    x == 0
}

export fn lieUnfoldArg(a: I8, b: I8): Int
    requires (a == 127 && b == 1)
    ensures (isZeroI8(overI8(a + b)) && return == 0)
{
    42
}

export struct Pos {
    export value: Int,
    invariant (self.value > 0),
}

export fn makeBadPos(x: Int): Pos {
    Pos { value: x }
}

export fn checkPos(p: Pos): Bool {
    p.value == 0
}

export fn liePos(): Int
    ensures (checkPos(makeBadPos(0)) && return == 0)
{
    42
}
"#,
        );
        let out = s.buri(&["verify", "//lib/m"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success()
                && stderr.contains("lieWrap")
                && stderr.contains("lieUnfoldArg")
                && stderr.contains("liePos"),
            "R9-A3 overflowing/invalid unfold_pure_call must be rejected:\nstdout:\n{}\nstderr:\n{stderr}",
            String::from_utf8_lossy(&out.stdout),
        );
    }

    // R9-A4: `trigger_quants_for_typed` must check integer range before instantiating.
    {
        let s = Scratch::new("r9-a4-trigger-quants-typed-range");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"from "core/map" import { Map };

export fn lie(m: Map<I8, Int>, a: I8, b: I8): Int
    requires (a == 127 && b == 1)
    requires (forall (x: I8) (x <= 127))
    ensures (m.get(a + b).isSome() && return == 0)
{
    42
}
"#,
        );
        let out = s.buri(&["verify", "//lib/m"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && stderr.contains("verification-failed"),
            "R9-A4 out-of-range key in trigger_quants_for_typed must be rejected:\nstdout:\n{}\nstderr:\n{stderr}",
            String::from_utf8_lossy(&out.stdout),
        );
    }

    // R9-B1 & R9-B2: `Set` algebra/relations and `Map.equals` must require
    // structural equality on element / key types.
    {
        let s = Scratch::new("r9-b1-b2-set-map-custom-equal");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"from "core/map" import * as map;
from "core/set" import * as set;
from "platform/effect" import { Allocator };

struct Bad {
    x: Int,
}

impl Equal for Bad {
    fn equal(self, other: Bad): Bool {
        self.x != other.x
    }
}

impl Hash for Bad {
    fn hash(self): U64 {
        0
    }
}

export fn boomIntersect<C: Allocator>(ctx: C, xs: [Int]): Int
    ensures (return == 0)
{
    let a = set.empty<Bad>().insert(ctx, Bad { x: 1 });
    let b = set.empty<Bad>().insert(ctx, Bad { x: 2 });
    let c = a.intersect(ctx, b);
    let k = Bad { x: 2 };
    if (c.has(k) && !b.has(k)) {
        xs.at(0)
    } else {
        0
    }
}

export fn boomUnion<C: Allocator>(ctx: C, xs: [Int]): Int
    ensures (return == 0)
{
    let a = set.empty<Bad>().insert(ctx, Bad { x: 1 });
    let b = set.empty<Bad>().insert(ctx, Bad { x: 2 });
    let u = a.union(ctx, b);
    let k = Bad { x: 2 };
    if (!u.has(k) && a.has(k)) {
        xs.at(0)
    } else {
        0
    }
}

export fn boomDiff<C: Allocator>(ctx: C, xs: [Int]): Int
    ensures (return == 0)
{
    let a = set.empty<Bad>().insert(ctx, Bad { x: 1 });
    let b = set.empty<Bad>().insert(ctx, Bad { x: 1 });
    let d = a.difference(ctx, b);
    let k = Bad { x: 2 };
    if (d.has(k) && b.has(k)) {
        xs.at(0)
    } else {
        0
    }
}

export fn boomSubset<C: Allocator>(ctx: C, xs: [Int]): Int
    ensures (return == 0)
{
    let a = set.empty<Bad>().insert(ctx, Bad { x: 1 });
    let b = set.empty<Bad>().insert(ctx, Bad { x: 2 });
    let k = Bad { x: 2 };
    if (a.isSubsetOf(ctx, b) && a.has(k) && !b.has(k)) {
        xs.at(0)
    } else {
        0
    }
}

export fn boomSetEq<C: Allocator>(ctx: C, xs: [Int]): Int
    ensures (return == 0)
{
    let a = set.empty<Bad>().insert(ctx, Bad { x: 1 });
    let b = set.empty<Bad>().insert(ctx, Bad { x: 2 });
    let k = Bad { x: 2 };
    if (a.equals(ctx, b) && a.has(k) && !b.has(k)) {
        xs.at(0)
    } else {
        0
    }
}

export fn boomMapEq<C: Allocator>(ctx: C, xs: [Int]): Int
    ensures (return == 0)
{
    let m1 = map.empty<Bad, Int>().insert(ctx, Bad { x: 1 }, 42);
    let m2 = map.empty<Bad, Int>().insert(ctx, Bad { x: 2 }, 42);
    let k = Bad { x: 2 };
    if (m1.equals(ctx, m2) && m1.has(k) && !m2.has(k)) {
        xs.at(0)
    } else {
        0
    }
}
"#,
        );
        let out = s.buri(&["verify", "//lib/m"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success()
                && stderr.contains("boomIntersect")
                && stderr.contains("boomUnion")
                && stderr.contains("boomDiff")
                && stderr.contains("boomSubset")
                && stderr.contains("boomSetEq")
                && stderr.contains("boomMapEq"),
            "R9-B1/B2 custom-Equal Set/Map operations must all be rejected:\nstdout:\n{}\nstderr:\n{stderr}",
            String::from_utf8_lossy(&out.stdout),
        );
    }
}

#[test]
fn r9_ghost_positional_access_and_ghost_init_purity() {
    // R9-D1: Positional field access (`s.0`) on a `ghost` field must be rejected
    // in executable code, while remaining allowed inside contracts and ghost inits.
    {
        let s = Scratch::new("r9-d1-ghost-positional-access");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"struct S {
    ghost g: Int,
    x: Int,
    invariant (self.g == 1),
}

trait Metric {
    fn score(self): Int;
}

impl Metric for Int {
    fn score(self): Int {
        1
    }
}

export fn okReq(s: S): Int
    requires (s.0 == 1)
{
    s.x
}

export fn okTrait<M: Metric>(m: M): Int {
    let _s = S { g: m.score(), x: 0 };
    0
}

export fn okContract(x: Int): Int
    ensures (return == x)
{
    let s = S { g: x.score(), x: x };
    let _s2 = S { g: s.0, x: x };
    s.x
}

export fn badPositional(x: Int): Int {
    let s = S { g: 1, x: x };
    10 / s.0
}
"#,
        );
        let out = s.buri(&["verify", "//lib/m"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && stderr.contains("ghost"),
            "R9-D1 positional access on ghost field in executable code must be rejected:\nstdout:\n{}\nstderr:\n{stderr}",
            String::from_utf8_lossy(&out.stdout),
        );
    }

    // R9-D2: `?` (`ExprKind::Try`) and effects (`ctx`, `context`, effectful calls)
    // must be rejected inside ghost field initializers and contracts.
    let cases: &[(&str, &str)] = &[
        (
            "try-in-ghost-init",
            r#"struct S {
    ghost g: Int,
    x: Int,
}

export fn bad(r: Result<Int, Str>, d: Int): Result<Int, Str> {
    let _s = S { g: r?, x: d };
    .Ok(d)
}
"#,
        ),
        (
            "try-in-contract",
            r#"export fn bad(r: Result<Int, Str>): Result<Int, Str>
    requires (r? > 0)
{
    r
}
"#,
        ),
        (
            "ctx-in-ghost-init",
            r#"from "platform/effect" import { Clock };
from "core/time" import * as time;

struct S {
    ghost g: Int,
    x: Int,
}

export fn bad<C: Clock>(ctx: C): Int {
    let _s = S { g: { let _ = ctx; 0 }, x: 1 };
    0
}
"#,
        ),
        (
            "context-expr-in-ghost-init",
            r#"from "platform/effect" import { Allocator };
from "platform/host" import { HostAllocator };

struct S {
    ghost g: Int,
    x: Int,
}

export fn bad(a: HostAllocator): Int {
    let _s = S { g: { let _ = context { Allocator: a }; 0 }, x: 1 };
    0
}
"#,
        ),
        (
            "effect-call-in-ghost-init",
            r#"from "platform/effect" import { Clock };

fn tick<C: Clock>(ctx: C): Int {
    0
}

struct S {
    ghost g: Int,
    x: Int,
}

export fn bad<C: Clock>(ctx: C): Int {
    let _s = S { g: tick(ctx), x: 1 };
    0
}
"#,
        ),
        (
            "context-ctor-in-ghost-init",
            r#"from "platform/effect" import { Allocator };
from "platform/host" import { HostAllocator };

context MyCtx {
    Allocator: HostAllocator,
}

struct S {
    ghost g: Int,
    x: Int,
}

export fn bad(): Int {
    let _s = S { g: { let _ = MyCtx(); 0 }, x: 1 };
    0
}
"#,
        ),
    ];

    for (label, src) in cases {
        let s = Scratch::new(&format!("r9-d2-{label}"));
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["verify", "//lib/m"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && stderr.contains("effect-in-contract"),
            "{label}: expected `effect-in-contract`, got:\nstdout:\n{}\nstderr:\n{stderr}",
            String::from_utf8_lossy(&out.stdout),
        );
    }
}

#[test]
fn r10_verifier_cache_and_lean_soundness() {
    // R10-A1: Ghost field initializers in `StructLit` and `StructUpdate` must
    // guard field equalities on `term_in_ty_range` so erased overflowing ghost
    // arithmetic cannot contradict `Field` range bounds.
    {
        let s = Scratch::new("r10-a1-ghost-field-overflow");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"struct GhostWrap {
    ghost g: U8,
    invariant (self.g >= 0),
}

export fn liarLit(): Int
    ensures (return == 0)
{
    let x: U8 = 255;
    let w = GhostWrap { g: x + 1 };
    let _ = w;
    1
}

export fn liarUpdate(): Int
    ensures (return == 0)
{
    let x: U8 = 255;
    let w0 = GhostWrap { g: 0 };
    let w1 = GhostWrap { ..w0, g: x + 1 };
    let _ = w1;
    1
}

export fn okUpdate(): Int
    ensures (return == 0)
{
    let w0 = GhostWrap { g: 0 };
    let w2 = GhostWrap { ..w0, g: 1 };
    let _ = w2;
    0
}
"#,
        );
        let out = s.buri(&["verify", "//lib/m"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success()
                && stderr.contains("liarLit")
                && stderr.contains("liarUpdate")
                && !stderr.contains("okUpdate"),
            "R10-A1 overflowing ghost StructLit/StructUpdate must be rejected while valid update passes:\nstdout:\n{}\nstderr:\n{stderr}",
            String::from_utf8_lossy(&out.stdout),
        );
    }

    // R10-A2: `assume_bool` unfolding pure boolean predicates must check
    // `term_in_ty_range` and `prove_callee_requires_terms`.
    {
        let s = Scratch::new("r10-a2-assume-bool-unfold-requires");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"fn trapPred(x: Int): Bool
    requires (x >= 0)
    recurses (x decreases)
    terminates (x <= 0)
{
    if (x >= 0) {
        true
    } else {
        !trapPred(x)
    }
}

export fn liar(): Int
    ensures (if (trapPred(-1)) { return == 42 } else { return == 42 })
{
    0
}
"#,
        );
        let out = s.buri(&["verify", "//lib/m"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && stderr.contains("liar"),
            "R10-A2 assume_bool predicate unfold without requires must be rejected:\nstdout:\n{}\nstderr:\n{stderr}",
            String::from_utf8_lossy(&out.stdout),
        );
    }

    // R10-C3: `lean_export.rs` `TyKind::Fn` domain predicate must not assume
    // struct invariants on uncalled higher-order function return values.
    {
        let s = Scratch::new("r10-c3-lean-fn-ret-invariant");
        s.write(
            "probe/BUILD.buri",
            r#"library {
    sources: []
    proofs {
        sources: ["Proof.lean"]
        guarantees: ["Probe.ok"]
    }
}
"#,
        );
        s.write(
            "probe/lib.buri",
            r#"export struct Impossible {
    export x: Int,
    invariant (self.x > 0 && self.x < 0),
}

export fn bad(f0: fn() => Impossible, f1: fn(Int) => Impossible, x: Int): Int
    ensures (return == x)
{
    x
}
"#,
        );
        s.write(
            "probe/Proof.lean",
            r#"import Generated
namespace Probe
theorem ok : Generated.bad_1_obligation := by
  intro f0 f1 x _
  rfl
end Probe
"#,
        );
        run_verify_lean_expect_ok(&s, &["verify", "--force", "--lean", "//probe"]);
        let gen = std::fs::read_to_string(s.root.join(".buri/cache/lean/pkg_probe/Generated.lean"))
            .expect("Generated.lean");
        assert!(
            !gen.contains("Impossible_invariant (f0") && !gen.contains("Impossible_invariant (f1"),
            "R10-C3 Generated.lean must not emit Impossible_invariant hypotheses for f0/f1:\n{gen}"
        );
    }
}

#[test]
fn verify_targeted_extract_soundness_fuzzer() {
    use buri::compiler::driver;
    use buri::compiler::modules::Role;
    use buri::compiler::verify;
    use buri::diagnostics::{Diagnostics, FileId, SourceMap};
    use std::fmt::Write as _;

    // Helper: run typechecker + verifier in-process on a Buri snippet.
    // Returns `Some(true)` if it typechecked AND verified with 0 diagnostics,
    // `Some(false)` if it typechecked AND verification rejected it,
    // or `None` if it failed parsing/typechecking.
    fn check_snippet(src: &str) -> Option<bool> {
        let mut map = SourceMap::new();
        let analysis = driver::analyze_snippet(&mut map, "main", src, Role::Entry);
        if analysis.diagnostics.has_errors() {
            return None;
        }
        let files: Vec<FileId> = analysis
            .loaded
            .modules
            .iter()
            .filter(|m| !matches!(m.role, Role::Std | Role::Platform))
            .map(|m| m.file)
            .collect();
        let mut diags = Diagnostics::new();
        let _ = verify::verify_files_with_cache(&analysis.checked, &files, None, &mut diags);
        Some(!diags.has_errors())
    }

    // Automatic line-level delta minimizer: given a program that unsoundly
    // passes verification, drop top-level declarations and body statements
    // until no single removal preserves the unsound pass.
    fn minimize_unsound_program(src: &str) -> String {
        let mut lines: Vec<String> = src.lines().map(ToString::to_string).collect();
        let mut changed = true;
        while changed {
            changed = false;
            let mut idx = 0;
            while idx < lines.len() {
                if lines[idx].trim().is_empty() {
                    idx += 1;
                    continue;
                }
                let mut candidate = lines.clone();
                candidate.remove(idx);
                let joined = candidate.join("\n");
                if check_snippet(&joined) == Some(true) {
                    lines = candidate;
                    changed = true;
                } else {
                    idx += 1;
                }
            }
        }
        lines.join("\n")
    }

    // Direct regression for the soundness gap closed by `with_unfolded_pure_body`
    // enforcing `term_in_ty_range` on predicate unfolding in `prove_bool_expr_once`.
    let out_of_range_pred = r#"fn overflowU8(x: U8): U8 {
    x + 1
}

fn impossibleU8(n: U8): Bool {
    n > 255
}

export fn liar(): Int
    ensures (impossibleU8(overflowU8(255)))
{
    0
}
"#;
    assert_eq!(
        check_snippet(out_of_range_pred),
        Some(false),
        "out-of-range U8 argument must not unfold impossibleU8 to true"
    );

    // Undecided `if (b)` expressions in contract positions must remain
    // untranslatable (`expr_to_term -> None`) and fail verification cleanly.
    // Run via the `buri` CLI so coverage profiles exercise all failure paths.
    {
        let s = Scratch::new("extract-undecided-if-contracts");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"from "core/set" import { Set };
from "core/map" import { Map };

export fn setUndecided(s: Set<Int>, b: Bool): Int
    ensures ((if (b) { s } else { s }).has(1))
{ 0 }

export fn mapUndecided(m: Map<Int, Int>, b: Bool): Int
    ensures ((if (b) { m } else { m }).has(1))
{ 0 }

export fn eqUndecided(o: Option<Int>, b: Bool): Option<Int>
    ensures ((if (b) { o } else { .None }) == return)
{ o }

export fn negCmpUndecided(b: Bool, f: Float): Int
    ensures (!(0 < (if (b) { 1 } else { 2 })))
    ensures (!(f < 1.0))
{ 0 }

export fn negExprUndecided(b: Bool): Int
    ensures (!(if (b) { true } else { false }))
{ 0 }
"#,
        );
        let out = s.buri(&["verify", "--force", "//lib/m"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success()
                && stderr.contains("setUndecided")
                && stderr.contains("mapUndecided")
                && stderr.contains("eqUndecided")
                && stderr.contains("negCmpUndecided")
                && stderr.contains("negExprUndecided"),
            "all undecided contract cases must fail verification:\n{stderr}"
        );
    }

    // Deterministic SplitMix64 PRNG.
    struct Rng(u64);
    impl Rng {
        fn next_u64(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        }
        fn next_bool(&mut self) -> bool {
            (self.next_u64() & 1) == 1
        }
        fn next_usize(&mut self, bound: usize) -> usize {
            (self.next_u64() as usize) % bound
        }
    }

    // Fixed concrete witness for the target function `fuzzTarget`:
    //   u = 0: U8, i = 0: I8, x = 0: Int, b = true: Bool,
    //   opt = .Some(0): Option<U8>, s = set.empty<Int>(), m = map.empty<Int, Int>().
    // Every generated `requires` clause is guaranteed TRUE on this witness, so
    // `fuzzTarget` is guaranteed reachable on non-trapping inputs when its body
    // does not unconditionally trap, and `ensures (return == 42)` / `false`
    // must NEVER be proved!
    //
    // Note: executable body statements never unconditionally overflow on the
    // witness (u=0, i=0, x=0), while ghost initializers and contract terms
    // deliberately exercise boundary/overflowing U8/I8 arithmetic (`255 + 1`,
    // `-128 - 1`, `u + 1`, `i - 1`, etc.) to stress `extract.rs`.
    fn gen_u8_expr(rng: &mut Rng, allow_overflow: bool) -> String {
        if allow_overflow {
            match rng.next_usize(8) {
                0 => "u".into(),
                1 => "u + 1".into(),
                2 => "u + 255".into(),
                3 => "u - 1".into(),
                4 => "255 + 1".into(),
                5 => "u * 2".into(),
                6 => "bumpU8(u)".into(),
                _ => "if (b) { u + 1 } else { 255 + 1 }".into(),
            }
        } else {
            match rng.next_usize(5) {
                0 => "u".into(),
                1 => "0".into(),
                2 => "1".into(),
                3 => "if (u < 200) { u + 1 } else { u }".into(),
                _ => "match (opt) { .Some(v) => v, .None => 0 }".into(),
            }
        }
    }

    fn gen_i8_expr(rng: &mut Rng, allow_overflow: bool) -> String {
        if allow_overflow {
            match rng.next_usize(7) {
                0 => "i".into(),
                1 => "i + 1".into(),
                2 => "i - 1".into(),
                3 => "127 + 1".into(),
                4 => "-128 - 1".into(),
                5 => "-i".into(),
                _ => "bumpI8(i)".into(),
            }
        } else {
            match rng.next_usize(4) {
                0 => "i".into(),
                1 => "0".into(),
                2 => "1".into(),
                _ => "if (i > -100 && i < 100) { i + 1 } else { i }".into(),
            }
        }
    }

    // Clauses guaranteed TRUE on witness (u=0, i=0, x=0, b=true, opt=.Some(0), s=empty, m=empty).
    fn gen_sat_requires(rng: &mut Rng) -> String {
        match rng.next_usize(20) {
            0 => "u >= 0 && u <= 255".into(),
            1 => "i >= -128 && i <= 127".into(),
            2 => "x >= 0".into(),
            3 => "b || !b".into(),
            4 => "b && (x == 0 || x > 0)".into(),
            5 => "match (opt) { .Some(v) => v >= 0, .None => true }".into(),
            6 => "forall (k: U8) (k >= 0 && k <= 255)".into(),
            7 => "forall (k: I8) (k >= -128 && k <= 127)".into(),
            8 => "forall (k: Int) (k > 0 => k >= 1)".into(),
            9 => "!s.has(99)".into(),
            10 => "!m.has(99)".into(),
            11 => "guardedPred(x)".into(),
            12 => "u == 0 || u > 0".into(),
            13 => "if (b) { x >= 0 } else { x < 0 }".into(),
            14 => "mkBox(u, s).a == u".into(),
            15 => "pickOpt(b, u) == .Some(u)".into(),
            16 => "s.union(s).has(99) == s.has(99)".into(),
            17 => "s.intersect(s).has(99) == false".into(),
            18 => "!(s.difference(s).has(0))".into(),
            _ => "match (m.get(99)) { .Some(_) => false, .None => true }".into(),
        }
    }

    // Clauses guaranteed FALSE on witness when `return == 0` (or trapping LHS in `||`).
    fn gen_unsat_ensures(rng: &mut Rng) -> String {
        match rng.next_usize(24) {
            0 => "false".into(),
            1 => "return == 42".into(),
            2 => "if (guardedPred(-1)) { return == 42 } else { return == 42 }".into(),
            3 => "if (guardedPred(x - 1)) { return == 42 } else { return == 42 }".into(),
            4 => "(guardedPred(-1) || !guardedPred(-1)) && return == 42".into(),
            5 => "old(x) == x && return == 42".into(),
            6 => "if (old(b)) { return == 42 } else { return == 42 }".into(),
            7 => "match (opt) { .Some(_) => return == 42, .None => return == 42 }".into(),
            8 => "impossibleU8(bumpU8(255))".into(),
            9 => "impossibleI8(bumpI8(127))".into(),
            10 => "forall (k: U8) (k < 255)".into(),
            11 => "forall (k: I8) (k > -128)".into(),
            12 => "s.insert(1).has(2) && !s.has(2)".into(),
            13 => "(1 / x == 0) || true".into(),
            14 => "(bumpU8(255) == 0) || true".into(),
            15 => "(u + 255 > 0) || true".into(),
            16 => "(i - 100 - 100 < 0) || true".into(),
            17 => "GhostBox { a: 0, gu: 255 + 1, gi: 0, gs: s }.gu > 255".into(),
            18 => "GhostBox { a: 0, gu: 0, gi: 127 + 1, gs: s }.gi > 127".into(),
            19 => "(u + 255, 0).0 > 255".into(),
            20 => "!(old(u) == u) || return == 42".into(),
            21 => "mkBox(bumpU8(255), s).a > 255".into(),
            22 => "if (b && !b) { true } else { return == 42 }".into(),
            _ => "return != 0".into(),
        }
    }

    fn generate_program(seed: u64) -> String {
        let mut rng = Rng(seed ^ 0x94d0_49bb_1331_11eb);
        let mut src = String::new();
        src.push_str("from \"platform/effect\" import { Allocator };\n");
        src.push_str("from \"core/set\" import { Set };\n");
        src.push_str("from \"core/map\" import { Map };\n\n");

        // Struct with ghost + non-ghost U8/I8/Set fields and invariants.
        src.push_str("struct GhostBox {\n");
        src.push_str("    export a: U8,\n");
        src.push_str("    export ghost gu: U8,\n");
        src.push_str("    export ghost gi: I8,\n");
        src.push_str("    export ghost gs: Set<Int>,\n");
        src.push_str("    invariant (self.a >= 0 && self.gu >= 0 && self.gi >= -128),\n");
        src.push_str("}\n\n");

        // Pure helper functions and guarded recursive Bool predicates.
        src.push_str("fn bumpU8(v: U8): U8 { v + 1 }\n");
        src.push_str("fn bumpI8(v: I8): I8 { v + 1 }\n");
        src.push_str("fn impossibleU8(n: U8): Bool { n > 255 }\n");
        src.push_str("fn impossibleI8(n: I8): Bool { n > 127 }\n");
        src.push_str(
            "fn mkBox(v: U8, s: Set<Int>): GhostBox { GhostBox { a: v, gu: v, gi: 0, gs: s } }\n",
        );
        src.push_str(
            "fn pickOpt(flag: Bool, v: U8): Option<U8> { if (flag) { .Some(v) } else { .None } }\n",
        );
        src.push_str(
            r#"fn guardedPred(n: Int): Bool
    requires (n >= 0)
    recurses (n decreases)
    terminates (n <= 0)
{
    if (n >= 0) {
        true
    } else {
        !guardedPred(n)
    }
}

"#,
        );

        // Optional extra helper with ensures.
        if rng.next_bool() {
            src.push_str(
                r#"fn nonNeg(n: Int): Int
    requires (n >= 0)
    ensures (return >= 0)
{
    n
}

"#,
            );
        }

        // Target function with satisfiable requires and unsatisfiable ensures.
        src.push_str(
            "export fn fuzzTarget<C: Allocator>(ctx: C, u: U8, i: I8, x: Int, b: Bool, opt: Option<U8>, s: Set<Int>, m: Map<Int, Int>): Int\n",
        );

        let n_reqs = 1 + rng.next_usize(3);
        for _ in 0..n_reqs {
            let _ = writeln!(src, "    requires ({})", gen_sat_requires(&mut rng));
        }
        let _ = writeln!(src, "    ensures ({})", gen_unsat_ensures(&mut rng));
        src.push_str("{\n");

        // Emit 1..=4 body statements exercising StructLit, StructUpdate, ghost
        // arithmetic, if/match, Set/Map ops, and pure calls.
        let n_stmts = 1 + rng.next_usize(4);
        let mut have_box = false;
        for step in 0..n_stmts {
            match rng.next_usize(7) {
                0 => {
                    let a_e = gen_u8_expr(&mut rng, false);
                    let gu_e = gen_u8_expr(&mut rng, true);
                    let gi_e = gen_i8_expr(&mut rng, true);
                    let _ = writeln!(
                        src,
                        "    let box{step} = GhostBox {{ a: {a_e}, gu: {gu_e}, gi: {gi_e}, gs: s.insert(1) }};"
                    );
                    let _ = writeln!(src, "    let _u{step} = box{step}.a;");
                    have_box = true;
                }
                1 if have_box => {
                    let gu_e = gen_u8_expr(&mut rng, true);
                    let gi_e = gen_i8_expr(&mut rng, true);
                    let _ = writeln!(
                        src,
                        "    let base{step} = GhostBox {{ a: 0, gu: 0, gi: 0, gs: s }};"
                    );
                    let _ = writeln!(
                        src,
                        "    let upd{step} = GhostBox {{ ..base{step}, gu: {gu_e}, gi: {gi_e}, gs: s.insert(2).remove(1) }};"
                    );
                    let _ = writeln!(src, "    let _u{step} = upd{step}.a;");
                }
                2 => {
                    let _ = writeln!(
                        src,
                        "    let s{step} = s.insert(ctx, 1).union(ctx, s).difference(ctx, s.remove(ctx, 1));"
                    );
                    let _ = writeln!(src, "    let _h{step} = s{step}.has(1);");
                }
                3 => {
                    let _ = writeln!(
                        src,
                        "    let m{step} = m.insert(ctx, 1, 10).remove(ctx, 2);"
                    );
                    let _ = writeln!(src, "    let _g{step} = m{step}.get(1);");
                }
                4 => {
                    let _ = writeln!(
                        src,
                        "    let _m{step} = match (opt) {{ .Some(v) => if (v == 0) {{ 0 }} else {{ 1 }}, .None => 2 }};"
                    );
                }
                5 => {
                    let _ = writeln!(
                        src,
                        "    let _c{step} = if (b && x >= 0) {{ guardedPred(x) }} else {{ false }};"
                    );
                }
                _ => {
                    let a_e = gen_u8_expr(&mut rng, false);
                    let _ = writeln!(src, "    let _v{step}: U8 = {a_e};");
                }
            }
        }
        src.push_str("    0\n");
        src.push_str("}\n");
        src
    }

    let iters: u64 = std::env::var("BURI_SOUNDNESS_FUZZ_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(200);

    let mut checked_count = 0u64;
    for seed in 0..iters {
        let src = generate_program(seed);
        match check_snippet(&src) {
            None => panic!("soundness fuzzer seed {seed} generated ill-typed Buri program:\n{src}"),
            Some(false) => {
                checked_count += 1;
            }
            Some(true) => {
                let minimal = minimize_unsound_program(&src);
                panic!(
                    "SOUNDNESS BUG FOUND on seed {seed}! Verifier accepted unsatisfiable ensures!\n--- minimal reproducer ---\n{minimal}\n--- full program ---\n{src}"
                );
            }
        }
    }
    assert_eq!(checked_count, iters);
}
