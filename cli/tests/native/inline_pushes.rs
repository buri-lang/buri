//! `list.push` onto a list held once with room for the item, natively, on
//! every native backend built in: what the programs answer for every element
//! width, and what a push costs in a dev build, counted rather than timed.

use crate::dev_steps::{dev_built, dev_step_cost};
use crate::shared::{heap_checked, ran_command};
use std::path::PathBuf;
use std::process::Command;

/// `k` pushes of an `Int` onto one list, then the sum of what it holds.
/// `main` takes `k` and prints the length and the sum.
const PUSHES: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn fill<C: Allocator>(ctx: C, i: Int, k: Int, acc: [Int]): [Int] {
  if (i >= k) { acc } else { fill(ctx, i + 1, k, acc.push(ctx, i % 7)) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let xs = fill(ctx, 0, k, []);
  io.println(ctx, "${xs.length()} ${xs.fold(fn(a, x) => a + x, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`PUSHES`] prints for `k` pushes.
fn pushes_answer(k: u64) -> String {
    let sum: u64 = (0..k).map(|i| i % 7).sum();
    format!("{k} {sum}\n")
}

/// The two counts of pushes [`PUSHES_BOUND`] is measured between.
const PUSHES_STEPS: (u64, u64) = (1_000_000, 11_000_000);

/// What one push of [`PUSHES`] costs in a dev build, in instructions,
/// with the step that makes it and its share of the sum. A call to the
/// runtime's push for each: about 111.4. The push in place in the stencil,
/// calling only when the block is shared or full: about 57.0.
const PUSHES_BOUND: f64 = 66.0;

/// **A push onto a list held once with room for the item doesn't call the
/// runtime** in a dev build.
#[test]
fn a_push_with_room_calls_nothing() {
    if !crate::stencil::supported() {
        return;
    }
    let (_dir, binary) = dev_built("inline-pushes-pushes", PUSHES);
    let each = dev_step_cost(&binary, PUSHES_STEPS, pushes_answer);
    eprintln!("dev: {each:?} instructions a push");
    assert!(
        each.is_none_or(|e| e <= PUSHES_BOUND),
        "{each:?} instructions a push, over {PUSHES_BOUND}"
    );
}

/// Pushes of every width a push in place takes and of the ones it leaves to
/// the runtime: bytes, `U16`, `U32`, `Bool`, `Int`, `Float`, text, records of
/// two, six and nine words with and without text in them, and lists. Then a
/// list pushed onto twice, which the second push must copy, and pushes onto
/// the empty list. `main` takes `k` and prints one sum per shape.
const SHAPES: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Named {
  x: Int,
  name: Str,
}

struct Six {
  a: Int,
  b: Int,
  c: Int,
  d: Int,
  e: Int,
  f: Int,
}

struct Nine {
  a: Int,
  b: Int,
  c: Int,
  d: Int,
  e: Int,
  f: Int,
  g: Int,
  h: Int,
  i: Int,
}

struct Lists {
  bytes: [U8],
  halves: [U16],
  words: [U32],
  flags: [Bool],
  ints: [Int],
  floats: [Float],
  texts: [Str],
  named: [Named],
  sixes: [Six],
  nines: [Nine],
  nested: [[Int]],
}

fn build<C: Allocator>(ctx: C, i: Int, k: Int, l: Lists): Lists {
  if (i >= k) {
    l
  } else {
    build(ctx, i + 1, k, Lists {
      bytes: l.bytes.push(ctx, (i * 37).wrapToU8()),
      halves: l.halves.push(ctx, (i * 4099).wrapToU16()),
      words: l.words.push(ctx, (i * 1000003).wrapToU32()),
      flags: l.flags.push(ctx, i % 3 == 0),
      ints: l.ints.push(ctx, i * i),
      floats: l.floats.push(ctx, i.toF64() * 0.5),
      texts: l.texts.push(ctx, str.format(ctx, "t${i}")),
      named: l.named.push(ctx, Named { x: i, name: str.format(ctx, "n${i % 10}") }),
      sixes: l.sixes.push(ctx, Six { a: i, b: 1, c: 2, d: 3, e: 4, f: i * 2 }),
      nines: l.nines.push(ctx, Nine { a: i, b: 1, c: 2, d: 3, e: 4, f: 5, g: 6, h: 7, i: i * 3 }),
      nested: l.nested.push(ctx, list.generate(ctx, i % 4, fn(n) => n + i)),
    })
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let empty = Lists {
    bytes: [], halves: [], words: [], flags: [], ints: [], floats: [], texts: [],
    named: [], sixes: [], nines: [], nested: [],
  };
  let l = build(ctx, 0, k, empty);
  let base = l.ints.push(ctx, 1);
  let first = base.push(ctx, 2);
  let second = base.push(ctx, 3);
  let sums = [
    l.bytes.fold(fn(a, x) => a + x.toI64(), 0),
    l.halves.fold(fn(a, x) => a + x.toI64(), 0),
    l.words.fold(fn(a, x) => a + x.toI64(), 0),
    l.flags.fold(fn(a, x) => if (x) { a + 1 } else { a }, 0),
    l.ints.fold(fn(a, x) => a + x, 0),
    l.floats.fold(fn(a, x) => if (x >= 10.0) { a + 1 } else { a }, 0),
    l.texts.fold(fn(a, x) => a + x.length(), 0),
    l.named.fold(fn(a, x) => a + x.x + x.name.length(), 0),
    l.sixes.fold(fn(a, x) => a + x.a + x.b + x.c + x.d + x.e + x.f, 0),
    l.nines.fold(fn(a, x) => a + x.a + x.b + x.h + x.i, 0),
    l.nested.fold(fn(a, x) => a + x.fold(fn(b, y) => b + y, 0), 0),
    first.last().withDefault(0) * 10 + second.last().withDefault(0),
    first.length() + second.length() + base.length(),
  ];
  io.println(ctx, sums.mapCtx(ctx, fn(cx, n) => str.fromInt(cx, n)).join(ctx, " ")).mapErr(fn(_e) => "stdout")
}
"#;

/// What [`SHAPES`] prints for `k` steps.
fn shapes_answer(k: i64) -> String {
    let each = |f: &dyn Fn(i64) -> i64| (0..k).map(f).sum::<i64>();
    let len = k + 1;
    let sums = [
        each(&|i| (i * 37) & 0xff),
        each(&|i| (i * 4099) & 0xffff),
        each(&|i| (i * 1_000_003) & 0xffff_ffff),
        each(&|i| i64::from(i % 3 == 0)),
        each(&|i| i * i),
        (k - 20).max(0),
        each(&|i| format!("t{i}").len() as i64),
        each(&|i| i + 2),
        each(&|i| i + 10 + i * 2),
        each(&|i| i + 1 + 7 + i * 3),
        each(&|i| (0..i % 4).map(|n| n + i).sum()),
        2 * 10 + 3,
        (len + 1) * 2 + len,
    ];
    let shown: Vec<String> = sums.iter().map(|n| n.to_string()).collect();
    format!("{}\n", shown.join(" "))
}

/// **A push answers as the runtime's push does**, for every element width,
/// for a list pushed onto twice and for the empty list.
#[test]
fn a_push_answers_as_itself() {
    let mut built: Vec<(&str, PathBuf)> = crate::e2e::probed_backends()
        .into_iter()
        .map(|(backend, build)| (backend, build("inline-pushes-shapes", SHAPES)))
        .collect();
    let dev = crate::stencil::supported().then(|| dev_built("inline-pushes-shapes", SHAPES));
    if let Some((_, binary)) = &dev {
        built.push(("dev", binary.clone()));
    }
    for (backend, binary) in built {
        for k in [0, 1, 2, 3, 17, 100] {
            let ran = ran_command(heap_checked(Command::new(&binary).arg(k.to_string())));
            assert_eq!(ran.status, 0, "{backend} {k}: {}", ran.stderr);
            assert_eq!(
                ran.stdout,
                shapes_answer(k),
                "{backend} {k}: {}",
                ran.stderr
            );
        }
    }
}
