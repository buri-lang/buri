//! End-to-end tests for `buri verify`, `buri verify --json`, dev cache
//! invalidation, and `buri build --release` verification gating.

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
            "buri-verify-clean-e2e-{label}-{}-{n}",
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

fn assert_verify_ok(label: &str, out: &Output) {
    assert!(
        out.status.success(),
        "{label}: expected `buri verify` to pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

fn assert_verify_fails(label: &str, out: &Output) {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success()
            && (stderr.contains("verification-failed") || stdout.contains("verification-failed")),
        "{label}: expected `verification-failed` diagnostic:\nstdout:\n{stdout}\nstderr:\n{stderr}",
    );
}

#[test]
fn verify_core_contracts_json_and_soundness_regressions() {
    let good = Scratch::new("good-core");
    good.write("lib/m/BUILD.buri", "library {}\n");
    good.write(
        "lib/m/lib.buri",
        r#"export struct Counter {
    export val: Int,
    invariant (self.val >= 0),
    transition (old(self.val) <= self.val),
}

export fn bump(c: Counter): Counter
    requires (c.val < 1000)
    ensures (return.val == old(c.val) + 1)
{
    Counter { val: c.val + 1 }
}

export fn firstNonNeg(xs: [Int]): Int
    requires (xs.length() > 0)
    requires (forall (k: Int) (0 <= k && k < xs.length() => xs.at(k) >= 0))
    ensures (return >= 0)
{
    xs.at(0)
}

refinement CounterRef {
    project(c: Counter): Int { c.val }
    init zero(): Counter { val: 0 } => 0;
    step stepBump(c: Counter)
        requires (c.val >= 0 && c.val < 1000): bump(c) => c.val + 1;
}
"#,
    );

    let out = good.buri(&["verify", "--json", "//lib/m"]);
    assert_verify_ok("good-core", &out);
    let json = String::from_utf8_lossy(&out.stdout);
    assert!(
        json.contains("\"status\":\"proved\""),
        "expected JSON report with proved status, got:\n{json}"
    );

    // Every negative soundness case must fail specifically with `verification-failed`.
    let bad_cases: &[(&str, &str)] = &[
        (
            "broken-postcondition",
            r#"export fn bad(x: Int): Int
    requires (x >= 0 && x < 100)
    ensures (return > x + 1)
{ x + 1 }
"#,
        ),
        (
            "stale-old-ex-falso",
            r#"fn id(p: Int): Int
    ensures (return == old(p))
{ p }
export fn caller(x: Int): Int
    requires (x == 1)
    ensures (false)
{
    let _ = id(0);
    x
}
"#,
        ),
        (
            "broken-transition",
            r#"export struct Mono {
    export v: Int,
    transition (old(self.v) <= self.v),
}
export fn dec(m: Mono): Mono
    requires (m.v > 0)
{ Mono { v: m.v - 1 } }
"#,
        ),
        (
            "unextractable-list-transition",
            r#"export struct Mono {
    export v: Int,
    transition (old(self.v) <= self.v),
}
export fn hide(m: Mono): [Mono]
    requires (m.v > 0)
{ [Mono { v: m.v - 1 }] }
"#,
        ),
        (
            "unsynced-on-crash",
            r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite };
from "core/io" import { IoError };
from "core/path" import { Path };
from "platform/effect" import { Allocator };
export fn badSave<C: Allocator + FileSystemWrite>(ctx: C, file: Path): Result<(), IoError>
    onCrash (true)
{ fs.writeText(ctx, file, "hi") }
"#,
        ),
        (
            "broken-refinement",
            r#"export struct C { export v: Int }
export fn stepBad(c: C): C
    requires (c.v < 1000)
{ C { v: c.v + 2 } }
refinement R {
    project(c: C): Int { c.v }
    step s(c: C) requires (c.v < 1000): stepBad(c) => c.v + 1;
}
"#,
        ),
        (
            "out-of-range-forall",
            r#"export fn badForall(xs: [Int]): Int
    requires (xs.length() > 0)
    requires (forall (k: Int) (k > 100 => xs.at(k) >= 0))
    ensures (return >= 0)
{ xs.at(0) }
"#,
        ),
        (
            "audit-1-string-literal-ex-falso",
            r#"export fn pwn(): Int
    requires ("a" != "b")
    ensures (false)
{ 0 }
"#,
        ),
        (
            "audit-2-variant-subpattern-refutation",
            r#"export fn pwn(x: Option<Int>): Int
    ensures (return == 0)
{
    match (x) {
        .Some(0) => 0,
        .Some(_) => 42,
        .None => 0,
    }
}
"#,
        ),
        (
            "audit-3-u8-forall-out-of-range-instantiation",
            r#"export fn pwn(xs: [Int]): Int
    requires (xs.length() > 300)
    requires (forall (k: U8) (k <= 255))
    ensures (false)
{
    let _ = xs.at(300);
    0
}
"#,
        ),
        (
            "audit-5-lambda-broken-invariant",
            r#"export struct Pos {
    export n: Int,
    invariant (self.n > 0),
}
export fn badLambda(): fn() => Pos {
    fn(): Pos => Pos { n: -1 }
}
"#,
        ),
        (
            "audit-5-fnref-bypasses-requires",
            r#"fn div10(x: Int): Int
    requires (x > 0)
{ 10 / x }
fn run(f: fn(Int) => Int): Int { f(0) }
export fn pwn(): Int { run(div10) }
"#,
        ),
        (
            "audit-6-mutual-recursion-unverified",
            r#"fn ping(x: Int): Int
    recurses (x decreases)
    terminates (x <= 0)
{ pong(x) }
fn pong(x: Int): Int
    recurses (x decreases)
    terminates (x <= 0)
{ ping(x) }
"#,
        ),
        (
            "audit-7-ignored-err-from-oncrash-helper",
            r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite };
from "core/io" import { IoError };
from "core/path" import { Path };
from "platform/effect" import { Allocator };
fn helper<C: Allocator + FileSystemWrite>(ctx: C, file: Path): Result<(), IoError>
    onCrash (true)
{
    let _ = fs.writeText(ctx, file, "dirty").ignore();
    fs.sync(ctx, file)
}
export fn caller<C: Allocator + FileSystemWrite>(ctx: C, file: Path): Result<(), IoError>
    onCrash (true)
{
    let _ = helper(ctx, file).ignore();
    .Ok(())
}
"#,
        ),
        (
            "audit-10-u128-div-by-zero",
            r#"export fn badU128(a: U128): U128
    requires (true)
{
    let z: U128 = 0;
    a / z
}
"#,
        ),
        (
            "audit-12-wrapper-smuggles-transition",
            r#"export struct Mono {
    export n: Int,
    transition (self.n >= old(self.n)),
}
export struct Wrapper {
    export c: Mono,
}
export fn smuggle(c: Mono): Wrapper
    requires (c.n > 0)
{ Wrapper { c: Mono { n: c.n - 1 } } }
"#,
        ),
        (
            "audit-17-multi-clause-transition-quantifier-swap",
            r#"export struct Pair {
    export a: Int,
    export b: Int,
    transition (self.a >= old(self.a)),
    transition (self.b >= old(self.b)),
}
export fn mix(x: Pair, y: Pair): Pair {
    Pair { a: x.a, b: y.b }
}
"#,
        ),
        (
            "post-audit-2-container-wrapped-transition-cycle",
            r#"export struct Counter {
    export n: Int,
    transition (self.n >= old(self.n)),
}
export fn infiniteLoop(opt: Option<Counter>): Option<Counter> {
    infiniteLoop(opt)
}
"#,
        ),
        (
            "post-audit-2-container-wrapped-transition-smuggle",
            r#"export struct Counter {
    export n: Int,
    transition (self.n >= old(self.n)),
}
export fn smuggleFromOpt(opt: Option<Counter>): [Counter] {
    match (opt) {
        .Some(c) => [Counter { n: c.n }],
        .None => [],
    }
}
"#,
        ),
    ];

    for (label, src) in bad_cases {
        let s = Scratch::new(label);
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["verify", "--force", "//lib/m"]);
        assert_verify_fails(label, &out);
    }

    // Workstream 2 E2E: empty foldCtx/mapCtx/filterCtx prove, unconstrained foldCtx emits Unknown
    // (never fabricated Refuted), and concrete singleton failing callback emits Refuted with witness.
    {
        let s = Scratch::new("ws2-ho-list-empty-ok");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"from "platform/effect" import { Allocator };
export fn sum<C: Allocator>(ctx: C, xs: [[Int]]): Int
    requires (xs.length() == 0)
    ensures (return >= 0)
{
    xs.foldCtx(ctx, fn(c, total, row) => total + row.length(), 0)
}
export fn emptyMap<C: Allocator>(ctx: C, xs: [Int]): [Int]
    requires (xs.length() == 0)
    ensures (return.length() == 0)
{
    xs.mapCtx(ctx, fn(c, x) => x + 1)
}
export fn emptyFilter<C: Allocator>(ctx: C, xs: [Int]): [Int]
    requires (xs.length() == 0)
    ensures (return.length() == 0)
{
    xs.filterCtx(ctx, fn(c, x) => (1 / x) > 0)
}
"#,
        );
        assert_verify_ok(
            "ws2-ho-list-empty-ok",
            &s.buri(&["verify", "--force", "//lib/m"]),
        );
    }
    {
        let s = Scratch::new("ws2-ho-list-unconstrained-unknown");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"from "platform/effect" import { Allocator };
export fn sumUnconstrained<C: Allocator>(ctx: C, xs: [[Int]]): Int
    ensures (return >= 0)
{
    xs.foldCtx(ctx, fn(c, total, row) => total + row.length(), 0)
}
"#,
        );
        let out = s.buri(&["verify", "--force", "--json", "//lib/m"]);
        assert!(
            !out.status.success(),
            "unconstrained foldCtx must fail closed"
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("\"status\":\"unknown\"") && !stdout.contains("\"status\":\"refuted\""),
            "unconstrained foldCtx must emit Unknown, never Refuted:\n{stdout}"
        );
    }
    {
        let s = Scratch::new("ws2-ho-list-singleton-refuted");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"export fn singleOverflow(x: Int): Int
    ensures (return >= 0)
{
    [x].fold(fn(acc, e) => acc + e, 1)
}
"#,
        );
        let out = s.buri(&["verify", "--force", "--json", "//lib/m"]);
        assert!(
            !out.status.success(),
            "concrete singleton failing callback must fail closed"
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("\"status\":\"refuted\""),
            "concrete singleton failing callback must emit Refuted:\n{stdout}"
        );
    }

    // Workstream 3 E2E (native): boolean-truth unification & branch disjunction unit propagation
    // (`roundDue` + `sliceAfter`) and disjunctive safety checks (`10 / x`).
    {
        let s = Scratch::new("ws3-native-timer-app");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"export struct Slice { export due: Bool, export slept: Int }
export fn roundDue(slept: Int, every: Int): Bool
    ensures (return == false || slept >= every || slept + 1 >= every)
    ensures (return == true || slept < every && slept + 1 < every)
{
    if (slept >= every) { true } else if (slept + 1 >= every) { true } else { false }
}
export fn sliceAfter(slept: Int, every: Int): Slice
    ensures reset (return.due == false || return.slept == 0)
    ensures advance (return.due == true || return.slept == slept + 1)
    ensures waiting (return.due == true || return.slept < every)
    ensures ready (return.due == false || slept >= every || slept + 1 >= every)
{
    if (roundDue(slept, every)) { Slice { due: true, slept: 0 } } else { Slice { due: false, slept: slept + 1 } }
}
export fn divUnderDisj(x: Int): Int
    requires (x == 1 || x == 2)
{
    10 / x
}
"#,
        );
        assert_verify_ok(
            "ws3-native-timer-app",
            &s.buri(&["verify", "--force", "//lib/m"]),
        );
    }

    // Regression test: `buri verify --json` summary counts must match the serialized
    // `"obligations"` list 1-for-1 even for nested expressions sharing the same start
    // `line:col` with different `span.end` (e.g. `a + b + c`).
    {
        let s = Scratch::new("verify-json-summary-parity");
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write(
            "lib/m/lib.buri",
            r#"export fn addThree(a: Int, b: Int, c: Int): Int
    requires (0 <= a && a <= 10 && 0 <= b && b <= 10 && 0 <= c && c <= 10)
    ensures (return == a + b + c)
{
    a + b + c
}
"#,
        );
        let out = s.buri(&["verify", "--force", "--json", "//lib/m"]);
        assert_verify_ok("verify-json-summary-parity", &out);
        let stdout = String::from_utf8_lossy(&out.stdout);
        // `addThree` has 3 distinct merged obligation IDs at line:col:
        // overflow@5:5 (merged a+b and a+b+c), underflow@5:5, ensures[0]@3:5.
        assert!(
            stdout.contains("\"summary\":{\"proved\":3,\"inductively_proved\":0,\"bounded\":0,\"refuted\":0,\"unknown\":0,\"unsupported\":0,\"skipped\":0}"),
            "JSON summary counts must equal the number of serialized obligations (3, not 5):\n{stdout}"
        );
    }
}

