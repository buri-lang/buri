//! Chains over a `list.range`, natively: what they answer for ranges that are
//! empty, reversed, negative and at `Int`'s ends, that one whose arithmetic
//! leaves `Int` stops with an overflow, that steps with effects run in the
//! order they are written, and that a chain over a range allocates nothing.

use crate::shared::{heap_checked, ran_command};

/// The chains, shared by the program and the `buri test` source. `answer`
/// runs the chain `name` over `lo..hi` with `k`.
const CHAINS: &str = r#"
fn rounds<C: Allocator>(ctx: C, xs: [Int], k: Int, acc: Int): Int {
    if (k == 0) {
        acc
    } else {
        let s = xs
            .map(ctx, fn(x) => x * 3 + k)
            .filter(ctx, fn(x) => x % 2 == 0)
            .map(ctx, fn(x) => x / 2 + 1)
            .fold(fn(a, x) => a + x, 0);
        rounds(ctx, xs, k - 1, (acc + s) % 1000000007)
    }
}

fn measured<C: Allocator>(ctx: C, xs: [Int], k: Int, acc: Int): Int {
    if (k == 0) {
        acc + xs.length()
    } else {
        measured(ctx, xs, k - 1, acc + xs.count(fn(x) => x % k == 0))
    }
}

fn deep(xs: [Int], k: Int): Int {
    if (k == 0) { 0 } else { xs.count(fn(x) => x % k == 0) + deep(xs, k - 1) }
}

fn captured(xs: [Int], k: Int): Int {
    xs.fold(fn(a, x) => a + x * k, 0) + xs.count(fn(x) => xs.length() > x + k)
}

fn size(xs: [Int]): Int { xs.length() }

fn twice(x: Int): Int { x * 2 }

fn plus(a: Int, x: Int): Int { a + x }

fn named<C: Allocator>(ctx: C, xs: [Int], k: Int): Int {
    xs.map(ctx, twice).fold(fn(a, x) => a + x * k, 0) + xs.map(ctx, fn(x) => x + k).fold(plus, 0)
}

fn same(xs: [Int]): [Int] { xs }

fn through(xs: [Int], k: Int): Int { same(xs).count(fn(x) => x > k) }

fn swapped(xs: [Int], ys: [Int], k: Int, acc: Int): Int {
    if (k == 0) { acc } else { swapped(ys, xs, k - 1, acc + xs.count(fn(x) => x % 2 == 0)) }
}

fn nested(xs: [Int], k: Int): Int {
    let above = fn(y) => xs.count(fn(x) => x > y);
    above(k) + above(k + 1)
}

