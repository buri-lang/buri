//! An integer hashed, natively, on every native backend built in: the number
//! at both ends of every 32-bit word and at every width, and what one `Int`
//! hash costs, counted rather than timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// `main` takes the mode and a count. `answers` prints the hashes of `Int`s
/// and `U64`s on both sides of each 32-bit word, then of a negative and a
/// large value at each narrower width; `hash` hashes a different `Int` a step
/// and prints how many hashes were odd.
const HASH: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn ints<C: Allocator>(ctx: C, shift: Int): Str {
  let xs: [Int] = [0, 1, -1, 2147483647, 2147483648, -2147483648, -2147483649, 4294967295, 4294967296, -4294967296, 4611686018427387904, 9223372036854775807, -9223372036854775807 - 1];
  xs.foldCtx(ctx, fn(c, acc: Str, x) => acc.concat(c, str.format(c, "${(x + shift).hash()}\n")), "")
}

fn words<C: Allocator>(ctx: C, shift: U64): Str {
  let xs: [U64] = [0, 2147483647, 2147483648, 4294967295, 4294967296, 9223372036854775807, 9223372036854775808, 18446744073709551615];
  xs.foldCtx(ctx, fn(c, acc: Str, x) => acc.concat(c, str.format(c, "${(x + shift).hash()}\n")), "")
}

fn narrow<C: Allocator>(ctx: C): Str {
  let a: I8 = -5;
  let b: U8 = 200;
  let d: I16 = -300;
  let e: U16 = 65535;
  let f: I32 = -7;
  let g: U32 = 4000000000;
  str.format(ctx, "${a.hash()}\n${b.hash()}\n${d.hash()}\n${e.hash()}\n${f.hash()}\n${g.hash()}\n")
}

fn odd(i: Int): Int {
  let key = i * 2654435761;
  if (key.hash() % 2 == 1) { 1 } else { 0 }
}

fn hashes(i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc } else { hashes(i + 1, n, acc + odd(i)) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let n = args.get(1).andThen(fn(s) => s.toInt()).withDefault(0);
  let answer = match (args.first()) {
    .Some("answers") => ints(ctx, n).concat(ctx, words(ctx, 0)).concat(ctx, narrow(ctx)),
    .Some("hash") => str.format(ctx, "${hashes(0, n, 0)}"),
    _ => "0",
  };
  io.println(ctx, answer).mapErr(fn(_e) => "stdout")
}
"#;

/// One FNV-1a mix of a 32-bit word, which is what JavaScript's `$mix` does.
fn mix(h: u32, x: u32) -> u32 {
    (h ^ x).wrapping_mul(0x0100_0193)
}

const SEED: u32 = 0x811c_9dc5;

/// JavaScript's `$hashInto` at a `bigint`: its fewest two's-complement 32-bit
/// words, low first, with a word of zeros past a positive value whose top
/// word has its high bit set.
fn words(mut x: i128) -> u64 {
    let mut h = SEED;
    loop {
        let w = x as u32;
        h = mix(h, w);
        x >>= 32;
        if x == if w >> 31 == 1 { -1 } else { 0 } {
            return u64::from(h);
        }
    }
}

/// What `answers` prints, worked out here. A narrow integer is a JavaScript
/// `number`, mixed as `ToUint32` of it.
fn answers() -> String {
    let ints = [
        0,
        1,
        -1,
        i64::from(i32::MAX),
        1 << 31,
        i64::from(i32::MIN),
        i64::from(i32::MIN) - 1,
        i64::from(u32::MAX),
        1 << 32,
        -(1 << 32),
        1 << 62,
        i64::MAX,
        i64::MIN,
    ];
    let wide = [
        0,
        u64::from(i32::MAX as u32),
        1 << 31,
        u64::from(u32::MAX),
        1 << 32,
        i64::MAX as u64,
        1 << 63,
        u64::MAX,
    ];
    let narrow = [-5i64, 200, -300, 65535, -7, 4_000_000_000];
    let mut out = String::new();
    for x in ints {
        out += &format!("{}\n", words(i128::from(x)));
    }
    for x in wide {
        out += &format!("{}\n", words(i128::from(x)));
    }
    for x in narrow {
        out += &format!("{}\n", mix(SEED, x as u32));
    }
    out
}

/// **An integer hashes to JavaScript's number at every width.** An `Int` or a
/// `U64` is one word when an `I32` holds it, two when it doesn't, and a `U64`
/// from `2^63` up three, so it hashes apart from the negative `Int` with the
/// same bits. A negative `I8` or `I16` mixes its sign bits, which the
/// copy-and-patch backend dropped before. Under the heap check.
#[test]
fn an_integer_hashes_to_the_same_number_at_every_width() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("int-hash-answers", HASH);
        let ran = ran_command(heap_checked(
            std::process::Command::new(&binary).args(["answers", "0"]),
        ));
        assert_eq!(ran.status, 0, "{backend}: {}", ran.stderr);
        assert_eq!(ran.stdout, format!("{}\n", answers()), "{backend}");
    }
}

/// How many of `steps` hashes `hashes` finds odd.
fn odd_count(steps: u64) -> u64 {
    (0..steps as i64)
        .filter(|i| words(i128::from(i.wrapping_mul(2_654_435_761))) % 2 == 1)
        .count() as u64
}

/// **An `Int` hashes without a call on the release backend.** The release
/// backend mixes the words in line, choosing between one, two and three mixes
/// without a branch, where it called the runtime for each hash.
///
/// In instructions a step on the release backend, a step went from 34 to 14.
/// The bound sits about halfway. Only the release backend is bounded.
#[test]
fn an_int_hashes_without_a_call() {
    const STEPS: u64 = 1_000_000;
    const BOUND: u64 = 24;
    let steps = STEPS.to_string();
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("int-hash-costs", HASH);
        let want = format!("{}\n", odd_count(STEPS));
        let (n, _) = per_op(backend, &binary, "hash", &[&steps], STEPS, &want);
        eprintln!("{backend}, hash: {n:?} instructions a step");
        if let Some(n) = n.filter(|&n| backend == "llvm" && n > BOUND) {
            failures.push(format!(
                "{backend} hash: {n} instructions a step, over {BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
