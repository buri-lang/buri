//! **The direct link**: a dev build on macOS arm64 or Linux that `buri` writes
//! whole, with only the parts of the runtime the program reaches, rather than
//! running a linker, unless `BURI_LINKER` names one. Whatever it writes must
//! behave as the linker's link of the same program does (lld on macOS, mold
//! on Linux): the same output and status, aborts that name their place, a
//! signature the kernel accepts on macOS, and the same bytes from two builds.

use std::path::Path;
use std::process::Command;

/// Links with the platform's linker instead.
const LLD: (&str, &str) = if cfg!(target_os = "macos") {
    ("BURI_LINKER", "lld")
} else {
    ("BURI_LINKER", "mold")
};

/// Globals, a struct and an enum, a closure that captures, the standard
/// library's lists and text, arguments, a fan-out over the runtime's threads,
/// and an `Err` from `main`.
const PROGRAM: &str = r#"from "platform/effect" import { Allocator, Environment, Stdout, Tasks };
from "native" import { NativeHost };
from "core/env" import * as env;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/tasks" import * as tasks;

let GREETING: Str = "direct";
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
pub(crate) fn repo(name: &str) -> crate::sweep::Owned {
    let dir = crate::sweep::owned("direct", name);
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

/// `buri build --verbose` of `target` in `dir` with `envs`, directly or not,
/// and what it printed. Panics unless it succeeded and, when `direct`,
/// without falling back to the linker.
fn build_with(
    dir: &Path,
    target: &str,
    direct: bool,
    flags: &[&str],
    envs: &[(&str, &str)],
) -> String {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_buri"));
    cmd.current_dir(dir)
        .args(["build", "--verbose"])
        .args(flags)
        .arg(target)
        .envs(envs.iter().copied());
    if direct {
        cmd.env_remove(LLD.0);
    } else {
        cmd.envs([LLD]);
    }
    let ran = crate::shared::ran_command(&mut cmd);
    assert_eq!(ran.status, 0, "{}{}", ran.stdout, ran.stderr);
    assert!(
        !ran.stderr.contains("not linked directly"),
        "the build fell back to the linker: {}",
        ran.stderr
    );
    ran.stdout + &ran.stderr
}

/// [`build_with`] in the environment the tests run in.
fn build(dir: &Path, target: &str, direct: bool, flags: &[&str]) -> String {
    build_with(dir, target, direct, flags, &[])
}

/// Runs the executable at `binary` with `args`.
fn run(binary: &Path, args: &[&str]) -> crate::shared::Ran {
    let mut cmd = Command::new(binary);
    cmd.args(args);
    crate::shared::ran_command(&mut cmd)
}

fn executable(dir: &Path) -> std::path::PathBuf {
    let platform = match (cfg!(target_os = "macos"), cfg!(target_arch = "x86_64")) {
        (true, _) => "macos-arm64",
        (false, true) => "linux-x86_64",
        (false, false) => "linux-arm64",
    };
    dir.join(format!(".buri/out/native/{platform}/cmd/app/app"))
}

/// Builds [`PROGRAM`] in a repository named `name` with `envs`, linked and
/// then written, and checks the written one's signature verifies and that it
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
    if cfg!(target_os = "macos") {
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
    }
    for (args, linked) in arguments.iter().zip(&linked) {
        let written = run(&executable(&dir), args);
        assert_eq!(
            (written.status, &written.stdout, &written.stderr),
            (linked.status, &linked.stdout, &linked.stderr),
            "arguments {args:?}"
        );
    }
    assert_eq!(
        (linked[2].status, linked[2].stdout.as_str()),
        (1, "direct 59 6765\n2 24\n87360\n3 a+b+c\n")
    );
}

/// **A written program says what the linker's link of it says.**
#[test]
fn a_written_program_runs_as_a_link_does() {
    if !crate::stencil::supported() {
        return;
    }
    runs_as_a_link_does("runs", &[]);
}

/// **A program larger than the runtime's zero-filled data runs as the
/// linker's link does**: the runtime's statics past its file pages start as zeros, not as
/// the bytes the file holds at their offsets.
#[test]
fn a_large_program_runs_as_a_link_does() {
    if !crate::stencil::supported() {
        return;
    }
    let dir = repo("large");
    std::fs::write(
        dir.join("cmd/app/main.buri"),
        format!(
            r#"from "platform/effect" import {{ Allocator, Stdout }};
from "native" import {{ NativeHost }};
from "core/io" import * as io;

let BIG: Str = "{}";

export fn main(host: NativeHost): Result<(), Str> {{
    let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};
    let _ = io.println(ctx, "${{BIG.length()}}").ignore();
    .Ok(())
}}
"#,
            "abcdefgh".repeat(6 << 17)
        ),
    )
    .unwrap();
    build(&dir, "//cmd/app", false, &[]);
    let linked = run(&executable(&dir), &[]);
    build(&dir, "//cmd/app", true, &[]);
    let written = run(&executable(&dir), &[]);
    assert_eq!(
        (written.status, &written.stdout, &written.stderr),
        (linked.status, &linked.stdout, &linked.stderr)
    );
    assert_eq!((linked.status, linked.stdout.as_str()), (0, "6291456\n"));
}

