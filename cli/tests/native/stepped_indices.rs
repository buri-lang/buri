//! A brainfuck interpreter whose index steps past a `list.get`, natively, on
//! every native backend built in: what it answers, and what an operation
//! costs, counted rather than timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// `main` takes a mode and a depth `d`. It compiles a brainfuck program of
/// `d` nested loops of ten trips, each printing its counter when it ends.
/// Mode `run` interprets it from its first operation, as the runtime
/// bench's brainfuck does, and answers a hash of what it printed.
const PROGRAM: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

enum Op {
    Add(Int),
    Move(Int),
    Open(Int),
    Close(Int),
    Out,
}

fn tens<C: Allocator>(ctx: C, src: [U8]): [U8] {
    src.push(ctx, 43).push(ctx, 43).push(ctx, 43).push(ctx, 43).push(ctx, 43)
        .push(ctx, 43).push(ctx, 43).push(ctx, 43).push(ctx, 43).push(ctx, 43)
}

fn opening<C: Allocator>(ctx: C, src: [U8], k: Int): [U8] {
    if (k == 0) { src } else { opening(ctx, tens(ctx, src).push(ctx, 91).push(ctx, 62), k - 1) }
}

fn closing<C: Allocator>(ctx: C, src: [U8], k: Int): [U8] {
    if (k == 0) { src } else { closing(ctx, src.push(ctx, 60).push(ctx, 45).push(ctx, 93).push(ctx, 46), k - 1) }
}

fn source<C: Allocator>(ctx: C, depth: Int): [U8] {
    let inner = tens(ctx, opening(ctx, [], depth)).push(ctx, 91).push(ctx, 45).push(ctx, 93);
    closing(ctx, inner, depth)
}

fn append<C: Allocator>(ctx: C, ops: [Op], op: Op): [Op] {
    let last = ops.length() - 1;
    match ((ops.last(), op)) {
        (.Some(.Add(a)), .Add(b)) => ops.replaceAt(ctx, last, Op.Add(a + b)),
        (.Some(.Move(a)), .Move(b)) => ops.replaceAt(ctx, last, Op.Move(a + b)),
        _ => ops.push(ctx, op),
    }
}

fn compile<C: Allocator>(ctx: C, source: [U8], i: Int, ops: [Op], opens: [Int]): [Op] {
    match (source.get(i)) {
        .None => ops,
        .Some(c) => {
            let next = i + 1;
            match (c) {
                43 => compile(ctx, source, next, append(ctx, ops, .Add(1)), opens),
                45 => compile(ctx, source, next, append(ctx, ops, .Add(-1)), opens),
                62 => compile(ctx, source, next, append(ctx, ops, .Move(1)), opens),
                60 => compile(ctx, source, next, append(ctx, ops, .Move(-1)), opens),
                91 => compile(ctx, source, next, ops.push(ctx, .Open(0)), opens.push(ctx, ops.length())),
                93 => {
                    let open = opens.last().withDefault(0);
                    let here = ops.length();
                    let patched = ops.replaceAt(ctx, open, .Open(here)).push(ctx, .Close(open));
                    compile(ctx, source, next, patched, opens.take(ctx, opens.length() - 1))
                },
                46 => compile(ctx, source, next, ops.push(ctx, .Out), opens),
                _ => compile(ctx, source, next, ops, opens),
            }
        },
    }
}

