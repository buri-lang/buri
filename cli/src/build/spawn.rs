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
    let started = retrying_busy(|| {
        let _alone = GUARDS_FORKS.then(|| FORKS.write().unwrap_or_else(PoisonError::into_inner));
        let _beside = (!GUARDS_FORKS).then(|| FORKS.read().unwrap_or_else(PoisonError::into_inner));
        command.spawn()
    });
    if started.is_ok() {
        crate::build::counted::started(command.get_program());
    }
    started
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
/// time), or a pipe a test harness in this process is making. So the process
/// gets none past its three streams ([`spawned_with_its_streams_alone`],
/// [`marked_while_starting`]).
///
/// The process reads `command`'s program, arguments, variables and
/// directory, and `shape` for the rest: its input is always piped.
pub fn start_alone(command: &mut Command, shape: Shape) -> std::io::Result<Alone> {
    use std::os::unix::process::CommandExt as _;
    let piped = |on: bool| if on { Stdio::piped() } else { Stdio::null() };
    command
        .stdin(Stdio::piped())
        .stdout(piped(shape.output))
        .stderr(piped(shape.errors));
    if let Some(group) = shape.group {
        command.process_group(group);
    }
    if !shape.inherits_env {
        // `env_clear` drops the variables set so far too.
        let vars: Vec<_> = command
            .get_envs()
            .filter_map(|(name, value)| Some((name.to_os_string(), value?.to_os_string())))
            .collect();
        command.env_clear().envs(vars);
    }
    #[cfg(target_os = "macos")]
    let started = spawned_with_its_streams_alone(command, shape);
    #[cfg(not(target_os = "macos"))]
    let started = marked_while_starting(command).map(Alone::from);
    if started.is_ok() {
        crate::build::counted::started(command.get_program());
    }
    started
}

/// What [`start_alone`] needs to know of a process that a `Command` doesn't
/// say.
#[derive(Clone, Copy)]
pub struct Shape {
    /// Whether it gets `buri`'s environment beneath the command's variables,
    /// or those alone.
    pub inherits_env: bool,
    /// Whether its standard output is piped, or `/dev/null`.
    pub output: bool,
    /// Whether its standard error is piped, or `/dev/null`.
    pub errors: bool,
    /// The process group it starts in, as `CommandExt::process_group` takes
    /// it; `None` for `buri`'s.
    pub group: Option<i32>,
}

/// A process [`start_alone`] started: what a [`Child`] holds, for a start
/// the standard library doesn't make. [`Alone::wait`] takes it, so a process
/// is reaped once and never signalled after.
pub struct Alone {
    pid: u32,
    pub stdin: Option<std::process::ChildStdin>,
    pub stdout: Option<std::process::ChildStdout>,
    pub stderr: Option<std::process::ChildStderr>,
}

unsafe extern "C" {
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    fn kill(pid: i32, sig: i32) -> i32;
}

impl Alone {
    pub fn id(&self) -> u32 {
        self.pid
    }

    /// `Child::kill`, of a process not yet reaped.
    pub fn kill(&mut self) -> std::io::Result<()> {
        const SIGKILL: i32 = 9;
        let pid = i32::try_from(self.pid).map_err(std::io::Error::other)?;
        // SAFETY: a child this process started and hasn't reaped.
        match unsafe { kill(pid, SIGKILL) } {
            0 => Ok(()),
            _ => Err(std::io::Error::last_os_error()),
        }
    }

    /// `Child::wait`: closes the process's input, then reaps it.
    ///
    /// No retry on `EINTR`: `buri` installs its handlers with `signal`, which
    /// restarts an interrupted `waitpid` on macOS and with glibc alike.
    pub fn wait(mut self) -> std::io::Result<std::process::ExitStatus> {
        use std::os::unix::process::ExitStatusExt as _;
        drop(self.stdin.take());
        let pid = i32::try_from(self.pid).map_err(std::io::Error::other)?;
        let mut raw = 0;
        // SAFETY: writes the status of a child this process started.
        let reaped = unsafe { waitpid(pid, &mut raw, 0) };
        (reaped == pid)
            .then(|| std::process::ExitStatus::from_raw(raw))
            .ok_or_else(std::io::Error::last_os_error)
    }
}

