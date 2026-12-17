//! Lists that grow large by pushing, natively, on every native backend built
//! in: what they answer, what the heap check finds, the most memory building
//! one holds, and the pages a program that builds such lists again and again
//! faults in, measured by the system rather than timed.

use crate::hang::Capped;
use crate::shared::{heap_checked, ran_command};

/// `ints n` pushes `n` numbers onto an empty list and prints their sum.
/// `texts n` pushes `n` short strings and prints their count and total length.
/// `rounds n k` builds `n` numbers, then `k` times builds a new list by
/// pushing each number of the last plus one, the last dying once the new one
/// is built, and prints the sum of the final list.
const PROGRAM: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn ints<C: Allocator>(ctx: C, i: Int, n: Int, acc: [Int]): [Int] {
    if (i >= n) { acc } else { ints(ctx, i + 1, n, acc.push(ctx, i % 7)) }
}

fn texts<C: Allocator>(ctx: C, i: Int, n: Int, acc: [Str]): [Str] {
    if (i >= n) { acc } else { texts(ctx, i + 1, n, acc.push(ctx, str.format(ctx, "t${i % 10}"))) }
}

fn copied<C: Allocator>(ctx: C, src: [Int], i: Int, acc: [Int]): [Int] {
    match (src.get(i)) {
        .Some(x) => copied(ctx, src, i + 1, acc.push(ctx, x + 1)),
        .None => acc,
    }
}

fn rounds<C: Allocator>(ctx: C, src: [Int], k: Int): [Int] {
    if (k == 0) { src } else { rounds(ctx, copied(ctx, src, 0, []), k - 1) }
}

fn total(xs: [Int], i: Int, acc: Int): Int {
    match (xs.get(i)) {
        .Some(x) => total(xs, i + 1, acc + x),
        .None => acc,
    }
}

fn lengths(xs: [Str], i: Int, acc: Int): Int {
    match (xs.get(i)) {
        .Some(x) => lengths(xs, i + 1, acc + x.length()),
        .None => acc,
    }
}

fn argAt(args: [Str], at: Int): Int { args.get(at).andThen(fn(s) => s.toInt()).withDefault(0) }

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
    let args = env.arguments(ctx);
    let n = argAt(args, 1);
    let answer = match (args.first().withDefault("none")) {
        "ints" => str.format(ctx, "${total(ints(ctx, 0, n, []), 0, 0)}"),
        "texts" => {
            let xs = texts(ctx, 0, n, []);
            str.format(ctx, "${xs.length()} ${lengths(xs, 0, 0)}")
        },
        "rounds" => str.format(ctx, "${total(rounds(ctx, ints(ctx, 0, n, []), argAt(args, 2)), 0, 0)}"),
        _ => "none",
    };
    io.println(ctx, answer).mapErr(fn(_e) => "stdout")
}
"#;

/// What [`PROGRAM`] prints for `args`.
fn expected(args: &[&str]) -> String {
    let n: i64 = args[1].parse().unwrap();
    let ints: i64 = (0..n).map(|i| i % 7).sum();
    let answer = match args[0] {
        "texts" => format!("{n} {}", 2 * n),
        "rounds" => (ints + n * args[2].parse::<i64>().unwrap()).to_string(),
        _ => ints.to_string(),
    };
    format!("{answer}\n")
}

/// A probe that prints the most memory the process held, in bytes, and the
/// pages it faulted in.
const PROBE: &str = r#"
#include <stdio.h>
#include <sys/resource.h>
__attribute__((destructor)) static void buri_growth_probe(void) {
  struct rusage u;
  getrusage(RUSAGE_SELF, &u);
#ifdef __APPLE__
  long peak = (long)u.ru_maxrss;
#else
  long peak = (long)u.ru_maxrss * 1024;
#endif
  fprintf(stderr, "usage=%ld %ld\n", peak, (long)u.ru_minflt);
}
"#;

