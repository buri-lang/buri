//! Records of fields narrower than a word, such as `U32`, read in a loop,
//! natively, on every native backend built in: what the programs answer, and
//! what a step costs, counted rather than timed.

use crate::collection_costs::steps_cost;

/// `k` steps over a record of `U8`, `U16`, `U32`, `I32` and `Bool` fields,
/// side by side, each step rebuilding it from reads of every field. Some
/// reads are arithmetic at the field's own type; others widen the field to
/// an `Int`, test it, or print it, and see whatever its neighbours hold if
/// they read more than its bytes. `main` takes `k` and prints the fields.
const MIXED: &str = r#"
from "core/bits" import * as bits;
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Mix {
  a: U8,
  b: U16,
  c: U32,
  d: U32,
  e: I32,
  on: Bool,
  f: U32,
  total: Int,
}

fn mix(m: Mix, i: Int, n: Int): Mix {
  if (i >= n) {
    m
  } else {
    let c = bits.rotateRightU32(m.c, 7) ^ m.d ^ ~m.f;
    let d = m.d.wrappingAdd(m.c | 1);
    let e = if (m.e < 0) { m.e + 1000003 } else { m.e - 777777 };
    let a = m.a ^ m.b.wrapToU8();
    let b = m.b.wrappingAdd(m.b ^ 13);
    let on = if (m.on) { 1 } else { 0 };
    let wide = m.c.toI64() + m.a.toI64() + m.b.toI64() + m.e.toI64() + on;
    let next = Mix {
      a: a,
      b: b,
      c: c,
      d: d,
      e: e,
      on: !m.on,
      f: m.f ^ m.d.wrappingAdd(m.c),
      total: (m.total + wide) % 1000000007,
    };
    mix(next, i + 1, n)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let m = mix(Mix { a: 7, b: 65000, c: 4000000000, d: 123456789, e: -5, on: true, f: 2863311530, total: 0 }, 0, k);
  io.println(ctx, "${m.a} ${m.b} ${m.c} ${m.d} ${m.e} ${m.on} ${m.f} ${m.total}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`MIXED`] prints for `k` steps.
fn mixed_answer(k: u64) -> String {
    let (mut a, mut b, mut c, mut d) = (7u8, 65_000u16, 4_000_000_000u32, 123_456_789u32);
    let (mut e, mut on, mut f, mut total) = (-5i32, true, 2_863_311_530u32, 0i64);
    for _ in 0..k {
        let wide = i64::from(c) + i64::from(a) + i64::from(b) + i64::from(e) + i64::from(on);
        let next_c = c.rotate_right(7) ^ d ^ !f;
        let next_d = d.wrapping_add(c | 1);
        let next_e = if e < 0 { e + 1_000_003 } else { e - 777_777 };
        let next_a = a ^ b as u8;
        let next_b = b.wrapping_add(b ^ 13);
        let next_f = f ^ d.wrapping_add(c);
        total = (total + wide) % 1_000_000_007;
        (a, b, c, d, e, on, f) = (next_a, next_b, next_c, next_d, next_e, !on, next_f);
    }
    format!("{a} {b} {c} {d} {e} {on} {f} {total}\n")
}

/// **Narrow fields read in a loop answer what their bytes hold**, read at
/// their own type or widened, tested and printed, on every backend, under
/// the heap check.
#[test]
fn narrow_fields_read_every_way_answer_the_same() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("narrow-fields-mixed", MIXED);
        steps_cost(backend, &binary, (0, 1000), mixed_answer);
    }
}

/// `k` rounds of SHA-256's compression step over a record of eight `U32`
/// words, which reads each word where it is several times a round. `main`
/// takes `k` and prints the words.
const ROUNDS: &str = r#"
from "core/bits" import * as bits;
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

struct Hash {
  a: U32,
  b: U32,
  c: U32,
  d: U32,
  e: U32,
  f: U32,
  g: U32,
  h: U32,
}

fn rounds(v: Hash, i: Int, n: Int): Hash {
  if (i >= n) {
    v
  } else {
    let s1 = bits.rotateRightU32(v.e, 6) ^ bits.rotateRightU32(v.e, 11) ^ bits.rotateRightU32(v.e, 25);
    let ch = v.e & v.f ^ ~v.e & v.g;
    let t1 = v.h.wrappingAdd(s1).wrappingAdd(ch).wrappingAdd(1116352408);
    let s0 = bits.rotateRightU32(v.a, 2) ^ bits.rotateRightU32(v.a, 13) ^ bits.rotateRightU32(v.a, 22);
    let maj = v.a & v.b ^ v.a & v.c ^ v.b & v.c;
    let t2 = s0.wrappingAdd(maj);
    let next = Hash {
      a: t1.wrappingAdd(t2),
      b: v.a,
      c: v.b,
      d: v.c,
      e: v.d.wrappingAdd(t1),
      f: v.e,
      g: v.f,
      h: v.g,
    };
    rounds(next, i + 1, n)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let start = Hash { a: 1779033703, b: 3144134277, c: 1013904242, d: 2773480762, e: 1359893119, f: 2600822924, g: 528734635, h: 1541459225 };
  let v = rounds(start, 0, k);
  io.println(ctx, "${v.a} ${v.b} ${v.c} ${v.d} ${v.e} ${v.f} ${v.g} ${v.h}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`ROUNDS`] prints for `k` rounds.
fn rounds_answer(k: u64) -> String {
    let mut v: [u32; 8] = [
        1_779_033_703,
        3_144_134_277,
        1_013_904_242,
        2_773_480_762,
        1_359_893_119,
        2_600_822_924,
        528_734_635,
        1_541_459_225,
    ];
    for _ in 0..k {
        let [a, b, c, d, e, f, g, h] = v;
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ (!e & g);
        let t1 = h
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(1_116_352_408);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let t2 = s0.wrapping_add(maj);
        v = [t1.wrapping_add(t2), a, b, c, d.wrapping_add(t1), e, f, g];
    }
    let words: Vec<String> = v.iter().map(u32::to_string).collect();
    format!("{}\n", words.join(" "))
}

/// The two counts of rounds [`ROUNDS_BOUND`] is measured between.
const ROUNDS_STEPS: (u64, u64) = (100_000, 400_000);

/// What one round of [`ROUNDS`] costs on the copy-and-patch backend, in
/// instructions. Each read of a `U32` field was a load, a store into a word
/// of its own and a load back, 3 instructions where 1 does, and a round
/// reads fields 21 times. Measured 158 instructions a round before, 122
/// after.
const ROUNDS_BOUND: f64 = 130.0;

/// **A narrow field read only at its own type is read where it is**, not
/// copied into a word of its own first.
#[test]
fn a_narrow_field_read_at_its_type_is_read_where_it_is() {
    let (fewer, more) = ROUNDS_STEPS;
    let steps = more - fewer;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("narrow-fields-rounds", ROUNDS);
        let n = steps_cost(backend, &binary, ROUNDS_STEPS, rounds_answer);
        let each = n.map(|n| n as f64 / steps as f64);
        eprintln!("{backend}: {each:?} instructions a round");
        if backend == "stencil" && each.is_some_and(|e| e > ROUNDS_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions a round, over {ROUNDS_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `k` passes of CRC-32 over a buffer of 4096 bytes, each pass carrying on
/// from the last one's register. Each byte is widened twice, `U8` to `U32` and
/// `U32` to `Int`, and the buffer's length is read once a byte. `main` takes
/// `k` and prints the register.
const CRC: &str = r#"
from "core/bits" import * as bits;
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn entry(c: U32, k: Int): U32 {
  if (k == 8) {
    c
  } else if (c & 1 == 1) {
    entry(0xEDB88320 ^ bits.shiftRightU32(c, 1), k + 1)
  } else {
    entry(bits.shiftRightU32(c, 1), k + 1)
  }
}

fn crc(table: [U32], buf: [U8], i: Int, c: U32): U32 {
  if (i >= buf.length()) {
    c
  } else {
    let b = buf.get(i).withDefault(0);
    let slot = ((c ^ b.toU32()) & 0xFF).toI64();
    crc(table, buf, i + 1, table.get(slot).withDefault(0) ^ bits.shiftRightU32(c, 8))
  }
}

fn passes(table: [U32], buf: [U8], k: Int, c: U32): U32 {
  if (k == 0) { c } else { passes(table, buf, k - 1, crc(table, buf, 0, c)) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let k = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let table = list.generate(ctx, 256, fn(n) => entry(n.wrapToU32(), 0));
  let buf = list.generate(ctx, 4096, fn(n) => (n * 31 % 251).wrapToU8());
  io.println(ctx, "${passes(table, buf, k, 0xFFFFFFFF)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`CRC`] prints for `k` passes.
fn crc_answer(k: u64) -> String {
    let table: Vec<u32> = (0..256u32)
        .map(|n| {
            (0..8).fold(n, |c, _| {
                if c & 1 == 1 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                }
            })
        })
        .collect();
    let mut c = u32::MAX;
    for _ in 0..k {
        for n in 0..4096u32 {
            let b = (n * 31 % 251) as u8;
            c = table[((c ^ u32::from(b)) & 0xFF) as usize] ^ (c >> 8);
        }
    }
    format!("{c}\n")
}

/// The two counts of passes [`CRC_BOUND`] is measured between.
const CRC_STEPS: (u64, u64) = (20, 80);

/// What one byte of [`CRC`] costs on the copy-and-patch backend, in
/// instructions. Copying both widenings and the length each into a word of
/// its own measured 67.0 instructions a byte; reading them where they are,
/// 65.0.
const CRC_BOUND: f64 = 66.0;

/// **A widening that changes no bits is read where its number is**, and so
/// is a list's length: neither is copied into a word of its own first.
#[test]
fn a_widening_and_a_length_are_read_where_they_are() {
    let (fewer, more) = CRC_STEPS;
    let bytes = (more - fewer) * 4096;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("narrow-fields-crc", CRC);
        let n = steps_cost(backend, &binary, CRC_STEPS, crc_answer);
        let each = n.map(|n| n as f64 / bytes as f64);
        eprintln!("{backend}: {each:?} instructions a byte");
        if backend == "stencil" && each.is_some_and(|e| e > CRC_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions a byte, over {CRC_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
