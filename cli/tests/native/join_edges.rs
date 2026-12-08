//! A match's join is laid out ahead of its arms, so the edges into it run
//! back in the layout. Functions with such edges and no loop, and one with a
//! loop around a match, natively, on every native backend built in: what they
//! answer.

const JOINS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

enum E { A, B, C }

fn pick(i: Int): E {
  match (i % 3) { 0 => .A, 1 => .B, _ => .C }
}

fn weigh(e: E, k: Int): Int {
  let r = match (e) { .A => k + 1, .B => k * 2, .C => k + 3 };
  if (r > 1000) { r } else { weigh(pick(r), r + 5) % 1000003 + 1 }
}

fn sum(n: Int, i: Int, acc: Int): Int {
  if (i == n) {
    acc
  } else {
    let next = match (pick(i)) { .A => acc + i, .B => acc * 3 % 1000003, .C => acc + 2 * i + 1 };
    sum(n, i + 1, next)
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let n = env.arguments(ctx).first().andThen(fn(a) => a.toInt()).withDefault(0);
  io.print(ctx, str.format(ctx, "${weigh(pick(n), n)} ${sum(n, 0, 0)}\n")).mapErr(fn(_e) => "stdout")
}
"#;

/// What `main` prints for `n`, worked out here.
fn answer(n: i64) -> String {
    fn weigh(e: i64, k: i64) -> i64 {
        let r = match e {
            0 => k + 1,
            1 => k * 2,
            _ => k + 3,
        };
        if r > 1000 {
            r
        } else {
            weigh(r % 3, r + 5) % 1_000_003 + 1
        }
    }
    let sum = (0..n).fold(0i64, |acc, i| match i % 3 {
        0 => acc + i,
        1 => acc * 3 % 1_000_003,
        _ => acc + 2 * i + 1,
    });
    format!("{} {sum}\n", weigh(n % 3, n))
}

/// **A function whose only edges back are into a match's join answers
/// right, and so does a loop around a match beside it.** Every `n` up to 60,
/// and two past where the sum wraps. Under the heap check.
#[test]
fn edges_back_into_a_join_answer_right_with_and_without_a_loop() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("join-edges", JOINS);
        for n in (0..=60).chain([5_000, 200_000]) {
            let ran = crate::shared::ran_command(crate::shared::heap_checked(
                std::process::Command::new(&binary).arg(n.to_string()),
            ));
            assert_eq!(ran.status, 0, "{backend} {n}: {}", ran.stderr);
            assert_eq!(ran.stdout, answer(n), "{backend} {n}");
        }
    }
}
