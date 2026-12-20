//! How big a small `buri build --release` program is, and that what makes it
//! small leaves what it prints, how it aborts, and a profiler's view alone.
//!
//! Two things were most of every release program: `std`'s backtrace
//! symbolizer, which the runtime archive no longer builds `std` with, and the
//! local symbols, which a release link leaves out. `BURI_KEEP_SYMBOLS=1` keeps
//! the symbols for a profiler.
//!
//! A program also links no unwinder or symbol demangler, which `std`'s
//! backtrace hook had kept, and on Linux no unwind tables: `panic = "abort"`
//! unwinds nothing.
//!
//! The table of four-digit groups that renders integers starts zeroed and is
//! filled when first asked for, so it takes no bytes of the file. On macOS the
//! link leaves out the `__DATA_CONST` segment, a 16 KiB page of every program.
//! The line a failing `test` block writes, and the formatting it needs, link
//! only into a test binary.

use crate::hang::Capped;
use crate::shared::{buri_built, buri_built_with, ran, ran_command};
use std::process::Command;

/// Sums by recursion, and aborts on an overflow when given an argument.
const PROGRAM: &str = r#"from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };

fn countdown(n: Int, sum: Int): Int {
  match (n) {
    0 => sum,
    _ => countdown(n - 1, sum + n),
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout, Environment: host.env };
  let n = env.arguments(ctx).length();
  let _ = io.println(ctx, "sum ${countdown(1000 - n, 0)}").ignore();
  let _ = io.println(ctx, "${9223372036854775806 + n * 2}").ignore();
  .Ok(())
}
"#;

/// The most a release build of [`PROGRAM`] may take, in bytes, by host.
///
/// Measured once the archive built `std` without its symbolizer and the link
/// left out local symbols, then rounded up to a 16 KiB step at least 8 KiB
/// above it: 252 368 bytes on arm64 macOS, where it was 574 640, and 360 408
/// on arm64 Linux, where it was 747 392. With no unwinder, arm64 macOS
/// measured 219 056, and arm64 Linux, with no unwind tables either, 218 288.
/// With the four-digit table in zeroed memory rather than in the file, and on
/// macOS no `__DATA_CONST` segment, arm64 macOS measured 152 992 and arm64
/// Linux 179 376. x86-64 Linux keeps the earlier bound until it is measured.
const BOUND: u64 = if cfg!(target_os = "macos") {
    163_840
} else if cfg!(target_arch = "aarch64") {
    196_608
} else {
    376_832
};

/// What the program's `main` is called in a symbol table.
const SYMBOL: &[u8] = b"main_buri$main";

fn names_main(binary: &std::path::Path) -> bool {
    let bytes = std::fs::read(binary).unwrap();
    bytes.windows(SYMBOL.len()).any(|w| w == SYMBOL)
}

/// **A small release program stays under its bound**, prints what it did,
/// and aborts with the same message and place.
#[test]
fn a_small_release_program_stays_small_and_says_the_same() {
    if let Some(why) = crate::llvm::can_execute() {
        crate::ci::missing("llvm", why);
        return;
    }
    let (_dir, binary) = buri_built("release-size", "small", PROGRAM, &["--release"]);
    let size = std::fs::metadata(&binary).unwrap().len();
    println!("a small release program: {size} bytes");

    let out = ran(&binary);
    assert_eq!(
        (out.status, out.stdout.as_str(), out.stderr.as_str()),
        (0, "sum 500500\n9223372036854775806\n", "")
    );
    let mut aborting = Command::new(&binary);
    aborting.arg("x");
    let out = ran_command(&mut aborting);
    assert_eq!(
        (out.status, out.stdout.as_str(), out.stderr.as_str()),
        (
            70,
            "sum 499500\n",
            "abort: integer overflow\n  at cmd/app/main.buri:17:30\n"
        )
    );

    if cfg!(feature = "valgrind") {
        // A toolchain built for Valgrind keeps every symbol, so a report names
        // each frame.
        assert!(names_main(&binary), "a valgrind build dropped symbols");
        return;
    }
    assert!(
        size <= BOUND,
        "a small release program is {size} bytes, over its bound of {BOUND}"
    );
    assert!(
        !names_main(&binary),
        "a release program kept its local symbols"
    );
}

/// Prints one line and renders no number.
const HELLO: &str = r#"from "core/io" import * as io;
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  io.println(host.stdout, "hello").mapErr(fn(_e) => "stdout")
}
"#;

