//! What more than one backend suite needs, and none of them owns.
//!
//! `llvm` and `stencil` compile the same programs through two pipelines and
//! assert the same things about what came out. Where the assertion is shared,
//! the machinery has to be too: two copies of an allocation probe cannot be
//! said to agree on an allocation count, and two copies of the corpus loader
//! are two chances for one backend to be reading a different repository.

// Which backends are built decides which of these are read.
#![allow(dead_code)]

use crate::hang::{Capped, CappedChild};
use buri::build::workspace::Workspace;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// A C shim linked beside the program, whose destructor reports the runtime's
/// allocation counters once `main` has returned.
///
/// `buri_rt_heap_stats` is not reachable from Buri and should not be, so an
/// assertion about *how many times a program allocated* has to be made from
/// outside it. A destructor rather than a wrapper around `main`: the emitted
/// entry point is the one `cli/runtime/lib.rs` §6 describes, and replacing it
/// would be measuring a different program.
pub const ALLOC_PROBE: &str = r#"
#include <stdio.h>
#include <stdint.h>
typedef struct { uint64_t live_blocks, live_bytes, total_blocks, total_bytes,
                          retained_bytes, decommitted_bytes,
                          arena_bytes, arena_released_bytes; } Stats;
extern void buri_rt_heap_stats(Stats *out);
__attribute__((destructor)) static void buri_probe(void) {
  Stats s; buri_rt_heap_stats(&s);
  fprintf(stderr, "blocks=%llu live=%llu\n",
          (unsigned long long)s.total_blocks, (unsigned long long)s.live_blocks);
}
"#;

/// `(total_blocks, live_blocks)` from an [`ALLOC_PROBE`]-linked run.
pub fn probed(stderr: &str) -> (u64, u64) {
    let line = stderr
        .lines()
        .find_map(|l| l.strip_prefix("blocks="))
        .unwrap_or_else(|| panic!("the probe printed nothing: {stderr:?}"));
    let (total, rest) = line.split_once(" live=").unwrap();
    (total.trim().parse().unwrap(), rest.trim().parse().unwrap())
}

/// What running one program produced.
pub struct Ran {
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Runs a linked executable and collects what it said.
///
/// **Under the heap check**, because every caller of this function runs a
/// whole Buri program to completion and that is exactly the population the
/// runtime's exit audit is a question about. A program that gave back every
/// block is unchanged by it; one that did not exits
/// [`HEAP_CHECK_STATUS`] with the runtime's own line on standard error, which
/// is a failure in whatever the caller was already asserting about the status.
pub fn ran(binary: &Path) -> Ran {
    ran_checked(binary)
}

/// The same without the check, for a caller that is deliberately measuring the
/// program the product ships rather than the program a harness runs.
pub fn ran_unchecked(binary: &Path) -> Ran {
    ran_command(&mut Command::new(binary))
}

/// [`ran`] for a command a caller has already configured.
pub fn ran_command(cmd: &mut Command) -> Ran {
    ran_as(cmd, "a build this harness doesn't name")
}

/// `source` as `//cmd/app` of a repository of its own under `tree`/`name`,
/// built by `buri build` with `flags` for this host: the binary a user's build
/// writes. The repository goes when the [`crate::sweep::Owned`] does.
pub fn buri_built(
    tree: &str,
    name: &str,
    source: &str,
    flags: &[&str],
) -> (crate::sweep::Owned, PathBuf) {
    buri_built_with(tree, name, source, flags, &[])
}

/// [`buri_built`] with `envs` set for the build.
pub fn buri_built_with(
    tree: &str,
    name: &str,
    source: &str,
    flags: &[&str],
    envs: &[(&str, &str)],
) -> (crate::sweep::Owned, PathBuf) {
    let dir = crate::sweep::owned(tree, name);
    std::fs::write(dir.join("REPO.buri"), "").unwrap();
    std::fs::create_dir_all(dir.join("cmd/app")).unwrap();
    std::fs::write(
        dir.join("cmd/app/BUILD.buri"),
        "binary {\n  outputs: [{ platform: \"native\" }]\n}\n",
    )
    .unwrap();
    std::fs::write(dir.join("cmd/app/main.buri"), source).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_buri"));
    cmd.current_dir(&dir)
        .envs(envs.iter().copied())
        .arg("build")
        .args(flags)
        .arg("//cmd/app");
    let ran = ran_command(&mut cmd);
    assert_eq!(ran.status, 0, "{}{}", ran.stdout, ran.stderr);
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
    let binary = dir.join(format!(".buri/out/native/{os}-{arch}/cmd/app/app"));
    (dir, binary)
}

/// [`ran_checked`] for a program built with `build`, a backend and profile
/// such as `stencil debug`, which a Valgrind report names.
pub fn ran_built(binary: &Path, build: &str) -> Ran {
    let mut cmd = Command::new(binary);
    heap_checked(&mut cmd);
    ran_as(&mut cmd, build)
}

/// Runs `cmd`, under Valgrind when `BURI_MEMCHECK` or `BURI_HELGRIND` asks (`valgrind.rs`).
///
/// A `buri test` runs its test processes under that tool too.
fn ran_as(cmd: &mut Command, build: &str) -> Ran {
    let mut hosted = None;
    if Path::new(cmd.get_program()) == Path::new(env!("CARGO_BIN_EXE_buri")) {
        let line: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        hosted = crate::valgrind::hosts(cmd, &format!("buri {}", line.join(" ")));
    }
    let out = crate::valgrind::output(cmd, build).unwrap_or_else(|| cmd.capped_output().unwrap());
    if let Some(name) = hosted {
        crate::valgrind::hosted_again(cmd, &name);
    }
    Ran {
        status: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).to_string(),
    }
}

// ---------------------------------------------------------------------------
// The universal heap invariant
// ---------------------------------------------------------------------------
//
// **Every program this domain runs is asked the same question on its way out:
// did it give back every block it took?** The counters have been in
// `cli/runtime/memory.rs` all along and a handful of suites read them through
// a linked C probe; what was missing is that a probe is opt-in, so the
// invariant held for the programs somebody remembered rather than for the
// corpus. `middle::rc.rs` is a whole-program analysis and its failures are
// silent, so "the programs somebody remembered" is exactly the wrong sample.
//
// The mode is the runtime's, described where it is implemented. Here it is one
// environment variable set on every child this domain spawns, and the two
// helpers that read the answer back.

/// The JavaScript engine this domain runs the reference backend under, or
/// `None`.
///
/// `BURI_JS` first, so every suite here answers the same question
/// `tests/harness/mod.rs` does and a machine that has configured one engine
/// does not silently get another. One copy, because `agreement.rs` and
/// `differential.rs` compare a native answer against *the* reference answer,
/// and two ideas of which engine that is would be two references. Fails the
/// test when there is none.
pub fn js_engine() -> String {
    let configured = std::env::var("BURI_JS").ok();
    let candidates: Vec<String> = match configured {
        Some(js) => vec![js],
        None => vec![String::from("bun"), String::from("node")],
    };
    let found = candidates.into_iter().find(|candidate| {
        Command::new(candidate)
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .capped_status()
            .is_ok_and(|s| s.success())
    });
    found.unwrap_or_else(|| {
        crate::ci::missing(
            "javascript",
            "no JavaScript engine (`bun` or `node`) on PATH",
        );
        String::new()
    })
}

/// The exit status the runtime's heap check stops a program with.
///
/// It is not 1 — an ordinary abort's — and it is not a signal, so a status of
/// exactly this means the program finished and *then* failed the invariant.
/// `cli/runtime/memory.rs`'s `BURI_RT_HEAP_CHECK_STATUS` is the other side.
pub const HEAP_CHECK_STATUS: i32 = 97;

/// The environment a Buri artifact is run under, everywhere in this domain.
///
/// `1` is the audit **and** the quarantine: freed blocks are poisoned and held
/// rather than recycled, and a reference operation that reaches one stops the
/// process. The quarantine is what makes an *over*-decrement deterministic —
/// without it a released block is recycled and the symptom is a wrong answer
/// somewhere else, on the runs where the recycling happened to matter.
pub fn heap_checked(cmd: &mut Command) -> &mut Command {
    cmd.env("BURI_RT_HEAP_CHECK", "1")
}

/// Run a linked executable under the heap check.
pub fn ran_checked(binary: &Path) -> Ran {
    let mut cmd = Command::new(binary);
    heap_checked(&mut cmd);
    ran_command(&mut cmd)
}

/// What the heap check said about a run, if it said anything.
///
/// The whole line, so that a caller reporting a failure reports the number of
/// blocks and the reason rather than "it exited 97". Taken as the status and
/// the stream rather than as a `Ran`, because every suite here has its own
/// idea of what a run is and none of them should have to convert.
pub fn heap_check_failure(status: i32, stderr: &str) -> Option<&str> {
    if status != HEAP_CHECK_STATUS {
        return None;
    }
    Some(
        stderr
            .lines()
            .find(|l| l.starts_with("buri heap check:"))
            .unwrap_or(
                "the program exited with the heap-check status and said nothing, which is a \
         harness bug rather than a program's",
            ),
    )
}

/// How many blocks a run leaked, where the failure was a leak.
///
/// `None` for a clean run and for a *use after free*, which is the other thing
/// the check reports and is not a number.
pub fn leaked_blocks(status: i32, stderr: &str) -> Option<u64> {
    let line = heap_check_failure(status, stderr)?;
    let rest = line.strip_prefix("buri heap check: leak: ")?;
    let (blocks, _) = rest.split_once(" block(s)")?;
    blocks.trim().parse().ok()
}

// ---------------------------------------------------------------------------
// The product's link line
// ---------------------------------------------------------------------------
//
// **A harness that links more permissively than the product is a harness that
// cannot see the product's bugs**, and one that links *differently* from it
// measures a toolchain nobody ships. `harness/product_link.rs` says the same
// sentence, and this is the pair of functions that carries its answer into a
// `Command`.
//
// Every suite in this binary used to spell the flags out again — `-dead_strip`
// on macOS, `-Wl,--gc-sections -lpthread -ldl -lm` on Linux — and the Linux
// half of that spelling stopped being true the day the Linux artifact became a
// static-PIE musl one: musl folds pthread, dl and m into `libc.a` and ships no
// `libpthread.a` stub, so the old line is now `cannot find -lpthread` against
// the sysroot the product links with. There is nothing to keep in sync here
// any more; there is one call.

/// The driver `build/link.rs` would spawn, in the directory its arguments are
/// relative to.
///
/// **Both halves matter.** The driver, because the `musl-clang` tier answers
/// "which libc" with the *program*: a harness that kept spawning `$CC` there
/// would link glibc while the product linked musl. The directory, because the
/// arguments name `musl/lib` relatively — that is the product's own
/// reproducibility discipline, and a link run somewhere else would not find the
/// staged sysroot at all.
///
/// Every other path a harness passes — the objects, the archive, `-o` — is
/// absolute, which is what lets one staging directory serve every link in the
/// process instead of one per program. That is not a micro-optimisation: the
/// sysroot is eleven files and about 6.6 MB, and the corpus census links
/// thirty-six programs while the fuzzer links as many as its budget buys.
pub fn product_cc() -> Command {
    let mut cmd = Command::new(
        crate::product_link::driver()
            .unwrap_or_else(|| PathBuf::from(std::env::var("CC").unwrap_or_else(|_| "cc".into()))),
    );
    cmd.current_dir(&staged().0);
    cmd
}

/// The `--target=` a *compile* needs to agree with the link below it.
///
/// `product_link::compile_args` is the answer and this is the memo
/// for it: the two `-c` probe compiles in this binary would otherwise be
/// compiled for the driver's default target — glibc on a Debian host — and
/// linked against the baked musl sysroot. Empty everywhere except the baked
/// tier, where it is one flag; the reasoning for that scoping is over there,
/// beside the link flags it has to agree with.
pub fn product_compile_args() -> &'static [String] {
    static ARGS: OnceLock<Vec<String>> = OnceLock::new();
    ARGS.get_or_init(crate::product_link::compile_args)
}

