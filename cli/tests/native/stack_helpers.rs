//! A loop that runs a stack machine, handing its stack to small functions
//! that pop and combine, natively, on every native backend built in: what it
//! answers, and what an operation costs, counted rather than timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// `run` steps through `k` operations, reading each from `ops` in turn: 1
/// pushes, 2 combines the top two (`combine`, a remove and a replace), 3
/// pops (`pop`, a remove), 4 cuts a stack longer than six to its first two,
/// 5 pops twice, 6 combines twice, and 7 pops, adds up what's left and
/// combines it.
/// `main` takes a mode and `k`:
///
/// - `grow` pushes more than it pops;
/// - `drain` pops and combines on short and empty stacks, so removes and
///   replaces fall outside the list;
/// - `kept` starts from a stack `main` adds up after the run, so the first
///   write must copy it;
/// - `literal` starts from a list literal.
const PROGRAM: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn pop<C: Allocator>(ctx: C, xs: [Int]): [Int] {
    xs.removeAt(ctx, xs.length() - 1)
}

fn combine<C: Allocator>(ctx: C, xs: [Int]): [Int] {
    let n = xs.length();
    let a = xs.getOr(n - 2, 0);
    let b = xs.getOr(n - 1, 0);
    xs.removeAt(ctx, n - 1).replaceAt(ctx, n - 2, (a * 31 + b) % 1000003)
}

fn sum(xs: [Int]): Int { xs.fold(fn(a, x) => a * 31 % 1000003 + x, 0) }

fn run<C: Allocator>(ctx: C, ops: [Int], i: Int, k: Int, xs: [Int], acc: Int): Int {
    if (i == k) {
        (acc * 7 + xs.getOr(0, 0) * 3 + xs.length()) % 1000000007
    } else {
        let n = xs.length();
        match (ops.getOr(i % ops.length(), 0)) {
            1 => run(ctx, ops, i + 1, k, xs.push(ctx, i % 1000), acc),
            2 => run(ctx, ops, i + 1, k, combine(ctx, xs), acc),
            3 => run(ctx, ops, i + 1, k, pop(ctx, xs), (acc * 3 + n) % 1000000007),
            5 => run(ctx, ops, i + 1, k, pop(ctx, pop(ctx, xs)), acc),
            6 => run(ctx, ops, i + 1, k, combine(ctx, combine(ctx, xs)), acc),
            7 => {
                let ys = pop(ctx, xs);
                run(ctx, ops, i + 1, k, combine(ctx, ys), (acc + sum(ys)) % 1000000007)
            },
            4 => {
                if (n > 6) {
                    run(ctx, ops, i + 1, k, xs.take(ctx, 2), acc)
                } else {
                    run(ctx, ops, i + 1, k, xs, acc)
                }
            },
            _ => acc,
        }
    }
}

fn opsOf(mode: Str): [Int] {
    match (mode) {
        "grow" => [1, 1, 1, 2, 3, 4, 1, 1, 1, 6, 5],
        "kept" => [1, 1, 1, 2, 3, 4, 1, 1, 1, 6, 5],
        "literal" => [1, 1, 1, 2, 3, 4, 1, 1, 1, 6, 5],
        "drain" => [1, 3, 3, 2, 2, 4, 1, 5, 6, 1, 1, 7],
        _ => [0],
    }
}

fn argAt(args: [Str], at: Int): Int { args.get(at).andThen(fn(s) => s.toInt()).withDefault(0) }

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
    let args = env.arguments(ctx);
    let mode = args.first().withDefault("none");
    let k = argAt(args, 1);
    let ops = opsOf(mode);
    let answer = match (mode) {
        "kept" => {
            let start = list.range(ctx, 5, 8).mapCtx(ctx, fn(_c, x) => x * 2);
            run(ctx, ops, 0, k, start, 0) * 3 + sum(start)
        },
        "literal" => run(ctx, ops, 0, k, [5, 6, 7], 0),
        _ => run(ctx, ops, 0, k, [], 0),
    };
    io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

fn sum(xs: &[i64]) -> i64 {
    xs.iter().fold(0, |a, x| a * 31 % 1_000_003 + x)
}

