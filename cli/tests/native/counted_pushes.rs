//! Loops that count down to zero and push onto a list once a trip,
//! natively: what they answer when the list's room is set aside on the way
//! in, and how many blocks building such lists takes, counted rather than
//! timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// The loops, shared by the program and the `buri test` source. The first
/// ones count down by one and push once a trip, onto lists of numbers, text
/// and records. The rest don't fit that shape: a step of two, a guard that
/// isn't `== 0`, one on a computed value, a loop that can stop early, one
/// that keeps every list it grows, one that grows two lists that are one,
/// one that pushes onto a list it never passes on, a step of two to `== 0`,
/// a count taken from another number, and two loops that stop early with the
/// list they have. Last, a loop that keeps each list it pushes onto another,
/// one that reads each list it pushes before the next trip, one that passes
/// each list it pushes on as two parameters, and one that also picks it on one
/// side of a branch.
const LOOPS: &str = r#"
struct Point {
    x: Int,
    name: Str,
}

fn ints<C: Allocator>(ctx: C, seed: Int, left: Int, acc: [Int]): [Int] {
    if (left == 0) { acc } else { ints(ctx, seed * 3 % 11, left - 1, acc.push(ctx, seed)) }
}

fn texts<C: Allocator>(ctx: C, left: Int, acc: [Str]): [Str] {
    if (left == 0) { acc } else { texts(ctx, left - 1, acc.push(ctx, str.format(ctx, "t${left}"))) }
}

fn points<C: Allocator>(ctx: C, left: Int, acc: [Point]): [Point] {
    if (left == 0) {
        acc
    } else {
        points(ctx, left - 1, acc.push(ctx, Point { x: left, name: str.format(ctx, "p${left}") }))
    }
}

fn byTwo<C: Allocator>(ctx: C, left: Int, acc: [Int]): [Int] {
    if (left <= 0) { acc } else { byTwo(ctx, left - 2, acc.push(ctx, left)) }
}

fn toOne<C: Allocator>(ctx: C, left: Int, acc: [Int]): [Int] {
    if (left == 1) { acc } else { toOne(ctx, left - 1, acc.push(ctx, left)) }
}

fn halved<C: Allocator>(ctx: C, left: Int, acc: [Int]): [Int] {
    if (left / 2 == 0) { acc } else { halved(ctx, left - 1, acc.push(ctx, left)) }
}

fn untilBig<C: Allocator>(ctx: C, left: Int, acc: [Int]): [Int] {
    if (left == 0) {
        acc
    } else if (acc.length() > 2) {
        acc.push(ctx, 0)
    } else {
        untilBig(ctx, left - 1, acc.push(ctx, left))
    }
}

fn kept<C: Allocator>(ctx: C, left: Int, acc: [Int], all: [[Int]]): [[Int]] {
    if (left == 0) { all } else { kept(ctx, left - 1, acc.push(ctx, left), all.push(ctx, acc)) }
}

fn both<C: Allocator>(ctx: C, left: Int, xs: [Int], ys: [Int]): Int {
    if (left == 0) {
        xs.length() * 10 + ys.length()
    } else {
        both(ctx, left - 1, xs.push(ctx, left), ys.push(ctx, left * 2))
    }
}

fn evens<C: Allocator>(ctx: C, left: Int, acc: [Int]): [Int] {
    if (left == 0) { acc } else { evens(ctx, left - 2, acc.push(ctx, left)) }
}

fn trailing<C: Allocator>(ctx: C, left: Int, m: Int, acc: [Int]): [Int] {
    if (left == 0) { acc } else { trailing(ctx, m - 1, m - 1, acc.push(ctx, left)) }
}

fn stopped<C: Allocator>(ctx: C, left: Int, acc: [Int]): [Int] {
    if (left == 0) {
        acc
    } else if (acc.length() > 2) {
        acc
    } else {
        stopped(ctx, left - 1, acc.push(ctx, left))
    }
}

fn either<C: Allocator>(ctx: C, left: Int, acc: [Int]): [Int] {
    if (left == 0 || acc.length() > 1) { acc } else { either(ctx, left - 1, acc.push(ctx, left)) }
}

