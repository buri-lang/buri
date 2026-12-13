//! Test runners started by a launcher process rather than by `buri` itself.
//!
//! Starting a process costs the starter for every descriptor it holds. Both
//! macOS's `posix_spawn` and a `fork` copy the starter's whole descriptor
//! table into the new process before `exec` drops the close-on-exec ones,
//! with or without `POSIX_SPAWN_CLOEXEC_DEFAULT`. `buri` holds a round's cache
//! entries open (`cache.rs`), a thousand and more in a large repository, so a
//! test process it started itself cost it about 3M instructions, where a
//! process holding a dozen descriptors pays 0.75M.
//!
//! So the first runner starts a launcher: this executable again, with
//! [`VARIABLE`] set. It holds its socket, the descriptors `buri` was started
//! with, and the pipes of the runners it is starting, and nothing else. `buri`
//! makes each runner's pipes and sends them over the socket with the command,
//! and the launcher starts the runner, reaps it, and says how it ended. It
//! exits once the socket ends, which is when `buri` does.
//!
//! A runner starts as one `buri` started itself would: in the process group
//! `spawn::reaper` ends with `buri`, with its three streams, the descriptors
//! `buri` was started with, the signals `buri` was started ignoring, an empty
//! signal mask, and `SIGPIPE`'s default.

