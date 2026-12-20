//! **`BURI_RT_COUNTS=1`: a program's allocations and copies, on its way out.**
//!
//! A native program run with the variable set prints one line to standard
//! error when it exits, and one run without it prints nothing extra
//! (`cli/runtime/counts.rs`). Each row reads that line as a person running
//! `BURI_RT_COUNTS=1 buri run` sees it.
//!
//! ```text
//! cargo test -p buri --test build memory_counts::
//! ```

use crate::harness::{ci, Run, Scratch};

fn native_binary() -> String {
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
    format!("binary {{\n  outputs: [{{ platform: \"native\", variant: \"{os}-{arch}\" }}]\n}}\n")
}

/// Builds a list with room to spare, then pushes onto it three times. The
/// first push writes into its room, so the block is shared from then on, and
/// each later push copies the three elements, 24 bytes.
const SHARED: &str = r#"from "native" import { NativeHost };
from "core/io" import * as io;
from "platform/effect" import { Allocator };

fn fill<C: Allocator>(ctx: C, xs: [Int], i: Int): [Int] {
    if (i == 0) { xs } else { fill(ctx, xs.push(ctx, i), i - 1) }
}

export fn main(host: NativeHost): Result<(), Str> {
    let xs = fill(host.alloc, [], 3);
    let ys = xs.push(host.alloc, 4);
    let zs = xs.push(host.alloc, 5);
    let ws = xs.push(host.alloc, 6);
    let _ = io.println(host.stdout, "${xs.length() + ys.length() + zs.length() + ws.length()}").ignore();
    .Ok(())
}
"#;

/// Joins two strings onto one the program still reads. The first join writes
/// into the string's room, so the second copies its six bytes.
const SHARED_STR: &str = r#"from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

export fn main(host: NativeHost): Result<(), Str> {
    let s = str.fromInt(host.alloc, 12345).concat(host.alloc, "6");
    let t = s.concat(host.alloc, "7");
    let u = s.concat(host.alloc, "8");
    let _ = io.println(host.stdout, t.concat(host.alloc, u)).ignore();
    .Ok(())
}
"#;

/// Puts one string in a list twice, so the list holds two counts of it.
const TWICE: &str = r#"from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

export fn main(host: NativeHost): Result<(), Str> {
    let s = str.fromInt(host.alloc, 12345);
    let xs = [s, s];
    let _ = io.println(host.stdout, "${xs.length()}").ignore();
    .Ok(())
}
"#;

/// Builds a list by pushing onto the one list it holds, 1,000 times.
const UNIQUE: &str = r#"from "native" import { NativeHost };
from "core/io" import * as io;
from "platform/effect" import { Allocator };

fn fill<C: Allocator>(ctx: C, xs: [Int], i: Int): [Int] {
    if (i == 0) { xs } else { fill(ctx, xs.push(ctx, i), i - 1) }
}

export fn main(host: NativeHost): Result<(), Str> {
    let xs = fill(host.alloc, [], 1000);
    let _ = io.println(host.stdout, "${xs.length()}").ignore();
    .Ok(())
}
"#;

/// Builds a map of 100 entries, then writes to it twice while it's still read:
/// each write copies the table once. The write to the copy copies nothing.
const SHARED_MAP: &str = r#"from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/map" import * as map;
from "core/map" import { Map };

export fn main(host: NativeHost): Result<(), Str> {
    let m = list.range(host.alloc, 0, 100).foldCtx(host.alloc, fn(c, acc: Map<Int, Int>, i) => acc.insert(c, i, i), map.empty());
    let a = m.insert(host.alloc, 1000, 1);
    let b = a.insert(host.alloc, 1001, 2);
    let c = m.remove(host.alloc, 5);
    let _ = io.println(host.stdout, "${m.keys(host.alloc).length()} ${b.length()} ${c.length()}").ignore();
    .Ok(())
}
"#;

/// Builds, counts into, alters and empties one map nothing else holds.
const UNIQUE_MAP: &str = r#"from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/map" import * as map;
from "core/map" import { Map };

