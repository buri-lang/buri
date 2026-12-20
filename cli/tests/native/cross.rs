//! Cross-compilation to Linux, end to end through the `buri` binary.
//!
//! Every other native tier here builds and runs a *host* binary. This one drives
//! the real CLI to build a `linux/x86_64` executable from whatever host runs it
//! and proves the result is a genuine static-PIE ELF. Each case's `_runs` twin
//! also runs it, which only an x86_64 Linux host can do; elsewhere the twin
//! shows as "not run here".
//!
//! The cross runtime needs the target's Rust standard library
//! (`rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl`,
//! which the dev shell has); without it the test fails.

use crate::hang::Capped;
use std::path::Path;
use std::process::Command;

/// A program that prints one line and exits — the smallest whole program whose
/// output settles that it started, ran and returned cleanly.
const HELLO: &str = r#"from "platform/effect" import { Allocator, Stdout };
from "native" import { NativeHost };
from "core/io" import * as io;

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
    };
    io.println(ctx, "native").mapErr(fn(_e) => "could not write to standard output")
}
"#;

/// Whether this host can produce a `triple` artifact: it needs that target's
/// self-contained standard library, which is the same probe
/// `build/runtime_cross.rs` and `cli/build.rs` use.
fn cross_ready(triple: &str) -> bool {
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| String::from("rustc"));
    let out = Command::new(&rustc)
        .args(["--print", "target-libdir", "--target", triple])
        .capped_output();
    let Ok(out) = out else { return false };
    if !out.status.success() {
        return false;
    }
    let Ok(libdir) = String::from_utf8(out.stdout) else {
        return false;
    };
    Path::new(libdir.trim())
        .join("self-contained")
        .join("libc.a")
        .is_file()
}

/// Fails the test unless [`cross_ready`] for x86_64.
fn require_cross() {
    require_cross_for("x86_64-unknown-linux-musl");
}

/// Fails the test unless [`cross_ready`] for `triple`.
fn require_cross_for(triple: &str) {
    if !cross_ready(triple) {
        crate::ci::missing("cross", &format!("rustc has no {triple} standard library"));
    }
}

/// Whether this host can execute an x86_64 Linux binary.
const RUNS_HERE: bool = cfg!(all(target_os = "linux", target_arch = "x86_64"));

/// Lays out a one-binary repository under `dir` that declares a `linux/x86_64`
/// output and prints `native`.
fn write_repo(dir: &Path) {
    write_repo_for(dir, "linux-x86_64");
}

/// Lays out a one-binary repository under `dir` that declares a `variant`
/// output and prints `native`.
fn write_repo_for(dir: &Path, variant: &str) {
    let pkg = dir.join("cmd").join("hello");
    std::fs::create_dir_all(&pkg).expect("create the package directory");
    std::fs::write(dir.join("REPO.buri"), b"").expect("write REPO.buri");
    std::fs::write(
        pkg.join("BUILD.buri"),
        format!(
            "binary {{\n    outputs: [\n        {{ platform: \"native\", variant: \"{variant}\" }},\n    ]\n}}\n"
        ),
    )
    .expect("write BUILD.buri");
    std::fs::write(pkg.join("main.buri"), HELLO).expect("write main.buri");
}

/// The `buri` binary this workspace built, its cross cache pointed at a scratch
/// `~/.buri` so the test does not touch the developer's real one.
fn buri(repo: &Path, home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_buri"));
    command.current_dir(repo);
    command.env("BURI_HOME", home);
    command
}

/// The little of an ELF header this needs: it is a 64-bit ELF, a PIE
/// (`ET_DYN`), and an x86-64 one.
fn is_linux_x86_64_pie(bytes: &[u8]) -> bool {
    // e_ident: magic, then EI_CLASS at offset 4 (2 == 64-bit).
    let magic = bytes.get(0..4) == Some(&[0x7f, b'E', b'L', b'F']);
    let elf64 = bytes.get(4) == Some(&2);
    // e_type at 16 (little-endian): 3 == ET_DYN, which is what a PIE is.
    let et_dyn = bytes.get(16..18) == Some(&[3, 0]);
    // e_machine at 18: 62 (0x3E) == x86-64.
    let x86_64 = bytes.get(18..20) == Some(&[62, 0]);
    magic && elf64 && et_dyn && x86_64
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
#[test]
fn a_linux_x86_64_artifact_is_a_real_elf() {
    hello_case();
}

#[cfg_attr(
    not(all(target_os = "linux", target_arch = "x86_64")),
    ignore = "not run here: needs an x86_64 Linux host"
)]
#[test]
fn a_linux_x86_64_artifact_runs() {
    hello_case();
}

