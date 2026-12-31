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
    ];

    for (label, src) in bad_cases {
        let s = Scratch::new(label);
        s.write("lib/m/BUILD.buri", "library {}\n");
        s.write("lib/m/lib.buri", src);
        let out = s.buri(&["verify", "--force", "//lib/m"]);
        assert_verify_fails(label, &out);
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
}