/// The arguments the product passes **after** the objects and the archive.
///
/// Order is part of the claim: `-lunwind` resolves against what precedes it,
/// so a harness that put these first would be linking a different command
/// line. Empty on a host that cannot link at all — no `cc`, or the hermetic
/// refusal — which is not permissiveness, because the link that follows is
/// about to fail for that same reason.
pub fn product_link_args() -> &'static [String] {
    &staged().1
}

/// The staging directory and the arguments for it, once per process.
///
/// Named for the process like every other tree in here, and swept by the next
/// run for the reason `harness/sweep.rs` gives: 6.6 MB that nothing deletes is
/// a disk in two heavy sessions.
fn staged() -> &'static (PathBuf, Vec<String>, Vec<String>) {
    static STAGED: OnceLock<(PathBuf, Vec<String>, Vec<String>)> = OnceLock::new();
    STAGED.get_or_init(|| {
        crate::sweep::once();
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("native-link-flags-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let args = crate::product_link::args(&dir);
        let keeping = crate::product_link::args_keeping_symbols(&dir);
        crate::sweep::kept::stage_runtime_archive(&dir);
        (dir, args, keeping)
    })
}

/// Links `objects` and the runtime archive into `binary` with the product's
/// own command line, for a test that needs a program to run and isn't asking
/// about the link.
///
/// It's `product_link::run`, so the linker runs directly with the
/// line the driver printed once, without starting the `cc` wrapper and `clang`
/// for every program. A test about what the link itself does uses
/// [`driver_link`].
pub fn link_program(objects: &[PathBuf], binary: &Path) -> std::process::Output {
    linked_one();
    crate::product_link::run(&staged().0, objects, binary)
        .unwrap_or_else(|e| panic!("cannot link {}: {e}", binary.display()))
}

/// Whether a debug stencil program loads into the test host rather than
/// linking an executable of its own.
pub const LOADED: bool = cfg!(all(target_os = "macos", target_arch = "aarch64"));

thread_local! {
    static LINKED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn linked_one() {
    LINKED.with(|n| n.set(n.get() + 1));
}

/// How many executables this thread has linked. Each is a new file, which
/// macOS checks before its first start.
pub fn new_executables() -> u64 {
    LINKED.with(std::cell::Cell::get)
}

/// Puts the debug stencil program `objects` make at `binary`, for a test that
/// needs it to run and isn't asking how it is linked.
///
/// Where [`LOADED`], `objects` are linked into an image the test host maps,
/// at `<binary>.image`, and `binary` is a symbolic link to the host, which
/// finds the image beside the name it was started by. It is still one process
/// per program, with the program's output, exit status and signals. Elsewhere
/// it's [`link_program`], kept by its bytes (`harness/kept.rs`).
pub fn place_program(objects: &[PathBuf], binary: &Path) -> std::process::Output {
    use std::os::unix::process::ExitStatusExt as _;
    if LOADED {
        let host = test_host();
        let bytes: Vec<Vec<u8>> = objects.iter().map(|o| std::fs::read(o).unwrap()).collect();
        let units: Vec<&[u8]> = bytes.iter().map(Vec::as_slice).collect();
        let image =
            buri::build::image::link(&units, &host.symbols, &host.key).unwrap_or_else(|why| {
                panic!(
                    "{} doesn't load into the test host: {why}",
                    binary.display()
                )
            });
        std::fs::write(binary.with_extension("image"), image).unwrap();
        let _ = std::fs::remove_file(binary);
        std::os::unix::fs::symlink(&host.path, binary).unwrap();
        let status = std::process::ExitStatus::from_raw(0);
        return std::process::Output {
            status,
            stdout: Vec::new(),
            stderr: Vec::new(),
        };
    }
    let out = link_program(objects, binary);
    crate::sweep::kept::settle(binary);
    out
}

/// The test host, in the harness's kept home, so it is the file every run
/// starts and macOS checks it once.
fn test_host() -> &'static buri::build::test_host::Host {
    static HOST: OnceLock<buri::build::test_host::Host> = OnceLock::new();
    HOST.get_or_init(|| {
        use buri::build::link;
        let target = buri::compiler::backend::Target {
            platform: link::host_platform().expect("a macOS host"),
            arch: link::host_arch(),
        };
        let linker = link::select(target, buri::compiler::backend::Profile::Debug)
            .unwrap_or_else(|r| panic!("no linker for the test host: {}", r.message));
        buri::build::test_host::in_home(crate::sweep::kept::shared_cross_home(), &linker)
            .unwrap_or_else(|why| panic!("the test host can't be had: {why}"))
    })
}

/// [`link_program`] through the driver, as `cc -o <binary> <objects>
/// <archive> <product_link_args>`, for a test about what the link does.
pub fn driver_link(objects: &[PathBuf], binary: &Path) -> std::process::Output {
    driver_link_with(objects, binary, product_link_args())
}

/// [`driver_link`] keeping local symbols, as `BURI_KEEP_SYMBOLS=1` does, for
/// a test that reads the program's symbol table.
pub fn driver_link_keeping_symbols(objects: &[PathBuf], binary: &Path) -> std::process::Output {
    driver_link_with(objects, binary, &staged().2)
}

fn driver_link_with(objects: &[PathBuf], binary: &Path, args: &[String]) -> std::process::Output {
    linked_one();
    let mut cc = product_cc();
    cc.arg("-o").arg(binary);
    for o in objects {
        cc.arg(o);
    }
    cc.arg(runtime_archive());
    cc.args(args);
    cc.capped_output().unwrap()
}

/// Whether `bytes` spell a runtime symbol (`buri_rt_*`).
pub fn names_the_runtime(bytes: &[u8]) -> bool {
    let prefix = buri::compiler::backend::runtime_native::SYMBOL_PREFIX.as_bytes();
    bytes.windows(prefix.len()).any(|w| w == prefix)
}

/// The runtime archive, written once and shared by every run.
///
/// One copy per process was one per *test* under nextest, about 3 GB left
/// behind by a full run. Its path is the same in every run so that a program
/// links to the same bytes every time (`harness/kept.rs`).
pub fn runtime_archive() -> &'static Path {
    static WRITTEN: OnceLock<PathBuf> = OnceLock::new();
    WRITTEN.get_or_init(|| {
        crate::sweep::once();
        crate::sweep::kept::runtime_archive()
    })
}

// ---------------------------------------------------------------------------
// A Buri server, and a client that is not one
// ---------------------------------------------------------------------------
//
// `effect Listen`'s acceptor is `cli/runtime/net.rs` and reaching it needs a
// *client*, which no Buri program can be on a native backend yet:
// `host.HostNetwork.fetch` has a body in the archive and no row in either runtime
// table, because `NetError` carries a payload on two of its variants and
// `lib.rs` §2.1's `Result` shape restricts the variant a discriminant names to
// carrying none. So the client here is Rust, on the far side of a loopback
// socket — which is `runtime.rs::the_network_effect_fetches` with the two ends
// swapped, and holds to the same rule: **every wait is bounded, and the thread
// is joined**, so a server that never comes up is a failing assertion rather
// than a suite that runs until CI kills it.
//
// The port is the server's own choice. A program binding `port: 0` is handed
// one by the operating system and writes it to a file, and the client polls for
// that file — rather than the test picking a port and hoping, which is a race
// between the pick and the bind that this arrangement does not have.

/// How long the client waits for the server to publish its port, and how long
/// any one step of the exchange may take. Ten times as long under Valgrind,
/// which runs a program tens of times slower.
pub fn server_deadline() -> std::time::Duration {
    std::time::Duration::from_secs(if crate::valgrind::asked() { 200 } else { 20 })
}

/// `source` with its server's twenty-second `idleTimeout` as long as
/// [`server_deadline`]: ten times as long under Valgrind, where a client the
/// harness starts can take longer than twenty seconds to send its request, and
/// the server then closes its listener under it.
pub fn patient_idle(source: String) -> String {
    let idle = format!("time.milliseconds({})", server_deadline().as_millis());
    source.replace("time.milliseconds(20000)", &idle)
}

/// A loopback port nothing listens on and nothing else can take, held for as
/// long as this value lives. `cli/runtime/lib.rs`'s `RefusedPort` is the same
/// thing for the runtime's own tests.
///
/// The port is the source port of a loopback connection this holds open. The
/// kernel refuses a dial to it, because nothing listens there, and won't hand
/// it to another bind, because the connection uses it. A port bound and
/// dropped was free for any concurrent test's server to take before the dial,
/// and on CI one did: `https://` got a reset instead of `Refused`.
pub struct RefusedPort {
    pub port: u16,
    _held: (
        std::net::TcpListener,
        std::net::TcpStream,
        std::net::TcpStream,
    ),
}

impl RefusedPort {
    pub fn hold() -> RefusedPort {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("a loopback listener");
        let client = std::net::TcpStream::connect(listener.local_addr().expect("its address"))
            .expect("a loopback connection");
        let (server, _) = listener.accept().expect("the connection accepted");
        let port = client
            .local_addr()
            .expect("the connection's source port")
            .port();
        RefusedPort {
            port,
            _held: (listener, client, server),
        }
    }
}

/// Start a server binary, and return once macOS has let it run.
///
/// macOS holds every never-seen executable inside `exec` until `syspolicyd`
/// has assessed it. Under load that queue reaches tens of seconds, and a
/// server deadline that started at `spawn` spent itself before `main` ran.
/// A child that has spent no user time has run none of its own code, so the
/// wait ends at the first user time, or when the child exits. It has no
/// deadline, for the same reason `Command::output` has none: the time belongs
/// to the operating system and not to the program under test.
pub fn spawned(binary: &Path) -> std::process::Child {
    started(
        program(binary, "a server")
            .env("BURI_RT_HEAP_CHECK", "1")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped()),
    )
}

/// `binary` as a command, under Valgrind when `BURI_MEMCHECK` or
/// `BURI_HELGRIND` asks. `build` names it in the report, such as `stencil debug`.
pub fn program(binary: &Path, build: &str) -> Command {
    crate::valgrind::command(binary, build).unwrap_or_else(|| Command::new(binary))
}

/// [`spawned`] for a command a caller has already configured.
pub fn started(command: &mut Command) -> std::process::Child {
    let mut child = command
        .spawn()
        .unwrap_or_else(|e| panic!("cannot start {:?}: {e}", command.get_program()));
    crate::valgrind::started(child.id(), command);
    while !has_run(&child) && matches!(child.try_wait(), Ok(None)) {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    child
}

/// Have macOS assess `binary` now, before a row starts a clock that its first
/// launch would otherwise count against: a peer's accept deadline, or a
/// server's idle timeout. The copy is stopped the moment it runs, and the
/// assessment is cached for the launches that follow.
pub fn admitted(binary: &Path) {
    let mut child = started(
        Command::new(binary)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null()),
    );
    let _ = child.kill();
    let _ = child.capped_wait();
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    /// `<libproc.h>`: fills the `rusage_info_v<flavor>` for `pid`, which is a
    /// 16-byte UUID and then `u64` counters.
    fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut u64) -> i32;
}

#[cfg(target_os = "macos")]
fn has_run(child: &std::process::Child) -> bool {
    // `struct rusage_info_v0` from `<sys/resource.h>`, 96 bytes; only the user
    // time, right after the UUID, is read.
    let Ok(pid) = i32::try_from(child.id()) else {
        return true;
    };
    let mut usage = [0u64; 12];
    // SAFETY: flavor 0 is `RUSAGE_INFO_V0`, which fills exactly 96 bytes.
    let asked = unsafe { proc_pid_rusage(pid, 0, usage.as_mut_ptr()) };
    // A failed ask is treated as running, so a broken probe never hangs a test.
    asked != 0 || usage[2] > 0
}

#[cfg(not(target_os = "macos"))]
fn has_run(_child: &std::process::Child) -> bool {
    true
}