fn grownKept<C: Allocator>(ctx: C, left: Int, acc: [Int], all: [[Int]]): [[Int]] {
    if (left == 0) {
        all
    } else {
        let longer = acc.push(ctx, left);
        grownKept(ctx, left - 1, longer, all.push(ctx, longer))
    }
}

fn lengths<C: Allocator>(ctx: C, left: Int, acc: [Int], total: Int): Int {
    if (left == 0) {
        total + acc.getOr(0, 0)
    } else {
        let longer = acc.push(ctx, left);
        lengths(ctx, left - 1, longer, total + longer.length() + longer.getOr(longer.length() - 1, 0))
    }
}

fn twice<C: Allocator>(ctx: C, left: Int, acc: [Int], seen: [Int]): [[Int]] {
    if (left == 0) {
        [acc, seen]
    } else {
        let longer = acc.push(ctx, left);
        twice(ctx, left - 1, longer, longer)
    }
}

fn shown<C: Allocator>(ctx: C, left: Int, acc: [Int], total: Int): Int {
    if (left == 0) {
        total + acc.length()
    } else {
        let longer = acc.push(ctx, left);
        let seen = if (left > 2) { longer } else { [0] };
        shown(ctx, left - 1, longer, total * 10 + seen.length())
    }
}

fn dropped<C: Allocator>(ctx: C, left: Int, acc: [Int]): Int {
    if (left == 0) {
        acc.length()
    } else {
        let longer = acc.push(ctx, left);
        dropped(ctx, left - 1, if (longer.length() > 1) { acc } else { longer })
    }
}
"#;

/// What the `buri test` source imports.
const PRELUDE: &str = r#"from "core/str" import * as str;
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };
"#;

/// The answers, one per line of [`WANT`]: lists of numbers built from
/// nothing, from a list held once, from one held after the loop too, and with
/// no trips; text and records; then the loops of other shapes, a pushed
/// list pushed onto again after its loop, three more loops of other shapes,
/// the pushed lists kept and read, and loops that pass the pushed list on
/// twice, and pick it on one side of a branch.
const ANSWERS: &str = r#"
fn answers<C: Allocator>(ctx: C): [Str] {
    let start = [7, 8].push(ctx, 9);
    let shared = [5, 6].push(ctx, 4);
    let grown = ints(ctx, 2, 3, shared);
    let pair = [1, 2];
    [
        str.format(ctx, "${ints(ctx, 1, 5, [])} ${ints(ctx, 4, 2, start)} ${ints(ctx, 3, 0, [])}"),
        str.format(ctx, "${grown} ${shared}"),
        str.format(ctx, "${texts(ctx, 3, [])} ${texts(ctx, 2, ["a"])}"),
        str.format(ctx, "${points(ctx, 2, []).map(ctx, fn(p) => p.x)} ${points(ctx, 1, []).map(ctx, fn(p) => p.name)}"),
        str.format(ctx, "${byTwo(ctx, 5, [])} ${toOne(ctx, 4, [])} ${halved(ctx, 5, [])}"),
        str.format(ctx, "${untilBig(ctx, 9, [])} ${untilBig(ctx, 2, [])} ${kept(ctx, 2, [], [])}"),
        str.format(ctx, "${both(ctx, 3, pair, pair)} ${dropped(ctx, 4, [])} ${pair}"),
        str.format(ctx, "${ints(ctx, 5, 3, []).push(ctx, 0).push(ctx, 1)}"),
        str.format(ctx, "${evens(ctx, 4, [])} ${trailing(ctx, 3, 3, [])} ${stopped(ctx, 9, [])} ${either(ctx, 9, [])}"),
        str.format(ctx, "${grownKept(ctx, 3, [], [])} ${grownKept(ctx, 1, start, [])} ${lengths(ctx, 4, [9], 0)} ${twice(ctx, 3, [], [0])} ${shown(ctx, 4, [], 0)}"),
    ]
}
"#;

