//! Text read a character at a time and split into words, natively, on every
//! native backend built in: `charAt` and `isSpace` on ASCII text and text
//! that isn't, at every index, and what one `words` costs, counted rather than
//! timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// `main` takes the mode and a count. `answers` prints, for four strings,
/// every `charAt` from two before the start to two past the end, as the
/// character's number with `s` when it is a space; then `isSpace` of every
/// space JavaScript's `\s` matches and the characters beside them; then three
/// splits into words. `words` splits a nine-word line a step and prints how
/// many words it found.
const WORDS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn at<C: Allocator>(ctx: C, s: Str, i: Int): Str {
  match (s.charAt(i)) {
    .None => "-",
    .Some(c) => str.format(ctx, "${c.toU32()}${if (c.isSpace()) { "s" } else { "" }}"),
  }
}

fn chars<C: Allocator>(ctx: C, s: Str): Str {
  list.range(ctx, -2, s.length() + 2).foldCtx(ctx, fn(c, acc: Str, i) => acc.concat(c, at(c, s, i)).concat(c, " "), "")
}

fn spaces<C: Allocator>(ctx: C): Str {
  let s = "\u{0}\u{8}\u{9}\u{a}\u{b}\u{c}\u{d}\u{e}\u{1f}\u{20}\u{21}\u{7f}\u{80}\u{85}\u{a0}\u{1680}\u{2000}\u{200a}\u{200b}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}\u{10ffff}";
  list.range(ctx, 0, s.length()).foldCtx(ctx, fn(c, acc: Str, i) => acc.concat(c, match (s.charAt(i)) { .None => "-", .Some(ch) => if (ch.isSpace()) { "1" } else { "0" } }), "")
}

fn joined<C: Allocator>(ctx: C, xs: [Str]): Str {
  xs.foldCtx(ctx, fn(c, acc: Str, x) => acc.concat(c, "[").concat(c, x).concat(c, "]"), "")
}

fn count<C: Allocator>(ctx: C, line: Str, i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc } else { count(ctx, line, i + 1, n, acc + line.words(ctx).length()) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let n = args.get(1).andThen(fn(s) => s.toInt()).withDefault(0);
  let answer = match (args.first()) {
    .Some("answers") => [
      chars(ctx, "a b\tc"),
      chars(ctx, "héllo wörld"),
      chars(ctx, "a😀b"),
      chars(ctx, ""),
      spaces(ctx),
      joined(ctx, "  the quick\tbrown\n fox  ".words(ctx)),
      joined(ctx, "a\u{3000}b\u{a0}c\u{2028}d e".words(ctx)),
      joined(ctx, "héllo  wörld 😀".words(ctx)),
    ].foldCtx(ctx, fn(c, acc: Str, x) => acc.concat(c, x).concat(c, "\n"), ""),
    .Some("words") => str.format(ctx, "${count(ctx, "the quick brown fox jumps over the lazy dog", 0, n, 0)}"),
    _ => "0",
  };
  io.println(ctx, answer).mapErr(fn(_e) => "stdout")
}
"#;

/// What `answers` prints.
const ANSWERS: &str = concat!(
    "- - 97 32s 98 9s 99 - - \n",
    "- - 104 233 108 108 111 32s 119 246 114 108 100 - - \n",
    "- - 97 128512 98 - - \n",
    "- - - - \n",
    "00111110010000111101111110\n",
    "[the][quick][brown][fox]\n",
    "[a][b][c][d][e]\n",
    "[héllo][wörld][😀]\n",
    "\n",
);

/// **`charAt` and `isSpace` answer the same on ASCII text as on any other.**
/// An index before the start or past the end is no character. Text with a
/// two-byte or an astral character counts characters, not bytes. Every
/// Unicode space splits words, and U+0085 and U+200B don't, as in
/// JavaScript. Under the heap check.
#[test]
fn a_character_read_answers_the_same_on_ascii_text() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("ascii-reads-answers", WORDS);
        let ran = ran_command(heap_checked(
            std::process::Command::new(&binary).args(["answers", "0"]),
        ));
        assert_eq!(ran.status, 0, "{backend}: {}", ran.stderr);
        assert_eq!(ran.stdout, ANSWERS, "{backend}");
    }
}

/// **On ASCII text, `charAt` and `isSpace` make no call on the release
/// backend.** An ASCII string's characters are its bytes, so the release
/// backend reads the byte in line, and the runtime walks only text that
/// isn't ASCII. `isSpace` below 0x80 is a compare in line.
///
/// In instructions a split of the nine-word line on the release backend, a
/// step went from 8,737 to 3,224, then to 2,482 once a slice of ASCII text
/// and a push of a string went in line too. The bound sits about halfway
/// from 3,224. Only the release backend is bounded.
#[test]
fn an_ascii_character_read_makes_no_call() {
    const STEPS: u64 = 100_000;
    const BOUND: u64 = 2_850;
    let steps = STEPS.to_string();
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("ascii-reads-costs", WORDS);
        let want = format!("{}\n", 9 * STEPS);
        let (n, _) = per_op(backend, &binary, "words", &[&steps], STEPS, &want);
        eprintln!("{backend}, words: {n:?} instructions a step");
        if let Some(n) = n.filter(|&n| backend == "llvm" && n > BOUND) {
            failures.push(format!(
                "{backend} words: {n} instructions a step, over {BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