fn hello_case() {
    require_cross();

    // This process's own, so two runs of the suite in one checkout don't
    // delete each other's repository mid-build. `sweep` takes old ones.
    let scratch = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("cross-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let repo = scratch.join("repo");
    write_repo(&repo);
    // The home is kept from run to run and shared with every other test that
    // links for Linux, so the release build of the runtime for the target is
    // paid once rather than every run (`kept.rs`).
    let home = crate::sweep::kept::shared_cross_home();
    crate::sweep::kept::warm_cross_runtime();

    let out = buri(&repo, home)
        .args(["build", "//cmd/hello", "--output=native/linux-x86_64"])
        .capped_output()
        .expect("run buri build");
    assert!(
        out.status.success(),
        "the cross build failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let artifact = repo.join(".buri/out/native/linux-x86_64/cmd/hello/hello");
    let bytes = std::fs::read(&artifact).unwrap_or_else(|e| {
        panic!("the artifact {} is missing: {e}", artifact.display());
    });
    assert!(
        is_linux_x86_64_pie(&bytes),
        "the artifact is not a 64-bit x86-64 static-PIE ELF"
    );

    if RUNS_HERE {
        assert_eq!(
            run_here(&artifact).trim(),
            "native",
            "the cross-built binary printed the wrong thing"
        );
    }
}

/// A Linux release binary links `std` without its backtrace symbolizer, as a
/// macOS one does: the symbolizer's crates were most of a small program's
/// code. Their names are in the binary whenever their code is.
///
/// A release build needs the optimizing backend, so these run where the suite
/// is built with `backend-llvm`, as `release_size` does.
#[cfg(feature = "backend-llvm")]
#[test]
fn a_linux_x86_64_release_binary_carries_no_backtrace_symbolizer() {
    symbolizer_case("linux-x86_64", "x86_64-unknown-linux-musl");
}

#[cfg(feature = "backend-llvm")]
#[test]
fn a_linux_arm64_release_binary_carries_no_backtrace_symbolizer() {
    symbolizer_case("linux-arm64", "aarch64-unknown-linux-musl");
}

#[cfg(feature = "backend-llvm")]
fn symbolizer_case(variant: &str, triple: &str) {
    require_cross_for(triple);
    let scratch = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("cross-symbolizer-{variant}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let repo = scratch.join("repo");
    write_repo_for(&repo, variant);
    let home = crate::sweep::kept::shared_cross_home();
    crate::sweep::kept::warm_cross_runtime();

    let out = buri(&repo, home)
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
    for name in ["gimli", "addr2line", "rustc_demangle"] {
        assert!(
            !bytes.windows(name.len()).any(|w| w == name.as_bytes()),
            "the {variant} release binary still links {name}"
        );
    }
    let _ = std::fs::remove_dir_all(&scratch);
}

/// A generator writing the module `word`, which exports `word`: the text of
/// its one input.
const WORD_TOOL: &str = r#"from "core/buri/ast" import * as ast;
from "core/str" import * as str;
from "core/tool" import { Generated, GenerateRequest };
from "platform/effect" import { Allocator };

export fn generate<C: Allocator>(ctx: C, request: GenerateRequest<Str>): Generated {
    let text = request.inputs.get(0).map(fn(i) => i.value).withDefault("").trim();
    let source = str.format(ctx, "export let word: Str = \"${text}\";\n");
    let modules = match (ast.parse(ctx, "", source)) {
        .Ok(parsed) => [("word", parsed)],
        .Err(_) => [],
    };
    Generated { modules: modules, diagnostics: [], needs: [] }
}
"#;

/// A program printing the generated `word`.
const WORD_PROGRAM: &str = r#"from "platform/effect" import { Allocator, Stdout };
from "native" import { NativeHost };
from "core/io" import * as io;
from "//lib/wire" import { word };

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
    };
    io.println(ctx, word).mapErr(fn(_e) => "could not write to standard output")
}
"#;

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
#[test]
fn a_cross_build_runs_its_generator_on_the_host() {
    generator_case();
}

#[cfg_attr(
    not(all(target_os = "linux", target_arch = "x86_64")),
    ignore = "not run here: needs an x86_64 Linux host"
)]
#[test]
fn a_cross_build_runs_its_generator_on_the_host_runs() {
    generator_case();
}

