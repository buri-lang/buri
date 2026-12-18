//! List literals of constant numbers, such as sha256's round constants,
//! natively, on every native backend built in: what programs that read,
//! change and share them answer, and what reading one in a loop costs,
//! counted rather than timed.
//!
//! Such a literal is a block that is never freed, so everything that writes
//! to one must copy it first: on LLVM, a block of the program's data, and on
//! copy-and-patch, a zero-filled block its first use copies the numbers into.

use crate::collection_costs::per_op;
use crate::shared::{heap_checked, ran_command};

/// Prints one line: tables of `U8`, `I16`, `U32`, `Int` and `Float` read by
/// index; pushed to, replaced in, sliced, joined, reversed and sorted, which
/// each make a list of their own; held in a record and in a closure; read
/// from each step of a fan-out over the host's threads; and the table again
/// afterwards, unchanged.
const ANSWERS: &str = r#"
from "core/io" import * as io;
from "core/str" import * as str;
from "core/list" import * as list;
from "core/tasks" import * as tasks;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout, Tasks };

let PRIMES: [Int] = [2, 3, 5, 7, 11, 13];

struct Held {
  table: [U32],
}

fn table(): [U32] { [0x428a2f98, 0x71374491, 0xb5c0fbcf] }

fn sum(xs: [Int]): Int { xs.fold(fn(a, x) => a + x, 0) }

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout, Tasks: host.tasks };
  let bytes: [U8] = [1, 2, 250];
  let shorts: [I16] = [-300, 7];
  let floats = [0.5, 1.25, -2.0];
  let pushed = PRIMES.push(ctx, 17);
  let replaced = PRIMES.replaceAt(ctx, 0, 100);
  let sliced = PRIMES.slice(ctx, 1, 3);
  let joined = PRIMES.concat(ctx, [1, 1]);
  let reversed = PRIMES.reverse(ctx);
  let sorted = [9, 4, 6].sort(ctx);
  let held = Held { table: table() };
  let pick = fn(i) => PRIMES.getOr(i, 0);
  let shared = PRIMES;
  let fanned = tasks.parallel(ctx, list.range(ctx, 0, 6), fn(c, i, x) => shared.getOr(x, 0) * i);
  let first = str.format(ctx, "${bytes.getOr(2, 0)} ${shorts.getOr(0, 0)} ${table().getOr(2, 0)} ${floats.getOr(1, 0.0)}");
  let second = str.format(ctx, "${sum(pushed)} ${sum(replaced)} ${sum(sliced)} ${sum(joined)}");
  let third = str.format(ctx, "${reversed.getOr(0, 0)} ${sorted.getOr(0, 0)} ${held.table.getOr(1, 0)} ${pick(5)}");
  let fourth = str.format(ctx, "${sum(fanned)} ${sum(PRIMES)} ${PRIMES.length()}");
  io.println(ctx, "${first} ${second} ${third} ${fourth}").mapErr(fn(_e) => "stdout")
}
"#;

/// **Programs that read, change and share constant tables answer the same
/// on every backend**, under the heap check, which also finds no block left
/// over and none freed twice.
#[test]
fn constant_tables_answer_the_same() {
    let want = "250 -300 3049323471 1.25 58 139 8 43 13 4 1899447441 13 143 41 6\n";
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("constant-tables", ANSWERS);
        let ran = ran_command(heap_checked(&mut std::process::Command::new(&binary)));
        assert_eq!(ran.status, 0, "{backend}: {}", ran.stderr);
        assert_eq!(ran.stdout, want, "{backend}");
    }
}

/// `main` takes a mode and a count `n`. In the `table` mode it sums
/// `TABLE.getOr(i % 8, 0)` over `i` below `n`, where `TABLE` is a literal of
/// eight constants. In the `none` mode it does nothing.
const READS: &str = r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

let TABLE: [U32] = [1, 2, 3, 4, 5, 6, 7, 8];

