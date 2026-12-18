//! Loops that push onto a stack and pop it again, natively, on every native
//! backend built in: what they answer, and what a push or a pop costs,
//! counted rather than timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// `main` takes a mode and `k`, and runs `k` steps of it:
///
/// - `ints` pushes twice and pops once, over and over, on a stack of `Int`;
/// - `strs` does the same on a stack of `Str`;
/// - `read` pushes, then reads the stack it pushed onto, and starts over
///   when that stack grows past 40;
/// - `peek` does the same on a stack of `Str`, reading its last element;
/// - `burst` pushes three onto a stack of two and pops all three, six steps
///   at a time.
const PROGRAM: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn ints<C: Allocator>(ctx: C, i: Int, k: Int, xs: [Int], acc: Int): Int {
    if (i == k) {
        (acc * 7 + xs.getOr(0, 0) * 3 + xs.length()) % 1000000007
    } else {
        let n = xs.length();
        if (i % 3 == 2) {
            let top = xs.getOr(n - 1, 0);
            ints(ctx, i + 1, k, xs.removeAt(ctx, n - 1), (acc * 31 + top) % 1000000007)
        } else {
            ints(ctx, i + 1, k, xs.push(ctx, i % 1000), acc)
        }
    }
}

fn strs<C: Allocator>(ctx: C, i: Int, k: Int, xs: [Str], acc: Int): Int {
    if (i == k) {
        (acc * 7 + xs.length()) % 1000000007
    } else {
        let n = xs.length();
        if (i % 3 == 2) {
            let top = xs.getOr(n - 1, "").length();
            strs(ctx, i + 1, k, xs.removeAt(ctx, n - 1), (acc * 31 + top) % 1000000007)
        } else {
            strs(ctx, i + 1, k, xs.push(ctx, if (i % 2 == 0) { "ab" } else { "cde" }), acc)
        }
    }
}

fn read<C: Allocator>(ctx: C, i: Int, k: Int, xs: [Int], acc: Int): Int {
    if (i == k) {
        (acc * 7 + xs.length()) % 1000000007
    } else {
        let ys = xs.push(ctx, i % 1000);
        let n = xs.length();
        if (n > 40) {
            read(ctx, i + 1, k, [], (acc * 31 + n + ys.length()) % 1000000007)
        } else {
            read(ctx, i + 1, k, ys, (acc + n + xs.getOr(n - 1, 0)) % 1000000007)
        }
    }
}

fn peek<C: Allocator>(ctx: C, i: Int, k: Int, xs: [Str], acc: Int): Int {
    if (i == k) {
        (acc * 7 + xs.length()) % 1000000007
    } else {
        let ys = xs.push(ctx, if (i % 2 == 0) { "ab" } else { "cde" });
        let top = xs.getOr(xs.length() - 1, "").length();
        if (ys.length() > 40) {
            peek(ctx, i + 1, k, [], (acc * 31 + top) % 1000000007)
        } else {
            peek(ctx, i + 1, k, ys, (acc + top) % 1000000007)
        }
    }
}

fn burst<C: Allocator>(ctx: C, i: Int, k: Int, xs: [Int], acc: Int): Int {
    if (i >= k) {
        (acc * 7 + xs.length()) % 1000000007
    } else {
        let ys = xs.push(ctx, i).push(ctx, acc).push(ctx, i + acc);
        let n = ys.length();
        let top = ys.getOr(n - 1, 0) + ys.getOr(n - 3, 0);
        let zs = ys.removeAt(ctx, n - 1).removeAt(ctx, n - 2).removeAt(ctx, n - 3);
        burst(ctx, i + 6, k, zs, (acc + top) % 1000003)
    }
}

fn argAt(args: [Str], at: Int): Int { args.get(at).andThen(fn(s) => s.toInt()).withDefault(0) }

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
    let args = env.arguments(ctx);
    let mode = args.first().withDefault("none");
    let k = argAt(args, 1);
    let answer = match (mode) {
        "ints" => ints(ctx, 0, k, [], 0),
        "strs" => strs(ctx, 0, k, [], 0),
        "read" => read(ctx, 0, k, [], 0),
        "peek" => peek(ctx, 0, k, [], 0),
        "burst" => burst(ctx, 0, k, [1, 2], 0),
        _ => 0,
    };
    io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

const MOD: i64 = 1_000_000_007;

/// [`PROGRAM`]'s `ints` and `strs`, with `pushed` the element step `i`
/// pushes and `weight` what a popped element adds.
fn pairs(k: i64, pushed: impl Fn(i64) -> i64, first: bool) -> i64 {
    let (mut xs, mut acc) = (Vec::new(), 0);
    for i in 0..k {
        if i % 3 == 2 {
            acc = (acc * 31 + xs.pop().unwrap_or(0)) % MOD;
        } else {
            xs.push(pushed(i));
        }
    }
    let head = if first {
        xs.first().copied().unwrap_or(0) * 3
    } else {
        0
    };
    (acc * 7 + head + i64::try_from(xs.len()).unwrap()) % MOD
}