#[test]
fn verify_cache_invalidates_on_struct_invariant_change_and_release_gates() {
    let s = Scratch::new("cache-and-release");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"export struct Pos {
    export n: Int,
    invariant (self.n > 0),
}
export fn mk(): Pos { Pos { n: 1 } }
"#,
    );
    assert_verify_ok("initial-verify", &s.buri(&["verify", "//lib/m"]));
    assert_verify_ok("cached-verify", &s.buri(&["verify", "//lib/m"]));

    // Astra `cache` repro: warm and cold `buri verify --json` runs must return
    // identical obligations, spans, outcomes, and assumptions (preserving `transition`).
    let cache_parity = Scratch::new("cache-json-parity");
    cache_parity.write("probe/BUILD.buri", "library { sources: [] }\n");
    cache_parity.write(
        "probe/lib.buri",
        "export struct Count {\n    n: Int,\n    transition (self.n >= old(self.n)),\n}\nexport fn step(value: Count): Count { value }\n",
    );
    let cold = cache_parity.buri(&["verify", "--json", "//probe"]);
    assert_verify_ok("cache-parity-cold", &cold);
    let warm = cache_parity.buri(&["verify", "--json", "//probe"]);
    assert_verify_ok("cache-parity-warm", &warm);
    let cold_json = String::from_utf8_lossy(&cold.stdout);
    let warm_json = String::from_utf8_lossy(&warm.stdout);
    assert!(
        cold_json.contains("transition[0] of `Count` in `step`"),
        "expected transition obligation on cold run, got:\n{cold_json}"
    );
    assert_eq!(
        cold_json, warm_json,
        "warm cached --json output must match cold run byte-for-byte"
    );

    // Strengthen invariant so `Pos { n: 1 }` now fails; cache must invalidate!
    s.write(
        "lib/m/lib.buri",
        r#"export struct Pos {
    export n: Int,
    invariant (self.n > 5),
}
export fn mk(): Pos { Pos { n: 1 } }
"#,
    );
    assert_verify_fails("invalidated-verify", &s.buri(&["verify", "//lib/m"]));

    // Release build must gate on verification failure.
    assert_verify_fails("release-gate", &s.buri(&["build", "--release", "//lib/m"]));

    // Passing release build on a library.
    s.write(
        "lib/m/lib.buri",
        r#"export struct Pos {
    export n: Int,
    invariant (self.n > 0),
}
export fn mk(): Pos { Pos { n: 2 } }
"#,
    );
    let ok_rel = s.buri(&["build", "--release", "//lib/m"]);
    assert!(
        ok_rel.status.success(),
        "expected `buri build --release //lib/m` to pass:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&ok_rel.stdout),
        String::from_utf8_lossy(&ok_rel.stderr),
    );

    // Corrupt cache file recovery (wrong schema version and invalid line).
    let cache_path = s.root.join("target/verify-cache.txt");
    if let Some(parent) = cache_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&cache_path, "bad-version\nnot-a-hash\n");
    assert_verify_ok("corrupt-cache-recover", &s.buri(&["verify", "//lib/m"]));
}

#[test]
fn verify_refinement_on_crash_transitions_and_cycles() {
    // 0. Astra Blocker #2 repro: refinement init must reject struct invariant violations.
    let ref_inv_bad = Scratch::new("refinement-init-invariant-bad");
    ref_inv_bad.write("probe/BUILD.buri", "library { sources: [] }\n");
    ref_inv_bad.write(
        "probe/lib.buri",
        r#"export struct Positive {
    n: Int,
    invariant (self.n > 0),
}
refinement Example {
    project(x: Positive): Int { x.n }
    init check(): Positive { n: -1 } => -1;
}
"#,
    );
    let bad_out = ref_inv_bad.buri(&["verify", "--force", "--json", "//probe"]);
    assert!(
        !bad_out.status.success(),
        "refinement init violating struct invariant must fail"
    );
    let bad_json = String::from_utf8_lossy(&bad_out.stdout);
    assert!(
        bad_json.contains("\"status\":\"unknown\"") && bad_json.contains("invariant"),
        "expected unknown invariant obligation in JSON, got:\n{bad_json}"
    );

    let ref_inv_ok = Scratch::new("refinement-init-invariant-ok");
    ref_inv_ok.write("probe/BUILD.buri", "library { sources: [] }\n");
    ref_inv_ok.write(
        "probe/lib.buri",
        r#"export struct Positive {
    n: Int,
    invariant (self.n > 0),
}
refinement Example {
    project(x: Positive): Int { x.n }
    init check(): Positive { n: 1 } => 1;
}
"#,
    );
    assert_verify_ok(
        "refinement-init-invariant-ok",
        &ref_inv_ok.buri(&["verify", "--force", "--json", "//probe"]),
    );

    // 1. Refinement: init, step, internal, stutter, list sequence projection, if/match, helper calls.
    let s = Scratch::new("refinement-full");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"export struct Stack {
    export count: Int,
    export tag: Int,
}

export fn mkEmpty(): Stack {
    Stack { count: 0, tag: 0 }
}

export fn pushItem(s: Stack): Stack
    requires (s.count >= 0 && s.count < 1000)
{
    Stack { count: s.count + 1, tag: s.tag }
}

export fn retouch(s: Stack): Stack {
    Stack { count: s.count, tag: if (s.tag == 0) { 1 } else { 0 } }
}

refinement StackRef {
    project(s: Stack): Int { s.count }
    init empty(): mkEmpty() => 0;
    step push(s: Stack) requires (s.count >= 0 && s.count < 1000): pushItem(s) => s.count + 1;
    internal flip(s: Stack): retouch(s);
}
"#,
    );
    assert_verify_ok("refinement-full", &s.buri(&["verify", "//lib/m"]));

    // 2. onCrash durability: writeAtomic+parent sync, conditional atomic write, and negative controls.
    let oc = Scratch::new("on-crash-full");
    oc.write("lib/m/BUILD.buri", "library {}\n");
    oc.write(
        "lib/m/lib.buri",
        r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite };
from "core/io" import { IoError };
from "core/path" import { Path };
from "platform/effect" import { Allocator };

export fn saveAtomicClean<C: Allocator + FileSystemWrite>(ctx: C, file: Path, data: [Byte]): Result<(), IoError>
    onCrash (true)
{
    match (file.parent()) {
        .Some(dir) => {
            let () = fs.writeAtomic(ctx, file, data)?;
            fs.sync(ctx, dir)
        },
        .None => .Ok(()),
    }
}

export fn saveCond<C: Allocator + FileSystemWrite>(ctx: C, file: Path, data: [Byte], flag: Bool): Result<(), IoError>
    onCrash (true)
{
    if (flag) {
        match (file.parent()) {
            .Some(dir) => {
                let () = fs.writeAtomic(ctx, file, data)?;
                fs.sync(ctx, dir)
            },
            .None => .Ok(()),
        }
    } else {
        .Ok(())
    }
}
"#,
    );
    assert_verify_ok("on-crash-full", &oc.buri(&["verify", "//lib/m"]));

    // 3. Transitions through Option, Result, Tuple, and multi-clause transition.
    let tr = Scratch::new("transitions-full");
    tr.write("lib/m/BUILD.buri", "library {}\n");
    tr.write(
        "lib/m/lib.buri",
        r#"export struct Pair {
    export a: Int,
    export b: Int,
    transition (self.a >= old(self.a)),
    transition (self.b >= old(self.b)),
}