fn answer<C: Allocator>(ctx: C, name: Str, lo: Int, hi: Int, k: Int): Str {
    match (name) {
        "fold" => {
            let n = list.range(ctx, lo, hi)
                .map(ctx, fn(x) => x * k + 1)
                .filter(ctx, fn(x) => x % 3 != 0)
                .fold(fn(a, x) => a + x, 0);
            str.format(ctx, "${n}")
        },
        "count" => {
            let n = list.range(ctx, lo, hi).map(ctx, fn(x) => x - k).count(fn(x) => x % 2 == 0);
            str.format(ctx, "${n}")
        },
        "length" => {
            let n = list.range(ctx, lo, hi).filter(ctx, fn(x) => x > k).length();
            str.format(ctx, "${n}")
        },
        "any" => {
            let b = list.range(ctx, lo, hi).any(fn(x) => x > k);
            str.format(ctx, "${b}")
        },
        "all" => {
            let b = list.range(ctx, lo, hi).all(fn(x) => x < k);
            str.format(ctx, "${b}")
        },
        "find" => {
            let n = list.range(ctx, lo, hi).map(ctx, fn(x) => x * 2).find(fn(x) => x > k).withDefault(-1);
            str.format(ctx, "${n}")
        },
        "findIndex" => {
            let n = list.range(ctx, lo, hi).findIndex(fn(x) => x >= k).withDefault(-1);
            str.format(ctx, "${n}")
        },
        "foldResult" => {
            let r = list.range(ctx, lo, hi).foldResult(fn(a, x) => if (x == k) { .Err(a) } else { .Ok(a + x) }, 0);
            match (r) {
                .Ok(v) => str.format(ctx, "ok ${v}"),
                .Err(v) => str.format(ctx, "err ${v}"),
            }
        },
        "shared" => {
            let xs = list.range(ctx, lo, hi);
            let n = xs.fold(fn(a, x) => a + x * k, 0) + xs.length();
            str.format(ctx, "${n}")
        },
        "texts" => {
            let n = list.range(ctx, lo, hi).mapCtx(ctx, fn(c, x) => str.fromInt(c, x * k)).fold(fn(a, s) => a + s.length(), 0);
            str.format(ctx, "${n}")
        },
        "rounds" => str.format(ctx, "${rounds(ctx, list.range(ctx, lo, hi), k, 0)}"),
        "measured" => str.format(ctx, "${measured(ctx, list.range(ctx, lo, hi), k, 0)}"),
        "again" => str.format(ctx, "${rounds(ctx, list.range(ctx, lo, hi), k, 1)}"),
        "deep" => str.format(ctx, "${deep(list.range(ctx, lo, hi), k)}"),
        "captured" => str.format(ctx, "${captured(list.range(ctx, lo, hi), k)}"),
        "size" => str.format(ctx, "${size(list.range(ctx, lo, hi))}"),
        "named" => str.format(ctx, "${named(ctx, list.range(ctx, lo, hi), k)}"),
        "through" => str.format(ctx, "${through(list.range(ctx, lo, hi), k)}"),
        "swapped" => str.format(ctx, "${swapped(list.range(ctx, lo, hi), list.range(ctx, 0, k), k, 0)}"),
        "nested" => str.format(ctx, "${nested(list.range(ctx, lo, hi), k)}"),
        _ => "0",
    }
}
"#;

/// The chains [`CHAINS`] names.
const NAMES: [&str; 20] = [
    "fold",
    "count",
    "length",
    "any",
    "all",
    "find",
    "findIndex",
    "foldResult",
    "shared",
    "texts",
    "rounds",
    "measured",
    "again",
    "deep",
    "captured",
    "size",
    "named",
    "through",
    "swapped",
    "nested",
];

/// What the chain `name` answers over `lo..hi` with `k`, or `None` where one
/// of its operations leaves `Int`.
fn expected(name: &str, lo: i64, hi: i64, k: i64) -> Option<String> {
    let xs = || lo..hi;
    let length = hi.saturating_sub(lo).max(0);
    let sum = |f: &dyn Fn(i64) -> Option<i64>| xs().try_fold(0i64, |a, x| a.checked_add(f(x)?));
    Some(match name {
        "fold" => xs()
            .map(|x| x.checked_mul(k)?.checked_add(1))
            .try_fold(0i64, |a, y| {
                let y = y?;
                if y % 3 != 0 {
                    a.checked_add(y)
                } else {
                    Some(a)
                }
            })?
            .to_string(),
        "count" => {
            let mut n = 0i64;
            for x in xs() {
                n += i64::from(x.checked_sub(k)? % 2 == 0);
            }
            n.to_string()
        }
        "length" => xs().filter(|x| *x > k).count().to_string(),
        "any" => xs().any(|x| x > k).to_string(),
        "all" => xs().all(|x| x < k).to_string(),
        "find" => {
            let mut found = -1;
            for x in xs() {
                let y = x.checked_mul(2)?;
                if y > k {
                    found = y;
                    break;
                }
            }
            found.to_string()
        }
        "findIndex" => xs()
            .position(|x| x >= k)
            .map_or(-1, |i| i as i64)
            .to_string(),
        "foldResult" => {
            let mut a = 0i64;
            for x in xs() {
                if x == k {
                    return Some(format!("err {a}"));
                }
                a = a.checked_add(x)?;
            }
            format!("ok {a}")
        }
        "shared" => sum(&|x| x.checked_mul(k))?.checked_add(length)?.to_string(),
        "texts" => sum(&|x| Some(x.checked_mul(k)?.to_string().len() as i64))?.to_string(),
        "rounds" | "again" => {
            let mut acc = i64::from(name == "again");
            for r in (1..=k).rev() {
                let s = sum(&|x| {
                    let y = x.checked_mul(3)?.checked_add(r)?;
                    Some(if y % 2 == 0 { y / 2 + 1 } else { 0 })
                })?;
                acc = acc.checked_add(s)? % 1_000_000_007;
            }
            acc.to_string()
        }
        "captured" => {
            let folded = sum(&|x| x.checked_mul(k))?;
            let mut n = 0i64;
            for x in xs() {
                n += i64::from(length > x.checked_add(k)?);
            }
            folded.checked_add(n)?.to_string()
        }
        "size" => length.to_string(),
        "named" => sum(&|x| x.checked_mul(2)?.checked_mul(k))?
            .checked_add(sum(&|x| x.checked_add(k))?)?
            .to_string(),
        "through" => xs().filter(|x| *x > k).count().to_string(),
        "swapped" => {
            let mut acc = 0i64;
            for round in 0..k {
                let evens = if round % 2 == 0 { lo..hi } else { 0..k };
                acc += evens.filter(|x| x % 2 == 0).count() as i64;
            }
            acc.to_string()
        }
        "nested" => {
            let above = k.checked_add(1)?;
            (xs().filter(|x| *x > k).count() + xs().filter(|x| *x > above).count()).to_string()
        }
        _ => {
            let mut acc = 0i64;
            for r in (1..=k).rev() {
                acc += xs().filter(|x| x % r == 0).count() as i64;
            }
            let length = if name == "measured" { length } else { 0 };
            (acc + length).to_string()
        }
    })
}

