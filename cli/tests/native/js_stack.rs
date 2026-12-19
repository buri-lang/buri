//! A JavaScript program run through `buri` recurses as deep as the same
//! program does natively, on `node` and on `bun`.
//!
//! A native `main` runs on 64 MiB of stack. Each engine's own default is
//! about 1 MiB, where `cfold`'s shape (a tree rewritten into a chain 65,536
//! links long, then folded and evaluated by non-tail recursion) aborts with
//! `stack exhausted`. Each row builds one program as `//cmd/native` and as
//! `//cmd/node`, runs both through `buri run`, and wants the same status and
//! the same output.

use std::path::{Path, PathBuf};
use std::process::Command;

/// `cfold` from the runtime benchmarks, one round of a 2^16-leaf tree.
const CFOLD: &str = r#"from "core/io" import * as io;
from "HOST_MODULE" import { HOST };

enum Expr {
    Add(Expr, Expr),
    Mul(Expr, Expr),
    Val(Int),
    Var(Int),
}

fn mkExpr(n: Int, v: Int): Expr {
    if (n == 0) {
        if (v == 0) { Expr.Var(1) } else { Expr.Val(v) }
    } else {
        Expr.Add(
            mkExpr(n - 1, v + 1),
            mkExpr(n - 1, if (v - 1 > 0) { v - 1 } else { 0 }),
        )
    }
}

fn appendAdd(e1: Expr, e2: Expr): Expr {
    match (e1) {
        .Add(l, r) => Expr.Add(l, appendAdd(r, e2)),
        _ => Expr.Add(e1, e2),
    }
}

fn eval(e: Expr): Int {
    match (e) {
        .Var(_) => 0,
        .Val(v) => v,
        .Add(l, r) => eval(l) + eval(r),
        .Mul(l, r) => eval(l) * eval(r),
    }
}

fn reassoc(e: Expr): Expr {
    match (e) {
        .Add(l, r) => appendAdd(reassoc(l), reassoc(r)),
        _ => e,
    }
}

fn foldAdd(x1: Expr, x2: Expr): Expr {
    match ((x1, x2)) {
        (.Val(a), .Val(b)) => Expr.Val(a + b),
        (.Val(a), .Add(.Val(b), x)) => Expr.Add(Expr.Val(a + b), x),
        _ => Expr.Add(x1, x2),
    }
}

fn constFolding(e: Expr): Expr {
    match (e) {
        .Add(l, r) => foldAdd(constFolding(l), constFolding(r)),
        _ => e,
    }
}

export fn main(host: HOST): Result<(), Str> {
    let e = mkExpr(16, 1);
    let unoptimized = eval(e);
    let optimized = eval(constFolding(reassoc(e)));
    let _ = io.println(host.stdout, "${unoptimized} & ${optimized}").ignore();
    .Ok(())
}
"#;

/// A recursion with no end that is not a tail call: it exhausts any stack.
const RUNAWAY: &str = r#"from "core/io" import * as io;
from "HOST_MODULE" import { HOST };

fn deep(n: Int): Int {
    if (n == 0) { 0 } else { deep(n + 1) * 2 + n }
}

export fn main(host: HOST): Result<(), Str> {
    let _ = io.println(host.stdout, "before").ignore();
    let _ = io.println(host.stdout, "${deep(1)}").ignore();
    .Ok(())
}
"#;

/// Whether the program sees the variable that sizes `bun`'s stack.
const ENVIRONMENT: &str = r#"from "platform/effect" import { Environment };
from "core/env" import * as env;
from "core/io" import * as io;
from "HOST_MODULE" import { HOST };

export fn main(host: HOST): Result<(), Str> {
    let ctx = context { Environment: host.env };
    let seen = env.get(ctx, "BUN_JSC_maxPerThreadStackUsage").isSome();
    let _ = io.println(host.stdout, "${seen}").ignore();
    .Ok(())
}
"#;

/// [`CFOLD`]'s functions as a library, and a suite that evaluates them.
const CFOLD_SUITE: &str = r#"from "core/testing/assert" import * as assert;
from "//lib/LIB" import { folded };

test "cfold folds a chain 65,536 links long" {
    assert.equal(folded(), 192457);
}
"#;

/// How one run ended.
#[derive(Debug, PartialEq)]
struct Ran {
    status: i32,
    stdout: String,
    stderr: String,
}

