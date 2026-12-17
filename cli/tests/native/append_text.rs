//! Appending to a string, natively, on every native backend built in: the
//! text a loop builds, and what one append costs, counted rather than timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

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
/// and the bounds sit halfway. Since the append no longer calls the runtime
/// to drop an index of the block's characters before any is kept, llvm's
/// is 25.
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

/// `main` takes the mode and a count `n`. `pieces` is the first 0 to 20
/// letters of the alphabet, cut at run time so no length is a constant.
/// `joined` appends each piece and a `|` to the empty string and prints it;
/// `append` appends piece `i % 21` for each `i` below `n` and prints the
/// length.
const PIECES: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn append<C: Allocator>(ctx: C, pieces: [Str], i: Int, n: Int, acc: Str): Str {
  if (i >= n) { acc } else { append(ctx, pieces, i + 1, n, acc.concat(ctx, pieces.getOr(i % 21, ""))) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let n = args.get(1).andThen(fn(s) => s.toInt()).withDefault(0);
  let letters = "abcdefghijklmnopqrstuvwxyz";
  let pieces = list.range(ctx, 0, 21).mapCtx(ctx, fn(_c, k) => letters.slice(0, k));
  let answer = match (args.first()) {
    .Some("joined") => pieces.foldCtx(ctx, fn(c, acc: Str, p) => acc.concat(c, p).concat(c, "|"), ""),
    .Some("append") => str.format(ctx, "${append(ctx, pieces, 0, n, "").length()}"),
    _ => "0",
  };
  io.println(ctx, answer).mapErr(fn(_e) => "stdout")
}
"#;

/// **An append of a few bytes copies them in line, and right at every
/// length.** Up to 16 bytes, the release backend copies with two loads and
/// two stores, of 8, 4 or 1 bytes, rather than calling `memmove`. Every
/// length from 0 to 20 is joined once and checked, under the heap check. An
/// append of piece `i % 21` cost 96 instructions on the release backend
/// calling `memmove`, and 89.6 after. That left the bound 0.4 above the count,
/// and the kernel's work on the pages the string grows into, which the count
/// includes, once read 90. The append called the runtime to drop any index of
/// the block's characters, too, and now calls it only once the runtime has
/// kept one: 82.4, which puts the bound about halfway.
#[test]
fn an_append_of_a_few_bytes_copies_them_in_line() {
    const STEPS: u64 = 210_000;
    const BOUND: u64 = 89;
    let letters = "abcdefghijklmnopqrstu";
    let joined: String = (0..21).map(|k| format!("{}|", &letters[..k])).collect();
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("append-pieces", PIECES);
        let ran = ran_command(heap_checked(
            std::process::Command::new(&binary).args(["joined", "0"]),
        ));
        assert_eq!(ran.status, 0, "{backend}: {}", ran.stderr);
        assert_eq!(ran.stdout, format!("{joined}\n"), "{backend}");
        let want = format!("{}\n", STEPS / 21 * 210);
        let (cost, _) = per_op(
            backend,
            &binary,
            "append",
            &[&STEPS.to_string()],
            STEPS,
            &want,
        );
        eprintln!("{backend}: {cost:?} instructions an append of a piece");
        if let Some(cost) = cost.filter(|&c| backend == "llvm" && c > BOUND) {
            failures.push(format!(
                "{backend}: {cost} instructions an append of a piece, above {BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