/// What the `buri test` source imports.
const PRELUDE: &str = r#"from "core/list" import * as list;
from "core/str" import * as str;
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };
"#;

/// The program: `<name> <lo> <hi> <k>` prints what the chain `name` answers
/// over `lo..hi` with `k`. `effects <lo> <hi> <k>` prints each element as a
/// `map` that multiplies it by `k` reads it, then each product as a `fold`
/// adds it, then the sum. `printed <lo> <hi> <k>` is the same with a `map`
/// that prints nothing.
const PROGRAM: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
    let name = env.arguments(ctx).first().withDefault("");
    let args = env.arguments(ctx).map(ctx, fn(s) => s.toInt().withDefault(0));
    let lo = args.get(1).withDefault(0);
    let hi = args.get(2).withDefault(0);
    let k = args.get(3).withDefault(0);
    let said = match (name) {
        "effects" => {
            let sum = list.range(host.alloc, lo, hi)
                .map(host.alloc, fn(x) => {
                    let _ = io.println(host.stdout, "map ${x}").ignore();
                    x * k
                })
                .fold(fn(a, x) => {
                    let _ = io.println(host.stdout, "fold ${x}").ignore();
                    a + x
                }, 0);
            str.format(ctx, "${sum}")
        },
        "printed" => {
            let sum = list.range(host.alloc, lo, hi)
                .map(host.alloc, fn(x) => x * k)
                .fold(fn(a, x) => {
                    let _ = io.println(host.stdout, "fold ${x}").ignore();
                    a + x
                }, 0);
            str.format(ctx, "${sum}")
        },
        _ => answer(host.alloc, name, lo, hi, k),
    };
    io.println(ctx, said).mapErr(fn(_e) => "stdout")
}
"#;

fn program() -> String {
    format!(
        "from \"core/list\" import * as list;\nfrom \"core/str\" import * as str;\n\
         from \"platform/effect\" import {{ Allocator, Environment, Stdout }};\n{CHAINS}{PROGRAM}"
    )
}

/// The ranges every chain runs over, as `(lo, hi, k)`: empty, one element,
/// reversed, negative, across zero, and short ranges at each end of `Int`.
fn ranges() -> Vec<(i64, i64, i64)> {
    vec![
        (0, 0, 3),
        (5, 5, 3),
        (4, 5, 3),
        (9, 2, 3),
        (-1, -10, 3),
        (-20, -3, 2),
        (-7, 13, 5),
        (0, 40, 7),
        (i64::MAX - 3, i64::MAX, 1),
        (i64::MIN, i64::MIN + 3, 1),
        (i64::MAX - 3, i64::MAX, i64::MAX - 2),
    ]
}

