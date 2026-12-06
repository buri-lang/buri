//! A program started ignoring a signal passes that on to every child it runs
//! or starts, on both backends: what `nohup` and a shell's background job ask
//! of a program reaches the programs it starts, as it does natively.
//!
//! One program, `dispositions.buri`, started with one signal ignored, natively
//! and on JavaScript, and both must print the same lines. Its children send
//! themselves the signal, so a child that inherited it ignored says it survived.
//!
//! Every signal whose default ends a process has a test of its own. `SIGPIPE`
//! is the exception the native runtime makes: a child always starts with its
//! default, as every Unix tool expects. The stop signals are passed on too, but
//! the kernel discards them for a child in an orphaned process group, which is
//! where a child of a test run is, so no test here could tell.

use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::OnceLock;
use std::time::Duration;

const SOURCE: &str = include_str!("dispositions.buri");

/// Long enough for a loaded machine; a run that takes longer is hung.
const DEADLINE: Duration = Duration::from_secs(120);

unsafe extern "C" {
    fn signal(sig: i32, handler: usize) -> usize;
}

const SIG_IGN: usize = 1;

/// The native executable, built once.
fn native() -> Option<&'static Path> {
    static BUILT: OnceLock<Option<PathBuf>> = OnceLock::new();
    BUILT
        .get_or_init(|| crate::e2e::ready().then(|| crate::e2e::built("dispositions", SOURCE)))
        .as_deref()
}

/// The JavaScript artifact and the engine to run it, built once.
fn javascript() -> &'static (String, PathBuf) {
    static BUILT: OnceLock<(String, PathBuf)> = OnceLock::new();
    BUILT.get_or_init(|| {
        let engine = crate::shared::js_engine();
        let (checked, paths) = crate::agreement::analyze("dispositions", SOURCE);
        (
            engine,
            crate::agreement::emit_js("dispositions", &checked, &paths),
        )
    })
}

/// How a run ended, and what it printed.
struct Ran {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

impl std::fmt::Display for Ran {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}\n{}{}", self.status, self.stdout, self.stderr)
    }
}

/// Which backend a run is on.
#[derive(Clone, Copy, Debug)]
enum On {
    Native,
    JavaScript,
}

/// Runs the program with `args`, started ignoring `ignoring`, and answers how
/// it ended and what it printed.
fn ran(on: On, args: &[&str], ignoring: Option<i32>) -> Option<Ran> {
    let mut command = match on {
        On::Native => {
            let mut command = Command::new(native()?);
            crate::shared::heap_checked(&mut command);
            command
        }
        On::JavaScript => {
            let (engine, artifact) = javascript();
            let mut command = Command::new(engine);
            command.arg(artifact);
            command
        }
    };
    command.args(args).stdin(std::process::Stdio::null());
    if let Some(sig) = ignoring {
        // SAFETY: `signal` is async-signal-safe, which is all a `pre_exec`
        // closure may call.
        unsafe {
            command.pre_exec(move || {
                signal(sig, SIG_IGN);
                Ok(())
            });
        }
    }
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());
    let mut child = command.spawn().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let reading = std::thread::spawn(move || {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut stdout, &mut text).unwrap();
        text
    });
    let reading_err = std::thread::spawn(move || {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut stderr, &mut text).unwrap();
        text
    });
    let status = crate::shared::waited(&mut child, DEADLINE);
    let stdout = reading.join().unwrap();
    let stderr = reading_err.join().unwrap();
    Some(Ran {
        status,
        stdout,
        stderr,
    })
}

/// A child the program runs, and one it starts, each send themselves `name`
/// with the program started ignoring signal `number`; both backends print
/// `expected`.
fn children(name: &str, number: i32, expected: &str) {
    for on in [On::Native, On::JavaScript] {
        let Some(run) = ran(on, &["child", name], Some(number)) else {
            continue;
        };
        assert!(run.status.success(), "{name} on {on:?}: {run}");
        assert_eq!(run.stdout, expected, "{name} on {on:?}");
    }
}

/// The children inherit `name` ignored, and so survive sending it to themselves.
fn inherited(name: &str, number: i32) {
    children(
        name,
        number,
        &format!("run {name} code 0 said survived\nstart {name} Exited(7)\n"),
    );
}