/// A Buri program that binds one port, publishes it on standard output,
/// answers one request and stops.
///
/// `requestLimit: 1` is what makes the server *finish*: the listener says
/// `.Closed` once the answer is written, `run` turns that into an `.Ok`, and
/// the process falls off the end of `main` — which is the shape `effect Listen`
/// promises, and the thing a test could not assert if a server could only ever
/// be killed.
///
/// **The port line reaches the test while the server is still running**, which
/// is the runtime's promise and not this fixture's trick: standard output is
/// buffered, and `cli/runtime/host.rs`'s `about_to_block` empties that buffer
/// before the program waits — here, before the `listenAccept` under `run`.
/// Until buri-lang/buri#66 it did not, and this fixture padded the line with
/// eight kilobytes of `x` to force the buffer through. The padding is gone, so
/// this row reads a line only that flush could have delivered.
///
/// The alternative, letting the *test* pick a port and compiling it in, was
/// rejected: seconds pass between the pick and the bind, and a port taken in
/// between is a flake rather than a failure.
pub fn one_shot_server() -> String {
    patient_idle({
        String::from(
            r#"from "platform/effect" import { Allocator, Listen, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/net/http" import * as http;
from "core/net/server" import * as server;
from "core/time" import * as time;

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context {
    Allocator: host.alloc,
    Listen: host.listen,
    Stdout: host.stdout,
    Tasks: host.tasks,
  };
  let plan = server.Server {
    port: 0,
    onRequest: fn(c, request) => http.text(c, request.path()),
    requestLimit: .Some(1),
    idleTimeout: .Some(time.milliseconds(20000)),
  };
  match (server.bind(ctx, plan)) {
    .Err(e) => .Err(server.errorText(e)),
    .Ok(listener) => {
      let _ = io.println(ctx, "port ${listener.port}").ignore();
      match (server.run(ctx, listener, plan)) {
        .Err(e) => .Err(server.errorText(e)),
        .Ok(_ok) => {
          let _ = io.println(ctx, "served").ignore();
          .Ok(())
        },
      }
    },
  }
}
"#,
        )
    })
}

/// A server that answers `requests` requests. With a `gate`, each handler
/// first dials that URL and waits for its answer, which a [`Gate`] withholds
/// until enough handlers are waiting on it at once.
///
/// How many handlers there are is not a parameter, because it is not a knob:
/// the acceptor answers with `net.rs`'s `MAX_HANDLERS` on `Listener.handlers`
/// and `run` fans out to it.
///
/// The idle deadline is three times [`server_deadline`], so it stretches under
/// Valgrind like every other test server's. A fixed sixty seconds ran out
/// there on a loaded runner with the clients' requests still being framed.
pub fn concurrent_server(requests: usize, gate: Option<&str>) -> String {
    let wait = gate.map_or(String::new(), |url| {
        format!("let _gate = http.get(c, \"{url}\");\n      ")
    });
    let idle = 3 * server_deadline().as_millis();
    format!(
        r#"from "platform/effect" import {{ Allocator, Clock, Listen, Network, Stdout, Tasks }};
from "native" import {{ NativeHost }};
from "core/io" import * as io;
from "core/net/http" import * as http;
from "core/net/server" import * as server;
from "core/time" import * as time;

export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = context {{
    Allocator: host.alloc,
    Clock: host.clock,
    Listen: host.listen,
    Network: host.net,
    Stdout: host.stdout,
    Tasks: host.tasks,
  }};
  let plan = server.Server {{
    port: 0,
    onRequest: fn(c, request) => {{
      {wait}http.text(c, request.path())
    }},
    requestLimit: .Some({requests}),
    idleTimeout: .Some(time.milliseconds({idle})),
  }};
  match (server.bind(ctx, plan)) {{
    .Err(e) => .Err(server.errorText(e)),
    .Ok(listener) => {{
      let _ = io.println(ctx, "port ${{listener.port}}").ignore();
      match (server.run(ctx, listener, plan)) {{
        .Err(e) => .Err(server.errorText(e)),
        .Ok(_ok) => {{
          let _ = io.println(ctx, "served").ignore();
          .Ok(())
        }},
      }}
    }},
  }}
}}
"#
    )
}

/// A barrier for a server's handlers: an HTTP endpoint that holds every
/// request until `width` are held at once, then answers them all.
///
/// Handlers that overlap meet here and go on. Handlers run one at a time
/// never meet: the first waits alone until [`server_deadline`] passes with
/// nobody joining it, is answered 503, and the gate closes. So the verdict is
/// a count, not a time, and the deadline only bounds the failing run.
///
/// The deadline is how long the gate waits for the *next* handler, not for
/// all of them. A gate opens before its server is built and started, and the
/// handlers arrive as the server's pool grows, so under Valgrind on a loaded
/// runner a fixed total ran out with fifty handlers on their way
/// (buri-lang/buri#307). Until the first arrives the gate waits for [`met`],
/// which is asked once the server has finished.
///
/// [`met`]: Gate::met
pub struct Gate {
    pub url: String,
    held: std::thread::JoinHandle<usize>,
    /// The dials the caller said were made, or [`NOT_ASKED`].
    dials: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// How many times the gate found its accept queue empty after being asked.
    idle: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// How many held handlers the gate has seen hang up.
    hung_up: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

const NOT_ASKED: usize = usize::MAX;

impl Gate {
    pub fn open(width: usize) -> Gate {
        Gate::patient(width, server_deadline())
    }

    /// A gate that turns its handlers away once `patience` passes without a
    /// new one.
    pub fn patient(width: usize, patience: std::time::Duration) -> Gate {
        use std::io::Write;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("a port for the gate");
        let url = format!(
            "http://127.0.0.1:{}/gate",
            listener.local_addr().unwrap().port()
        );
        listener.set_nonblocking(true).unwrap();
        let dials = std::sync::Arc::new(AtomicUsize::new(NOT_ASKED));
        let idle = std::sync::Arc::new(AtomicUsize::new(0));
        let hung_up = std::sync::Arc::new(AtomicUsize::new(0));
        let (asked, polled, gone) = (dials.clone(), idle.clone(), hung_up.clone());
        let held = std::thread::spawn(move || {
            let mut held: Vec<std::net::TcpStream> = Vec::new();
            let mut accepted = 0usize;
            let mut last: Option<std::time::Instant> = None;
            let mut asked_at: Option<std::time::Instant> = None;
            while held.len() < width {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        accepted += 1;
                        stream.set_nonblocking(false).unwrap();
                        stream.set_read_timeout(Some(server_deadline())).unwrap();
                        // The request's head, so the answer comes after it.
                        let mut head = Vec::new();
                        let mut byte = [0u8; 1];
                        while !head.ends_with(b"\r\n\r\n")
                            && matches!(read_on(&mut stream, &mut byte), Ok(1))
                        {
                            head.extend_from_slice(&byte);
                        }
                        held.push(stream);
                        last = Some(std::time::Instant::now());
                    }
                    // Nothing is queued to be accepted, so this is where the
                    // gate may give up.
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        let before = held.len();
                        held.retain(still_open);
                        gone.fetch_add(before - held.len(), Ordering::Release);
                        let said = asked.load(Ordering::Acquire);
                        if said != NOT_ASKED {
                            // Every dial has completed, so the count is
                            // settled once each has been accepted. The
                            // deadline only bounds a dial that never came.
                            polled.fetch_add(1, Ordering::Release);
                            if accepted >= said
                                || asked_at
                                    .get_or_insert_with(std::time::Instant::now)
                                    .elapsed()
                                    >= server_deadline()
                            {
                                break;
                            }
                        } else if last.is_some_and(|at| at.elapsed() >= patience) {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                    Err(e) => panic!("the gate could not accept: {e}"),
                }
            }
            // A handler that hung up while it waited is no longer in flight.
            held.retain(still_open);
            let met = held.len();
            let status = if met == width {
                "200 OK"
            } else {
                "503 Service Unavailable"
            };
            for mut stream in held {
                let _ = stream.write_all(
                    format!("HTTP/1.1 {status}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                        .as_bytes(),
                );
            }
            met
        });
        Gate {
            url,
            held,
            dials,
            idle,
            hung_up,
        }
    }

    /// How many requests the gate held at once, given that `dials` handlers
    /// dialled it. It waits until it has accepted that many, so a connection
    /// the kernel has yet to queue is still counted, and one that hung up is
    /// accepted and then not counted.
    pub fn met(self, dials: usize) -> usize {
        self.dials
            .store(dials, std::sync::atomic::Ordering::Release);
        self.held.join().expect("the gate finished")
    }
}

/// Whether the peer of `stream` still has it open: a peek that finds the end
/// of the stream, or an error, says it hung up.
fn still_open(stream: &std::net::TcpStream) -> bool {
    stream.set_nonblocking(true).unwrap();
    let open = match stream.peek(&mut [0u8; 1]) {
        Ok(read) => read > 0,
        Err(e) => e.kind() == std::io::ErrorKind::WouldBlock,
    };
    stream.set_nonblocking(false).unwrap();
    open
}

#[cfg(test)]
mod gate_tests {
    use super::Gate;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::Duration;

    const PATIENCE: Duration = Duration::from_secs(1);
    const IDLE_POLLS: usize = 1;

    /// A handler that has dialled the gate and sent its request's head.
    fn dialled(gate: &Gate) -> TcpStream {
        dialled_at(&gate.url)
    }

    fn dialled_at(url: &str) -> TcpStream {
        let port: u16 = url
            .trim_start_matches("http://127.0.0.1:")
            .trim_end_matches("/gate")
            .parse()
            .unwrap();
        let mut socket = TcpStream::connect(("127.0.0.1", port)).expect("the gate is open");
        socket
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        socket
            .write_all(b"GET /gate HTTP/1.1\r\nhost: 127.0.0.1\r\n\r\n")
            .unwrap();
        socket
    }

    /// What the gate answered a handler.
    fn answer(mut socket: TcpStream) -> String {
        let mut back = String::new();
        let _ = socket.read_to_string(&mut back);
        back
    }

    /// **A gate's patience starts with the handlers, not with the gate.** The
    /// server is built and started after the gate opens, which under Valgrind
    /// on a loaded runner took most of the old fixed budget, so handlers that
    /// were all in flight together were counted as three (buri-lang/buri#307).
    /// Here the first handler arrives after two patiences, and the rest just
    /// after it.
    #[test]
    fn handlers_that_keep_arriving_meet_however_late_the_first_one_is() {
        const WIDTH: usize = 4;
        let gate = Gate::patient(WIDTH, PATIENCE);
        std::thread::sleep(PATIENCE * 2);
        let handlers: Vec<TcpStream> = (0..WIDTH).map(|_| dialled(&gate)).collect();
        let met = gate.met(WIDTH);
        let answers: Vec<String> = handlers.into_iter().map(answer).collect();
        assert_eq!(met, WIDTH, "answers: {answers:?}");
        assert!(
            answers.iter().all(|a| a.starts_with("HTTP/1.1 200 ")),
            "{answers:?}"
        );
    }

    /// **The total is unbounded, but no progress is not.** A handler that
    /// waits alone is turned away once a patience passes with nobody joining
    /// it, which is what a server answering one request at a time produces.
    #[test]
    fn a_handler_waiting_alone_is_turned_away() {
        let gate = Gate::patient(2, PATIENCE);
        let alone = dialled(&gate);
        let met = gate.met(1);
        let answer = answer(alone);
        assert_eq!(met, 1);
        assert!(answer.starts_with("HTTP/1.1 503 "), "{answer}");
    }

    /// **A handler that hung up is no longer in flight**, so it isn't counted
    /// beside the one that arrived after it.
    #[test]
    fn a_handler_that_hung_up_is_not_counted() {
        // Two arrivals fill the gate, so its patience never comes into it.
        let gate = Gate::patient(2, Duration::from_secs(600));
        let hung_up = gate.hung_up.clone();
        drop(dialled(&gate));
        // The late one dials only once the gate has seen the hang-up, however
        // long the kernel takes to deliver it. Bounded, so a gate that never
        // sees it shows as a count of two.
        let until = std::time::Instant::now() + Duration::from_secs(20);
        while hung_up.load(std::sync::atomic::Ordering::Acquire) < 1
            && std::time::Instant::now() < until
        {
            std::thread::yield_now();
        }
        let late = dialled(&gate);
        let met = gate.met(2);
        let answer = answer(late);
        assert_eq!(met, 1);
        assert!(answer.starts_with("HTTP/1.1 503 "), "{answer}");
    }

