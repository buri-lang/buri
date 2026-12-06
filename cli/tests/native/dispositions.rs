//! A program started ignoring a signal passes that on to every child it runs
//! or starts, on both backends: what `nohup` and a shell's background job ask
//! of a program reaches the programs it starts, as it does natively.
//!
//! One program, `dispositions.buri`, started with one signal ignored three
//! ways: the native executable itself, the same through `buri run`, and its
//! JavaScript build through `buri run`. All three must print the same lines.
//! Its children send themselves the signal, so a child that inherited it
//! ignored says it survived.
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

/// A repository holding the program twice, as `//cmd/native` and as
/// `//cmd/node`, its JavaScript build, both built once.
fn repository() -> Option<&'static Path> {
    static BUILT: OnceLock<Option<PathBuf>> = OnceLock::new();
    BUILT
        .get_or_init(|| {
            if !crate::e2e::ready() {
                return None;
            }
            crate::sweep::once();
            let repo = Path::new(env!("CARGO_TARGET_TMPDIR"))
                .join(format!("dispositions-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&repo);
            let node = SOURCE
                .replace(
                    "from \"native\" import { NativeHost };",
                    "from \"node\" import { NodeHost };",
                )
                .replace("host: NativeHost", "host: NodeHost");
            for (platform, source) in [("native", SOURCE), ("node", &node)] {
                let dir = repo.join("cmd").join(platform);
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(
                    dir.join("BUILD.buri"),
                    format!("binary {{\n    outputs: [{{ platform: \"{platform}\" }}]\n}}\n"),
                )
                .unwrap();
                std::fs::write(dir.join("main.buri"), source).unwrap();
            }
            std::fs::write(repo.join("REPO.buri"), "").unwrap();
            let mut build = buri(&repo);
            build.args(["build", "//cmd/native", "//cmd/node"]);
            let built = crate::shared::ran_command(&mut build);
            assert_eq!(built.status, 0, "{}\n{}", built.stdout, built.stderr);
            Some(repo)
        })
        .as_deref()
}

/// `buri` in `repo`, running JavaScript on the engine this harness found.
fn buri(repo: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_buri"));
    command
        .current_dir(repo)
        .env("BURI_JS", crate::shared::js_engine());
    command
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

/// How a run is started.
#[derive(Clone, Copy, Debug, PartialEq)]
enum On {
    /// The native executable, itself.
    Native,
    /// The native executable, through `buri run`.
    Run,
    /// The JavaScript build, through `buri run`.
    JavaScript,
}

const EVERY: [On; 3] = [On::Native, On::Run, On::JavaScript];

/// Runs the program with `args`, started ignoring `ignoring`, and answers how
/// it ended and what it printed.
fn ran(on: On, args: &[&str], ignoring: Option<i32>) -> Option<Ran> {
    let mut command = match on {
        On::Native => Command::new(native()?),
        On::Run | On::JavaScript => {
            let label = if on == On::Run {
                "//cmd/native"
            } else {
                "//cmd/node"
            };
            let mut command = buri(repository()?);
            command.args(["run", label, "--"]);
            command
        }
    };
    crate::shared::heap_checked(&mut command);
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
    for on in EVERY {
        let Some(run) = ran(on, &["child", name], Some(number)) else {
            continue;
        };
        assert!(run.status.success(), "{name} on {on:?}: {run}");
        assert_eq!(run.stdout, expected, "{name} on {on:?}: {run}");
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
    a_child_inherits_an_ignored_illegal_instruction: "ILL" = 4;
    a_child_inherits_an_ignored_trace_trap: "TRAP" = 5;
    a_child_inherits_an_ignored_abort: "ABRT" = 6;
    a_child_inherits_an_ignored_arithmetic_error: "FPE" = 8;
    a_child_inherits_an_ignored_file_size_limit: "XFSZ" = 25;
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

/// A child ended by `SIGEMT` says so.
#[cfg(target_os = "macos")]
#[test]
fn a_child_ended_by_an_emulator_trap_says_so() {
    for on in EVERY {
        let Some(run) = ran(on, &["child", "EMT"], None) else {
            continue;
        };
        assert!(run.status.success(), "{on:?}: {run}");
        assert_eq!(
            run.stdout, "run EMT code 135 said \nstart EMT Signaled(Other(7))\n",
            "{on:?}"
        );
    }
}

/// A program started with `SIGHUP`'s default passes the default on.
#[test]
fn a_child_of_a_program_with_the_default_hangup_is_ended_by_one() {
    for on in EVERY {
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
    for on in EVERY {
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
    for on in EVERY {
        let Some(run) = ran(on, &["self"], None) else {
            continue;
        };
        // `buri run` exits with 128 plus the signal that ended the program.
        let ended = if on == On::Native {
            run.status.signal() == Some(1)
        } else {
            run.status.code() == Some(129)
        };
        assert!(ended, "{on:?}: {run}");
        assert_eq!(run.stdout, "", "{on:?}");
    }
}

/// Started ignoring a signal, a program still gives a child exactly the
/// environment and arguments it asks for, and a child that cannot start is
/// the same error.
#[test]
fn a_child_of_a_program_ignoring_a_signal_is_otherwise_unchanged() {
    for on in EVERY {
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

/// The names in a `variables` run's line starting `label`.
fn names(stdout: &str, label: &str) -> Vec<String> {
    let line = stdout
        .lines()
        .find_map(|line| line.strip_prefix(label))
        .unwrap_or_default();
    let mut names: Vec<String> = line.split(' ').map(str::to_owned).collect();
    names.retain(|name| !name.is_empty() && !name.starts_with("__CF_"));
    names.sort();
    names
}

/// Started ignoring a signal, a program sees the same environment, and so
/// does a child that inherits it.
#[test]
fn a_program_ignoring_a_signal_sees_the_same_environment() {
    for on in EVERY {
        let Some(default) = ran(on, &["variables"], None) else {
            continue;
        };
        let ignoring = ran(on, &["variables"], Some(1)).unwrap();
        assert!(default.status.success(), "{on:?}: {default}");
        assert!(ignoring.status.success(), "{on:?}: {ignoring}");
        for label in ["own ", "inherited "] {
            assert_eq!(
                names(&ignoring.stdout, label),
                names(&default.stdout, label),
                "{label}on {on:?}"
            );
        }
    }
}
