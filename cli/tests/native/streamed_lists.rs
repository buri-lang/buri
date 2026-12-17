//! Lists built from a `list.range`, natively: what `map`, `filter`,
//! `filterMap` and `list.generate` answer over empty, reversed, negative and
//! near-`Int`-end ranges, that a step leaving `Int` stops with an overflow and
//! a range too long for memory stops as one, and that `list.generate` builds
//! no range of positions.

use crate::shared::{heap_checked, ran_command};

/// The lists, shared by the program and the `buri test` source. `answer`
/// builds the list `name` over `lo..hi` with `k` and describes it.
const LISTS: &str = r#"
fn summary<C: Allocator>(ctx: C, xs: [Int]): Str {
    let sum = xs.fold(fn(a, x) => a + x, 0);
    let last = xs.getOr(xs.length() - 1, -1);
    str.format(ctx, "${xs.length()} ${xs.getOr(0, -1)} ${last} ${sum}")
}

fn rounds<C: Allocator>(ctx: C, board: [Int], k: Int, left: Int): [Int] {
    if (left <= 0) {
        board
    } else {
        let n = board.length();
        rounds(ctx, list.generate(ctx, n, fn(i) => board.getOr((i + k) % n, 0) % 1000 + 1), k, left - 1)
    }
}

fn answer<C: Allocator>(ctx: C, name: Str, lo: Int, hi: Int, k: Int): Str {
    match (name) {
        "map" => summary(ctx, list.range(ctx, lo, hi).map(ctx, fn(x) => x * k)),
        "generate" => summary(ctx, list.generate(ctx, hi - lo, fn(i) => i * k + lo)),
        "filter" => summary(ctx, list.range(ctx, lo, hi).filter(ctx, fn(x) => x % 3 == 0)),
        "filterMap" => {
            let xs = list.range(ctx, lo, hi)
                .filterMap(ctx, fn(x) => if (x % 2 == 0) { .Some(x / 2 + k) } else { .None });
            summary(ctx, xs)
        },
        "chained" => {
            summary(ctx, list.range(ctx, lo, hi).map(ctx, fn(x) => x + k).filter(ctx, fn(x) => x % 2 == 0))
        },
        "texts" => {
            let ts = list.range(ctx, lo, hi).mapCtx(ctx, fn(c, x) => str.fromInt(c, x * k));
            summary(ctx, ts.map(ctx, fn(t) => t.length()))
        },
        "bytes" => {
            let bs = list.range(ctx, lo, hi).map(ctx, fn(x) => (x * k).wrapToU8());
            summary(ctx, bs.map(ctx, fn(b) => b.toI64()))
        },
        "rounds" => summary(ctx, rounds(ctx, list.range(ctx, lo, hi), k, 4)),
        "cost" => {
            let board = rounds(ctx, list.range(ctx, 0, hi), k, lo);
            str.format(ctx, "${board.fold(fn(a, x) => (a + x) % 1000, 0)}")
        },
        _ => "0",
    }
}
"#;

/// The lists [`LISTS`] names that every range runs.
const NAMES: [&str; 8] = [
    "map",
    "generate",
    "filter",
    "filterMap",
    "chained",
    "texts",
    "bytes",
    "rounds",
];

/// `summary` of `xs`, or `None` where its sum leaves `Int`.
fn summary(xs: &[i64]) -> Option<String> {
    let sum = xs.iter().try_fold(0i64, |a, x| a.checked_add(*x))?;
    let first = xs.first().copied().unwrap_or(-1);
    let last = xs.last().copied().unwrap_or(-1);
    Some(format!("{} {first} {last} {sum}", xs.len()))
}

/// The board `rounds` answers after `left` rounds from `board`.
fn rounds(mut board: Vec<i64>, k: i64, left: i64) -> Option<Vec<i64>> {
    for _ in 0..left.max(0) {
        let n = board.len() as i64;
        let mut next = Vec::with_capacity(board.len());
        for i in 0..n {
            let at = i.checked_add(k)? % n;
            let v = board.get(usize::try_from(at).ok()?).copied().unwrap_or(0);
            next.push(v % 1000 + 1);
        }
        board = next;
    }
    Some(board)
}

/// What the list `name` answers over `lo..hi` with `k`, or `None` where one
/// of its operations leaves `Int`.
fn expected(name: &str, lo: i64, hi: i64, k: i64) -> Option<String> {
    let xs = || lo..hi;
    let list: Vec<i64> = match name {
        "map" => xs().map(|x| x.checked_mul(k)).collect::<Option<_>>()?,
        "generate" => (0..hi - lo)
            .map(|i| i.checked_mul(k)?.checked_add(lo))
            .collect::<Option<_>>()?,
        "filter" => xs().filter(|x| x % 3 == 0).collect(),
        "filterMap" => xs().filter(|x| x % 2 == 0).map(|x| x / 2 + k).collect(),
        "chained" => xs()
            .map(|x| x.checked_add(k))
            .collect::<Option<Vec<_>>>()?
            .into_iter()
            .filter(|x| x % 2 == 0)
            .collect(),
        "texts" => xs()
            .map(|x| Some(x.checked_mul(k)?.to_string().len() as i64))
            .collect::<Option<_>>()?,
        "bytes" => xs()
            .map(|x| Some(i64::from(x.checked_mul(k)? as u8)))
            .collect::<Option<_>>()?,
        "rounds" => rounds(xs().collect(), k, 4)?,
        _ => {
            let board = rounds((0..hi).collect(), k, lo)?;
            let n = board.iter().fold(0, |a, x| (a + x) % 1000);
            return Some(n.to_string());
        }
    };
    summary(&list)
}

