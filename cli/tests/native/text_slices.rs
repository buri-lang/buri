//! Text cut into slices, read a character at a time, and pushed onto lists,
//! natively, on every native backend built in: what each answers, at every
//! edge, and what a step costs, counted rather than timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// `main` takes the mode and a count `n`, and builds the text `ab<n>cdefgh`.
/// `answers` prints nine slices of each of five strings (that text, a
/// literal, two with characters outside ASCII, and the empty one), each with
/// its length; then the text cut into four-character pieces, and two lists
/// pushed onto after a `take` left them shorter. `reads` reads a line a
/// character at a time `n` times; `pushes` pushes the text ten times onto an
/// empty list `n` times; `slices` cuts a line into ten pieces, pushing each,
/// `n` times.
const TEXT: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn shown<C: Allocator>(ctx: C, s: Str, lo: Int, hi: Int): Str {
  str.format(ctx, "[${s.slice(lo, hi)}]${s.slice(lo, hi).length()}")
}

fn cuts<C: Allocator>(ctx: C, s: Str): Str {
  [[0, 0], [0, 3], [2, 5], [-3, 2], [3, 1], [4, 99], [-5, -1], [99, 100], [0, 99]].foldCtx(ctx, fn(c, acc: Str, p) => acc.concat(c, shown(c, s, p.getOr(0, 0), p.getOr(1, 0))).concat(c, " "), "")
}

fn joined<C: Allocator>(ctx: C, xs: [Str]): Str {
  xs.foldCtx(ctx, fn(c, acc: Str, x) => acc.concat(c, "<").concat(c, x).concat(c, ">"), "")
}

fn pieces<C: Allocator>(ctx: C, line: Str, i: Int, acc: [Str]): [Str] {
  if (i + 4 > line.length()) { acc } else { pieces(ctx, line, i + 4, acc.push(ctx, line.slice(i, i + 4))) }
}

fn copies<C: Allocator>(ctx: C, line: Str, i: Int, acc: [Str]): [Str] {
  if (i >= 10) { acc } else { copies(ctx, line, i + 1, acc.push(ctx, line)) }
}

fn pushes<C: Allocator>(ctx: C, line: Str, i: Int, n: Int, total: Int): Int {
  if (i >= n) { total } else { pushes(ctx, line, i + 1, n, total + copies(ctx, line, 0, []).length()) }
}

fn slices<C: Allocator>(ctx: C, line: Str, i: Int, n: Int, total: Int): Int {
  if (i >= n) { total } else { slices(ctx, line, i + 1, n, total + pieces(ctx, line, 0, []).length()) }
}

fn codes(line: Str, i: Int, acc: Int): Int {
  match (line.charAt(i)) {
    .None => acc,
    .Some(c) => codes(line, i + 1, acc + if (c.isSpace()) { 1 } else { 2 }),
  }
}

fn reads(line: Str, i: Int, n: Int, total: Int): Int {
  if (i >= n) { total } else { reads(line, i + 1, n, (total + codes(line, 0, 0)) % 1000000) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let n = args.get(1).andThen(fn(s) => s.toInt()).withDefault(0);
  let built = str.format(ctx, "ab${n}cdefgh");
  let answer = match (args.first()) {
    .Some("answers") => [
      cuts(ctx, "hello"),
      cuts(ctx, built),
      cuts(ctx, "héllo"),
      cuts(ctx, "a😀bcd"),
      cuts(ctx, ""),
      joined(ctx, pieces(ctx, built, 0, [])),
      joined(ctx, pieces(ctx, built, 0, ["x", "y", "z"]).take(ctx, 2).push(ctx, built.slice(1, 3)).push(ctx, "w")),
      joined(ctx, ["p", "q"].push(ctx, "r").push(ctx, built).take(ctx, 1).push(ctx, "s")),
    ].foldCtx(ctx, fn(c, acc: Str, x) => acc.concat(c, x).concat(c, "\n"), ""),
    .Some("slices") => str.format(ctx, "${slices(ctx, "the quick brown fox jumps over lazy dogs", 0, n, 0)}"),
    .Some("reads") => str.format(ctx, "${reads("the quick brown fox jumps over lazy dogs", 0, n, 0)}"),
    .Some("pushes") => str.format(ctx, "${pushes(ctx, built, 0, n, 0)}"),
    _ => "0",
  };
  io.println(ctx, answer).mapErr(fn(_e) => "stdout")
}
"#;

/// What `answers 7` prints.
const ANSWERS: &str = concat!(
    "[]0 [hel]3 [llo]3 [he]2 []0 [o]1 []0 []0 [hello]5 \n",
    "[]0 [ab7]3 [7cd]3 [ab]2 []0 [defgh]5 []0 []0 [ab7cdefgh]9 \n",
    "[]0 [hél]3 [llo]3 [hé]2 []0 [o]1 []0 []0 [héllo]5 \n",
    "[]0 [a😀b]3 [bcd]3 [a😀]2 []0 [d]1 []0 []0 [a😀bcd]5 \n",
    "[]0 []0 []0 []0 []0 []0 []0 []0 []0 \n",
    "<ab7c><defg>\n",
    "<x><y><b7><w>\n",
    "<p><s>\n",
    "\n",
);

/// **A slice answers the same on ASCII text as on any other.** A start below
/// zero counts from zero, an end before the start or a start past the end is
/// the empty string, and an end past the end stops there. Text with a
/// two-byte or an astral character counts characters, not bytes. A push onto
/// a list a `take` made shorter keeps every string it pushes. Under the heap
/// check.
#[test]
fn a_slice_answers_the_same_on_ascii_text() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("text-slices-answers", TEXT);
        let ran = ran_command(heap_checked(
            std::process::Command::new(&binary).args(["answers", "7"]),
        ));
        assert_eq!(ran.status, 0, "{backend}: {}", ran.stderr);
        assert_eq!(ran.stdout, ANSWERS, "{backend}");
    }
}

/// The instructions a step of `mode` may cost on the release backend, with
/// how many steps to count.
///
/// - `reads`: 946 before `charAt` on ASCII text answered its character in
///   registers, 906 after.
/// - `pushes`: 1,919 before a push of a string tested in line that the
///   slot past the list's end is free, 1,579 after.
/// - `slices`: 1,950 before a slice of ASCII text was made in line, 1,465
///   after.
///
/// Each bound sits about halfway.
const BOUNDS: [(&str, u64, u64); 3] = [
    ("reads", 500_000, 926),
    ("pushes", 100_000, 1_750),
    ("slices", 100_000, 1_700),
];

/// **On ASCII text, a slice, a character read, and a push of a string make
/// no call on the release backend.** An ASCII string's characters are its
/// bytes, so a slice is the same text at an offset, and a character is a
/// byte. A push of a string onto a list held alone needs only the slot past
/// its end to be free, which a few loads answer. Only the release backend is
/// bounded.
#[test]
fn an_ascii_slice_read_and_push_make_no_call() {
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("text-slices-costs", TEXT);
        for (mode, steps, bound) in BOUNDS {
            let want = match mode {
                "reads" => format!("{}\n", 73 * steps % 1_000_000),
                _ => format!("{}\n", 10 * steps),
            };
            let (n, _) = per_op(backend, &binary, mode, &[&steps.to_string()], steps, &want);
            eprintln!("{backend}, {mode}: {n:?} instructions a step");
            if let Some(n) = n.filter(|&n| backend == "llvm" && n > bound) {
                failures.push(format!(
                    "{backend} {mode}: {n} instructions a step, over {bound}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
