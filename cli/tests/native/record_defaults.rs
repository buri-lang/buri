//! Records of constant fields passed as a default, such as
//! `bodies.getOr(i, ORIGIN)`, natively, on every native backend built in:
//! what programs that take the default answer, and what a read that does not
//! take it costs, counted rather than timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// Prints one line: reads in and past the end of a list of records with
/// fields of five widths, the default taken in a loop, and the default
/// passed on through a function and a closure.
const ANSWERS: &str = r#"
from "core/io" import * as io;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout };

struct Point {
  tag: U8,
  small: I16,
  mid: U32,
  big: Int,
  weight: Float,
  on: Bool,
}

let ORIGIN: Point = Point { tag: 7, small: -3, mid: 40000, big: -5000000000, weight: 2.5, on: true };

fn pick(ps: [Point], i: Int): Point { ps.getOr(i, ORIGIN) }

fn total(ps: [Point], i: Int, n: Int, acc: Float): Float {
  if (i >= n) { acc } else { total(ps, i + 1, n, acc + ps.getOr(i, ORIGIN).weight) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let ps = [Point { tag: 1, small: 2, mid: 3, big: 4, weight: 0.5, on: false }];
  let near = fn(i) => ps.getOr(i, ORIGIN);
  let a = ps.getOr(0, ORIGIN);
  let b = ps.getOr(5, ORIGIN);
  let c = pick(ps, -1);
  let d = near(1);
  let first = str.format(ctx, "${a.tag} ${a.small} ${a.mid} ${a.big} ${a.weight} ${a.on}");
  let second = str.format(ctx, "${b.tag} ${b.small} ${b.mid} ${b.big} ${b.weight} ${b.on}");
  let third = str.format(ctx, "${c.tag} ${c.small} ${c.mid} ${c.big} ${c.weight} ${c.on}");
  let fourth = str.format(ctx, "${d.tag} ${d.small} ${d.mid} ${d.big} ${d.weight} ${d.on}");
  let line = str.format(ctx, "${first} | ${second} | ${third} | ${fourth} | ${total(ps, 0, 4, 0.0)}");
  io.println(ctx, line).mapErr(fn(_e) => "stdout")
}
"#;

/// **Programs that take a record default answer the same on every backend**,
/// under the heap check.
#[test]
fn record_defaults_answer_the_same() {
    let want = "1 2 3 4 0.5 false | 7 -3 40000 -5000000000 2.5 true | \
                7 -3 40000 -5000000000 2.5 true | 7 -3 40000 -5000000000 2.5 true | 8.0\n";
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("record-defaults", ANSWERS);
        let ran = ran_command(heap_checked(&mut std::process::Command::new(&binary)));
        assert_eq!(ran.status, 0, "{backend}: {}", ran.stderr);
        assert_eq!(ran.stdout, want, "{backend}");
    }
}

/// `main` takes a mode and a count `n`. In the `read` mode it counts the `i`
/// below `n` where the `mass` of `bodies.getOr(i % 4, NONE)` is over 2.5,
/// an index never past the end, so the default `NONE`, a record of seven
/// `Float`s, is never taken. In the `none` mode it does nothing.
const READS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Body {
  x: Float,
  y: Float,
  z: Float,
  vx: Float,
  vy: Float,
  vz: Float,
  mass: Float,
}

let NONE: Body = Body { x: 0.0, y: 0.0, z: 0.0, vx: 0.0, vy: 0.0, vz: 0.0, mass: 0.0 };

fn body(m: Float): Body { Body { x: m, y: m, z: m, vx: m, vy: m, vz: m, mass: m } }

fn reads(bodies: [Body], i: Int, n: Int, acc: Int): Int {
  if (i >= n) {
    acc
  } else {
    let heavy = if (bodies.getOr(i % 4, NONE).mass > 2.5) { 1 } else { 0 };
    reads(bodies, i + 1, n, acc + heavy)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let n = args.get(1).andThen(fn(s) => s.toInt()).withDefault(0);
  let bodies = [body(1.0), body(2.0), body(3.0), body(4.0)];
  let total = if (args.first().withDefault("") == "read") { reads(bodies, 0, n, 0) } else { 0 };
  io.println(ctx, "${total}").mapErr(fn(_e) => "stdout")
}
"#;

/// How many reads [`READS`] does.
const READ_COUNT: u64 = 1_000_000;

/// **A read that does not take a record default does not build it**, on
/// every backend. Copy-and-patch built the seven-field default before
/// testing the index: seven stores of zero, and seven loads and stores into
/// the record, 83 instructions a read. Now the default is built only on the
/// way that takes it, which made a read 63. Copying the 56-byte element out
/// of the list was then a loop a word at a time; it is now seven fixed
/// copies, and a read is 49. The bound is 54. LLVM never built the default
/// there, and reads one in 10 instructions, under a bound of 15.
#[test]
fn a_read_in_range_does_not_build_the_default() {
    let want = format!("{}\n", READ_COUNT / 2);
    let n = READ_COUNT.to_string();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("record-default-reads", READS);
        let (instructions, blocks) = per_op(backend, &binary, "read", &[&n], READ_COUNT, &want);
        eprintln!("{backend}: {instructions:?} instructions a read, {blocks} blocks");
        assert_eq!(blocks, 0, "{backend}: blocks allocated reading a record");
        let bound = if backend == "llvm" { 15 } else { 54 };
        if let Some(instructions) = instructions {
            assert!(
                instructions <= bound,
                "{backend}: {instructions} instructions a read, over {bound}"
            );
        }
    }
}