macro_rules! inherited {
    ($($test:ident: $name:literal = $number:expr;)*) => {$(
        #[test]
        fn $test() {
            inherited($name, $number);
        }
    )*};
}

inherited! {
    a_child_inherits_an_ignored_hangup: "HUP" = 1;
    a_child_inherits_an_ignored_interrupt: "INT" = 2;
    a_child_inherits_an_ignored_quit: "QUIT" = 3;
    a_child_inherits_an_ignored_alarm: "ALRM" = 14;
    a_child_inherits_an_ignored_terminate: "TERM" = 15;
    a_child_inherits_an_ignored_cpu_limit: "XCPU" = 24;
    a_child_inherits_an_ignored_virtual_alarm: "VTALRM" = 26;
    a_child_inherits_an_ignored_profiling_alarm: "PROF" = 27;
}

#[cfg(target_os = "macos")]
inherited! {
    a_child_inherits_an_ignored_user_signal_1: "USR1" = 30;
    a_child_inherits_an_ignored_user_signal_2: "USR2" = 31;
    a_child_inherits_an_ignored_bad_system_call: "SYS" = 12;
    a_child_inherits_an_ignored_emulator_trap: "EMT" = 7;
}

#[cfg(target_os = "linux")]
inherited! {
    a_child_inherits_an_ignored_user_signal_1: "USR1" = 10;
    a_child_inherits_an_ignored_user_signal_2: "USR2" = 12;
    a_child_inherits_an_ignored_bad_system_call: "SYS" = 31;
    a_child_inherits_an_ignored_stack_fault: "STKFLT" = 16;
    a_child_inherits_an_ignored_io_ready: "IO" = 29;
    a_child_inherits_an_ignored_power_failure: "PWR" = 30;
}

/// A child starts with `SIGPIPE`'s default even when the program was started
/// ignoring it.
#[test]
fn a_child_gets_the_default_broken_pipe_even_when_the_program_ignores_it() {
    children(
        "PIPE",
        13,
        "run PIPE code 141 said \nstart PIPE Signaled(Other(13))\n",
    );
}

/// A program started with `SIGHUP`'s default passes the default on.
#[test]
fn a_child_of_a_program_with_the_default_hangup_is_ended_by_one() {
    for on in [On::Native, On::JavaScript] {
        let Some(run) = ran(on, &["child", "HUP"], None) else {
            continue;
        };
        assert!(run.status.success(), "{on:?}: {run}");
        assert_eq!(
            run.stdout, "run HUP code 129 said \nstart HUP Signaled(Other(1))\n",
            "{on:?}"
        );
    }
}

/// A program started ignoring `SIGHUP` survives one.
#[test]
fn a_program_started_ignoring_hangup_survives_one() {
    for on in [On::Native, On::JavaScript] {
        let Some(run) = ran(on, &["self"], Some(1)) else {
            continue;
        };
        assert!(run.status.success(), "{on:?}: {run}");
        assert_eq!(run.stdout, "survived\n", "{on:?}");
    }
}

/// A program started with `SIGHUP`'s default is ended by one.
#[test]
fn a_program_with_the_default_hangup_is_ended_by_one() {
    for on in [On::Native, On::JavaScript] {
        let Some(run) = ran(on, &["self"], None) else {
            continue;
        };
        assert_eq!(run.status.signal(), Some(1), "{on:?}: {run}");
        assert_eq!(run.stdout, "", "{on:?}");
    }
}

/// Started ignoring a signal, a program still gives a child exactly the
/// environment and arguments it asks for, and a child that cannot start is
/// the same error.
#[test]
fn a_child_of_a_program_ignoring_a_signal_is_otherwise_unchanged() {
    for on in [On::Native, On::JavaScript] {
        for ignoring in [None, Some(1)] {
            let Some(run) = ran(on, &["unchanged"], ignoring) else {
                continue;
            };
            assert!(run.status.success(), "{on:?}: {run}");
            assert_eq!(
                run.stdout,
                "environment ONLY=1\narguments a b|-i||A=B|\nrefused NotFound NotFound\n",
                "{on:?} ignoring {ignoring:?}"
            );
        }
    }
}
