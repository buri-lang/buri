//! Strings that grow large, natively, on every native backend built in: by
//! concatenation, by `replace` and by `join`. What they answer, what the heap
//! check finds, and the most memory building one holds, measured by the
//! system rather than timed.

use crate::hang::Capped;
use crate::shared::{heap_checked, ran_command};

/// `concat n` appends `n` rows of 6 bytes to an empty string. `tail n` does
/// the same, then drops the first 3 bytes and appends `n` rows more to what
/// is left, a view that starts inside its block. `replace n` builds `n` rows,
/// then replaces `row` with `row` and with `line`, and `"\n"` with nothing.
/// `longer n` keeps only the replacement with `line`.
/// `join n` joins `n` rows with `", "`. `again r n` builds `n` rows `r`
/// times, one string after another, making and dropping `n` small strings
/// before each. Each prints the lengths it built and
/// the last 12 bytes of its result.
const PROGRAM: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn built<C: Allocator>(ctx: C, i: Int, n: Int, acc: Str): Str {
    if (i >= n) { acc } else { built(ctx, i + 1, n, acc.concat(ctx, str.format(ctx, "row ${i % 10}\n"))) }
}

fn rows<C: Allocator>(ctx: C, i: Int, n: Int, acc: [Str]): [Str] {
    if (i >= n) { acc } else { rows(ctx, i + 1, n, acc.push(ctx, str.format(ctx, "row ${i % 10}"))) }
}

fn churn<C: Allocator>(ctx: C, i: Int, n: Int, acc: Int): Int {
    if (i >= n) { acc } else { churn(ctx, i + 1, n, acc + str.format(ctx, "a small string of exactly forty bytes, ${i % 10}").utf8Length()) }
}

fn again<C: Allocator>(ctx: C, r: Int, n: Int, total: Int, last: Str): Str {
    if (r <= 0) {
        str.format(ctx, "${total} ${ending(last)}")
    } else {
        let small = churn(ctx, 0, n, 0) - 40 * n;
        let s = built(ctx, 0, n, "");
        again(ctx, r - 1, n, total + small + s.utf8Length(), ending(s))
    }
}

fn ending(s: Str): Str { s.slice(s.length() - 12, s.length()) }

fn argAt(args: [Str], at: Int): Int { args.get(at).andThen(fn(s) => s.toInt()).withDefault(0) }

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
    let args = env.arguments(ctx);
    let n = argAt(args, 1);
    let answer = match (args.first().withDefault("none")) {
        "concat" => {
            let s = built(ctx, 0, n, "");
            str.format(ctx, "${s.utf8Length()} ${ending(s)}")
        },
        "tail" => {
            let s = built(ctx, 0, n, "");
            let t = built(ctx, 0, n, s.slice(3, s.length()));
            str.format(ctx, "${t.utf8Length()} ${ending(t)}")
        },
        "replace" => {
            let s = built(ctx, 0, n, "");
            let same = s.replace(ctx, "row", "row");
            let longer = s.replace(ctx, "row", "line");
            let shorter = s.replace(ctx, "\n", "");
            str.format(ctx, "${same.utf8Length()} ${longer.utf8Length()} ${shorter.utf8Length()} ${ending(longer)}")
        },
        "longer" => {
            let longer = built(ctx, 0, n, "").replace(ctx, "row", "line");
            str.format(ctx, "${longer.utf8Length()} ${ending(longer)}")
        },
        "join" => {
            let s = rows(ctx, 0, n, []).join(ctx, ", ");
            str.format(ctx, "${s.utf8Length()} ${ending(s)}")
        },
        "again" => again(ctx, n, argAt(args, 2), 0, "            "),
        _ => "none",
    };
    io.println(ctx, answer).mapErr(fn(_e) => "stdout")
}
"#;

/// The rows `built` appends, `0..n`, as one string.
fn rows(n: i64) -> String {
    (0..n).map(|i| format!("row {}\n", i % 10)).collect()
}

/// The last 12 bytes of `s`.
fn ending(s: &str) -> &str {
    &s[s.len() - 12..]
}

/// What [`PROGRAM`] prints for `args`.
fn expected(args: &[&str]) -> String {
    let n: i64 = args[1].parse().unwrap();
    let s = rows(n);
    let answer = match args[0] {
        "concat" => format!("{} {}", s.len(), ending(&s)),
        "tail" => {
            let t = format!("{}{s}", &s[3..]);
            format!("{} {}", t.len(), ending(&t))
        }
        "replace" => {
            let longer = s.replace("row", "line");
            format!(
                "{} {} {} {}",
                s.len(),
                longer.len(),
                s.replace('\n', "").len(),
                ending(&longer)
            )
        }
        "longer" => {
            let longer = s.replace("row", "line");
            format!("{} {}", longer.len(), ending(&longer))
        }
        "again" => {
            let rows = self::rows(args[2].parse().unwrap());
            format!("{} {}", n as usize * rows.len(), ending(&rows))
        }
        _ => {
            let s = (0..n)
                .map(|i| format!("row {}", i % 10))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{} {}", s.len(), ending(&s))
        }
    };
    format!("{answer}\n")
}