/// **A program written some other way says why under `--verbose`**: with no
/// home directory to keep the test host in, a suite's runner is a program of
/// its own, which `buri` writes directly, and `--verbose` says why the suite
/// wasn't loaded into the host and nothing about the link.
#[cfg(target_os = "macos")]
#[test]
fn a_program_written_some_other_way_says_why_under_verbose() {
    if !crate::stencil::supported() {
        return;
    }
    let dir = repo("falls-back");
    std::fs::create_dir_all(dir.join("lib/a/test")).unwrap();
    std::fs::write(
        dir.join("lib/a/BUILD.buri"),
        "library {\n  test { sources: [\"test/a.buri\"] }\n}\n",
    )
    .unwrap();
    std::fs::write(dir.join("lib/a/lib.buri"), "export fn one(): Int { 1 }\n").unwrap();
    std::fs::write(
        dir.join("lib/a/test/a.buri"),
        "from \"//lib/a\" import { one };\n\
         from \"core/testing/assert\" import * as assert;\n\n\
         test \"sums\" { assert.equal(one() + one(), 2); }\n",
    )
    .unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_buri"));
    cmd.current_dir(&dir)
        .args(["test", "--color=never", "--verbose", "//lib/a"])
        .env_remove(LLD.0)
        .env_remove("HOME")
        .env_remove("BURI_HOME");
    let ran = crate::shared::ran_command(&mut cmd);
    assert_eq!(ran.status, 0, "{}{}", ran.stdout, ran.stderr);
    assert!(ran.stdout.contains("1 passed"), "{}", ran.stdout);
    assert!(
        ran.stdout.contains(
            "test runners were linked rather than loaded into the test host: \
             there is no home directory to keep it in"
        ),
        "{}",
        ran.stdout
    );
    assert!(
        !(ran.stdout + &ran.stderr).contains("not linked directly"),
        "the runner went to lld"
    );
}

/// **Apple's `strip` takes a written program**: it refuses one whose
/// `__LINKEDIT` parts aren't in the order `ld` writes them.
#[cfg(target_os = "macos")]
#[test]
fn apples_strip_takes_a_written_program() {
    if !crate::stencil::supported() {
        return;
    }
    let dir = repo("strip");
    build(&dir, "//cmd/app", true, &[]);
    let stripped = dir.join("stripped");
    let ran = crate::shared::ran_command(
        Command::new("/usr/bin/strip")
            .env_remove("DEVELOPER_DIR")
            .arg("-S")
            .arg(executable(&dir))
            .arg("-o")
            .arg(&stripped),
    );
    assert_eq!(ran.status, 0, "{}{}", ran.stdout, ran.stderr);
    assert_eq!(
        run(&stripped, &["a", "b"]).stdout,
        "direct 59 6765\n2 24\n87360\n2 a+b\n"
    );
}

/// How many pointers dyld fixes up when it starts the executable at `path`.
#[cfg(target_os = "macos")]
fn fixups(path: &Path) -> usize {
    let listed = Command::new("dyld_info")
        .arg("-fixups")
        .arg(path)
        .output()
        .unwrap();
    assert!(listed.status.success(), "{listed:?}");
    String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter(|line| line.contains(" rebase ") | line.contains(" bind "))
        .count()
}

/// **A written program starts with no more work for dyld than lld's link**:
/// no more pointers to fix up, though it carries the runtime it reaches.
#[cfg(target_os = "macos")]
#[test]
fn a_written_program_has_no_more_fixups_than_a_link() {
    if !crate::stencil::supported() {
        return;
    }
    let dir = repo("fixups");
    build(&dir, "//cmd/app", false, &[]);
    let linked = fixups(&executable(&dir));
    build(&dir, "//cmd/app", true, &[]);
    let written = fixups(&executable(&dir));
    assert!(
        (written <= linked) & (written > 0),
        "{written} fixups written, {linked} linked"
    );
}

