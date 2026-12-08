//! Arithmetic a bound makes safe, and arithmetic that can still overflow,
//! answer the same through `buri run` on every backend: JavaScript, the
//! copy-and-patch backend, and LLVM under `--release`.

use std::process::Command;

/// Each function steps past a bound or keeps a check: `past` adds one to the
/// bound itself, `under` takes one from a value known to be above another,
/// `keep` answers the same value whether or not its doubling runs, and `low`
/// writes a sum below `I8`'s range on a path no run takes. `ahead` adds one
/// to the lower side of a bound, and `apart` takes one from an `Int` under a
/// bound between two `I8`s, which says nothing about it.
const PROGRAM: &str = r#"from "platform/effect" import { Allocator, Environment, Stdout };
from "core/env" import * as env;
from "core/io" import * as io;
from "HOST" import { HOSTTYPE };

fn past(a: I8, b: I8): I8 { if (a < b) { 1 + b } else { a } }
fn under(a: Int, b: Int): Int { if (b < a) { a - 1 } else { a } }
fn keep(n: Int, a: Int): Int { if (n == 0) { a } else { let _ = keep(n - 1, a * 2); a } }
fn low(a: I8, n: Int): I8 { if (n > 5) { -127 - 2 + a } else { a } }
fn ahead(a: I8, b: I8): I8 { if (a < b) { 1 + a } else { b } }
fn apart(a: I8, b: I8, n: Int): Int { if (a < b) { n - 1 } else { n } }

export fn main(host: HOSTTYPE): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout, Environment: host.env };
  let n = env.arguments(ctx).length();
  let _ = io.println(ctx, "${past(1, (10 + n).wrapToI8())} ${under(-9223372036854775807 + n, -9223372036854775807 - 1)}").ignore();
  let _ = io.println(ctx, "${keep(3 + n, 5)} ${low((1 + n).wrapToI8(), n)}").ignore();
  let _ = io.println(ctx, "${ahead((2 + n).wrapToI8(), 5)} ${apart((1 + n).wrapToI8(), 3, -9223372036854775807 + n)}").ignore();
  .Ok(())
}
"#;

const EXPECTED: &str = "11 -9223372036854775808\n5 1\n3 -9223372036854775808\n";

/// Builds [`PROGRAM`] for `platform` and runs it with `flags`. The
/// `--release` run is `llvm.rs`'s, behind that module's feature gate.
pub(crate) fn runs(name: &str, platform: &str, host: &str, host_type: &str, flags: &[&str]) {
    let dir = crate::sweep::owned("narrowed-steps", name);
    std::fs::write(dir.join("REPO.buri"), "").unwrap();
    std::fs::create_dir_all(dir.join("cmd/steps")).unwrap();
    std::fs::write(
        dir.join("cmd/steps/BUILD.buri"),
        format!("binary {{\n  outputs: [{{ platform: \"{platform}\" }}]\n}}\n"),
    )
    .unwrap();
    let source = PROGRAM.replace("HOSTTYPE", host_type).replace("HOST", host);
    std::fs::write(dir.join("cmd/steps/main.buri"), source).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_buri"));
    cmd.current_dir(&dir)
        .arg("run")
        .args(flags)
        .arg("//cmd/steps");
    let ran = crate::shared::ran_command(&mut cmd);
    assert_eq!(
        (ran.status, ran.stdout.as_str(), ran.stderr.as_str()),
        (0, EXPECTED, ""),
        "{name}"
    );
}

#[test]
fn javascript_answers_every_step() {
    runs("js", "node", "node", "NodeHost", &[]);
}

#[test]
fn a_native_debug_build_answers_every_step() {
    runs("native", "native", "native", "NativeHost", &[]);
}
