//! Lists a recursive function builds and only folds then read, natively:
//! what a `length`, a `fold`, a `foldCtx` and a function handed the list
//! answer, that a list read any other way still answers the same, that an
//! effect between the list and its folds keeps its place, and that a list
//! only folds read is never built.

use crate::shared::{heap_checked, ran_command};

/// The lists, shared by the program and the `buri test` source. `answer`
/// builds the list `name` names over `0..n` with `k` and describes it.
const LISTS: &str = r#"
fn squares<C: Allocator>(ctx: C, i: Int, n: Int, k: Int, acc: [Int]): [Int] {
    if (i >= n) {
        acc
    } else {
        squares(ctx, i + 1, n, k, acc.push(ctx, i * i % 7 + k))
    }
}

fn texts<C: Allocator>(ctx: C, i: Int, n: Int, acc: [Str]): [Str] {
    if (i >= n) {
        acc
    } else {
        texts(ctx, i + 1, n, acc.push(ctx, str.fromInt(ctx, i % 13)))
    }
}

fn pairs<C: Allocator>(ctx: C, i: Int, n: Int, acc: [Int]): [Int] {
    if (i >= n) {
        acc
    } else {
        pairs(ctx, i + 1, n, acc.push(ctx, i).push(ctx, i))
    }
}

fn evens<C: Allocator>(ctx: C, i: Int, n: Int, acc: [Int]): [Int] {
    if (i >= n) {
        acc
    } else if (i % 2 == 0) {
        evens(ctx, i + 1, n, acc.push(ctx, i))
    } else {
        evens(ctx, i + 1, n, acc)
    }
}

fn forked<C: Allocator>(ctx: C, i: Int, n: Int, acc: [Int]): [Int] {
    if (i >= n) {
        acc
    } else if (i % 3 == 0) {
        forked(ctx, i + 1, n, acc.push(ctx, i))
    } else {
        forked(ctx, i + 1, n, acc.push(ctx, 0 - i))
    }
}

fn nested<C: Allocator>(ctx: C, i: Int, n: Int, acc: [Int]): [Int] {
    if (i >= n) {
        acc
    } else {
        nested(ctx, i + 1, n, acc).push(ctx, i)
    }
}

fn spun(i: Int, left: Int): Int {
    if (left == 0) {
        i
    } else {
        spun((i * 31 + 7) % 1000003, left - 1)
    }
}

fn slow<C: Allocator>(ctx: C, i: Int, n: Int, acc: [Int]): [Int] {
    if (i >= n) {
        acc
    } else {
        slow(ctx, i + 1, n, acc.push(ctx, spun(i, 40)))
    }
}

fn matched<C: Allocator>(ctx: C, i: Int, n: Int, acc: [Int]): [Int] {
    match (i >= n) {
        true => acc,
        false => matched(ctx, i + 1, n, acc.push(ctx, i * 2)),
    }
}

fn doubled(xs: [Int]): Int {
    let t = xs.fold(fn(a, x) => a + x, 0);
    t * 2
}

fn offset(n: Int, xs: [Int]): Int {
    xs.fold(fn(a, x) => a + x, n)
}

fn later(xs: [Int]): Int {
    let f = fn(j: Int) => xs.length() + j;
    xs.fold(fn(a, x) => a + 1, 0) + f(0)
}

fn shifted<C: Allocator>(ctx: C, n: Int, k: Int): Option<Int> {
    let xs = squares(ctx, 0, n, k, []);
    let m: Option<Int> = if (n > 0) { .Some(n) } else { .None };
    .Some(offset(m?, xs))
}

fn summed<C: Allocator>(ctx: C, n: Int, k: Int): Option<Int> {
    let xs = squares(ctx, 0, n, k, []);
    let m: Option<Int> = if (n > 0) { .Some(n) } else { .None };
    .Some(m? + xs.length())
}

fn total(xs: [Int]): Int {
    xs.fold(fn(a, x) => a + x, 0)
}

fn plus(a: Int, x: Int): Int {
    a + x
}

fn peeked(xs: [Int]): Int {
    xs.fold(fn(a, x) => a + x, 0) + xs.getOr(0, -1)
}

fn tried<C: Allocator>(ctx: C, n: Int, k: Int): Option<Int> {
    let xs = squares(ctx, 0, n, k, []);
    let m: Option<Int> = if (n > 0) { .Some(n) } else { .None };
    let m = m?;
    .Some(xs.length() + m)
}

