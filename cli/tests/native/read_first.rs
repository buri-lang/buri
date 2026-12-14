//! A list read in a call's later argument after an earlier argument handed
//! the list on, as a bytecode machine's stack does, natively, on every native
//! backend built in: what each way of writing it answers, and what a step
//! costs, counted rather than timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// Prints one line of answers. Each is a list handed on in one argument and
/// read in a later one: through `top` and `pop`, through `take` and `push`,
/// read twice, read through `first` and `get`, and read by a function that
/// prints, which stays where it was. The calls that print show the order.
const ANSWERS: &str = r#"
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout };

fn top(stack: [Int]): Int { stack.last().withDefault(0) }
fn pop<C: Allocator>(ctx: C, stack: [Int]): [Int] { stack.removeAt(ctx, stack.length() - 1) }
fn said<C: Stdout>(ctx: C, xs: [Int]): [Int] { let _ = io.println(ctx, "handed").ignore(); xs }
fn told<C: Stdout>(ctx: C, xs: [Int]): Int { let _ = io.println(ctx, "read").ignore(); top(xs) }
fn shown<C: Allocator>(ctx: C, xs: [Int]): Str { str.format(ctx, "${xs}") }

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let a = list.range(ctx, 1, 6);
  let b = list.range(ctx, 1, 6);
  let c = list.range(ctx, 1, 6);
  let d = list.range(ctx, 1, 6);
  let e = list.range(ctx, 1, 6);
  let stored = pop(ctx, a).replaceAt(ctx, 0, top(a));
  let returned = b.take(ctx, 2).push(ctx, top(b));
  let twice = pop(ctx, c).push(ctx, top(c) + c.length());
  let ends = pop(ctx, d).replaceAt(ctx, 1, d.first().withDefault(0) + d.get(3).withDefault(0));
  let printed = said(ctx, pop(ctx, e)).push(ctx, told(ctx, e));
  let answers = [shown(ctx, stored), shown(ctx, returned), shown(ctx, twice), shown(ctx, ends),
    shown(ctx, printed), shown(ctx, a), shown(ctx, e)].join(ctx, " ");
  io.println(ctx, answers).mapErr(fn(_e) => "stdout")
}
"#;

/// **A list read after it was handed on answers what it held.** The read runs
/// first now, and the list it reads is the one the program named, not the
/// one the earlier argument made. A read through a function that prints
/// stays in its place. Under the heap check.
#[test]
fn a_list_read_after_it_was_handed_on_answers_what_it_held() {
    let want = "handed\nread\n[5, 2, 3, 4] [1, 2, 5] [1, 2, 3, 4, 10] [1, 5, 3, 4] \
                [1, 2, 3, 4, 5] [1, 2, 3, 4, 5] [1, 2, 3, 4, 5]\n";
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("read-first", ANSWERS);
        let ran = ran_command(heap_checked(&mut std::process::Command::new(&binary)));
        assert_eq!(ran.status, 0, "{backend}: {}", ran.stderr);
        assert_eq!(ran.stdout, want, "{backend}");
    }
}

/// A test source for `buri test`: each case hands `s` on through `pop` and
/// reads it in a later argument, inside an `if`, a match with a guard or an
/// addition, where some part acts or could overflow.
const BRANCHES: &str = r#"from "core/list" import * as list;
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };

fn top(stack: [Int]): Int { stack.last().withDefault(0) }
fn pop<C: Allocator>(ctx: C, stack: [Int]): [Int] { stack.removeAt(ctx, stack.length() - 1) }

test "reads in branches" {
    let ctx = context { Allocator: alloc() };
    let s = list.range(ctx, 1, 6);
    assert.equal(pop(ctx, s).push(ctx, if (s.length() > 2) { top(s) } else { 0 }), [1, 2, 3, 4, 5]);
    assert.equal(pop(ctx, s).push(ctx, if (s.length() > 2) { s.push(ctx, 9).length() } else { 0 }), [1, 2, 3, 4, 6]);
    assert.equal(pop(ctx, s).push(ctx, match (s.push(ctx, 7).last()) { .Some(x) => x + top(s), .None => 0 }), [1, 2, 3, 4, 12]);
    assert.equal(pop(ctx, s).push(ctx, match (s.last()) { .Some(x) if (s.push(ctx, x).length() > 5) => x, _ => 0 }), [1, 2, 3, 4, 5]);
    assert.equal(pop(ctx, s).push(ctx, s.length() + 5000000000), [1, 2, 3, 4, 5000000005]);
    assert.equal(s, [1, 2, 3, 4, 5]);
}
"#;

/// **A read inside a branch or a match answers what the list held**, whether
/// it moves or, because some part of it acts or could overflow, stays. Under
/// `buri test`, on JavaScript and every native backend, under the heap check.
#[test]
fn a_read_inside_a_branch_answers_what_the_list_held() {
    crate::match_moves::passes_with("read-first-branches", "", BRANCHES, 1);
}

/// `main` takes the mode and a count `n`. `stack` runs `n` steps of a
/// bytecode machine's stores and returns on a stack of 256 numbers: each step
/// pushes the step's number, stores the top at its index with
/// `pop(stack).replaceAt(i, top(stack))`, and returns with
/// `stack.take(255).push(top(stack))`. It prints the number at the last
/// step's index.
const STEPS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn top(stack: [Int]): Int { stack.last().withDefault(0) }
fn pop<C: Allocator>(ctx: C, stack: [Int]): [Int] { stack.removeAt(ctx, stack.length() - 1) }

fn steps<C: Allocator>(ctx: C, stack: [Int], i: Int, n: Int): [Int] {
  if (i >= n) {
    stack
  } else {
    let pushed = stack.push(ctx, i);
    let stored = pop(ctx, pushed).replaceAt(ctx, i % 256, top(pushed));
    steps(ctx, stored.take(ctx, 255).push(ctx, top(stored)), i + 1, n)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let n = args.get(1).andThen(fn(s) => s.toInt()).withDefault(0);
  let start = list.range(ctx, 0, 256);
  let answer = match (args.first()) {
    .Some("stack") => steps(ctx, start, 0, n).get((n - 1) % 256).withDefault(-1),
    _ => 0,
  };
  io.println(ctx, str.format(ctx, "${answer}")).mapErr(fn(_e) => "stdout")
}
"#;

/// **A stack read after it was handed on isn't copied.** Each read ran after
/// the call that took the list, so that call found the list shared and copied
/// all 256 numbers, twice a step.
///
/// In instructions a step, the release backend went from 2,229 to 169 and the
/// copy-and-patch backend from 2,375 to 376. Each step allocated three blocks,
/// and all of them now allocate one, when the first push outgrows the list.
/// One copy coming back costs about 1,000 a step, so the bounds, 600 and 800,
/// catch either read losing its place.
#[test]
fn a_stack_read_after_it_was_handed_on_is_not_copied() {
    const STEPS_RUN: u64 = 100_000;
    let steps = STEPS_RUN.to_string();
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let bound = if backend == "llvm" { 600 } else { 800 };
        let binary = build("read-first-steps", STEPS);
        let want = format!("{}\n", STEPS_RUN - 1);
        let (n, blocks) = per_op(backend, &binary, "stack", &[&steps], STEPS_RUN, &want);
        eprintln!("{backend}, stack: {n:?} instructions a step, {blocks} blocks");
        if blocks > 1 {
            failures.push(format!("{backend} stack: {blocks} blocks, over 1"));
        }
        if let Some(n) = n.filter(|&n| n > bound) {
            failures.push(format!(
                "{backend} stack: {n} instructions a step, over {bound}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
