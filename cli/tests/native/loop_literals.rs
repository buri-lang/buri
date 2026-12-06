//! Loops that read text literals on every pass, natively, on every native
//! backend built in: what they answer, and what a pass costs, counted rather
//! than timed.

use crate::collection_costs::steps_cost;

/// `main` takes a count `n` and prints `scan`'s answer for it, then, in the
/// `marks` mode, what `marked` makes of the numbers below `n % 50`.
///
/// `scan` is a loop by tail call that asks three questions of each number's
/// text, each with a literal: how many sevens it has, where its first three
/// is, and whether it has a nine. `marked` is a list step whose function
/// adds a literal to each element, and keeps a second literal on a branch
/// only some passes take.
const LITERALS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn scan<C: Allocator>(ctx: C, i: Int, end: Int, total: Int): Int {
  if (i >= end) {
    total
  } else {
    let s = str.fromInt(ctx, i);
    let sevens = s.split(ctx, "7").length() - 1;
    let three = s.indexOf("3").withDefault(-1);
    let nine = if (s.contains("9")) { 1 } else { 0 };
    scan(ctx, i + 1, end, total + sevens + three + nine)
  }
}

fn marked<C: Allocator>(ctx: C, n: Int): Str {
  let xs = list.range(ctx, 0, n).mapCtx(ctx, fn(c, i) => if (i % 3 == 0) {
    str.fromInt(c, i).concat(c, "!")
  } else {
    str.fromInt(c, i).concat(c, "-")
  });
  xs.foldCtx(ctx, fn(c, a: Str, x) => a.concat(c, x), "")
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let n = args.first().andThen(fn(a) => a.toInt()).withDefault(0);
  let text = if (args.get(1).withDefault("") == "marks") {
    str.format(ctx, "${scan(ctx, 0, n, 0)} ${marked(ctx, n % 50)}\n")
  } else {
    str.format(ctx, "${scan(ctx, 0, n, 0)}\n")
  };
  io.print(ctx, text).mapErr(fn(_e) => "stdout")
}
"#;

/// What `scan` answers for `n`, worked out here.
fn scanned(n: u64) -> i64 {
    (0..n)
        .map(|i| {
            let s = i.to_string();
            let sevens = s.matches('7').count() as i64;
            let three = s.find('3').map_or(-1, |at| at as i64);
            let nine = i64::from(s.contains('9'));
            sevens + three + nine
        })
        .sum()
}

/// What `marked` answers for `n`, worked out here.
fn marks(n: u64) -> String {
    (0..n)
        .map(|i| format!("{i}{}", if i % 3 == 0 { "!" } else { "-" }))
        .collect()
}

/// **A loop that reads text literals answers as it did.** Every count up to
/// 60 and one of 100,000, with the list step beside it, under the heap
/// check, so every text is released once.
#[test]
fn a_loop_that_reads_text_literals_answers_right() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("loop-literals-answers", LITERALS);
        for n in (0..=60).chain([100_000]) {
            let ran = crate::shared::ran_command(crate::shared::heap_checked(
                std::process::Command::new(&binary).args([n.to_string(), "marks".into()]),
            ));
            assert_eq!(ran.status, 0, "{backend} {n}: {}", ran.stderr);
            assert_eq!(
                ran.stdout,
                format!("{} {}\n", scanned(n), marks(n % 50)),
                "{backend} {n}"
            );
        }
    }
}

/// The two counts of passes [`PASS_BOUND`] is measured between.
const PASSES: (u64, u64) = (1_000, 101_000);

/// What a pass of `scan` costs on the copy-and-patch backend, in
/// instructions. It measured 653.3 while each pass wrote its three literals,
/// and 632.2 with them written once. The
/// bound is 642.0, about halfway: a hundred thousand passes apart, where runs
/// differ by under a tenth of an instruction a pass.
const PASS_BOUND: f64 = 642.0;

/// **A loop writes the text literals it reads once, before it starts.** The
/// copy-and-patch backend wrote each literal's three words into the frame on
/// every pass.
#[test]
fn a_loop_writes_its_text_literals_once() {
    let (fewer, more) = PASSES;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("loop-literals-passes", LITERALS);
        let n = steps_cost(backend, &binary, PASSES, |n| format!("{}\n", scanned(n)));
        let each = n.map(|n| n as f64 / (more - fewer) as f64);
        eprintln!("{backend}: {each:?} instructions a pass");
        if backend == "stencil" && each.is_some_and(|e| e > PASS_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions a pass, over {PASS_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