    /// **A gate nobody dials doesn't hold up the test.** Its count is asked
    /// for after the server has finished, so nothing will arrive any more.
    #[test]
    fn a_gate_nobody_dialed_counts_none_at_once() {
        let started = std::time::Instant::now();
        let gate = Gate::patient(2, Duration::from_secs(600));
        assert_eq!(gate.met(0), 0);
        assert!(started.elapsed() < Duration::from_secs(60));
    }

    /// **A handler that is still arriving when the count is asked for is
    /// counted.** A connection the client has completed can reach the gate's
    /// accept queue a moment later on a loaded machine (buri-lang/buri#309: a
    /// gate that was dialled twice counted none). The count is asked for with
    /// the number of dials, so the gate waits for them rather than guessing
    /// how long the kernel takes. Here the dial is made only once the gate,
    /// already asked, has found its accept queue empty.
    #[test]
    fn a_handler_arriving_after_the_count_is_asked_is_counted() {
        let gate = Gate::patient(1, Duration::from_secs(600));
        let (url, idle) = (gate.url.clone(), gate.idle.clone());
        let dialler = std::thread::spawn(move || {
            // Bounded, so a gate that gave up shows as a refused dial.
            let until = std::time::Instant::now() + Duration::from_secs(20);
            while idle.load(std::sync::atomic::Ordering::Acquire) < IDLE_POLLS
                && std::time::Instant::now() < until
            {
                std::thread::yield_now();
            }
            dialled_at(&url)
        });
        let met = gate.met(1);
        let answer = answer(dialler.join().unwrap());
        assert_eq!(met, 1);
        assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");
    }
}

/// Run a server binary, take the port off its first line of output, make one
/// HTTP/1.1 request, and answer `(what the program said, what came back)`.
///
/// The server's `main` does not return until it has answered, so the two halves
/// have to overlap: the child's output is read on a thread of its own while
/// this one talks to it.
///
/// **Every wait is bounded and every thread is joined**, which is the rule
/// `cli/tests/native/runtime.rs` states about its own mirror of this: a test
/// that could wait forever for a server is a suite that runs until CI kills it,
/// and the failure that produced this rule took a CI job with it.
pub fn served(binary: &Path, target: &str) -> (Ran, String) {
    use std::io::{BufRead, Read, Write};
    let mut child = spawned(binary);
    let stdout = child.stdout.take().expect("a piped stdout");
    let (announced, listening) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut reader = std::io::BufReader::new(stdout);
        let mut first = String::new();
        let _ = reader.read_line(&mut first);
        let port = first
            .split_whitespace()
            .nth(1)
            .and_then(|p| p.parse::<u16>().ok())
            .filter(|p| *p > 0);
        let _ = announced.send(port);
        let mut rest = String::new();
        let _ = reader.read_to_string(&mut rest);
        (first, rest)
    });

    let port = listening
        .recv_timeout(server_deadline())
        .unwrap_or_else(|e| {
            panic!(
                "the server announced no port within {:?}: {e}",
                server_deadline()
            )
        })
        .expect("the server's first line did not carry a port");

    // The port is announced before `listenAccept` is entered, so the first
    // connect can lose the race with the `listen(2)` backlog on a loaded
    // machine. Retrying until the same deadline is what makes that a slow test
    // rather than a flaky one.
    let until = std::time::Instant::now() + server_deadline();
    let mut socket = loop {
        match std::net::TcpStream::connect(("127.0.0.1", port)) {
            Ok(socket) => break socket,
            Err(e) => {
                assert!(
                    std::time::Instant::now() < until,
                    "could not reach the server on 127.0.0.1:{port}: {e}"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    };
    socket.set_read_timeout(Some(server_deadline())).unwrap();
    socket.set_write_timeout(Some(server_deadline())).unwrap();
    socket
        .write_all(format!("GET {target} HTTP/1.1\r\nhost: 127.0.0.1\r\n\r\n").as_bytes())
        .unwrap();
    socket.flush().unwrap();
    let mut reply = Vec::new();
    let _ = socket.read_to_end(&mut reply);

    let status = child.capped_wait().expect("the server exited");
    let (first, rest) = reader.join().expect("the reader thread finished");
    let mut stderr = String::new();
    if let Some(mut err) = child.stderr.take() {
        let _ = err.read_to_string(&mut stderr);
    }
    let ran = Ran {
        status: status.code().unwrap_or(-1),
        // The first line is the port line, kept to the two words it is.
        stdout: format!(
            "{}\n{rest}",
            first
                .split_whitespace()
                .take(2)
                .collect::<Vec<_>>()
                .join(" ")
        ),
        stderr,
    };
    (ran, String::from_utf8_lossy(&reply).to_string())
}

/// Run a server binary and make `requests` requests **at the same time**, one
/// thread each, and answer what each client got back.
///
/// The shape is `served`'s, with the one difference that matters: the clients
/// all connect before any of them is answered.
///
/// **Every wait is bounded and every thread is joined**, for the reason
/// `served` states: a test that could wait forever for a server is a suite that
/// runs until CI kills it.
pub fn served_many(binary: &Path, requests: usize) -> (Ran, Vec<String>) {
    use std::io::{BufRead, Read, Write};
    let mut child = spawned(binary);
    let stdout = child.stdout.take().expect("a piped stdout");
    let (announced, listening) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut reader = std::io::BufReader::new(stdout);
        let mut first = String::new();
        let _ = reader.read_line(&mut first);
        let port = first
            .split_whitespace()
            .nth(1)
            .and_then(|p| p.parse::<u16>().ok())
            .filter(|p| *p > 0);
        let _ = announced.send(port);
        let mut rest = String::new();
        let _ = reader.read_to_string(&mut rest);
        (first, rest)
    });

    let port = listening
        .recv_timeout(server_deadline())
        .unwrap_or_else(|e| {
            panic!(
                "the server announced no port within {:?}: {e}",
                server_deadline()
            )
        })
        .expect("the server's first line did not carry a port");

    let clients: Vec<_> = (0..requests)
        .map(|i| {
            std::thread::spawn(move || {
                // The same retry `served` uses and for the same reason: the
                // port is announced before the first accept, so a connect can
                // lose the race with the backlog on a loaded machine.
                let until = std::time::Instant::now() + server_deadline();
                let mut socket = loop {
                    match std::net::TcpStream::connect(("127.0.0.1", port)) {
                        Ok(socket) => break socket,
                        Err(e) => {
                            assert!(
                                std::time::Instant::now() < until,
                                "could not reach the server on 127.0.0.1:{port}: {e}"
                            );
                            std::thread::sleep(std::time::Duration::from_millis(10));
                        }
                    }
                };
                socket.set_read_timeout(Some(server_deadline())).unwrap();
                socket.set_write_timeout(Some(server_deadline())).unwrap();
                socket
                    .write_all(format!("GET /r{i} HTTP/1.1\r\nhost: 127.0.0.1\r\n\r\n").as_bytes())
                    .unwrap();
                socket.flush().unwrap();
                let mut reply = Vec::new();
                let _ = socket.read_to_end(&mut reply);
                String::from_utf8_lossy(&reply).to_string()
            })
        })
        .collect();
    let replies: Vec<String> = clients
        .into_iter()
        .map(|c| c.join().expect("a client finished"))
        .collect();

    let status = child.capped_wait().expect("the server exited");
    let (first, rest) = reader.join().expect("the reader thread finished");
    let mut stderr = String::new();
    if let Some(mut err) = child.stderr.take() {
        let _ = err.read_to_string(&mut stderr);
    }
    let ran = Ran {
        status: status.code().unwrap_or(-1),
        stdout: format!(
            "{}\n{rest}",
            first
                .split_whitespace()
                .take(2)
                .collect::<Vec<_>>()
                .join(" ")
        ),
        stderr,
    };
    (ran, replies)
}

/// Every client got its own path back, and nobody got somebody else's.
///
/// **This is the ordering-independence claim.** The replies come back in
/// whatever order the handlers finished, so what is asserted is the pairing and
/// not the sequence: request `i` went out on connection `i` and `/ri` came back
/// on it. A server that crossed two answers over would fail here whatever the
/// timing said.
pub fn each_answered_its_own(replies: &[String]) {
    for (i, reply) in replies.iter().enumerate() {
        assert!(
            reply.starts_with("HTTP/1.1 200 OK\r\n"),
            "client {i} was not answered 200:\n{reply}"
        );
        assert!(
            reply.ends_with(&format!("\r\n\r\n/r{i}")),
            "client {i} was answered somebody else's request:\n{reply}"
        );
    }
}

/// The three things every backend's server row asserts about the answer.
pub fn served_the_path(reply: &str, path: &str) {
    assert!(
        reply.starts_with("HTTP/1.1 200 OK\r\n"),
        "the server did not answer 200:\n{reply}"
    );
    assert!(
        reply.contains("content-type: text/plain; charset=utf-8\r\n"),
        "`http.text`'s content type did not survive the wire:\n{reply}"
    );
    assert!(
        reply.ends_with(&format!("\r\n\r\n{path}")),
        "the handler was handed the wrong path:\n{reply}"
    );
}

// ---------------------------------------------------------------------------
// Graceful shutdown
// ---------------------------------------------------------------------------

/// `SIGTERM`, which is what a supervisor sends. Fifteen on both platforms this
/// suite runs on; `cli/runtime/net.rs`'s `shutdown` module is where the same
/// two numbers are written on the other side of the C ABI.
pub const SIGTERM: i32 = 15;

/// `SIGINT`, which is what a person at a terminal sends.
pub const SIGINT: i32 = 2;

// The one call this file makes into the C library, declared rather than
// depended on — `cli/runtime/memory.rs`'s `mmap` block is the precedent, and
// the argument is the same one: a dependency for a single declaration is a
// dependency.
unsafe extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
    fn setsockopt(fd: i32, level: i32, name: i32, value: *const core::ffi::c_void, len: u32)
        -> i32;
}

/// A port where the first address `localhost` resolves to refuses and a later
/// one listens.
///
/// The order is whatever this host's resolver answers, which is the order the
/// program under test dials in too. The refusing address:port is the local end
/// of a connection this holds: no listener is there, so a dial is refused at
/// once, and the kernel hands that port to no other bind while it is in use.
pub fn localhost_second_listens() -> (std::net::TcpListener, Refusing) {
    use std::net::ToSocketAddrs;
    let found: Vec<std::net::IpAddr> = ("localhost", 0)
        .to_socket_addrs()
        .expect("localhost resolves")
        .map(|a| a.ip())
        .collect();
    let first = *found.first().expect("an address for localhost");
    let Some(later) = found.iter().copied().find(|ip| *ip != first) else {
        panic!(
            "localhost resolves only to {found:?}, and this row needs two addresses: \
             add `::1 localhost` to /etc/hosts (cli/tests/README.md, Running them)"
        );
    };
    for _ in 0..100 {
        let far = std::net::TcpListener::bind((first, 0)).expect("a bound port");
        let near = std::net::TcpStream::connect(far.local_addr().expect("the bound port"))
            .expect("a loopback connection");
        let (accepted, _) = far.accept().expect("the loopback connection");
        let port = near.local_addr().expect("the connected port").port();
        if let Ok(listener) = std::net::TcpListener::bind((later, port)) {
            return (
                listener,
                Refusing {
                    _near: near,
                    _far: accepted,
                },
            );
        }
    }
    panic!("no port was free on both {first} and {later}");
}

/// The connection [`localhost_second_listens`] holds its refusing port with.
pub struct Refusing {
    _near: std::net::TcpStream,
    _far: std::net::TcpStream,
}

/// One `read` that a signal can't end early. Linux doesn't restart a socket
/// read that has a deadline after a signal, and this process takes signals it
/// never asked for, so an `Interrupted` is the syscall's and not the peer's.
pub fn read_on(from: &mut impl std::io::Read, into: &mut [u8]) -> std::io::Result<usize> {
    loop {
        match from.read(into) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            read => return read,
        }
    }
}

