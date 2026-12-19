//! Values still live when a program ends, natively, on every native backend
//! built in: what the program prints, what the heap check finds, and what
//! freeing them costs. A C program leaves what it still holds to the system at
//! exit, and so does a release build; the heap check still sees every block
//! freed.

use crate::collection_costs::measured;
use crate::hang::Capped;
use crate::shared::{heap_checked, leaked_blocks, ran_command};

/// `tree d` sums a tree of depth `d` and drops it as `main` ends. `rounds d n`
/// builds `n` trees of depth `d` one after another, and the last dies as
/// `rounds` ends. `twice d` sums two trees of depth `d`, the second built
/// after the first died. Each prints its sum and then `lines` lines, the
/// argument after `d`.
const PROGRAM: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

enum Tree {
    Leaf,
    Node(Tree, Int, Tree),
}

fn build(depth: Int, k: Int): Tree {
    if (depth == 0) {
        Tree.Leaf
    } else {
        Tree.Node(build(depth - 1, 2 * k), k, build(depth - 1, 2 * k + 1))
    }
}

fn sum(t: Tree): Int {
    match (t) {
        .Leaf => 0,
        .Node(l, k, r) => sum(l) + k + sum(r),
    }
}

fn rounds(t: Tree, depth: Int, i: Int, n: Int): Int {
    if (i >= n) { sum(t) } else { rounds(build(depth, i), depth, i + 1, n) }
}

fn say<C: Stdout>(ctx: C, i: Int, n: Int): Result<(), Str> {
    if (i >= n) {
        .Ok(())
    } else {
        match (io.println(ctx, "line ${i}")) {
            .Ok(_) => say(ctx, i + 1, n),
            .Err(_) => .Err("stdout"),
        }
    }
}

fn argAt(args: [Str], at: Int): Int { args.get(at).andThen(fn(s) => s.toInt()).withDefault(0) }

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
    let args = env.arguments(ctx);
    let depth = argAt(args, 1);
    let (answer, lines) = match (args.first().withDefault("none")) {
        "tree" => (sum(build(depth, 1)), argAt(args, 2)),
        "rounds" => (rounds(Tree.Leaf, depth, 0, argAt(args, 2)), argAt(args, 3)),
        "twice" => {
            let first = sum(build(depth, 1));
            (first + sum(build(depth, 2)), argAt(args, 2))
        },
        _ => (0, 0),
    };
    match (io.println(ctx, "${answer}")) {
        .Ok(_) => say(ctx, 0, lines),
        .Err(_) => .Err("stdout"),
    }
}
"#;

/// The sum of the tree `build(depth, k)` makes.
fn tree_sum(depth: u32, k: i64) -> i64 {
    if depth == 0 {
        0
    } else {
        tree_sum(depth - 1, 2 * k) + k + tree_sum(depth - 1, 2 * k + 1)
    }
}

/// What [`PROGRAM`] prints for `args`.
fn expected(args: &[&str]) -> String {
    let at = |i: usize| args.get(i).and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
    let depth = u32::try_from(at(1)).unwrap_or(0);
    let (answer, lines) = match args.first().copied().unwrap_or("none") {
        "tree" => (tree_sum(depth, 1), at(2)),
        "rounds" => {
            let n = at(2);
            (if n > 0 { tree_sum(depth, n - 1) } else { 0 }, at(3))
        }
        "twice" => (tree_sum(depth, 1) + tree_sum(depth, 2), at(2)),
        _ => (0, 0),
    };
    let mut out = format!("{answer}\n");
    for i in 0..lines {
        out.push_str(&format!("line {i}\n"));
    }
    out
}

/// Every run [`answers_as_written`] makes.
const RUNS: &[&[&str]] = &[
    &["none"],
    &["tree", "0", "0"],
    &["tree", "1", "3"],
    &["tree", "12", "0"],
    &["tree", "12", "40000"],
    &["rounds", "10", "0", "1"],
    &["rounds", "10", "1", "0"],
    &["rounds", "10", "5", "2"],
    &["twice", "10", "1"],
];