/// The most a release build of [`HELLO`] may take, in bytes, by host, rounded
/// like [`BOUND`]. arm64 macOS measured 119 280 once a release link merged
/// `__DATA_CONST` into `__DATA`, where it was 135 808, and arm64 Linux 94 504.
/// arm64 macOS measured 102 688 once the line a failing `test` block writes
/// was linked only into test binaries. x86-64 Linux is held to [`BOUND`]
/// until it is measured.
const HELLO_BOUND: u64 = if cfg!(any(target_os = "macos", target_arch = "aarch64")) {
    114_688
} else {
    BOUND
};

/// **Hello world in release stays under its bound**, and prints its line.
#[test]
fn a_release_hello_world_stays_within_its_bound() {
    if let Some(why) = crate::llvm::can_execute() {
        crate::ci::missing("llvm", why);
        return;
    }
    let (_dir, binary) = buri_built("release-size", "hello", HELLO, &["--release"]);
    let size = std::fs::metadata(&binary).unwrap().len();
    println!("hello world, release: {size} bytes");

    let out = ran(&binary);
    assert_eq!(
        (out.status, out.stdout.as_str(), out.stderr.as_str()),
        (0, "hello\n", "")
    );
    if cfg!(feature = "valgrind") {
        // A toolchain built for Valgrind keeps every symbol.
        return;
    }
    assert!(
        size <= HELLO_BOUND,
        "hello world's release build is {size} bytes, over its bound of {HELLO_BOUND}"
    );
}

/// **`BURI_KEEP_SYMBOLS=1` keeps a release program's symbols**, so a
/// profiler names its functions, and the program runs the same.
#[test]
fn a_release_program_keeps_its_symbols_for_a_profiler_when_asked() {
    if let Some(why) = crate::llvm::can_execute() {
        crate::ci::missing("llvm", why);
        return;
    }
    let (_dir, binary) = buri_built_with(
        "release-size",
        "kept",
        PROGRAM,
        &["--release"],
        &[("BURI_KEEP_SYMBOLS", "1")],
    );
    assert!(
        names_main(&binary),
        "BURI_KEEP_SYMBOLS=1 left out the program's symbols"
    );
    let out = ran(&binary);
    assert_eq!(
        (out.status, out.stdout.as_str()),
        (0, "sum 500500\n9223372036854775806\n")
    );
}

/// The runtime benchmark program a release build of which is held to
/// [`BENCH_BOUND`]. It reaches maps, strings and formatting, so it links a wide
/// part of the runtime.
const BENCH: &str = include_str!("../../benches/runtime/knucleotide/main.buri");

/// The most a release build of [`BENCH`] may take, in bytes, by host. The goal
/// is within a tenth of the same program in Rust, built as the runtime
/// benchmark builds it: 414 688 bytes on arm64 macOS and 447 152 on arm64
/// Linux.
///
/// Measured at 285 184 bytes on arm64 macOS and 294 224 on arm64 Linux, then
/// at 235 632 and 258 080 once [`BOUND`]'s two changes landed, and rounded up
/// like [`BOUND`]. arm64 macOS measured 219 088 once the line a failing
/// `test` block writes was linked only into test binaries. x86-64 Linux is
/// held to the goal itself until it is measured.
const BENCH_BOUND: u64 = if cfg!(target_os = "macos") {
    229_376
} else if cfg!(target_arch = "aarch64") {
    278_528
} else {
    491_520
};

/// **A release build of a benchmark program stays under its bound**, and
/// prints what it did, at the benchmark's small size.
#[test]
fn a_release_benchmark_program_stays_within_its_bound() {
    if let Some(why) = crate::llvm::can_execute() {
        crate::ci::missing("llvm", why);
        return;
    }
    let source = BENCH.replace(
        "let s = generate(ctx, 2500000);",
        "let s = generate(ctx, 5000);",
    );
    assert_ne!(source, BENCH, "knucleotide's input size moved");
    let (_dir, binary) = buri_built("release-size", "bench", &source, &["--release"]);
    let size = std::fs::metadata(&binary).unwrap().len();
    println!("knucleotide, release: {size} bytes");

    let out = ran(&binary);
    assert_eq!(
        (out.status, out.stdout.as_str(), out.stderr.as_str()),
        (
            0,
            include_str!("../../benches/runtime/knucleotide/small-output.txt"),
            ""
        )
    );
    if cfg!(feature = "valgrind") {
        // A toolchain built for Valgrind keeps every symbol and unwind table.
        return;
    }
    assert!(
        size <= BENCH_BOUND,
        "knucleotide's release build is {size} bytes, over its bound of {BENCH_BOUND}"
    );
}