/// Close a socket with a reset rather than a FIN: `SO_LINGER` on, for zero
/// seconds.
pub fn reset(socket: std::net::TcpStream) {
    use std::os::fd::AsRawFd;
    #[cfg(target_os = "macos")]
    const LINGER: (i32, i32) = (0xffff, 0x80);
    #[cfg(not(target_os = "macos"))]
    const LINGER: (i32, i32) = (1, 13);
    let linger = [1i32, 0i32];
    // SAFETY: `linger` is the C `struct linger`, two `int`s, and outlives the call.
    let set = unsafe {
        setsockopt(
            socket.as_raw_fd(),
            LINGER.0,
            LINGER.1,
            linger.as_ptr().cast(),
            8,
        )
    };
    assert_eq!(
        set,
        0,
        "could not set SO_LINGER: {}",
        std::io::Error::last_os_error()
    );
    drop(socket);
}

/// A Buri server that **cannot stop on its own**, so that the only thing that
/// can end it is a signal.
///
/// No `requestLimit` and no `idleTimeoutMilliseconds`: the two fields that let every
/// other server fixture in this file finish are deliberately absent, so a
/// `.Ok(())` out of `serve` — which is what "served" on the last line reports —
/// can only have come from the drain. A shutdown that did not work leaves a
/// process running forever, which is why every wait in [`signalled`] is bounded
/// and why it kills what it could not stop.
///
/// **The handler announces itself before it sleeps**, and that is the whole
/// instrument. The signal has to arrive while a request is genuinely in flight,
/// and "sleep a bit after writing and hope" is a race rather than a test. So the
/// handler prints a line, fills the output buffer to flush it (the same eight
/// kilobytes and the same reason as the port above), and only then sleeps: when
/// the test sees that line, the request is provably inside a handler.
pub fn draining_server(sleep_milliseconds: usize) -> String {
    format!(
        r#"from "platform/effect" import {{ Allocator, Clock, Listen, Stdout, Tasks }};
from "native" import {{ NativeHost }};
from "core/io" import * as io;
from "core/net/http" import * as http;
from "core/net/server" import * as server;
from "core/time" import * as time;

export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = context {{
    Allocator: host.alloc,
    Clock: host.clock,
    Listen: host.listen,
    Stdout: host.stdout,
    Tasks: host.tasks,
  }};
  let plan = server.Server {{
    port: 0,
    onRequest: fn(c, request) => {{
      let _handling = io.println(c, "handling").ignore();
      let _slept = time.sleep(c, time.milliseconds({sleep}));
      http.text(c, request.path())
    }},
    drain: .Some(time.milliseconds(10000)),
  }};
  match (server.bind(ctx, plan)) {{
    .Err(e) => .Err(server.errorText(e)),
    .Ok(listener) => {{
      let _ = io.println(ctx, "port ${{listener.port}}").ignore();
      match (server.run(ctx, listener, plan)) {{
        .Err(e) => .Err(server.errorText(e)),
        .Ok(_ok) => {{
          let _ = io.println(ctx, "served").ignore();
          .Ok(())
        }},
      }}
    }},
  }}
}}
"#,
        sleep = sleep_milliseconds,
    )
}