/// [`PROGRAM`] linked with a probe that prints nothing.
const QUIET: &str = "int buri_exit_frees_probe;\n";

/// Runs every [`RUNS`] case as shipped and under the heap check.
fn check(name: &str, binary: &std::path::Path) {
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
                    "{name} {how} {args:?}: status {}, {} bytes of {}: {}",
                    r.status,
                    r.stdout.len(),
                    want.len(),
                    r.stderr
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// **A program whose values are still live as it ends prints all it printed**,
/// the 40,000 lines after its last tree died included, and the heap check
/// finds every block freed.
#[test]
fn a_program_ending_with_live_values_answers_as_written() {
    for (backend, build) in crate::e2e::probed_builds(QUIET) {
        let binary = build("exit-frees", PROGRAM);
        check(backend, &binary);
    }
}

/// **The same in a program `buri build --release` made.**
#[test]
fn a_program_ending_with_live_values_answers_as_written_when_built_by_the_cli() {
    if crate::e2e::build_modes().iter().all(|(b, _)| *b != "llvm") {
        return;
    }
    let (_dir, binary) =
        crate::shared::buri_built("native-exit-frees", "cli", PROGRAM, &["--release"]);
    check("cli", &binary);
}

/// A probe that allocates one block before `main` and never frees it.
const LEAK: &str = r#"
#include <stdint.h>
extern void *buri_rt_alloc(uint64_t payload);
static void *buri_leaked;
__attribute__((constructor)) static void buri_leak_probe(void) {
  buri_leaked = buri_rt_alloc(24);
}
"#;

/// **The heap check still finds a leak** in a program whose last tree is
/// still live as it ends: exactly the one block nothing freed, and none of the
/// tree's.
#[test]
fn the_heap_check_finds_a_leak_beside_values_live_at_the_end() {
    for (backend, build) in crate::e2e::probed_builds(LEAK) {
        let binary = build("exit-frees-leak", PROGRAM);
        for args in [&["tree", "12", "0"][..], &["rounds", "10", "3", "0"]] {
            let r = ran_command(heap_checked(std::process::Command::new(&binary).args(args)));
            assert_eq!(r.stdout, expected(args), "{backend} {args:?}: {}", r.stderr);
            assert_eq!(
                leaked_blocks(r.status, &r.stderr),
                Some(1),
                "{backend} {args:?}: status {}: {}",
                r.status,
                r.stderr
            );
        }
    }
}

/// A probe that prints the most memory the process held, in the unit
/// `getrusage` gives.
const PEAK: &str = r#"
#include <stdio.h>
#include <sys/resource.h>
__attribute__((destructor)) static void buri_peak_probe(void) {
  struct rusage u;
  getrusage(RUSAGE_SELF, &u);
  fprintf(stderr, "peak=%ld\n", (long)u.ru_maxrss);
}
"#;

/// The peak a [`PEAK`]-linked run printed.
fn peak(stderr: &str) -> u64 {
    stderr
        .lines()
        .find_map(|l| l.strip_prefix("peak="))
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or_else(|| panic!("the probe printed nothing: {stderr:?}"))
}

/// **A tree that died stops holding its memory once the program builds
/// again**: a program that builds a second tree of 2^20 nodes after the
/// first died needs little more memory than one that builds one.
///
/// The peak is the program's own, so it runs as shipped even when
/// `BURI_MEMCHECK` asks for Valgrind: under Valgrind, `getrusage` reports the
/// tool's memory, which grows by half for a C program that frees its first
/// tree before building the second. [`RUNS`] runs `twice` under the tool.
#[test]
fn a_dead_tree_gives_its_memory_to_the_next() {
    for (backend, build) in crate::e2e::probed_builds(PEAK) {
        let binary = build("exit-frees-peak", PROGRAM);
        let mut peaks = Vec::new();
        for args in [&["tree", "20", "0"][..], &["twice", "20", "0"]] {
            let out = std::process::Command::new(&binary)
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
            peaks.push(peak(&stderr));
        }
        let (one, two) = (peaks[0], peaks[1]);
        eprintln!("{backend}: peak {one} for one tree, {two} for two");
        assert!(
            two * 4 < one * 5,
            "{backend}: the second tree took the peak from {one} to {two}"
        );
    }
}

/// **A tree still live as `main` ends costs nothing to give back**, counted
/// rather than timed: a node costs what building and summing it does.
///
/// In instructions a node, on LLVM on arm64, it measured 356 while every node
/// was freed as `main` ended, and 304 once the tree was left to the system.
#[test]
fn a_tree_live_at_the_end_costs_nothing_to_give_back() {
    const DEPTH: u32 = 18;
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_builds(QUIET) {
        let binary = build("exit-frees-costs", PROGRAM);
        let (idle, idle_n) = measured(&binary, &["tree", "0", "0"]);
        let (busy, busy_n) = measured(&binary, &["tree", &DEPTH.to_string(), "0"]);
        assert_eq!(idle.stdout, "0\n", "{backend}: {}", idle.stderr);
        assert_eq!(
            busy.stdout,
            format!("{}\n", tree_sum(DEPTH, 1)),
            "{backend}: {}",
            busy.stderr
        );
        let (Some(idle_n), Some(busy_n)) = (idle_n, busy_n) else {
            continue;
        };
        let per = busy_n.saturating_sub(idle_n) / ((1 << DEPTH) - 1);
        eprintln!("{backend}: {per} instructions a node");
        let bounded = backend == "llvm" && cfg!(target_arch = "aarch64");
        if bounded && per > BOUND {
            failures.push(format!(
                "{backend}: {per} instructions a node, over {BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// [`a_tree_live_at_the_end_costs_nothing_to_give_back`]'s bound.
const BOUND: u64 = 320;

/// **A tree built after the last one died takes that tree's blocks**, counted
/// rather than timed, in a program `buri build --release` made. The count is
/// what eight more trees of 2^16 nodes cost a node, each tree built after the
/// one before it died.
///
/// In instructions a node, on LLVM on arm64, it measured 233 while the
/// runtime gave each dead tree's blocks back during the free that killed it,
/// and 183 once they waited in the cache for the next tree.
#[test]
fn a_tree_built_again_takes_the_dead_trees_blocks() {
    const DEPTH: u32 = 16;
    const MORE: u64 = 8;
    if crate::e2e::build_modes().iter().all(|(b, _)| *b != "llvm") {
        return;
    }
    let (_dir, binary) =
        crate::shared::buri_built("native-exit-frees-again", "cli", PROGRAM, &["--release"]);
    let depth = DEPTH.to_string();
    let one = ["rounds", &depth, "1", "0"];
    let many = ["rounds", &depth, &(MORE + 1).to_string(), "0"];
    let (first, first_n) = measured(&binary, &one);
    let (last, last_n) = measured(&binary, &many);
    assert_eq!(first.stdout, expected(&one), "{}", first.stderr);
    assert_eq!(last.stdout, expected(&many), "{}", last.stderr);
    let (Some(first_n), Some(last_n)) = (first_n, last_n) else {
        return;
    };
    let per = last_n.saturating_sub(first_n) / (MORE * ((1 << DEPTH) - 1));
    eprintln!("{per} instructions a node");
    if cfg!(target_arch = "aarch64") {
        assert!(
            per <= AGAIN_BOUND,
            "{per} instructions a node, over {AGAIN_BOUND}"
        );
    }
}

/// [`a_tree_built_again_takes_the_dead_trees_blocks`]'s bound.
const AGAIN_BOUND: u64 = 195;