impl From<Child> for Alone {
    /// Takes over `child`, which the standard library leaves unreaped when
    /// dropped.
    fn from(mut child: Child) -> Alone {
        Alone {
            pid: child.id(),
            stdin: child.stdin.take(),
            stdout: child.stdout.take(),
            stderr: child.stderr.take(),
        }
    }
}

/// [`start_alone`] on macOS: `posix_spawn` with
/// `POSIX_SPAWN_CLOEXEC_DEFAULT`, so the process gets its three streams and
/// no other descriptor, whatever another thread is making at the time.
///
/// Marking the descriptors in the parent leaves a moment between the marking
/// and the start, and marking them in the child between `fork` and `exec`
/// makes the start a `fork`: that copies this process's page tables, and
/// every page `buri` writes afterwards faults once, about 50M instructions
/// a start in a large build. The standard library has no way to ask for the
/// flag, so the start is made here.
#[cfg(target_os = "macos")]
fn spawned_with_its_streams_alone(command: &Command, shape: Shape) -> std::io::Result<Alone> {
    use std::ffi::{CString, OsStr};
    use std::os::fd::{AsRawFd as _, OwnedFd};
    use std::os::unix::ffi::OsStrExt as _;
    let text = |s: &OsStr| CString::new(s.as_bytes()).map_err(std::io::Error::other);
    let program = text(command.get_program())?;
    let argv = std::iter::once(Ok(program.clone()))
        .chain(command.get_args().map(text))
        .collect::<std::io::Result<Vec<_>>>()?;
    let mut vars: std::collections::BTreeMap<_, _> = if shape.inherits_env {
        std::env::vars_os().collect()
    } else {
        Default::default()
    };
    for (name, value) in command.get_envs() {
        match value {
            Some(value) => vars.insert(name.to_os_string(), value.to_os_string()),
            None => vars.remove(name),
        };
    }
    let envp = vars
        .into_iter()
        .map(|(mut var, value)| {
            var.push("=");
            var.push(value);
            text(&var)
        })
        .collect::<std::io::Result<Vec<_>>>()?;
    let dir = command
        .get_current_dir()
        .map(|dir| text(dir.as_os_str()))
        .transpose()?;
    let _alone = FORKS.write().unwrap_or_else(PoisonError::into_inner);
    let null = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/null")?;
    let (input, ours) = std::io::pipe()?;
    let piped = |on: bool| on.then(std::io::pipe).transpose();
    let (output, errors) = (piped(shape.output)?, piped(shape.errors)?);
    let child_end = |end: Option<&(std::io::PipeReader, std::io::PipeWriter)>| {
        end.map_or(null.as_raw_fd(), |(_, theirs)| theirs.as_raw_fd())
    };
    let streams = [
        input.as_raw_fd(),
        child_end(output.as_ref()),
        child_end(errors.as_ref()),
    ];
    let pid = posix::start(
        &program,
        &argv,
        &envp,
        streams,
        &[],
        shape.group,
        dir.as_deref(),
    )
    .map_err(std::io::Error::from_raw_os_error)?;
    let ours_of = |end: Option<(std::io::PipeReader, std::io::PipeWriter)>| {
        end.map(|(reader, _)| OwnedFd::from(reader))
    };
    Ok(Alone {
        pid,
        stdin: Some(OwnedFd::from(ours).into()),
        stdout: ours_of(output).map(Into::into),
        stderr: ours_of(errors).map(Into::into),
    })
}

/// `posix_spawn` with `POSIX_SPAWN_CLOEXEC_DEFAULT`, for [`start_alone`] and
/// the test launcher (`launcher.rs`).
#[cfg(target_os = "macos")]
pub mod posix {
    use std::ffi::{c_char, c_void, CStr, CString};
    use std::os::fd::RawFd;