export fn incOpt(p: Pair): Option<Pair>
    requires (p.a < 100 && p.b < 100)
{
    .Some(Pair { a: p.a + 1, b: p.b + 1 })
}

export fn incRes(p: Pair): Result<Pair, Str>
    requires (p.a < 100 && p.b < 100)
{
    .Ok(Pair { a: p.a + 1, b: p.b })
}

export fn incTuple(p: Pair): (Pair, Int)
    requires (p.a < 100)
{
    (Pair { a: p.a + 1, b: p.b }, 1)
}
"#,
    );
    assert_verify_ok("transitions-full", &tr.buri(&["verify", "//lib/m"]));

    // 4. Cycles: measured recursion, structural recursion over enum, and unmeasured recursion rejection.
    let cyc = Scratch::new("cycles-full");
    cyc.write("lib/m/BUILD.buri", "library {}\n");
    cyc.write(
        "lib/m/lib.buri",
        r#"export enum Tree {
    Leaf(Int),
    Node(Tree, Tree),
}

export fn countDown(n: Int): Int
    requires (n >= 0)
    recurses (n decreases)
    terminates (n == 0)
{
    if (n == 0) { 0 } else { countDown(n - 1) }
}

export fn treeSize(t: Tree): Int
    ensures (return >= 0)
{
    match (t) {
        .Leaf(_) => 1,
        .Node(l, r) => {
            let a = treeSize(l);
            let b = treeSize(r);
            if (a >= 0 && a < 1000000 && b >= 0 && b < 1000000) { a + b } else { 0 }
        }
    }
}
"#,
    );
    assert_verify_ok("cycles-full", &cyc.buri(&["verify", "//lib/m"]));

    let cyc_bad = Scratch::new("cycles-bad");
    cyc_bad.write("lib/m/BUILD.buri", "library {}\n");
    cyc_bad.write(
        "lib/m/lib.buri",
        r#"export fn spin(n: Int): Int
    requires (n >= 0)
    ensures (return >= 0)
{
    spin(n)
}
"#,
    );
    assert_verify_fails("cycles-bad", &cyc_bad.buri(&["verify", "//lib/m"]));
}

#[test]
fn verify_forall_solver_expressions_and_cli_modes() {
    let s = Scratch::new("solver-and-forall");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"let LIMIT: Int = 100;

export struct Boxed {
    export x: Int,
    invariant (self.x >= 0),
}
derive Equal for Boxed;

export fn universalIntro(a: Int): Int
    requires (a >= 0 && a <= LIMIT)
    ensures (forall (k: Int) (k >= 0 => k + a >= 0))
{
    a
}

export fn arithmeticAndLogic(a: Int, b: Int, flag: Bool): Int
    requires (0 <= a && a <= 50 && 1 <= b && b <= 50)
    ensures (return >= 0)
{
    let prod = a * b;
    let q = prod / b;
    let r = prod % b;
    let neg = -a;
    let cond = (flag && a >= 0) || (!flag && b > 0);
    let pair = (q, r);
    let bx = Boxed { x: pair.0 };
    if (cond && neg <= 0) {
        bx.x + pair.1
    } else {
        0
    }
}

export fn matchWithGuard(x: Option<Int>): Int
    ensures (return >= 0)
{
    match (x) {
        .Some(v) if v >= 0 => v,
        .Some(_) => 0,
        .None => 0,
    }
}

export fn structEq(a: Boxed, b: Boxed): Bool
    requires (a.x == b.x)
{
    a == b
}

export fn binarySearch(xs: [Int], target: Int, lo: Int, hi: Int): Option<Int>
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
            binarySearch(xs, target, mid + 1, hi)
        } else {
            binarySearch(xs, target, lo, mid)
        }
    }
}
"#,
    );
    assert_verify_ok("solver-and-forall", &s.buri(&["verify", "//lib/m"]));
    assert_verify_ok(
        "solver-and-forall-json",
        &s.buri(&["verify", "--json", "--force", "//lib/m"]),
    );

    // Failing JSON report exercises counterexample & assumptions JSON formatting.
    let bad = Scratch::new("json-fail");
    bad.write("lib/m/BUILD.buri", "library {}\n");
    bad.write(
        "lib/m/lib.buri",
        r#"export fn badArith(x: Int, y: Int): Int
    requires (x >= 0 && y >= 0 && x <= 10 && y <= 10)
    ensures (return > 100)
{
    x + y
}
"#,
    );
    let bad_json = bad.buri(&["verify", "--json", "//lib/m"]);
    assert!(!bad_json.status.success());
    let bad_json_stdout = String::from_utf8_lossy(&bad_json.stdout);
    assert!(
        bad_json_stdout.contains("\"status\":\"refuted\"")
            && bad_json_stdout.contains("\"counterexample\""),
        "expected refuted JSON report with counterexample, got:\n{bad_json_stdout}"
    );

    // Type/syntax error path in `buri verify` (both human and `--json`).
    let syn = Scratch::new("syntax-err");
    syn.write("lib/m/BUILD.buri", "library {}\n");
    syn.write("lib/m/lib.buri", "export fn broken(: Int { 1 }\n");
    assert!(!syn.buri(&["verify", "//lib/m"]).status.success());
    assert!(!syn.buri(&["verify", "--json", "//lib/m"]).status.success());

    // Multi-target `buri build --release` (shared + non-shared library paths) and binary release gate.
    let multi = Scratch::new("multi-release");
    multi.write("lib/a/BUILD.buri", "library {}\n");
    multi.write(
        "lib/a/lib.buri",
        "export fn okA(x: Int): Int requires (x >= 0) ensures (return >= 0) { x }\n",
    );
    multi.write("lib/b/BUILD.buri", "library {}\n");
    multi.write(
        "lib/b/lib.buri",
        "export fn okB(x: Int): Int requires (x >= 0) ensures (return >= 0) { x }\n",
    );
    assert!(multi
        .buri(&["build", "--release", "//lib/a", "//lib/b"])
        .status
        .success());
    // Binary target failing verification during `--release` build (hits actions.rs).
    multi.write("cmd/app/BUILD.buri", "binary {}\n");
    multi.write(
        "cmd/app/main.buri",
        r#"from "node" import { NodeHost };
fn bad(x: Int): Int ensures (return > x) { x }
export fn main(_host: NodeHost): Result<(), Str> {
    let _ = bad(1);
    .Ok(())
}
"#,
    );
    assert_verify_fails(
        "binary-release-gate",
        &multi.buri(&["build", "--release", "//cmd/app"]),
    );

    // `--lean` export on unsupported `onCrash` must fail closed before running lake.
    let lean_bad = Scratch::new("lean-oncrash-fail");
    lean_bad.write("lib/m/BUILD.buri", "library {}\n");
    lean_bad.write(
        "lib/m/lib.buri",
        r#"export fn save(): Int
    onCrash (true)
{
    0
}
"#,
    );
    assert_verify_fails(
        "lean-oncrash-fail",
        &lean_bad.buri(&["verify", "--lean", "//lib/m"]),
    );

    // `--lean` export on valid contracts with mock `lake` (pass, fail, missing, and write error).
    let lean_ok = Scratch::new("lean-export-valid");
    lean_ok.write("lib/m/BUILD.buri", "library {}\n");
    lean_ok.write(
        "lib/m/lib.buri",
        r#"export struct Pos {
    export n: Int,
    invariant (self.n > 0),
}
export fn zeroArg(): Int
    ensures (return == -1)
{
    -1
}
export fn addPos(p: Pos, k: Int, flag: Bool): Int
    requires (p.n < 100 && k >= 0 && k < 100)
    ensures (return > 0)
{
    if (flag && k >= 0) { p.n + k } else { p.n }
}
"#,
    );
    // Missing `lake` (empty PATH).
    let no_lake = Command::new(env!("CARGO_BIN_EXE_buri"))
        .args(["verify", "--lean", "//lib/m"])
        .current_dir(&lean_ok.root)
        .env("PATH", "")
        .output()
        .expect("spawn buri");
    assert_verify_fails("lean-no-lake", &no_lake);

    // Mock `lake` succeeding and failing.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let bin_ok = lean_ok.root.join("mock_bin_ok");
        std::fs::create_dir_all(&bin_ok).unwrap();
        let lake_ok = bin_ok.join("lake");
        std::fs::write(&lake_ok, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&lake_ok, std::fs::Permissions::from_mode(0o755)).unwrap();
        let out_ok = Command::new(env!("CARGO_BIN_EXE_buri"))
            .args(["verify", "--lean", "//lib/m"])
            .current_dir(&lean_ok.root)
            .env("PATH", &bin_ok)
            .output()
            .expect("spawn buri");
        assert_verify_ok("lean-mock-ok", &out_ok);

        let bin_fail = lean_ok.root.join("mock_bin_fail");
        std::fs::create_dir_all(&bin_fail).unwrap();
        let lake_fail = bin_fail.join("lake");
        std::fs::write(&lake_fail, "#!/bin/sh\necho fail >&2\nexit 1\n").unwrap();
        std::fs::set_permissions(&lake_fail, std::fs::Permissions::from_mode(0o755)).unwrap();
        let out_fail = Command::new(env!("CARGO_BIN_EXE_buri"))
            .args(["verify", "--lean", "//lib/m"])
            .current_dir(&lean_ok.root)
            .env("PATH", &bin_fail)
            .output()
            .expect("spawn buri");
        assert_verify_fails("lean-mock-fail", &out_fail);
    }

    // `--lean` on a module with no contracts exercises empty theorems export.
    let lean_empty = Scratch::new("lean-empty");
    lean_empty.write("lib/m/BUILD.buri", "library {}\n");
    lean_empty.write("lib/m/lib.buri", "export fn plain(x: Int): Int { x }\n");
    let _ = Command::new(env!("CARGO_BIN_EXE_buri"))
        .args(["verify", "--lean", "//lib/m"])
        .current_dir(&lean_empty.root)
        .env("PATH", "")
        .output()
        .expect("spawn buri");

    // `--lean` when builtin verification already fails skips Lean export.
    let lean_fail_early = Scratch::new("lean-fail-early");
    lean_fail_early.write("lib/m/BUILD.buri", "library {}\n");
    lean_fail_early.write(
        "lib/m/lib.buri",
        "export fn bad(x: Int): Int ensures (return > x) { x }\n",
    );
    assert_verify_fails(
        "lean-fail-early",
        &lean_fail_early.buri(&["verify", "--lean", "//lib/m"]),
    );

    // `buri build --release` on libraries with type errors (both single-target and multi-target).
    let type_err = Scratch::new("release-type-err");
    type_err.write("lib/a/BUILD.buri", "library {}\n");
    type_err.write("lib/a/lib.buri", "export fn bad(): Int { \"oops\" }\n");
    type_err.write("lib/b/BUILD.buri", "library {}\n");
    type_err.write("lib/b/lib.buri", "export fn ok(): Int { 1 }\n");
    assert!(!type_err
        .buri(&["build", "--release", "//lib/a"])
        .status
        .success());
    assert!(!type_err
        .buri(&["build", "--release", "//lib/a", "//lib/b"])
        .status
        .success());

    // Refinement with invariant, stutter decreases, tuple return, and Result match + `?` in ensures.
    let extra = Scratch::new("extra-features");
    extra.write("lib/m/BUILD.buri", "library {}\n");
    extra.write(
        "lib/m/lib.buri",
        r#"export struct Counter {
    export n: Int,
    export pending: Int,
}

