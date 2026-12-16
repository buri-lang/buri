//! A macOS program finds the C library functions it imports with one search
//! of the loaded libraries, not a search of libSystem's re-exports.
//!
//! dyld binds every import as the program starts. An import recorded as
//! "from libSystem" makes dyld search libSystem's 39 re-exported libraries in
//! turn, about 2,000 instructions a library, so an empty program paid about
//! 3.3 M instructions for its 74 imports, a third more than an empty C
//! program's whole run. A flat lookup searches each loaded library's own
//! symbols once, at about half that cost, and finds the same functions: no two
//! of libSystem's libraries export the same name. Each program here is built
//! on every native backend, and every linker a dev build can use, then run,
//! and `dyld_info` lists its imports.

use crate::hang::Capped;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Does nothing.
const EMPTY: &str = r#"from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
    .Ok(())
}
"#;

/// The most imports an empty program may have. When this was written, a dev
/// build had 67 and a release build 74.
const EMPTY_MOST: usize = 74;

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// `source` as `//cmd/app`, built with `mode` and `envs`, and its executable.
fn built(name: &str, source: &str, mode: &[&str], envs: &[(&str, &str)]) -> PathBuf {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("startup-lookups-{}", std::process::id()))
        .join(name);
    let _ = std::fs::remove_dir_all(&root);
    write(&root, "REPO.buri", "");
    write(
        &root,
        "cmd/app/BUILD.buri",
        "binary {\n  outputs: [{ platform: \"native\" }]\n}\n",
    );
    write(&root, "cmd/app/main.buri", source);
    let out = Command::new(env!("CARGO_BIN_EXE_buri"))
        .current_dir(&root)
        .args(["build", "//cmd/app"])
        .args(mode)
        .env_remove("BURI_LINKER")
        .envs(envs.iter().copied())
        .capped_output()
        .unwrap();
    if !out.status.success() {
        let all = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        crate::ci::native_program_failed("startup_lookups", "the build failed", &all);
    }
    root.join(".buri/out/native/macos-arm64/cmd/app/app")
}

/// The imports `dyld_info` lists for `binary`, each as `name (from library)`.
fn imports(binary: &Path) -> Vec<String> {
    let listed = Command::new("dyld_info")
        .arg("-imports")
        .arg(binary)
        .output()
        .unwrap_or_else(|e| panic!("dyld_info didn't run: {e}"));
    assert!(listed.status.success(), "{listed:?}");
    String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            line.starts_with("0x")
                .then(|| line.split_once(' ').map_or(line, |(_, rest)| rest.trim()))
                .map(str::to_string)
        })
        .collect()
}

/// **An empty program runs, and starts with no import searched for through
/// libSystem's re-exports**, on every native backend, written by `buri` or
/// linked by lld.
#[test]
#[cfg_attr(
    not(all(target_os = "macos", target_arch = "aarch64")),
    ignore = "not run here: needs an arm64 macOS host"
)]
fn an_empty_program_looks_up_its_imports_flat() {
    let builds = crate::e2e::build_modes()
        .into_iter()
        .flat_map(|(backend, mode)| {
            let lld = mode
                .is_empty()
                .then(|| (format!("{backend}-lld"), mode, true));
            [Some((backend.to_string(), mode, false)), lld]
        })
        .flatten();
    for (name, mode, lld) in builds {
        let envs: &[(&str, &str)] = if lld { &[("BURI_LINKER", "lld")] } else { &[] };
        let binary = built(&name, EMPTY, mode, envs);
        let ran = Command::new(&binary).capped_output().unwrap();
        assert!(ran.status.success(), "{name}: {ran:?}");
        assert_eq!(
            (&ran.stdout[..], &ran.stderr[..]),
            (&b""[..], &b""[..]),
            "{name}"
        );
        let imports = imports(&binary);
        let searched: Vec<&String> = imports
            .iter()
            .filter(|i| !i.ends_with("(from <flat-namespace>)"))
            .collect();
        assert!(
            !imports.is_empty() && searched.is_empty(),
            "{name}: {} of {} imports are looked up through a library's re-exports: {searched:?}",
            searched.len(),
            imports.len()
        );
        assert!(
            imports.len() <= EMPTY_MOST,
            "{name}: an empty program imports {} functions, and at most {EMPTY_MOST} were \
             expected: {imports:?}",
            imports.len()
        );
    }
}

/// The files called `name` under `dir`, at any depth.
fn found(dir: &Path, name: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(found(&path, name));
        } else if path.file_name().is_some_and(|n| n == name) {
            out.push(path);
        }
    }
    out
}

/// **Every process of a dev `buri test` run starts with no import searched for
/// through libSystem's re-exports.** Each is the test host, which holds the
/// whole runtime: 171 imports, so the search cost 3.7 M instructions a
/// process more than a flat lookup.
#[test]
#[cfg_attr(
    not(all(target_os = "macos", target_arch = "aarch64")),
    ignore = "not run here: needs an arm64 macOS host"
)]
fn a_dev_test_process_looks_up_its_imports_flat() {
    if !crate::e2e::build_modes().iter().any(|m| m.0 == "stencil") {
        return;
    }
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("startup-lookups-{}", std::process::id()))
        .join("suite");
    let _ = std::fs::remove_dir_all(&root);
    write(&root, "REPO.buri", "");
    write(
        &root,
        "lib/a/BUILD.buri",
        "library {\n  test { sources: [\"test/a.buri\"] }\n}\n",
    );
    write(&root, "lib/a/lib.buri", "export fn one(): Int { 1 }\n");
    write(
        &root,
        "lib/a/test/a.buri",
        "from \"//lib/a\" import { one };\n\
         from \"core/testing/assert\" import * as assert;\n\
         \ntest \"one\" { assert.equal(one(), 1); }\n",
    );
    let home = root.join("home");
    let out = Command::new(env!("CARGO_BIN_EXE_buri"))
        .current_dir(&root)
        .args(["test", "//lib/a"])
        .env("BURI_HOME", &home)
        .env_remove("BURI_LINKER")
        .capped_output()
        .unwrap();
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success() && all.contains("1 passed"), "{all}");
    let hosts = found(&home, "test-host");
    assert_eq!(hosts.len(), 1, "{hosts:?}\n{all}");
    let imports = imports(&hosts[0]);
    let searched = imports
        .iter()
        .filter(|i| !i.ends_with("(from <flat-namespace>)"))
        .count();
    assert!(
        !imports.is_empty() && searched == 0,
        "{searched} of {} imports are looked up through a library's re-exports",
        imports.len()
    );
}
