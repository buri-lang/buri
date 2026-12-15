//! Programs that free a large heap and build it again, or free it and go on
//! small, natively, on every native backend built in: how many pages the
//! allocator gives back to the system and faults in again, counted by the
//! runtime rather than measured.

use crate::hang::Capped;
use crate::shared::{heap_checked, ran_command};

/// [`crate::shared::ALLOC_PROBE`], plus a line with the pages given back to the
/// system and the pages faulted in again over the whole run.
fn pages_probe() -> String {
    format!(
        "{}
extern uint64_t buri_rt_pages_released(void);
extern uint64_t buri_rt_pages_reused(void);
__attribute__((destructor)) static void buri_pages_probe(void) {{
  fprintf(stderr, \"pages=%llu %llu\\n\",
          (unsigned long long)buri_rt_pages_released(),
          (unsigned long long)buri_rt_pages_reused());
}}
",
        crate::shared::ALLOC_PROBE
    )
}

/// The pages given back and the pages faulted in again, from a
/// [`pages_probe`]-linked run's standard error.
fn pages(stderr: &str) -> (u64, u64) {
    let line = stderr
        .lines()
        .find_map(|l| l.strip_prefix("pages="))
        .unwrap_or_else(|| panic!("the probe printed nothing: {stderr:?}"));
    let (released, reused) = line.split_once(' ').unwrap();
    (released.parse().unwrap(), reused.parse().unwrap())
}

/// A tree of `2^depth - 1` nodes of three words each, every one at least a
/// 40-byte block: 2^19 nodes is 20 MB or more, past the 8 MB the allocator
/// always keeps. `main` takes a mode and a count `n`. `bursts` builds the
/// tree of depth 19, sums it, which frees it, and does that `n` times.
/// `run` builds and sums the tree of depth 20, then makes and drops `n`
/// small lists. `wait` builds and sums that tree, then sleeps a millisecond.
/// Each prints what it summed.
const TREES: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/time" import * as time;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Clock, Environment, Stdout };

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

fn rounds(i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc } else { rounds(i + 1, n, acc + sum(build(19, i))) }
}

fn churn<C: Allocator>(ctx: C, i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc } else { churn(ctx, i + 1, n, acc + list.range(ctx, 0, i % 9).length()) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Clock: host.clock, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let n = args.get(1).andThen(fn(s) => s.toInt()).withDefault(0);
  let answer = match (args.first()) {
    .Some("bursts") => rounds(0, n, 0),
    .Some("run") => {
      let big = sum(build(20, 1));
      big + churn(ctx, 0, n, 0)
    },
    .Some("wait") => {
      let big = sum(build(20, 1));
      let _ = time.sleep(ctx, time.milliseconds(1));
      big
    },
    _ => 0,
  };
  io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

/// Runs `binary` with `args`, checks it printed `want`, and answers the
/// probe's pages. Then runs it under the heap check, which must print the
/// same and find nothing left over.
///
/// The counted run is never under Valgrind: there the allocator hands every
/// block to the system, so it has no pages to pool or give back. The heap
/// check's run is the one Memcheck checks.
fn run(backend: &str, binary: &std::path::Path, args: &[&str], want: &str) -> (u64, u64) {
    let shipped = std::process::Command::new(binary)
        .args(args)
        .capped_output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&shipped.stderr);
    assert!(shipped.status.success(), "{backend} {args:?}: {stderr}");
    assert_eq!(
        String::from_utf8_lossy(&shipped.stdout),
        want,
        "{backend} {args:?}"
    );
    let checked = ran_command(heap_checked(std::process::Command::new(binary).args(args)));
    assert_eq!(checked.status, 0, "{backend} {args:?}: {}", checked.stderr);
    assert_eq!(checked.stdout, want, "{backend} {args:?}");
    let counted = pages(&stderr);
    eprintln!("{backend} {args:?}: {counted:?} pages released, reused");
    counted
}

/// **A program that frees a large tree and builds another keeps its pages.**
/// Each round's tree is 20 MB or more, past the 8 MB the allocator always
/// keeps. The pages a round frees stay pooled while the pool grows, and the
/// next round takes them, so none is given back and faulted in again. Before,
/// the pages past 8 MB went back on every sweep of the block cache, and eight
/// rounds faulted in about 3,600 again.
#[test]
fn a_tree_freed_and_built_again_in_bursts_reuses_its_pages() {
    let probe = pages_probe();
    for (backend, build) in crate::e2e::probed_builds(&probe) {
        let binary = build("page-decay-bursts", TREES);
        let (_, reused) = run(backend, &binary, &["bursts", "8"], "2932028910244\n");
        assert!(
            reused < 64,
            "{backend}: eight rounds faulted in {reused} pages again"
        );
    }
}

/// **A program that frees a large tree and goes on small gives the memory
/// back**, both when it keeps allocating small blocks and when it waits. The
/// tree is 40 MB or more, so at least 30 MB lies past the 8 MB kept: 960
/// pages.
#[test]
fn a_large_tree_freed_goes_back_whether_the_program_runs_small_or_waits() {
    let probe = pages_probe();
    for (backend, build) in crate::e2e::probed_builds(&probe) {
        let binary = build("page-decay-drop", TREES);
        for (args, want) in [
            (["run", "200000"], "549756089593\n"),
            (["wait", "0"], "549755289600\n"),
        ] {
            let (released, _) = run(backend, &binary, &args, want);
            assert!(
                released >= 960,
                "{backend} {args:?}: only {released} pages went back"
            );
        }
    }
}