export fn stepDown(c: Counter): Counter
    requires (c.pending > 0)
{
    Counter { n: c.n, pending: c.pending - 1 }
}

refinement CounterRef {
    project(c: Counter): Int { c.n }
    internal drain(c: Counter)
        requires (c.pending > 0)
        decreases (c.pending): stepDown(c);
}

export fn unwrapOrZero(r: Result<Int, Str>): Int
    ensures (return >= 0)
{
    match (r) {
        .Ok(v) if v >= 0 => v,
        .Ok(_) => 0,
        .Err(_) => 0,
    }
}

export fn propagateNonNeg(r: Result<Int, Str>): Result<Int, Str>
    ensures (true)
{
    let v = r?;
    if (v >= 0) { .Ok(v) } else { .Ok(0) }
}
"#,
    );
    assert_verify_ok("extra-features", &extra.buri(&["verify", "//lib/m"]));
}

#[test]
fn verify_lean_real_lake_end_to_end() {
    if std::env::var_os("BURI_VERIFY_REAL_LEAN").is_none() {
        eprintln!(
            "verify_lean_real_lake_end_to_end: deferred to the `lean` job (requires real Lean 4 / lake)"
        );
        return;
    }

    // Positive corpus: 6 real Buri programs that must compile and pass `lake build Audit`.
    let positive_cases: &[(&str, &str)] = &[
        (
            "lean-real-arith",
            r#"export fn inc(x: Int): Int
    requires (x >= 0 && x < 1000)
    ensures (return == old(x) + 1)
{
    x + 1
}
export fn diffNonNeg(a: Int, b: Int): Int
    requires (0 <= b && b <= a && a <= 1000)
    ensures (return >= 0 && return <= a)
{
    a - b
}
"#,
        ),
        (
            "lean-real-if",
            r#"export fn absVal(x: Int): Int
    requires (x > -1000 && x < 1000)
    ensures (return >= 0)
{
    if (x < 0) { -x } else { x }
}
export fn clampVal(x: Int, lo: Int, hi: Int): Int
    requires (lo <= hi && lo >= -1000 && hi <= 1000 && x >= -1000 && x <= 1000)
    ensures (lo <= return && return <= hi)
{
    if (x < lo) { lo } else if (x > hi) { hi } else { x }
}
"#,
        ),
        (
            "lean-real-struct-invariant",
            r#"export struct Pos {
    export n: Int,
    invariant (self.n > 0),
}
export fn addPos(p: Pos, k: Int): Int
    requires (p.n < 1000 && k >= 0 && k < 1000)
    ensures (return > 0 && return >= old(p.n))
{
    p.n + k
}
"#,
        ),
        (
            "lean-real-forall",
            r#"export fn nonNegShift(a: Int): Int
    requires (a >= 0 && a <= 1000)
    ensures (forall (k: Int) (k >= 0 && k <= 1000 => k + return >= 0))
{
    a
}
"#,
        ),
        (
            "lean-real-helper-and-old",
            r#"export fn bump(x: Int): Int
    requires (x >= 0 && x < 1000)
    ensures (return == old(x) + 1)
{
    x + 1
}
export fn bumpTwice(x: Int): Int
    requires (x >= 0 && x < 500)
    ensures (return == old(x) + 2)
{
    bump(bump(x))
}
"#,
        ),
        (
            "lean-real-bool-and-zero-arg",
            r#"export fn negOne(): Int
    ensures (return == -1)
{
    -1
}
export fn choosePos(flag: Bool, x: Int): Int
    requires (x > 0 && x < 1000)
    ensures (return > 0)
{
    if (flag) { x } else { x + 1 }
}
"#,
        ),
        (
            "lean-real-quorum-tdiv",
            r#"export fn quorumSize(voters: Int): Int
    requires (voters >= 0)
    ensures positive (return >= 1)
{
    if (voters / 2 < voters) { voters / 2 + 1 } else { 1 }
}
"#,
        ),
        (
            "lean-real-ws3-batch",
            r#"from "platform/effect" import { Allocator };
export fn proposed<C: Allocator>(ctx: C, earlier: [Int], pending: [Int]): [Int]
    requires (earlier.length() <= 9223372036854775807 - pending.length())
    ensures (return.length() == earlier.length() + pending.length())
    ensures (forall (i: Int) (0 <= i && i < earlier.length() => return.at(i) == earlier.at(i)))
    ensures (forall (i: Int) (0 <= i && i < pending.length() => return.at(earlier.length() + i) == pending.at(i)))
{
    earlier.concat(ctx, pending)
}
"#,
        ),
        (
            "lean-real-ws3-access",
            r#"export struct Step { export at: Int, export grants: [Str] }
export struct Access { export initial: [Str], export steps: [Step] }
impl Access {
    export fn permissionsAt(self, now: Int): [Str] {
        self.steps.fold(fn(a, s) => if (s.at <= now) { s.grants } else { a }, self.initial)
    }
    export fn since(self, now: Int): Access
        ensures (return.initial == self.permissionsAt(now))
        ensures (return.initial.length() == self.permissionsAt(now).length())
        ensures (forall (i: Int) (0 <= i && i < return.initial.length() => return.initial.at(i) == self.permissionsAt(now).at(i)))
    {
        Access { initial: self.permissionsAt(now), steps: [] }
    }
}
"#,
        ),
        (
            "lean-real-ws3-float",
            r#"from "platform/effect" import { Allocator };
derive Equal for Entry;
export struct Entry { export name: Str, export fields: [Float] }
export fn copy(xs: [Entry]): [Entry]
    ensures (return == xs)
{ xs }
export fn field(e: Entry): [Float]
    ensures (return == e.fields)
{ e.fields }
export fn append<C: Allocator>(ctx: C, xs: [Entry], x: Entry): [Entry]
    ensures (return.length() == xs.length() + 1)
    ensures (forall (i: Int) (0 <= i && i < xs.length() => return.at(i) == xs.at(i)))
{ xs.push(ctx, x) }
export fn pair(id: Int): (Entry, Int)
    ensures (return.1 == id)
{ (Entry { name: "", fields: [] }, id) }
"#,
        ),
        (
            "lean-real-ws3-timer-app",
            r#"derive Equal, Show for Slice;
export struct Slice { export due: Bool, export slept: Int }
export fn roundDue(slept: Int, every: Int): Bool
    ensures (return == false || slept >= every || slept + 1 >= every)
    ensures (return == true || slept < every && slept + 1 < every)
{
    if (slept >= every) { true } else if (slept + 1 >= every) { true } else { false }
}
export fn sliceAfter(slept: Int, every: Int): Slice
    ensures reset (return.due == false || return.slept == 0)
    ensures advance (return.due == true || return.slept == slept + 1)
    ensures waiting (return.due == true || return.slept < every)
    ensures ready (return.due == false || slept >= every || slept + 1 >= every)
{
    if (roundDue(slept, every)) { Slice { due: true, slept: 0 } } else { Slice { due: false, slept: slept + 1 } }
}
"#,
        ),
    ];

    for (label, src) in positive_cases {
        let s = Scratch::new(label);
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let native_out = s.buri(&["verify", "--force", "//lib/m"]);
        assert_verify_ok(&format!("{label}-native"), &native_out);
        let out = s.buri(&["verify", "--lean", "--force", "//lib/m"]);
        assert_verify_ok(label, &out);
    }

    // Negative cases: must fail `buri verify --lean`.
    let negative_cases: &[(&str, &str)] = &[
        (
            "lean-real-neg-post",
            r#"export fn broken(x: Int): Int
    requires (x >= 0 && x < 100)
    ensures (return > x + 1)
{
    x + 1
}
"#,
        ),
        (
            "lean-real-neg-oncrash",
            r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite };
from "core/io" import { IoError };
from "core/path" import { Path };
from "platform/effect" import { Allocator };
export fn save<C: Allocator + FileSystemWrite>(ctx: C, file: Path): Result<(), IoError>
    onCrash (true)
{
    let _ = fs.writeText(ctx, file, "ok").ignore();
    fs.sync(ctx, file)
}
"#,
        ),
        (
            "lean-real-ws3-neg-batch-swap",
            r#"from "platform/effect" import { Allocator };
export fn proposedSwapped<C: Allocator>(ctx: C, earlier: [Int], pending: [Int]): [Int]
    requires (earlier.length() <= 9223372036854775807 - pending.length())
    ensures (forall (i: Int) (0 <= i && i < earlier.length() => return.at(i) == earlier.at(i)))
{
    pending.concat(ctx, earlier)
}
"#,
        ),
        (
            "lean-real-ws3-neg-access-stale",
            r#"export struct Step { export at: Int, export grants: [Str] }
export struct Access { export initial: [Str], export steps: [Step] }
impl Access {
    export fn permissionsAt(self, now: Int): [Str] {
        self.steps.fold(fn(a, s) => if (s.at <= now) { s.grants } else { a }, self.initial)
    }
    export fn sinceStale(self, now: Int): Access
        ensures (return.initial == self.permissionsAt(now))
    {
        Access { initial: self.initial, steps: [] }
    }
}
"#,
        ),
        (
            "lean-real-ws3-neg-float-mutated",
            r#"derive Equal for Entry;
export struct Entry { export name: Str, export fields: [Float] }
export fn badCopy(xs: [Entry]): [Entry]
    ensures (return == xs)
{ [] }
"#,
        ),
        (
            "lean-real-ws3-neg-float-neg-zero",
            r#"export fn negZeroNotDistinct(a: Float, b: Float): Bool
    requires (a == 0.0 && b == -0.0)
    ensures (a != b)
{
    a != b
}
"#,
        ),
    ];
    for (label, src) in negative_cases {
        let s = Scratch::new(label);
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        if label.starts_with("lean-real-ws3-neg-") {
            assert_verify_fails(
                &format!("{label}-native"),
                &s.buri(&["verify", "--force", "//lib/m"]),
            );
        }
        assert_verify_fails(label, &s.buri(&["verify", "--lean", "--force", "//lib/m"]));
    }

    // Direct `Audit.lean` tamper check: replacing a proof with `sorry` or a custom axiom
    // must fail `lake build Audit` with a forbidden axiom error.
    let tamper = Scratch::new("lean-real-audit-tamper");
    tamper.write("lib/m/BUILD.buri", "library {}\n");
    tamper.write(
        "lib/m/lib.buri",
        "export fn inc(x: Int): Int requires (x >= 0 && x < 100) ensures (return == x + 1) { x + 1 }\n",
    );
    assert_verify_ok(
        "lean-tamper-setup",
        &tamper.buri(&["verify", "--lean", "--force", "//lib/m"]),
    );

    // Generated verify-lean target dir sits under `<workspace>/.buri/cache/verify-lean/<target>_<hash>`.
    let lean_root = tamper.root.join(".buri").join("cache").join("verify-lean");
    let lean_dir = std::fs::read_dir(&lean_root)
        .expect("read verify-lean root")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| p.join("Audit.lean").exists())
        .unwrap_or_else(|| {
            panic!(
                "expected generated verify-lean target dir with Audit.lean under {}",
                lean_root.display()
            )
        });

    // Tamper 1: `sorry` -> `sorryAx` must be rejected by `Audit.lean`.
    std::fs::write(
        lean_dir.join("BuriModel.lean"),
        "namespace BuriModel\ntheorem buri_inc_arith_0 : True := trivial\ntheorem buri_inc_ensures_0 : False := by sorry\nend BuriModel\n",
    )
    .unwrap();
    let sorry_out = Command::new("lake")
        .args(["build", "Audit"])
        .current_dir(&lean_dir)
        .output()
        .expect("run lake build Audit on sorry");
    assert!(
        !sorry_out.status.success(),
        "Audit.lean must reject `sorryAx`:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&sorry_out.stdout),
        String::from_utf8_lossy(&sorry_out.stderr),
    );
    let combined_sorry = format!(
        "{}{}",
        String::from_utf8_lossy(&sorry_out.stdout),
        String::from_utf8_lossy(&sorry_out.stderr)
    );
    assert!(
        combined_sorry.contains("forbidden axiom") && combined_sorry.contains("sorryAx"),
        "expected forbidden axiom sorryAx error, got:\n{combined_sorry}"
    );

    // Tamper 2: custom axiom -> must be rejected by `Audit.lean`.
    std::fs::write(
        lean_dir.join("BuriModel.lean"),
        "namespace BuriModel\naxiom fakeAxiom : False\ntheorem buri_inc_arith_0 : True := trivial\ntheorem buri_inc_ensures_0 : False := fakeAxiom\nend BuriModel\n",
    )
    .unwrap();
    let axiom_out = Command::new("lake")
        .args(["build", "Audit"])
        .current_dir(&lean_dir)
        .output()
        .expect("run lake build Audit on custom axiom");
    assert!(
        !axiom_out.status.success(),
        "Audit.lean must reject custom axioms:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&axiom_out.stdout),
        String::from_utf8_lossy(&axiom_out.stderr),
    );
    let combined_axiom = format!(
        "{}{}",
        String::from_utf8_lossy(&axiom_out.stdout),
        String::from_utf8_lossy(&axiom_out.stderr)
    );
    assert!(
        combined_axiom.contains("forbidden axiom") && combined_axiom.contains("fakeAxiom"),
        "expected forbidden axiom fakeAxiom error, got:\n{combined_axiom}"
    );

    // BUILD.buri `proofs { sources, guarantees }` real-lake acceptance matrix:
    // 1. Clean positive package passes and reports manifest + source hashes.
    let pos_proof = Scratch::new("lean-real-proof-positive");
    pos_proof.write(
        "probe/BUILD.buri",
        "library {\n    sources: []\n    proofs {\n        sources: [\"Proof.lean\"]\n        guarantees: [\"Probe.generated\"]\n    }\n}\n",
    );
    pos_proof.write("probe/lib.buri", "export fn identity(n: Int): Int { n }\n");
    pos_proof.write(
        "probe/Proof.lean",
        "import BuriModel\nnamespace Probe\ntheorem generated : True := trivial\nend Probe\n",
    );
    let pos_out = pos_proof.buri(&["verify", "--force", "--lean", "--json", "//probe"]);
    assert_verify_ok("lean-real-proof-positive", &pos_out);
    let pos_json = String::from_utf8_lossy(&pos_out.stdout);
    assert!(
        pos_json.contains("\"lean_audit\":{\"status\":\"verified\"")
            && pos_json.contains("\"name\":\"Probe.generated\"")
            && pos_json.contains("\"path\":\"Proof.lean\""),
        "expected verified lean_audit manifest in JSON, got:\n{pos_json}"
    );

    // 2. Negative controls: axiom, malformed Lean, unknown name, def instead of theorem,
    //    sorry, direct unapproved axiom, transitive unapproved axiom.
    let bad_proof_cases: &[(&str, &str, &str)] = &[
        (
            "lean-real-proof-axiom-false",
            "Probe.generated",
            "import BuriModel\nnamespace Probe\naxiom generated : False\nend Probe\n",
        ),
        (
            "lean-real-proof-malformed",
            "Probe.generated",
            "import BuriModel\nthis is not valid lean syntax !!!\n",
        ),
        (
            "lean-real-proof-unknown-name",
            "Probe.doesNotExist",
            "import BuriModel\nnamespace Probe\ntheorem generated : True := trivial\nend Probe\n",
        ),
        (
            "lean-real-proof-def-not-theorem",
            "Probe.generated",
            "import BuriModel\nnamespace Probe\ndef generated : Prop := True\nend Probe\n",
        ),
        (
            "lean-real-proof-sorry",
            "Probe.generated",
            "import BuriModel\nnamespace Probe\ntheorem generated : False := by sorry\nend Probe\n",
        ),
        (
            "lean-real-proof-direct-axiom",
            "Probe.generated",
            "import BuriModel\nnamespace Probe\naxiom cheat : False\ntheorem generated : False := cheat\nend Probe\n",
        ),
        (
            "lean-real-proof-transitive-axiom",
            "Probe.generated",
            "import BuriModel\nnamespace Probe\naxiom cheat : False\ntheorem helper : False := cheat\ntheorem generated : False := helper\nend Probe\n",
        ),
    ];
    for (label, guarantee, proof_src) in bad_proof_cases {
        let s = Scratch::new(label);
        s.write(
            "probe/BUILD.buri",
            &format!(
                "library {{\n    sources: []\n    proofs {{\n        sources: [\"Proof.lean\"]\n        guarantees: [\"{guarantee}\"]\n    }}\n}}\n"
            ),
        );
        s.write("probe/lib.buri", "export fn identity(n: Int): Int { n }\n");
        s.write("probe/Proof.lean", proof_src);
        assert_verify_fails(label, &s.buri(&["verify", "--force", "--lean", "//probe"]));
    }

    // 3. Two packages with colliding local filenames (`Proof.lean`) and colliding
    //    local guarantee names (`Probe.generated`) both verify cleanly.
    let colliding = Scratch::new("lean-real-proof-colliding");
    for pkg in ["pkg_a", "pkg_b"] {
        colliding.write(
            &format!("{pkg}/BUILD.buri"),
            "library {\n    sources: []\n    proofs {\n        sources: [\"Proof.lean\"]\n        guarantees: [\"Probe.generated\"]\n    }\n}\n",
        );
        colliding.write(
            &format!("{pkg}/lib.buri"),
            "export fn identity(n: Int): Int { n }\n",
        );
        colliding.write(
            &format!("{pkg}/Proof.lean"),
            &format!(
                "import BuriModel\n-- {pkg}\nnamespace Probe\ntheorem generated : True := trivial\nend Probe\n"
            ),
        );
    }
    let col_out = colliding.buri(&[
        "verify", "--force", "--lean", "--json", "//pkg_a", "//pkg_b",
    ]);
    assert_verify_ok("lean-real-proof-colliding", &col_out);
    let col_json = String::from_utf8_lossy(&col_out.stdout);
    assert!(
        col_json.contains("\"package\":\"//pkg_a\"")
            && col_json.contains("\"package\":\"//pkg_b\"")
            && col_json.contains("\"name\":\"Probe.generated\""),
        "expected both colliding packages in lean_audit JSON, got:\n{col_json}"
    );
}