/// Run a server binary, put one request into a handler, **signal the child
/// while that request is in flight**, and answer what the client got back.
///
/// This is F5's fixture and its shape is the claim: the signal is not sent
/// until the child has said its handler is running, so what is being asserted
/// is that a request already in a handler is answered *after* the process was
/// told to stop — and that the process then ends by itself, with `serve`
/// answering `.Ok(())` and `main` falling off its end.
///
/// **Every wait is bounded, including the one on the child.** `Child::wait` has
/// no deadline, and a shutdown test that could wait forever for a process that
/// will not stop is the failure this repository already had once. So the wait
/// is a bounded `try_wait` loop and a `SIGKILL` on the way out: a broken drain
/// is a failing test with a message rather than a job CI has to kill.
pub fn signalled(binary: &Path, signal: i32) -> (Ran, String) {
    use std::io::{BufRead, Read, Write};
    let mut child = spawned(binary);
    let stdout = child.stdout.take().expect("a piped stdout");
    let (said, saying) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let reader = std::io::BufReader::new(stdout);
        let mut lines: Vec<String> = Vec::new();
        for line in reader.lines() {
            let Ok(line) = line else { break };
            // Two words is every line these fixtures print: `port <n>`,
            // `handling`, `served`.
            let short: String = line
                .split_whitespace()
                .take(2)
                .collect::<Vec<_>>()
                .join(" ");
            if short.is_empty() {
                continue;
            }
            let _ = said.send(short.clone());
            lines.push(short);
        }
        lines
    });

    // **One deadline for the whole wait and not one per line**, which is the
    // difference between a bound and a bound per iteration: a child printing a
    // line a second would otherwise renew its own reprieve forever.
    let port = saying_until(&saying, server_deadline(), |line| {
        line.strip_prefix("port ")
            .and_then(|p| p.parse::<u16>().ok())
    });
    let port = port.unwrap_or_else(|| {
        let _ = child.kill();
        panic!(
            "the server announced no port within {:?}",
            server_deadline()
        );
    });

    // The same retry `served` uses and for the same reason: the port is
    // announced before the first accept, so a connect can lose the race with
    // the backlog on a loaded machine.
    let until = std::time::Instant::now() + server_deadline();
    let mut socket = loop {
        match std::net::TcpStream::connect(("127.0.0.1", port)) {
            Ok(socket) => break socket,
            Err(e) => {
                if std::time::Instant::now() >= until {
                    let _ = child.kill();
                    panic!("could not reach the server on 127.0.0.1:{port}: {e}");
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    };
    socket.set_read_timeout(Some(server_deadline())).unwrap();
    socket.set_write_timeout(Some(server_deadline())).unwrap();
    socket
        .write_all(b"GET /in-flight HTTP/1.1\r\nhost: 127.0.0.1\r\n\r\n")
        .unwrap();
    socket.flush().unwrap();

    // And now wait until the handler says it is running, which is what makes
    // the signal land on a request that is genuinely in flight rather than on
    // one that might be.
    let handling = saying_until(&saying, server_deadline(), |line| {
        (line == "handling").then_some(())
    });
    if handling.is_none() {
        let _ = child.kill();
        panic!(
            "the server never entered its handler within {:?}",
            server_deadline()
        );
    }

    let pid = i32::try_from(child.id()).expect("a process id");
    // SAFETY: an ordinary `kill` on this test's own child.
    let sent = unsafe { kill(pid, signal) };
    assert_eq!(sent, 0, "could not signal the server with {signal}");

    let mut reply = Vec::new();
    let _ = socket.read_to_end(&mut reply);

    let status = waited(&mut child, server_deadline());
    let lines = reader.join().expect("the reader thread finished");
    let mut stderr = String::new();
    if let Some(mut err) = child.stderr.take() {
        let _ = err.read_to_string(&mut stderr);
    }
    let ran = Ran {
        status: status.code().unwrap_or(-1),
        stdout: format!("{}\n", lines.join("\n")),
        stderr,
    };
    (ran, String::from_utf8_lossy(&reply).to_string())
}

/// What became of a child that was signalled more than once.
///
/// `code` and `killed_by` are the two halves of a Unix exit status and exactly
/// one of them is ever `Some`: a process that returned from `main` has a code,
/// and one the kernel ended has a signal number. A row that read only the code
/// would see `-1` for both and could not tell a drain that failed from a
/// process that was killed, which is the whole distinction being asserted.
pub struct Stopped {
    /// Every line the child said, in order, each kept to its first two words.
    pub said: String,
    /// The status `main` returned with, where it returned at all.
    pub code: Option<i32>,
    /// The signal that ended it, where one did.
    pub killed_by: Option<i32>,
}

/// Put a request into a handler, signal the child, and **keep signalling it**
/// until it stops or the deadline runs out.
///
/// **Written beside [`signalled`] rather than sharing its body**, which is the
/// argument [`announced`] makes about itself one section down: what the two
/// have in common is a shape and not a dependency, and rewriting a working
/// shutdown row to prove it is churn. What differs is the whole point — this
/// one does not wait for the drain, it interrupts it.
///
/// **The signal is repeated rather than sent exactly twice**, and that is a
/// deliberate strengthening rather than a weakening. `cli/runtime/net.rs`'s
/// handler restores the default disposition *first*, before it writes into its
/// self-pipe, so the second signal to arrive is the operating system's — but
/// "arrive" is the kernel's business and not this test's, and a fixed sleep
/// between two `kill`s would be a race with the delivery of the first. Sending
/// until the child is gone makes a runtime that restored the disposition stop
/// at once, and makes one that had made itself unkillable fail here at the
/// deadline with a sentence, which is the only other thing it could be.
///
/// Every wait is bounded and the child is killed on the way out, for
/// [`waited`]'s reason.
pub fn signalled_twice(binary: &Path, signal: i32) -> Stopped {
    use std::io::{BufRead, Read, Write};
    use std::os::unix::process::ExitStatusExt;

    let mut child = spawned(binary);
    let stdout = child.stdout.take().expect("a piped stdout");
    let (says, saying) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let reader = std::io::BufReader::new(stdout);
        let mut lines: Vec<String> = Vec::new();
        for line in reader.lines() {
            let Ok(line) = line else { break };
            let short: String = line
                .split_whitespace()
                .take(2)
                .collect::<Vec<_>>()
                .join(" ");
            if short.is_empty() {
                continue;
            }
            let _ = says.send(short.clone());
            lines.push(short);
        }
        lines
    });

    let port = saying_until(&saying, server_deadline(), |line| {
        line.strip_prefix("port ")
            .and_then(|p| p.parse::<u16>().ok())
    });
    let port = port.unwrap_or_else(|| {
        let _ = child.kill();
        panic!(
            "the server announced no port within {:?}",
            server_deadline()
        );
    });

    let until = std::time::Instant::now() + server_deadline();
    let mut socket = loop {
        match std::net::TcpStream::connect(("127.0.0.1", port)) {
            Ok(socket) => break socket,
            Err(e) => {
                if std::time::Instant::now() >= until {
                    let _ = child.kill();
                    panic!("could not reach the server on 127.0.0.1:{port}: {e}");
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    };
    socket.set_read_timeout(Some(server_deadline())).unwrap();
    socket.set_write_timeout(Some(server_deadline())).unwrap();
    socket
        .write_all(b"GET /in-flight HTTP/1.1\r\nhost: 127.0.0.1\r\n\r\n")
        .unwrap();
    socket.flush().unwrap();

    // The handler says so before it sleeps, so from here the request is
    // provably inside one rather than probably.
    let handling = saying_until(&saying, server_deadline(), |line| {
        (line == "handling").then_some(())
    });
    if handling.is_none() {
        let _ = child.kill();
        panic!(
            "the server never entered its handler within {:?}",
            server_deadline()
        );
    }

    signalling(&child, signal);
    let until = std::time::Instant::now() + server_deadline();
    let status = loop {
        if let Some(status) = stopped(&mut child) {
            break status;
        }
        if std::time::Instant::now() >= until {
            let _ = child.kill();
            let _ = child.capped_wait();
            panic!(
                "the server was still running {:?} after being signalled with \
                 {signal} over and over, so this runtime cannot be stopped",
                server_deadline()
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        signalling(&child, signal);
    };

    let lines = reader.join().expect("the reader thread finished");
    let mut stderr = String::new();
    if let Some(mut err) = child.stderr.take() {
        let _ = err.read_to_string(&mut stderr);
    }
    let _ = stderr;
    Stopped {
        said: format!("{}\n", lines.join("\n")),
        code: status.code(),
        killed_by: status.signal(),
    }
}

/// The first line the child says that `read` makes something of, within one
/// deadline for the whole wait.
pub fn saying_until<T>(
    saying: &std::sync::mpsc::Receiver<String>,
    within: std::time::Duration,
    read: impl Fn(&str) -> Option<T>,
) -> Option<T> {
    let until = std::time::Instant::now() + within;
    loop {
        let left = until.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return None;
        }
        let Ok(line) = saying.recv_timeout(left) else {
            return None;
        };
        if let Some(found) = read(&line) {
            return Some(found);
        }
    }
}

/// Send one signal to a child of this test.
///
/// The one call into the C library this file makes is declared above rather
/// than depended on; this is the wrapper the rows outside `signalled` reach
/// for, so that `kill` itself stays private to the module that declares it.
pub fn signalling(child: &std::process::Child, signal: i32) {
    let pid = i32::try_from(child.id()).expect("a process id");
    // SAFETY: an ordinary `kill` on a child this suite started.
    let sent = unsafe { kill(pid, signal) };
    assert_eq!(sent, 0, "could not signal the server with {signal}");
}

/// Wait for a child, with a deadline — `Child::wait` has none.
///
/// A process that will not stop is killed rather than waited on forever, and
/// the panic says which of the two happened. That is the whole of the rule this
/// file states about every other wait, applied to the one std does not bound.
///
/// The deadline is the program's, not Valgrind's: see [`stopped`].
pub fn waited(
    child: &mut std::process::Child,
    within: std::time::Duration,
) -> std::process::ExitStatus {
    let until = std::time::Instant::now() + within;
    loop {
        if let Some(status) = stopped(child) {
            return status;
        }
        if std::time::Instant::now() >= until {
            let _ = child.kill();
            let _ = child.capped_wait();
            panic!("the server did not stop within {within:?} of being signalled");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// How `child` ended, once its program has stopped; `None` while it runs.
///
/// Under Valgrind the program has stopped when Valgrind's report says so,
/// before its leak check. That check took minutes on a loaded runner, and a
/// deadline that counted it failed servers that had drained and exited
/// (`memcheck (backends, x86_64)`, run 42430307012). So the rest of the wait
/// is Valgrind's, under the hang cap, which still fails a Valgrind that hangs.
fn stopped(child: &mut std::process::Child) -> Option<std::process::ExitStatus> {
    match child.try_wait() {
        Ok(Some(status)) => Some(status),
        Ok(None) if crate::valgrind::program_exited(child.id()) => Some(
            child
                .capped_wait()
                .unwrap_or_else(|e| panic!("could not wait for Valgrind's report: {e}")),
        ),
        Ok(None) => None,
        Err(e) => panic!("could not ask whether the server had exited: {e}"),
    }
}

/// What every backend's shutdown row asserts about what came back.
pub fn drained_gracefully(out: &Ran, reply: &str) {
    assert_eq!(
        out.status, 0,
        "stdout:\n{}\nstderr:\n{}",
        out.stdout, out.stderr
    );
    // The request that was in a handler when the signal arrived was answered
    // whole — a status line, `http.text`'s content type, and the path the
    // handler was given.
    served_the_path(reply, "/in-flight");
    // And `serve` answered `.Ok(())`, which is the last line `main` prints.
    // This fixture has no request limit and no idle deadline, so there is no
    // other way for that line to have been reached.
    assert!(
        out.stdout.ends_with("served\n"),
        "the server did not run to its own end after the signal:\n{}",
        out.stdout
    );
}

// ---------------------------------------------------------------------------
// TLS
// ---------------------------------------------------------------------------
//
// **What a native row can assert about TLS, and what it deliberately cannot.**
// A test here can build a Buri program, run it, and read what it printed; it
// cannot *talk* TLS to it, because a TLS client needs `rustls` and the only
// `rustls` in this repository is inside the runtime archive — a dev-dependency
// on it in `cli/Cargo.toml` fails `dependencies_stay_behind_the_bar`, which is
// the wall C7 met and wrote down.
//
// So the handshake, ALPN and HTTP/2's multiplexing are asserted where both ends
// are reachable, in `cli/runtime/net.rs`'s own tests, and what these rows
// assert is the half only they can: that a `Server`'s `tls` field survives the
// whole toolchain — the `[Serve]` plan `bind` renders, the list of tagged
// options crossing the C ABI at each backend's own layout, and the acceptor
// reading a certificate off the path it was given. A refusal naming the path is
// proof the `Str` payload arrived intact; a successful bind is proof the
// certificate was read and `rustls` accepted it.

/// The certificate the fixture below presents, and the key that goes with it.
///
/// **A copy of `cli/runtime/tls.rs`'s test fixture, and the copy is deliberate.**
/// That module is the source of truth — it records the `openssl` commands that
/// produced these, and the leaf's `DNS:localhost` and 2048 expiry are argued
/// there — and it is `#[cfg(test)]` inside a package this suite cannot import
/// from. The two corpora are independent by construction (C7 §3), so the fixture
/// is duplicated rather than shared, and this comment is where a maintainer
/// regenerating one is told to regenerate the other.
pub const TLS_LEAF_PEM: &str = "\
-----BEGIN CERTIFICATE-----
MIIBwzCCAWigAwIBAgIUB7wmYz/reLH8tSqdnHa/BR/gebcwCgYIKoZIzj0EAwIw
HzEdMBsGA1UEAwwUYnVyaSBydW50aW1lIHRlc3QgQ0EwHhcNMjYwODMwMTYzMDM4
WhcNNDgwNzI1MTYzMDM4WjAUMRIwEAYDVQQDDAlsb2NhbGhvc3QwWTATBgcqhkjO
PQIBBggqhkjOPQMBBwNCAAQOZuolOZh48E1a/BM/6evUztl8opNvN36cRROHvFG5
TJfrBSfH3IXkHfALHOC4nsMZgUIK1DDUYy/eh0P1jYuYo4GMMIGJMAwGA1UdEwEB
/wQCMAAwDgYDVR0PAQH/BAQDAgeAMBMGA1UdJQQMMAoGCCsGAQUFBwMBMBQGA1Ud
EQQNMAuCCWxvY2FsaG9zdDAdBgNVHQ4EFgQUJheVI1V2yv/bAsVsv7BpVcbp/Hgw
HwYDVR0jBBgwFoAUwNSr5KDm70fvAJ+1UOaxnPImzKMwCgYIKoZIzj0EAwIDSQAw
RgIhAKAUNh0Y9nOCGTYhCwKgc68ih70uKRmbikS+DOzEicJcAiEA+hYUHrQ/rPHi
f5ZwnkOLTUiDfd4nyoY9skQKNg8V9CU=
-----END CERTIFICATE-----
";

/// The leaf's private key, PKCS#8. A test fixture and nothing else: it has
/// signed one certificate, for `localhost`, that no trust store on earth
/// carries.
pub const TLS_LEAF_KEY_PEM: &str = "\
-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgVHRl2YgdCy3mjKbk
16fSBF1ppkf1hD5sToo8d62EJnuhRANCAAQOZuolOZh48E1a/BM/6evUztl8opNv
N36cRROHvFG5TJfrBSfH3IXkHfALHOC4nsMZgUIK1DDUYy/eh0P1jYuY
-----END PRIVATE KEY-----
";

/// The authority that signed [`TLS_LEAF_PEM`]: the trust anchor a client
/// needs to accept the leaf.
///
/// Also copied from `cli/runtime/tls.rs`'s test fixture, for the same reason as
/// the leaf. Regenerate both copies together.
pub const TLS_CA_PEM: &str = "\
-----BEGIN CERTIFICATE-----
MIIBpTCCAUygAwIBAgIUbhJr2chPv/c7SF7l4NzpYPs3TvIwCgYIKoZIzj0EAwIw
HzEdMBsGA1UEAwwUYnVyaSBydW50aW1lIHRlc3QgQ0EwHhcNMjYwODMwMTYzMDI1
WhcNNDgwNzI1MTYzMDI1WjAfMR0wGwYDVQQDDBRidXJpIHJ1bnRpbWUgdGVzdCBD
QTBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABNzK2k8RMPmAbeUnOQN0XOeLbErK
jrxvaxKWSvHP1RvgWBP76WZFmDjJPnkMnrPPzgWKSH7aVXi4kuNYtAA8aGGjZjBk
MB0GA1UdDgQWBBTA1KvkoObvR+8An7VQ5rGc8ibMozAfBgNVHSMEGDAWgBTA1Kvk
oObvR+8An7VQ5rGc8ibMozASBgNVHRMBAf8ECDAGAQH/AgEAMA4GA1UdDwEB/wQE
AwIBBjAKBggqhkjOPQQDAgNHADBEAiBVHuidBPkVtHVAGk22n1tXvJJOWFus9Kev
u66hvyYsxgIgYiwfnji/XJr7G0G3su3bda6gySR7mwXtJaSJYsw0AQo=
-----END CERTIFICATE-----
";

/// The two PEM files a fixture names, written beside the binary that will read
/// them, and a third path that is deliberately not there.
///
/// Named for the row that asked, so two rows running at once do not share a
/// file — and written under the process's own temporary directory rather than
/// the repository, because a certificate is not source.
pub fn tls_identity(row: &str) -> (PathBuf, PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("buri-tls-{}-{row}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a directory for the certificate");
    let certificate = dir.join("leaf.pem");
    let key = dir.join("leaf.key");
    let absent = dir.join("nothing-here.pem");
    std::fs::write(&certificate, TLS_LEAF_PEM).expect("the certificate");
    std::fs::write(&key, TLS_LEAF_KEY_PEM).expect("the key");
    let _ = std::fs::remove_file(&absent);
    (certificate, key, absent)
}

/// A program that asks for TLS three ways and prints what it was told.
///
/// It never serves a request, and that is what makes it a *bind* fixture: every
/// claim it makes is about the plan reaching the acceptor and the acceptor's
/// answer coming back, which is exactly the half `cli/runtime/net.rs`'s own
/// cases cannot reach through the toolchain.
///
/// Three lines out, in order:
///
/// * `h2 <sentence>` — `.Http2` with no certificate, refused at the bind. This
///   one proves a `.Speak` variant crossed: nothing else in the plan could have
///   produced the refusal.
/// * `missing <sentence>` — a certificate path that is not a file. The sentence
///   carries the path, which is a `Str` payload of a `.Certificate` making the
///   round trip and coming back inside a `ServeError.detail`.
/// * `opened <port>` — a real certificate and a real key, bound. A port above
///   zero is the acceptor having read both files and `rustls` having accepted
///   the pair.
pub fn tls_server(certificate: &Path, key: &Path, absent: &Path) -> String {
    format!(
        r#"from "platform/effect" import {{ Allocator, Listen, Stdout, Tasks }};
from "native" import {{ NativeHost }};
from "core/io" import * as io;
from "core/net/http" import * as http;
from "core/net/server" import * as server;
from "core/time" import * as time;

export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = context {{
    Allocator: host.alloc,
    Listen: host.listen,
    Stdout: host.stdout,
    Tasks: host.tasks,
  }};
  let h2 = server.Server {{
    port: 0,
    onRequest: fn(_c, _request) => http.status(204),
    protocols: .Some([.Http2]),
    idleTimeout: .Some(time.milliseconds(200)),
  }};
  let _h2 = match (server.bind(ctx, h2)) {{
    .Err(e) => io.println(ctx, "h2 ${{e.detail}}").ignore(),
    .Ok(_listener) => io.println(ctx, "h2 bound, which it should not have").ignore(),
  }};
  let missing = server.Server {{
    port: 0,
    onRequest: fn(_c, _request) => http.status(204),
    tls: .Some(server.Tls {{ certificate: "{absent}", key: "{key}" }}),
    idleTimeout: .Some(time.milliseconds(200)),
  }};
  let _missing = match (server.bind(ctx, missing)) {{
    .Err(e) => io.println(ctx, "missing ${{e.detail}}").ignore(),
    .Ok(_listener) => io.println(ctx, "missing bound, which it should not have").ignore(),
  }};
  let secured = server.Server {{
    port: 0,
    onRequest: fn(_c, _request) => http.status(204),
    protocols: .Some([.Http1, .Http2]),
    tls: .Some(server.Tls {{ certificate: "{certificate}", key: "{key}" }}),
    idleTimeout: .Some(time.milliseconds(200)),
  }};
  match (server.bind(ctx, secured)) {{
    .Err(e) => .Err(server.errorText(e)),
    .Ok(listener) => {{
      let _opened = io.println(ctx, "opened ${{listener.port}}").ignore();
      // The idle deadline is what ends this, and `run` gives the port back on
      // its way out — so the program finishes rather than being killed.
      let _served = server.run(ctx, listener, secured);
      .Ok(())
    }},
  }}
}}
"#,
        certificate = certificate.display(),
        key = key.display(),
        absent = absent.display(),
    )
}

/// The three claims [`tls_server`] prints, asserted the same way on every
/// backend.
pub fn tls_bind_answers(stdout: &str, absent: &Path) {
    let h2 = stdout
        .lines()
        .find(|line| line.starts_with("h2 "))
        .unwrap_or_else(|| panic!("the program printed no h2 line:\n{stdout}"));
    assert!(
        h2.contains("ALPN"),
        "`.Http2` without a certificate was not refused for the reason it should be:\n{h2}"
    );
    let missing = stdout
        .lines()
        .find(|line| line.starts_with("missing "))
        .unwrap_or_else(|| panic!("the program printed no missing line:\n{stdout}"));
    assert!(
        missing.contains(&absent.display().to_string()),
        "the refusal does not name the certificate it could not read, so the `Str` payload of a \
         `Serve::Certificate` did not survive the round trip:\n{missing}"
    );
    let opened = stdout
        .lines()
        .find_map(|line| line.strip_prefix("opened "))
        .unwrap_or_else(|| panic!("the program printed no opened line:\n{stdout}"));
    let port: u32 = opened
        .trim()
        .parse()
        .unwrap_or_else(|_| panic!("a port, not {opened:?}"));
    assert!(port > 0, "a secured listener was not given a port: {port}");
}

/// The conformance corpus as the repository it is, opened once per process.
///
/// Eleven files import `//lib/<package>`, so a harness that compiled each as a
/// bare snippet would be refused by the *front end* and would say nothing
/// about a backend.
///
/// Opened in a copy, because opening runs the corpus's generators and they
/// write under the repository's `.buri`. The copy is named for the process,
/// outlives the workspace that reads from it, and a later run sweeps it.
pub fn conformance_repository() -> Option<&'static Workspace> {
    static REPOSITORY: OnceLock<Option<Workspace>> = OnceLock::new();
    REPOSITORY.get_or_init(open_conformance).as_ref()
}

/// [`conformance_repository`]'s work, done again on every call.
pub fn open_conformance() -> Option<Workspace> {
    crate::sweep::once();
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "native-conformance-{}-{}",
        std::process::id(),
        OPENED.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&root);
    copy_tree(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/conformance"),
        &root,
    );
    // Through `session::open_at` rather than `Workspace::load`, because a
    // `generators` entry names a program and loading the graph does not run
    // it. `//lib/proto` declares one, so a workspace loaded the short way
    // has no module behind `point.proto` and the *front end* refuses every
    // file that imports it — which would read here as a backend that
    // stopped compiling them.
    let session =
        buri::build::session::open_at(&root, &buri::commands::arguments::Flags::default()).ok()?;
    if session.diagnostics.has_errors() {
        return None;
    }
    std::sync::Arc::try_unwrap(session.workspace).ok()
}

/// How many copies [`open_conformance`] has made in this process.
static OPENED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[test]
fn opening_the_conformance_repository_writes_into_a_copy() {
    let _unchanged = crate::source_tree::Unchanged::new(&["cli/tests/conformance"]);
    assert!(
        open_conformance().is_some(),
        "the conformance repository opens"
    );
}

/// Copies the tree at `from` to `to`, leaving out the `.buri` a build wrote.
pub fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        if entry.file_name() == ".buri" {
            continue;
        }
        let dest = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &dest);
        } else {
            std::fs::copy(entry.path(), dest).unwrap();
        }
    }
}