fn generator_case() {
    require_cross();
    let scratch = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("cross-generator-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let repo = scratch.join("repo");
    let files = [
        ("REPO.buri", ""),
        ("tools/gen/BUILD.buri", "tool {\n    generate {}\n}\n"),
        ("tools/gen/tool.buri", WORD_TOOL),
        (
            "lib/wire/BUILD.buri",
            "library {\n    generators: [\n        { tool: \"//tools/gen\", inputs: [\"word.txt\"] },\n    ]\n\n    visibility: [\"//visibility:public\"]\n}\n",
        ),
        ("lib/wire/word.txt", "generated\n"),
        ("lib/wire/lib.buri", "from \"//lib/wire/word\" export { word };\n"),
        (
            "cmd/hello/BUILD.buri",
            "binary {\n    dependencies: [\"//lib/wire\"]\n\n    outputs: [\n        { platform: \"native\", variant: \"linux-x86_64\" },\n    ]\n}\n",
        ),
        ("cmd/hello/main.buri", WORD_PROGRAM),
    ];
    for (path, text) in files {
        let path = repo.join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("create a directory");
        std::fs::write(path, text).expect("write a file");
    }
    let home = crate::sweep::kept::shared_cross_home();
    crate::sweep::kept::warm_cross_runtime();

    let out = buri(&repo, home)
        .args(["build", "//cmd/hello", "--output=native/linux-x86_64"])
        .capped_output()
        .expect("run buri build");
    assert!(
        out.status.success(),
        "the cross build with a generator failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let artifact = repo.join(".buri/out/native/linux-x86_64/cmd/hello/hello");
    let bytes = std::fs::read(&artifact).expect("the cross-built artifact");
    assert!(
        is_linux_x86_64_pie(&bytes),
        "the artifact is not a 64-bit x86-64 static-PIE ELF"
    );
    if RUNS_HERE {
        assert_eq!(
            run_here(&artifact).trim(),
            "generated",
            "the generated module did not reach the binary"
        );
    }
    let _ = std::fs::remove_dir_all(&scratch);
}

/// A library whose function hands `map` a lambda over its argument, and
/// one that calls each function of a list it is handed.
const SHIFT_LIBRARY: &str = r#"from "platform/effect" import { Allocator };

export fn shift<C: Allocator>(ctx: C, xs: [Int], by: Int): [Int] {
    xs.map(ctx, fn(x) => x + by)
}

export fn total(fs: [fn(Int) => Int], x: Int): Int {
    fs.fold(fn(a, f) => a + f(x), 0)
}
"#;

/// A program that hands `map` a lambda over a local too, and `total` a list
/// of them, and prints `33`.
const SHIFT_PROGRAM: &str = r#"from "platform/effect" import { Allocator, Stdout };
from "native" import { NativeHost };
from "core/io" import * as io;
from "//lib/shift" import { shift, total };

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
    };
    let k = shift(ctx, [1, 2, 3], 4).length();
    let ys = [5, 6].map(ctx, fn(x) => x * k);
    let none = total([fn(x) => x - k, fn(x) => k - x], k);
    io.println(ctx, "${ys.sum() + none}").mapErr(fn(_e) => "could not write to standard output")
}
"#;

/// Lambdas over a value, handed on as values in two packages, cross-build to an
/// x86-64 Linux executable that prints what they compute.
#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
#[test]
fn closures_in_two_packages_cross_build_for_linux_x86_64() {
    closures_case();
}

#[cfg_attr(
    not(all(target_os = "linux", target_arch = "x86_64")),
    ignore = "not run here: needs an x86_64 Linux host"
)]
#[test]
fn closures_in_two_packages_cross_build_for_linux_x86_64_runs() {
    closures_case();
}