fn reads(i: Int, n: Int, acc: Int): Int {
  if (i >= n) { acc } else { reads(i + 1, n, acc + TABLE.getOr(i % 8, 0).toI64()) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  let n = args.get(1).andThen(fn(s) => s.toInt()).withDefault(0);
  let total = if (args.first().withDefault("") == "table") { reads(0, n, 0) } else { 0 };
  io.println(ctx, "${total}").mapErr(fn(_e) => "stdout")
}
"#;

/// How many reads [`READS`] does.
const READ_COUNT: u64 = 1_000_000;

/// **Reading a constant table in a loop allocates nothing**, on every
/// backend. Each read built the table: an allocation, eight stores and a
/// free, about 60 instructions on LLVM and 190 on copy-and-patch. Now no
/// block is allocated and the table is never counted: LLVM reads one in
/// under 12 instructions, and copy-and-patch in 51. Copy-and-patch then
/// tested the tag of the option `getOr` makes after the read, as the list's
/// release came first, though it does nothing; the read now goes straight to
/// the value, in 48. The bounds are 20 and 50.
#[test]
fn reading_a_constant_table_in_a_loop_allocates_nothing() {
    let want = format!("{}\n", 36 * (READ_COUNT / 8));
    let n = READ_COUNT.to_string();
    for (backend, build) in crate::e2e::probed_backends() {
        let binary = build("constant-table-reads", READS);
        let (instructions, blocks) = per_op(backend, &binary, "table", &[&n], READ_COUNT, &want);
        eprintln!("{backend}: {instructions:?} instructions a read, {blocks} blocks");
        assert_eq!(blocks, 0, "{backend}: blocks allocated reading a table");
        let bound = if backend == "llvm" { 20 } else { 50 };
        if let Some(instructions) = instructions {
            assert!(
                instructions <= bound,
                "{backend}: {instructions} instructions a read, over {bound}"
            );
        }
    }
}

/// **A test reads, changes and shares a library's constant table**: a debug
/// suite on macOS arm64 is an image the test host loads, and the table is
/// the library's, not the unit's that holds the tests.
#[test]
fn a_test_reading_a_librarys_constant_table_passes() {
    if !crate::stencil::supported() {
        return;
    }
    let dir = crate::sweep::owned("constant-tables", "suite");
    std::fs::write(dir.join("REPO.buri"), "").unwrap();
    std::fs::create_dir_all(dir.join("lib/table/test")).unwrap();
    std::fs::write(
        dir.join("lib/table/BUILD.buri"),
        "library {\n  test { sources: [\"test/table.buri\"] }\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("lib/table/lib.buri"),
        "export let TABLE: [U32] = [0x428a2f98, 0x71374491, 0xb5c0fbcf];\n\
         export fn table(): [U32] { [5, 6, 7] }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("lib/table/test/table.buri"),
        "from \"//lib/table\" import { TABLE, table };\n\
         from \"core/testing/assert\" import * as assert;\n\
         from \"platform/effect\" import { Allocator };\n\
         from \"platform/effect/testing\" import { alloc };\n\n\
         test \"reads\" { assert.equal(TABLE.getOr(2, 0), 3049323471); }\n\
         test \"changes a copy\" {\n\
         \x20 let ctx = context { Allocator: alloc() };\n\
         \x20 let changed = TABLE.replaceAt(ctx, 0, 1);\n\
         \x20 assert.equal(changed.getOr(0, 0) + TABLE.getOr(0, 0), 1116352409);\n\
         }\n\
         test \"shares\" {\n\
         \x20 let kept = [table(), table()];\n\
         \x20 assert.equal(kept.fold(fn(a, t) => a + t.getOr(1, 0), 0), 12);\n\
         }\n",
    )
    .unwrap();
    let ran = crate::shared::ran_command(
        std::process::Command::new(env!("CARGO_BIN_EXE_buri"))
            .current_dir(&dir)
            .args(["test", "--color=never", "//lib/table"])
            .env_remove("BURI_LINKER"),
    );
    assert_eq!(ran.status, 0, "{}{}", ran.stdout, ran.stderr);
    assert!(ran.stdout.contains("3 passed, 0 failed"), "{}", ran.stdout);
}