/// Runs `binary` with `args` as shipped, checks what it printed, and answers
/// the probe's peak bytes and faulted pages.
///
/// The run is never under Valgrind: there `getrusage` reports the tool's own
/// memory. The heap check's run in [`answers`] is the one Memcheck checks.
fn usage(backend: &str, binary: &std::path::Path, args: &[&str]) -> (u64, u64) {
    let out = std::process::Command::new(binary)
        .args(args)
        .capped_output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{backend} {args:?}: {stderr}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        expected(args),
        "{backend} {args:?}"
    );
    let line = stderr
        .lines()
        .find_map(|l| l.strip_prefix("usage="))
        .unwrap_or_else(|| panic!("the probe printed nothing: {stderr:?}"));
    let (peak, faults) = line.split_once(' ').unwrap();
    (peak.parse().unwrap(), faults.parse().unwrap())
}

/// The runs [`answers`] checks: lists past the size the allocator maps on
/// its own, of numbers and of text, and lists built from the last one.
const RUNS: &[&[&str]] = &[
    &["ints", "0"],
    &["ints", "3000000"],
    &["texts", "400000"],
    &["rounds", "300000", "5"],
];

/// Runs every [`RUNS`] case as shipped and under the heap check.
fn answers(name: &str, binary: &std::path::Path) {
    let mut failures = Vec::new();
    for args in RUNS {
        let want = expected(args);
        for (how, r) in [
            (
                "shipped",
                ran_command(std::process::Command::new(binary).args(*args)),
            ),
            (
                "checked",
                ran_command(heap_checked(std::process::Command::new(binary).args(*args))),
            ),
        ] {
            if r.status != 0 || r.stdout != want {
                failures.push(format!(
                    "{name} {how} {args:?}: status {}, {:?}: {}",
                    r.status, r.stdout, r.stderr
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// **A list grown large by pushing answers as written**, shipped and under the
/// heap check, which finds every block freed.
#[test]
fn a_list_grown_large_answers_as_written() {
    for (backend, build) in crate::e2e::probed_builds(PROBE) {
        let binary = build("growing-blocks", PROGRAM);
        answers(backend, &binary);
    }
}

/// **The same in a program `buri build --release` made.**
#[test]
fn a_list_grown_large_answers_as_written_when_built_by_the_cli() {
    if crate::e2e::build_modes().iter().all(|(b, _)| *b != "llvm") {
        return;
    }
    let (_dir, binary) =
        crate::shared::buri_built("native-growing-blocks", "cli", PROGRAM, &["--release"]);
    answers("cli", &binary);
}

/// **A list grown large holds little more than its own size at its peak**:
/// 4M numbers, 32 MB, take the program's peak up by less than 40 MB. Moving
/// to a grown block while the old one still holds the numbers took 48 MB.
#[test]
fn a_list_grown_large_never_holds_two_copies() {
    const N: u64 = 4_000_000;
    for (backend, build) in crate::e2e::probed_builds(PROBE) {
        let binary = build("growing-blocks-usage", PROGRAM);
        let (idle, _) = usage(backend, &binary, &["ints", "0"]);
        let (busy, _) = usage(backend, &binary, &["ints", &N.to_string()]);
        let grew = busy.saturating_sub(idle);
        eprintln!("{backend}: peak {idle} idle, {busy} for {N} numbers");
        assert!(
            grew * 4 < N * 8 * 5,
            "{backend}: {N} numbers took the peak up by {grew} bytes"
        );
    }
}

/// **Building a large list again where the last one died faults in few new
/// pages**: eight more rounds of 1M numbers, 8 MB each, fault in less than a
/// quarter of what the first two lists did.
#[test]
fn a_list_built_again_reuses_the_last_ones_pages() {
    for (backend, build) in crate::e2e::probed_builds(PROBE) {
        let binary = build("growing-blocks-reuse", PROGRAM);
        let (_, idle) = usage(backend, &binary, &["rounds", "0", "0"]);
        let (_, one) = usage(backend, &binary, &["rounds", "1000000", "1"]);
        let (_, nine) = usage(backend, &binary, &["rounds", "1000000", "9"]);
        eprintln!("{backend}: {idle} pages idle, {one} for one round, {nine} for nine");
        let first = one.saturating_sub(idle);
        assert!(
            nine.saturating_sub(one) * 4 < first,
            "{backend}: eight more rounds faulted in {} pages, the first {first}",
            nine.saturating_sub(one)
        );
    }
}
