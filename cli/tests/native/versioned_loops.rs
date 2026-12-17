//! Loops whose indices walk inside a list, natively: what they answer when
//! one test before the loop shows no index can leave the list, and when it
//! can't show that.

use crate::shared::{heap_checked, ran_command};

/// The loops, shared by the program and the `buri test` source. Each walks
/// one index up, one down or both, under a guard written each way round.
const LOOPS: &str = r#"
fn atLeast<C: Allocator>(ctx: C, xs: [Int], i: Int, j: Int): [Int] {
    if (i >= j) { xs } else {
        let a = xs.get(i).withDefault(0);
        let b = xs.get(j).withDefault(0);
        atLeast(ctx, xs.replaceAt(ctx, i, b).replaceAt(ctx, j, a), i + 1, j - 1)
    }
}

fn below<C: Allocator>(ctx: C, xs: [Int], i: Int, j: Int): [Int] {
    if (i < j) {
        let a = xs.get(i).withDefault(0);
        let b = xs.get(j).withDefault(0);
        below(ctx, xs.replaceAt(ctx, i, b).replaceAt(ctx, j, a), i + 1, j - 1)
    } else { xs }
}

fn above<C: Allocator>(ctx: C, xs: [Int], i: Int, j: Int): [Int] {
    if (j > i) {
        let a = xs.get(i).withDefault(0);
        let b = xs.get(j).withDefault(0);
        above(ctx, xs.replaceAt(ctx, i, b).replaceAt(ctx, j, a), i + 2, j - 1)
    } else { xs }
}

fn atMost<C: Allocator>(ctx: C, xs: [Int], i: Int, j: Int): [Int] {
    if (j <= i) { xs } else {
        let a = xs.get(i).withDefault(0);
        let b = xs.get(j).withDefault(0);
        atMost(ctx, xs.replaceAt(ctx, i, b).replaceAt(ctx, j, a), i, j - 1)
    }
}

fn total(xs: [Int], i: Int, n: Int, acc: Int): Int {
    if (i >= n) { acc } else { total(xs, i + 1, n, acc + xs.get(i).withDefault(100)) }
}

fn last(xs: [Int], i: Int, n: Int, acc: Int): Int {
    if (i >= n) { acc } else { last(xs, i + 1, n, acc + xs.get(n).withDefault(100)) }
}

fn skipping(xs: [Int], i: Int, n: Int, step: Int, acc: Int): Int {
    if (i >= n) { acc } else { skipping(xs, i + step, n, step, acc + xs.get(i).withDefault(100)) }
}

fn ahead(xs: [Int], i: Int, n: Int, acc: Int): Int {
    if (i >= n) { acc } else { ahead(xs, i + 1, n, acc + xs.get(i + 1).withDefault(100)) }
}

fn growing<C: Allocator>(ctx: C, xs: [Int], i: Int, n: Int): [Int] {
    if (i >= n) { xs } else { growing(ctx, xs.push(ctx, xs.get(i).withDefault(100)), i + 1, n) }
}

fn upTo(xs: [Int], i: Int, n: Int, acc: Int): Int {
    if (i == n) { acc } else { upTo(xs, i + 1, n, acc + xs.get(i).withDefault(100)) }
}

fn reversedText<C: Allocator>(ctx: C, xs: [Str], i: Int, j: Int): [Str] {
    if (i >= j) { xs } else {
        let a = xs.get(i).withDefault("-");
        let b = xs.get(j).withDefault("-");
        reversedText(ctx, xs.replaceAt(ctx, i, b).replaceAt(ctx, j, a), i + 1, j - 1)
    }
}

fn sortedAt<C: Allocator>(ctx: C, xs: [Int], i: Int, n: Int, acc: Int): Int {
    if (i >= n) { acc } else {
        let down = xs.sortBy(ctx, fn(p, q) => q.compare(p));
        sortedAt(ctx, xs, i + 1, n, acc + xs.get(i).withDefault(100) * 10 + down.get(i).withDefault(100))
    }
}

