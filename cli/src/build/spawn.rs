//! How an action's process is started.
//!
//! This module used to be called `sandbox` and used to try to be one: a fresh
//! directory per action holding read-only copies of its declared inputs, and a
//! `sandbox-exec` profile denying the network. Both are gone, deliberately, and
//! the reason is the shape of this language rather than a compromise about
//! effort.
//!
//! **Hermeticity here is a property of the type system.** Every ambient read is
//! a `$host_*` intrinsic; only an entry is handed its platform's host, and
//! only a `platform.buri` may import `platform/host`; a test's capabilities are fakes the runner injects. A library
//! or a test source has no *name* for the environment, the clock, the
//! filesystem, or the network, so there is nothing for an OS confinement to
//! confine.
//!
//! One action does run a program a repository wrote: a `generators` tool. It is
//! bounded by the same thing, one level up. A generator is a Buri binary whose
//! `main` names `Stdin` and `Stdout` and nothing else, so it has no name for
//! the clock or the filesystem either, and what it produces is a function of
//! the line the build wrote to it.
//!
//! What OS confinement would have bought is a second opinion about *toolchain*
//! bugs: an intrinsic that leaked something it should not. It would have bought
//! that on macOS only, for writes and the network only, and not for reads at
//! all — a profile tight enough to deny reads also denies the JavaScript
//! runtime its own binary. A partial second opinion on one platform is not
//! worth a mechanism that has to be maintained, probed, and explained, and it
//! is not what catches that class of bug: the reject corpus and
//! `--check-reproducible` are.
//!
//! What remains is about **determinism**, which is a different property and the
//! one the cache depends on:
//!
//! - **An explicit environment.** `env_clear`, then exactly two constants:
//!   `TZ=UTC` and `SOURCE_DATE_EPOCH=0`. Not to hide the parent's environment
//!   from a program that could read it — nothing in an action can — but so that
//!   the same action produces the same bytes on a machine set to a different
//!   time zone or carrying a different `LANG`.
//! - **A frozen clock.** [`FIXED_CLOCK_JS`], spliced into the action's script.
//!   Belt and braces against a runtime regression, and what makes a
//!   reproducibility check meaningful for a suite: two runs of one suite
//!   produce the same record rather than two records differing in a timing
//!   field.
//!
//! Every process `buri` starts goes through [`start`], so that a child never
//! inherits an executable still open for writing ([`FORKS`] says why).

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{PoisonError, RwLock};
use std::time::Duration;

/// JavaScript spliced into an action's script, after the runtime is defined and
/// before the action runs.
///
/// Every override is guarded, because the minifier drops what the program does
/// not reach: a suite that never asks the time carries no host clock, and
/// assigning to a name that was dropped would be a `ReferenceError` in module
/// code. A guard that finds nothing has nothing to freeze.
///
/// Nothing here **declares** a name at module scope, for the same reason read
/// from the other side: this text is spliced after the generator has run, so
/// the minifier cannot know about it, and a `var` beside a mangled `let` of the
/// same name is a `SyntaxError` before a line of either runs. The random seed
/// is therefore a closure's local.
pub const FIXED_CLOCK_JS: &str = concat!(
    "// The action's clock: 1970-01-01T00:00:00Z, frozen.\n",
    "try{Date.now=function(){return 0;};}catch(e){}\n",
    "try{if(typeof $host_HostClock_nowMilliseconds===\"function\")",
    "$host_HostClock_nowMilliseconds=function(){return 0;};}catch(e){}\n",
    // Replaced rather than left alone: the runtime's own `sleepMilliseconds` waits
    // on a real timer, which a frozen `Date.now` does not shorten by a
    // millisecond. Where no time elapses, sleeping for it takes no time.
    //
    // The replacement is not `async`, and does not need to be: its callers
    // `await` it, and `await 0` is `0`.
    "try{if(typeof $host_HostClock_sleepMilliseconds===\"function\")",
    "$host_HostClock_sleepMilliseconds=function(){return 0;};}catch(e){}\n",
    // The other clock. It never goes backwards and it is not the wall clock,
    // but it is still a reading that differs between two runs, so an action
    // that stamps one would not reproduce. Frozen at zero like the rest.
    "try{if(typeof $host_HostClock_monotonicNanoseconds===\"function\")",
    "$host_HostClock_monotonicNanoseconds=function(){return 0n;};}catch(e){}\n",
    // The seed lives inside the closure rather than in a module-scope `var`.
    // This text is spliced *after* the generator has run, so the minifier never
    // sees it and cannot keep its own names away from one declared here — and
    // its mangled globals are short `$`-prefixed names, of which `$r` is one it
    // reaches once a program is large enough. A name nothing declares is a name
    // nothing can collide with.
    "try{Math.random=(function(){var r=1;return function(){",
    "r=(r*1103515245+12345)&0x7fffffff;return r/0x80000000;};})();}catch(e){}\n",
);