use std::ffi::{OsStr, OsString};
use std::io::{PipeReader, PipeWriter, Read as _, Write as _};
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd, RawFd};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt as _;
use std::process::{Command, ExitStatus, Output, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

/// Set in the launcher's environment, to the process group its runners start
/// in: `main` serves as the launcher when it finds it.
pub const VARIABLE: &str = "BURI_LAUNCHER";

/// A request's fixed part: a tag, a request id or a pid, the argument and
/// environment counts, and the length of the fields that follow.
const ASKED: usize = 1 + 8 + 4 + 4 + 4;

/// A reply: a tag, a request id or a pid, a pid, an error number or a wait
/// status, then instructions and CPU nanoseconds.
const TOLD: usize = 1 + 8 + 4 + 4 + 8 + 8;

const START: u8 = 1;
const KILL: u8 = 2;
const STARTED: u8 = 1;
const EXITED: u8 = 2;

/// A runner the launcher started.
pub struct Runner {
    pid: u32,
}

/// `buri`'s ends of a runner's pipes.
pub struct Streams {
    /// `None` when the runner reads `buri`'s own standard input.
    pub stdin: Option<PipeWriter>,
    pub stdout: PipeReader,
    pub stderr: PipeReader,
}

/// What a start or a runner cost, beside its outcome.
#[derive(Clone, Copy)]
struct Cost {
    instructions: u64,
    cpu_ns: u64,
}

/// `buri`'s side of the launcher.
struct Launcher {
    /// Requests, each written whole under the lock.
    asking: Mutex<UnixStream>,
    told: Arc<Told>,
    /// The launcher process, waited for by [`finish`].
    process: Mutex<std::process::Child>,
}

/// The launcher's replies not yet taken, and word of each new one.
#[derive(Default)]
struct Told {
    replies: Mutex<Replies>,
    changed: Condvar,
}

#[derive(Default)]
struct Replies {
    next: u64,
    /// Per start request: the pid, or the error number.
    started: crate::hash::Map<u64, (Result<u32, i32>, Cost)>,
    /// Per pid: the wait status.
    ended: crate::hash::Map<u32, (i32, Cost)>,
    /// The socket has ended: nothing more will be told.
    gone: bool,
}

impl Told {
    fn replies(&self) -> MutexGuard<'_, Replies> {
        self.replies.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Launcher {
    /// Waits until `ready` finds what it looks for, or the launcher is gone.
    fn wait_for<T>(&self, mut ready: impl FnMut(&mut Replies) -> Option<T>) -> std::io::Result<T> {
        let mut found = None;
        let replies = self.told.replies();
        let replies = self
            .told
            .changed
            .wait_while(replies, |replies| {
                found = ready(replies);
                found.is_none() & !replies.gone
            })
            .unwrap_or_else(PoisonError::into_inner);
        drop(replies);
        found.ok_or_else(|| std::io::Error::other("the test launcher ended"))
    }

    /// Sends a request whole, its fixed part with `fds` beside it.
    fn ask(&self, request: &[u8], fds: &[RawFd]) -> std::io::Result<()> {
        let mut asking = self.asking.lock().unwrap_or_else(PoisonError::into_inner);
        let (head, fields) = request.split_at(ASKED.min(request.len()));
        wire::send(asking.as_raw_fd(), head, fds)?;
        asking.write_all(fields)
    }
}

/// The launcher, once the first runner has asked for it: `None` if it could
/// not be started.
static LAUNCHER: OnceLock<Option<Launcher>> = OnceLock::new();

fn launcher() -> std::io::Result<&'static Launcher> {
    LAUNCHER
        .get_or_init(|| start_launcher().ok())
        .as_ref()
        .ok_or_else(|| std::io::Error::other("cannot start the test launcher"))
}

fn start_launcher() -> std::io::Result<Launcher> {
    use std::os::unix::process::CommandExt as _;
    let mut command = Command::new(std::env::current_exe()?);
    command
        .env(VARIABLE, crate::build::spawn::reaper()?.to_string())
        .process_group(0)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Made and handed over with no other process starting, so the launcher's
    // end reaches the launcher alone, and `buri`'s end no process at all: the
    // socket ends only when `buri` does. Not `spawn::start_alone`, which marks
    // every descriptor close-on-exec: the launcher keeps those `buri` was
    // started with, for the runners.
    let (ours, process) = crate::build::spawn::alone(|| {
        let (ours, theirs) = UnixStream::pair()?;
        command.stdin(Stdio::from(OwnedFd::from(theirs)));
        command.spawn().map(|process| (ours, process))
    })?;
    let told = Arc::new(Told::default());
    let hearing = (ours.try_clone()?, Arc::clone(&told));
    std::thread::Builder::new()
        .name("buri-launcher".into())
        .stack_size(64 * 1024)
        .spawn(move || hear(hearing.0, &hearing.1))?;
    Ok(Launcher {
        asking: Mutex::new(ours),
        told,
        process: Mutex::new(process),
    })
}

/// Ends the launcher, if one was started, and waits for it to exit, so no
/// process `buri` started outlives it. `main` calls it once the command is
/// done, when no runner is left running.
pub fn finish() {
    let Some(Some(launcher)) = LAUNCHER.get() else {
        return;
    };
    let asking = launcher
        .asking
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    // Its socket ends, which is what the launcher waits for.
    let _ = asking.shutdown(std::net::Shutdown::Both);
    drop(asking);
    let _ = launcher
        .process
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .wait();
}

/// Takes the launcher's replies until its socket ends.
fn hear(mut socket: UnixStream, told: &Told) {
    let replies = std::iter::repeat(()).map_while(|()| {
        let mut reply = [0u8; TOLD];
        socket.read_exact(&mut reply).ok().map(|()| reply)
    });
    for reply in replies {
        let (tag, id, pid, code, cost) = wire::reply(&reply);
        let mut replies = told.replies();
        if tag == STARTED {
            let started = (code == 0).then_some(pid).ok_or(code);
            replies.started.insert(id, (started, cost));
        } else {
            replies.ended.insert(pid, (code, cost));
        }
        drop(replies);
        told.changed.notify_all();
    }
    told.replies().gone = true;
    told.changed.notify_all();
}

/// Starts `command`, a test runner, through the launcher: its output and
/// errors piped, and its input too when `piped_input`, or else `buri`'s own.
///
/// The runner's environment is the command's own variables alone: every
/// runner's command starts from `spawn::command`, which clears the rest.
pub fn start(command: &Command, piped_input: bool) -> std::io::Result<(Runner, Streams)> {
    let launcher = launcher()?;
    // Made as `Command::spawn` makes them, beside the other starts.
    let (output, errors, input) = crate::build::spawn::beside(|| -> std::io::Result<_> {
        let input = piped_input.then(std::io::pipe).transpose()?;
        Ok((std::io::pipe()?, std::io::pipe()?, input))
    })?;
    // A Rust program starts with all three of its streams open, so `buri`'s
    // own input is there to hand on.
    let fds = [
        input.as_ref().map_or(0, |(theirs, _)| theirs.as_raw_fd()),
        output.1.as_raw_fd(),
        errors.1.as_raw_fd(),
    ];
    let pid = crate::build::spawn::retrying_busy(|| {
        let id = {
            let mut replies = launcher.told.replies();
            replies.next = replies.next.wrapping_add(1);
            replies.next
        };
        let request = wire::request(id, command);
        let handed = u64::try_from(request.len().saturating_sub(ASKED)).unwrap_or(u64::MAX);
        crate::build::counted::add_n(crate::build::counted::Count::TestProcessBytes, handed);
        launcher.ask(&request, &fds)?;
        let (started, cost) = launcher.wait_for(|replies| replies.started.remove(&id))?;
        crate::profile::charge_child(cost.instructions, cost.cpu_ns);
        started.map_err(std::io::Error::from_raw_os_error)
    })?;
    crate::build::counted::started(command.get_program());
    let streams = Streams {
        stdin: input.map(|(_, ours)| ours),
        stdout: output.0,
        stderr: errors.0,
    };
    Ok((Runner { pid }, streams))
}

impl Runner {
    pub fn id(&self) -> u32 {
        self.pid
    }

    /// Waits for the runner to end, and charges what it ran to this thread's
    /// phase.
    pub fn wait(&self) -> std::io::Result<ExitStatus> {
        let (status, cost) = launcher()?.wait_for(|replies| replies.ended.remove(&self.pid))?;
        crate::profile::charge_child(cost.instructions, cost.cpu_ns);
        Ok(ExitStatus::from_raw(status))
    }

    /// Returns once the runner has ended, leaving its status to
    /// [`Runner::wait`].
    fn ended(&self) {
        let _ = launcher().and_then(|launcher| {
            launcher.wait_for(|replies| replies.ended.contains_key(&self.pid).then_some(()))
        });
    }

    /// Kills the runner, unless it has already ended.
    fn kill(&self) {
        let _ = launcher().and_then(|launcher| launcher.ask(&wire::kill(self.pid), &[]));
    }
}

/// Waits for `runner` with both its outputs read to their ends: `None` once
/// `limit`, if any, has passed with the runner still running, which kills it.
///
/// A thread reads the output to its end and then waits for the runner to
/// end, and this thread waits for that thread's word or the deadline,
/// whichever comes first. Both outputs are read as the runner writes them, so
/// a runner that writes more than a pipe holds never waits on a reader that
/// isn't reading.
///
/// After a kill the readers are left to end on their own, once the pipes
/// close: a process the runner started may hold them, and the wait is over
/// anyway.
pub fn finish_within(
    runner: Runner,
    streams: Streams,
    limit: Option<Duration>,
) -> std::io::Result<Option<Output>> {
    let Streams {
        stdin,
        stdout,
        stderr,
    } = streams;
    drop(stdin);
    let runner = Arc::new(runner);
    let reading_err = std::thread::spawn(move || read_all(stderr));
    let (told, hearing) = std::sync::mpsc::channel();
    let reading_out = {
        let runner = Arc::clone(&runner);
        std::thread::spawn(move || {
            let bytes = read_all(stdout);
            runner.ended();
            let _ = told.send(());
            bytes
        })
    };
    let heard = match limit {
        Some(limit) => hearing.recv_timeout(limit).is_ok(),
        None => hearing.recv().is_ok(),
    };
    if !heard {
        runner.kill();
        let _ = runner.wait();
        return Ok(None);
    }
    let gone = || std::io::Error::other("a reader of a runner's output panicked");
    let stdout = reading_out.join().map_err(|_| gone())??;
    let stderr = reading_err.join().map_err(|_| gone())??;
    Ok(Some(Output {
        status: runner.wait()?,
        stdout,
        stderr,
    }))
}

fn read_all(mut pipe: PipeReader) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    pipe.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Serves as the launcher when this process was started as one: `None` when
/// it wasn't.
pub fn serve_if_asked() -> Option<std::process::ExitCode> {
    let group = std::env::var(VARIABLE).ok()?.parse().unwrap_or(0);
    server::serve(group);
    Some(std::process::ExitCode::SUCCESS)
}

/// The launcher's half.
mod server {
    use super::*;

    /// One request from `buri`.
    enum Request {
        Start(Asked),
        Kill(u32),
    }

    /// Starts what `buri` asks for, in process group `group`, until the
    /// socket on descriptor 0 ends.
    pub fn serve(group: i32) {
        let pool = Arc::new(Pool {
            kept: kept(),
            group,
            ..Pool::default()
        });
        // SAFETY: borrows descriptor 0, the socket `buri` started this process
        // with, without taking it; `ManuallyDrop` leaves it open.
        let mut socket = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(0) });
        for request in std::iter::repeat(()).map_while(|()| next(&mut socket)) {
            match request {
                Request::Start(asked) => pool.submit(asked),
                Request::Kill(pid) => pool.kill(pid),
            }
        }
    }

    /// The next request: `None` once the socket ends.
    fn next(socket: &mut std::fs::File) -> Option<Request> {
        let (head, fds) = wire::receive(socket)?;
        let (tag, id, args, vars, len) = wire::asked(&head);
        let mut fields = vec![0u8; len];
        socket.read_exact(&mut fields).ok()?;
        Some(match tag {
            KILL => Request::Kill(u32::try_from(id).unwrap_or(0)),
            _ => Request::Start(Asked::new(id, &fields, args, vars, fds)?),
        })
    }

    /// The descriptors past the three streams this process was started with
    /// and keeps across `exec`: those `buri` was started with, which a runner
    /// inherits as it did from `buri`.
    fn kept() -> Vec<RawFd> {
        unsafe extern "C" {
            fn fcntl(fd: i32, cmd: i32, ...) -> i32;
        }
        const F_GETFD: i32 = 1;
        const FD_CLOEXEC: i32 = 1;
        let listed: Vec<RawFd> = std::fs::read_dir("/dev/fd")
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.parse().ok())
            .collect();
        listed
            .into_iter()
            .filter(|&fd| fd > 2)
            .filter(|&fd| {
                // SAFETY: reads a descriptor's flags. The listing's own
                // descriptor is closed by now and answers -1.
                let flags = unsafe { fcntl(fd, F_GETFD) };
                flags >= 0 && flags & FD_CLOEXEC == 0
            })
            .collect()
    }

    /// One start, as `buri` asked for it.
    pub struct Asked {
        pub id: u64,
        pub program: OsString,
        pub args: Vec<OsString>,
        /// `NAME=value` each.
        pub vars: Vec<OsString>,
        /// The runner's input, output and errors.
        pub streams: [OwnedFd; 3],
    }

    impl Asked {
        fn new(id: u64, fields: &[u8], args: u32, vars: u32, fds: Vec<OwnedFd>) -> Option<Asked> {
            let mut fields = fields
                .split(|&b| b == 0)
                .map(|f| OsString::from_vec(f.to_vec()));
            let program = fields.next()?;
            let args = fields.by_ref().take(args as usize).collect();
            let vars = fields.take(vars as usize).collect();
            Some(Asked {
                id,
                program,
                args,
                vars,
                streams: fds.try_into().ok()?,
            })
        }
    }

    /// Threads that start runners and wait for them, one per runner running,
    /// so neither a slow start (macOS checks a new executable before it runs)
    /// nor a long runner holds up another start.
    #[derive(Default)]
    pub struct Pool {
        kept: Vec<RawFd>,
        group: i32,
        work: Mutex<Work>,
        added: Condvar,
        /// The runners started and not yet reaped: only these are killed, so
        /// a kill never reaches a pid the system has handed out again.
        live: Mutex<Vec<u32>>,
        /// Held while a reply is written: replies come from many threads.
        telling: Mutex<()>,
    }

    #[derive(Default)]
    struct Work {
        waiting: Vec<Asked>,
        idle: usize,
    }

    impl Pool {
        fn submit(self: &Arc<Self>, asked: Asked) {
            let mut work = self.work.lock().unwrap_or_else(PoisonError::into_inner);
            work.waiting.push(asked);
            let short = work.waiting.len() > work.idle;
            drop(work);
            if short {
                let pool = Arc::clone(self);
                // With no thread to be had, an idle one takes it once free.
                let _ = std::thread::Builder::new()
                    .stack_size(128 * 1024)
                    .spawn(move || pool.work());
            }
            self.added.notify_one();
        }

        fn work(&self) {
            loop {
                let mut work = self.work.lock().unwrap_or_else(PoisonError::into_inner);
                work.idle = work.idle.saturating_add(1);
                let mut work = self
                    .added
                    .wait_while(work, |work| work.waiting.is_empty())
                    .unwrap_or_else(PoisonError::into_inner);
                work.idle = work.idle.saturating_sub(1);
                let asked = work.waiting.pop();
                drop(work);
                asked.into_iter().for_each(|asked| self.run(asked));
            }
        }

        /// Starts one runner, says so, then waits for it to end and says how.
        fn run(&self, asked: Asked) {
            let id = asked.id;
            let counter = Counter::start();
            let started = {
                let mut live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
                let started = os::start(asked, &self.kept, self.group);
                live.extend(started.iter().copied());
                started
            };
            let (pid, code) = started.map_or_else(|code| (0, code), |pid| (pid, 0));
            self.tell(STARTED, id, pid, code, counter.read());
            let _ = started.map(|pid| self.ended(pid));
        }

        /// Waits for `pid` to end, reaps it, and says how it ended.
        fn ended(&self, pid: u32) {
            unsafe extern "C" {
                fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
            }
            let ran = crate::profile::enabled()
                .then(|| crate::profile::exited_child(pid))
                .flatten();
            // Waits without reaping first, so `live` isn't held for the run.
            crate::build::spawn::exited_unreaped(pid);
            let counter = Counter::start();
            let mut status = 0;
            let mut live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
            live.retain(|&p| p != pid);
            // SAFETY: a child of this process that has ended. Under `live`, so
            // a kill can't name the pid once it is free. This process takes no
            // signal, so the wait isn't interrupted.
            unsafe { waitpid(i32::try_from(pid).unwrap_or(-1), &mut status, 0) };
            drop(live);
            let reaping = counter.read();
            let (instructions, cpu_ns) = ran.unwrap_or((0, 0));
            let cost = Cost {
                instructions: instructions.saturating_add(reaping.instructions),
                cpu_ns: cpu_ns.saturating_add(reaping.cpu_ns),
            };
            self.tell(EXITED, u64::from(pid), pid, status, cost);
        }

        fn kill(&self, pid: u32) {
            unsafe extern "C" {
                fn kill(pid: i32, sig: i32) -> i32;
            }
            const SIGKILL: i32 = 9;
            let live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
            for &pid in live.iter().filter(|&&p| p == pid) {
                // SAFETY: a runner this process started and has not reaped.
                unsafe { kill(i32::try_from(pid).unwrap_or(-1), SIGKILL) };
            }
        }

        /// One reply to `buri`, written whole.
        fn tell(&self, tag: u8, id: u64, pid: u32, code: i32, cost: Cost) {
            let reply = wire::told(tag, id, pid, code, cost);
            let _telling = self.telling.lock().unwrap_or_else(PoisonError::into_inner);
            // SAFETY: borrows descriptor 0, the socket, without taking it.
            let mut socket = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(0) });
            // A `buri` that has gone ends this process at its next read.
            let _ = socket.write_all(&reply);
        }
    }

    /// What this thread spends from one moment on, when profiling.
    struct Counter(Option<Cost>);

    impl Counter {
        fn start() -> Counter {
            Counter(crate::profile::enabled().then(|| Cost {
                instructions: crate::profile::thread_instructions(),
                cpu_ns: crate::profile::thread_cpu_ns(),
            }))
        }

        fn read(&self) -> Cost {
            let before = self.0.unwrap_or(Cost {
                instructions: u64::MAX,
                cpu_ns: u64::MAX,
            });
            Cost {
                instructions: crate::profile::thread_instructions()
                    .saturating_sub(before.instructions),
                cpu_ns: crate::profile::thread_cpu_ns().saturating_sub(before.cpu_ns),
            }
        }
    }

    #[cfg(target_os = "macos")]
    mod os {
        use super::*;
        use std::ffi::{c_char, c_void, CString};

        unsafe extern "C" {
            fn posix_spawnattr_init(attr: *mut *mut c_void) -> i32;
            fn posix_spawnattr_destroy(attr: *mut *mut c_void) -> i32;
            fn posix_spawnattr_setflags(attr: *mut *mut c_void, flags: i16) -> i32;
            fn posix_spawnattr_setpgroup(attr: *mut *mut c_void, group: i32) -> i32;
            fn posix_spawnattr_setsigmask(attr: *mut *mut c_void, mask: *const u32) -> i32;
            fn posix_spawnattr_setsigdefault(attr: *mut *mut c_void, set: *const u32) -> i32;
            fn posix_spawn_file_actions_init(actions: *mut *mut c_void) -> i32;
            fn posix_spawn_file_actions_destroy(actions: *mut *mut c_void) -> i32;
            fn posix_spawn_file_actions_adddup2(actions: *mut *mut c_void, fd: i32, to: i32)
                -> i32;
            fn posix_spawn_file_actions_addinherit_np(actions: *mut *mut c_void, fd: i32) -> i32;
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
        /// Only the descriptors the file actions name reach the runner. A
        /// descriptor received for another runner isn't close-on-exec, and
        /// macOS has no way to receive one that already is.
        const POSIX_SPAWN_CLOEXEC_DEFAULT: i16 = 0x4000;
        const SIGPIPE: u32 = 13;
        const EINVAL: i32 = 22;

        /// Starts `asked` in process group `group`: its pid, or the error
        /// number.
        pub fn start(asked: Asked, kept: &[RawFd], group: i32) -> Result<u32, i32> {
            let text = |s: &OsStr| CString::new(s.as_bytes()).map_err(|_| EINVAL);
            let program = text(&asked.program)?;
            let argv = std::iter::once(Ok(program.clone()))
                .chain(asked.args.iter().map(|arg| text(arg)))
                .collect::<Result<Vec<_>, _>>()?;
            let envp = asked
                .vars
                .iter()
                .map(|var| text(var))
                .collect::<Result<Vec<_>, _>>()?;
            let pointers = |all: &[CString]| -> Vec<*const c_char> {
                all.iter()
                    .map(|a| a.as_ptr())
                    .chain(std::iter::once(std::ptr::null()))
                    .collect()
            };
            let (argv, envp) = (pointers(&argv), pointers(&envp));
            let mut attr = std::ptr::null_mut();
            let mut actions = std::ptr::null_mut();
            let empty: u32 = 0;
            let pipe: u32 = 1 << (SIGPIPE - 1);
            let mut pid = 0;
            // SAFETY: each object is set up before use and torn down after;
            // the strings and their arrays outlive the call.
            let failed = unsafe {
                posix_spawnattr_init(&mut attr);
                posix_spawn_file_actions_init(&mut actions);
                posix_spawnattr_setflags(
                    &mut attr,
                    POSIX_SPAWN_SETPGROUP
                        | POSIX_SPAWN_SETSIGDEF
                        | POSIX_SPAWN_SETSIGMASK
                        | POSIX_SPAWN_CLOEXEC_DEFAULT,
                );
                posix_spawnattr_setpgroup(&mut attr, group);
                posix_spawnattr_setsigmask(&mut attr, &empty);
                posix_spawnattr_setsigdefault(&mut attr, &pipe);
                for (to, fd) in (0..).zip(&asked.streams) {
                    posix_spawn_file_actions_adddup2(&mut actions, fd.as_raw_fd(), to);
                }
                for &fd in kept {
                    posix_spawn_file_actions_addinherit_np(&mut actions, fd);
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

    #[cfg(not(target_os = "macos"))]
    mod os {
        use super::*;

        /// Starts `asked` in process group `group`: its pid, or the error
        /// number.
        ///
        /// The descriptors received for other runners are close-on-exec
        /// (`MSG_CMSG_CLOEXEC`), and those `buri` was started with aren't, so
        /// the standard library's start is enough.
        pub fn start(asked: Asked, _kept: &[RawFd], group: i32) -> Result<u32, i32> {
            use std::os::unix::process::CommandExt as _;
            let [input, output, errors] = asked.streams;
            let mut command = Command::new(&asked.program);
            command.args(&asked.args).env_clear();
            for var in &asked.vars {
                let bytes = var.as_bytes();
                let at = bytes.iter().position(|&b| b == b'=').unwrap_or(bytes.len());
                let (name, value) = bytes.split_at(at);
                let value = value.get(1..).unwrap_or_default();
                command.env(OsStr::from_bytes(name), OsStr::from_bytes(value));
            }
            command
                .process_group(group)
                .stdin(Stdio::from(input))
                .stdout(Stdio::from(output))
                .stderr(Stdio::from(errors));
            command
                .spawn()
                .map(|child| child.id())
                .map_err(|e| e.raw_os_error().unwrap_or(-1))
        }
    }
}

/// The socket's messages, and the descriptors a start sends beside its
/// request.
mod wire {
    use super::*;

    pub fn request(id: u64, command: &Command) -> Vec<u8> {
        let args: Vec<&OsStr> = command.get_args().collect();
        let vars: Vec<OsString> = command
            .get_envs()
            .filter_map(|(name, value)| {
                let mut var = name.to_os_string();
                var.push("=");
                var.push(value?);
                Some(var)
            })
            .collect();
        let mut fields = Vec::new();
        for field in std::iter::once(command.get_program())
            .chain(args.iter().copied())
            .chain(vars.iter().map(OsString::as_os_str))
        {
            fields.extend_from_slice(field.as_bytes());
            fields.push(0);
        }
        let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX).to_le_bytes();
        let mut out = Vec::with_capacity(ASKED.saturating_add(fields.len()));
        out.push(START);
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&count(args.len()));
        out.extend_from_slice(&count(vars.len()));
        out.extend_from_slice(&count(fields.len()));
        out.extend_from_slice(&fields);
        out
    }

    pub fn kill(pid: u32) -> Vec<u8> {
        let mut out = vec![KILL];
        out.extend_from_slice(&u64::from(pid).to_le_bytes());
        out.resize(ASKED, 0);
        out
    }

    fn u32_at(bytes: &[u8], at: usize) -> u32 {
        let field = bytes.get(at..at.saturating_add(4)).unwrap_or_default();
        u32::from_le_bytes(field.try_into().unwrap_or_default())
    }

    fn u64_at(bytes: &[u8], at: usize) -> u64 {
        let field = bytes.get(at..at.saturating_add(8)).unwrap_or_default();
        u64::from_le_bytes(field.try_into().unwrap_or_default())
    }

    /// A request's tag, id, argument and environment counts, and fields'
    /// length.
    pub fn asked(head: &[u8; ASKED]) -> (u8, u64, u32, u32, usize) {
        let [tag, ..] = *head;
        let len = usize::try_from(u32_at(head, 17)).unwrap_or(0);
        (tag, u64_at(head, 1), u32_at(head, 9), u32_at(head, 13), len)
    }

    pub fn told(tag: u8, id: u64, pid: u32, code: i32, cost: Cost) -> [u8; TOLD] {
        let mut out = [0u8; TOLD];
        let fields = [tag]
            .into_iter()
            .chain(id.to_le_bytes())
            .chain(pid.to_le_bytes())
            .chain(code.to_le_bytes())
            .chain(cost.instructions.to_le_bytes())
            .chain(cost.cpu_ns.to_le_bytes());
        for (byte, field) in out.iter_mut().zip(fields) {
            *byte = field;
        }
        out
    }

    /// A reply's tag, id, pid, error number or status, and cost.
    pub fn reply(reply: &[u8; TOLD]) -> (u8, u64, u32, i32, Cost) {
        let [tag, ..] = *reply;
        let cost = Cost {
            instructions: u64_at(reply, 17),
            cpu_ns: u64_at(reply, 25),
        };
        let code = i32::from_le_bytes(u32_at(reply, 13).to_le_bytes());
        (tag, u64_at(reply, 1), u32_at(reply, 9), code, cost)
    }

    #[repr(C)]
    struct IoVec {
        base: *mut std::ffi::c_void,
        len: usize,
    }

    /// `struct msghdr`'s lengths: `socklen_t`s and an `int` on macOS, and
    /// `size_t`s on Linux.
    #[cfg(target_os = "macos")]
    type Len = u32;
    #[cfg(target_os = "macos")]
    type IovLen = i32;
    #[cfg(not(target_os = "macos"))]
    type Len = usize;
    #[cfg(not(target_os = "macos"))]
    type IovLen = usize;

    /// A `Len` as a `usize`: widened on macOS, and already one on Linux.
    #[cfg(target_os = "macos")]
    fn wide(len: Len) -> usize {
        usize::try_from(len).unwrap_or(0)
    }
    #[cfg(not(target_os = "macos"))]
    fn wide(len: Len) -> usize {
        len
    }

    #[repr(C)]
    struct MsgHdr {
        name: *mut std::ffi::c_void,
        namelen: u32,
        iov: *mut IoVec,
        iovlen: IovLen,
        control: *mut std::ffi::c_void,
        controllen: Len,
        flags: i32,
    }

    unsafe extern "C" {
        fn sendmsg(fd: i32, msg: *const MsgHdr, flags: i32) -> isize;
        fn recvmsg(fd: i32, msg: *mut MsgHdr, flags: i32) -> isize;
    }

    /// `struct cmsghdr`: a `Len` length, then a level and a type.
    const HEADER: usize = std::mem::size_of::<Len>() + 8;
    const SOL_SOCKET: i32 = if cfg!(target_os = "macos") { 0xffff } else { 1 };
    const SCM_RIGHTS: i32 = 1;
    /// Received descriptors are close-on-exec, on Linux. macOS has no such
    /// flag, which its start makes up for.
    const RECEIVE_FLAGS: i32 = if cfg!(target_os = "macos") {
        0
    } else {
        0x4000_0000
    };
    /// The control buffer, in `u64`s: room for three descriptors' message on
    /// either platform, aligned for its header.
    const CONTROL: usize = 4;

    /// Sends a request's fixed part in one message, with `fds` beside it,
    /// once the socket has room for it ([`crate::build::writable`]). A message
    /// this short goes whole or not at all.
    pub fn send(socket: RawFd, head: &[u8], fds: &[RawFd]) -> std::io::Result<()> {
        let len = HEADER.saturating_add(fds.len().saturating_mul(4));
        let mut raw = Vec::with_capacity(CONTROL * 8);
        raw.extend_from_slice(&Len::try_from(len).unwrap_or(0).to_ne_bytes());
        raw.extend_from_slice(&SOL_SOCKET.to_ne_bytes());
        raw.extend_from_slice(&SCM_RIGHTS.to_ne_bytes());
        for fd in fds {
            raw.extend_from_slice(&fd.to_ne_bytes());
        }
        // CMSG_SPACE: the message rounded up to its header's alignment, and
        // none at all for no descriptors.
        let align = std::mem::size_of::<Len>();
        let space = len.div_ceil(align).saturating_mul(align);
        raw.resize(space.saturating_mul(usize::from(!fds.is_empty())), 0);
        let mut control = [0u64; CONTROL];
        for (word, chunk) in control.iter_mut().zip(raw.chunks(8)) {
            let mut bytes = [0u8; 8];
            for (b, c) in bytes.iter_mut().zip(chunk) {
                *b = *c;
            }
            *word = u64::from_ne_bytes(bytes);
        }
        let mut iov = IoVec {
            base: head.as_ptr().cast_mut().cast(),
            len: head.len(),
        };
        let msg = MsgHdr {
            name: std::ptr::null_mut(),
            namelen: 0,
            iov: &mut iov,
            iovlen: 1,
            // None at all for no descriptors: macOS refuses a control buffer
            // shorter than a header with `EINVAL`.
            control: if fds.is_empty() {
                std::ptr::null_mut()
            } else {
                control.as_mut_ptr().cast()
            },
            controllen: Len::try_from(raw.len()).unwrap_or(0),
            flags: 0,
        };
        crate::build::writable::wait(socket);
        // SAFETY: the header, its one buffer and its control message live
        // across the call, and the kernel only reads them.
        let sent = unsafe { sendmsg(socket, &msg, 0) };
        usize::try_from(sent)
            .ok()
            .filter(|&sent| sent == head.len())
            .map(drop)
            .ok_or_else(std::io::Error::last_os_error)
    }

    /// The next request's fixed part, and the descriptors sent beside it.
    /// `None` once the socket ends.
    pub fn receive(socket: &mut std::fs::File) -> Option<([u8; ASKED], Vec<OwnedFd>)> {
        let mut head = [0u8; ASKED];
        let mut control = [0u64; CONTROL];
        let mut iov = IoVec {
            base: head.as_mut_ptr().cast(),
            len: head.len(),
        };
        let mut msg = MsgHdr {
            name: std::ptr::null_mut(),
            namelen: 0,
            iov: &mut iov,
            iovlen: 1,
            control: control.as_mut_ptr().cast(),
            controllen: Len::try_from(std::mem::size_of_val(&control)).unwrap_or(0),
            flags: 0,
        };
        // SAFETY: the buffers outlive the call and are as long as said. This
        // process takes no signal, so the call isn't interrupted.
        let got = unsafe { recvmsg(socket.as_raw_fd(), &mut msg, RECEIVE_FLAGS) };
        let got = usize::try_from(got).ok().filter(|&got| got > 0)?;
        // The rest of a part that came in pieces.
        socket.read_exact(head.get_mut(got..)?).ok()?;
        let bytes: Vec<u8> = control.iter().flat_map(|w| w.to_ne_bytes()).collect();
        let used = wide(msg.controllen);
        let len = bytes
            .get(..std::mem::size_of::<Len>())
            .and_then(|len| Some(Len::from_ne_bytes(len.try_into().ok()?)))
            .map(wide)
            .unwrap_or(0)
            .min(used);
        let fds = bytes
            .get(HEADER..len)
            .unwrap_or_default()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&fd| {
                // SAFETY: a descriptor the kernel just made for this process,
                // owned by nothing else.
                unsafe { OwnedFd::from_raw_fd(RawFd::from_ne_bytes(fd)) }
            })
            .collect();
        Some((head, fds))
    }
}
