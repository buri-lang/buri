//! An abort in the program's own source names where it was raised, on the
//! line after the reason: `  at <file>:<line>:<column>`. The same line on
//! JavaScript and LLVM, for each check a backend makes itself: overflow,
//! division by zero, and negation; `llvm.rs` asks LLVM. The copy-and-patch
//! backend and a web page don't name the place yet.

use std::process::Command;

/// The program: each argument count picks one abort.
const PROGRAM: &str = r#"from "platform/effect" import { Allocator, Environment, Stdout };
from "core/env" import * as env;
from "core/io" import * as io;
from "HOST" import { HOSTTYPE };

fn next(a: Int): Int { a + 1 }
fn ratio(a: Int, b: Int): Int { a / b }
fn flip(a: I8): I8 { -a }

export fn main(host: HOSTTYPE): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout, Environment: host.env };
  let n = env.arguments(ctx).length();
  let _ = io.println(ctx, "before").ignore();
  let said = if (n == 0) {
    "${next(9223372036854775807 + n)}"
  } else if (n == 1) {
    "${ratio(10, n - 1)}"
  } else {
    "${flip((-128 + n - 2).wrapToI8())}"
  };
  let _ = io.println(ctx, said).ignore();
  .Ok(())
}
"#;

/// The three aborts, by how many arguments pick each, with what each says.
const ABORTS: [(usize, &str); 3] = [
    (
        0,
        "abort: integer overflow\n  at cmd/sites/main.buri:6:24\n",
    ),
    (
        1,
        "abort: division by zero\n  at cmd/sites/main.buri:7:33\n",
    ),
    (
        2,
        "abort: integer overflow\n  at cmd/sites/main.buri:8:22\n",
    ),
];

/// A repository holding [`PROGRAM`] for `platform`.
pub(crate) fn repo(name: &str, platform: &str, host: &str, host_type: &str) -> crate::sweep::Owned {
    let dir = crate::sweep::owned("abort-sites", name);
    std::fs::write(dir.join("REPO.buri"), "").unwrap();
    std::fs::create_dir_all(dir.join("cmd/sites")).unwrap();
    std::fs::write(
        dir.join("cmd/sites/BUILD.buri"),
        format!("binary {{\n  outputs: [{{ platform: \"{platform}\" }}]\n}}\n"),
    )
    .unwrap();
    let source = PROGRAM.replace("HOSTTYPE", host_type).replace("HOST", host);
    std::fs::write(dir.join("cmd/sites/main.buri"), source).unwrap();
    dir
}

/// Runs `//cmd/sites` in `dir` with `flags` once for each abort, and checks
/// each prints `before` and then its reason and place.
pub(crate) fn aborts_name_their_place(dir: &std::path::Path, flags: &[&str], what: &str) {
    for (count, expected) in ABORTS {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_buri"));
        cmd.current_dir(dir)
            .arg("run")
            .args(flags)
            .args(["//cmd/sites", "--"])
            .args(std::iter::repeat_n("x", count));
        let ran = crate::shared::ran_command(&mut cmd);
        assert_eq!(
            (ran.status, ran.stdout.as_str(), ran.stderr.as_str()),
            (70, "before\n", expected),
            "{what} with {count} argument(s)"
        );
    }
}

/// **The JavaScript backend names the place.**
#[test]
fn a_javascript_abort_names_its_place() {
    let dir = repo("js", "node", "node", "NodeHost");
    aborts_name_their_place(&dir, &[], "javascript");
}

/// **A minified JavaScript build names the same place.**
#[test]
fn a_minified_javascript_abort_names_its_place() {
    let dir = repo("js-release", "node", "node", "NodeHost");
    aborts_name_their_place(&dir, &["--release"], "javascript --release");
}