fn escaped<C: Allocator>(ctx: C, n: Int, k: Int): Option<Int> {
    let xs = squares(ctx, 0, n, k, []);
    let m: Option<Int> = if (n > 100) { .Some(n) } else { .None };
    let m = m?;
    .Some(xs.length() + m)
}

fn triedBoth<C: Allocator>(ctx: C, n: Int, k: Int): Option<Int> {
    let xs = squares(ctx, 0, n, k, []);
    let m: Option<Int> = if (n > 0) { .Some(n) } else { .None };
    let m = m?;
    .Some(xs.fold(plus, 0) + xs.length() + m)
}

fn based(m: Int, xs: [Int]): Int {
    let base = m * 2;
    xs.fold(fn(a, x) => a + x, base)
}

fn answer<C: Allocator>(ctx: C, name: Str, n: Int, k: Int): Str {
    match (name) {
        "length" => {
            let xs = squares(ctx, 0, n, k, []);
            str.format(ctx, "${xs.length()}")
        },
        "fold" => {
            let xs = squares(ctx, 0, n, k, list.empty());
            str.format(ctx, "${xs.fold(fn(a, x) => a * 3 % 1000003 + x * k, 1)}")
        },
        "foldCtx" => {
            let xs = texts(ctx, 0, n, []);
            let joined = xs.foldCtx(ctx, fn(c, a: Str, x: Str) => if (x.length() > 1) { a.concat(c, x) } else { a }, "");
            str.format(ctx, "${joined.length()} ${if (joined.length() > 12) { joined.slice(0, 12) } else { joined }}")
        },
        "handed" => {
            let xs = squares(ctx, 0, n, k, []);
            let t = total(xs);
            str.format(ctx, "${t} ${xs.length()}")
        },
        "words" => {
            let ws = texts(ctx, 0, n, []).join(ctx, " ").words(ctx);
            let counts = map.frequencies(ctx, ws);
            str.format(ctx, "${ws.length()} ${counts.length()} ${counts.get("7").withDefault(0)}")
        },
        "named" => {
            let xs = squares(ctx, 0, n, k, []);
            str.format(ctx, "${xs.fold(plus, 0)}")
        },
        "seeded" => {
            let xs = squares(ctx, 0, n, k, [k]);
            str.format(ctx, "${xs.length()}")
        },
        "captured" => {
            let xs = squares(ctx, 0, n, k, []);
            let f = fn(j: Int) => xs.length() + j;
            str.format(ctx, "${f(1)}")
        },
        "twice" => {
            let xs = pairs(ctx, 0, n, []);
            str.format(ctx, "${xs.length()}")
        },
        "peeked" => {
            let xs = squares(ctx, 0, n, k, []);
            str.format(ctx, "${peeked(xs)}")
        },
        "tried" => str.format(ctx, "${tried(ctx, n, k).withDefault(-1)}"),
        "kept" => {
            let xs = squares(ctx, 0, n, k, []);
            str.format(ctx, "${xs.length()} ${xs.getOr(n - 1, -1)}")
        },
        "renamed" => {
            let xs = squares(ctx, 0, n, k, []);
            let ys = xs;
            str.format(ctx, "${ys.length()}")
        },
        "unread" => {
            let unread = squares(ctx, 0, n, k, []);
            str.format(ctx, "${n}")
        },
        "evens" => {
            let xs = evens(ctx, 0, n, []);
            str.format(ctx, "${xs.fold(plus, 0)} ${xs.length()}")
        },
        "forked" => {
            let xs = forked(ctx, 0, n, []);
            str.format(ctx, "${xs.fold(plus, 0)}")
        },
        "nested" => {
            let xs = nested(ctx, 0, n, []);
            str.format(ctx, "${xs.fold(plus, 0)} ${xs.length()} ${xs.getOr(0, -1)}")
        },
        "offset" => {
            let xs = squares(ctx, 0, n, k, []);
            str.format(ctx, "${offset(xs.length(), xs)}")
        },
        "init" => {
            let xs = squares(ctx, 0, n, k, []);
            let ys = [k].fold(fn(a: [Int], x: Int) => a, xs);
            str.format(ctx, "${ys.length()}")
        },
        "later" => {
            let xs = squares(ctx, 0, n, k, []);
            str.format(ctx, "${later(xs) + later(xs)}")
        },
        "shifted" => str.format(ctx, "${shifted(ctx, n, k).withDefault(-1)}"),
        "summed" => str.format(ctx, "${summed(ctx, n, k).withDefault(-1)}"),
        "slow" => {
            let xs = slow(ctx, 0, n, []);
            str.format(ctx, "${total(xs)}")
        },
        "slowCounted" => {
            let xs = slow(ctx, 0, n, []);
            let t = total(xs);
            str.format(ctx, "${t} ${xs.length()}")
        },
        "slowFolded" => {
            let xs = slow(ctx, 0, n, []);
            str.format(ctx, "${xs.fold(plus, 0)} ${xs.length()} ${xs.length() + 1}")
        },
        "slowLengths" => {
            let xs = slow(ctx, 0, n, []);
            str.format(ctx, "${xs.length()} ${xs.length() + 1}")
        },
        "twoFolds" => {
            let xs = squares(ctx, 0, n, k, []);
            str.format(ctx, "${xs.fold(plus, 0)} ${total(xs)}")
        },
        "branched" => {
            let xs = squares(ctx, 0, n, k, []);
            let t = if (n > 2) { total(xs) } else { 0 };
            str.format(ctx, "${t} ${xs.length()}")
        },
        "late" => {
            let xs = squares(ctx, 0, n, k, []);
            let m = n + 1;
            str.format(ctx, "${offset(m, xs)} ${xs.length()}")
        },
        "doubled" => {
            let xs = squares(ctx, 0, n, k, []);
            str.format(ctx, "${doubled(xs)} ${xs.length()}")
        },
        "stepped" => {
            let xs = squares(ctx, 0, n, k, []);
            str.format(ctx, "${xs.fold(fn(a, x) => a + x * k, 0)} ${xs.length()}")
        },
        "stepLate" => {
            let xs = squares(ctx, 0, n, k, []);
            let j = k + 1;
            str.format(ctx, "${xs.fold(fn(a, x) => a + x * j, 0)} ${xs.length()}")
        },
        "matched" => {
            let xs = matched(ctx, 0, n, []);
            str.format(ctx, "${xs.fold(plus, 0)} ${xs.length()}")
        },
        "triedBoth" => str.format(ctx, "${triedBoth(ctx, n, k).withDefault(-1)}"),
        "based" => {
            let xs = squares(ctx, 0, n, k, []);
            str.format(ctx, "${based(n, xs)} ${xs.length()}")
        },
        "basedAlone" => {
            let xs = squares(ctx, 0, n, k, []);
            str.format(ctx, "${based(k, xs)}")
        },
        _ => "0",
    }
}
"#;

