//! A function called with a capturing lambda from more than one place, natively, on
//! every native backend built in: what it answers, and what a call costs,
//! counted rather than timed.

use crate::collection_costs::per_op;

/// `main` takes the mode and a count. `update` sets two fields of a list of
/// records a step, each through `list.updateAt` with a lambda that captures,
/// and prints the field it set last at the first record.
const HANDED: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Entry { key: Int, next: Int }

fn setNext<C: Allocator>(ctx: C, entries: [Entry], e: Int, next: Int): [Entry] {
  entries.updateAt(ctx, e, fn(x) => Entry { ..x, next: next })
}

fn setKey<C: Allocator>(ctx: C, entries: [Entry], e: Int, key: Int): [Entry] {
  entries.updateAt(ctx, e, fn(x) => Entry { ..x, key: key })
}

fn steps<C: Allocator>(ctx: C, entries: [Entry], i: Int, n: Int): [Entry] {
  if (i >= n) { entries } else { steps(ctx, setKey(ctx, setNext(ctx, entries, i % 8, i), (i + 3) % 8, i), i + 1, n) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let n = args.get(1).andThen(fn(s) => s.toInt()).withDefault(0);
  let start = list.range(ctx, 0, 8).map(ctx, fn(k) => Entry { key: k, next: 0 });
  let answer = match (args.first()) {
    .Some("update") => str.format(ctx, "${steps(ctx, start, 0, n).getOr(0, Entry { key: 0, next: 0 }).next}"),
    _ => "0",
  };
  io.println(ctx, answer).mapErr(fn(_e) => "stdout")
}
"#;

/// **A function called with a lambda builds no closure for it.** Called with
/// a lambda that captures as an argument, a small function is copied in at
/// that call, wherever else it is called. The lambda is then called directly,
/// so its captures aren't allocated, and the release backend sees its body
/// where it is used. Before, `updateAt`, called from two places, was
/// copied in nowhere, and each call allocated the lambda's captures and called
/// it through a pointer.
///
/// In instructions a step, the release backend went from 285 to 35 and the
/// copy-and-patch backend from 549 to 170. Each bound sits about halfway.
/// The steps allocate nothing on either backend.
#[test]
fn a_function_called_with_a_lambda_builds_no_closure() {
    const STEPS: u64 = 200_000;
    let steps = STEPS.to_string();
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let bound = if backend == "llvm" { 160 } else { 360 };
        let binary = build("handed-lambdas", HANDED);
        let want = format!("{}\n", (STEPS - 1) / 8 * 8);
        let (n, blocks) = per_op(backend, &binary, "update", &[&steps], STEPS, &want);
        eprintln!("{backend}, update: {n:?} instructions a step, {blocks} blocks");
        if blocks > 0 {
            failures.push(format!("{backend} update: {blocks} blocks, not 0"));
        }
        if let Some(n) = n.filter(|&n| n > bound) {
            failures.push(format!(
                "{backend} update: {n} instructions a step, over {bound}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