/// Chains over ranges whose length doesn't fit in memory, which stop early,
/// as `(name, lo, hi, k)`.
const HUGE: [(&str, i64, i64, i64); 4] = [
    ("any", i64::MIN, i64::MAX, i64::MIN + 5),
    ("all", i64::MIN, i64::MAX, i64::MIN + 9),
    ("findIndex", i64::MIN, i64::MAX, i64::MIN + 7),
    ("foldResult", -(1 << 40), 1 << 62, -(1 << 40) + 4),
];

/// Chains whose arithmetic leaves `Int`, as `(name, lo, hi, k)`: a `map`
/// that multiplies past it partway along, a total that passes it at the last
/// element, and a step that passes it on a self-calling round.
const OVERFLOWS: [(&str, i64, i64, i64); 5] = [
    ("fold", 0, 10, i64::MAX / 5),
    ("fold", i64::MAX - 3, i64::MAX, 1),
    ("find", i64::MAX / 2 - 2, i64::MAX / 2 + 3, i64::MAX),
    ("shared", 0, 10, i64::MAX / 7),
    ("rounds", i64::MAX / 3 - 4, i64::MAX / 3 + 4, 2),
];

/// **A chain over a range answers as the same chain over a list does, and
/// stops with an overflow exactly when one of its operations leaves `Int`**,
/// natively, on every backend: for every consumer, over empty, reversed,
/// negative and near-`Int`-end ranges, for a range read twice, a range a
/// function calls itself with, and ranges too long to hold that stop early.
/// Under the heap check.
#[test]
fn a_chain_over_a_range_answers_as_over_a_list() {
    let mut runs: Vec<(&str, i64, i64, i64)> = Vec::new();
    for (lo, hi, k) in ranges() {
        let rounds =
            |n: &&&str| k < 100 || !["rounds", "measured", "again", "deep", "swapped"].contains(*n);
        runs.extend(NAMES.iter().filter(rounds).map(|n| (*n, lo, hi, k)));
    }
    runs.extend(HUGE);
    runs.extend(OVERFLOWS);
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("counted-ranges", &program());
        for (name, lo, hi, k) in &runs {
            let args = [
                name.to_string(),
                lo.to_string(),
                hi.to_string(),
                k.to_string(),
            ];
            let r = ran_command(heap_checked(
                std::process::Command::new(&binary).args(&args),
            ));
            match expected(name, *lo, *hi, *k) {
                Some(v) => {
                    assert_eq!(r.status, 0, "{backend} {args:?}: {}", r.stderr);
                    assert_eq!(r.stdout, format!("{v}\n"), "{backend} {args:?}");
                }
                None => {
                    assert_ne!(r.status, 0, "{backend} {args:?}: printed {}", r.stdout);
                    assert_eq!(r.stdout, "", "{backend} {args:?}");
                    assert!(
                        r.stderr.starts_with("abort: integer overflow\n"),
                        "{backend} {args:?}: {}",
                        r.stderr
                    );
                }
            }
        }
    }
}

/// What `mode` prints over `lo..hi` with `k`, and whether it finishes rather
/// than overflowing: a line per element its `map` reads where that `map`
/// prints (`effects`), then a line per product the `fold` adds, then the
/// sum. Every product is made before the first is added.
fn printed(mode: &str, lo: i64, hi: i64, k: i64) -> (String, bool) {
    let mut out = String::new();
    let mut products = Vec::new();
    for x in lo..hi {
        if mode == "effects" {
            out.push_str(&format!("map {x}\n"));
        }
        match x.checked_mul(k) {
            Some(p) => products.push(p),
            None => return (out, false),
        }
    }
    let mut sum = 0i64;
    for p in products {
        out.push_str(&format!("fold {p}\n"));
        sum += p;
    }
    out.push_str(&format!("{sum}\n"));
    (out, true)
}