/// The fixed instant, as `SOURCE_DATE_EPOCH` spells it.
pub const SOURCE_DATE_EPOCH: &str = "0";

/// The command that runs `program` for an action.
///
/// `None` when the program cannot be resolved to an absolute path, which is the
/// caller's cue to say "install a JavaScript runtime" rather than to spawn
/// something and misreport what went wrong.
pub fn command(program: &str) -> Option<Command> {
    resolve(program).map(|exe| command_at(&exe))
}

/// The command that runs the executable at `exe` for an action.
pub fn command_at(exe: &Path) -> Command {
    let mut cmd = Command::new(exe);
    // Cleared, then exactly two constants. Both are the clock; neither is
    // inherited.
    cmd.env_clear();
    cmd.env("TZ", "UTC");
    cmd.env("SOURCE_DATE_EPOCH", SOURCE_DATE_EPOCH);
    // Only during `buri test --coverage`: where a test process writes its counts.
    if let Some(dir) = crate::build::coverage::raw_dir() {
        cmd.env(crate::build::coverage::VARIABLE, dir);
    }
    cmd
}

/// `bun` -> `/usr/local/bin/bun`, using the parent's `PATH`.
///
/// Done here, before the environment is cleared, because a child with no `PATH`
/// cannot look a program up and a child with a `PATH` does not have an explicit
/// environment. Resolving in the parent is the only way to have both.
pub fn resolve(program: &str) -> Option<PathBuf> {
    let candidate = Path::new(program);
    if candidate.is_absolute() {
        return candidate.is_file().then(|| candidate.to_path_buf());
    }
    if program.contains(std::path::MAIN_SEPARATOR) {
        return std::fs::canonicalize(candidate).ok();
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(program))
        .find(|p| p.is_file())
}

/// Held shared while an executable is open for writing, and alone while a
/// process starts.
///
/// On Linux, `exec` fails with `ETXTBSY` while any process holds the file open
/// for writing. Close-on-exec closes a descriptor at the child's `exec`, not
/// at its `fork`. So if one thread is writing a test binary when another forks
/// a linker, the child holds the binary open until it execs, and running the
/// binary in that window fails with `Text file busy`. `buri test` writes and
/// runs suites on a pool of threads, so the window is open all the time.
///
/// [`start`] holds the lock alone across `Command::spawn`, which returns only
/// once the child has exec'd. Writes take it shared, so they never wait for
/// each other. Go guards its forks the same way.
///
/// macOS has no such rule, and its `exec` of a fresh binary waits for a
/// signature check, which would hold up every other start. So there, [`start`]
/// holds the lock shared and writes don't take it. Only [`start_alone`] holds
/// it alone, for the reason it gives.
static FORKS: RwLock<()> = RwLock::new(());

const GUARDS_FORKS: bool = !cfg!(target_os = "macos");

/// Runs `write` with no process starting until it returns.
///
/// Open, write and close the executable inside `write`. Renaming it or setting
/// its mode can happen outside, since neither holds it open.
pub fn writing_executable<T>(write: impl FnOnce() -> T) -> T {
    let _shared = GUARDS_FORKS.then(|| FORKS.read().unwrap_or_else(PoisonError::into_inner));
    write()
}

/// How many times [`start`] tries again after `ETXTBSY`.
///
/// The variable a JavaScript runtime `buri` starts reads the signals it
/// passes on from: their numbers, comma-separated.
///
/// A native program is exec'd with the dispositions `buri` was started with,
/// so a child it starts inherits each signal it was started ignoring. Bun and
/// node give their own children the default of every signal, and bun takes
/// over some before a program runs, so the program can't read them itself.
/// `buri` reads them for it, before it takes any signal of its own.
pub const IGNORED_SIGNALS: &str = "BURI_IGNORED_SIGNALS";