/// The corpus root the file walkers start from.
pub fn conformance_corpus() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/conformance/lib")
}

// -----------------------------------------------------------------------------
// WebSockets
// -----------------------------------------------------------------------------

/// The note's counter-per-socket example, as a program that finishes.
///
/// **This is the design row's first named test**, and it is here rather than in
/// the conformance corpus because the middle of it — a message arriving on a
/// socket and an answer going back — needs an acceptor, and the only acceptor
/// is the one in the runtime archive. What the corpus can say about a socket
/// with no network behind it, it says.
///
/// `requestLimit: 1` is what makes it finish, exactly as it is for
/// [`one_shot_server`]: the upgrade is the one request this listener hands out,
/// so once the socket closes the worker's next `listenAccept` is `.Closed` and
/// `main` falls off its own end.
///
/// The socket's state is its counter's address, which is the note's own
/// sentence: `onOpen` starts an actor, every `onMessage` is handed the address
/// the last one answered, and `onClose` stops it. Nothing keys anything by
/// socket.
pub fn counting_socket_server() -> String {
    patient_idle({
        String::from(
            r#"from "core/actor" import * as actor;
from "core/actor" import { Actor, Stepped };
from "platform/effect" import { Allocator, Listen, Sockets, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/net/http" import * as http;
from "core/net/server" import * as server;
from "core/str" import * as str;
from "core/time" import * as time;

enum Counting {
  Increment,
}

fn counter<C: Allocator + Tasks>(): Actor<C, Int, Counting, Int> {
  Actor {
    state: 0,
    step: fn(c, count, message) => {
      match (message) {
        .Increment => Stepped { state: count + 1, answer: count + 1 },
      }
    },
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context {
    Allocator: host.alloc,
    Listen: host.listen,
    Sockets: host.sockets,
    Stdout: host.stdout,
    Tasks: host.tasks,
  };
  let plan = server.Server {
    port: 0,
    onRequest: fn(_c, _request) => http.status(404),
    requestLimit: .Some(1),
    idleTimeout: .Some(time.milliseconds(20000)),
    websocket: .Some(server.WebSocket {
      path: "/socket",
      onOpen: fn(c, _socket, _request) => actor.start(c, counter()),
      onMessage: fn(c, socket, counted, _message) => {
        let count = counted.sendMessage(c, .Increment).withDefault(0);
        let said = str.format(c, "messages so far: ${count}");
        let _sent = socket.send(c, .Text(said));
        counted
      },
      onClose: fn(c, _socket, counted, reason) => {
        let _stopped = counted.stop(c);
        let _said = io.println(c, "closed ${reason.show(c)}").ignore();
        counted
      },
    }),
  };
  match (server.bind(ctx, plan)) {
    .Err(e) => .Err(server.errorText(e)),
    .Ok(listener) => {
      let _ = io.println(ctx, "port ${listener.port}").ignore();
      match (server.run(ctx, listener, plan)) {
        .Err(e) => .Err(server.errorText(e)),
        .Ok(_ok) => {
          let _ = io.println(ctx, "served").ignore();
          .Ok(())
        },
      }
    },
  }
}
"#,
        )
    })
}

/// [`broadcasting_socket_server`]'s two-socket row against a built binary: the
/// first socket hears what the second published.
pub fn broadcast_reaches_the_other_socket(binary: &Path) {
    let running = announced(binary);
    let port = running.2;
    // **The ordering is what makes this deterministic rather than probable.**
    // A `Joined` is posted by `onOpen`, which runs after the `101` the client
    // read — so "both clients have connected" does not mean "both are in the
    // room". What does mean it is a publish that came back: the first client
    // says something and hears its own echo, and a send that answered is a send
    // whose mailbox ran down, so by the time the second client publishes its own
    // `Joined` is in front of its `Publish` on the same worker's queue.
    let mut first = Talking::to(port);
    first.say("one");
    let alone = first.heard();

    let mut second = Talking::to(port);
    second.say("two");
    let to_second = second.heard();
    let to_first = first.heard();

    first.hush();
    second.hush();
    let out = finished(running);
    assert_eq!(
        alone.as_deref(),
        Some("one"),
        "the first socket did not hear its own message:\nstdout:\n{}\nstderr:\n{}",
        out.stdout,
        out.stderr
    );
    assert_eq!(
        to_second.as_deref(),
        Some("two"),
        "the publisher did not hear its own message:\nstdout:\n{}\nstderr:\n{}",
        out.stdout,
        out.stderr
    );
    // **The whole row.** The first socket published nothing this time and heard
    // what the second said, on a worker that is not the one that published it.
    assert_eq!(
        to_first.as_deref(),
        Some("two"),
        "a socket that published nothing heard nothing:\nstdout:\n{}\nstderr:\n{}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stdout.contains("published to 1\n") && out.stdout.contains("published to 2\n"),
        "the room did not grow between the two publishes:\n{}",
        out.stdout
    );
    assert_eq!(
        out.status, 0,
        "stdout:\n{}\nstderr:\n{}",
        out.stdout, out.stderr
    );
    assert!(
        out.stdout.ends_with("served\n"),
        "the server did not run to its own end:\n{}",
        out.stdout
    );
}

/// The note's broadcast-actor example, as a program that finishes.
///
/// **The design row's second named test, and F6's forecast spent** — with one
/// correction to it, which is this slice's own finding and is worth the
/// paragraph.
///
/// F6 wrote that "a socket hook that `send`s into an actor is the *driver* of
/// that actor for the duration of its own call, so a broadcast happens when
/// somebody publishes". Both halves are true now: `sendMessage` posts, runs the
/// mailbox down, and answers what the step answered, so the publish happens
/// inside the hook that asked for it.
///
/// The answer is how many sockets the message was pushed to, so the publisher
/// gets a receipt instead of a promise. Everything else is the note's — an actor
/// holding `[Socket]`, sent to from a socket hook, pushing to sockets its own
/// worker does not own.
///
/// It needs two sockets open at once, so it needs two workers running side by
/// side.
pub fn broadcasting_socket_server(members: usize) -> String {
    patient_idle({
        format!(
            r#"from "core/actor" import * as actor;
from "core/actor" import {{ Actor, Stepped }};
from "platform/effect" import {{ Allocator, Listen, Sockets, Stdout, Tasks }};
from "native" import {{ NativeHost }};
from "core/io" import * as io;
from "core/net/http" import * as http;
from "core/net/server" import * as server;
from "core/net/server" import {{ Message, Socket }};
from "core/time" import * as time;

enum Room {{
  Joined(Socket),
  Left(Socket),
  Publish(Message),
}}

fn room<C: Allocator + Sockets + Tasks>(): Actor<C, [Socket], Room, Int> {{
  Actor {{
    state: [],
    step: fn(c, members, message) => {{
      match (message) {{
        .Joined(socket) => {{
          let joined = members.push(c, socket);
          Stepped {{ state: joined, answer: joined.length() }}
        }},
        .Left(socket) => {{
          let left = members.filter(c, fn(m) => m != socket);
          Stepped {{ state: left, answer: left.length() }}
        }},
        .Publish(m) => {{
          let _pushed = members.foldCtx(
            c,
            fn(inner, _sofar, socket) => socket.send(inner, m),
            (),
          );
          Stepped {{ state: members, answer: members.length() }}
        }},
      }}
    }},
  }}
}}

export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = context {{
    Allocator: host.alloc,
    Listen: host.listen,
    Sockets: host.sockets,
    Stdout: host.stdout,
    Tasks: host.tasks,
  }};
  let members = actor.start(ctx, room());
  let plan = server.Server {{
    port: 0,
    onRequest: fn(_c, _request) => http.status(404),
    requestLimit: .Some({members}),
    idleTimeout: .Some(time.milliseconds(20000)),
    websocket: .Some(server.WebSocket {{
      path: "/socket",
      onOpen: fn(c, socket, _request) => {{
        let _joined = members.sendMessage(c, .Joined(socket));
        socket
      }},
      onMessage: fn(c, _socket, mine, message) => {{
        let reached = members.sendMessage(c, .Publish(message)).withDefault(0);
        let _said = io.println(c, "published to ${{reached}}").ignore();
        mine
      }},
      onClose: fn(c, _socket, mine, _reason) => {{
        let _left = members.sendMessage(c, .Left(mine));
        mine
      }},
    }}),
  }};
  match (server.bind(ctx, plan)) {{
    .Err(e) => .Err(server.errorText(e)),
    .Ok(listener) => {{
      let _ = io.println(ctx, "port ${{listener.port}}").ignore();
      let outcome = server.run(ctx, listener, plan);
      let _stopped = members.stop(ctx);
      match (outcome) {{
        .Err(e) => .Err(server.errorText(e)),
        .Ok(_ok) => {{
          let _ = io.println(ctx, "served").ignore();
          .Ok(())
        }},
      }}
    }},
  }}
}}
"#,
            members = members,
        )
    })
}