export fn main(host: NativeHost): Result<(), Str> {
    let xs = list.range(host.alloc, 0, 1000);
    let m = xs.foldCtx(host.alloc, fn(c, acc: Map<Int, Int>, i) => acc.insert(c, i, i), map.empty());
    let m = xs.foldCtx(host.alloc, fn(c, acc: Map<Int, Int>, i) => acc.alter(c, i % 7, fn(v) => .Some(v.withDefault(0) + 1)), m);
    let m = xs.foldCtx(host.alloc, fn(c, acc: Map<Int, Int>, i) => acc.remove(c, i), m);
    let _ = io.println(host.stdout, "${m.length()}").ignore();
    .Ok(())
}
"#;

fn run(name: &str, source: &str, flags: &[&str], env: &[(&str, &str)]) -> Run {
    let scratch = Scratch::repo(name);
    scratch.write("cmd/counted/BUILD.buri", &native_binary());
    scratch.write("cmd/counted/main.buri", source);
    let mut args = vec!["run", "//cmd/counted"];
    args.extend(flags);
    scratch.run_with_env(&args, env)
}

/// The counts line, or a failure naming what the run said instead.
fn counts(name: &str, source: &str) -> String {
    let run = run(name, source, &[], &[("BURI_RT_COUNTS", "1")]);
    if !run.all().contains("buri counts:") {
        ci::native_program_failed(
            "build::memory_counts",
            "the run printed no counts",
            &run.all(),
        );
        return String::new();
    }
    run.ok();
    run.stderr
        .lines()
        .find(|l| l.starts_with("buri counts: "))
        .unwrap_or_default()
        .to_string()
}

/// **A change to a list another name still reads is counted as a copy**, with
/// the bytes it copied.
#[test]
fn a_push_onto_a_shared_list_is_counted_as_a_copy() {
    let line = counts("counts-shared", SHARED);
    if line.is_empty() {
        return;
    }
    assert!(
        line.contains(" copies=2 copied-bytes=48"),
        "two copies of a shared list of three `Int`s: {line}"
    );
    assert!(!line.contains("allocations=0 "), "{line}");
}

/// **A dev build counts a join onto a string another name still reads.** A
/// release build joins strings in its own code, so it doesn't see them.
#[test]
fn a_join_onto_a_shared_string_is_counted_as_a_copy() {
    let line = counts("counts-shared-str", SHARED_STR);
    if line.is_empty() {
        return;
    }
    assert!(line.contains(" copies=1 copied-bytes=6"), "{line}");
}

/// **Growing a list the program alone holds copies nothing.** Its block grows
/// in place or moves to a bigger one, which isn't a copy of a shared value.
#[test]
fn growing_a_list_held_once_counts_no_copies() {
    let line = counts("counts-unique", UNIQUE);
    if line.is_empty() {
        return;
    }
    assert!(line.contains(" copies=0 copied-bytes=0"), "{line}");
}

/// **A write to a map another name still reads copies its table once, and is
/// counted.** Writing to that copy afterwards copies nothing more.
#[test]
fn a_write_to_a_shared_map_is_counted_as_one_table_copy() {
    let line = counts("counts-shared-map", SHARED_MAP);
    if line.is_empty() {
        return;
    }
    assert!(line.contains(" map-copies=2"), "{line}");
}

/// **Writes to a map nothing else holds copy no table.**
#[test]
fn writes_to_a_map_held_once_count_no_table_copies() {
    let line = counts("counts-unique-map", UNIQUE_MAP);
    if line.is_empty() {
        return;
    }
    assert!(line.contains(" map-copies=0"), "{line}");
}

/// **Without the variable a program prints no counts.**
#[test]
fn a_program_run_without_the_variable_prints_no_counts() {
    let run = run("counts-off", SHARED, &[], &[]);
    if !run.stdout.contains("15") {
        ci::native_program_failed(
            "build::memory_counts",
            "the run printed no answer",
            &run.all(),
        );
        return;
    }
    run.ok();
    assert!(!run.all().contains("buri counts:"), "{}", run.all());
}

/// **A release build counts the same copies**, or is refused by name on a
/// toolchain without the optimizing backend.
#[test]
fn a_release_build_counts_the_same_copies_or_is_refused_by_name() {
    let run = run(
        "counts-release",
        SHARED,
        &["--release"],
        &[("BURI_RT_COUNTS", "1")],
    );
    if run.all().contains("buri counts:") {
        run.ok().says(" copies=2 copied-bytes=48");
        return;
    }
    assert_ne!(run.code, 0, "{}", run.all());
    run.says("native-artifact-unavailable");
}