#[test]
fn verify_lean_build_proofs_staging_and_manifest() {
    // Missing proof source fails closed before invoking lake.
    let missing = Scratch::new("lean-proof-missing-src");
    missing.write(
        "probe/BUILD.buri",
        "library {\n    sources: []\n    proofs {\n        sources: [\"Missing.lean\"]\n        guarantees: [\"Probe.generated\"]\n    }\n}\n",
    );
    missing.write("probe/lib.buri", "export fn identity(n: Int): Int { n }\n");
    assert_verify_fails(
        "lean-proof-missing-src",
        &missing.buri(&["verify", "--force", "--lean", "//probe"]),
    );

    // Invalid proof source paths (reserved name, non-.lean extension, traversal) fail closed.
    for (label, bad_src) in [
        ("lean-proof-reserved", "BuriModel.lean"),
        ("lean-proof-non-lean", "Proof.txt"),
        ("lean-proof-traversal", "../Proof.lean"),
    ] {
        let bad = Scratch::new(label);
        bad.write(
            "probe/BUILD.buri",
            &format!(
                "library {{\n    sources: []\n    proofs {{\n        sources: [\"{bad_src}\"]\n        guarantees: [\"Probe.generated\"]\n    }}\n}}\n"
            ),
        );
        bad.write("probe/lib.buri", "export fn identity(n: Int): Int { n }\n");
        assert_verify_fails(
            label,
            &bad.buri(&["verify", "--force", "--lean", "//probe"]),
        );
    }

    // Invalid guarantee names (empty and whitespace) fail closed.
    for (label, bad_g) in [
        ("lean-proof-bad-guarantee", "Probe.bad name"),
        ("lean-proof-empty-guarantee", ""),
    ] {
        let bad_name = Scratch::new(label);
        bad_name.write(
            "probe/BUILD.buri",
            &format!(
                "library {{\n    sources: []\n    proofs {{\n        sources: [\"Proof.lean\"]\n        guarantees: [\"{bad_g}\"]\n    }}\n}}\n"
            ),
        );
        bad_name.write("probe/lib.buri", "export fn identity(n: Int): Int { n }\n");
        bad_name.write(
            "probe/Proof.lean",
            "import BuriModel\nnamespace Probe\ntheorem generated : True := trivial\nend Probe\n",
        );
        assert_verify_fails(
            label,
            &bad_name.buri(&["verify", "--force", "--lean", "//probe"]),
        );
    }

    // Missing `lake` distinguishes export from verification and withholds success.
    let no_lake = Scratch::new("lean-proof-no-lake");
    no_lake.write(
        "probe/BUILD.buri",
        "library {\n    sources: []\n    proofs {\n        sources: [\"Proof.lean\"]\n        guarantees: [\"Probe.generated\"]\n    }\n}\n",
    );
    no_lake.write("probe/lib.buri", "export fn identity(n: Int): Int { n }\n");
    no_lake.write(
        "probe/Proof.lean",
        "import BuriModel\nnamespace Probe\ntheorem generated : True := trivial\nend Probe\n",
    );
    let no_lake_out = Command::new(env!("CARGO_BIN_EXE_buri"))
        .args(["verify", "--force", "--lean", "--json", "//probe"])
        .current_dir(&no_lake.root)
        .env("PATH", "")
        .output()
        .expect("spawn buri");
    assert!(
        !no_lake_out.status.success(),
        "missing lake must fail closed when guarantees are requested"
    );
    let no_lake_json = String::from_utf8_lossy(&no_lake_out.stdout);
    assert!(
        no_lake_json.contains("\"status\":\"lean_unavailable\"")
            && no_lake_json.contains("\"name\":\"Probe.generated\"")
            && no_lake_json.contains("\"path\":\"Proof.lean\""),
        "expected lean_unavailable manifest in JSON, got:\n{no_lake_json}"
    );

    // Two packages with colliding `Proof.lean` and `Probe.generated` stage into
    // isolated package dirs with strict Audit.lean and report both in JSON manifest.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let colliding = Scratch::new("lean-proof-colliding-mock");
        for pkg in ["pkg_a", "pkg_b"] {
            colliding.write(
                &format!("{pkg}/BUILD.buri"),
                "library {\n    sources: []\n    proofs {\n        sources: [\"Proof.lean\"]\n        guarantees: [\"Probe.generated\"]\n    }\n}\n",
            );
            colliding.write(
                &format!("{pkg}/lib.buri"),
                "export fn identity(n: Int): Int { n }\n",
            );
            colliding.write(
                &format!("{pkg}/Proof.lean"),
                &format!(
                    "import BuriModel\n-- {pkg}\nnamespace Probe\ntheorem generated : True := trivial\nend Probe\n"
                ),
            );
        }
        let bin_dir = colliding.root.join("mock_bin");
        let log_file = colliding.root.join("lake_calls.log");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let lake = bin_dir.join("lake");
        std::fs::write(
            &lake,
            format!("#!/bin/sh\npwd >> \"{}\"\nexit 0\n", log_file.display()),
        )
        .unwrap();
        std::fs::set_permissions(&lake, std::fs::Permissions::from_mode(0o755)).unwrap();

        let out = Command::new(env!("CARGO_BIN_EXE_buri"))
            .args([
                "verify", "--force", "--lean", "--json", "//pkg_a", "//pkg_b",
            ])
            .current_dir(&colliding.root)
            .env("PATH", &bin_dir)
            .output()
            .expect("spawn buri");
        assert_verify_ok("lean-proof-colliding-mock", &out);

        let json = String::from_utf8_lossy(&out.stdout);
        assert!(
            json.contains("\"status\":\"verified\"")
                && json.contains("\"package\":\"//pkg_a\"")
                && json.contains("\"package\":\"//pkg_b\"")
                && json.contains("\"name\":\"Probe.generated\"")
                && json.contains("\"path\":\"Proof.lean\""),
            "expected colliding packages and hashes in lean_audit JSON, got:\n{json}"
        );

        let calls = std::fs::read_to_string(&log_file).unwrap();
        let pkg_dirs: Vec<&str> = calls.lines().filter(|l| l.contains("packages")).collect();
        assert_eq!(
            pkg_dirs.len(),
            2,
            "expected lake to audit both isolated package dirs, calls:\n{calls}"
        );
        assert_ne!(
            pkg_dirs[0], pkg_dirs[1],
            "colliding packages must stage into distinct directories"
        );
        for dir in pkg_dirs {
            let audit = std::fs::read_to_string(std::path::Path::new(dir).join("Audit.lean"))
                .expect("read staged Audit.lean");
            assert!(
                audit.contains("import Proof")
                    && audit.contains("ConstantInfo.thmInfo")
                    && audit.contains("auditTheorem `Probe.generated"),
                "staged Audit.lean missing strict checks:\n{audit}"
            );
        }

        // Mock `lake` failing on package proofs (only fails inside `packages/`) exercises
        // package-level failure reporting.
        let bin_pkg_fail = colliding.root.join("mock_bin_pkg_fail");
        std::fs::create_dir_all(&bin_pkg_fail).unwrap();
        let lake_pkg_fail = bin_pkg_fail.join("lake");
        std::fs::write(
            &lake_pkg_fail,
            "#!/bin/sh\ncase \"$PWD\" in *packages*) echo bad >&2; exit 1 ;; *) exit 0 ;; esac\n",
        )
        .unwrap();
        std::fs::set_permissions(&lake_pkg_fail, std::fs::Permissions::from_mode(0o755)).unwrap();
        let fail_out = Command::new(env!("CARGO_BIN_EXE_buri"))
            .args(["verify", "--force", "--lean", "--json", "//pkg_a"])
            .current_dir(&colliding.root)
            .env("PATH", &bin_pkg_fail)
            .output()
            .expect("spawn buri");
        assert!(
            !fail_out.status.success(),
            "package lake failure must fail closed"
        );
        let fail_json = String::from_utf8_lossy(&fail_out.stdout);
        assert!(
            fail_json.contains("\"status\":\"failed\""),
            "expected failed lean_audit status, got:\n{fail_json}"
        );
    }
}