/// A running server binary, its output reader, and the port it announced.
///
/// The three lines every server row in this file opens with, factored out
/// because the socket rows need them twice and their preamble is otherwise
/// exactly [`served`]'s. The existing rows are left as they are: what they
/// share is a shape rather than a dependency, and rewriting four working tests
/// to prove that is churn.
type Announced = (
    std::process::Child,
    std::thread::JoinHandle<(String, String)>,
    u16,
);

/// Start a server binary and read the port off its first line, bounded.
///
/// **The line arrives because the runtime empties its output buffer before the
/// program waits** (`cli/runtime/host.rs`'s `about_to_block`), and every reader
/// in this file rests on that. Until buri-lang/buri#66 it did not, so each of
/// these fixtures padded its port line with eight kilobytes of `x` to force the
/// buffer through; the padding is gone and the wait is still bounded, so a
/// runtime that went back to withholding the line fails these rows with a
/// sentence rather than hanging.
pub fn announced(binary: &Path) -> Announced {
    use std::io::{BufRead, Read};
    let mut child = spawned(binary);
    let stdout = child.stdout.take().expect("a piped stdout");
    let (says, listening) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut reader = std::io::BufReader::new(stdout);
        let mut first = String::new();
        let _ = reader.read_line(&mut first);
        let port = first
            .split_whitespace()
            .nth(1)
            .and_then(|p| p.parse::<u16>().ok())
            .filter(|p| *p > 0);
        let _ = says.send(port);
        let mut rest = String::new();
        let _ = reader.read_to_string(&mut rest);
        (first, rest)
    });
    let port = listening
        .recv_timeout(server_deadline())
        .unwrap_or_else(|e| {
            panic!(
                "the server announced no port within {:?}: {e}",
                server_deadline()
            )
        })
        .expect("the server's first line did not carry a port");
    (child, reader, port)
}

/// Wait for an announced server to exit, bounded, and collect what it said.
pub fn finished(announced: Announced) -> Ran {
    use std::io::Read;
    let (mut child, reader, _port) = announced;
    let status = waited(&mut child, server_deadline());
    let (first, rest) = reader.join().expect("the reader thread finished");
    let mut stderr = String::new();
    if let Some(mut err) = child.stderr.take() {
        let _ = err.read_to_string(&mut stderr);
    }
    Ran {
        status: status.code().unwrap_or(-1),
        stdout: format!(
            "{}\n{rest}",
            first
                .split_whitespace()
                .take(2)
                .collect::<Vec<_>>()
                .join(" ")
        ),
        stderr,
    }
}

/// A WebSocket client, hand-written.
///
/// **Because there is nowhere to get one from.** The only RFC 6455
/// implementation in this repository is inside the runtime archive, and a
/// dev-dependency on `tungstenite` from `cli/Cargo.toml` fails
/// `dependencies_stay_behind_the_bar` — which is C7's wall, in its third
/// appearance, and it draws the same line it drew for TLS: the framing is
/// asserted where both ends are reachable (`cli/runtime/net.rs`'s own tests,
/// which may use the crate) and the toolchain rows assert the half only they
/// can, which is that a *Buri program* holds the socket.
///
/// It is deliberately the smallest client that is correct for what these rows
/// send: one text frame at a time, no fragmentation, and a close. Masking is
/// not optional — RFC 6455 §5.3 requires a client to mask every frame and this
/// acceptor enforces it — so the mask is here rather than skipped.
pub struct Talking {
    socket: std::net::TcpStream,
    /// Bytes read past the end of the handshake, or past the end of a frame.
    over: Vec<u8>,
    /// The code on the close frame the server sent, once one has been read.
    ///
    /// Kept rather than answered from [`Talking::heard`], because a reader that
    /// stops at the close still wants to say *why* it stopped: `.Overflow` on
    /// this side of the wire is 1011, and a row that could only report "the
    /// socket ended" could not tell an overflow from a normal close.
    closed: Option<u16>,
}

impl Talking {
    /// Connect, upgrade, and check the `101`.
    ///
    /// The connect retries until the deadline for [`served`]'s reason: the port
    /// is announced before `listenAccept` is entered, so the first connect can
    /// lose the race with the listen backlog on a loaded machine.
    pub fn to(port: u16) -> Talking {
        Talking::to_at(port, "/socket")
    }

    /// The same, asking for a path of the row's own choosing.
    pub fn to_at(port: u16, target: &str) -> Talking {
        use std::io::{Read, Write};
        let until = std::time::Instant::now() + server_deadline();
        let mut socket = loop {
            match std::net::TcpStream::connect(("127.0.0.1", port)) {
                Ok(socket) => break socket,
                Err(e) => {
                    assert!(
                        std::time::Instant::now() < until,
                        "could not reach the server on 127.0.0.1:{port}: {e}"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
        };
        socket.set_read_timeout(Some(server_deadline())).unwrap();
        socket.set_write_timeout(Some(server_deadline())).unwrap();
        socket
            .write_all(upgrade_request(target).as_bytes())
            .expect("the upgrade request");
        socket.flush().expect("flush");
        // The head, up to and including its blank line. Anything after it is a
        // frame that arrived in the same read and is kept.
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            // A read with a timeout is not restarted after a signal, so an
            // `Interrupted` here is the syscall's, not the server's.
            let read = loop {
                match socket.read(&mut byte) {
                    Ok(n) => break n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => panic!("the upgrade response: {e}"),
                }
            };
            assert_eq!(read, 1, "the server closed during the handshake");
            head.push(byte[0]);
            if head.ends_with(b"\r\n\r\n") {
                break;
            }
            assert!(
                head.len() < 8 * 1024,
                "no blank line in the upgrade response"
            );
        }
        let head = String::from_utf8_lossy(&head).to_string();
        assert!(
            head.starts_with("HTTP/1.1 101 "),
            "the server did not switch protocols: {head}"
        );
        assert!(
            head.to_ascii_lowercase().contains("sec-websocket-accept:"),
            "the 101 carried no accept key: {head}"
        );
        Talking {
            socket,
            over: Vec::new(),
            closed: None,
        }
    }

    /// The close code the server sent, once [`Talking::heard`] has answered
    /// `None`. `None` here is a socket that ended without a close frame.
    pub fn closed_with(&mut self) -> Option<u16> {
        while self.closed.is_none() && self.heard().is_some() {}
        self.closed
    }

    /// One masked text frame.
    pub fn say(&mut self, text: &str) {
        self.frame(0x1, text.as_bytes());
    }

    /// Hang up with a reset, sending no close frame.
    pub fn reset(self) {
        reset(self.socket);
    }

    /// A masked close, code 1000.
    pub fn hush(&mut self) {
        self.frame(0x8, &[0x03, 0xe8]);
    }

    fn frame(&mut self, opcode: u8, payload: &[u8]) {
        use std::io::Write;
        // A fixed mask rather than a random one: masking exists to keep an
        // intermediary from being confused by attacker-chosen bytes, and there
        // is no intermediary between two threads of one test.
        let mask = [0x21u8, 0x43, 0x65, 0x87];
        let mut frame = vec![0x80 | opcode];
        if payload.len() < 126 {
            frame.push(0x80 | payload.len() as u8);
        } else {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (i, byte) in payload.iter().enumerate() {
            frame.push(byte ^ mask[i % 4]);
        }
        self.socket.write_all(&frame).expect("a frame out");
        self.socket.flush().expect("flush");
    }

    /// The next text message, or `None` once the socket has closed.
    ///
    /// Ping and pong are skipped rather than answered, because this acceptor
    /// answers pings itself and a client that had to would be testing its own
    /// heartbeat rather than the server's.
    pub fn heard(&mut self) -> Option<String> {
        self.heard_counting_pings().map(|(text, _)| text)
    }

    /// [`Talking::heard`], and how many pings the server sent before it.
    pub fn heard_counting_pings(&mut self) -> Option<(String, usize)> {
        let mut pings = 0;
        loop {
            let (opcode, payload) = self.frame_in()?;
            match opcode {
                0x1 => return Some((String::from_utf8_lossy(&payload).to_string(), pings)),
                0x8 => {
                    self.closed = payload
                        .get(..2)
                        .map(|two| u16::from_be_bytes([two[0], two[1]]));
                    return None;
                }
                0x9 => pings += 1,
                // A continuation, a binary frame or a pong: not what these rows
                // send, and not something to fail on.
                _ => continue,
            }
        }
    }

    /// The next frame's opcode and payload, or `None` if the socket ended.
    fn frame_in(&mut self) -> Option<(u8, Vec<u8>)> {
        let first = self.exactly(2)?;
        let opcode = first[0] & 0x0f;
        // A server never masks (RFC 6455 §5.1), so the length is the low
        // seven bits and there is no mask to skip.
        assert_eq!(first[1] & 0x80, 0, "the server masked a frame");
        let len = match first[1] & 0x7f {
            126 => {
                let two = self.exactly(2)?;
                u64::from(u16::from_be_bytes([two[0], two[1]]))
            }
            127 => {
                let eight = self.exactly(8)?;
                u64::from_be_bytes(eight.try_into().expect("eight bytes"))
            }
            short => u64::from(short),
        };
        let payload = self.exactly(len as usize)?;
        Some((opcode, payload))
    }

    /// Exactly `n` bytes, or `None` if the socket ended first.
    fn exactly(&mut self, n: usize) -> Option<Vec<u8>> {
        use std::io::Read;
        while self.over.len() < n {
            let mut chunk = [0u8; 1024];
            match self.socket.read(&mut chunk) {
                Ok(0) => return None,
                Ok(read) => self.over.extend_from_slice(&chunk[..read]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return None,
            }
        }
        Some(self.over.drain(..n).collect())
    }
}

/// The upgrade request [`Talking`] sends, and the one the fall-through row
/// sends to a server that has no hooks to answer it with.
///
/// Every clause RFC 6455 §4.2.1 asks for, including the multi-valued
/// `connection` a browser actually sends — `cli/runtime/net.rs`'s
/// `an_upgrade_request_is_the_five_things_rfc_6455_asks_for` is the row that
/// says a naive comparison would refuse it.
pub fn upgrade_request(target: &str) -> String {
    format!(
        "GET {target} HTTP/1.1\r\n\
         host: 127.0.0.1\r\n\
         upgrade: websocket\r\n\
         connection: keep-alive, Upgrade\r\n\
         sec-websocket-version: 13\r\n\
         sec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
    )
}

/// Runs a freshly linked artifact, waiting out an `ETXTBSY` that is not this
/// thread's to close.
///
/// `execve` refuses a file while *any* process on the machine holds a
/// descriptor on it open for writing, and "any process" reaches wider than this
/// file's structure can. The artifact is written by `link::place` through a
/// truncating `File`, and a child forked by another `#[test]` running
/// concurrently in this same binary inherits every descriptor that is open at
/// the instant it forks — that one included, until the child reaches its own
/// `execve` and `O_CLOEXEC` takes it away. Nothing on this side of the fork
/// closes that window. What this side can do is never widen it — which is what
/// the scoped handle in `stencil.rs`'s `debug_stripped_size` is for, and why nothing
/// here strips an artifact in place — and then wait it out.
///
/// Bounded and short, because the condition is: the descriptor is gone the
/// moment that child execs, so a tenth of a second is far past every instance
/// of this race, and a refusal that outlives it is a different problem and is
/// reported as one rather than waited on.
pub fn run_artifact(path: &Path) -> std::process::Output {
    const TRIES: u32 = 20;
    const PAUSE: std::time::Duration = std::time::Duration::from_millis(5);

    let mut last = String::new();
    for _ in 0..TRIES {
        match Command::new(path).capped_output() {
            Ok(out) => return out,
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                last = e.to_string();
                std::thread::sleep(PAUSE);
            }
            Err(e) => panic!("cannot run {}: {e}", path.display()),
        }
    }
    panic!(
        "{} was still open for writing somewhere after {TRIES} attempts over {} ms: {last}",
        path.display(),
        u128::from(TRIES) * PAUSE.as_millis()
    )
}