    unsafe extern "C" {
        fn posix_spawnattr_init(attr: *mut *mut c_void) -> i32;
        fn posix_spawnattr_destroy(attr: *mut *mut c_void) -> i32;
        fn posix_spawnattr_setflags(attr: *mut *mut c_void, flags: i16) -> i32;
        fn posix_spawnattr_setpgroup(attr: *mut *mut c_void, group: i32) -> i32;
        fn posix_spawnattr_setsigmask(attr: *mut *mut c_void, mask: *const u32) -> i32;
        fn posix_spawnattr_setsigdefault(attr: *mut *mut c_void, set: *const u32) -> i32;
        fn posix_spawn_file_actions_init(actions: *mut *mut c_void) -> i32;
        fn posix_spawn_file_actions_destroy(actions: *mut *mut c_void) -> i32;
        fn posix_spawn_file_actions_adddup2(actions: *mut *mut c_void, fd: i32, to: i32) -> i32;
        fn posix_spawn_file_actions_addinherit_np(actions: *mut *mut c_void, fd: i32) -> i32;
        fn posix_spawn_file_actions_addchdir_np(
            actions: *mut *mut c_void,
            path: *const c_char,
        ) -> i32;
        fn posix_spawn(
            pid: *mut i32,
            path: *const c_char,
            actions: *const *mut c_void,
            attr: *const *mut c_void,
            argv: *const *const c_char,
            envp: *const *const c_char,
        ) -> i32;
    }

    const POSIX_SPAWN_SETPGROUP: i16 = 0x02;
    const POSIX_SPAWN_SETSIGDEF: i16 = 0x04;
    const POSIX_SPAWN_SETSIGMASK: i16 = 0x08;
    /// Only the descriptors the file actions name reach the process.
    const POSIX_SPAWN_CLOEXEC_DEFAULT: i16 = 0x4000;
    const SIGPIPE: u32 = 13;
    const EINVAL: i32 = 22;