/// The signals `buri` was started ignoring, as [`IGNORED_SIGNALS`] spells
/// them; empty for none.
static IGNORED: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Reads which signals this process was started ignoring. Called once, first
/// thing in `main`, before anything of `buri`'s takes a signal.
///
/// `SIGPIPE` is left out: Rust ignores it in every program it starts, and a
/// native child gets its default whatever its program has.
pub fn note_ignored_signals() {
    unsafe extern "C" {
        fn sigaction(sig: i32, act: *const u8, old: *mut u64) -> i32;
    }
    const SIGPIPE: i32 = 13;
    const SIG_IGN: u64 = 1;
    let ignored = (1..32)
        .filter(|&sig| sig != SIGPIPE)
        .filter(|&sig| {
            // Larger than `struct sigaction` on both platforms, each of which
            // starts it with the handler.
            let mut old = [0u64; 32];
            // SAFETY: a null `act` only reads the disposition, into a buffer
            // larger than what the call writes.
            let read = unsafe { sigaction(sig, std::ptr::null(), old.as_mut_ptr()) };
            read == 0 && old[0] == SIG_IGN
        })
        .map(|sig| sig.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let _ = IGNORED.set(ignored);
}

/// Whether `buri` was started ignoring `sig`.
pub fn started_ignoring(sig: i32) -> bool {
    IGNORED
        .get()
        .is_some_and(|all| all.split(',').any(|n| n == sig.to_string()))
}

/// Tells the JavaScript runtime `command` starts which signals to pass on to
/// the program's children.
pub fn pass_ignored_signals(command: &mut Command) -> &mut Command {
    if let Some(ignored) = IGNORED.get().filter(|all| !all.is_empty()) {
        command.env(IGNORED_SIGNALS, ignored);
    }
    command
}

/// A backstop for descriptors [`FORKS`] can't see, such as another process's.
/// The waits double from 1 ms, about half a second in all.
const BUSY_RETRIES: u32 = 9;

/// Starts `command` under [`FORKS`], retrying `ETXTBSY` [`BUSY_RETRIES`] times.
pub fn start(command: &mut Command) -> std::io::Result<Child> {
    start_holding(command, GUARDS_FORKS)
}

/// [`start`], with no other process starting at the same time on any
/// platform. For a process that must not hold another's pipes.
///
/// macOS has no `pipe2`. The standard library makes a pipe, then marks both
/// ends close-on-exec in a second call. A process that another thread starts
/// between the two inherits both ends. A tool process answers requests until
/// its input ends. So a tool that inherited the write end of another tool's
/// input kept that tool from ever reaching the end, and the build waited for
/// both forever. Pipes are made inside `Command::spawn`, and every other start
/// holds [`FORKS`] at least shared. So while this one holds it alone, no pipe
/// is half made, and the process it starts inherits only its own streams.
/// Its own pipes are made under the lock too, so no other process inherits
/// them.
///
/// The lock can't see descriptors `buri` itself was started with: a shell's,
/// or a pipe its parent was making at the time. So the child marks every
/// descriptor past its three streams close-on-exec before it execs.
pub fn start_alone(command: &mut Command) -> std::io::Result<Child> {
    use std::os::unix::process::CommandExt as _;
    unsafe extern "C" {
        fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    }
    const F_SETFD: i32 = 2;
    const FD_CLOEXEC: i32 = 1;
    // Listed here, since listing allocates. A descriptor opened after this is
    // close-on-exec already: every pipe is made under the lock.
    let highest = std::fs::read_dir("/dev/fd")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<i32>().ok())
        .max()
        .unwrap_or(2);
    // SAFETY: `fcntl` is on POSIX's async-signal-safe list, the whole of what
    // a `pre_exec` closure may call. Close-on-exec is a descriptor's only flag,
    // and a closed descriptor answers -1 and stays closed.
    unsafe {
        command.pre_exec(move || {
            for fd in 3..=highest {
                fcntl(fd, F_SETFD, FD_CLOEXEC);
            }
            Ok(())
        })
    };
    start_holding(command, true)
}