/// The lists [`LISTS`] names.
const NAMES: [&str; 36] = [
    "length",
    "fold",
    "foldCtx",
    "handed",
    "words",
    "named",
    "seeded",
    "captured",
    "twice",
    "peeked",
    "tried",
    "kept",
    "renamed",
    "unread",
    "evens",
    "forked",
    "offset",
    "init",
    "later",
    "shifted",
    "summed",
    "nested",
    "slow",
    "slowCounted",
    "slowFolded",
    "slowLengths",
    "twoFolds",
    "branched",
    "late",
    "doubled",
    "stepped",
    "stepLate",
    "matched",
    "triedBoth",
    "based",
    "basedAlone",
];

/// What `spun(i, 40)` answers: the element [`LISTS`]' `slow` pushes for `i`.
fn spun(i: i64) -> i64 {
    (0..40).fold(i, |i, _| (i * 31 + 7) % 1_000_003)
}

/// What `answer(name, n, k)` says, for a small `n`.
fn expected(name: &str, n: i64, k: i64) -> String {
    let squares: Vec<i64> = (0..n).map(|i| i * i % 7 + k).collect();
    let texts: Vec<String> = (0..n).map(|i| (i % 13).to_string()).collect();
    let slow: i64 = (0..n).map(spun).sum();
    let sum: i64 = squares.iter().sum();
    match name {
        "slow" => slow.to_string(),
        "slowCounted" => format!("{slow} {n}"),
        "slowFolded" => format!("{slow} {n} {}", n + 1),
        "slowLengths" => format!("{n} {}", n + 1),
        "twoFolds" => format!("{sum} {sum}"),
        "branched" => format!("{} {n}", if n > 2 { sum } else { 0 }),
        "late" => format!("{} {n}", n + 1 + sum),
        "doubled" => format!("{} {n}", 2 * sum),
        "stepped" => format!("{} {n}", squares.iter().map(|x| x * k).sum::<i64>()),
        "stepLate" => format!("{} {n}", squares.iter().map(|x| x * (k + 1)).sum::<i64>()),
        "triedBoth" => (if n > 0 { sum + 2 * n } else { -1 }).to_string(),
        "based" => format!("{} {n}", 2 * n + sum),
        "basedAlone" => (2 * k + sum).to_string(),
        "matched" => format!("{} {n}", n * (n - 1).max(0)),
        "length" | "renamed" | "unread" | "init" => n.max(0).to_string(),
        "evens" => {
            let evens: Vec<i64> = (0..n).filter(|i| i % 2 == 0).collect();
            format!("{} {}", evens.iter().sum::<i64>(), evens.len())
        }
        "forked" => (0..n)
            .map(|i| if i % 3 == 0 { i } else { -i })
            .sum::<i64>()
            .to_string(),
        "nested" => format!("{} {n} {}", n * (n - 1) / 2, n - 1),
        "offset" => (n + squares.iter().sum::<i64>()).to_string(),
        "later" => (4 * n).to_string(),
        "shifted" => (if n > 0 {
            n + squares.iter().sum::<i64>()
        } else {
            -1
        })
        .to_string(),
        "summed" => (if n > 0 { 2 * n } else { -1 }).to_string(),
        "fold" => squares
            .iter()
            .fold(1i64, |a, x| a * 3 % 1_000_003 + x * k)
            .to_string(),
        "foldCtx" => {
            let joined: String = texts.iter().filter(|t| t.len() > 1).cloned().collect();
            format!("{} {}", joined.len(), &joined[..joined.len().min(12)])
        }
        "handed" => format!("{} {}", squares.iter().sum::<i64>(), squares.len()),
        "named" => squares.iter().sum::<i64>().to_string(),
        "seeded" | "captured" => (n + 1).to_string(),
        "twice" => (2 * n).to_string(),
        "peeked" => {
            let first = squares.first().copied().unwrap_or(-1);
            (squares.iter().sum::<i64>() + first).to_string()
        }
        "tried" => (if n > 0 { 2 * n } else { -1 }).to_string(),
        "words" => {
            let distinct: std::collections::BTreeSet<&String> = texts.iter().collect();
            let sevens = texts.iter().filter(|t| *t == "7").count();
            format!("{} {} {sevens}", texts.len(), distinct.len())
        }
        _ => format!(
            "{} {}",
            squares.len(),
            squares.last().copied().unwrap_or(-1)
        ),
    }
}

