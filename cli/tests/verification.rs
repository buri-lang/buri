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
    // 1) Violated `requires` traps in dev build (native)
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

    // 2) Violated struct `invariant` traps in dev build (native)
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

    // 3) Out-of-bounds `list.at` traps in dev build (native)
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
    // Unverified program must fail `buri build --release`.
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

    // Verified program succeeds under `buri build --release --output=node` and runs.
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
}
