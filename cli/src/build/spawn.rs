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
    start_holding(command, GUARDS_FORKS, Command::spawn)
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
/// `buri` makes is half made, and the process it starts inherits only its own
/// streams. Its own pipes are made under the lock too, so no other process
/// inherits them.
///
/// The lock can't see descriptors made by code that doesn't take it: those
/// `buri` was started with (a shell's, or a pipe its parent was making at the
/// time), or a pipe a test harness in this process is making. So every
/// descriptor past the three streams is marked close-on-exec as well
/// ([`marked_by_the_child`], [`marked_while_starting`]).
pub fn start_alone(command: &mut Command) -> std::io::Result<Child> {
    #[cfg(target_os = "macos")]
    return marked_by_the_child(command);
    #[cfg(not(target_os = "macos"))]
    return marked_while_starting(command);
}

/// `fcntl`'s calls and flags, for marking a descriptor close-on-exec.
mod descriptors {
    unsafe extern "C" {
        pub fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    }
    pub const F_SETFD: i32 = 2;
    pub const FD_CLOEXEC: i32 = 1;

    /// Marks `fd` close-on-exec, the only flag a descriptor has. A closed
    /// descriptor answers -1 and stays closed.
    pub fn mark(fd: i32) {
        // SAFETY: `fcntl` only sets descriptor flags, and is
        // async-signal-safe.
        unsafe { fcntl(fd, F_SETFD, FD_CLOEXEC) };
    }
}

/// [`start_alone`] on macOS: the child marks every descriptor past the three
/// streams close-on-exec, between its fork and its exec.
///
/// A pipe another thread makes without [`FORKS`] can be half made at any
/// moment, and marking in the parent always leaves a moment between the
/// marking and the fork. The child's table is a copy taken at the fork, so
/// nothing changes it while the child marks. The cost is that the standard
/// library forks rather than spawns, which copies this process's page tables
/// once a start; a resident linker or a tool process is started once and kept.
///
/// The child lists its descriptors with `proc_pidinfo` into a buffer made
/// here, since a child between fork and exec may not allocate. A list that
/// fills the buffer may be cut short, and one that failed is empty, so then
/// every descriptor the table can hold is marked as well. The child's code
/// has no branches: a coverage counter it bumps is gone at its exec.
#[cfg(target_os = "macos")]
fn marked_by_the_child(command: &mut Command) -> std::io::Result<Child> {
    use std::os::unix::process::CommandExt as _;
    unsafe extern "C" {
        fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut u8, size: i32) -> i32;
        fn getpid() -> i32;
        fn getdtablesize() -> i32;
    }
    const PROC_PIDLISTFDS: i32 = 1;
    /// `struct proc_fdinfo`: the descriptor, then its type.
    type Listed = [i32; 2];
    // SAFETY: a null buffer only asks for the size the list needs.
    let needed = unsafe { proc_pidinfo(getpid(), PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
    let entries = usize::try_from(needed)
        .unwrap_or(0)
        .div_ceil(size_of::<Listed>())
        .saturating_add(1024);
    let mut listed: Vec<Listed> = vec![[0; 2]; entries];
    let bytes = i32::try_from(entries.saturating_mul(size_of::<Listed>())).unwrap_or(i32::MAX);
    // SAFETY: as `proc_pidinfo` below.
    let table = unsafe { getdtablesize() };
    // SAFETY: the closure calls only `getpid`, `proc_pidinfo`, which fills at
    // most `bytes` of the buffer, and `fcntl`, and allocates nothing.
    unsafe {
        command.pre_exec(move || {
            let filled = proc_pidinfo(
                getpid(),
                PROC_PIDLISTFDS,
                0,
                listed.as_mut_ptr().cast(),
                bytes,
            );
            let count = usize::try_from(filled)
                .unwrap_or(0)
                .checked_div(size_of::<Listed>())
                .unwrap_or(0);
            // A stream, 0 to 2, is marked as 3 instead, which its own entry
            // marks too when it is open.
            listed
                .iter()
                .take(count)
                .for_each(|&[fd, _]| descriptors::mark(fd.max(3)));
            let cut_short = !(1..bytes).contains(&filled);
            (3..table)
                .take(usize::from(cut_short).saturating_mul(usize::MAX))
                .for_each(descriptors::mark);
            Ok(())
        })
    };
    start_holding(command, true, Command::spawn)
}

/// [`start_alone`] where pipes are made close-on-exec in one call: every
/// descriptor past the three streams is marked close-on-exec under the lock,
/// for the start alone, and then put back as it was. A descriptor opened
/// after the listing is close-on-exec already. Marking them in the child
/// instead would make the standard library fork this whole process rather
/// than spawn. `buri` never closes a descriptor it was started with, so each
/// one put back is the one that was marked.
#[cfg(not(target_os = "macos"))]
fn marked_while_starting(command: &mut Command) -> std::io::Result<Child> {
    use descriptors::{fcntl, F_SETFD};
    const F_GETFD: i32 = 1;
    // Listed here, since listing allocates.
    let highest = std::fs::read_dir("/dev/fd")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<i32>().ok())
        .max()
        .unwrap_or(2);
    start_holding(command, true, |command| {
        // SAFETY: as [`descriptors::mark`].
        let flags: Vec<i32> = (3..=highest)
            .map(|fd| unsafe { fcntl(fd, F_GETFD) })
            .collect();
        (3..=highest).for_each(descriptors::mark);
        let started = command.spawn();
        for (fd, &flag) in (3..).zip(&flags) {
            // SAFETY: as above.
            unsafe { fcntl(fd, F_SETFD, flag) };
        }
        started
    })
}