/// **Asking for the linker links again** rather than handing back the executable
/// written for the same program, and asking for nothing again finds the
/// written one in the cache.
#[test]
fn asking_for_the_linker_does_not_share_a_cached_executable() {
    if !crate::stencil::supported() {
        return;
    }
    let dir = repo("cache");
    assert!(!build(&dir, "//cmd/app", true, &[]).contains("cached"));
    let linked = build(&dir, "//cmd/app", false, &[]);
    assert!(!linked.contains("cached"), "{linked}");
    let again = build(&dir, "//cmd/app", true, &[]);
    assert!(again.contains("cached"), "{again}");
}

/// **Two written builds write the same bytes**, as `--check-reproducible`
/// checks.
#[test]
fn a_written_build_is_reproducible() {
    if !crate::stencil::supported() {
        return;
    }
    let dir = repo("reproducible");
    build(&dir, "//cmd/app", true, &["--check-reproducible"]);
}

/// **A written program's aborts name their place**, from the same tables an
/// linker's link carries.
#[test]
fn a_written_abort_names_its_place() {
    if !crate::stencil::supported() {
        return;
    }
    let dir = crate::abort_sites::repo("direct", "native", "native", "NativeHost");
    build(&dir, "//cmd/sites", true, &[]);
    crate::abort_sites::aborts_name_their_place_with(&dir, &[], &[], "direct");
}

/// **Profilers name a written program's functions**: `atos`, which `sample`
/// uses, turns an address inside `fib` back into its name.
#[cfg(target_os = "macos")]
#[test]
fn a_written_program_names_its_functions() {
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

/// **A debugger walks back through a written program's calls**: stopped by
/// a stack overflow deep in a recursion, `lldb`'s backtrace shows the
/// recursive calls under the one that faulted, as it does for the linker's
/// link.
#[cfg(target_os = "macos")]
#[test]
fn a_debugger_walks_a_written_programs_calls() {
    if !crate::stencil::supported() {
        return;
    }
    let dir = repo("debugged");
    std::fs::write(
        dir.join("cmd/app/main.buri"),
        r#"from "platform/effect" import { Allocator, Environment, Stdout };
from "native" import { NativeHost };
from "core/env" import * as env;
from "core/io" import * as io;

fn down(n: Int): Int {
    if (n == 0) { 0 } else { down(n - 1) + 1 }
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Stdout: host.stdout, Environment: host.env };
    let depth = env.arguments(ctx).length() * 100000000;
    let _ = io.println(ctx, "${down(depth)}").ignore();
    .Ok(())
}
"#,
    )
    .unwrap();
    build(&dir, "//cmd/app", true, &[]);
    let shown = Command::new("lldb")
        .args(["--batch", "--no-lldbinit", "-o", "run deep"])
        .args(["-k", "thread backtrace -c 4", "-k", "process kill"])
        .arg(executable(&dir))
        .output()
        .unwrap();
    let shown = String::from_utf8_lossy(&shown.stdout);
    let frames = shown
        .lines()
        .filter(|line| line.contains("frame #") && line.contains("$down"))
        .count();
    assert!(frames >= 4, "{shown}");
}

/// **Crash reports and samples place a written program's frames in it**:
/// both list each image's address range under "Binary Images" and put a
/// frame under the image whose range holds it. `sample`, run on the program
/// while it computes, lists every address it saw in `fib` inside the
/// executable's range. Outside it, a crash report puts the frame under `???`.
#[cfg(target_os = "macos")]
#[test]
fn a_sample_places_a_written_programs_frames_in_it() {
    if !crate::stencil::supported() {
        return;
    }
    let dir = repo("sampled");
    std::fs::write(
        dir.join("cmd/app/main.buri"),
        r#"from "platform/effect" import { Allocator, Environment, Stdout };
from "native" import { NativeHost };
from "core/env" import * as env;
from "core/io" import * as io;

fn fib(n: Int): Int {
    if (n < 2) { n } else { fib(n - 1) + fib(n - 2) }
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Stdout: host.stdout, Environment: host.env };
    let _ = io.println(ctx, "${fib(env.arguments(ctx).length() * 90)}").ignore();
    .Ok(())
}
"#,
    )
    .unwrap();
    build(&dir, "//cmd/app", true, &[]);
    let mut spinning = Command::new(executable(&dir))
        .arg("forever")
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    // Past starting up: a fifth of a second of CPU is all `fib`'s.
    let pid = spinning.id().to_string();
    while cpu_seconds(&pid) < 0.2 {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let report = dir.join("sample.txt");
    let sampled = Command::new("sample")
        .arg(&pid)
        .args(["1", "-mayDie", "-file"])
        .arg(&report)
        .output()
        .unwrap();
    let _ = spinning.kill();
    let _ = spinning.wait();
    let shown = std::fs::read_to_string(&report).unwrap_or_else(|_| {
        panic!("{}", String::from_utf8_lossy(&sampled.stderr));
    });
    let hex = |s: &str| u64::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok();
    let images = shown.split("Binary Images:").nth(1).unwrap_or_default();
    let (from, to) = images
        .lines()
        .find(|line| line.contains(" +app "))
        .and_then(|line| {
            let (from, rest) = line.split_once(" - ")?;
            Some((hex(from)?, hex(rest.split_whitespace().next()?)?))
        })
        .unwrap_or_else(|| panic!("no image for the program in:\n{shown}"));
    let seen: Vec<u64> = shown
        .lines()
        .filter(|line| line.contains("$fib"))
        .filter_map(|line| line.rsplit_once('[')?.1.split_once(']'))
        .flat_map(|(addresses, _)| addresses.split(',').filter_map(hex).collect::<Vec<_>>())
        .collect();
    assert!(!seen.is_empty(), "no fib frames in:\n{shown}");
    let outside: Vec<String> = seen
        .iter()
        .filter(|&&at| !(from..=to).contains(&at))
        .map(|at| format!("{at:#x}"))
        .collect();
    assert!(
        outside.is_empty(),
        "fib at {outside:?}, outside the program's {from:#x} - {to:#x}:\n{shown}"
    );
}