fn run<C: Allocator>(ctx: C, ops: [Op], pc: Int, tape: [U8], ptr: Int, out: [U8]): [U8] {
    match (ops.get(pc)) {
        .None => out,
        .Some(op) => {
            let cell = tape.get(ptr).withDefault(0);
            match (op) {
                .Add(d) => run(ctx, ops, pc + 1, tape.replaceAt(ctx, ptr, (cell.toI64() + d).wrapToU8()), ptr, out),
                .Move(d) => run(ctx, ops, pc + 1, tape, ptr + d, out),
                .Open(close) => run(ctx, ops, if (cell == 0) { close } else { pc } + 1, tape, ptr, out),
                .Close(open) => run(ctx, ops, if (cell != 0) { open } else { pc } + 1, tape, ptr, out),
                .Out => run(ctx, ops, pc + 1, tape, ptr, out.push(ctx, cell)),
            }
        },
    }
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
    let args = env.arguments(ctx);
    let depth = args.get(1).andThen(fn(s) => s.toInt()).withDefault(0);
    let ops = compile(ctx, source(ctx, depth), 0, [], []);
    let answer = match (args.first().withDefault("none")) {
        "run" => run(ctx, ops, 0, list.repeat(ctx, 0, 64), 0, []).fold(fn(h, c) => (h * 31 + c.toI64() + 1) % 1000000007, 0),
        _ => 0,
    };
    io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// One of [`PROGRAM`]'s compiled operations.
#[derive(Clone, Copy)]
enum Op {
    Add(i64),
    Move(i64),
    Open(usize),
    Close(usize),
    Out,
}

/// What [`PROGRAM`] answers in mode `run` at depth `d`, and how many
/// operations it ran.
fn expected(d: usize) -> (i64, u64) {
    let source = format!(
        "{}++++++++++[-]{}",
        "++++++++++[>".repeat(d),
        "<-].".repeat(d)
    );
    let mut ops: Vec<Op> = Vec::new();
    let mut opens: Vec<usize> = Vec::new();
    for c in source.chars() {
        match (c, ops.last_mut()) {
            ('+' | '-', Some(Op::Add(a))) => *a += if c == '+' { 1 } else { -1 },
            ('+' | '-', _) => ops.push(Op::Add(if c == '+' { 1 } else { -1 })),
            ('>' | '<', Some(Op::Move(a))) => *a += if c == '>' { 1 } else { -1 },
            ('>' | '<', _) => ops.push(Op::Move(if c == '>' { 1 } else { -1 })),
            ('[', _) => {
                opens.push(ops.len());
                ops.push(Op::Open(0));
            }
            (']', _) => {
                let open = opens.pop().unwrap();
                ops[open] = Op::Open(ops.len());
                ops.push(Op::Close(open));
            }
            _ => ops.push(Op::Out),
        }
    }
    let (mut tape, mut pc, mut at, mut ran) = ([0u8; 64], 0, 0usize, 0);
    let mut hash: i64 = 0;
    while let Some(&op) = ops.get(pc) {
        ran += 1;
        let cell = tape[at];
        pc = match op {
            Op::Add(d) => {
                tape[at] = (i64::from(cell) + d).rem_euclid(256) as u8;
                pc + 1
            }
            Op::Move(d) => {
                at = at.wrapping_add_signed(d as isize);
                pc + 1
            }
            Op::Open(close) => (if cell == 0 { close } else { pc }) + 1,
            Op::Close(open) => (if cell != 0 { open } else { pc }) + 1,
            Op::Out => {
                hash = (hash * 31 + i64::from(cell) + 1) % 1_000_000_007;
                pc + 1
            }
        };
    }
    (hash, ran)
}

/// Runs a few depths and checks each answer against [`expected`], under the
/// heap check.
fn check(name: &str, binary: &std::path::Path) {
    let mut failures = Vec::new();
    for d in [0, 1, 2, 3] {
        let args = ["run".to_string(), d.to_string()];
        let r = ran_command(heap_checked(std::process::Command::new(binary).args(&args)));
        let want = format!("{}\n", expected(d).0);
        if r.status != 0 || r.stdout != want {
            failures.push(format!(
                "{name} {args:?}: {:?}, want {want:?}: {}",
                r.stdout, r.stderr
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// **An index stepped past its `get` answers as written.**
#[test]
fn stepped_indices_answer_as_written() {
    for (backend, build) in crate::e2e::probed_backends() {
        check(backend, &build("stepped-indices", PROGRAM));
    }
}

/// **An index stepped past its `get` answers the same in a program
/// `buri build --release` made.**
#[test]
fn stepped_indices_answer_as_written_when_built_by_the_cli() {
    if crate::e2e::build_modes().iter().all(|(b, _)| *b != "llvm") {
        return;
    }
    let (_dir, binary) =
        crate::shared::buri_built("native-stepped-indices", "cli", PROGRAM, &["--release"]);
    check("cli", &binary);
}

/// **A step past a `get` checks nothing**, counted rather than timed.
///
/// In instructions a hundred operations, on LLVM on arm64: about 1875
/// while `pc + 1` kept its overflow check, and about 1830 once the `get`'s
/// test said `pc` is below the list's length. The bound sits about halfway.
#[test]
fn a_step_past_a_get_checks_nothing() {
    const DEPTH: usize = 5;
    let (want, ran) = expected(DEPTH);
    let d = DEPTH.to_string();
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("stepped-index-costs", PROGRAM);
        let (per, _) = per_op(
            backend,
            &binary,
            "run",
            &[&d],
            ran / 100,
            &format!("{want}\n"),
        );
        eprintln!("{backend}: {per:?} instructions a hundred operations");
        let bounded = backend == "llvm" && cfg!(target_arch = "aarch64");
        if let Some(per) = per.filter(|&p| bounded && p > BOUND) {
            failures.push(format!(
                "{backend}: {per} instructions a hundred operations, over {BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// [`a_step_past_a_get_checks_nothing`]'s bound.
const BOUND: u64 = 1852;