/// What the `buri test` source imports.
const PRELUDE: &str = r#"from "core/list" import * as list;
from "core/map" import * as map;
from "core/str" import * as str;
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };
"#;

/// The program: `<name> <n> <k>` prints what [`LISTS`]' `answer` says, and
/// `effect <n> <k>` builds a list, prints `built`, then its length, and
/// `maybe <n> <k>` builds one and reads it only past 100 elements, and
/// `told <n> <k>` hands one, twice, to a function that also prints, and
/// `escaped <n> <k>` builds one and reads it only after a `?` that answers
/// at 100 elements or fewer.
const PROGRAM: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };

fn totalled<C: Stdout>(ctx: C, xs: [Int]): Result<Int, Str> {
    let () = io.println(ctx, "totalled").mapErr(fn(_e) => "stdout")?;
    .Ok(xs.fold(fn(a, x) => a + x, 0))
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
    let name = env.arguments(ctx).first().withDefault("");
    let args = env.arguments(ctx).map(ctx, fn(s) => s.toInt().withDefault(0));
    let n = args.get(1).withDefault(0);
    let k = args.get(2).withDefault(0);
    if (name == "effect") {
        let xs = squares(host.alloc, 0, n, k, []);
        let () = io.println(ctx, "built").mapErr(fn(_e) => "stdout")?;
        io.println(ctx, "${xs.length()}").mapErr(fn(_e) => "stdout")
    } else if (name == "told") {
        let xs = squares(host.alloc, 0, n, k, []);
        let a = totalled(ctx, xs)?;
        let b = totalled(ctx, xs)?;
        io.println(ctx, "${a + b}").mapErr(fn(_e) => "stdout")
    } else if (name == "escaped") {
        io.println(ctx, "${escaped(host.alloc, n, k).withDefault(-1)}").mapErr(fn(_e) => "stdout")
    } else if (name == "maybe") {
        let xs = squares(host.alloc, 0, n, k, []);
        let m = if (n > 100) { xs.length() } else { 0 };
        io.println(ctx, "${m}").mapErr(fn(_e) => "stdout")
    } else {
        io.println(ctx, answer(host.alloc, name, n, k)).mapErr(fn(_e) => "stdout")
    }
}
"#;

