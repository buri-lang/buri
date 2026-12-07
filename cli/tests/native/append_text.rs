//! Appending to a string, natively, on every native backend built in: the
//! text a loop builds, and what one append costs, counted rather than timed.

use crate::collection_costs::per_op;

const APPENDS: u64 = 100_000;

/// `mode` "ab" appended [`APPENDS`] times to a string the loop alone holds,
/// then the length, or 0 for "none". `main` takes the mode.
const BUILD: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn build<C: Allocator>(ctx: C, acc: Str, i: Int): Str {
  if (i == 0) { acc } else { build(ctx, acc.concat(ctx, "ab"), i - 1) }
}

fn built<C: Allocator>(ctx: C, n: Int): Str {
  let s = build(ctx, "", n);
  if (s.startsWith("abab") && s.endsWith("ab")) { s } else { "wrong" }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let n = match (env.arguments(ctx).first()) {
    .Some("append") => 100000,
    _ => 0,
  };
  let s = if (n == 0) { "" } else { built(ctx, n) };
  io.println(ctx, "${s.length()}").mapErr(fn(_e) => "stdout")
}
"#;

/// **An append to a string the loop alone holds takes no count.** The join
/// was lent its left side, so it retained the block it grew in place for the
/// answer and the loop released the old name right after: a pair on every
/// step, about a third of an append on the release backend. The join takes
/// that count now: 46 instructions to 29 on llvm and 122 to 108 on stencil,
/// and the bounds sit halfway.
#[test]
fn an_append_to_a_string_the_loop_alone_holds_takes_no_count() {
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("append-text", BUILD);
        let expected = format!("{}\n", APPENDS * 2);
        let (cost, blocks) = per_op(backend, &binary, "append", &[], APPENDS, &expected);
        eprintln!("{backend}: {cost:?} instructions an append, {blocks} blocks");
        // Doubling from the floor: one block for each power of two passed.
        if blocks > 20 {
            failures.push(format!("{backend}: {blocks} blocks for {APPENDS} appends"));
        }
        let bound = match backend {
            "llvm" => 37,
            _ => 115,
        };
        if let Some(cost) = cost.filter(|c| *c > bound) {
            failures.push(format!(
                "{backend}: {cost} instructions an append, above {bound}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
