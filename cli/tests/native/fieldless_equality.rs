//! A value compared with a variant that carries nothing, `x == .Variant`,
//! natively, on every native backend built in: what each way of writing it
//! answers, and what a step of such comparisons costs next to matching the
//! tag by hand, counted rather than timed.

use crate::collection_costs::steps_cost;
use crate::shared::{heap_checked, ran_command};

/// Prints one line of answers: an `Order` compared with each of its variants,
/// the literal on either side and through `!=`; an enum with payloads compared
/// with its fieldless variant; an `Option` compared with `.None`; and
/// `number.min` and `number.max`, whose bodies compare an `Order` that way.
/// The operand that prints is evaluated once.
const ANSWERS: &str = r#"
from "core/io" import * as io;
from "core/number" import * as number;
from "core/option" import { Option };
from "core/order" import { Order };
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout };

enum Shape { Empty, Dot(Int), Line(Str, Int) }
derive Equal for Shape;

fn bit(b: Bool): Str { if (b) { "1" } else { "0" } }
fn said<C: Stdout>(ctx: C, s: Shape): Shape { let _ = io.println(ctx, "once").ignore(); s }

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let o = 3.compare(2);
  let e = 2.compare(2);
  let shapes = [Shape.Empty, Shape.Dot(1), Shape.Line("a".concat(ctx, "b"), 2)];
  let s = shapes.get(2).withDefault(Shape.Empty);
  let t = shapes.get(0).withDefault(Shape.Dot(0));
  let none: Option<Int> = .None;
  let some: Option<Int> = .Some(4);
  let answers = [
    bit(o == Order.Greater), bit(o == Order.Less), bit(Order.Equal == e), bit(Order.Less == e),
    bit(o != Order.Equal), bit(e != Order.Equal),
    bit(s == Shape.Empty), bit(t == Shape.Empty), bit(Shape.Empty == said(ctx, t)),
    bit(none == Option.None), bit(some == Option.None),
    str.format(ctx, "${number.min(3, 5)} ${number.max(3, 5)}"), number.min("b", "a"),
    str.format(ctx, "${number.max(2, 2)}"),
  ].join(ctx, " ");
  io.println(ctx, answers).mapErr(fn(_e) => "stdout")
}
"#;

/// **Comparing with a fieldless variant answers by the tag.** `x == .Variant`
/// is a match on `x`'s tag rather than a call of the derived equality. Under
/// the heap check, so the payload of a value compared and never walked is
/// still released.
#[test]
fn a_fieldless_variant_compares_by_its_tag() {
    let want = "once\n1 0 1 0 1 0 0 1 1 1 0 3 5 a 2\n";
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("fieldless-equality", ANSWERS);
        let ran = ran_command(heap_checked(&mut std::process::Command::new(&binary)));
        assert_eq!(ran.status, 0, "{backend}: {}", ran.stderr);
        assert_eq!(ran.stdout, want, "{backend}");
    }
}

/// `main` takes a count `n` and, `n` times, tests an `Order` and a `Shape`
/// against a fieldless variant each, and prints how many tests held. `IS(x,
/// V)` is either `x == V` or a match on `x`'s tag ([`by_hand`]).
const STEPS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/order" import { Order };
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

enum Shape { Empty, Dot(Int), Line(Int, Int) }
derive Equal for Shape;

fn one(b: Bool): Int { if (b) { 1 } else { 0 } }

fn steps(shapes: [Shape], i: Int, n: Int, acc: Int): Int {
  if (i >= n) {
    acc
  } else {
    let o = (i % 3).compare(1);
    let s = shapes.get(i % 3).withDefault(Shape.Empty);
    steps(shapes, i + 1, n, acc + one(IS(o, Order.Greater)) + one(IS(s, Shape.Empty)))
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let n = env.arguments(ctx).first().andThen(fn(s) => s.toInt()).withDefault(0);
  let shapes = [Shape.Dot(1), Shape.Empty, Shape.Line(2, 3)];
  io.println(ctx, "${steps(shapes, 0, n, 0)}").mapErr(fn(_e) => "stdout")
}
"#;

/// [`STEPS`] with each test `x == V`.
fn compared() -> String {
    STEPS
        .replace("IS(o, Order.Greater)", "o == Order.Greater")
        .replace("IS(s, Shape.Empty)", "s == Shape.Empty")
}

/// [`STEPS`] with each test a match on the tag.
fn by_hand() -> String {
    STEPS
        .replace(
            "IS(o, Order.Greater)",
            "match (o) { .Greater => true, _ => false }",
        )
        .replace(
            "IS(s, Shape.Empty)",
            "match (s) { .Empty => true, _ => false }",
        )
}

/// The two counts of steps [`STEPS`] takes, two million apart.
const STEP_COUNTS: (u64, u64) = (100_000, 2_100_000);

/// How many tests of [`STEPS`] hold in `n` steps: an `Empty` at each step
/// `1 mod 3` and a `Greater` at each step `2 mod 3`.
fn held(n: u64) -> u64 {
    2 * (n / 3) + u64::from(n % 3 == 2)
}

/// **Comparing with a fieldless variant costs what matching its tag costs.**
/// Each test was a call of the derived equality, which matched both operands.
/// In instructions, a step of two tests cost 36 more than the matches on
/// copy-and-patch and 8 more on LLVM, now none more on either. Each bound is
/// about halfway, many times the noise of two million steps, which is under
/// one a step.
#[test]
fn a_fieldless_variant_compares_at_a_tag_matchs_cost() {
    let (fewer, more) = STEP_COUNTS;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let per = |name: &str, source: &str| {
            let binary = build(name, source);
            let n = steps_cost(backend, &binary, STEP_COUNTS, |n| format!("{}\n", held(n)));
            n.map(|n| n / (more - fewer))
        };
        let compared = per("fieldless-compared-steps", &compared());
        let by_hand = per("fieldless-by-hand-steps", &by_hand());
        eprintln!("{backend}: {compared:?} and {by_hand:?} instructions a step");
        let bound = if backend == "llvm" { 4 } else { 18 };
        if let Some((compared, by_hand)) = compared.zip(by_hand).filter(|(c, h)| *c > h + bound) {
            failures.push(format!(
                "{backend}: {compared} instructions a step through `==`, \
                 {by_hand} by a match, over {bound} apart"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