/// Starts one of `buri test`'s test runners: [`start`], in the process group
/// [`reaper`] kills once this process has ended, however it ended.
pub fn start_runner(command: &mut Command) -> std::io::Result<Child> {
    use std::os::unix::process::CommandExt as _;
    command.process_group(reaper()?);
    start(command)
}

/// A runner started with all three of its streams piped, and the streams.
pub struct Piped {
    pub child: Child,
    pub stdin: std::process::ChildStdin,
    pub stdout: std::process::ChildStdout,
    pub stderr: std::process::ChildStderr,
}

/// [`start_runner`] with every stream piped, handed back beside the child.
pub fn start_piped_runner(command: &mut Command) -> std::io::Result<Piped> {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = start_runner(command)?;
    match (child.stdin.take(), child.stdout.take(), child.stderr.take()) {
        (Some(stdin), Some(stdout), Some(stderr)) => Ok(Piped {
            child,
            stdin,
            stdout,
            stderr,
        }),
        _ => Err(std::io::Error::other("a runner started without its pipes")),
    }
}

/// What [`reaper`] runs: it waits for its input to end, then kills its group.
const REAPER: &str = "while read -r _; do :; done; kill -s KILL 0";

/// The process group every test runner starts in, led by a shell that kills
/// it once this process ends, however it ends (buri-lang/buri#302).
///
/// Only this process holds the shell's input, so the input ends with it. A
/// signal handler would miss `SIGKILL`, and macOS has no parent-death signal.
fn reaper() -> std::io::Result<i32> {
    use std::os::unix::process::CommandExt as _;
    static STARTED: std::sync::OnceLock<Option<(i32, std::process::ChildStdin)>> =
        std::sync::OnceLock::new();
    let started = STARTED.get_or_init(|| {
        let mut shell = Command::new("/bin/sh");
        shell.args(["-c", REAPER]).process_group(0);
        shell
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // Alone, so no process started beside it inherits the write end.
        let mut child = start_alone(&mut shell).ok()?;
        Some((i32::try_from(child.id()).ok()?, child.stdin.take()?))
    });
    started
        .as_ref()
        .map(|(group, _)| *group)
        .ok_or_else(|| std::io::Error::other("cannot start /bin/sh"))
}

fn start_holding(command: &mut Command, alone: bool) -> std::io::Result<Child> {
    let mut wait = Duration::from_millis(1);
    let mut retries = BUSY_RETRIES;
    loop {
        let started = {
            let _alone = alone.then(|| FORKS.write().unwrap_or_else(PoisonError::into_inner));
            let _beside = (!alone).then(|| FORKS.read().unwrap_or_else(PoisonError::into_inner));
            command.spawn()
        };
        match started {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && retries > 0 => {
                std::thread::sleep(wait);
                wait = wait.saturating_mul(2);
                retries = retries.saturating_sub(1);
            }
            started => {
                if started.is_ok() {
                    crate::build::counted::started(command.get_program());
                }
                return started;
            }
        }
    }
}

/// `Command::output` through [`start`]: empty stdin, both outputs captured.
pub fn output(command: &mut Command) -> std::io::Result<Output> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    finish(start(command)?)
}

/// `Child::wait_with_output`, charging the child to the profile's phase. An
/// output that is not piped reads as empty, as it does there.
pub fn finish(mut child: Child) -> std::io::Result<Output> {
    if !crate::profile::enabled() {
        return child.wait_with_output();
    }
    // `wait_with_output` drains and reaps in one call. Profiling has to read
    // the child's counters in between, so it drains here.
    use std::io::Read as _;
    drop(child.stdin.take());
    let reading_err = child.stderr.take().map(|mut errors| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = errors.read_to_end(&mut bytes);
            bytes
        })
    });
    let mut stdout = Vec::new();
    child
        .stdout
        .take()
        .map(|mut out| out.read_to_end(&mut stdout))
        .transpose()?;
    let stderr = reading_err
        .map(|reading| reading.join().unwrap_or_default())
        .unwrap_or_default();
    crate::profile::reaped(child.id());
    Ok(Output {
        status: child.wait()?,
        stdout,
        stderr,
    })
}