/// What the `buri test` source imports.
const PRELUDE: &str = r#"from "core/list" import * as list;
from "core/str" import * as str;
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };
"#;

/// The program: `<name> <lo> <hi> <k>` prints what [`LISTS`]' `answer` says.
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
    io.println(ctx, answer(host.alloc, name, lo, hi, k)).mapErr(fn(_e) => "stdout")
}
"#;

fn program() -> String {
    format!(
        "from \"core/list\" import * as list;\nfrom \"core/str\" import * as str;\n\
         from \"platform/effect\" import {{ Allocator, Environment, Stdout }};\n{LISTS}{PROGRAM}"
    )
}

/// The ranges every list is built over, as `(lo, hi, k)`: empty, one
/// element, reversed, negative, across zero, and short ranges at each end of
/// `Int`.
const RANGES: [(i64, i64, i64); 10] = [
    (0, 0, 3),
    (5, 5, 3),
    (4, 5, 3),
    (9, 2, 3),
    (-1, -10, 3),
    (-20, -3, 2),
    (-7, 13, 5),
    (0, 40, 7),
    (i64::MAX - 3, i64::MAX, 0),
    (i64::MIN, i64::MIN + 3, 0),
];

/// Lists whose steps leave `Int` partway along, as `(name, lo, hi, k)`.
const OVERFLOWS: [(&str, i64, i64, i64); 4] = [
    ("map", 0, 10, i64::MAX / 5),
    ("generate", 0, 10, i64::MAX / 5),
    ("texts", -10, 0, i64::MAX / 4),
    ("chained", i64::MAX - 5, i64::MAX, 3),
];

/// Lists over ranges too long for any memory, as `(name, lo, hi, k)`.
const HUGE: [(&str, i64, i64, i64); 4] = [
    ("map", i64::MIN, i64::MAX, 1),
    ("filter", 0, i64::MAX, 1),
    ("filterMap", -(1 << 60), 1 << 60, 1),
    ("generate", 0, 1 << 50, 1),
];

/// Runs every case on `binary`.
fn answers(backend: &str, binary: &std::path::Path) {
    let mut runs: Vec<(&str, i64, i64, i64)> = Vec::new();
    for (lo, hi, k) in RANGES {
        runs.extend(NAMES.iter().map(|n| (*n, lo, hi, k)));
    }
    runs.extend(OVERFLOWS);
    for (name, lo, hi, k) in runs.iter().chain(HUGE.iter()) {
        let args = [
            name.to_string(),
            lo.to_string(),
            hi.to_string(),
            k.to_string(),
        ];
        let r = ran_command(heap_checked(std::process::Command::new(binary).args(&args)));
        // Never worked out for a huge range: its list wouldn't fit here either.
        let huge = HUGE.contains(&(*name, *lo, *hi, *k));
        let want = if huge {
            None
        } else {
            expected(name, *lo, *hi, *k)
        };
        match want {
            Some(v) => {
                assert_eq!(r.status, 0, "{backend} {args:?}: {}", r.stderr);
                assert_eq!(r.stdout, format!("{v}\n"), "{backend} {args:?}");
            }
            None => {
                let stop = if huge {
                    "abort: out of memory"
                } else {
                    "abort: integer overflow\n"
                };
                assert_ne!(r.status, 0, "{backend} {args:?}: printed {}", r.stdout);
                assert_eq!(r.stdout, "", "{backend} {args:?}");
                assert!(
                    r.stderr.starts_with(stop),
                    "{backend} {args:?}: {}",
                    r.stderr
                );
            }
        }
    }
}

/// **A list built from a range answers as one built from a list does**,
/// natively, on every backend: `map`, `mapCtx`, `filter`, `filterMap` and
/// `list.generate` over empty, reversed, negative and near-`Int`-end ranges,
/// a step that leaves `Int`, and ranges too long for memory, which stop as
/// out of memory. Under the heap check.
#[test]
fn a_list_built_from_a_range_answers_as_from_a_list() {
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("streamed-lists", &program());
        answers(backend, &binary);
    }
}

/// **The same, in programs `buri build` made**, in dev and release.
#[test]
fn lists_built_from_a_range_answer_the_same_when_built_by_the_cli() {
    let repo = crate::sweep::owned("native-streamed-lists", "cli");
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
fn lists_built_from_a_range_answer_the_same_under_buri_test() {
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
        "{LISTS}\ntest \"lists built from a range\" {{\n\
         \x20   let ctx = context {{ Allocator: alloc() }};\n{}\n}}\n",
        cases.join("\n")
    );
    crate::match_moves::passes_with("streamed-lists-cli", PRELUDE, &test, 1);
}

/// Rounds of `list.generate` the cost run makes.
const ROUNDS: u64 = 20;

/// **A round of `list.generate` takes two blocks**, counted rather than
/// timed: the list it answers and the record of what its step captures. The
/// range of positions takes none, and the step is the closure the caller
/// wrote, with no second closure around it.
#[test]
fn a_generated_list_builds_no_range() {
    let mut failures = Vec::new();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("streamed-lists-cost", &program());
        let (lo, hi, k) = (ROUNDS as i64, 1000, 7);
        let want = format!("{}\n", expected("cost", lo, hi, k).unwrap_or_default());
        let (_, blocks) = crate::collection_costs::per_op(
            backend,
            &binary,
            "cost",
            &[&lo.to_string(), &hi.to_string(), &k.to_string()],
            1,
            &want,
        );
        eprintln!("{backend}: {blocks} blocks for {ROUNDS} rounds");
        // Each round builds its board and nothing else: the step is called
        // directly with what it captured. The first board is a range a
        // function keeps, so it is built.
        if blocks > ROUNDS + 1 {
            failures.push(format!("{backend}: {blocks} blocks for {ROUNDS} rounds"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