/// [`PROGRAM`]'s `combine`.
fn combine(xs: &mut Vec<i64>) {
    let n = xs.len();
    let get = |j: usize| xs.get(j).copied().unwrap_or(0);
    let (a, b) = (
        n.checked_sub(2).map_or(0, get),
        n.checked_sub(1).map_or(0, get),
    );
    xs.pop();
    if n >= 2 {
        xs[n - 2] = (a * 31 + b) % 1_000_003;
    }
}

/// What [`PROGRAM`]'s `run` answers for `ops`, `k` operations and a start.
fn run(ops: &[i64], k: i64, mut xs: Vec<i64>) -> i64 {
    let mut acc = 0;
    for i in 0..k {
        let n = xs.len();
        let at = usize::try_from(i).unwrap() % ops.len();
        match ops[at] {
            1 => xs.push(i % 1000),
            2 => combine(&mut xs),
            5 => {
                xs.pop();
                xs.pop();
            }
            6 => {
                combine(&mut xs);
                combine(&mut xs);
            }
            7 => {
                xs.pop();
                acc = (acc + sum(&xs)) % 1_000_000_007;
                combine(&mut xs);
            }
            3 => {
                xs.pop();
                acc = (acc * 3 + i64::try_from(n).unwrap()) % 1_000_000_007;
            }
            4 => {
                if n > 6 {
                    xs.truncate(2);
                }
            }
            _ => return acc,
        }
    }
    let first = xs.first().copied().unwrap_or(0);
    (acc * 7 + first * 3 + i64::try_from(xs.len()).unwrap()) % 1_000_000_007
}

/// What [`PROGRAM`] answers for `mode` and `k`.
fn expected(mode: &str, k: i64) -> i64 {
    let grow = [1, 1, 1, 2, 3, 4, 1, 1, 1, 6, 5];
    match mode {
        "grow" => run(&grow, k, Vec::new()),
        "kept" => {
            let start = vec![10, 12, 14];
            run(&grow, k, start.clone()) * 3 + sum(&start)
        }
        "literal" => run(&grow, k, vec![5, 6, 7]),
        "drain" => run(&[1, 3, 3, 2, 2, 4, 1, 5, 6, 1, 1, 7], k, Vec::new()),
        _ => 0,
    }
}

/// Runs every mode and checks what it answers against [`expected`], under
/// the heap check.
fn check(name: &str, binary: &std::path::Path) {
    let mut failures = Vec::new();
    for mode in ["grow", "drain", "kept", "literal"] {
        for k in [0, 1, 2, 3, 5, 7, 13, 50, 101] {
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

/// **A stack handed to the functions that pop and combine it answers as
/// written**, on short and empty stacks too, and a stack held elsewhere, or
/// named again after a pop, keeps the elements it had.
#[test]
fn a_stack_machine_answers_as_written() {
    for (backend, build) in crate::e2e::probed_backends() {
        check(backend, &build("stack-helpers", PROGRAM));
    }
}

/// **The stack machine answers the same in a program `buri build --release`
/// made.**
#[test]
fn a_stack_machine_answers_as_written_when_built_by_the_cli() {
    if crate::e2e::build_modes().iter().all(|(b, _)| *b != "llvm") {
        return;
    }
    let (_dir, binary) =
        crate::shared::buri_built("native-stack-helpers", "cli", PROGRAM, &["--release"]);
    check("cli", &binary);
}

/// **A pop or a combine tests no count**, counted rather than timed.
///
/// In instructions an operation, on LLVM on arm64: about 54 while `pop`
/// and `combine` tested the stack's count on every call, and 45 once they
/// took it over and answered it held once. The bound sits about halfway.
#[test]
fn a_stack_operation_tests_no_count() {
    const OPS: i64 = 600_000;
    let want = expected("grow", OPS);
    let k = OPS.to_string();
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("stack-helper-costs", PROGRAM);
        let (per, _) = per_op(
            backend,
            &binary,
            "grow",
            &[&k],
            u64::try_from(OPS).unwrap(),
            &format!("{want}\n"),
        );
        eprintln!("{backend}: {per:?} instructions an operation");
        let bounded = backend == "llvm" && cfg!(target_arch = "aarch64");
        if let Some(per) = per.filter(|&p| bounded && p > BOUND) {
            failures.push(format!(
                "{backend}: {per} instructions an operation, over {BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// [`a_stack_operation_tests_no_count`]'s bound.
const BOUND: u64 = 48;