/// [`finish`] with a deadline: `None` once `limit` has passed with the child
/// still running, which kills and reaps it.
///
/// The wait blocks rather than polls. A thread reads the output to its end and
/// then waits for the child to exit *without reaping it*, and this thread waits
/// for that thread's word or for the deadline, whichever comes first. Only this
/// thread reaps, so the pid a kill names is still the child's. Both outputs are
/// read as the child writes them, so a child that writes more than a pipe holds
/// never waits on a reader that isn't reading.
///
/// After a kill the readers are left to end on their own, once the pipes close:
/// a process the child started may hold them, and the wait is over anyway.
pub fn finish_within(mut child: Child, limit: Duration) -> std::io::Result<Option<Output>> {
    drop(child.stdin.take());
    let pid = child.id();
    let errors = child.stderr.take();
    let output = child.stdout.take();
    let reading_err = std::thread::spawn(move || read_all(errors));
    let (exited, ended) = std::sync::mpsc::channel();
    let reading_out = std::thread::spawn(move || {
        let bytes = read_all(output);
        exited_unreaped(pid);
        let _ = exited.send(());
        bytes
    });
    if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = ended.recv_timeout(limit) {
        let _ = child.kill();
        let _ = child.wait();
        return Ok(None);
    }
    let gone = || std::io::Error::other("a reader of a child's output panicked");
    let stdout = reading_out.join().map_err(|_| gone())??;
    let stderr = reading_err.join().map_err(|_| gone())??;
    Ok(Some(Output {
        status: child.wait()?,
        stdout,
        stderr,
    }))
}

/// Everything `pipe` holds until its end, or nothing for no pipe.
fn read_all(pipe: Option<impl std::io::Read>) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    pipe.map(|mut p| p.read_to_end(&mut bytes)).transpose()?;
    Ok(bytes)
}

/// Returns once child `pid` has exited, leaving it for its `Child` to reap.
fn exited_unreaped(pid: u32) {
    unsafe extern "C" {
        fn waitid(idtype: i32, id: u32, info: *mut [u64; 16], options: i32) -> i32;
    }
    const P_PID: i32 = 1;
    const WEXITED: i32 = 4;
    #[cfg(target_os = "macos")]
    const WNOWAIT: i32 = 0x20;
    #[cfg(not(target_os = "macos"))]
    const WNOWAIT: i32 = 0x0100_0000;
    let mut info = [0u64; 16];
    // SAFETY: `info` is 128 bytes, the size of Linux's `siginfo_t` and more
    // than macOS's 104. A failure means there is no child to wait for: the
    // handlers buri installs are `signal`'s, which restart an interrupted wait.
    let _ = unsafe { waitid(P_PID, pid, &mut info, WEXITED | WNOWAIT) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fixed_clock_freezes_every_source_of_time() {
        // A change to the runtime that renames one of these leaves the guard
        // finding nothing and the clock running, which is exactly the silent
        // failure this names.
        for name in [
            "Date.now",
            "$host_HostClock_nowMilliseconds",
            "$host_HostClock_sleepMilliseconds",
            "$host_HostClock_monotonicNanoseconds",
            "Math.random",
        ] {
            assert!(
                FIXED_CLOCK_JS.contains(name),
                "the fixed clock does not freeze {name}"
            );
        }
    }

    #[test]
    fn an_absolute_program_resolves_to_itself_and_a_missing_one_to_nothing() {
        assert_eq!(
            resolve("/usr/bin/true"),
            Some(PathBuf::from("/usr/bin/true"))
        );
        assert_eq!(resolve("/no/such/program"), None);
        assert_eq!(resolve("buri-does-not-ship-this"), None);
    }

    /// The environment is exactly the two constants that are the clock, and
    /// `get_envs` reports the overrides on top of a cleared environment — so
    /// this is the child's whole environment rather than a subset of it.
    #[test]
    fn a_spawned_action_carries_no_inherited_variable() {
        let cmd = command("/usr/bin/true").expect("/usr/bin/true resolves");
        let vars: Vec<String> = cmd
            .get_envs()
            .filter_map(|(k, v)| v.map(|_| k.to_string_lossy().to_string()))
            .collect();
        assert_eq!(
            vars.len(),
            2,
            "an action's environment holds more than the clock: {vars:?}"
        );
        assert!(vars.contains(&"TZ".to_string()));
        assert!(vars.contains(&"SOURCE_DATE_EPOCH".to_string()));
    }
}