    /// Starts `program` with `argv` (its first is the program) and exactly
    /// the variables `envp`, `streams` as its descriptors 0 to 2, `kept`
    /// inherited as they are, and no other descriptor: in process `group`
    /// (`Some(0)` for one of its own) and directory `dir`, with an empty
    /// signal mask and `SIGPIPE`'s default, as the standard library starts
    /// one. Its pid, or the error number.
    pub fn start(
        program: &CStr,
        argv: &[CString],
        envp: &[CString],
        streams: [RawFd; 3],
        kept: &[RawFd],
        group: Option<i32>,
        dir: Option<&CStr>,
    ) -> Result<u32, i32> {
        let pointers = |all: &[CString]| -> Vec<*const c_char> {
            all.iter()
                .map(|a| a.as_ptr())
                .chain(std::iter::once(std::ptr::null()))
                .collect()
        };
        let (argv, envp) = (pointers(argv), pointers(envp));
        let mut attr = std::ptr::null_mut();
        let mut actions = std::ptr::null_mut();
        let empty: u32 = 0;
        let pipe: u32 = 1 << (SIGPIPE - 1);
        let grouped = if group.is_some() {
            POSIX_SPAWN_SETPGROUP
        } else {
            0
        };
        let mut pid = 0;
        // SAFETY: each object is set up before use and torn down after; the
        // strings and their arrays outlive the call.
        let failed = unsafe {
            posix_spawnattr_init(&mut attr);
            posix_spawn_file_actions_init(&mut actions);
            posix_spawnattr_setflags(
                &mut attr,
                grouped
                    | POSIX_SPAWN_SETSIGDEF
                    | POSIX_SPAWN_SETSIGMASK
                    | POSIX_SPAWN_CLOEXEC_DEFAULT,
            );
            posix_spawnattr_setpgroup(&mut attr, group.unwrap_or(0));
            posix_spawnattr_setsigmask(&mut attr, &empty);
            posix_spawnattr_setsigdefault(&mut attr, &pipe);
            for (to, fd) in (0..).zip(streams) {
                posix_spawn_file_actions_adddup2(&mut actions, fd, to);
            }
            for &fd in kept {
                posix_spawn_file_actions_addinherit_np(&mut actions, fd);
            }
            if let Some(dir) = dir {
                posix_spawn_file_actions_addchdir_np(&mut actions, dir.as_ptr());
            }
            let failed = posix_spawn(
                &mut pid,
                program.as_ptr(),
                &actions,
                &attr,
                argv.as_ptr(),
                envp.as_ptr(),
            );
            posix_spawn_file_actions_destroy(&mut actions);
            posix_spawnattr_destroy(&mut attr);
            failed
        };
        match failed {
            0 => u32::try_from(pid).map_err(|_| EINVAL),
            errno => Err(errno),
        }
    }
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
    unsafe extern "C" {
        fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    }
    const F_GETFD: i32 = 1;
    const F_SETFD: i32 = 2;
    const FD_CLOEXEC: i32 = 1;
    // Listed here, since listing allocates.
    let highest = std::fs::read_dir("/dev/fd")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<i32>().ok())
        .max()
        .unwrap_or(2);
    retrying_busy(|| {
        let _alone = FORKS.write().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: `fcntl` only reads and sets descriptor flags, of which
        // close-on-exec is the only one. A closed descriptor answers -1 to
        // each call and stays closed.
        let flags: Vec<i32> = (3..=highest)
            .map(|fd| unsafe { fcntl(fd, F_GETFD) })
            .collect();
        for fd in 3..=highest {
            // SAFETY: as above.
            unsafe { fcntl(fd, F_SETFD, FD_CLOEXEC) };
        }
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
    static STARTED: std::sync::OnceLock<Option<(i32, std::process::ChildStdin)>> =
        std::sync::OnceLock::new();
    let started = STARTED.get_or_init(|| {
        let mut shell = Command::new("/bin/sh");
        shell.args(["-c", REAPER]);
        let shape = Shape {
            inherits_env: true,
            output: false,
            errors: false,
            group: Some(0),
        };
        // Alone, so no process started beside it inherits the write end.
        let mut child = start_alone(&mut shell, shape).ok()?;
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
        if !in_a_process_of_its_own("a_process_started_alone_holds_no_pipe_made_beside_it") {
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
                let shape = Shape {
                    inherits_env: true,
                    output: false,
                    errors: false,
                    group: None,
                };
                start_alone(&mut Command::new("/bin/cat"), shape)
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

    /// Whether this is the copy of test `name` that [`in_a_process_of_its_own`]
    /// started. Otherwise runs that copy, alone in a process of this test
    /// binary, checks it passed, and answers `false`.
    fn in_a_process_of_its_own(name: &str) -> bool {
        const ALONE: &str = "BURI_SPAWN_TEST_ALONE";
        if std::env::var_os(ALONE).is_some() {
            return true;
        }
        let out = Command::new(std::env::current_exe().expect("this test binary"))
            .args([
                "--exact",
                &format!("build::spawn::tests::{name}"),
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
        false
    }

    /// **Starting a process alone costs this process no fault per page it
    /// holds.** A start through `fork` shares every page with the child until
    /// its `exec`, and each page written afterwards faults once: in a build
    /// holding a gigabyte, about 50M instructions a start. Here 64 MB written
    /// before and after a start would fault at least 4,096 times again (one
    /// per 16 KB page); a start that doesn't fork faults a few dozen times.
    ///
    /// In a process of its own, since every thread's faults count.
    #[test]
    fn a_process_started_alone_costs_no_fault_per_page_held() {
        if !in_a_process_of_its_own("a_process_started_alone_costs_no_fault_per_page_held") {
            return;
        }
        let mut held = vec![0u8; 64 << 20];
        let write = |held: &mut [u8]| held.iter_mut().step_by(4096).for_each(|b| *b += 1);
        write(&mut held);
        let before = crate::profile::page_faults();
        let shape = Shape {
            inherits_env: false,
            output: false,
            errors: false,
            group: None,
        };
        let started =
            start_alone(&mut Command::new("/usr/bin/true"), shape).expect("/usr/bin/true starts");
        let status = started.wait().expect("/usr/bin/true ends");
        write(&mut held);
        let faults = crate::profile::page_faults().saturating_sub(before);
        assert!(status.success(), "/usr/bin/true {status}");
        assert!(
            faults < 1024,
            "a start and a write of 64 MB took {faults} page faults"
        );
        assert_eq!(held[0], 2);
    }
}