fn emptyAt(xs: [Int], i: Int, n: Int, acc: Int): Int {
    if (i >= n) { acc } else {
        emptyAt(xs, i + 1, n, acc + xs.get(i).withDefault(100) + list.empty<Int>().get(i).withDefault(1))
    }
}

fn sortFirst<C: Allocator>(ctx: C, xs: [Int], i: Int, n: Int): [Int] {
    let down = xs.sortBy(ctx, fn(p, q) => q.compare(p));
    if (i >= n) { down } else { sortFirst(ctx, down, i + 1, n) }
}

fn pastEnd(xs: [Int], i: Int, acc: Int): Int {
    if (i == 3) {
        if (acc > 50) { acc } else { pastEnd(xs, i + 1, acc + 20) }
    } else if (acc > 50) { acc } else { pastEnd(xs, i + 1, acc + xs.get(i).withDefault(100)) }
}

fn toLast(xs: [Int], i: Int, acc: Int): Int {
    if (i == xs.length() - 1) { acc } else { toLast(xs, i + 1, acc + xs.get(i).withDefault(100)) }
}

fn countTo(xs: [Int], i: Int, acc: Int): Int {
    if (i == xs.length()) { acc } else { countTo(xs, i + 1, acc + 1) }
}

fn untilBig(xs: [Int], i: Int, acc: Int): Int {
    if (i == xs.length()) { acc } else if (acc > 20) { acc } else {
        untilBig(xs, i + 1, acc + xs.get(i).withDefault(100))
    }
}

fn pastZero(xs: [Int], i: Int, acc: Int): Int {
    if (i == 0) {
        if (acc > 50) { acc } else { pastZero(xs, i - 1, acc + 20) }
    } else if (acc > 50) { acc } else { pastZero(xs, i - 1, acc + xs.get(i).withDefault(100)) }
}
"#;

/// What the `buri test` source imports.
const PRELUDE: &str = r#"from "core/list" import * as list;
from "core/str" import * as str;
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };
"#;

/// The answers, one per line of [`WANT`]: each loop with its indices inside
/// the list, then with one starting outside it at either end. Loops that
/// can't be shown in bounds too: a step that isn't a constant, an index one
/// past the counter, a list that grows, and a guard that isn't `<`. Then
/// loops beside other code: a sort inside the loop, a list made on each
/// trip, and a sort before the guard. Last, loops that go on past their
/// guard's value, whose index walks out of the list on the other side, and
/// loops counting up to the list's length less one, to it reading nothing,
/// and to it with a second way out.
const ANSWERS: &str = r#"
fn answers<C: Allocator>(ctx: C): [Str] {
    let xs = [0, 1, 2, 3, 4, 5];
    let words = [str.format(ctx, "w${xs.length()}"), str.format(ctx, "v${xs.length()}"), "u"];
    [
        str.format(ctx, "${atLeast(ctx, xs, 0, 5)} ${atLeast(ctx, xs, 1, 6)} ${atLeast(ctx, xs, -1, 3)}"),
        str.format(ctx, "${below(ctx, xs, 0, 5)} ${below(ctx, xs, 2, 8)} ${below(ctx, xs, -2, 2)}"),
        str.format(ctx, "${above(ctx, xs, 0, 5)} ${above(ctx, xs, 3, 6)} ${above(ctx, xs, -1, 1)}"),
        str.format(ctx, "${atMost(ctx, xs, 1, 4)} ${atMost(ctx, xs, 4, 6)} ${atMost(ctx, xs, -3, 0)}"),
        str.format(ctx, "${total(xs, 0, 6, 0)} ${total(xs, 3, 8, 0)} ${total(xs, -2, 2, 0)}"),
        str.format(ctx, "${last(xs, 0, 5, 0)} ${last(xs, 0, 6, 0)} ${last(xs, -1, 2, 0)}"),
        str.format(ctx, "${skipping(xs, 0, 6, 2, 0)} ${ahead(xs, 0, 6, 0)} ${upTo(xs, 1, 4, 0)}"),
        str.format(ctx, "${growing(ctx, xs, 4, 8)} ${xs}"),
        str.format(ctx, "${reversedText(ctx, words, 0, 2)} ${reversedText(ctx, words, 1, 3)} ${words}"),
        str.format(ctx, "${sortedAt(ctx, xs, 0, 3, 0)} ${sortedAt(ctx, xs, 4, 8, 0)} ${emptyAt(xs, 0, 6, 0)} ${emptyAt(xs, -1, 1, 0)} ${sortFirst(ctx, xs, 0, 2)}"),
        str.format(ctx, "${pastEnd(xs, 0, 0)} ${pastZero(xs, 2, 0)}"),
        str.format(ctx, "${toLast(xs, 0, 0)} ${toLast(xs, 2, 0)} ${countTo(xs, 0, 0)} ${countTo(xs, 4, 0)} ${untilBig(xs, 0, 0)} ${untilBig(xs, -2, 0)}"),
    ]
}
"#;