fn program() -> String {
    format!(
        "from \"core/list\" import * as list;\nfrom \"core/map\" import * as map;\n\
         from \"core/str\" import * as str;\n\
         from \"platform/effect\" import {{ Allocator, Environment, Stdout }};\n{LISTS}{PROGRAM}"
    )
}

/// The `(n, k)` every list is built over: none, one, and a few hundred.
const SIZES: [(i64, i64); 4] = [(0, 3), (1, 2), (40, 5), (300, 7)];

/// Runs every case on `binary`, under the heap check.
fn answers(backend: &str, binary: &std::path::Path) {
    for (n, k) in SIZES {
        for name in NAMES {
            let args = [name.to_string(), n.to_string(), k.to_string()];
            let r = ran_command(heap_checked(std::process::Command::new(binary).args(&args)));
            assert_eq!(r.status, 0, "{backend} {args:?}: {}", r.stderr);
            assert_eq!(
                r.stdout,
                format!("{}\n", expected(name, n, k)),
                "{backend} {args:?}"
            );
        }
    }
    // A list whose building overflows stops before the line printed after
    // it, as it was built first, and stops even when nothing reads it or a
    // `?` answers before anything does.
    for name in ["effect", "maybe", "escaped"] {
        let args = [name, "5", &i64::MAX.to_string()];
        let r = ran_command(heap_checked(std::process::Command::new(binary).args(args)));
        assert_ne!(r.status, 0, "{backend} {args:?}: printed {}", r.stdout);
        assert_eq!(r.stdout, "", "{backend} {args:?}");
        assert!(
            r.stderr.starts_with("abort: integer overflow\n"),
            "{backend} {args:?}: {}",
            r.stderr
        );
    }
    let r = ran_command(heap_checked(
        std::process::Command::new(binary).args(["told", "5", "1"]),
    ));
    let told = format!(
        "totalled\ntotalled\n{}\n",
        2 * expected("named", 5, 1).parse::<i64>().unwrap()
    );
    assert_eq!((r.status, r.stdout), (0, told), "{backend}: {}", r.stderr);
    let r = ran_command(heap_checked(
        std::process::Command::new(binary).args(["effect", "5", "1"]),
    ));
    assert_eq!(
        (r.status, r.stdout.as_str()),
        (0, "built\n5\n"),
        "{backend}: {}",
        r.stderr
    );
}

/// **A list a recursive function builds answers the same to its folds**,
/// natively, on every backend: its `length`, a `fold` whose step captures or
/// is a named function, a `foldCtx` over strings, a function handed it that
/// folds it, the words of a text counted by `map.frequencies`, a list given
/// another name, one a builder sometimes skips a push for, and one handed
/// on with its own length. Also a list built from a non-empty one, read in a
/// lambda, pushed onto twice a step or once in each branch, handed to a
/// function that also indexes it or reads it in a lambda, read after a `?`,
/// read by index, never read, used as a fold's start, or handed to a function
/// that can print. An overflow while building stops before a line printed
/// after the list, and stops a program that might not read the list.
/// Under the heap check.
#[test]
fn a_list_only_folds_read_answers_as_a_built_one() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("streamed-builders", &program());
        answers(backend, &binary);
    }
}