/// The CPU time process `pid` has used, as `ps` reports it.
#[cfg(target_os = "macos")]
fn cpu_seconds(pid: &str) -> f64 {
    let ps = Command::new("ps")
        .args(["-o", "time=", "-p", pid])
        .output()
        .unwrap();
    let time = String::from_utf8_lossy(&ps.stdout);
    let (minutes, seconds) = time
        .trim()
        .split_once(':')
        .unwrap_or_else(|| panic!("process {pid} is gone: {time}"));
    minutes.parse::<f64>().unwrap() * 60.0 + seconds.parse::<f64>().unwrap()
}

/// What `BURI_PROFILE` counted as `work` in a build's `report`.
#[cfg(target_os = "macos")]
fn counted(report: &str, work: &str) -> u64 {
    report
        .lines()
        .find_map(|l| l.strip_prefix(work)?.strip_prefix(' '))
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or_else(|| panic!("no `{work}` count in:\n{report}"))
}

/// How many pages the code signature of the executable at `path` holds a
/// hash of.
#[cfg(target_os = "macos")]
fn signed_pages(path: &Path) -> u64 {
    let shown = Command::new("codesign")
        .args(["-d", "-vvv"])
        .arg(path)
        .output()
        .unwrap();
    let shown = String::from_utf8_lossy(&shown.stderr);
    shown
        .split_whitespace()
        .find_map(|w| w.strip_prefix("hashes="))
        .and_then(|h| h.split('+').next()?.parse().ok())
        .unwrap_or_else(|| panic!("no page count in:\n{shown}"))
}

/// **A written link hashes each page of its program once**, for the
/// signature, and the pages of the runtime it reaches no more than once
/// either, so the link's cost follows the bytes it writes. Only the pages
/// holding the load commands are hashed again, once the UUID is in them.
#[cfg(target_os = "macos")]
#[test]
fn a_written_link_hashes_each_page_once() {
    if !crate::stencil::supported() {
        return;
    }
    let dir = repo("hashed");
    let report = build_with(
        &dir,
        "//cmd/app",
        true,
        &[],
        &[("BURI_PROFILE", "1"), ("BURI_THREADS", "1")],
    );
    let hashed = counted(&report, "pages hashed for signatures");
    let signed = signed_pages(&executable(&dir));
    eprintln!("{hashed} pages hashed, {signed} signed");
    assert!(
        (hashed <= signed + 4) & (hashed * 2 > signed),
        "{hashed} pages hashed for a signature of {signed}"
    );
}

/// **A written program is about the size of the linker's link of it**: no more than
/// 1% larger, though it shares no tail of one symbol's name with another's.
/// Each symbol name is written once, and the code of a weak definition
/// another object's definition replaced is left out, as linkers leave it out.
/// Sizes are of what the file holds, less the padding that rounds each
/// segment up to a page: the two lay their segments out apart, so a kilobyte
/// less code moved the link's file down a whole 16 KiB page and left the
/// written one where it was, 3.6% larger.
#[test]
fn a_written_program_is_about_the_size_of_a_link() {
    if !crate::stencil::supported() {
        return;
    }
    let dir = repo("size");
    build(&dir, "//cmd/app", false, &[]);
    let linked = contents(&executable(&dir));
    build(&dir, "//cmd/app", true, &[]);
    let written = contents(&executable(&dir));
    eprintln!("{written} bytes written, {linked} linked");
    assert!(
        written * 100 <= linked * 101,
        "{written} bytes written, {linked} linked"
    );
}

