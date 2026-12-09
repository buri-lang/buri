//! **The surgical link** (`BURI_SURGICAL_LINK=1`): a dev build on macOS arm64
//! that splices the program into a copy of a prebuilt host rather than running
//! lld. Whatever it writes must behave as lld's link of the same program does:
//! the same output and status, aborts that name their place, a signature the
//! kernel accepts, and the same bytes from two builds.

use std::path::Path;
use std::process::Command;

const SWITCH: (&str, &str) = ("BURI_SURGICAL_LINK", "1");

/// Globals, a struct and an enum, a closure that captures, the standard
/// library's lists and text, arguments, a fan-out over the runtime's threads,
/// and an `Err` from `main`.
const PROGRAM: &str = r#"from "platform/effect" import { Allocator, Environment, Stdout, Tasks };
from "native" import { NativeHost };
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/tasks" import * as tasks;

let GREETING: Str = "spliced";
let PRIMES: [Int] = [2, 3, 5, 7, 11, 13];

struct Point {
    x: Int,
    y: Int,
}

enum Shape {
    Circle(Int),
    Rect(Point, Point),
}

fn area(s: Shape): Int {
    match (s) {
        .Circle(r) => 3 * r * r,
        .Rect(a, b) => (b.x - a.x) * (b.y - a.y),
    }
}

fn adder(n: Int): fn(Int) => Int {
    fn(x) => x + n
}

fn fib(n: Int): Int {
    if (n < 2) { n } else { fib(n - 1) + fib(n - 2) }
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Stdout: host.stdout, Environment: host.env, Tasks: host.tasks };
    let args = env.arguments(ctx);
    let shifted = PRIMES.map(ctx, adder(3));
    let total = shifted.fold(fn(acc, x) => acc + x, 0);
    let shapes = [Shape.Circle(2), Shape.Rect(Point { x: 1, y: 1 }, Point { x: 4, y: 5 })];
    let areas = shapes.map(ctx, area);
    let squares = tasks.parallel(ctx, list.range(ctx, 0, 64), fn(c, i, x) => x * x + i);
    let _ = io.println(ctx, "${GREETING} ${total} ${fib(20)}").ignore();
    let _ = io.println(ctx, "${areas.length()} ${areas.fold(fn(a, b) => a + b, 0)}").ignore();
    let _ = io.println(ctx, "${squares.fold(fn(a, b) => a + b, 0)}").ignore();
    let _ = io.println(ctx, "${args.length()} ${args.join(ctx, "+")}").ignore();
    if (args.length() > 2) { .Err("too many arguments") } else { .Ok(()) }
}
"#;

/// A repository named `name` whose `//cmd/app` is [`PROGRAM`].
fn repo(name: &str) -> crate::sweep::Owned {
    let dir = crate::sweep::owned("surgical", name);
    std::fs::write(dir.join("REPO.buri"), "").unwrap();
    std::fs::create_dir_all(dir.join("cmd/app")).unwrap();
    std::fs::write(
        dir.join("cmd/app/BUILD.buri"),
        "binary {\n  outputs: [{ platform: \"native\" }]\n}\n",
    )
    .unwrap();
    std::fs::write(dir.join("cmd/app/main.buri"), PROGRAM).unwrap();
    dir
}

/// `buri build --verbose` of `target` in `dir` with `envs`, surgically or not,
/// and what it printed. Panics unless it succeeded and, when `surgical`,
/// without falling back to lld.
fn build_with(
    dir: &Path,
    target: &str,
    surgical: bool,
    flags: &[&str],
    envs: &[(&str, &str)],
) -> String {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_buri"));
    cmd.current_dir(dir)
        .args(["build", "--verbose"])
        .args(flags)
        .arg(target)
        .envs(envs.iter().copied());
    if surgical {
        cmd.envs([SWITCH]);
    } else {
        cmd.env_remove(SWITCH.0);
    }
    let ran = crate::shared::ran_command(&mut cmd);
    assert_eq!(ran.status, 0, "{}{}", ran.stdout, ran.stderr);
    assert!(
        !ran.stderr.contains("not linked surgically"),
        "the build fell back to lld: {}",
        ran.stderr
    );
    ran.stdout + &ran.stderr
}

/// [`build_with`] in the environment the tests run in.
fn build(dir: &Path, target: &str, surgical: bool, flags: &[&str]) -> String {
    build_with(dir, target, surgical, flags, &[])
}

/// Runs the executable at `binary` with `args`.
fn run(binary: &Path, args: &[&str]) -> crate::shared::Ran {
    let mut cmd = Command::new(binary);
    cmd.args(args);
    crate::shared::ran_command(&mut cmd)
}

fn executable(dir: &Path) -> std::path::PathBuf {
    dir.join(".buri/out/native/macos-arm64/cmd/app/app")
}