/// What [`ANSWERS`] answers, line by line.
const WANT: [&str; 12] = [
    "[5, 4, 3, 2, 1, 0] [0, 0, 5, 4, 3, 2] [2, 1, 0, 0, 4, 5]",
    "[5, 4, 3, 2, 1, 0] [0, 1, 0, 0, 0, 5] [0, 0, 0, 3, 4, 5]",
    "[5, 1, 4, 3, 2, 0] [0, 1, 2, 0, 4, 5] [0, 0, 2, 3, 4, 5]",
    "[0, 2, 3, 4, 1, 5] [0, 1, 2, 3, 5, 0] [0, 1, 2, 3, 4, 5]",
    "15 212 201",
    "25 600 6",
    "6 115 6",
    "[0, 1, 2, 3, 4, 5, 4, 5, 4, 5] [0, 1, 2, 3, 4, 5]",
    "[\"u\", \"v6\", \"w6\"] [\"w6\", \"-\", \"u\"] [\"w6\", \"v6\", \"u\"]",
    "42 2291 21 102 [5, 4, 3, 2, 1, 0]",
    "132 123",
    "10 9 6 2 15 100",
];

/// **A loop whose indices stay inside its list answers as it would with
/// every bounds check**, natively, on every backend: in bounds, starting
/// outside the list at either end, and the loops no test before them can
/// show in bounds. Text elements are released once each. Under the heap
/// check.
#[test]
fn a_loop_inside_its_list_answers_as_with_every_check() {
    let program = format!(
        "from \"core/io\" import * as io;\nfrom \"core/list\" import * as list;\n\
         from \"core/str\" import * as str;\n\
         from \"native\" import {{ NativeHost }};\n\
         from \"platform/effect\" import {{ Allocator }};\n{LOOPS}{ANSWERS}\n\
         export fn main(host: NativeHost): Result<(), Str> {{\n\
         \x20   io.println(host.stdout, answers(host.alloc).join(host.alloc, \"\\n\")).mapErr(fn(_e) => \"stdout\")\n}}\n"
    );
    let want = format!("{}\n", WANT.join("\n"));
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("versioned-loops", &program);
        let ran = ran_command(heap_checked(&mut std::process::Command::new(&binary)));
        assert_eq!(ran.status, 0, "{backend}: {}", ran.stderr);
        assert_eq!(ran.stdout, want, "{backend}");
    }
}

/// **The same loops answer the same through `buri test`**, on every backend,
/// in release and on JavaScript. Under the heap check.
#[test]
fn loops_inside_their_lists_answer_the_same_under_buri_test() {
    let want: Vec<String> = WANT.iter().map(|w| format!("{w:?}")).collect();
    let test = format!(
        "{LOOPS}{ANSWERS}\ntest \"loops inside their lists\" {{\n\
         \x20   let ctx = context {{ Allocator: alloc() }};\n\
         \x20   assert.equal(answers(ctx), [{}]);\n}}\n",
        want.join(", ")
    );
    crate::match_moves::passes_with("versioned-loops-cli", PRELUDE, &test, 1);
}
