//! A checked square `x * x`: where it aborts, at `Int` and at `I8`, and what a
//! step of trial division by odd `d` while `d * d <= n` costs, counted rather
//! than timed, on every native backend built in.

use crate::shared::{heap_checked, ran_command};

/// `sq <x>` prints `x * x` at `Int`, `sq8 <x>` at `I8`. One argument `k`
/// counts the primes below `k` by trial division.
const SQUARES: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn square(x: Int): Int { x * x }

fn square8(x: I8): I8 { x * x }

fn isPrime(n: Int, d: Int): Bool {
  if (d * d > n) { true } else if (n % d == 0) { false } else { isPrime(n, d + 2) }
}

fn count(n: Int, end: Int, found: Int): Int {
  if (n >= end) {
    found
  } else if (isPrime(n, 3)) {
    count(n + 2, end, found + 1)
  } else {
    count(n + 2, end, found)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let x = args.last().andThen(fn(s) => s.toInt()).withDefault(0);
  let said = match (args.first().withDefault("")) {
    "sq" => "${square(x)}",
    "sq8" => "${square8(x.wrapToI8())}",
    _ => "${count(3, x, 1)}",
  };
  io.println(ctx, said).mapErr(fn(_e) => "stdout")
}
"#;

/// Each square asked for, and what it prints, or `None` where it aborts.
const ASKED: [(&str, &str, Option<&str>); 10] = [
    ("sq", "3037000499", Some("9223372030926249001")),
    ("sq", "-3037000499", Some("9223372030926249001")),
    ("sq", "3037000500", None),
    ("sq", "-3037000500", None),
    ("sq", "-9223372036854775808", None),
    ("sq8", "11", Some("121")),
    ("sq8", "-11", Some("121")),
    ("sq8", "12", None),
    ("sq8", "-12", None),
    ("sq8", "-128", None),
];

/// **A square fits exactly when its root is at most the type's largest
/// square root**, on both sides of zero, and the minimum's square aborts.
#[test]
fn a_square_aborts_exactly_past_the_largest_root() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("checked-squares", SQUARES);
        for (mode, x, want) in ASKED {
            let r = ran_command(heap_checked(
                std::process::Command::new(&binary).args([mode, x]),
            ));
            match want {
                Some(v) => {
                    assert_eq!(r.status, 0, "{backend} {mode} {x}: {}", r.stderr);
                    assert_eq!(r.stdout, format!("{v}\n"), "{backend} {mode} {x}");
                }
                None => {
                    assert_ne!(r.status, 0, "{backend} {mode} {x}: printed {}", r.stdout);
                    assert!(
                        r.stderr.starts_with("abort: integer overflow\n"),
                        "{backend} {mode} {x}: {}",
                        r.stderr
                    );
                }
            }
        }
    }
}

/// What [`SQUARES`] prints for `k`, and the steps its division takes: one for
/// each `d` it squares.
fn primes(k: i64) -> (String, u64) {
    let (mut found, mut steps) = (1, 0);
    for n in (3..k).step_by(2) {
        let mut d = 3;
        loop {
            steps += 1;
            if d * d > n {
                found += 1;
                break;
            }
            if n % d == 0 {
                break;
            }
            d += 2;
        }
    }
    (format!("{found}\n"), steps)
}

/// The two bounds the step's cost is measured between.
const BOUNDS: (u64, u64) = (20_000, 200_000);

/// What a step of the division may cost on LLVM, in instructions. On arm64 a
/// checked square was `mul`, `smulh` and a compare, and `d + 2` kept a check of
/// its own: 11.1 a step. A test of `|d|` against the largest root is one
/// compare, and tells LLVM `d + 2` fits: 9.0. With codegen's loop strength
/// reduction reading that compare, a counter of its own cost an `add` more:
/// 10.1. The bound sits below that.
const STEP_BOUND: f64 = 9.5;

/// **A checked square in a loop costs one compare.**
#[test]
fn a_checked_square_costs_one_compare_a_step() {
    let (fewer, more) = BOUNDS;
    let steps = primes(more as i64).1 - primes(fewer as i64).1;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("checked-squares-steps", SQUARES);
        let n =
            crate::collection_costs::steps_cost(backend, &binary, BOUNDS, |k| primes(k as i64).0);
        let each = n.map(|n| n as f64 / steps as f64);
        eprintln!("{backend}: {each:?} instructions a step");
        if backend == "llvm" && each.is_some_and(|e| e > STEP_BOUND) {
            failures.push(format!(
                "{backend}: {each:?} instructions a step, over {STEP_BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