/// A probe that prints the most memory the process held, in bytes, and the
/// page faults it took.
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
  fprintf(stderr, "peak=%ld\n", peak);
  fprintf(stderr, "faults=%ld\n", (long)u.ru_minflt);
}
"#;

/// Runs `binary` with `args` as shipped, checks what it printed, and answers
/// the probe's peak bytes.
///
/// The run is never under Valgrind: there `getrusage` reports the tool's own
/// memory. The heap check's run in [`answers`] is the one Memcheck checks.
fn peak(backend: &str, binary: &std::path::Path, args: &[&str]) -> u64 {
    probed(backend, binary, args, "peak=")
}

/// Runs `binary` with `args` as [`peak`] does, and answers the probe's figure
/// after `key`.
fn probed(backend: &str, binary: &std::path::Path, args: &[&str], key: &str) -> u64 {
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
    stderr
        .lines()
        .find_map(|l| l.strip_prefix(key))
        .unwrap_or_else(|| panic!("the probe printed nothing: {stderr:?}"))
        .parse()
        .unwrap()
}

/// The runs [`answers`] checks: strings short of and past the size the
/// allocator maps, built by each of the three operations.
const RUNS: &[&[&str]] = &[
    &["concat", "2"],
    &["concat", "100000"],
    &["tail", "100000"],
    &["replace", "100000"],
    &["longer", "100000"],
    &["join", "100000"],
    &["again", "3", "100000"],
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

/// **A string grown large answers as written**, shipped and under the heap
/// check, which finds every block freed.
#[test]
fn a_string_grown_large_answers_as_written() {
    for (backend, build) in crate::e2e::probed_builds(PROBE) {
        let binary = build("growing-strings", PROGRAM);
        answers(backend, &binary);
    }
}

/// **The same in programs `buri build` made**, dev and release.
#[test]
fn a_string_grown_large_answers_as_written_when_built_by_the_cli() {
    for (backend, flags) in crate::e2e::build_modes() {
        let (_dir, binary) = crate::shared::buri_built(
            &format!("native-growing-strings-{backend}"),
            "cli",
            PROGRAM,
            flags,
        );
        answers(backend, &binary);
    }
}

/// **A string built by concatenation holds little more than its own size at
/// its peak**: 4M rows, 24 MB, take the program's peak up by less than 30 MB.
/// Copying to a doubled block while the old one still held the text took
/// 2 times the text at the last doubling.
#[test]
fn a_string_built_by_concatenation_never_holds_two_copies() {
    const N: u64 = 4_000_000;
    for (backend, build) in crate::e2e::probed_builds(PROBE) {
        let binary = build("growing-strings-concat", PROGRAM);
        let idle = peak(backend, &binary, &["concat", "2"]);
        let busy = peak(backend, &binary, &["concat", &N.to_string()]);
        let grew = busy.saturating_sub(idle);
        eprintln!("{backend}: peak {idle} idle, {busy} for {N} rows");
        assert!(
            grew * 4 < N * 6 * 5,
            "{backend}: {N} rows took the peak up by {grew} bytes"
        );
    }
}

/// **A string's `replace` holds the text and its result, nothing more**:
/// 3M rows, 18 MB, replaced by 21 MB take the peak up by less than 2.5 times
/// the text. Built in a buffer and copied out, the result was held twice at
/// the peak.
#[test]
fn a_replace_holds_no_second_copy_of_its_result() {
    const N: u64 = 3_000_000;
    for (backend, build) in crate::e2e::probed_builds(PROBE) {
        let binary = build("growing-strings-replace", PROGRAM);
        let idle = peak(backend, &binary, &["concat", "2"]);
        let busy = peak(backend, &binary, &["longer", &N.to_string()]);
        let grew = busy.saturating_sub(idle);
        eprintln!("{backend}: peak {idle} idle, {busy} for {N} rows replaced");
        assert!(
            grew * 2 < N * 6 * 5,
            "{backend}: replacing in {N} rows took the peak up by {grew} bytes"
        );
    }
}

/// **A large string built again reuses the pages of the last one**: building
/// 1M rows, 6 MB, 8 times more takes fewer new page faults than 6 MB of
/// 4 KiB pages. Given back while the next string was still small, each
/// string faulted all its pages in again.
#[test]
fn a_string_built_again_reuses_the_pages_of_the_last() {
    const N: u64 = 1_000_000;
    for (backend, build) in crate::e2e::probed_builds(PROBE) {
        let binary = build("growing-strings-again", PROGRAM);
        let few = probed(backend, &binary, &["again", "2", &N.to_string()], "faults=");
        let many = probed(
            backend,
            &binary,
            &["again", "10", &N.to_string()],
            "faults=",
        );
        let more = many.saturating_sub(few);
        eprintln!("{backend}: {few} faults for 2 strings, {many} for 10");
        assert!(
            more * 4096 < N * 6,
            "{backend}: 8 more strings took {more} more page faults"
        );
    }
}