/// The bytes the executable at `path` holds, less padding: its sections'
/// sizes, those that take none of the file left out, and on macOS its
/// `__LINKEDIT` segment's.
fn contents(path: &Path) -> u64 {
    let bytes = std::fs::read(path).unwrap();
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    let u16_at = |at: usize| u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap());
    if bytes.starts_with(b"\x7fELF") {
        // Section headers: `e_shoff`, `e_shentsize`, `e_shnum`; a section's
        // type at 4 and size at 32. `SHT_NOBITS` takes no file.
        let (table, size, count) = (u64_at(0x28) as usize, u16_at(0x3a) as usize, u16_at(0x3c));
        return (0..count as usize)
            .map(|i| table + i * size)
            .filter(|&h| u32_at(h + 4) != 8)
            .map(|h| u64_at(h + 32))
            .sum();
    }
    // `mach_header_64`, then each load command; an `LC_SEGMENT_64` (0x19)
    // names its segment at 8, gives its file size at 48 and its section
    // count at 64, and its sections follow at 72, 80 bytes each, a section's
    // size at 40 and its flags at 64. Zero-fill sections take no file.
    let mut at = 32;
    let mut total = 0;
    for _ in 0..u32_at(16) {
        if u32_at(at) == 0x19 {
            if bytes[at + 8..at + 24].starts_with(b"__LINKEDIT\0") {
                total += u64_at(at + 48);
            }
            for s in 0..u32_at(at + 64) as usize {
                let section = at + 72 + s * 80;
                if ![0x1, 0xc, 0x12].contains(&(u32_at(section + 64) & 0xff)) {
                    total += u64_at(section + 40);
                }
            }
        }
        at += u32_at(at + 4) as usize;
    }
    total
}

/// A program that maps and folds lists of 200 struct types: each type's copy
/// of the list functions is emitted, though most are inlined where they're
/// called and nothing calls them.
fn many_instances() -> String {
    let mut source = String::from(
        "from \"platform/effect\" import { Allocator, Stdout };\n\
         from \"native\" import { NativeHost };\n\
         from \"core/io\" import * as io;\n\n",
    );
    let mut body = String::new();
    let mut sum = Vec::new();
    for i in 0..200 {
        source.push_str(&format!("struct S{i} {{ a: Int, b: Int }}\n"));
        body.push_str(&format!(
            "    let l{i} = [S{i} {{ a: {i}, b: 1 }}, S{i} {{ a: 2, b: {i} }}]\
             .map(ctx, fn(s) => S{i} {{ a: s.b, b: s.a + 1 }});\n\
             \x20   let t{i} = l{i}.fold(fn(acc, s) => acc + s.a * s.b, l{i}.length());\n"
        ));
        sum.push(format!("t{i}"));
    }
    source.push_str(&format!(
        "\nexport fn main(host: NativeHost): Result<(), Str> {{\n\
         \x20   let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};\n\
         {body}\
         \x20   let _ = io.println(ctx, \"${{{}}}\").ignore();\n\
         \x20   .Ok(())\n}}\n",
        sum.join(" + ")
    ));
    source
}

/// **A written program leaves out the code nothing reaches**, as a link
/// does, so a program of many list functions nothing calls is no larger
/// written than linked, and runs as the link does.
#[test]
fn a_written_program_leaves_out_what_nothing_reaches() {
    if !crate::stencil::supported() {
        return;
    }
    let dir = repo("stripped");
    std::fs::write(dir.join("cmd/app/main.buri"), many_instances()).unwrap();
    build(&dir, "//cmd/app", false, &[]);
    let linked = std::fs::metadata(executable(&dir)).unwrap().len();
    let ran = run(&executable(&dir), &[]);
    assert_eq!((ran.status, ran.stdout.as_str()), (0, "80200\n"));
    build(&dir, "//cmd/app", true, &[]);
    let written = std::fs::metadata(executable(&dir)).unwrap().len();
    let again = run(&executable(&dir), &[]);
    assert_eq!((again.status, &again.stdout), (ran.status, &ran.stdout));
    assert!(
        written <= linked,
        "{written} bytes written, {linked} linked"
    );
}