/// A Linux release binary links `std` without its backtrace symbolizer, as a
/// macOS one does: the symbolizer's crates were most of a small program's
/// code. Their names are in what the binary loads whenever their code is. One
/// built on another host also links no unwinder, and stays within
/// [`CROSS_HELLO_BOUND`].
#[test]
fn a_linux_x86_64_release_binary_carries_no_backtrace_symbolizer() {
    symbolizer_case("linux-x86_64", "x86_64-unknown-linux-musl");
}

#[test]
fn a_linux_arm64_release_binary_carries_no_backtrace_symbolizer() {
    symbolizer_case("linux-arm64", "aarch64-unknown-linux-musl");
}

fn symbolizer_case(variant: &str, triple: &str) {
    crate::cross::require_cross_for(triple);
    let scratch = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("cross-symbolizer-{variant}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let repo = scratch.join("repo");
    crate::cross::write_repo_for(&repo, variant);
    let home = crate::sweep::kept::shared_cross_home();
    crate::sweep::kept::warm_cross_runtime();

    let out = crate::cross::buri(&repo, home)
        .args([
            "build",
            "//cmd/hello",
            "--release",
            &format!("--output=native/{variant}"),
        ])
        .capped_output()
        .expect("run buri build");
    assert!(
        out.status.success(),
        "the {variant} release build failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let artifact = repo.join(format!(".buri/out/native/{variant}/cmd/hello/hello"));
    let bytes = std::fs::read(&artifact).expect("the release artifact");
    let loaded = loaded_sections(&bytes);
    for name in ["gimli", "addr2line", "rustc_demangle"] {
        assert!(
            !loaded
                .iter()
                .any(|s| s.windows(name.len()).any(|w| w == name.as_bytes())),
            "the {variant} release binary still links {name}"
        );
    }
    let native = match (cfg!(target_os = "linux"), cfg!(target_arch = "x86_64")) {
        (true, true) => "linux-x86_64",
        (true, false) => "linux-arm64",
        (false, _) => "",
    };
    if variant != native {
        // Built on another host, it links no unwinder, as a build on Linux
        // doesn't: `libunwind`'s messages name it.
        assert!(
            !loaded
                .iter()
                .any(|s| s.windows(9).any(|w| w == b"libunwind")),
            "the cross-built {variant} release binary links an unwinder"
        );
        let size = bytes.len() as u64;
        println!("hello world, release, cross-built for {variant}: {size} bytes");
        // A toolchain built for Valgrind keeps every symbol and debug section,
        // so a report names each frame: its size isn't held to the bound.
        assert!(
            cfg!(feature = "valgrind") || size <= CROSS_HELLO_BOUND,
            "the cross-built {variant} hello world is {size} bytes, over its bound of \
             {CROSS_HELLO_BOUND}"
        );
    }
    let _ = std::fs::remove_dir_all(&scratch);
}

/// The most a release hello world built for Linux on another host may take,
/// in bytes. Built on arm64 macOS it measured 213 808 for x86-64 and 210 096
/// for arm64 while the cross runtime linked an unwinder, and 77 744 and 78 840
/// once it linked none. Rounded like [`BOUND`].
const CROSS_HELLO_BOUND: u64 = 98_304;

/// The contents of every section an ELF64 little-endian image loads when it
/// runs (`SHF_ALLOC`), which is where linked code and its strings are.
///
/// `std` always compiles `rustc_demangle`, and the link drops its code, but
/// not its debug information: a toolchain built for Valgrind keeps
/// `.debug_*`, which names it, and nothing of it runs.
fn loaded_sections(bytes: &[u8]) -> Vec<&[u8]> {
    let u16_at = |at: usize| usize::from(u16::from_le_bytes([bytes[at], bytes[at + 1]]));
    let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap()) as usize;
    assert!(
        bytes.len() > 64 && bytes[..4] == *b"\x7fELF" && bytes[4] == 2 && bytes[5] == 1,
        "the artifact is not a little-endian ELF64 image"
    );
    let (table, entry, count) = (u64_at(40), u16_at(58), u16_at(60));
    (0..count)
        .map(|i| table + i * entry)
        // SHF_ALLOC, and not SHT_NOBITS, which has no bytes in the file.
        .filter(|&at| u64_at(at + 8) & 2 != 0 && bytes[at + 4..at + 8] != 8u32.to_le_bytes())
        .map(|at| &bytes[u64_at(at + 24)..u64_at(at + 24) + u64_at(at + 32)])
        .collect()
}