#[test]
fn verify_astra_0_3_100_native_repros_end_to_end() {
    // 1. `projection`: Option<Int> field identity + Bool field gates pass.
    let proj = Scratch::new("astra-projection");
    proj.write("probe/BUILD.buri", "library { sources: [] }\n");
    proj.write(
        "probe/lib.buri",
        r#"export struct State {
    stopped: Bool,
    vote: Option<Int>,
}
export fn identity(s: State): State
    ensures (return.vote == s.vote)
    ensures (return.stopped == s.stopped)
{ s }
export fn canRun(s: State): Bool
    ensures (return == false || !s.stopped)
{ if (s.stopped) { false } else { true } }
export fn scalar(stopped: Bool): Bool
    ensures (return == false || !stopped)
{ if (stopped) { false } else { true } }
"#,
    );
    assert_verify_ok(
        "astra-projection",
        &proj.buri(&["verify", "--force", "--json", "//probe"]),
    );

    // 2. `collections`: List.push proves length, final element, and quantified prefix preservation;
    //    OrderedMap.insert/remove prove updated key and quantified unrelated-key preservation.
    let coll = Scratch::new("astra-collections");
    coll.write("probe/BUILD.buri", "library { sources: [] }\n");
    coll.write(
        "probe/lib.buri",
        r#"from "platform/effect" import { Allocator };
from "core/orderedmap" import { OrderedMap };
export fn append<C: Allocator>(ctx: C, xs: [Int], value: Int): [Int]
    ensures (return.length() == xs.length() + 1)
    ensures (return.at(xs.length()) == value)
    ensures (forall (i: Int) (0 <= i && i < xs.length() => return.at(i) == xs.at(i)))
{ xs.push(ctx, value) }
export fn putKey<C: Allocator>(ctx: C, m: OrderedMap<Str, Int>, k: Str, v: Int): OrderedMap<Str, Int>
    ensures (return.get(k) == .Some(v))
    ensures (forall (other: Str) (other != k => return.get(other) == m.get(other)))
{ m.insert(ctx, k, v) }
"#,
    );
    assert_verify_ok(
        "astra-collections",
        &coll.buri(&["verify", "--force", "--json", "//probe"]),
    );

    // 3. `recursive`: measured counter passes with a single aggregated outcome.
    let rec = Scratch::new("astra-recursive");
    rec.write("probe/BUILD.buri", "library { sources: [] }\n");
    rec.write(
        "probe/lib.buri",
        r#"export fn advance(n: Int): Int
    requires (0 <= n && n <= 10)
    ensures (n <= return && return <= 10)
    decreases (10 - n)
{ if (n < 10) { advance(n + 1) } else { n } }
"#,
    );
    let rec_out = rec.buri(&["verify", "--force", "--json", "//probe"]);
    assert_verify_ok("astra-recursive", &rec_out);
    let rec_json = String::from_utf8_lossy(&rec_out.stdout);
    assert!(
        !rec_json.contains("\"status\":\"refuted\"")
            && !rec_json.contains("\"status\":\"unknown\""),
        "expected clean proved aggregate for recursive repro, got:\n{rec_json}"
    );

    // 4. Astra 0.3.102 `controls/duplicate` repro: two unnamed `ensures` clauses
    //    must receive distinct top-level obligation IDs (one proved, one refuted).
    let dup = Scratch::new("astra-duplicate-ids");
    dup.write("probe/BUILD.buri", "library { sources: [] }\n");
    dup.write(
        "probe/lib.buri",
        "export fn identity(x: Int): Int\n    ensures (return == x)\n    ensures (return != x)\n{ x }\n",
    );
    let dup_out = dup.buri(&["verify", "--force", "--json", "//probe"]);
    assert!(
        !dup_out.status.success(),
        "contradictory second ensures must fail"
    );
    let dup_json = String::from_utf8_lossy(&dup_out.stdout);
    assert!(
        dup_json.contains("ensures[0]")
            && dup_json.contains("ensures[1]")
            && dup_json.contains("\"status\":\"proved\"")
            && dup_json.contains("\"status\":\"refuted\""),
        "two unnamed ensures clauses must have distinct IDs and preserve both outcomes:\n{dup_json}"
    );

    // 5. Astra 0.3.103 `path-limit` repro: exceeding MAX_PATHS must propagate
    //    `unknown` to affected clauses (never top-level `proved`) while keeping
    //    per-path diagnostics and blocking repeat-run caching.
    let path_lim = Scratch::new("astra-path-limit");
    path_lim.write("probe/BUILD.buri", "library { sources: [] }\n");
    path_lim.write(
        "probe/lib.buri",
        r#"export fn actual(b0: Bool, b1: Bool, b2: Bool, b3: Bool, b4: Bool, b5: Bool, b6: Bool): Int ensures (return == 0) {
    let _ = if (b0) { 1 } else { 0 };
    let _ = if (b1) { 1 } else { 0 };
    let _ = if (b2) { 1 } else { 0 };
    let _ = if (b3) { 1 } else { 0 };
    let _ = if (b4) { 1 } else { 0 };
    let _ = if (b5) { 1 } else { 0 };
    let _ = if (b6) { 1 } else { 0 };
    if (b0) { 0 } else { 1 }
}
"#,
    );
    for mode in ["cold", "repeat"] {
        let out = path_lim.buri(&["verify", "--json", "//probe"]);
        assert!(
            !out.status.success(),
            "path-limit repro ({mode}) must fail verification"
        );
        let json = String::from_utf8_lossy(&out.stdout);
        let (_, after_ensures) = json
            .split_once("ensures[0]")
            .expect("expected ensures[0] in JSON");
        let (top_level_header, paths_body) = after_ensures
            .split_once("\"paths\":[")
            .expect("expected per-path diagnostics array on ensures[0]");
        assert!(
            top_level_header.contains("\"status\":\"unknown\"")
                && !top_level_header.contains("\"status\":\"proved\""),
            "truncated ensures[0] ({mode}) must aggregate to unknown, not proved:\n{json}"
        );
        assert!(
            paths_body.contains("\"status\":\"proved\"")
                && paths_body.contains("\"status\":\"unknown\""),
            "truncated ensures[0] ({mode}) must preserve proved per-path diagnostics and unknown omitted-path entry:\n{json}"
        );
    }

    // 6. Workstream 5 cross-unit trust propagation: if //lib fails `broken`,
    //    //app calling `broken` must NOT assume `broken`'s ensures or cache `caller` as Proved.
    let cross_unit = Scratch::new("ws5-cross-unit-untrusted");
    cross_unit.write(
        "lib/BUILD.buri",
        "library {\n    sources: []\n    visibility: [\"//app\"]\n}\n",
    );
    cross_unit.write(
        "lib/lib.buri",
        "export fn broken(x: Int): Int ensures (return > 0) { -1 }\n",
    );
    cross_unit.write(
        "app/BUILD.buri",
        "library {\n    sources: []\n    dependencies: [\"//lib\"]\n}\n",
    );
    cross_unit.write(
        "app/lib.buri",
        "from \"//lib\" import { broken };\nexport fn caller(x: Int): Int ensures (return > 0) { broken(x) }\n",
    );
    for mode in ["cold", "repeat"] {
        let out = cross_unit.buri(&["verify", "--json", "//lib", "//app"]);
        assert!(
            !out.status.success(),
            "cross-unit failed callee ({mode}) must fail verification"
        );
        let json = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let (_, after_caller) = json
            .split_once("caller::contract::postcondition (`ensures[0]`) of `caller`")
            .unwrap_or_else(|| {
                panic!("expected caller ensures[0] in JSON ({mode}):\nstdout:\n{json}\nstderr:\n{stderr}")
            });
        let caller_header = after_caller
            .split_once("\"file\":")
            .map(|(h, _)| h)
            .unwrap_or(after_caller);
        assert!(
            !caller_header.contains("\"status\":\"proved\""),
            "downstream caller ({mode}) must NOT assume broken upstream callee or cache as proved:\n{json}"
        );
    }

    // 7. Workstream 5 ghost-ctx omission in contracts + recursive enum type cycle guard.
    let ghost = Scratch::new("ws5-ghost-ctx-and-rec-type");
    ghost.write("cmd/app/BUILD.buri", "binary {}\n");
    ghost.write(
        "cmd/app/main.buri",
        r#"from "node" import { NodeHost };
from "platform/effect" import { Allocator };

enum Tree {
    Leaf,
    Node([Tree]),
}

fn treeDepth(t: Tree): Int {
    match (t) {
        .Leaf => 0,
        .Node(_) => 1,
    }
}

fn allocCopy<C: Allocator>(ctx: C, xs: [Int]): [Int]
    ensures (return.length() == xs.length())
{
    xs
}

export fn checkGhost<C: Allocator>(ctx: C, xs: [Int]): [Int]
    requires (allocCopy(xs).length() == xs.length())
    ensures (allocCopy(return).length() == xs.length())
{
    let _ = treeDepth(.Leaf);
    xs
}

export fn main(host: NodeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc };
    let _ = checkGhost(ctx, [1, 2]);
    .Ok(())
}
"#,
    );
    assert!(
        ghost.buri(&["build", "//cmd/app"]).status.success(),
        "building binary with ghost-ctx ensures must succeed"
    );

    // Reject omitting concrete (non-type-param) Ctx or non-Ctx effect-carrying param in contract.
    let bad_ghost = Scratch::new("ws5-bad-ghost-ctx");
    bad_ghost.write("cmd/app/BUILD.buri", "binary {}\n");
    bad_ghost.write(
        "cmd/app/main.buri",
        r#"from "node" import { NodeHost };
fn badConcrete(ctx: NodeHost, x: Int): Int { x }
export fn useBadConcrete(x: Int): Int ensures (badConcrete(x) == x) { x }
export fn main(_host: NodeHost): Result<(), Str> { .Ok(()) }
"#,
    );
    assert!(!bad_ghost.buri(&["verify", "//cmd/app"]).status.success());

    let bad_eff = Scratch::new("ws5-bad-eff-param");
    bad_eff.write("lib/m/BUILD.buri", "library { sources: [] }\n");
    bad_eff.write(
        "lib/m/lib.buri",
        r#"from "platform/effect" import { Allocator };
fn badEff<C: Allocator>(ctx: C, c2: C, x: Int): Int { x }
export fn useBadEff<C: Allocator>(ctx: C, x: Int): Int ensures (badEff(ctx, x) == x) { x }
"#,
    );
    assert!(!bad_eff.buri(&["verify", "//lib/m"]).status.success());

    // Calling an unmeasured recursive callee (defined after caller so cycle analysis
    // blocks assumption before untrusted_callees) must not assume its ensures clause.
    let unmeas = Scratch::new("ws5-unmeasured-callee");
    unmeas.write("lib/m/BUILD.buri", "library { sources: [] }\n");
    unmeas.write(
        "lib/m/lib.buri",
        r#"export fn caller(x: Int): Int ensures (return > 0) { loopForever(x) }
fn loopForever(x: Int): Int ensures (return > 0) { loopForever(x) }
"#,
    );
    assert!(!unmeas.buri(&["verify", "//lib/m"]).status.success());

    // 8. Workstream 4 verification budget enforcement: exceeding BURI_VERIFY_MAX_STEPS
    //    must terminate promptly, fail closed, and emit an explicit Unknown verdict with active span.
    let budget = Scratch::new("ws4-budget-exceeded");
    budget.write("lib/m/BUILD.buri", "library { sources: [] }\n");
    budget.write(
        "lib/m/lib.buri",
        r#"export fn inc(x: Int): Int
    requires (x >= 0 && x < 100)
    ensures (return == x + 1)
{
    let a = x + 1;
    let b = a - 1;
    b + 1
}
"#,
    );
    let budget_out = Command::new(env!("CARGO_BIN_EXE_buri"))
        .args(["verify", "--force", "--json", "//lib/m"])
        .current_dir(&budget.root)
        .env("BURI_VERIFY_MAX_STEPS", "3")
        .output()
        .expect("spawn buri with budget");
    assert!(
        !budget_out.status.success(),
        "exceeding verification step budget must fail closed"
    );
    let budget_json = String::from_utf8_lossy(&budget_out.stdout);
    assert!(
        budget_json.contains("verification budget exceeded while verifying `inc`")
            && budget_json.contains("\"status\":\"unknown\""),
        "expected explicit Unknown budget-exceeded verdict in JSON, got:\n{budget_json}"
    );
}