/// **`BURI_LINKER` links through the C driver, and the default doesn't**:
/// with `CC` naming a driver whose links fail, the default build runs, and the
/// same build asking for the linker reports the driver's failure. On Linux
/// the driver is probed before the link, written or not.
#[cfg(target_os = "macos")]
#[test]
fn asking_for_the_linker_links_through_the_c_driver() {
    use std::os::unix::fs::PermissionsExt as _;
    if !crate::stencil::supported() {
        return;
    }
    let dir = repo("escape");
    let cc = dir.join("cc");
    std::fs::write(
        &cc,
        "#!/bin/sh\ncase \"$*\" in *--version*) echo \"fake cc 1.0\"; exit 0 ;; esac\n\
         echo \"fake-ld: this linker links nothing\" >&2\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&cc, std::fs::Permissions::from_mode(0o755)).unwrap();
    let cc = cc.display().to_string();
    let failing = ("CC", cc.as_str());
    build_with(&dir, "//cmd/app", true, &[], &[failing]);
    assert_eq!(
        run(&executable(&dir), &[]).stdout,
        "direct 59 6765\n2 24\n87360\n0 \n"
    );
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_buri"));
    cmd.current_dir(&dir)
        .args(["build", "//cmd/app"])
        .envs([failing, LLD]);
    let ran = crate::shared::ran_command(&mut cmd);
    assert_eq!(ran.status, 1, "{}{}", ran.stdout, ran.stderr);
    assert!(
        ran.stderr.contains("fake-ld: this linker links nothing"),
        "{}",
        ran.stderr
    );
}

/// The number of relocations the static PIE at `path` asks its start-up code
/// to apply: its `DT_RELASZ` over `DT_RELAENT`, read from `PT_DYNAMIC`.
#[cfg(target_os = "linux")]
fn relative_entries(path: &Path) -> u64 {
    let elf = std::fs::read(path).unwrap();
    let word = |at: usize| u64::from_le_bytes(elf[at..at + 8].try_into().unwrap());
    let half = |at: usize| u16::from_le_bytes(elf[at..at + 2].try_into().unwrap());
    let (phoff, phnum) = (word(32) as usize, half(56) as usize);
    let dynamic = (0..phnum)
        .map(|i| phoff + 56 * i)
        .find(|&h| u32::from_le_bytes(elf[h..h + 4].try_into().unwrap()) == 2)
        .map(|h| word(h + 8) as usize)
        .expect("no PT_DYNAMIC");
    let entries: Vec<(u64, u64)> = (0..)
        .map(|i| (word(dynamic + 16 * i), word(dynamic + 16 * i + 8)))
        .take_while(|&(tag, _)| tag != 0)
        .collect();
    let tag = |t: u64| entries.iter().find(|e| e.0 == t).map_or(0, |e| e.1);
    tag(8) / tag(9).max(1)
}

/// **A written program starts with no more work than mold's link**: no more
/// addresses for its start-up code to relocate.
#[cfg(target_os = "linux")]
#[test]
fn a_written_program_has_no_more_relocations_than_a_link() {
    if !crate::stencil::supported() {
        return;
    }
    let dir = repo("relocations");
    build(&dir, "//cmd/app", false, &[]);
    let linked = relative_entries(&executable(&dir));
    build(&dir, "//cmd/app", true, &[]);
    let written = relative_entries(&executable(&dir));
    assert!(
        (written <= linked) & (written > 0),
        "{written} relocations written, {linked} linked"
    );
}

/// **Profilers name a written program's functions**: its symbol table gives
/// `fib` an address in its code, which is what `perf` reads.
#[cfg(target_os = "linux")]
#[test]
fn a_written_program_names_its_functions() {
    if !crate::stencil::supported() {
        return;
    }
    let dir = repo("names");
    build(&dir, "//cmd/app", true, &[]);
    let listed = Command::new("nm")
        .args(["-n", "--defined-only"])
        .arg(executable(&dir))
        .output()
        .unwrap();
    assert!(listed.status.success(), "{listed:?}");
    let listed = String::from_utf8_lossy(&listed.stdout);
    let fib = listed
        .lines()
        .find(|line| line.ends_with("$fib"))
        .unwrap_or_else(|| panic!("no fib in:\n{listed}"));
    let fields: Vec<&str> = fib.split(' ').collect();
    let at = u64::from_str_radix(fields[0], 16).unwrap();
    assert!(
        (at > 0) & matches!(fields[fields.len() - 2], "t" | "T"),
        "{fib}"
    );
}

/// **`strip` takes a written program**, and the stripped one still runs: its
/// section headers are as the tools expect them.
#[cfg(target_os = "linux")]
#[test]
fn strip_takes_a_written_program() {
    if !crate::stencil::supported() {
        return;
    }
    let dir = repo("strip");
    build(&dir, "//cmd/app", true, &[]);
    let stripped = dir.join("stripped");
    let ran = crate::shared::ran_command(
        Command::new("strip")
            .arg(executable(&dir))
            .arg("-o")
            .arg(&stripped),
    );
    assert_eq!(ran.status, 0, "{}{}", ran.stdout, ran.stderr);
    assert_eq!(
        run(&stripped, &["a", "b"]).stdout,
        "direct 59 6765\n2 24\n87360\n2 a+b\n"
    );
}

/// The link processes `BURI_PROFILE` counted in a build's `report`.
#[cfg(target_os = "linux")]
fn link_processes(report: &str) -> u64 {
    report
        .lines()
        .find_map(|l| {
            l.trim_start()
                .strip_prefix("link processes")?
                .trim()
                .parse::<u64>()
                .ok()
        })
        .unwrap_or(0)
}

/// **A written build starts no linker**, and a build asking for the linker
/// does: what makes the direct link cheaper is the process it doesn't run.
#[cfg(target_os = "linux")]
#[test]
fn a_written_build_starts_no_linker() {
    if !crate::stencil::supported() {
        return;
    }
    let processes = |direct: bool| {
        let dir = repo(if direct { "no-linker" } else { "a-linker" });
        link_processes(&build_with(
            &dir,
            "//cmd/app",
            direct,
            &[],
            &[("BURI_PROFILE", "1")],
        ))
    };
    assert_eq!(processes(true), 0);
    assert!(processes(false) > 0);
}

/// A C driver that says it is for `machine` and links nothing.
#[cfg(target_os = "linux")]
fn fake_driver(path: &Path, machine: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::write(
        path,
        format!(
            "#!/bin/sh\ncase \"$*\" in\n  -dumpmachine) echo {machine} ;;\n  \
             *--version*) echo \"fake driver 1.0\" ;;\n  \
             *) echo \"fake driver: this driver links nothing\" >&2; exit 1 ;;\nesac\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// **A program a musl driver on `PATH` would link is written too**, and says
/// what the linker's link of it says: with a `cc` that can't be pointed at
/// musl, as a gcc can't, the default build needs no driver at all, so neither
/// the machine's `musl-gcc` nor a `cc` that is musl's own, as Alpine's is,
/// links it.
#[cfg(target_os = "linux")]
#[test]
fn a_program_a_musl_driver_would_link_is_written() {
    if !crate::stencil::supported() {
        return;
    }
    let script = fake_driver;
    for (name, machine) in [
        ("musl-gcc", "x86_64-linux-gnu"),
        ("alpine", "x86_64-alpine-linux-musl"),
    ] {
        let dir = repo(name);
        let tools = dir.join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        let cc = tools.join("cc");
        script(&cc, machine);
        script(&tools.join("musl-gcc"), "x86_64-linux-musl");
        let path = format!(
            "{}:{}",
            tools.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let cc = cc.display().to_string();
        let envs = [
            ("CC", cc.as_str()),
            ("PATH", path.as_str()),
            ("BURI_PROFILE", "1"),
        ];
        let arguments: [&[&str]; 2] = [&[], &["a", "b"]];
        build(&dir, "//cmd/app", false, &[]);
        let linked: Vec<_> = arguments
            .iter()
            .map(|args| run(&executable(&dir), args))
            .collect();
        let report = build_with(&dir, "//cmd/app", true, &[], &envs);
        assert_eq!(link_processes(&report), 0, "{name}: {report}");
        for (args, linked) in arguments.iter().zip(&linked) {
            let written = run(&executable(&dir), args);
            assert_eq!(
                (written.status, &written.stdout, &written.stderr),
                (linked.status, &linked.stdout, &linked.stderr),
                "{name}, arguments {args:?}"
            );
        }
        assert_eq!(linked[1].stdout, "direct 59 6765\n2 24\n87360\n2 a+b\n");
    }
}

/// The environment of a stock glibc distribution with no musl tools: a gcc
/// `cc`, which can't be pointed at musl, and no `musl-gcc` or `musl-clang` on
/// `PATH`. `dir` gets the `cc`.
#[cfg(target_os = "linux")]
pub(crate) fn gcc_alone(dir: &Path) -> Vec<(&'static str, String)> {
    let tools = dir.join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    let cc = tools.join("cc");
    fake_driver(&cc, "x86_64-linux-gnu");
    let musl = |d: &Path| {
        ["musl-gcc", "musl-clang"]
            .iter()
            .any(|n| d.join(n).exists())
    };
    let path = std::env::var("PATH").unwrap_or_default();
    let rest = std::env::split_paths(&path).filter(|d| !musl(d));
    let path = std::env::join_paths(std::iter::once(tools).chain(rest)).unwrap();
    vec![
        ("CC", cc.display().to_string()),
        ("PATH", path.to_string_lossy().into_owned()),
    ]
}

/// `buri <args>` in `dir` with `envs` and no `BURI_LINKER`.
#[cfg(target_os = "linux")]
pub(crate) fn buri(dir: &Path, args: &[&str], envs: &[(&str, String)]) -> crate::shared::Ran {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_buri"));
    cmd.current_dir(dir)
        .args(args)
        .env_remove(LLD.0)
        .envs(envs.iter().map(|(k, v)| (k, v)));
    crate::shared::ran_command(&mut cmd)
}

/// **A gcc with no musl driver builds, runs and tests what `buri` writes**:
/// a written link takes the musl this toolchain carries and starts no
/// driver, so it needs none.
#[cfg(target_os = "linux")]
#[test]
fn a_gcc_with_no_musl_driver_builds_runs_and_tests_a_written_program() {
    if !crate::stencil::supported() {
        return;
    }
    let dir = repo("gcc-alone");
    std::fs::create_dir_all(dir.join("lib/a/test")).unwrap();
    std::fs::write(
        dir.join("lib/a/BUILD.buri"),
        "library {\n  test { sources: [\"test/a.buri\"] }\n}\n",
    )
    .unwrap();
    std::fs::write(dir.join("lib/a/lib.buri"), "export fn one(): Int { 1 }\n").unwrap();
    std::fs::write(
        dir.join("lib/a/test/a.buri"),
        "from \"//lib/a\" import { one };\n\
         from \"core/testing/assert\" import * as assert;\n\n\
         test \"sums\" { assert.equal(one() + one(), 2); }\n",
    )
    .unwrap();
    let envs = gcc_alone(&dir);
    let mut profiled = envs.clone();
    profiled.push(("BURI_PROFILE", "1".to_string()));

    let built = buri(&dir, &["build", "//cmd/app"], &profiled);
    assert_eq!(built.status, 0, "{}{}", built.stdout, built.stderr);
    let report = built.stdout + &built.stderr;
    assert_eq!(link_processes(&report), 0, "{report}");
    let ran = run(&executable(&dir), &["a", "b"]);
    assert_eq!(
        (ran.status, ran.stdout.as_str()),
        (0, "direct 59 6765\n2 24\n87360\n2 a+b\n")
    );

    let ran = buri(&dir, &["run", "//cmd/app", "--", "a"], &envs);
    assert_eq!(ran.status, 0, "{}{}", ran.stdout, ran.stderr);
    assert!(
        ran.stdout.contains("direct 59 6765\n2 24\n87360\n1 a\n"),
        "{}",
        ran.stdout
    );

    let tested = buri(&dir, &["test", "--color=never", "//lib/a"], &envs);
    assert_eq!(tested.status, 0, "{}{}", tested.stdout, tested.stderr);
    assert!(tested.stdout.contains("1 passed"), "{}", tested.stdout);
}

/// **A build a C driver would have to link is still refused** with a gcc and
/// no musl driver, and says how to get one: asking for a linker, asking for
/// the machine's musl, and a program `buri` couldn't write. A release build
/// is in `llvm.rs`.
#[cfg(target_os = "linux")]
#[test]
fn a_gcc_with_no_musl_driver_refuses_a_link_it_would_have_to_drive() {
    if !crate::stencil::supported() {
        return;
    }
    let dir = repo("gcc-alone-refused");
    let envs = gcc_alone(&dir);
    let cases = [
        ("a linker", ("BURI_LINKER", "lld")),
        ("the machine's musl", ("BURI_MUSL", "system")),
        ("a fall-back", ("BURI_TEST_FALL_BACK", "1")),
    ];
    for (name, (key, value)) in cases {
        let mut envs = envs.clone();
        envs.push((key, value.to_string()));
        assert_refused(
            name,
            buri(&dir, &["build", "--color=never", "//cmd/app"], &envs),
        );
    }
}

/// Panics unless `ran` failed for want of a musl driver and said how to get one.
#[cfg(target_os = "linux")]
pub(crate) fn assert_refused(name: &str, ran: crate::shared::Ran) {
    let said = ran.stdout + &ran.stderr;
    assert_ne!(ran.status, 0, "{name}: {said}");
    assert!(
        said.contains("this toolchain cannot produce a hermetic Linux executable"),
        "{name}: {said}"
    );
    assert!(
        said.contains("install `musl-tools` (Debian/Ubuntu) for a system musl driver"),
        "{name}: {said}"
    );
}