/// **The same, in programs `buri build` made**, in dev and release.
#[test]
fn lists_only_folds_read_answer_the_same_when_built_by_the_cli() {
    let repo = crate::sweep::owned("native-streamed-builders", "cli");
    let os = if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    };
    let variant = format!("{os}-{arch}");
    std::fs::create_dir_all(repo.join("app")).unwrap();
    std::fs::write(repo.join("REPO.buri"), "").unwrap();
    std::fs::write(
        repo.join("app/BUILD.buri"),
        format!(
            "binary {{\n    outputs: [{{ platform: \"native\", variant: \"{variant}\" }}]\n}}\n"
        ),
    )
    .unwrap();
    std::fs::write(repo.join("app/main.buri"), program()).unwrap();
    for (backend, flags) in crate::e2e::build_modes() {
        let built = ran_command(
            std::process::Command::new(env!("CARGO_BIN_EXE_buri"))
                .current_dir(&*repo)
                .arg("build")
                .args(flags)
                .arg("--force"),
        );
        assert_eq!(
            built.status, 0,
            "{backend}: {}\n{}",
            built.stdout, built.stderr
        );
        let binary = repo.join(".buri/out/native").join(&variant).join("app/app");
        answers(backend, &binary);
    }
}

/// **The same lists answer the same through `buri test`**, on every
/// backend, in release and on JavaScript. Under the heap check.
#[test]
fn lists_only_folds_read_answer_the_same_under_buri_test() {
    let mut cases = Vec::new();
    for (n, k) in SIZES {
        for name in NAMES {
            let want = expected(name, n, k);
            cases.push(format!(
                "    assert.equal(answer(ctx, {name:?}, {n}, {k}), {want:?});"
            ));
        }
    }
    // A test may let an assertion stand inside a block between the list
    // and its reads.
    cases.push(
        "    let xs = squares(ctx, 0, 6, 1, []);\n\
         \x20   let m = if (answer(ctx, \"length\", 6, 1) == \"6\") {\n\
         \x20       assert.equal(1, 1);\n\
         \x20       2\n\
         \x20   } else {\n\
         \x20       0\n\
         \x20   };\n\
         \x20   assert.equal(xs.fold(plus, 0) + xs.length() + m, 27);"
            .to_string(),
    );
    let test = format!(
        "{LISTS}\ntest \"lists only folds read\" {{\n\
         \x20   let ctx = context {{ Allocator: alloc() }};\n{}\n}}\n",
        cases.join("\n")
    );
    crate::match_moves::passes_with("streamed-builders-cli", PRELUDE, &test, 1);
}

/// Elements the cost run's list would hold.
const ELEMENTS: u64 = 100_000;

/// **A list only folds read is never built**: counting and folding the
/// squares of 100,000 numbers allocates no block, natively, on every
/// backend, where building the list took one at least for its elements.
#[test]
fn a_list_only_folds_read_allocates_nothing() {
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("streamed-builders-cost", &program());
        let (_, blocks) = crate::collection_costs::per_op(
            backend,
            &binary,
            "handed",
            &[&ELEMENTS.to_string(), "0"],
            1,
            "199999 100000\n",
        );
        eprintln!("{backend}: {blocks} blocks for {ELEMENTS} elements");
        if blocks > 1 {
            failures.push(format!(
                "{backend}: {blocks} blocks for {ELEMENTS} elements"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Elements the walked-once runs' list would hold.
const SLOW: u64 = 20_000;

/// **A list a length and one other walk read is walked once**: a builder
/// whose every element takes 40 steps to make costs, natively, on every
/// backend, about the same handed to a function that folds it and also
/// counted, folded and counted twice, or only counted twice, as only folded,
/// and none of those runs builds the list.
#[test]
fn a_list_counted_and_folded_is_walked_once() {
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("streamed-builders-once", &program());
        let n = SLOW.to_string();
        let cost = |mode: &str| {
            let want = format!("{}\n", expected(mode, SLOW as i64, 0));
            crate::collection_costs::per_op(backend, &binary, mode, &[&n, "0"], SLOW, &want)
        };
        let (folded, _) = cost("slow");
        for mode in ["slowCounted", "slowFolded", "slowLengths"] {
            let (instructions, blocks) = cost(mode);
            eprintln!("{backend} {mode}: {instructions:?} instructions an element against {folded:?}, {blocks} blocks");
            if blocks > 1 {
                failures.push(format!("{backend} {mode}: {blocks} blocks"));
            }
            if let Some((c, one)) = instructions.zip(folded) {
                if c.saturating_mul(4) > one.saturating_mul(5) {
                    failures.push(format!(
                        "{backend} {mode}: {c} instructions an element, only folding {one}"
                    ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
