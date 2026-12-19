//! Loops whose values a dev build keeps in registers, natively, on every
//! native backend built in: what the programs answer, and what a step of a
//! dev build costs, counted rather than timed.

use crate::dev_steps::{dev_built, dev_step_cost};
use crate::shared::{heap_checked, ran_command};
use std::path::PathBuf;
use std::process::Command;

/// A dot product as a matrix product makes one: `i` and `j` are read once a
/// step and never change, `k` is read three times and goes up by one. `main`
/// takes `k` and prints the dot product of `0 ..< k` with each `x % 3`.
const DOT: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn dot(a: [Int], b: [Int], i: Int, j: Int, k: Int, n: Int, acc: Int): Int {
  if (k == n) {
    acc
  } else {
    dot(a, b, i, j, k + 1, n, acc + a.get(i + k).withDefault(0) * b.get(k + j).withDefault(0))
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let a = list.range(ctx, 0, k);
  let b = list.range(ctx, 0, k).map(ctx, fn(x) => x % 3);
  io.println(ctx, "${dot(a, b, 0, 0, 0, k, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`DOT`] prints for `k` steps.
fn dot_answer(k: u64) -> String {
    let n: u64 = (0..k).map(|x| x * (x % 3)).sum();
    format!("{n}\n")
}

/// The two counts of steps the bounds below are measured between.
const STEPS: (u64, u64) = (100_000, 1_100_000);

/// What one step of [`DOT`] costs in a dev build, in instructions, building
/// the two lists included. With the registers going to the first parameters
/// that change or are read, `i` and `j`: about 65.8. With them going to the
/// ones read most: about 60.9.
const DOT_BOUND: f64 = 63.3;

/// **A loop keeps in registers the values it reads most**, not the first
/// ones it takes.
#[test]
fn a_loop_keeps_the_values_it_reads_most_in_registers() {
    if !crate::stencil::supported() {
        return;
    }
    let (_dir, binary) = dev_built("register-choice-dot", DOT);
    let each = dev_step_cost(&binary, STEPS, dot_answer);
    eprintln!("dev: {each:?} instructions a step");
    assert!(
        each.is_none_or(|e| e <= DOT_BOUND),
        "{each:?} instructions a step, over {DOT_BOUND}"
    );
}

/// A xorshift: three shifts by a literal count each step. `main` takes `k`
/// and prints the words of the `k` steps folded with `^`.
const SHUFFLE: &str = r#"
from "core/bits" import * as bits;
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn shuffle(i: Int, k: Int, h: U64, acc: U64): U64 {
  if (i == k) {
    acc
  } else {
    let a = h ^ bits.shiftLeftU64(h, 13);
    let b = a ^ bits.shiftRightU64(a, 7);
    let c = b ^ bits.shiftLeftU64(b, 17);
    shuffle(i + 1, k, c, acc ^ c)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  io.println(ctx, "${shuffle(0, k, 88172645463325252, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`SHUFFLE`] prints for `k` steps.
fn shuffle_answer(k: u64) -> String {
    let (mut h, mut acc) = (88_172_645_463_325_252u64, 0u64);
    for _ in 0..k {
        h ^= h << 13;
        h ^= h >> 7;
        h ^= h << 17;
        acc ^= h;
    }
    format!("{acc}\n")
}

/// What one step of [`SHUFFLE`] costs in a dev build, in instructions. With
/// a shift by a literal count keeping the loop's values out of registers:
/// about 37.2. With them in registers: about 33.0.
const SHUFFLE_BOUND: f64 = 35.0;

/// **A shift by a literal count leaves a loop's values in registers**: it
/// can't abort or call, so nothing has to be stored around it.
#[test]
fn a_shift_by_a_literal_count_leaves_a_loop_in_registers() {
    if !crate::stencil::supported() {
        return;
    }
    let (_dir, binary) = dev_built("register-choice-shuffle", SHUFFLE);
    let each = dev_step_cost(&binary, STEPS, shuffle_answer);
    eprintln!("dev: {each:?} instructions a step");
    assert!(
        each.is_none_or(|e| e <= SHUFFLE_BOUND),
        "{each:?} instructions a step, over {SHUFFLE_BOUND}"
    );
}

/// A search that stops at an empty word or at its tag, as a hash table's
/// probe does, run four times over `k` words none of which it stops at.
/// `main` takes `k` and prints the sum of where the searches stop.
const SEEK: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn seek(table: [U64], tag: U64, at: Int): Int {
  match (table.get(at)) {
    .None => at,
    .Some(word) => {
      if (word == 0 || word == tag) {
        at
      } else {
        seek(table, tag, at + 1)
      }
    },
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let table = list.range(ctx, 0, k).map(ctx, fn(x) => (x % 5 * 4294967296 + 1).wrapToU64());
  let n = seek(table, 3, 0) + seek(table, 7, 0) + seek(table, 9, 0) + seek(table, 11, 0);
  io.println(ctx, "${n}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`SEEK`] prints for `k` steps.
fn seek_answer(k: u64) -> String {
    format!("{}\n", 4 * k)
}

/// What one step of [`SEEK`] costs in a dev build, in instructions, building
/// the table included. With the test that leaves the loop made into a
/// `Bool` and tested again: about 105.7. Tested once, with a jump over the
/// way out to the next step: about 93.6. Tested once, falling into the next
/// step: about 89.0.
const SEEK_BOUND: f64 = 91.3;

/// **A test that can leave a loop is made once, and the loop's next step
/// follows it**: neither a `Bool` stored and tested again nor a jump over the
/// way out.
#[test]
fn a_test_that_leaves_a_loop_is_made_once_and_falls_into_the_next_step() {
    if !crate::stencil::supported() {
        return;
    }
    let (_dir, binary) = dev_built("register-choice-seek", SEEK);
    let each = dev_step_cost(&binary, STEPS, seek_answer);
    eprintln!("dev: {each:?} instructions a step");
    assert!(
        each.is_none_or(|e| e <= SEEK_BOUND),
        "{each:?} instructions a step, over {SEEK_BOUND}"
    );
}

/// Loops of every kind above, one that swaps the two values it reads most,
/// and shifts and rotations by a literal count at
/// every width, the rotations by counts past the width and below zero. `main`
/// takes `k` and prints one answer per loop, and then aborts on a shift by a
/// count past the width if `k` is not zero.
const SHAPES: &str = r#"
from "core/bits" import * as bits;
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn ints(i: Int, k: Int, x: Int, acc: Int): Int {
  if (i == k) {
    acc
  } else {
    let y = bits.shiftLeft(x, 3) ^ bits.shiftRightArithmetic(x, 2) ^ bits.shiftRight(x, 60);
    let z = bits.rotateLeft(y, 69) ^ bits.rotateRight(y, -1);
    ints(i + 1, k, z.wrappingAdd(i), acc ^ z)
  }
}

fn halves(i: Int, k: Int, w: U32): U32 {
  if (i == k) {
    w
  } else {
    let v = bits.shiftLeftU32(w, 5) ^ bits.shiftRightU32(w, 3) ^ bits.rotateLeftU32(w, 40);
    halves(i + 1, k, v ^ i.wrapToU32())
  }
}

fn words(i: Int, k: Int, h: U64): U64 {
  if (i == k) {
    h
  } else {
    let g = bits.rotateRightU64(h, 3) ^ bits.rotateLeftU64(h, -70) ^ bits.shiftRightU64(h, 1);
    words(i + 1, k, g ^ i.wrapToU64())
  }
}

fn bytes(i: Int, k: Int, b: U8, acc: Int): Int {
  if (i == k) {
    acc
  } else {
    let c = bits.shiftLeftU8(b, 1) ^ bits.shiftRightU8(b, 3) ^ bits.rotateRightU8(b, 9) ^ i.wrapToU8();
    bytes(i + 1, k, c, acc + c.toI64())
  }
}

fn find(xs: [Int], t: Int, i: Int, steps: Int): Int {
  if (i >= xs.length() || xs.getOr(i, 0) == t) {
    i * 1000 + steps
  } else if (xs.getOr(i, 0) > t * 2) {
    find(xs, t, i + 2, steps + 1)
  } else {
    find(xs, t, i + 1, steps + 1)
  }
}

fn merge(a: [Int], b: [Int], i: Int, j: Int, acc: Int): Int {
  if (i >= a.length()) {
    acc * 31 + j
  } else if (j >= b.length()) {
    acc * 37 + i
  } else if (a.getOr(i, 0) <= b.getOr(j, 0)) {
    merge(a, b, i + 1, j, (acc * 3 + a.getOr(i, 0)) % 1000003)
  } else {
    merge(a, b, i, j + 1, (acc * 5 + b.getOr(j, 0)) % 1000003)
  }
}

fn spin(a: Int, b: Int, n: Int, acc: Int): Int {
  if (n == 0) { acc } else { spin(b, a, n - 1, acc + a * a - b * b + a * b - (a + b) * 3) }
}

fn shifted(x: Int, n: Int): Int {
  bits.shiftLeft(x, n)
}

fn tooFar(i: Int, k: Int, x: Int): Int {
  if (i == k) {
    x
  } else {
    tooFar(i + 1, k, x + shifted(i, 64))
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let xs = list.range(ctx, 0, k).map(ctx, fn(x) => x * 7 % 11);
  let a = list.range(ctx, 0, k).map(ctx, fn(x) => x * 2);
  let b = list.range(ctx, 0, k).map(ctx, fn(x) => x * 3 + 1);
  let _ = io.println(ctx, "${ints(0, k, 12345, 0)} ${halves(0, k, 3141592653)} ${words(0, k, 2718281828459045235)}").ignore();
  let _ = io.println(ctx, "${bytes(0, k, 173, 0)} ${find(xs, 10, 0, 0)} ${find(xs, 12, 0, 0)} ${merge(a, b, 0, 0, 0)} ${spin(5, 2, k, 0)}").ignore();
  io.println(ctx, "${tooFar(0, k, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`SHAPES`] prints for `k` steps, and whether it aborts after.
fn shapes_answer(k: i64) -> (String, bool) {
    let (mut x, mut ints) = (12_345i64, 0i64);
    let (mut w, mut h) = (3_141_592_653u32, 2_718_281_828_459_045_235u64);
    let (mut b, mut bytes) = (173u8, 0i64);
    for i in 0..k {
        let y = (x << 3) ^ (x >> 2) ^ ((x as u64) >> 60) as i64;
        let z = y.rotate_left(69 % 64) ^ y.rotate_left(1);
        ints ^= z;
        x = z.wrapping_add(i);
        let v = (w << 5) ^ (w >> 3) ^ w.rotate_left(40 % 32);
        let g = h.rotate_right(3) ^ h.rotate_right(70 % 64) ^ (h >> 1);
        w = v ^ i as u32;
        h = g ^ i as u64;
        b = (b << 1) ^ (b >> 3) ^ b.rotate_right(9 % 8) ^ i as u8;
        bytes += i64::from(b);
    }
    let xs: Vec<i64> = (0..k).map(|x| x * 7 % 11).collect();
    let find = |t: i64| {
        let (mut i, mut steps) = (0i64, 0i64);
        while i < k && xs[i as usize] != t {
            i += if xs[i as usize] > t * 2 { 2 } else { 1 };
            steps += 1;
        }
        i * 1000 + steps
    };
    let (mut i, mut j, mut acc) = (0i64, 0i64, 0i64);
    let merged = loop {
        if i >= k {
            break acc * 31 + j;
        } else if j >= k {
            break acc * 37 + i;
        } else if i * 2 <= j * 3 + 1 {
            acc = (acc * 3 + i * 2) % 1_000_003;
            i += 1;
        } else {
            acc = (acc * 5 + j * 3 + 1) % 1_000_003;
            j += 1;
        }
    };
    let (mut p, mut q, mut spun) = (5i64, 2i64, 0i64);
    for _ in 0..k {
        spun += p * p - q * q + p * q - (p + q) * 3;
        (p, q) = (q, p);
    }
    let shown = format!(
        "{ints} {w} {h}\n{bytes} {} {} {merged} {spun}\n",
        find(10),
        find(12)
    );
    if k == 0 {
        (format!("{shown}0\n"), false)
    } else {
        (shown, true)
    }
}

/// **A loop answers the same with its values in registers**, whichever it
/// keeps there, through shifts and rotations by a literal count at every
/// width and through tests that leave it; and a shift by a literal count past
/// the width still aborts.
#[test]
fn a_loop_with_its_values_in_registers_answers_the_same() {
    let mut built: Vec<(&str, PathBuf)> = crate::e2e::probed_backends()
        .into_iter()
        .map(|(backend, build)| (backend, build("register-choice-shapes", SHAPES)))
        .collect();
    let dev = crate::stencil::supported().then(|| dev_built("register-choice-shapes", SHAPES));
    if let Some((_, binary)) = &dev {
        built.push(("dev", binary.clone()));
    }
    for (backend, binary) in built {
        for k in [0, 1, 7, 100] {
            let ran = ran_command(heap_checked(Command::new(&binary).arg(k.to_string())));
            let (out, aborts) = shapes_answer(k);
            assert_eq!(ran.stdout, out, "{backend} {k}: {}", ran.stderr);
            if aborts {
                assert_ne!(ran.status, 0, "{backend} {k}");
                assert!(
                    ran.stderr.contains("shift out of range"),
                    "{backend} {k}: {}",
                    ran.stderr
                );
            } else {
                assert_eq!(ran.status, 0, "{backend} {k}: {}", ran.stderr);
            }
        }
    }
}
