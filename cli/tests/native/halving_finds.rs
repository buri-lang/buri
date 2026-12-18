//! A loop that finds roots in a forest, halving each path on the way up,
//! natively, on every native backend built in: what it answers, and what a
//! query costs, counted rather than timed.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// `main` takes a mode and `k`. In `halve`, it makes a forest of `N` nodes,
/// each a root or a child of the node at half its index, and asks `k` times
/// whether two nodes drawn from a seeded sequence share a root, halving the
/// path from each.
const PROGRAM: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

let N: Int = 100003;

fn find<C: Allocator>(ctx: C, parent: [Int], x: Int): ([Int], Int) {
    let p = parent.getOr(x, x);
    if (p == x) {
        (parent, x)
    } else {
        let grand = parent.getOr(p, p);
        find(ctx, parent.replaceAt(ctx, x, grand), grand)
    }
}

fn queries<C: Allocator>(ctx: C, parent: [Int], seed: Int, left: Int, same: Int): Int {
    if (left == 0) {
        (same * 7 + parent.getOr(N - 1, 0)) % 1000000007
    } else {
        let s1 = seed * 48271 % 2147483647;
        let s2 = s1 * 48271 % 2147483647;
        let (p1, ra) = find(ctx, parent, s1 % N);
        let (p2, rb) = find(ctx, p1, s2 % N);
        queries(ctx, p2, s2, left - 1, if (ra == rb) { same + 1 } else { same })
    }
}

fn argAt(args: [Str], at: Int): Int { args.get(at).andThen(fn(s) => s.toInt()).withDefault(0) }

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
    let args = env.arguments(ctx);
    let mode = args.first().withDefault("none");
    let k = argAt(args, 1);
    let answer = match (mode) {
        "halve" => {
            let parent = list.range(ctx, 0, N).mapCtx(ctx, fn(_c, x) => if (x % 5 == 0) { x } else { x / 2 });
            queries(ctx, parent, 42, k, 0)
        },
        _ => 0,
    };
    io.println(ctx, "${answer}").mapErr(fn(_e) => "stdout")
}
"#;

const N: i64 = 100_003;

/// [`PROGRAM`]'s `find`.
fn find(parent: &mut [i64], mut x: i64) -> i64 {
    loop {
        let p = parent[usize::try_from(x).unwrap()];
        if p == x {
            return x;
        }
        let grand = parent[usize::try_from(p).unwrap()];
        parent[usize::try_from(x).unwrap()] = grand;
        x = grand;
    }
}

/// What [`PROGRAM`] answers in `halve` for `k`.
fn expected(k: i64) -> i64 {
    let mut parent: Vec<i64> = (0..N).map(|x| if x % 5 == 0 { x } else { x / 2 }).collect();
    let (mut seed, mut same) = (42, 0);
    for _ in 0..k {
        let s1 = seed * 48271 % 2_147_483_647;
        let s2 = s1 * 48271 % 2_147_483_647;
        if find(&mut parent, s1 % N) == find(&mut parent, s2 % N) {
            same += 1;
        }
        seed = s2;
    }
    (same * 7 + parent.last().copied().unwrap_or(0)) % 1_000_000_007
}

/// Runs `halve` for a few `k` and checks what it answers against
/// [`expected`], under the heap check.
fn check(name: &str, binary: &std::path::Path) {
    let mut failures = Vec::new();
    for k in [0, 1, 2, 3, 50, 1000] {
        let args = ["halve".to_string(), k.to_string()];
        let r = ran_command(heap_checked(std::process::Command::new(binary).args(&args)));
        let want = format!("{}\n", expected(k));
        if r.status != 0 || r.stdout != want {
            failures.push(format!(
                "{name} {args:?}: {:?}, want {want:?}: {}",
                r.stdout, r.stderr
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// **Finding roots while halving paths answers as written.**
#[test]
fn halving_finds_answer_as_written() {
    for (backend, build) in crate::e2e::probed_backends() {
        check(backend, &build("halving-finds", PROGRAM));
    }
}

/// **Finding roots answers the same in a program `buri build --release`
/// made.**
#[test]
fn halving_finds_answer_as_written_when_built_by_the_cli() {
    if crate::e2e::build_modes().iter().all(|(b, _)| *b != "llvm") {
        return;
    }
    let (_dir, binary) =
        crate::shared::buri_built("native-halving-finds", "cli", PROGRAM, &["--release"]);
    check("cli", &binary);
}

/// **A loop around a replace keeps its values in registers past the
/// replace's rare path**, counted rather than timed.
///
/// In instructions a query, on LLVM on arm64: about 76 while the rare path
/// was a plain call, which the loop paid for by making its constants again
/// on every pass, and about 70 once that path saved the registers it
/// clobbers itself. The bound sits about halfway.
#[test]
fn a_halving_find_keeps_its_registers() {
    const QUERIES: i64 = 2_000_000;
    let want = expected(QUERIES);
    let k = QUERIES.to_string();
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("halving-find-costs", PROGRAM);
        let (per, _) = per_op(
            backend,
            &binary,
            "halve",
            &[&k],
            u64::try_from(QUERIES).unwrap(),
            &format!("{want}\n"),
        );
        eprintln!("{backend}: {per:?} instructions a query");
        let bounded = backend == "llvm" && cfg!(target_arch = "aarch64");
        if let Some(per) = per.filter(|&p| bounded && p > BOUND) {
            failures.push(format!(
                "{backend}: {per} instructions a query, over {BOUND}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// [`a_halving_find_keeps_its_registers`]'s bound.
const BOUND: u64 = 73;
