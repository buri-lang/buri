//! **Constants past the reach of a relocation's addend**: a program whose
//! constants run past 8 MB builds, links and prints what it says, on every
//! native backend, with the default linker and with `BURI_LINKER=lld`.
//!
//! Mach-O carries an instruction relocation's addend in a signed 24-bit field
//! (`ARM64_RELOC_ADDEND`), so a reference 8 MB or more into a unit's constants
//! is the one a narrow field would wrap.

use std::path::Path;
use std::process::Command;

/// Two text constants of `size` bytes each, so that whichever comes second
/// starts `size` bytes or more into the unit's constants, and each is read to
/// its last byte.
fn program(size: usize) -> String {
    format!(
        r#"from "platform/effect" import {{ Allocator, Stdout }};
from "native" import {{ NativeHost }};
from "core/io" import * as io;

let FIRST: Str = "{}A";
let SECOND: Str = "{}B";

export fn main(host: NativeHost): Result<(), Str> {{
    let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};
    let _ = io.println(ctx, "${{FIRST.length() + SECOND.length()}} ${{FIRST.endsWith("aA")}} ${{SECOND.endsWith("bB")}} done").ignore();
    .Ok(())
}}
"#,
        "a".repeat(size),
        "b".repeat(size)
    )
}

fn variant() -> String {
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
    format!("{os}-{arch}")
}

/// Builds [`program`] of `size` in a repository named `name` on every native
/// backend, once with the default linker and once with lld, and checks each
/// build links where it was meant to and prints the right line.
fn runs(name: &str, size: usize) {
    let dir = crate::sweep::owned("big-constants", name);
    std::fs::write(dir.join("REPO.buri"), "").unwrap();
    std::fs::create_dir_all(dir.join("cmd/app")).unwrap();
    std::fs::write(
        dir.join("cmd/app/BUILD.buri"),
        "binary {\n  outputs: [{ platform: \"native\" }]\n}\n",
    )
    .unwrap();
    std::fs::write(dir.join("cmd/app/main.buri"), program(size)).unwrap();
    let modes = crate::e2e::build_modes();
    assert!(!modes.is_empty(), "no native backend is built in");
    for (backend, mode) in modes {
        for linker in [None, Some("lld")] {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_buri"));
            cmd.current_dir(&dir)
                .args(["build", "--verbose", "//cmd/app"])
                .args(mode)
                .env_remove("BURI_LINKER");
            if let Some(l) = linker {
                cmd.env("BURI_LINKER", l);
            }
            let ran = crate::shared::ran_command(&mut cmd);
            assert_eq!(
                ran.status, 0,
                "{backend} {linker:?}: {}{}",
                ran.stdout, ran.stderr
            );
            assert!(
                !ran.stderr.contains("not linked directly"),
                "{backend} {linker:?}: {}",
                ran.stderr
            );
            let binary = dir.join(format!(".buri/out/native/{}/cmd/app/app", variant()));
            let out = crate::shared::ran_command(&mut Command::new(Path::new(&binary)));
            assert_eq!(
                (out.status, out.stdout.as_str(), out.stderr.as_str()),
                (
                    0,
                    format!("{} true true done\n", 2 * (size + 1)).as_str(),
                    ""
                ),
                "{backend} {linker:?}"
            );
        }
    }
}

/// **A constant 8 MB into a unit's constants is read where it is**: past the
/// signed 24-bit addend, short of the unsigned one.
#[test]
fn a_constant_past_eight_megabytes_runs() {
    runs("past-eight", 9 << 20);
}

/// **A test reads a constant past 8 MB where it is**: a debug suite on macOS
/// arm64 is an image the test host loads, laid out by `buri` rather than a
/// linker, and the suite passes there as it does in a runner elsewhere.
#[test]
fn a_test_reading_a_constant_past_eight_megabytes_passes() {
    if !crate::stencil::supported() {
        return;
    }
    let size = 9 << 20;
    let dir = crate::sweep::owned("big-constants", "suite");
    std::fs::write(dir.join("REPO.buri"), "").unwrap();
    std::fs::create_dir_all(dir.join("lib/big/test")).unwrap();
    std::fs::write(
        dir.join("lib/big/BUILD.buri"),
        "library {\n  test { sources: [\"test/big.buri\"] }\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("lib/big/lib.buri"),
        format!(
            "export let FIRST: Str = \"{}A\";\nexport let SECOND: Str = \"{}B\";\n",
            "a".repeat(size),
            "b".repeat(size)
        ),
    )
    .unwrap();
    std::fs::write(
        dir.join("lib/big/test/big.buri"),
        format!(
            "from \"//lib/big\" import {{ FIRST, SECOND }};\n\
             from \"core/testing/assert\" import * as assert;\n\n\
             test \"lengths\" {{ assert.equal(FIRST.length() + SECOND.length(), {}); }}\n\
             test \"ends\" {{ assert.equal(FIRST.endsWith(\"aA\") && SECOND.endsWith(\"bB\"), true); }}\n",
            2 * (size + 1)
        ),
    )
    .unwrap();
    let ran = crate::shared::ran_command(
        Command::new(env!("CARGO_BIN_EXE_buri"))
            .current_dir(&dir)
            .args(["test", "--color=never", "//lib/big"])
            .env_remove("BURI_LINKER"),
    );
    assert_eq!(ran.status, 0, "{}{}", ran.stdout, ran.stderr);
    assert!(ran.stdout.contains("2 passed, 0 failed"), "{}", ran.stdout);
}