fn closures_case() {
    require_cross();
    let scratch = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("cross-closures-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let repo = scratch.join("repo");
    let files = [
        ("REPO.buri", ""),
        (
            "lib/shift/BUILD.buri",
            "library {\n    visibility: [\"//visibility:public\"]\n}\n",
        ),
        ("lib/shift/lib.buri", SHIFT_LIBRARY),
        (
            "cmd/hello/BUILD.buri",
            "binary {\n    dependencies: [\"//lib/shift\"]\n\n    outputs: [\n        { platform: \"native\", variant: \"linux-x86_64\" },\n    ]\n}\n",
        ),
        ("cmd/hello/main.buri", SHIFT_PROGRAM),
    ];
    for (path, text) in files {
        let path = repo.join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("create a directory");
        std::fs::write(path, text).expect("write a file");
    }
    let home = crate::sweep::kept::shared_cross_home();
    crate::sweep::kept::warm_cross_runtime();

    let out = buri(&repo, home)
        .args(["build", "//cmd/hello", "--output=native/linux-x86_64"])
        .capped_output()
        .expect("run buri build");
    assert!(
        out.status.success(),
        "the cross build with closures failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let artifact = repo.join(".buri/out/native/linux-x86_64/cmd/hello/hello");
    let bytes = std::fs::read(&artifact).expect("the cross-built artifact");
    assert!(
        is_linux_x86_64_pie(&bytes),
        "the artifact is not a 64-bit x86-64 static-PIE ELF"
    );
    if RUNS_HERE {
        assert_eq!(
            run_here(&artifact).trim(),
            "33",
            "the closures computed the wrong thing"
        );
    }
    let _ = std::fs::remove_dir_all(&scratch);
}

/// A program that builds a list of 24-byte elements and one of 32-byte
/// elements, each holding a text, prints their lengths and last elements,
/// and releases both.
const RELEASES_PROGRAM: &str = r#"from "platform/effect" import { Allocator, Stdout };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

struct Four { a: Str, n: Int }

fn strs<C: Allocator>(ctx: C, i: Int, acc: [Str]): [Str] {
    if (i >= 5) { acc } else { strs(ctx, i + 1, acc.push(ctx, str.fromInt(ctx, 1000000 + i))) }
}

fn fours<C: Allocator>(ctx: C, i: Int, acc: [Four]): [Four] {
    if (i >= 5) { acc } else { fours(ctx, i + 1, acc.push(ctx, Four { a: str.fromInt(ctx, 7000000 + i), n: i * 3 })) }
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
    };
    let s = strs(ctx, 0, []);
    let f = fours(ctx, 0, []);
    let last = match ((s.last(), f.last())) {
        (.Some(x), .Some(w)) => str.format(ctx, "${x} ${w.a} ${w.n}"),
        _ => "-",
    };
    io.println(ctx, str.format(ctx, "${s.length()} ${f.length()} ${last}"))
        .mapErr(fn(_e) => "could not write to standard output")
}
"#;

/// Lists of texts, of an element size that is a power of two and of one
/// that is not, cross-build to an x86-64 Linux executable that prints them
/// and releases them.
#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
#[test]
fn lists_of_texts_cross_build_for_linux_x86_64() {
    releases_case();
}

#[cfg_attr(
    not(all(target_os = "linux", target_arch = "x86_64")),
    ignore = "not run here: needs an x86_64 Linux host"
)]
#[test]
fn lists_of_texts_cross_build_for_linux_x86_64_runs() {
    releases_case();
}

fn releases_case() {
    require_cross();
    crate::sweep::claim("cross-releases", "releases");
    let scratch = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("cross-releases-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let repo = scratch.join("repo");
    let files = [
        ("REPO.buri", ""),
        (
            "cmd/hello/BUILD.buri",
            "binary {\n    outputs: [\n        { platform: \"native\", variant: \"linux-x86_64\" },\n    ]\n}\n",
        ),
        ("cmd/hello/main.buri", RELEASES_PROGRAM),
    ];
    for (path, text) in files {
        let path = repo.join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("create a directory");
        std::fs::write(path, text).expect("write a file");
    }
    let home = crate::sweep::kept::shared_cross_home();
    crate::sweep::kept::warm_cross_runtime();

    let out = buri(&repo, home)
        .args(["build", "//cmd/hello", "--output=native/linux-x86_64"])
        .capped_output()
        .expect("run buri build");
    assert!(
        out.status.success(),
        "the cross build of lists failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let artifact = repo.join(".buri/out/native/linux-x86_64/cmd/hello/hello");
    let bytes = std::fs::read(&artifact).expect("the cross-built artifact");
    assert!(
        is_linux_x86_64_pie(&bytes),
        "the artifact is not a 64-bit x86-64 static-PIE ELF"
    );
    if RUNS_HERE {
        assert_eq!(
            run_here(&artifact).trim(),
            "5 5 1000004 7000004 12",
            "the lists printed the wrong thing"
        );
    }
    let _ = std::fs::remove_dir_all(&scratch);
}

/// Runs `artifact` on this host and answers its standard output.
fn run_here(artifact: &Path) -> String {
    let out = Command::new(artifact)
        .capped_output()
        .expect("run the cross-built binary");
    assert!(
        out.status.success(),
        "the cross-built binary failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("UTF-8 output")
}