/// What [`ANSWERS`] answers, line by line.
const WANT: [&str; 10] = [
    "[1, 3, 9, 5, 4] [7, 8, 9, 4, 1] []",
    "[5, 6, 4, 2, 6, 7] [5, 6, 4]",
    "[\"t3\", \"t2\", \"t1\"] [\"a\", \"t2\", \"t1\"]",
    "[2, 1] [\"p1\"]",
    "[5, 3, 1] [4, 3, 2] [5, 4, 3, 2]",
    "[9, 8, 7, 0] [2, 1] [[], [2]]",
    "55 1 [1, 2]",
    "[5, 4, 1, 0, 1]",
    "[4, 2] [3, 2, 1] [9, 8, 7] [9, 8]",
    "[[3], [3, 2], [3, 2, 1]] [[7, 8, 9, 1]] 33 [[3, 2, 1], [3, 2, 1]] 1215",
];

/// A program that prints [`ANSWERS`], one per line.
fn program() -> String {
    format!(
        "from \"core/io\" import * as io;\nfrom \"core/str\" import * as str;\n\
         from \"native\" import {{ NativeHost }};\n\
         from \"platform/effect\" import {{ Allocator }};\n{LOOPS}{ANSWERS}\n\
         export fn main(host: NativeHost): Result<(), Str> {{\n\
         \x20   io.println(host.stdout, answers(host.alloc).join(host.alloc, \"\\n\")).mapErr(fn(_e) => \"stdout\")\n}}\n"
    )
}

/// **The same loops answer the same in a program `buri build --release`
/// made.** Under the heap check.
#[test]
fn counted_push_loops_answer_the_same_when_built_by_the_cli() {
    if crate::e2e::build_modes().iter().all(|(b, _)| *b != "llvm") {
        return;
    }
    let (_dir, binary) =
        crate::shared::buri_built("native-counted-pushes", "cli", &program(), &["--release"]);
    let ran = ran_command(heap_checked(&mut std::process::Command::new(&binary)));
    assert_eq!(ran.status, 0, "{}", ran.stderr);
    assert_eq!(ran.stdout, format!("{}\n", WANT.join("\n")));
}

/// **A loop that pushes a known number of times answers as it would without
/// its room set aside**, natively, on every backend: lists of numbers, text
/// and records, from nothing, from a list held once and from one held after
/// the loop too, and loops of other shapes. Text elements are released once
/// each. Under the heap check.
#[test]
fn a_counted_push_loop_answers_as_without_its_room_set_aside() {
    let program = program();
    let want = format!("{}\n", WANT.join("\n"));
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("counted-pushes", &program);
        let ran = ran_command(heap_checked(&mut std::process::Command::new(&binary)));
        assert_eq!(ran.status, 0, "{backend}: {}", ran.stderr);
        assert_eq!(ran.stdout, want, "{backend}");
    }
}

/// **The same loops answer the same through `buri test`**, on every backend,
/// in release and on JavaScript. Under the heap check.
#[test]
fn counted_push_loops_answer_the_same_under_buri_test() {
    let want: Vec<String> = WANT.iter().map(|w| format!("{w:?}")).collect();
    let test = format!(
        "{LOOPS}{ANSWERS}\ntest \"counted push loops\" {{\n\
         \x20   let ctx = context {{ Allocator: alloc() }};\n\
         \x20   assert.equal(answers(ctx), [{}]);\n}}\n",
        want.join(", ")
    );
    crate::match_moves::passes_with("counted-pushes-cli", PRELUDE, &test, 1);
}

/// `main` takes a mode and a count `n`. In the `words` mode it builds `n`
/// lists of ten numbers, each in a loop that counts down and pushes once a
/// trip, and adds up each one's length and last number. In `long` it builds
/// one such list of `n` numbers and prints its length. In `none` it does
/// nothing.
const BUILDS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn word<C: Allocator>(ctx: C, seed: Int, left: Int, acc: [Int]): [Int] {
  if (left == 0) { acc } else { word(ctx, seed + 1, left - 1, acc.push(ctx, seed % 7)) }
}