/// Builds [`PROGRAM`] in a repository named `name` with `envs`, linked and
/// then spliced, and checks the spliced one's signature verifies and that it
/// says what the linked one said, with and without an `Err` from `main`.
fn runs_as_a_link_does(name: &str, envs: &[(&str, &str)]) {
    let dir = repo(name);
    let arguments: [&[&str]; 3] = [&[], &["a", "b"], &["a", "b", "c"]];
    build_with(&dir, "//cmd/app", false, &[], envs);
    let linked: Vec<_> = arguments
        .iter()
        .map(|args| run(&executable(&dir), args))
        .collect();
    build_with(&dir, "//cmd/app", true, &[], envs);
    let signed = Command::new("codesign")
        .args(["-v", "--strict"])
        .arg(executable(&dir))
        .output()
        .unwrap();
    assert!(
        signed.status.success(),
        "{}",
        String::from_utf8_lossy(&signed.stderr)
    );
    for (args, linked) in arguments.iter().zip(&linked) {
        let spliced = run(&executable(&dir), args);
        assert_eq!(
            (spliced.status, &spliced.stdout, &spliced.stderr),
            (linked.status, &linked.stdout, &linked.stderr),
            "arguments {args:?}"
        );
    }
    assert_eq!(
        (linked[2].status, linked[2].stdout.as_str()),
        (1, "spliced 59 6765\n2 24\n87360\n3 a+b+c\n")
    );
}

/// **A spliced program says what lld's link of it says.**
#[test]
fn a_spliced_program_runs_as_an_lld_link_does() {
    if !crate::stencil::supported() {
        return;
    }
    runs_as_a_link_does("runs", &[]);
}

/// **The same with the system linker**, whose host's pointers are in another
/// format.
#[test]
fn a_spliced_program_runs_as_a_system_link_does() {
    if !crate::stencil::supported() {
        return;
    }
    runs_as_a_link_does("system-linker", &[("BURI_LINKER", "cc")]);
}

/// **Turning the switch on links again** rather than handing back the
/// executable lld wrote for the same program, and turning it off again finds
/// lld's in the cache.
#[test]
fn the_switch_does_not_share_a_cached_executable() {
    if !crate::stencil::supported() {
        return;
    }
    let dir = repo("cache");
    assert!(!build(&dir, "//cmd/app", false, &[]).contains("cached"));
    let spliced = build(&dir, "//cmd/app", true, &[]);
    assert!(!spliced.contains("cached"), "{spliced}");
    let again = build(&dir, "//cmd/app", false, &[]);
    assert!(again.contains("cached"), "{again}");
}

/// **Two spliced builds write the same bytes**, as `--check-reproducible`
/// checks.
#[test]
fn a_spliced_build_is_reproducible() {
    if !crate::stencil::supported() {
        return;
    }
    let dir = repo("reproducible");
    build(&dir, "//cmd/app", true, &["--check-reproducible"]);
}

/// **A spliced program's aborts name their place**, from the same tables an
/// lld link carries.
#[test]
fn a_spliced_abort_names_its_place() {
    if !crate::stencil::supported() {
        return;
    }
    let dir = crate::abort_sites::repo("surgical", "native", "native", "NativeHost");
    build(&dir, "//cmd/sites", true, &[]);
    crate::abort_sites::aborts_name_their_place_with(&dir, &[], &[SWITCH], "surgical");
}

/// **Profilers name a spliced program's functions**: `atos`, which `sample`
/// uses, turns an address inside `fib` back into its name.
#[test]
fn a_spliced_program_names_its_functions() {
    if !crate::stencil::supported() {
        return;
    }
    let dir = repo("names");
    build(&dir, "//cmd/app", true, &[]);
    let listed = Command::new("nm")
        .arg("-n")
        .arg(executable(&dir))
        .output()
        .unwrap();
    let listed = String::from_utf8_lossy(&listed.stdout);
    let fib = listed
        .lines()
        .find(|line| line.ends_with("$fib"))
        .unwrap_or_else(|| panic!("no fib in:\n{listed}"));
    let at = u64::from_str_radix(fib.split(' ').next().unwrap(), 16).unwrap();
    let named = Command::new("atos")
        .arg("-o")
        .arg(executable(&dir))
        .arg(format!("{:#x}", at + 4))
        .output()
        .unwrap();
    let named = String::from_utf8_lossy(&named.stdout);
    assert!(named.contains("$fib"), "{named}");
}

/// **A host the splice can't read leaves the link to the linker**: one built
/// without chained fixups still gives a program that runs, and `--verbose`
/// says why it wasn't spliced.
#[test]
fn a_host_without_chained_fixups_is_linked_rather_than_spliced() {
    if !crate::stencil::supported() {
        return;
    }
    let dir = repo("no-chained-fixups");
    let real_cc = std::env::var("CC").unwrap_or_else(|_| String::from("cc"));
    let cc = dir.join("old-cc");
    std::fs::write(
        &cc,
        format!("#!/bin/sh\nexec '{real_cc}' \"$@\" -Wl,-no_fixup_chains\n"),
    )
    .unwrap();
    std::fs::set_permissions(&cc, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_buri"));
    cmd.current_dir(&dir)
        .args(["build", "--verbose", "//cmd/app"])
        .envs([SWITCH, ("BURI_LINKER", "cc")])
        .env("CC", &cc)
        // A home of its own: the driver says the same version as `cc` does.
        .env("BURI_HOME", dir.join("home"));
    let ran = crate::shared::ran_command(&mut cmd);
    assert_eq!(ran.status, 0, "{}{}", ran.stdout, ran.stderr);
    assert!(
        ran.stderr.contains("not linked surgically: "),
        "{}",
        ran.stderr
    );
    let said = run(&executable(&dir), &["a", "b"]);
    assert_eq!(
        (said.status, said.stdout.as_str()),
        (0, "spliced 59 6765\n2 24\n87360\n2 a+b\n")
    );
}