/// [`PROGRAM`]'s `read`.
fn read(k: i64) -> i64 {
    let (mut xs, mut acc) = (Vec::new(), 0);
    for i in 0..k {
        let n = i64::try_from(xs.len()).unwrap();
        if n > 40 {
            acc = (acc * 31 + n + n + 1) % MOD;
            xs.clear();
        } else {
            acc = (acc + n + xs.last().copied().unwrap_or(0)) % MOD;
            xs.push(i % 1000);
        }
    }
    (acc * 7 + i64::try_from(xs.len()).unwrap()) % MOD
}

/// [`PROGRAM`]'s `peek`.
fn peek(k: i64) -> i64 {
    let (mut xs, mut acc) = (Vec::new(), 0);
    for i in 0..k {
        let top = xs.last().copied().unwrap_or(0);
        if xs.len() + 1 > 40 {
            acc = (acc * 31 + top) % MOD;
            xs.clear();
        } else {
            acc = (acc + top) % MOD;
            xs.push(if i % 2 == 0 { 2 } else { 3 });
        }
    }
    (acc * 7 + i64::try_from(xs.len()).unwrap()) % MOD
}

/// [`PROGRAM`]'s `burst`.
fn burst(k: i64) -> i64 {
    let mut acc = 0;
    for i in (0..k).step_by(6) {
        acc = (acc + i + acc + i) % 1_000_003;
    }
    (acc * 7 + 2) % MOD
}

/// What [`PROGRAM`] answers for `mode` and `k`.
fn expected(mode: &str, k: i64) -> i64 {
    match mode {
        "ints" => pairs(k, |i| i % 1000, true),
        "strs" => pairs(k, |i| if i % 2 == 0 { 2 } else { 3 }, false),
        "read" => read(k),
        "peek" => peek(k),
        "burst" => burst(k),
        _ => 0,
    }
}

/// Runs every mode and checks what it answers against [`expected`], under
/// the heap check.
fn check(name: &str, binary: &std::path::Path) {
    let mut failures = Vec::new();
    for mode in ["ints", "strs", "read", "peek", "burst"] {
        for k in [0, 1, 2, 3, 5, 7, 13, 50, 101, 1000] {
            let args = [mode.to_string(), k.to_string()];
            let r = ran_command(heap_checked(std::process::Command::new(binary).args(&args)));
            let want = format!("{}\n", expected(mode, k));
            if r.status != 0 || r.stdout != want {
                failures.push(format!(
                    "{name} {args:?}: {:?}, want {want:?}: {}",
                    r.stdout, r.stderr
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// **A stack pushed onto and popped answers as written**, whether it holds
/// numbers or text, and a stack read after a push keeps the elements it had.
#[test]
fn a_pushed_and_popped_stack_answers_as_written() {
    for (backend, build) in crate::e2e::probed_backends() {
        check(backend, &build("stack-bursts", PROGRAM));
    }
}

/// **A pushed and popped stack answers the same in a program `buri build
/// --release` made.**
#[test]
fn a_pushed_and_popped_stack_answers_as_written_when_built_by_the_cli() {
    if crate::e2e::build_modes().iter().all(|(b, _)| *b != "llvm") {
        return;
    }
    let (_dir, binary) =
        crate::shared::buri_built("native-stack-bursts", "cli", PROGRAM, &["--release"]);
    check("cli", &binary);
}

/// **A push writes no count it takes back, and a pop of a number clears no
/// slot**, counted rather than timed.
///
/// In instructions a step of `burst`, on LLVM on arm64: about 12 while
/// each push wrote the stack's count and the drop that followed wrote it
/// back, each pop zeroed the slot it freed, and the rare path of each
/// moved the loop's values out of the registers it uses and back, and
/// about 10 once none did. The bound sits about halfway.
#[test]
fn a_stack_burst_writes_no_count_back() {
    const OPS: i64 = 6_000_000;
    let want = expected("burst", OPS);
    let k = OPS.to_string();
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("stack-burst-costs", PROGRAM);
        let (per, _) = per_op(
            backend,
            &binary,
            "burst",
            &[&k],
            u64::try_from(OPS).unwrap(),
            &format!("{want}\n"),
        );
        eprintln!("{backend}: {per:?} instructions a step");
        let bounded = backend == "llvm" && cfg!(target_arch = "aarch64");
        if let Some(per) = per.filter(|&p| bounded && p > BOUND) {
            failures.push(format!(
                "{backend}: {per} instructions a step, over {BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// [`a_stack_burst_writes_no_count_back`]'s bound.
const BOUND: u64 = 11;