/// A repository holding `source` as `//cmd/native` and as `//cmd/node`.
fn repository(name: &str, source: &str) -> crate::sweep::Owned {
    let repo = crate::sweep::owned("js-stack", name);
    std::fs::write(repo.join("REPO.buri"), "").unwrap();
    for (platform, module, host) in [
        ("native", "native", "NativeHost"),
        ("node", "node", "NodeHost"),
    ] {
        let dir = repo.join("cmd").join(platform);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("BUILD.buri"),
            format!("binary {{\n    outputs: [{{ platform: \"{platform}\" }}]\n}}\n"),
        )
        .unwrap();
        std::fs::write(
            dir.join("main.buri"),
            source.replace("HOST_MODULE", module).replace("HOST", host),
        )
        .unwrap();
    }
    let built = run(&repo, None, &["build", "//cmd/native", "//cmd/node"]);
    assert_eq!(built.status, 0, "{built:?}");
    repo
}

/// `buri args` in `repo`, with `BURI_JS` set to `engine` when there is one.
fn run(repo: &Path, engine: Option<&Path>, args: &[&str]) -> Ran {
    let mut command = Command::new(env!("CARGO_BIN_EXE_buri"));
    command.current_dir(repo).args(args);
    if let Some(engine) = engine {
        command.env("BURI_JS", engine);
    }
    let out = crate::shared::ran_command(&mut command);
    Ran {
        status: out.status,
        stdout: out.stdout,
        stderr: out.stderr,
    }
}

/// Where `name` is on `PATH`. Both engines are in the dev shell, so a missing
/// one fails the test rather than leaving a row unrun.
fn engine(name: &str) -> PathBuf {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let found = std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file());
    found.unwrap_or_else(|| {
        crate::ci::missing("js stack", &format!("`{name}` is not on PATH"));
        PathBuf::new()
    })
}

/// `source` through `buri run`, natively and on each engine: every run ends
/// as the native one did and prints what it printed.
fn agrees(name: &str, source: &str) -> Option<Ran> {
    if !crate::e2e::ready() {
        return None;
    }
    let repo = repository(name, source);
    let native = run(&repo, None, &["run", "//cmd/native"]);
    for js in ["node", "bun"] {
        let ran = run(&repo, Some(&engine(js)), &["run", "//cmd/node"]);
        assert_eq!(ran, native, "{js} against native");
    }
    Some(native)
}

/// **cfold's recursion runs on JavaScript as it does natively.**
#[test]
fn a_program_whose_recursion_fits_natively_fits_on_javascript() {
    if let Some(native) = agrees("cfold", CFOLD) {
        assert_eq!(native.status, 0, "{native:?}");
        assert_eq!(native.stdout, "192457 & 192457\n");
    }
}

/// **The engine's stack setting is not part of the program's environment.**
#[test]
fn the_stack_setting_stays_out_of_the_environment() {
    if let Some(native) = agrees("environment", ENVIRONMENT) {
        assert_eq!(native.stdout, "false\n");
    }
}

/// **`buri test` runs a suite on JavaScript with the stack it has natively.**
#[test]
fn a_suite_whose_recursion_fits_natively_fits_on_javascript() {
    if !crate::e2e::ready() {
        return;
    }
    let repo = crate::sweep::owned("js-stack", "suite");
    std::fs::write(repo.join("REPO.buri"), "").unwrap();
    let library = CFOLD
        .split("export fn main")
        .next()
        .unwrap()
        .replace("from \"HOST_MODULE\" import { HOST };\n", "")
        .replace("from \"core/io\" import * as io;\n", "")
        + "export fn folded(): Int {\n    eval(constFolding(reassoc(mkExpr(16, 1))))\n}\n";
    for (lib, backend) in [("native", "NATIVE"), ("js", "JS")] {
        let dir = repo.join("lib").join(lib);
        std::fs::create_dir_all(dir.join("test")).unwrap();
        std::fs::write(
            dir.join("BUILD.buri"),
            format!(
                "library {{\n    test {{\n        sources: [\"test/fold.buri\"]\n        \
                 backends: [{backend}]\n    }}\n}}\n"
            ),
        )
        .unwrap();
        std::fs::write(dir.join("lib.buri"), &library).unwrap();
        std::fs::write(dir.join("test/fold.buri"), CFOLD_SUITE.replace("LIB", lib)).unwrap();
    }
    let native = run(&repo, None, &["test", "//lib/native"]);
    assert_eq!(native.status, 0, "{native:?}");
    for js in ["node", "bun"] {
        let ran = run(&repo, Some(&engine(js)), &["test", "--force", "//lib/js"]);
        assert_eq!(ran.status, 0, "{js}: {ran:?}");
    }
}

/// **A recursion that fits nowhere still aborts the same way**, rather than
/// ending the engine with a fault where the stack it was given ran out.
#[test]
fn a_recursion_past_the_stack_aborts_on_javascript_as_natively() {
    if let Some(native) = agrees("runaway", RUNAWAY) {
        assert_eq!(native.status, 70);
        assert_eq!(native.stdout, "before\n");
        assert_eq!(native.stderr, "abort: stack exhausted\n");
    }
}