fn words<C: Allocator>(ctx: C, i: Int, n: Int, total: Int): Int {
  if (i >= n) {
    total
  } else {
    let w = word(ctx, i, 10, []);
    words(ctx, i + 1, n, total + w.length() + w.getOr(9, 0))
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let n = args.get(1).andThen(fn(s) => s.toInt()).withDefault(0);
  let total = match (args.first().withDefault("")) {
    "words" => words(ctx, 0, n, 0),
    "long" => word(ctx, 0, n, []).length(),
    _ => 0,
  };
  io.println(ctx, "${total}").mapErr(fn(_e) => "stdout")
}
"#;

/// How many lists [`BUILDS`] builds in its `words` mode, and how long a list
/// it builds in its `long` mode.
const ROUNDS: u64 = 100_000;

/// How many instructions a word of [`BUILDS`] may cost in release, where
/// its pushes test nothing and its block comes straight from the allocator:
/// 347 on arm64. Setting room aside for a list from `[]` through the copying
/// path cost 395, and testing each push's count and room, and dropping the
/// list it read through the count's own test, 525.
const LLVM_WORD_BOUND: u64 = 365;

/// **A list a loop pushes a known number of times onto takes one block**,
/// in release, where the loop's entry sets the room aside, and its pushes
/// write in place without testing for it. Ten numbers took two blocks each,
/// since the first push's block holds eight; a list of 100,000 took one block
/// each time it doubled, 15. Other native builds still grow as they push: two
/// blocks a word, and 15 for the long list.
#[test]
fn a_counted_push_loop_takes_one_block() {
    let words = format!("{}\n", (0..ROUNDS).map(|i| 10 + (i + 9) % 7).sum::<u64>());
    let long = format!("{ROUNDS}\n");
    let n = ROUNDS.to_string();
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("counted-pushes-cost", BUILDS);
        let (word_bound, long_bound) = if backend == "llvm" { (1, 1) } else { (2, 15) };
        let (instructions, blocks) = per_op(backend, &binary, "words", &[&n], ROUNDS, &words);
        eprintln!("{backend} words: {instructions:?} instructions a word, {blocks} blocks");
        if let (Some(instructions), "llvm") = (instructions, backend) {
            if instructions > LLVM_WORD_BOUND {
                failures.push(format!(
                    "llvm words: {instructions} instructions a word, over {LLVM_WORD_BOUND}"
                ));
            }
        }
        if blocks > word_bound * ROUNDS {
            failures.push(format!(
                "{backend} words: {blocks} blocks for {ROUNDS} lists"
            ));
        }
        let (_, blocks) = per_op(backend, &binary, "long", &[&n], 1, &long);
        eprintln!("{backend} long: {blocks} blocks");
        if blocks > long_bound {
            failures.push(format!("{backend} long: {blocks} blocks for one list"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Count-up (`i < lim`, `i == lim`), bounds-guarded (`match (b.get(j - 1))`),
/// and fresh non-constant `[i]` literal loops: verifies exact answers on every
/// backend under heap checking AND 1 block (0 extra reallocations) in LLVM
/// release builds.
const COUNT_UP_AND_FRESH: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn upLt<C: Allocator>(ctx: C, i: Int, lim: Int, acc: [Int]): [Int] {
  if (i < lim) { upLt(ctx, i + 1, lim, acc.push(ctx, i * 2)) } else { acc }
}

fn upEq<C: Allocator>(ctx: C, i: Int, lim: Int, acc: [Int]): [Int] {
  if (i == lim) { acc } else { upEq(ctx, i + 1, lim, acc.push(ctx, i + 3)) }
}

fn byGetOff<C: Allocator>(ctx: C, src: [Int], j: Int, acc: [Int]): [Int] {
  match (src.get(j - 1)) {
    .None => acc,
    .Some(v) => byGetOff(ctx, src, j + 1, acc.push(ctx, v + j)),
  }
}

fn freshInit<C: Allocator>(ctx: C, seed: Int): [Int] {
  let base = [seed];
  let replaced = base.replaceAt(ctx, 0, seed + 10);
  replaced.push(ctx, seed + 20)
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let n = args.get(1).andThen(fn(s) => s.toInt()).withDefault(0);
  let out = match (args.first().withDefault("")) {
    "up_lt" => upLt(ctx, 0, n, []).length(),
    "up_eq" => upEq(ctx, 0, n, []).length(),
    "get_off" => {
      let src = list.range(ctx, 0, n);
      byGetOff(ctx, src, 1, []).length()
    },
    "edge" => {
      let a = upLt(ctx, 5, 3, []);
      let b = upEq(ctx, 4, 4, []);
      let c = byGetOff(ctx, [10, 20, 30], 0, []);
      let d = byGetOff(ctx, [10, 20, 30], 1, []);
      let e = freshInit(ctx, n);
      a.length() + b.length() * 10 + c.length() * 100 + d.getOr(2, 0) * 1000 + e.getOr(0, 0) + e.getOr(1, 0)
    },
    _ => 0,
  };
  io.println(ctx, "${out}").mapErr(fn(_e) => "stdout")
}
"#;

#[test]
fn count_up_and_bounds_guarded_push_loops_take_one_block() {
    let n = "10000";
    let want = "10000\n";
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("count-up-reserve", COUNT_UP_AND_FRESH);
        // Correctness including edge cases (`start > lim`, `j - 1 < 0`, fresh `[seed]`) under heap check.
        let ran = ran_command(heap_checked(
            std::process::Command::new(&binary).args(["edge", "7"]),
        ));
        // a=0, b=0, c=0, d=[11,22,33] -> d[2]=33, e=[17, 27] -> 33*1000 + 17 + 27 = 33044
        assert_eq!(ran.status, 0, "{backend}: {}", ran.stderr);
        assert_eq!(ran.stdout, "33044\n", "{backend}");

        for mode in ["up_lt", "up_eq"] {
            let (_, blocks) = per_op(backend, &binary, mode, &[n], 1, want);
            eprintln!("{backend} {mode}: {blocks} blocks");
            if backend == "llvm" && blocks > 1 {
                failures.push(format!("{backend} {mode}: {blocks} blocks, want <= 1"));
            }
        }
        // `get_off` allocates `src` (1 block) + reserved output (1 block) = 2 blocks total.
        let (_, blocks) = per_op(backend, &binary, "get_off", &[n], 1, want);
        eprintln!("{backend} get_off: {blocks} blocks");
        if backend == "llvm" && blocks > 2 {
            failures.push(format!("{backend} get_off: {blocks} blocks, want <= 2"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Exercises count-up, count-down, bounds-guarded, rejected loop shapes,
/// fresh/immortal/zero-stride list literals, runtime attribute targets, and
/// `core/*` cross-unit leaf helpers through a spawned `buri build --release`.
const CLI_RELEASE_COVERAGE: &str = r#"
from "core/bytes" import * as bytes;
from "core/character" import * as _ch;
from "core/hash" import * as hash;
from "core/io" import * as io;
from "core/math" import * as math;
from "core/queue" import * as queue;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout };

// Count-down variants and rejections.
fn downLe<C: Allocator>(ctx: C, n: Int, acc: [Int]): [Int] {
  if (n <= 0) { acc } else { downLe(ctx, n - 1, acc.push(ctx, n)) }
}
fn downGt<C: Allocator>(ctx: C, n: Int, acc: [Int]): [Int] {
  if (n > 0) { downGt(ctx, n - 1, acc.push(ctx, n)) } else { acc }
}
fn downNe<C: Allocator>(ctx: C, n: Int, acc: [Int]): [Int] {
  if (n != 0) { downNe(ctx, n - 1, acc.push(ctx, n)) } else { acc }
}
fn downBadOp<C: Allocator>(ctx: C, n: Int, acc: [Int]): [Int] {
  if (n < 0) { acc } else { downBadOp(ctx, n - 1, acc.push(ctx, n)) }
}

// Count-up lhs/rhs variants, const bound, commutative `1 + i`, and rejections.
fn upGe<C: Allocator>(ctx: C, i: Int, lim: Int, acc: [Int]): [Int] {
  if (i >= lim) { acc } else { upGe(ctx, i + 1, lim, acc.push(ctx, i)) }
}
fn upNe<C: Allocator>(ctx: C, i: Int, lim: Int, acc: [Int]): [Int] {
  if (i != lim) { upNe(ctx, i + 1, lim, acc.push(ctx, i)) } else { acc }
}
fn upConst<C: Allocator>(ctx: C, i: Int, acc: [Int]): [Int] {
  if (i == 4) { acc } else { upConst(ctx, 1 + i, acc.push(ctx, i)) }
}
fn upBadOp<C: Allocator>(ctx: C, i: Int, lim: Int, acc: [Int]): [Int] {
  if (i <= lim) { upBadOp(ctx, i + 1, lim, acc.push(ctx, i)) } else { acc }
}
fn upRhsEq<C: Allocator>(ctx: C, i: Int, lim: Int, acc: [Int]): [Int] {
  if (lim == i) { acc } else { upRhsEq(ctx, i + 1, lim, acc.push(ctx, i)) }
}
fn upRhsLe<C: Allocator>(ctx: C, i: Int, lim: Int, acc: [Int]): [Int] {
  if (lim <= i) { acc } else { upRhsLe(ctx, i + 1, lim, acc.push(ctx, i)) }
}
fn upRhsGt<C: Allocator>(ctx: C, i: Int, lim: Int, acc: [Int]): [Int] {
  if (lim > i) { upRhsGt(ctx, i + 1, lim, acc.push(ctx, i)) } else { acc }
}
fn upRhsNe<C: Allocator>(ctx: C, i: Int, lim: Int, acc: [Int]): [Int] {
  if (lim != i) { upRhsNe(ctx, i + 1, lim, acc.push(ctx, i)) } else { acc }
}
fn upRhsBadOp<C: Allocator>(ctx: C, i: Int, lim: Int, acc: [Int]): [Int] {
  if (lim < i) { acc } else { upRhsBadOp(ctx, i + 1, lim, acc.push(ctx, i)) }
}
fn upNeither<C: Allocator>(ctx: C, i: Int, lim: Int, acc: [Int]): [Int] {
  if (i + 1 < lim) { upNeither(ctx, i + 1, lim, acc.push(ctx, i)) } else { acc }
}
fn upStep2<C: Allocator>(ctx: C, i: Int, lim: Int, acc: [Int]): [Int] {
  if (i < lim) { upStep2(ctx, i + 2, lim, acc.push(ctx, i)) } else { acc }
}
fn upStep2Comm<C: Allocator>(ctx: C, i: Int, lim: Int, acc: [Int]): [Int] {
  if (i < lim) { upStep2Comm(ctx, 2 + i, lim, acc.push(ctx, i)) } else { acc }
}
fn upWrongVar<C: Allocator>(ctx: C, i: Int, m: Int, lim: Int, acc: [Int]): [Int] {
  if (i < lim) { upWrongVar(ctx, m + 1, m + 1, lim, acc.push(ctx, i)) } else { acc }
}
fn upMulStep<C: Allocator>(ctx: C, i: Int, lim: Int, acc: [Int]): [Int] {
  if (i < lim) { upMulStep(ctx, i * 2, lim, acc.push(ctx, i)) } else { acc }
}
fn upUnchanged<C: Allocator>(ctx: C, i: Int, lim: Int, acc: [Int]): [Int] {
  if (i < lim) { upUnchanged(ctx, lim, lim, acc.push(ctx, i)) } else { acc }
}
fn upVaryLim<C: Allocator>(ctx: C, i: Int, acc: [Int]): [Int] {
  if (i < acc.length() + 1 && i < 3) { upVaryLim(ctx, i + 1, acc.push(ctx, i)) } else { acc }
}
fn upNonInvLim<C: Allocator>(ctx: C, i: Int, lim: Int, acc: [Int]): [Int] {
  if (i < lim) { upNonInvLim(ctx, i + 1, lim - 1, acc.push(ctx, i)) } else { acc }
}

// Bounds-guarded `UpArray` variants and rejections.
fn getZero<C: Allocator>(ctx: C, src: [Int], i: Int, acc: [Int]): [Int] {
  match (src.get(i)) {
    .None => acc,
    .Some(v) => getZero(ctx, src, i + 1, acc.push(ctx, v)),
  }
}
fn getOff1<C: Allocator>(ctx: C, src: [Int], j: Int, acc: [Int]): [Int] {
  match (src.get(j - 1)) {
    .None => acc,
    .Some(v) => getOff1(ctx, src, j + 1, acc.push(ctx, v)),
  }
}
fn getVarOff<C: Allocator>(ctx: C, src: [Int], j: Int, off: Int, acc: [Int]): [Int] {
  match (src.get(j - off)) {
    .None => acc,
    .Some(v) => getVarOff(ctx, src, j + 1, off, acc.push(ctx, v)),
  }
}
fn getAddOff<C: Allocator>(ctx: C, src: [Int], j: Int, acc: [Int]): [Int] {
  match (src.get(j + 1)) {
    .None => acc,
    .Some(v) => getAddOff(ctx, src, j + 1, acc.push(ctx, v)),
  }
}
fn getNonParamSub<C: Allocator>(ctx: C, src: [Int], j: Int, acc: [Int]): [Int] {
  match (src.get((j + 1) - 1)) {
    .None => acc,
    .Some(v) => getNonParamSub(ctx, src, j + 1, acc.push(ctx, v)),
  }
}
fn getStep2<C: Allocator>(ctx: C, src: [Int], i: Int, acc: [Int]): [Int] {
  match (src.get(i)) {
    .None => acc,
    .Some(v) => getStep2(ctx, src, i + 2, acc.push(ctx, v)),
  }
}
fn getVaryArr<C: Allocator>(ctx: C, i: Int, acc: [Int]): [Int] {
  match (acc.get(i)) {
    .None => acc,
    .Some(v) => if (i >= 2) { acc } else { getVaryArr(ctx, i + 1, acc.push(ctx, v)) },
  }
}

// Non-I64/U64/non-Binary guards and structural rejections.
fn u64Ge<C: Allocator>(ctx: C, u: U64, lim: U64, acc: [Int]): [Int] {
  if (u >= lim) { acc } else { u64Ge(ctx, u + 1, lim, acc.push(ctx, 1)) }
}
fn u64Eq<C: Allocator>(ctx: C, u: U64, lim: U64, acc: [Int]): [Int] {
  if (u == lim) { acc } else { u64Eq(ctx, u + 1, lim, acc.push(ctx, 1)) }
}
fn f64Lt<C: Allocator>(ctx: C, x: Float, acc: [Int]): [Int] {
  if (x < 2.0) { f64Lt(ctx, x + 1.0, acc.push(ctx, 1)) } else { acc }
}
fn boolParam<C: Allocator>(ctx: C, done: Bool, acc: [Int]): [Int] {
  if (done) { acc } else { boolParam(ctx, true, acc.push(ctx, 1)) }
}
fn boolNot<C: Allocator>(ctx: C, go: Bool, acc: [Int]): [Int] {
  if (!go) { acc } else { boolNot(ctx, false, acc.push(ctx, 1)) }
}
fn revGuard<C: Allocator>(ctx: C, i: Int, lim: Int, acc: [Int]): [Int] {
  if (i == lim) { revGuard(ctx, i + 1, lim, acc.push(ctx, i)) } else { acc }
}
fn orBody<C: Allocator>(ctx: C, i: Int, lim: Int, extra: Bool, acc: [Int]): [Int] {
  if (i < lim || extra) { orBody(ctx, i + 1, lim, false, acc.push(ctx, i)) } else { acc }
}
fn pushBeforeGuard<C: Allocator>(ctx: C, i: Int, lim: Int, acc: [Int]): [Int] {
  let next = acc.push(ctx, i);
  if (i == lim) { next } else { pushBeforeGuard(ctx, i + 1, lim, next) }
}

// Fresh non-const, immortal const, non-scalar, and zero-stride `MakeArray`.
fn arrayShapes<C: Allocator>(ctx: C, x: Int): Int {
  let fresh = [x].replaceAt(ctx, 0, x + 1).push(ctx, x + 2);
  let imm = [1, 2];
  let units = [()];
  let strs = [str.fromInt(ctx, x)];
  fresh.length() + imm.length() + units.length() + strs.length()
}

// Runtime attribute targets (`decorate_rt`) and `core/*` leaf helpers (`linkage`).
fn rtAndCore<C: Allocator>(ctx: C, a: I128, b: I128, s: Str): Int {
  let q = (a / b).toI64().withDefault(0);
  let fl = if (math.floor(2.7) == 2.0 && !math.isNan(1.0)) { 1 } else { 0 };
  let ch = match ('a'.compare('b')) { .Less => 1, _ => 0 };
  let up = if ('a'.toUpper() == 'A') { 1 } else { 0 };
  let dg = '5'.toDigit(10).withDefault(0);
  let st = if (s.startsWith("1") && s.compare("2") == .Less) { 1 } else { 0 };
  let sl = s.length();
  let pi = s.toInt().withDefault(0);
  let cr = if (hash.crc32c([1, 2, 3, 4]) > 0) { 1 } else { 0 };
  let be = bytes.toU32BigEndian([0, 0, 0, 9], 0).withDefault(0).toI64();
  let q0 = queue.empty<Int>().push(ctx, 7);
  let (qv0, _) = q0.pop(ctx);
  let qv = qv0.withDefault(0);
  q + fl + ch + up + dg + st + sl + pi + cr + be + qv
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let src = [10, 20, 30];
  let total =
    downLe(ctx, 2, []).length()
    + downGt(ctx, 2, []).length()
    + downNe(ctx, 2, []).length()
    + downBadOp(ctx, 0, []).length()
    + upGe(ctx, 0, 2, []).length()
    + upNe(ctx, 0, 2, []).length()
    + upConst(ctx, 0, []).length()
    + upBadOp(ctx, 0, 1, []).length()
    + upRhsEq(ctx, 0, 2, []).length()
    + upRhsLe(ctx, 0, 2, []).length()
    + upRhsGt(ctx, 0, 2, []).length()
    + upRhsNe(ctx, 0, 2, []).length()
    + upRhsBadOp(ctx, 0, 1, []).length()
    + upNeither(ctx, 0, 3, []).length()
    + upStep2(ctx, 0, 4, []).length()
    + upStep2Comm(ctx, 0, 4, []).length()
    + upWrongVar(ctx, 0, 0, 2, []).length()
    + upMulStep(ctx, 1, 4, []).length()
    + upUnchanged(ctx, 0, 2, []).length()
    + upVaryLim(ctx, 0, []).length()
    + upNonInvLim(ctx, 0, 4, []).length()
    + getZero(ctx, src, 0, []).length()
    + getOff1(ctx, src, 1, []).length()
    + getVarOff(ctx, src, 1, 1, []).length()
    + getAddOff(ctx, src, 0, []).length()
    + getNonParamSub(ctx, src, 0, []).length()
    + getStep2(ctx, src, 0, []).length()
    + getVaryArr(ctx, 0, [1]).length()
    + u64Ge(ctx, 0, 2, []).length()
    + u64Eq(ctx, 0, 2, []).length()
    + f64Lt(ctx, 0.0, []).length()
    + boolParam(ctx, false, []).length()
    + boolNot(ctx, true, []).length()
    + revGuard(ctx, 2, 2, []).length()
    + orBody(ctx, 2, 2, true, []).length()
    + pushBeforeGuard(ctx, 0, 2, []).length()
    + arrayShapes(ctx, 5)
    + rtAndCore(ctx, 10, 2, "12");
  io.println(ctx, "${total}").mapErr(fn(_e) => "stdout")
}
"#;

#[test]
fn count_up_and_attrs_paths_via_cli() {
    if crate::e2e::build_modes().iter().all(|(b, _)| *b != "llvm") {
        return;
    }
    let (_dir, binary) = crate::shared::buri_built(
        "native-counted-pushes-cli",
        "cli",
        CLI_RELEASE_COVERAGE,
        &["--release"],
    );
    let ran = ran_command(heap_checked(&mut std::process::Command::new(&binary)));
    assert_eq!(ran.status, 0, "{}", ran.stderr);
    let out: i64 = ran.stdout.trim().parse().expect("printed integer total");
    assert!(out > 0, "unexpected total: {out}");
}
