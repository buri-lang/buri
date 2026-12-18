//! A `Bool` made on each side of a test and tested again where the two
//! sides meet, natively, on every native backend built in: what the programs
//! answer.

use crate::shared::{heap_checked, ran_command};
use std::process::Command;

/// Counts the steps below `k` an opener or a closer, where `bracesOnly` asks
/// for steps of `0` and `4` alone. `counted` is a `Bool` made on each side of
/// its `||` and tested by both of the `&&`s after it. `main` takes `k`, and
/// counts every kind when a second argument is given.
const OPENS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn opens(i: Int, k: Int, depth: Int, bracesOnly: Bool): Int {
  if (i >= k) {
    depth
  } else {
    let t = i * 7 % 6;
    let counted = bracesOnly == false || t == 0 || t == 4;
    if (counted && t < 3) {
      opens(i + 1, k, depth + 1, bracesOnly)
    } else if (counted && t > 3) {
      opens(i + 1, k, depth - 2, bracesOnly)
    } else {
      opens(i + 1, k, depth, bracesOnly)
    }
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let k = args.first().andThen(fn(s) => s.toInt()).withDefault(0);
  io.println(ctx, "${opens(0, k, 0, args.length() < 2)}").mapErr(fn(_e) => "stdout")
}
"#;

/// What [`OPENS`] prints for `k` steps.
fn opens_answer(k: i64, braces_only: bool) -> String {
    let depth: i64 = (0..k)
        .map(|i| {
            let t = i * 7 % 6;
            let counted = !braces_only || t == 0 || t == 4;
            if counted && t < 3 {
                1
            } else if counted && t > 3 {
                -2
            } else {
                0
            }
        })
        .sum();
    format!("{depth}\n")
}

/// **A `Bool` made on each side of a test answers every later test of it**,
/// on each side.
#[test]
fn a_bool_made_on_each_side_answers_every_later_test() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("bool-joins-opens", OPENS);
        for k in [0, 1, 6, 100] {
            for braces_only in [true, false] {
                let mut args = vec![k.to_string()];
                if !braces_only {
                    args.push("all".to_string());
                }
                let ran = ran_command(heap_checked(Command::new(&binary).args(&args)));
                assert_eq!(ran.status, 0, "{backend} {args:?}: {}", ran.stderr);
                assert_eq!(
                    ran.stdout,
                    opens_answer(k, braces_only),
                    "{backend} {args:?}: {}",
                    ran.stderr
                );
            }
        }
    }
}