/// Runs `make` with no other process starting meanwhile: a process it
/// starts inherits only what it hands that process. Like [`start_alone`], for
/// a start that keeps the descriptors `buri` was started with.
pub fn alone<T>(make: impl FnOnce() -> T) -> T {
    let _alone = FORKS.write().unwrap_or_else(PoisonError::into_inner);
    make()
}

/// Runs `make`, which makes pipes for a process another starts, as [`start`]
/// makes its own: beside other starts, never during [`alone`].
pub fn beside<T>(make: impl FnOnce() -> T) -> T {
    let _beside = FORKS.read().unwrap_or_else(PoisonError::into_inner);
    make()
}

/// What [`reaper`] runs: it waits for its input to end, then kills its group.
const REAPER: &str = "while read -r _; do :; done; kill -s KILL 0";

/// The process group every test runner starts in, led by a shell that kills
/// it once this process ends, however it ends (buri-lang/buri#302).
///
/// Only this process holds the shell's input, so the input ends with it. A
/// signal handler would miss `SIGKILL`, and macOS has no parent-death signal.
pub fn reaper() -> std::io::Result<i32> {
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

/// Runs `attempt`, a start, again while it fails with `ETXTBSY`, at most
/// [`BUSY_RETRIES`] times.
pub fn retrying_busy<T>(mut attempt: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let mut wait = Duration::from_millis(1);
    let mut retries = BUSY_RETRIES;
    loop {
        match attempt() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && retries > 0 => {
                std::thread::sleep(wait);
                wait = wait.saturating_mul(2);
                retries = retries.saturating_sub(1);
            }
            done => return done,
        }
    }
}

fn start_holding(
    command: &mut Command,
    alone: bool,
    spawn: impl Fn(&mut Command) -> std::io::Result<Child>,
) -> std::io::Result<Child> {
    let started = retrying_busy(|| {
        let _alone = alone.then(|| FORKS.write().unwrap_or_else(PoisonError::into_inner));
        let _beside = (!alone).then(|| FORKS.read().unwrap_or_else(PoisonError::into_inner));
        spawn(command)
    });
    if started.is_ok() {
        crate::build::counted::started(command.get_program());
    }
    started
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

/// Returns once child `pid` has exited, leaving it for its `Child` to reap.
pub fn exited_unreaped(pid: u32) {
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

    /// A process [`start_alone`] starts holds no pipe another thread of this
    /// process was making as it started: closing the pipe's last other write
    /// end reads as its end at once. The pipe is made not close-on-exec, as
    /// the standard library's is on macOS until its second call, while the
    /// start waits for [`FORKS`], and at a descriptor above every one open
    /// before.
    ///
    /// In a process of its own, since any other test starting a process
    /// while the pipe is half made would hold it too.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_process_started_alone_holds_no_pipe_made_beside_it() {
        const ALONE: &str = "BURI_SPAWN_TEST_ALONE";
        if std::env::var_os(ALONE).is_none() {
            let out = Command::new(std::env::current_exe().expect("this test binary"))
                .args([
                    "--exact",
                    "build::spawn::tests::a_process_started_alone_holds_no_pipe_made_beside_it",
                    "--test-threads=1",
                    "--nocapture",
                ])
                .env(ALONE, "1")
                .stdin(Stdio::null())
                .output()
                .expect("this test binary runs");
            let said = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(out.status.success(), "{said}");
            assert!(said.contains("1 passed"), "the test did not run:\n{said}");
            return;
        }
        unsafe extern "C" {
            fn pipe(fds: *mut i32) -> i32;
            fn close(fd: i32) -> i32;
            fn read(fd: i32, buf: *mut std::ffi::c_void, n: usize) -> isize;
            fn fcntl(fd: i32, cmd: i32, ...) -> i32;
        }
        const F_DUPFD: i32 = 0;
        const F_SETFL: i32 = 4;
        const O_NONBLOCK: i32 = 4;
        let (starter, ends) = beside(|| {
            let starter = std::thread::spawn(|| {
                let mut cat = Command::new("/bin/cat");
                cat.stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                start_alone(&mut cat)
            });
            std::thread::sleep(Duration::from_millis(200));
            let mut ends = [0i32; 2];
            // SAFETY: `pipe` writes two descriptors into `ends`.
            assert_eq!(unsafe { pipe(ends.as_mut_ptr()) }, 0);
            // SAFETY: `fcntl` duplicates a descriptor this test owns.
            let high = unsafe { fcntl(ends[1], F_DUPFD, 4000) };
            assert!(high >= 4000, "no descriptor from 4000 up");
            // SAFETY: the original write end is this test's own.
            unsafe { close(ends[1]) };
            (starter, [ends[0], high])
        });
        let mut cat = starter.join().expect("the start").expect("/bin/cat starts");
        // SAFETY: both ends are this test's own; the read is into one byte.
        let answer = unsafe {
            close(ends[1]);
            fcntl(ends[0], F_SETFL, O_NONBLOCK);
            let mut byte = 0u8;
            read(ends[0], (&raw mut byte).cast(), 1)
        };
        drop(cat.stdin.take());
        let _ = cat.wait();
        // SAFETY: as above.
        unsafe { close(ends[0]) };
        assert_eq!(answer, 0, "the started process holds the pipe's write end");
    }
}