#[test]
fn native_and_js_backends_agree_on_replay_conformance_suite() {
    // Cross-backend differential conformance:
    // - fresh list inserted into Map (`map.putAt` COW sharing) then mutated afterward,
    // - retained list aliasing with `push`, `concat`, and `sort`,
    // - narrow signed int (`I8`/`I32`) `-0` -> `toF64()`,
    // - SPEC 7.2 float equality (`NaN == NaN` and `-0.0 == +0.0`),
    // - record updates,
    // - canonical `Decimal` `Equal`, `Hash`, and `Ordered` (including negative scale).
    let replay_body = r#"from "core/decimal" import * as decimal;
from "core/decimal" import { Decimal };
from "core/io" import * as io;
from "core/map" import * as map;
from "core/order" import { Order };
from "platform/effect" import { Allocator, Stdout };

struct Rec {
    x: Int,
    y: Int,
}

struct Membership {
    voters: [Int],
}

struct LogState {
    mem: Membership,
}

fn logMembers(l: LogState): Membership {
    l.mem
}

struct OuterHolder {
    inner: Membership,
}

struct ResHolder {
    res: Result<[Int], [Int]>,
}

struct DeepInner {
    res: Result<Membership, Int>,
}

struct DeepOuter {
    inner: DeepInner,
}

fn unwrapOkAndPush<C: Allocator>(ctx: C, r: Result<[Int], [Int]>): Result<[Int], [Int]> {
    let xs = r?;
    .Ok(xs.push(ctx, 99))
}

fn borrowErrAndReturn(h: ResHolder): Result<Int, [Int]> {
    .Ok(h.res?.length())
}

fn borrowAtErrAndReturn(xs: [Result<Int, [Int]>]): Result<Int, [Int]> {
    .Ok(xs.at(0)? + 1)
}

fn unwrapDeepResPush<C: Allocator>(ctx: C, o: DeepOuter): Result<[Int], Int> {
    .Ok(o.inner.res?.voters.push(ctx, 77))
}

fn unwrapNestedListPush<C: Allocator>(ctx: C, xss: [[Membership]]): Option<[Int]> {
    .Some(xss[0]?[0]?.voters.push(ctx, 88))
}

export fn runReplay<C: Allocator + Stdout>(ctx: C): Result<(), Str> {
    // 1. Fresh list stored into Map (`map.putAt`) then mutated via `push`:
    //    Map's stored copy MUST stay untouched.
    let fresh = [10, 20];
    let m1 = map.empty<Str, [Int]>().insert(ctx, "k", fresh);
    let mutated = fresh.push(ctx, 30);
    let stored_len = match (m1.get("k")) { .Some(xs) => xs.length(), .None => -1 };

    // 2. Retained list alias with push, concat, and sort.
    let base = [3, 1, 2];
    let joined = base.concat(ctx, [4]);
    let sorted = base.sort(ctx);
    let alias_ok = base.at(0) == 3 && joined.length() == 4 && sorted.at(0) == 1 && mutated.length() == 3;

    // 3. Narrow signed I8 / I32 `-0` -> `toF64()` must normalize to `+0.0`.
    let z32: I32 = 0;
    let nz32: I32 = -z32;
    let z8: I8 = 0;
    let nz8: I8 = -z8;
    let i32_pos = (1.0 / nz32.toF64()) > 0.0;
    let i8_pos = (1.0 / nz8.toF64()) > 0.0;

    // 4. SPEC 7.2 float equality: NaN == NaN and -0.0 == +0.0.
    let nan = 0.0 / 0.0;
    let nan_eq = nan == nan;
    let zero_eq = (-0.0) == 0.0;

    // 5. Record update + canonical Decimal Equal, Hash, and Ordered (including negative scale).
    let r1 = Rec { x: 1, y: 2 };
    let r2 = Rec { ..r1, x: 9 };
    let rec_ok = r1.x == 1 && r2.x == 9 && r2.y == 2;
    let d1 = Decimal { units: 10, scale: 1 };
    let d2 = Decimal { units: 100, scale: 2 };
    let d3 = decimal.of(10, 1);
    let dneg = Decimal { units: 1, scale: -1 };
    let dzero = Decimal { units: 1, scale: 0 };
    let dec_ok = (d1 == d2)
        && (d2 == d3)
        && (d1.hash() == d2.hash())
        && (dneg == dzero)
        && (dneg.compare(dzero) == Order.Equal);

    // 6. WS1 shallow-sharing COW regression suite:
    //    6a. Projection off a shared method/function return AND branch temporary with
    //        all 3 Raft rejoin variants (`push`, `concat`, `[id].concat`).
    let l1 = LogState { mem: Membership { voters: [1, 2] } };
    let v_push = logMembers(l1).voters.push(ctx, 3);
    let v_concat = logMembers(l1).voters.concat(ctx, [4]);
    let v_fresh = [5].concat(ctx, logMembers(l1).voters);
    let v_branch = (if (l1.mem.voters.length() > 0) { l1.mem } else { Membership { voters: [] } }).voters.push(ctx, 6);
    let cow_call = l1.mem.voters.length() == 2
        && v_push.length() == 3
        && v_concat.length() == 3
        && v_fresh.length() == 3
        && v_branch.length() == 3;

    //    6b. Multi-level projection through intermediate `$shared` holders (including `?` and `xs[0]?[0]?`).
    let shared_inner = Membership { voters: [10, 20] };
    let outer = OuterHolder { inner: shared_inner };
    let outer_mut = outer.inner.voters.push(ctx, 30);
    let deep_inner = DeepInner { res: .Ok(Membership { voters: [10, 20] }) };
    let deep_outer = DeepOuter { inner: deep_inner };
    let deep_mut_len = match (unwrapDeepResPush(ctx, deep_outer)) {
        .Ok(xs) => xs.length(),
        .Err(_) => -1,
    };
    let deep_untouched = match (deep_inner.res) {
        .Ok(m) => m.voters.length() == 2 && deep_mut_len == 3,
        .Err(_) => false,
    };
    let inner_row = [Membership { voters: [4, 5] }];
    let nested_mut_len = match (unwrapNestedListPush(ctx, [inner_row])) {
        .Some(xs) => xs.length(),
        .None => -1,
    };
    let nested_untouched = inner_row.at(0).voters.length() == 2 && nested_mut_len == 3;
    let cow_chain = shared_inner.voters.length() == 2
        && outer_mut.length() == 3
        && deep_untouched
        && nested_untouched;

    //    6c. Borrowed `list.at(0)` and `list.get(0)` projection (plus `xs.at(0)?` borrowed Err escape).
    let list_mems = [Membership { voters: [7, 8] }];
    let at_mut = list_mems.at(0).voters.push(ctx, 9);
    let get_mut = match (list_mems.get(0)) {
        .Some(m) => m.voters.push(ctx, 10),
        .None => [],
    };
    let at_err_list: [Result<Int, [Int]>] = [.Err([21, 22])];
    let at_err_mut_len = match (borrowAtErrAndReturn(at_err_list)) {
        .Ok(_) => -1,
        .Err(e) => e.push(ctx, 23).length(),
    };
    let at_err_untouched = match (at_err_list.at(0)) {
        .Ok(_) => false,
        .Err(e) => e.length() == 2 && at_err_mut_len == 3,
    };
    let cow_lent = list_mems.at(0).voters.length() == 2
        && at_mut.length() == 3
        && get_mut.length() == 3
        && at_err_untouched;

    //    6d. `?` (`Try`) on a shared `Result::Ok([Int])` and borrowed `Result::Err([Int])`.
    let shared_ok: Result<[Int], [Int]> = .Ok([1, 2]);
    let ok_mut_len = match (unwrapOkAndPush(ctx, shared_ok)) {
        .Ok(xs) => xs.length(),
        .Err(_) => -1,
    };
    let ok_untouched = match (shared_ok) {
        .Ok(xs) => xs.length() == 2 && ok_mut_len == 3,
        .Err(_) => false,
    };
    let err_holder = ResHolder { res: .Err([11, 12]) };
    let err_mut_len = match (borrowErrAndReturn(err_holder)) {
        .Ok(_) => -1,
        .Err(e) => e.push(ctx, 13).length(),
    };
    let err_untouched = match (err_holder.res) {
        .Ok(_) => false,
        .Err(e) => e.length() == 2 && err_mut_len == 3,
    };
    let cow_try = ok_untouched && err_untouched;

    let line = "stored=${stored_len} alias=${alias_ok} i32=${i32_pos} i8=${i8_pos} nan=${nan_eq} z=${zero_eq} rec=${rec_ok} dec=${dec_ok} cow=${cow_call},${cow_chain},${cow_lent},${cow_try}";
    let _ = io.println(ctx, line).ignore();
    .Ok(())
}
"#;

    let s = Scratch::new("ws6-backend-conformance");
    s.write(
        "lib/replay/BUILD.buri",
        "library {\n    sources: []\n    visibility: [\"//cmd/js_app\", \"//cmd/native_app\"]\n}\n",
    );
    s.write("lib/replay/lib.buri", replay_body);
    s.write(
        "cmd/js_app/BUILD.buri",
        "binary {\n    dependencies: [\"//lib/replay\"]\n}\n",
    );
    s.write(
        "cmd/js_app/main.buri",
        r#"from "//lib/replay" import { runReplay };
from "node" import { NodeHost };
from "platform/effect" import { Allocator, Stdout };
export fn main(host: NodeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
    runReplay(ctx)
}
"#,
    );
    s.write(
        "cmd/native_app/BUILD.buri",
        "binary {\n    outputs: [{ platform: \"native\" }]\n    dependencies: [\"//lib/replay\"]\n}\n",
    );
    s.write(
        "cmd/native_app/main.buri",
        r#"from "//lib/replay" import { runReplay };
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout };
export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
    runReplay(ctx)
}
"#,
    );

    let expected = "stored=2 alias=true i32=true i8=true nan=true z=true rec=true dec=true cow=true,true,true,true";

    // Always verify JS target builds cleanly.
    let js_build = s.buri(&["build", "//cmd/js_app"]);
    assert!(
        js_build.status.success(),
        "JS build failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&js_build.stdout),
        String::from_utf8_lossy(&js_build.stderr),
    );

    // Run JS target whenever a JS runtime (`bun`/`node`/`BURI_JS`) is available.
    let js_run = s.buri(&["run", "//cmd/js_app"]);
    let js_stderr = String::from_utf8_lossy(&js_run.stderr);
    let js_stdout = match js_run.status.success() {
        true => {
            let out = String::from_utf8_lossy(&js_run.stdout).trim().to_string();
            assert_eq!(out, expected, "JS replay conformance mismatch: {out}");
            Some(out)
        }
        false if js_stderr.contains("needs a JavaScript runtime") => None,
        false => panic!("JS replay conformance failed:\nstderr:\n{js_stderr}"),
    };

    // Build and run native target directly and assert exact agreement.
    let nat_run = s.buri(&["run", "//cmd/native_app"]);
    assert!(
        nat_run.status.success(),
        "native replay conformance failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&nat_run.stdout),
        String::from_utf8_lossy(&nat_run.stderr),
    );
    let nat_stdout = String::from_utf8_lossy(&nat_run.stdout).trim().to_string();
    assert_eq!(
        nat_stdout, expected,
        "native replay conformance mismatch: {nat_stdout}"
    );
    if let Some(js_out) = js_stdout {
        assert_eq!(
            nat_stdout, js_out,
            "native and JS backends diverged on replay conformance!"
        );
    }
}
