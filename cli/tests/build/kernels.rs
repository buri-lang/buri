//! The runtime kernels, `cli/benches/instructions/kernels`
//! (`design/PERFORMANCE.md` §9). `--kernels` counts each Buri program beside
//! a C and a Rust version of the same algorithm, so all three must keep
//! answering the same number.
use crate::harness::*;
use std::process::Command;

/// Each kernel, and what it prints.
const KERNELS: [(&str, &str); 6] = [
    ("primes", "148933"),
    ("queens", "14200"),
    ("matmul", "115194020"),
    ("pipeline", "627499475"),
    ("concat", "6000000"),
    ("concat_int", "5888890"),
];

fn kernels(name: &str) -> Scratch {
    Scratch::copy_of(name, &repo_root().join("cli/benches/instructions/kernels"))
}

/// Compiles `source` with `compiler` and `flags` into `out`, runs it and
/// answers what it printed.
fn compiled(
    compiler: &str,
    flags: &[&str],
    source: &std::path::Path,
    out: &std::path::Path,
) -> String {
    let built = Command::new(compiler)
        .args(flags)
        .arg("-o")
        .arg(out)
        .arg(source)
        .output()
        .unwrap_or_else(|e| panic!("`{compiler}` didn't start: {e}"));
    assert!(
        built.status.success(),
        "`{compiler}` refused {}:\n{}",
        source.display(),
        String::from_utf8_lossy(&built.stderr)
    );
    let ran = Command::new(out).output().unwrap();
    assert!(ran.status.success(), "{} failed", out.display());
    String::from_utf8_lossy(&ran.stdout).trim().to_string()
}

/// **Each Buri kernel prints its answer** from a debug build.
#[test]
fn each_kernel_prints_its_answer() {
    let scratch = kernels("kernels-dev");
    for (kernel, answer) in KERNELS {
        let run = scratch.run(&["run", &format!("//{kernel}")]);
        run.ok();
        assert_eq!(run.stdout.trim(), answer, "{kernel}:\n{}", run.all());
    }
}

/// **A release build prints the same answers**, or is refused by name on a
/// toolchain without the optimizing backend.
#[test]
fn each_kernel_prints_its_answer_from_a_release_build() {
    let scratch = kernels("kernels-release");
    for (kernel, answer) in KERNELS {
        let run = scratch.run(&["run", &format!("//{kernel}"), "--release"]);
        if run.code != 0 && run.all().contains("native-artifact-unavailable") {
            return;
        }
        run.ok();
        assert_eq!(run.stdout.trim(), answer, "{kernel}:\n{}", run.all());
    }
}

/// **The C and Rust versions print the same answers**, so a count of each is
/// a count of the same work.
#[test]
fn the_c_and_rust_versions_print_the_same_answers() {
    let scratch = kernels("kernels-baselines");
    for (kernel, answer) in KERNELS {
        let dir = scratch.path(kernel);
        let c = compiled(
            "cc",
            &["-O2"],
            &dir.join(format!("{kernel}.c")),
            &dir.join("c.out"),
        );
        assert_eq!(c, answer, "{kernel}.c");
        let rust = compiled(
            "rustc",
            &["-O", "--edition", "2021"],
            &dir.join(format!("{kernel}.rs")),
            &dir.join("rust.out"),
        );
        assert_eq!(rust, answer, "{kernel}.rs");
    }
}