/// **`BURI_RC_COUNTS=1` counts retains and releases in a toolchain built for
/// measurement, and a shipped one refuses it.** The counter exists only under
/// `--features rc-counts`, which only the instruction benchmark turns on, so
/// every other toolchain refuses the switch rather than build without it.
#[test]
fn retains_and_releases_are_counted_only_by_a_measurement_toolchain() {
    let run = run(
        "counts-rc",
        TWICE,
        &["--release"],
        &[("BURI_RC_COUNTS", "1"), ("BURI_RT_COUNTS", "1")],
    );
    if cfg!(feature = "rc-counts") {
        let run = run.ok();
        let line = run
            .stderr
            .lines()
            .find(|l| l.starts_with("buri counts: "))
            .unwrap_or_default();
        let field = |name: &str| -> u64 {
            line.split(' ')
                .find_map(|f| f.strip_prefix(name))
                .and_then(|n| n.parse().ok())
                .unwrap_or(0)
        };
        assert!(field("retains=") > 0, "{line}");
        assert!(field("releases=") > 0, "{line}");
        return;
    }
    assert_eq!(run.code, 2, "{}", run.all());
    run.says("BURI_RC_COUNTS needs a toolchain built with `--features rc-counts`");
}

/// **Without the switch, a measurement toolchain's release build counts no
/// retains or releases**, so its programs are the shipped toolchain's.
#[test]
fn a_release_build_without_the_switch_counts_no_retains() {
    let run = run(
        "counts-rc-off",
        SHARED,
        &["--release"],
        &[("BURI_RT_COUNTS", "1")],
    );
    if !run.all().contains("buri counts:") {
        run.says("native-artifact-unavailable");
        return;
    }
    let run = run.ok();
    assert!(!run.stderr.contains("retains="), "{}", run.stderr);
}

/// Writes one string of `REPEAT` plain characters around a quote, a
/// backslash, a `$` and a tab, as JSON and as a Buri string literal.
const QUOTED: &str = r#"from "native" import { NativeHost };
from "core/buri/ast" import * as ast;
from "core/io" import * as io;
from "core/json" import * as json;
from "core/str" import * as str;

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = host.alloc;
    let plain = "a".repeat(ctx, REPEAT);
    let text = str.format(ctx, "${plain}\"${plain}\\${plain}\$${plain}\t${plain}");
    let quoted = json.stringify(ctx, .Str(text));
    let decl = ast.LetDecl {
        name: ast.Name { text: "text", origin: ast.nowhere() },
        ty: ast.Type { kind: .Named(ast.Name { text: "Str", origin: ast.nowhere() }, []), origin: ast.nowhere() },
        value: ast.Expr { kind: .Str(text), origin: ast.nowhere() },
        exported: true,
        docs: [],
    };
    let printed = ast.print(ctx, ast.Module { items: [ast.Item { kind: .Let(decl), origin: ast.nowhere() }], docs: [] });
    let _ = io.println(host.stdout, "${quoted.length()} ${printed.text.length()}").ignore();
    .Ok(())
}
"#;

/// The allocations a count line names.
fn allocations(line: &str) -> u64 {
    line.split_whitespace()
        .find_map(|w| w.strip_prefix("allocations="))
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("no allocations in {line}"))
}

/// **Writing a string as JSON or as Buri source allocates the same however
/// long it is.** The plain characters between escapes are copied as one run
/// rather than a character at a time, so a string a hundred times longer
/// costs no more allocations.
#[test]
fn quoting_a_string_allocates_the_same_however_long_it_is() {
    let short = counts("counts-quoted-short", &QUOTED.replace("REPEAT", "4"));
    let long = counts("counts-quoted-long", &QUOTED.replace("REPEAT", "400"));
    if short.is_empty() || long.is_empty() {
        return;
    }
    let (short, long) = (allocations(&short), allocations(&long));
    assert!(
        long < short + 20,
        "a string a hundred times longer took {long} allocations to quote, against {short}"
    );
}