/// Runs each printing chain on `binary`, checking it against [`printed`].
fn prints_in_order(backend: &str, binary: &std::path::Path) {
    let runs = [(0, 4, 3), (2, 2, 3), (-3, 2, 5), (0, 6, i64::MAX / 4)];
    for mode in ["effects", "printed"] {
        for (lo, hi, k) in runs {
            let args = [mode.into(), lo.to_string(), hi.to_string(), k.to_string()];
            let r = ran_command(heap_checked(std::process::Command::new(binary).args(&args)));
            let (want, finished) = printed(mode, lo, hi, k);
            assert_eq!(r.stdout, want, "{backend} {args:?}");
            if finished {
                assert_eq!(r.status, 0, "{backend} {args:?}: {}", r.stderr);
            } else {
                assert_ne!(r.status, 0, "{backend} {args:?}");
                assert!(
                    r.stderr.starts_with("abort: integer overflow\n"),
                    "{backend} {args:?}: {}",
                    r.stderr
                );
            }
        }
    }
}

/// **Steps with effects run in the order they are written**: every element
/// goes through a `map` before the `fold` after it adds any, so a `map` that
/// prints prints every element first, and one that overflows stops the
/// program before a `fold` that prints has printed anything, natively, on
/// every backend. Under the heap check.
#[test]
fn steps_with_effects_over_a_range_run_in_order() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("counted-ranges-effects", &program());
        prints_in_order(backend, &binary);
    }
}

/// **The same, in programs `buri build` made**, in dev and release.
#[test]
fn steps_with_effects_run_in_order_when_built_by_the_cli() {
    let modes = crate::e2e::build_modes();
    let repo = crate::sweep::owned("native-counted-ranges", "cli");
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
    for (backend, flags) in modes {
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
        prints_in_order(backend, &binary);
    }
}

/// **The same chains answer the same through `buri test`**, on every
/// backend, in release and on JavaScript. Under the heap check.
#[test]
fn chains_over_a_range_answer_the_same_under_buri_test() {
    let mut cases = Vec::new();
    for (lo, hi, k) in [(0, 0, 3), (9, 2, 3), (-7, 13, 5), (0, 40, 7)] {
        for name in NAMES {
            let want = expected(name, lo, hi, k).unwrap_or_default();
            cases.push(format!(
                "    assert.equal(answer(ctx, {name:?}, {lo}, {hi}, {k}), {want:?});"
            ));
        }
    }
    let test = format!(
        "{CHAINS}\ntest \"chains over a range\" {{\n\
         \x20   let ctx = context {{ Allocator: alloc() }};\n{}\n}}\n",
        cases.join("\n")
    );
    crate::match_moves::passes_with("counted-ranges-cli", PRELUDE, &test, 1);
}

/// What a round of `rounds` over `0..ROUND` may cost an element on arm64, in
/// instructions, per backend. Bounds sit about a fifth above what they
/// measured once the range was counted: llvm 6, stencil 27.
const ROUND_BOUNDS: [(&str, f64); 2] = [("llvm", 7.5), ("stencil", 33.0)];

/// Elements a round of the cost runs reads.
const ROUND: i64 = 10_000;

/// **A chain over a range allocates nothing, and costs few instructions an
/// element**, counted rather than timed: neither the range nor the steps'
/// closures take a block, for a chain in one function and for one a
/// function calls itself with every round.
#[test]
fn a_chain_over_a_range_allocates_nothing() {
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("counted-ranges-cost", &program());
        for (mode, k, ops) in [("fold", 7, ROUND), ("rounds", 20, 20 * ROUND)] {
            let want = format!("{}\n", expected(mode, 0, ROUND, k).unwrap_or_default());
            let (all, blocks) = crate::collection_costs::per_op(
                backend,
                &binary,
                mode,
                &["0", &ROUND.to_string(), &k.to_string()],
                1,
                &want,
            );
            let each = all.map(|n| n as f64 / ops as f64);
            eprintln!("{backend} {mode}: {each:?} instructions an element, {blocks} blocks");
            if blocks != 0 {
                failures.push(format!("{backend} {mode}: {blocks} blocks"));
            }
            let bound = ROUND_BOUNDS
                .iter()
                .find(|(b, _)| *b == backend)
                .map(|b| b.1);
            if let (true, Some(bound), Some(each)) = (
                cfg!(target_arch = "aarch64") && mode == "rounds",
                bound,
                each,
            ) {
                if each > bound {
                    failures.push(format!(
                        "{backend} {mode}: {each} instructions an element, over {bound}"
                    ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
