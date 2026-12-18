//! Programs under Valgrind's memcheck or helgrind, and the reports their errors
//! become (cli/tests/README.md, "Valgrind").
//!
//! ```text
//! BURI_MEMCHECK=/tmp/memcheck cargo test -p buri --test native -- conformance::
//! BURI_HELGRIND=/tmp/helgrind cargo test -p buri --test native -- fan_out::
//! cargo run -p buri --example valgrind -- tests helgrind /tmp/helgrind 'runtime unit tests' <test binary> [args]
//! cargo run -p buri --example valgrind -- report /tmp/helgrind
//! ```
//!
//! With `BURI_MEMCHECK` or `BURI_HELGRIND` set, `shared` runs every program
//! this domain built under that tool. Each run leaves `runs/<run>.xml`, the
//! tool's report, and `runs/<run>.about`: the program, its build, and how to
//! run it again. `report` turns each error into `errors/<signature>.md`, a
//! title line and a body. The signature is the error's kind and the first
//! function past the allocator, so one bug met by a hundred programs is one
//! report. The workflow (`.github/workflows/memcheck.yml`) prints the reports,
//! adds them to the job's summary, and fails the job.

// The example uses `report`, `run` and `Tool`, and the test binary the rest.
#![allow(dead_code)]

use crate::hang::Capped;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

/// A Valgrind tool this harness runs programs under.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tool {
    Memcheck,
    Helgrind,
}

impl Tool {
    pub fn named(name: &str) -> Option<Tool> {
        match name {
            "memcheck" => Some(Tool::Memcheck),
            "helgrind" => Some(Tool::Helgrind),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Tool::Memcheck => "memcheck",
            Tool::Helgrind => "helgrind",
        }
    }

    /// The variable naming the directory this tool's runs go to.
    fn variable(self) -> &'static str {
        match self {
            Tool::Memcheck => "BURI_MEMCHECK",
            Tool::Helgrind => "BURI_HELGRIND",
        }
    }

    /// The tool's flags, past the shared ones.
    ///
    /// Memcheck: a definite leak is an error. A leaked Buri value is the heap
    /// check's to report, but a block nothing points to is a bug either way.
    /// Helgrind: a race is `report`'s to judge, because some are ordered by
    /// code it can't see ([`UNSEEN`]).
    ///
    /// Memcheck runs without origins, which slow it most, and runs a program
    /// that met an uninitialised value again with them ([`ORIGINS`]).
    ///
    /// Neither sets `--error-exitcode`. An error reaches `report` through the
    /// XML, and the exit status stays the program's, so a test's own failure
    /// is never hidden behind Valgrind's.
    ///
    /// Helgrind also reads a move of the stack pointer by less than
    /// `--max-stackframe` as the stack growing or shrinking, and marks the
    /// whole range between as the moving thread's. A switch between a task's
    /// stack and a thread's mapped near it is such a move, and the range holds
    /// other threads' live frames. A stack pointer sits most of a 512 KiB
    /// thread stack above the mapping below it, so a quarter MiB tells every
    /// switch from a frame.
    fn flags(self) -> &'static [&'static str] {
        match self {
            Tool::Memcheck => &[
                "--leak-check=full",
                "--show-leak-kinds=definite",
                "--errors-for-leak-kinds=definite",
                "--track-origins=no",
            ],
            Tool::Helgrind => &["--max-stackframe=262144"],
        }
    }

    /// What the runtime's unit tests add. Memcheck doesn't check their leaks:
    /// some tests leave a block behind on purpose, such as an immortal one.
    pub fn unit_tests(self) -> &'static [&'static str] {
        match self {
            Tool::Memcheck => &[
                "--leak-check=no",
                "--show-leak-kinds=none",
                "--errors-for-leak-kinds=none",
            ],
            Tool::Helgrind => &[],
        }
    }

    /// Suppressions, each with its reason.
    fn suppressions(self) -> &'static str {
        match self {
            Tool::Memcheck => concat!(env!("CARGO_MANIFEST_DIR"), "/tests/native/memcheck.supp"),
            Tool::Helgrind => concat!(env!("CARGO_MANIFEST_DIR"), "/tests/native/helgrind.supp"),
        }
    }
}

/// What a memcheck run adds to say where each uninitialised value came from.
/// It finds the same errors without it.
const ORIGINS: &str = "--track-origins=yes";

/// `extra` with [`ORIGINS`].
fn with_origins<'a>(extra: &[&'a str]) -> Vec<&'a str> {
    extra.iter().copied().chain([ORIGINS]).collect()
}

/// Flags every tool runs with.
const FLAGS: &[&str] = &[
    "--num-callers=24",
    // A program spinning on a lock gets the lock's holder scheduled.
    "--fair-sched=yes",
    // A forked child about to exec is not the program.
    "--child-silent-after-fork=yes",
    // Each error's suppression, for an error that turns out not to be a bug.
    "--gen-suppressions=all",
];

/// Whether `BURI_MEMCHECK` or `BURI_HELGRIND` asks for a tool.
pub fn asked() -> bool {
    chosen().is_some()
}

/// The tool `BURI_MEMCHECK` or `BURI_HELGRIND` asks for.
pub fn chosen_tool() -> Option<Tool> {
    chosen().map(|(tool, _)| tool)
}

/// The tool `BURI_MEMCHECK` or `BURI_HELGRIND` asks for, and the directory
/// its runs go to.
fn chosen() -> Option<(Tool, PathBuf)> {
    [Tool::Memcheck, Tool::Helgrind].into_iter().find_map(|t| {
        std::env::var_os(t.variable())
            .filter(|d| !d.is_empty())
            .map(|d| (t, PathBuf::from(d)))
    })
}

/// Whether `program` is one this domain built.
fn ours(program: &Path) -> bool {
    option_env!("CARGO_TARGET_TMPDIR").is_some_and(|tmp| program.starts_with(tmp))
}

/// How to rerun the running test under `tool`.
fn again_for(tool: Tool) -> String {
    let test = std::thread::current()
        .name()
        .unwrap_or_default()
        .to_string();
    let conformance = std::env::var("BURI_CONFORMANCE_BUILD")
        .map(|b| format!(" BURI_CONFORMANCE_BUILD={b}"))
        .unwrap_or_default();
    format!(
        "nix develop .#perf -c env {var}=/tmp/{name}{conformance} \\\n  \
         cargo test -p buri --features backend-llvm,valgrind --test native -- '{test}' --exact",
        var = tool.variable(),
        name = tool.name(),
    )
}

/// Runs `cmd` under the tool the environment asks for, when `cmd` is a
/// program this domain built. `None` otherwise, so the caller runs it as is.
///
/// `build` names the backend and profile, such as `stencil debug`.
pub fn output(cmd: &Command, build: &str) -> Option<Output> {
    let (tool, dir) = chosen()?;
    if !ours(Path::new(cmd.get_program())) {
        return None;
    }
    Some(run(tool, &dir, cmd, build, &again_for(tool), &[]))
}

/// `binary` under the tool the environment asks for, as a command the caller
/// starts and talks to, such as a server. `None` when no tool is asked for.
pub fn command(binary: &Path, build: &str) -> Option<Command> {
    let (tool, dir) = chosen()?;
    // Its caller starts it and can't run it again, so it tracks origins now.
    let extra = if tool == Tool::Memcheck {
        vec![ORIGINS]
    } else {
        vec![]
    };
    ours(binary).then(|| {
        let program = binary.display().to_string();
        let name = named(tool, &dir, &program, build, &again_for(tool));
        under(tool, &dir, &Command::new(binary), &name, &extra)
    })
}

/// The reports of the programs started under a tool, by process id: Valgrind
/// runs the program in its own process, so the child's id is the program's.
static REPORTS: std::sync::Mutex<Vec<(u32, PathBuf)>> = std::sync::Mutex::new(Vec::new());

/// Notes the report `cmd` writes, when it is a command [`command`] made and
/// `pid` is its process.
pub fn started(pid: u32, cmd: &Command) {
    let Some(xml) = cmd
        .get_args()
        .find_map(|a| a.to_str()?.strip_prefix("--xml-file=").map(PathBuf::from))
    else {
        return;
    };
    let mut reports = REPORTS.lock().unwrap_or_else(|e| e.into_inner());
    // An id the kernel handed out again is a new program's.
    reports.retain(|(p, _)| *p != pid);
    reports.push((pid, xml));
}

/// Whether the program in process `pid`, started under a tool, has exited.
///
/// Valgrind writes its `FINISHED` status the moment the program ends, and
/// only then runs its leak check, which a loaded machine can stretch to
/// minutes. So a wait for the program to stop ends here, and the wait for
/// Valgrind's report is the hang cap's.
pub fn program_exited(pid: u32) -> bool {
    let reports = REPORTS.lock().unwrap_or_else(|e| e.into_inner());
    reports.iter().any(|(p, xml)| {
        *p == pid
            && std::fs::read_to_string(xml).is_ok_and(|x| x.contains("<state>FINISHED</state>"))
    })
}

/// Runs `cmd` under `tool` with `extra` flags, leaving its report in `dir/runs`.
/// When memcheck meets an uninitialised value, `cmd` runs again with
/// [`ORIGINS`] as `<run>.origins`. The first run's output is the answer.
///
/// `again` is how to rerun it, for the report.
pub fn run(
    tool: Tool,
    dir: &Path,
    cmd: &Command,
    build: &str,
    again: &str,
    extra: &[&str],
) -> Output {
    let program = Path::new(cmd.get_program()).display().to_string();
    let name = named(tool, dir, &program, build, again);
    let out = under(tool, dir, cmd, &name, extra)
        .capped_output()
        .unwrap_or_else(|e| panic!("cannot start valgrind: {e}"));
    if wants_origins(tool, dir, &name) {
        let origins = format!("{name}.{AGAIN}");
        let _ = under(tool, dir, cmd, &origins, &with_origins(extra)).capped_output();
    }
    out
}

/// What a run's name gains when it runs again with [`ORIGINS`].
const AGAIN: &str = "origins";

/// Whether memcheck's run `name` in `dir`, any of its processes, met an
/// uninitialised value.
fn wants_origins(tool: Tool, dir: &Path, name: &str) -> bool {
    let Ok(runs) = std::fs::read_dir(dir.join("runs")) else {
        return false;
    };
    // `<name>.xml`, or `<name>.<pid>.xml` for a run of many processes.
    let ours = |file: &str| {
        file.strip_prefix(name)
            .and_then(|f| f.strip_suffix(".xml"))
            .is_some_and(|pid| {
                pid.is_empty()
                    || pid
                        .strip_prefix('.')
                        .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
            })
    };
    tool == Tool::Memcheck
        && runs
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|f| ours(f))
            .any(|f| {
                let xml = std::fs::read_to_string(dir.join("runs").join(f)).unwrap_or_default();
                errors(&xml).iter().any(Error::wants_origin)
            })
}

/// `cmd` under `tool`, its report bound for `dir/runs` as the run `name`.
fn under(tool: Tool, dir: &Path, cmd: &Command, name: &str, extra: &[&str]) -> Command {
    let program = Path::new(cmd.get_program());
    let mut wrapped = Command::new(valgrind());
    wrapped
        .args(arguments(tool, dir, name, extra))
        .arg(program)
        .args(cmd.get_args());
    for (key, value) in cmd.get_envs() {
        match value {
            Some(value) => wrapped.env(key, value),
            None => wrapped.env_remove(key),
        };
    }
    if let Some(cwd) = cmd.get_current_dir() {
        wrapped.current_dir(cwd);
    }
    wrapped
}

/// The variable `buri test` reads for a command to start each test process
/// under (`BURI_TEST_RUNNER`, `cli/src/commands/test.rs`).
pub const RUNNER: &str = "BURI_TEST_RUNNER";

/// Has every test process `cmd`, a `buri test`, starts run under the tool the
/// environment asks for, as this harness runs its own programs, and answers
/// the run's name for [`hosted_again`]. A runner the caller set stays.
pub fn hosts(cmd: &mut Command, build: &str) -> Option<String> {
    if cmd.get_envs().any(|(key, _)| key == RUNNER) {
        return None;
    }
    let (tool, dir) = chosen()?;
    let name = named(tool, &dir, TEST_PROCESS, build, &again_for(tool));
    cmd.env(RUNNER, runner_of(tool, &dir, &name, &[]));
    Some(name)
}

/// Runs `cmd`, the `buri test` [`hosts`] named `name`, again with [`ORIGINS`]
/// when one of its test processes met an uninitialised value.
pub fn hosted_again(cmd: &mut Command, name: &str) {
    let Some((tool, dir)) = chosen() else {
        return;
    };
    if wants_origins(tool, &dir, name) {
        let runner = runner_of(tool, &dir, &format!("{name}.{AGAIN}"), &[ORIGINS]);
        let _ = cmd.env(RUNNER, runner).capped_output();
    }
}

/// What [`named`] calls a test process `buri test` started.
const TEST_PROCESS: &str = "a test process `buri test` started";

/// [`RUNNER`]'s value for `tool`: each test process's report goes to
/// `dir/runs`, one per process, all of them one run's.
pub fn runner(tool: Tool, dir: &Path, build: &str, again: &str) -> String {
    runner_of(
        tool,
        dir,
        &named(tool, dir, TEST_PROCESS, build, again),
        &[],
    )
}

/// [`RUNNER`]'s value for the run `name`, with `extra` flags.
fn runner_of(tool: Tool, dir: &Path, name: &str, extra: &[&str]) -> String {
    let mut words = vec![valgrind().display().to_string()];
    words.extend(arguments(tool, dir, &format!("{name}.%p"), extra));
    words.join(" ")
}

/// A new run's name, with its `.about` written: the tool, the program, its
/// build and how to run it again.
fn named(tool: Tool, dir: &Path, program: &str, build: &str, again: &str) -> String {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let runs = dir.join("runs");
    std::fs::create_dir_all(&runs).unwrap();
    let name = format!(
        "{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let about = format!("{}\n{program}\n{build}\n{again}\n", tool.name());
    std::fs::write(runs.join(format!("{name}.about")), about).unwrap();
    name
}

/// Valgrind's arguments for the run `name`, before the program. Valgrind
/// replaces a `%p` in `name` with the process id.
fn arguments(tool: Tool, dir: &Path, name: &str, extra: &[&str]) -> Vec<String> {
    let runs = dir.join("runs");
    let mut args = vec![format!("--tool={}", tool.name())];
    args.extend(
        FLAGS
            .iter()
            .chain(tool.flags())
            // An `extra` flag replaces the one of its name.
            .filter(|f| {
                !extra
                    .iter()
                    .any(|e| e.split('=').next() == f.split('=').next())
            })
            .chain(extra)
            .map(|f| f.to_string()),
    );
    args.push(format!("--suppressions={}", tool.suppressions()));
    args.push("--xml=yes".into());
    args.push(format!(
        "--xml-file={}",
        runs.join(format!("{name}.xml")).display()
    ));
    args.push(format!(
        "--log-file={}",
        runs.join(format!("{name}.log")).display()
    ));
    args
}

/// Valgrind by its full path, so a program given its own `PATH` still starts.
fn valgrind() -> PathBuf {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|dir| dir.join("valgrind"))
        .find(|v| v.is_file())
        .unwrap_or_else(|| PathBuf::from("valgrind"))
}

/// Writes a report for each distinct error in `dir/runs` to `dir/errors`, and
/// answers how many errors there were. A run again with [`ORIGINS`] counts
/// none: its errors only add where a value came from to the reports.
pub fn report(dir: &Path) -> usize {
    let reports = dir.join("errors");
    std::fs::create_dir_all(&reports).unwrap();
    let mut runs: Vec<PathBuf> = std::fs::read_dir(dir.join("runs"))
        .map(|d| d.filter_map(|e| e.ok().map(|e| e.path())).collect())
        .unwrap_or_default();
    runs.retain(|p| p.extension().is_some_and(|e| e == "xml"));
    let again = |p: &PathBuf| {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.split('.').nth(1) == Some(AGAIN))
    };
    // The first runs, then those again with origins.
    runs.sort_by_key(|p| (again(p), p.clone()));
    let mut count = 0;
    for xml in runs {
        // A run of many processes, as `buri test`'s, is `<run>.<pid>.xml`.
        let run = xml
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.split('.').next())
            .unwrap_or_default();
        let origins = again(&xml);
        let about =
            std::fs::read_to_string(xml.with_file_name(format!("{run}.about"))).unwrap_or_default();
        let mut lines = about.splitn(4, '\n');
        let (tool, program, build, again) = (
            lines.next().unwrap_or("?"),
            lines.next().unwrap_or("?"),
            lines.next().unwrap_or("?"),
            lines.next().unwrap_or("?").trim_end(),
        );
        for error in errors(&std::fs::read_to_string(&xml).unwrap_or_default()) {
            if tool == Tool::Helgrind.name()
                && error.unseen_order().is_some()
                && !error.access_is_unattributed()
            {
                continue;
            }
            count += usize::from(!origins);
            let path = reports.join(format!("{}.md", error.signature()));
            // The first program to meet a bug names it, and a run again says
            // where its value came from.
            let told = |text: &str| text.contains(CREATED_BY);
            if !path.exists()
                || (told(&error.text) && !std::fs::read_to_string(&path).is_ok_and(|r| told(&r)))
            {
                std::fs::write(&path, error.report(tool, program, build, again)).unwrap();
            }
        }
    }
    count
}

/// Every report in `dir/errors` as Markdown, ordered by title: each title as a
/// heading, then its body. Empty when there are none.
pub fn summary(dir: &Path) -> String {
    let mut reports: Vec<(String, String)> = std::fs::read_dir(dir.join("errors"))
        .map(|d| {
            d.filter_map(|e| std::fs::read_to_string(e.ok()?.path()).ok())
                .map(|text| {
                    let (title, body) = text.split_once('\n').unwrap_or((&text, ""));
                    (title.to_string(), body.to_string())
                })
                .collect()
        })
        .unwrap_or_default();
    reports.sort();
    reports
        .iter()
        .map(|(title, body)| format!("### {title}\n\n{body}\n"))
        .collect()
}

/// A report for each test that failed in `log`, a test binary's output under
/// `tool`: the test's own failure, which no Valgrind error causes.
///
/// Each is `(signature, report)`. The signature is the tool, build and test,
/// so two shards' copies of one failure are one report.
pub fn failures(log: &str, tool: &str, build: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut lines = log.lines().peekable();
    while let Some(line) = lines.next() {
        let Some(name) = line
            .strip_prefix("---- ")
            .and_then(|l| l.strip_suffix(" stdout ----"))
        else {
            continue;
        };
        let mut output = Vec::new();
        while let Some(next) = lines.peek() {
            if next.starts_with("---- ") || *next == "failures:" {
                break;
            }
            output.push(*next);
            lines.next();
        }
        let output = output.join("\n");
        let signature = fnv(&format!("test failure\n{tool}\n{build}\n{name}"));
        let report = format!(
            "{tool}: test failed: {name} ({build})\n\
             The {tool} job ran this test and it failed on its own, apart from any \
             Valgrind error.\n\n\
             - **Test:** `{name}`\n\
             - **Build:** {build}\n\n\
             ```text\n{output}\n```\n",
            output = output.trim(),
        );
        found.push((signature, report));
    }
    found
}

/// FNV-1a over `key`, as 12 hex digits: no toolchain update changes it.
fn fnv(key: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in key.bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{:012x}", h >> 16)
}

/// One error: its kind, its report as text, the function names of its stacks
/// in order, innermost first, each stack's frames with their places, and the
/// suppression that would silence it.
#[derive(Debug, PartialEq)]
pub struct Error {
    pub kind: String,
    pub text: String,
    pub frames: Vec<String>,
    pub stacks: Vec<Vec<String>>,
    pub suppression: String,
}

/// Helgrind races whose ordering is code helgrind can't see and this
/// repository can't annotate: a race with an access near one of these is
/// theirs, not ours. Each is matched in a stack's top [`NEAR`] frames, above
/// the first of ours.
const UNSEEN: &[(&str, &str)] = &[
    // Its locks are `std`'s futex mutexes. Tokio is checked under loom.
    ("tokio", "tokio's own locks"),
    ("mio::", "tokio's own locks"),
    // musl's `malloc` and `free`, under a lock helgrind can't see in a static
    // binary, which has no `pthread_mutex_lock` for it to intercept.
    ("__libc_malloc_impl", "musl's malloc"),
    ("__libc_free", "musl's malloc"),
    ("__libc_calloc", "musl's malloc"),
    ("__libc_realloc", "musl's malloc"),
    ("aligned_alloc", "musl's malloc"),
    ("posix_memalign", "musl's malloc"),
    ("alloc_slot", "musl's malloc"),
    ("alloc_group", "musl's malloc"),
    ("free_group", "musl's malloc"),
    ("free_meta", "musl's malloc"),
    ("nontrivial_free", "musl's malloc"),
    ("get_meta", "musl's malloc"),
    ("get_nominal_size", "musl's malloc"),
    ("get_slot_index", "musl's malloc"),
    ("enframe", "musl's malloc"),
    ("set_size", "musl's malloc"),
    ("try_avail", "musl's malloc"),
    ("dequeue", "musl's malloc"),
    // Its every caller holds `__malloc_lock` (mallocng `malloc.c`), and
    // helgrind can lose the frames below it (#300).
    ("__malloc_alloc_meta", "musl's malloc"),
    // musl's threads, likewise: creation, exit, its thread-list lock and its
    // futex waits, and `posix_spawn`'s.
    ("pthread_create", "musl's threads"),
    ("pthread_exit", "musl's threads"),
    ("__tl_lock", "musl's threads"),
    ("__lock", "musl's threads"),
    ("__wait", "musl's threads"),
    ("a_store", "musl's threads"),
    ("posix_spawn", "musl's threads"),
    // `std`'s threads: what a spawn hands its thread and a join hands back,
    // ordered by the `pthread_create` and `pthread_join` above.
    ("std::thread", "std's threads"),
    ("std::sys::thread", "std's threads"),
    ("thread_local", "std's threads"),
    ("thread_parking", "std's threads"),
    ("JoinInner", "std's threads"),
    ("lifecycle.rs", "std's threads"),
    // `std`'s spawn, inlined into the runtime's: what it allocates bypasses
    // the runtime's allocator, so a block musl reused isn't fresh, and the
    // new thread reads it before any annotation of ours can order it.
    ("buri_rt::rt::start_thread", "std's threads"),
    ("buri_rt_core::rt::start_thread", "std's threads"),
    // `std`'s `Mutex`, `Once` and `OnceLock`, each a futex: the races are on
    // their own words, as tokio and the test harness use them.
    ("std/src/sync/poison", "std's Mutex"),
    ("std::sync::once", "std's Once"),
    ("once_lock", "std's Once"),
    // `std`'s `Condvar`, a futex word only it touches, with atomics, ordered by
    // its `Mutex`. The runtime's own are `sync.rs`'s and reported as locks, so
    // this is tokio's parker, whose frames can be inlined into a caller and
    // lose tokio's name (#318).
    ("std::sync::poison::condvar::Condvar", "std's Condvar"),
    // `std`'s `Barrier`, a futex mutex and condition variable: the runtime's
    // tests line threads up with it.
    ("std::sync::barrier", "std's Barrier"),
    // `std`'s stdout lock, a futex.
    ("std::io::stdio", "std's stdout"),
    // `std`'s channels order a send before its receive with atomics.
    ("mpmc", "std's channels"),
    // The test harness's own bookkeeping, under `std`'s futex mutexes.
    ("test::event", "the test harness"),
    ("set_output_capture", "the test harness"),
    // `std`'s registry of thread stacks, under `std`'s futex mutex.
    ("thread_info", "std's thread registry"),
];

/// How deep in a stack [`UNSEEN`] looks.
const NEAR: usize = 6;

/// Statics in which a crate caches a value it worked out once, in an atomic.
/// Helgrind reads an atomic's loads and stores as plain accesses. A race is
/// theirs only when its address is inside one of these data symbols, so no
/// other memory is discounted. Each is the symbol's mangled path after its
/// crate's hash.
const CACHES: &[(&str, &str)] = &[
    // An `AtomicPtr` to the `getrandom` function (`backends/
    // linux_android_with_fallback.rs`). Each thread that finds it null works
    // out the same pointer and stores it: a pointer to code, so nothing else
    // needs to be published with it. getrandom 0.3 stores it with `Release`
    // and loads it with `Acquire`, at module level; graviola uses it.
    (
        "9getrandom8backends27linux_android_with_fallback12GETRANDOM_FN",
        "getrandom's cached function",
    ),
    // getrandom 0.4 keeps it in `fill_inner`, relaxed; rand uses it.
    (
        "9getrandom8backends27linux_android_with_fallback10fill_inner12GETRANDOM_FN",
        "getrandom's cached function",
    ),
    // `cpufeatures::new!`'s `AtomicU8`, loaded and stored relaxed (cpufeatures
    // 0.3, `lib.rs`): each thread that finds it unset detects the same
    // features and stores the same byte. `sha1`'s `compress` makes one per
    // architecture, `sha2_hwcap` on arm64 and `shani_cpuid` on x86_64, and
    // `chacha20` makes `avx2_cpuid` on x86_64. Its `sse2_cpuid` never touches
    // its byte: x86_64 always has SSE2.
    (
        "4sha18compress10sha2_hwcap7STORAGE",
        "cpufeatures' cached detection",
    ),
    (
        "4sha18compress11shani_cpuid7STORAGE",
        "cpufeatures' cached detection",
    ),
    (
        "8chacha2010avx2_cpuid7STORAGE",
        "cpufeatures' cached detection",
    ),
];

impl Error {
    /// Whether a race's own access is one frame of Rust source: a function
    /// with a caller, whose caller helgrind lost, so it can't be told who made
    /// it. A race that can't be attributed isn't discounted, whatever the
    /// other side of it is. A libc frame alone is only where libc has no
    /// unwind information.
    pub fn access_is_unattributed(&self) -> bool {
        self.kind == "Race"
            && self
                .stacks
                .first()
                .is_some_and(|s| s.len() == 1 && s[0].contains(".rs:"))
    }

    /// The data symbol a race's address is inside, as helgrind names it:
    /// mangled, less the `.<n>` LLVM can add to a private one.
    fn data_symbol(&self) -> Option<&str> {
        let (_, rest) = self.text.split_once("inside data symbol \"")?;
        let (name, _) = rest.split_once('"')?;
        Some(match name.rsplit_once('.') {
            Some((head, n)) if n.bytes().all(|b| b.is_ascii_digit()) => head,
            _ => name,
        })
    }

    /// Why helgrind can't order this race, when it is ordered by code it
    /// can't see: a race on one of the [`CACHES`], [`UNSEEN`], or an `Arc`'s
    /// last owner dropping what it holds, after a decrement whose ordering
    /// helgrind doesn't model.
    pub fn unseen_order(&self) -> Option<&'static str> {
        if let Some(symbol) = self.data_symbol().filter(|_| self.kind == "Race") {
            // The path follows the crate's hash, `Cs<hash>_`.
            let cache = CACHES.iter().find(|(path, _)| {
                symbol
                    .strip_suffix(path)
                    .is_some_and(|head| head.ends_with('_'))
            });
            if let Some((_, why)) = cache {
                return Some(why);
            }
        }
        for stack in &self.stacks {
            for frame in stack.iter().take(NEAR) {
                // The name, and the file where there's one, say whose code a
                // frame is; the object it's in, a path under the checkout,
                // says nothing.
                let name = frame.split_once(" in /").map_or(frame.as_str(), |(n, _)| n);
                if let Some((_, why)) = UNSEEN.iter().find(|(p, _)| name.contains(p)) {
                    return Some(why);
                }
                // Below our own code is only where it was called from.
                if name.contains("buri") {
                    break;
                }
            }
        }
        self.stacks
            .iter()
            .flatten()
            .any(|f| f.contains("Arc") && f.contains("drop_slow"))
            .then_some("an Arc's last drop")
    }
}

/// How memcheck with [`ORIGINS`] begins the stack of where an uninitialised
/// value came from.
const CREATED_BY: &str = "Uninitialised value was created by";

impl Error {
    /// Whether this error is an uninitialised value, which [`ORIGINS`] tells
    /// the origin of.
    pub fn wants_origin(&self) -> bool {
        self.text.to_lowercase().contains("uninitialised")
    }
}

/// Frames that are where memory came from or was copied, not who misused it.
const PLUMBING: &[&str] = &[
    "buri_rt::allocator::",
    "buri_rt_core::allocator::",
    "__rustc::__rust_",
    "buri_rt_alloc",
    "malloc",
    "calloc",
    "realloc",
    "free",
    "mem",
];

impl Error {
    /// The first frame that isn't [`PLUMBING`]: the access, where its stack
    /// has names, or else where the memory came from.
    pub fn culprit(&self) -> &str {
        self.frames
            .iter()
            .find(|f| !PLUMBING.iter().any(|p| f.starts_with(p)))
            .map_or("an unnamed frame", String::as_str)
    }

    /// The kind and the culprit, hashed. The same bug at another line, from
    /// another caller, build or program has the same signature.
    pub fn signature(&self) -> String {
        fnv(&format!("{}\n{}", self.kind, self.culprit()))
    }

    /// The report: a title line, then the body.
    pub fn report(&self, tool: &str, program: &str, build: &str, again: &str) -> String {
        format!(
            "{tool}: {kind} in {culprit}\n\
             The {tool} job found this.\n\n\
             - **Program:** `{program}`\n\
             - **Build:** {build}\n\n\
             ```text\n{text}```\n\n\
             Reproduce on Linux from the repository root, then read \
             `/tmp/{tool}/runs/*.log`:\n\n\
             ```sh\n{again}\n```\n\n\
             <details><summary>A suppression, for when this isn't a bug</summary>\n\n\
             ```text\n{suppression}\n```\n\n</details>\n",
            kind = self.kind,
            suppression = self.suppression,
            culprit = self.culprit(),
            text = self.text,
        )
    }
}

/// The errors in memcheck's XML, in order.
pub fn errors(xml: &str) -> Vec<Error> {
    let mut found = Vec::new();
    let mut rest = xml;
    while let Some((error, after)) = element(rest, "error") {
        rest = after;
        let kind = element(error, "kind")
            .map(|(k, _)| unescape(k))
            .unwrap_or_default();
        let mut text = String::new();
        let mut frames = Vec::new();
        let mut stacks = Vec::new();
        // The parts that print, in the order they come.
        let mut at = error;
        while let Some((tag, body, after)) = next_of(at, &["what", "xwhat", "auxwhat", "stack"]) {
            at = after;
            match tag {
                "what" => text.push_str(&format!("{}\n", unescape(body))),
                "xwhat" => {
                    let what = element(body, "text")
                        .map(|(t, _)| unescape(t))
                        .unwrap_or_default();
                    text.push_str(&format!("{what}\n"));
                }
                "auxwhat" => text.push_str(&format!(" {}\n", unescape(body))),
                _ => {
                    let mut stack = Vec::new();
                    let mut lead = "at";
                    let mut rest = body;
                    while let Some((frame, after)) = element(rest, "frame") {
                        rest = after;
                        let field = |name: &str| element(frame, name).map(|(v, _)| unescape(v));
                        let name = field("fn").map(|f| without_hash(&f));
                        let place = match (field("file"), field("line"), field("obj")) {
                            (Some(file), Some(line), _) => {
                                format!("{}:{line}", library_file(field("dir"), file))
                            }
                            (_, _, Some(obj)) => format!("in {obj}"),
                            _ => String::new(),
                        };
                        text.push_str(&format!(
                            "   {lead} {} ({place})\n",
                            name.as_deref().unwrap_or("???")
                        ));
                        lead = "by";
                        // The file too: a frame `std` inlined is a bare name.
                        stack.push(format!("{} {place}", name.as_deref().unwrap_or("???")));
                        // Not the `std` inlined into a caller, such as an
                        // atomic's `store`: the caller is the culprit.
                        if !place.starts_with("library/") {
                            frames.extend(name);
                        }
                    }
                    stacks.push(stack);
                }
            }
        }
        let suppression = element(error, "rawtext")
            .map(|(raw, _)| {
                raw.trim()
                    .trim_start_matches("<![CDATA[")
                    .trim_end_matches("]]>")
                    .trim()
                    .to_string()
            })
            .unwrap_or_default();
        found.push(Error {
            kind,
            text,
            frames,
            stacks,
            suppression,
        });
    }
    found
}

/// A frame's file, as `library/<crate>/src/…` when it is the `std` a crate
/// inlined.
///
/// Without `rust-src` that `std` is named as the prebuilt one names it,
/// relative, and helgrind gives the whole `library/…` path as the file. With
/// `rust-src`, rustc names its sources in the toolchain instead, and helgrind
/// splits that absolute path into a directory and a bare file name.
fn library_file(dir: Option<String>, file: String) -> String {
    match dir
        .as_deref()
        .and_then(|d| d.split_once("/lib/rustlib/src/rust/"))
    {
        Some((_, library)) => format!("{library}/{file}"),
        None => file,
    }
}

/// The first `<tag>…</tag>` in `xml`: its body, and what follows it.
fn element<'a>(xml: &'a str, tag: &str) -> Option<(&'a str, &'a str)> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = start + xml[start..].find(&close)?;
    Some((&xml[start..end], &xml[end + close.len()..]))
}

/// Whichever of `tags` comes first in `xml`, with its body and what follows.
fn next_of<'a>(xml: &'a str, tags: &[&'static str]) -> Option<(&'static str, &'a str, &'a str)> {
    let (_, tag) = tags
        .iter()
        .filter_map(|&t| xml.find(&format!("<{t}>")).map(|at| (at, t)))
        .min()?;
    element(xml, tag).map(|(body, after)| (tag, body, after))
}

fn unescape(s: &str) -> String {
    s.trim()
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// A symbol without the hash suffix a build or a type adds: Rust's
/// `::h<16 hex digits>`, and the `.<32 hex digits>` of Buri's glue, so one bug
/// in the glue of many types is one report.
fn without_hash(name: &str) -> String {
    let hex = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_hexdigit());
    match (name.rsplit_once("::h"), name.rsplit_once('.')) {
        (Some((head, hash)), _) if hex(hash, 16) => head.to_string(),
        (_, Some((head, hash))) if hex(hash, 32) => head.to_string(),
        _ => name.to_string(),
    }
}

#[test]
fn an_error_reads_back_with_its_frames_and_a_stable_signature() {
    let xml = r#"<valgrindoutput>
<error>
  <unique>0x0</unique>
  <kind>InvalidRead</kind>
  <what>Invalid read of size 8</what>
  <stack>
    <frame><ip>0x1</ip><obj>/p</obj><fn>memcpy</fn></frame>
    <frame><ip>0x2</ip><obj>/p</obj><fn>buri_rt_list_get</fn><dir>/r</dir><file>list.rs</file><line>12</line></frame>
    <frame><ip>0x3</ip><obj>/p</obj><fn>buri::lib::total::h0123456789abcdef</fn></frame>
    <frame><ip>0x4</ip><obj>/p</obj></frame>
  </stack>
  <auxwhat>Address 0x10 is 16 bytes inside a block of size 48 free&apos;d</auxwhat>
  <stack>
    <frame><ip>0x5</ip><obj>/p</obj><fn>buri_rt_free</fn><file>memory.rs</file><line>9</line></frame>
  </stack>
  <suppression>
    <sname>insert_a_suppression_name_here</sname>
    <rawtext>
<![CDATA[
{
   <insert_a_suppression_name_here>
   Memcheck:Addr8
   fun:memcpy
}
]]>
    </rawtext>
  </suppression>
</error>
<error>
  <kind>UninitCondition</kind>
  <what>Conditional jump or move depends on uninitialised value(s)</what>
  <stack><frame><ip>0x6</ip><obj>/p</obj></frame></stack>
  <auxwhat>Uninitialised value was created by a heap allocation</auxwhat>
  <stack>
    <frame><ip>0x7</ip><fn>buri_rt::allocator::system_alloc</fn></frame>
    <frame><ip>0x8</ip><fn>buri.glue.release_elems.dc36b4dd995183993ac57eaf625b0de6</fn></frame>
  </stack>
</error>
<error>
  <kind>Leak_DefinitelyLost</kind>
  <xwhat><text>48 bytes in 1 blocks are definitely lost</text><leakedbytes>48</leakedbytes></xwhat>
  <stack><frame><ip>0x9</ip><fn>malloc</fn></frame></stack>
</error>
</valgrindoutput>"#;
    let found = errors(xml);
    assert_eq!(found.len(), 3);
    assert_eq!(found[0].kind, "InvalidRead");
    assert_eq!(
        found[0].frames,
        [
            "memcpy",
            "buri_rt_list_get",
            "buri::lib::total",
            "buri_rt_free"
        ]
    );
    assert_eq!(
        found[0].text,
        "Invalid read of size 8\n   at memcpy (in /p)\n   by buri_rt_list_get (list.rs:12)\n   \
         by buri::lib::total (in /p)\n   by ??? (in /p)\n \
         Address 0x10 is 16 bytes inside a block of size 48 free'd\n   at buri_rt_free (memory.rs:9)\n"
    );
    // Past the copy and the allocator, to who misused the memory.
    assert_eq!(found[0].culprit(), "buri_rt_list_get");
    assert_eq!(found[1].culprit(), "buri.glue.release_elems");
    assert_eq!(found[2].culprit(), "an unnamed frame");
    assert_eq!(
        found[2].text,
        "48 bytes in 1 blocks are definitely lost\n   at malloc ()\n"
    );
    // Another line, caller or hash suffix is the same bug.
    let moved = xml
        .replace("<line>12</line>", "<line>40</line>")
        .replace(
            "buri::lib::total::h0123456789abcdef",
            "buri::lib::other::hfedcba9876543210",
        )
        .replace(
            "dc36b4dd995183993ac57eaf625b0de6",
            "12f94a3a22e7f9c6ec20450fab2a81ab",
        );
    let again = errors(&moved);
    assert_eq!(again[0].signature(), found[0].signature());
    assert_eq!(again[1].signature(), found[1].signature());
    assert_ne!(found[0].signature(), found[1].signature());
    let report = found[0].report("memcheck", "/t/program", "stencil debug", "cargo test");
    assert!(report.starts_with("memcheck: InvalidRead in buri_rt_list_get\n"));
    assert_eq!(
        found[0].suppression,
        "{\n   <insert_a_suppression_name_here>\n   Memcheck:Addr8\n   fun:memcpy\n}"
    );
    assert!(report.contains(&found[0].suppression));
}

#[test]
fn a_race_whose_access_has_one_frame_is_a_finding_even_when_tokio_orders_it() {
    let dir = std::env::temp_dir().join(format!("buri-onefr-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("runs")).unwrap();
    let race = |access: &str| {
        format!(
            "<error><kind>Race</kind><xwhat><text>Possible data race</text></xwhat>\
             <stack>{access}</stack><auxwhat>This conflicts with a previous write</auxwhat>\
             <stack><frame><fn>tokio::runtime::time::TimerHandle::fire</fn></frame></stack></error>"
        )
    };
    let one = "<frame><fn>Timespec::now</fn><file>time.rs</file><line>75</line></frame>";
    // A libc function alone is a stack libc left no way to unwind.
    let libc = "<frame><fn>__libc_free</fn><obj>/t/program</obj></frame>";
    let two = "<frame><fn>Timespec::now</fn></frame><frame><fn>buri_rt::rt::sleep</fn></frame>";
    let about = "helgrind\n/t/program\nstencil debug\ncargo test";
    for (name, access, found) in [("one", one, 1), ("two", two, 0), ("libc", libc, 0)] {
        std::fs::write(dir.join(format!("runs/{name}.about")), about).unwrap();
        std::fs::write(
            dir.join(format!("runs/{name}.xml")),
            format!("<valgrindoutput>{}</valgrindoutput>", race(access)),
        )
        .unwrap();
        assert_eq!(report(&dir), found, "{name}");
        std::fs::remove_file(dir.join(format!("runs/{name}.xml"))).unwrap();
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_race_ordered_by_code_helgrind_cannot_see_is_not_ours() {
    let race = |second: &str| {
        format!(
            "<error><kind>Race</kind><xwhat><text>Possible data race</text></xwhat>\
             <stack><frame><fn>buri_rt::rt::thread_loop</fn></frame></stack>\
             <auxwhat>This conflicts with a previous write</auxwhat>\
             <stack><frame><fn>write</fn></frame>{second}</stack></error>"
        )
    };
    let frame = |name: &str| format!("<frame><fn>{name}</fn></frame>");
    assert_eq!(
        errors(&race(&frame("buri_rt::rt::push")))[0].unseen_order(),
        None
    );
    let tokio = errors(&race(&frame("tokio::sync::notify::Notify::notify_waiters")));
    assert_eq!(tokio[0].unseen_order(), Some("tokio's own locks"));
    // Below our code, tokio or `std`'s threads are where it was called from,
    // not why.
    let called = errors(&race(
        &(frame("buri_rt::net::serve") + &frame("tokio::runtime::task::raw::poll")),
    ));
    assert_eq!(called[0].unseen_order(), None);
    let spawned = errors(&race(
        &(frame("buri_rt::rt::tests::a_close")
            + &frame("{closure#0}<std::thread::lifecycle::spawn_unchecked>")),
    ));
    assert_eq!(spawned[0].unseen_order(), None);
    // A frame with no line information is named with its object, whose path
    // can hold "buri" without the frame being the runtime's.
    let checkout = |name: &str| {
        format!(
            "<frame><obj>/home/runner/work/buri/buri/target/program</obj><fn>{name}</fn></frame>"
        )
    };
    let unlined = errors(&race(
        &(checkout("__rustc::__rust_realloc")
            + &checkout("core::ptr::drop_in_place::<tokio::io::async_fd::AsyncFd<i32>>")
            + &checkout("buri_rt::net::sockets::retire")),
    ));
    assert_eq!(unlined[0].unseen_order(), Some("tokio's own locks"));
    let ours = errors(&race(
        &(checkout("buri_rt::net::sockets::retire") + &checkout("tokio::runtime::task::raw::poll")),
    ));
    assert_eq!(ours[0].unseen_order(), None);
    // Nor does the object say whose code a frame is when its path holds the
    // name of code helgrind can't see.
    let elsewhere = |name: &str| {
        format!(
            "<frame><obj>/home/runner/work/tokio/tokio/target/program</obj><fn>{name}</fn></frame>"
        )
    };
    let moved = errors(&race(&elsewhere("buri_rt::net::sockets::retire")));
    assert_eq!(moved[0].unseen_order(), None);
    // The `std` inlined into a caller isn't the culprit; the caller is.
    let inlined = errors(
        "<error><kind>Race</kind><stack>\
         <frame><fn>atomic_store&lt;u64&gt;</fn><file>library/core/src/sync/atomic.rs</file><line>9</line></frame>\
         <frame><fn>buri_rt_incref</fn><file>memory.rs</file><line>1926</line></frame></stack></error>",
    );
    assert_eq!(inlined[0].culprit(), "buri_rt_incref");
    let drops: String = (0..10).map(|_| frame("drop_glue")).collect();
    let arc = errors(&race(
        &(drops + &frame("<alloc::sync::Arc<buri_rt::rt::Task>>::drop_slow")),
    ));
    assert_eq!(arc[0].unseen_order(), Some("an Arc's last drop"));
    // Helgrind can lose the rest of the stack below a frame musl inlined, so
    // the race has only `alloc_meta`'s own frames (issue #300).
    let meta = errors(
        "<error><kind>Race</kind><stack>\
         <frame><fn>__malloc_alloc_meta</fn><file>malloc.c</file><line>110</line></frame>\
         <frame><fn>__malloc_alloc_meta</fn><file>malloc.c</file><line>42</line></frame></stack></error>",
    );
    assert_eq!(meta[0].unseen_order(), Some("musl's malloc"));
    // A notify on `std`'s futex condition variable, inlined into tokio's
    // oneshot so no frame names tokio (issue #318).
    let notify = errors(
        "<error><kind>Race</kind><stack>\
         <frame><fn>atomic_add&lt;u32, u32&gt;</fn><file>atomic.rs</file><line>4029</line></frame>\
         <frame><fn>fetch_add</fn><file>atomic.rs</file><line>3220</line></frame>\
         <frame><fn>notify_one</fn><file>futex.rs</file><line>23</line></frame>\
         <frame><fn>&lt;std::sync::poison::condvar::Condvar&gt;::notify_one</fn><file>condvar.rs</file><line>452</line></frame>\
         <frame><fn>complete&lt;&amp;str&gt;</fn><file>src/sync/oneshot.rs</file><line>1310</line></frame>\
         <frame><fn>send&lt;&amp;str&gt;</fn><file>src/sync/oneshot.rs</file><line>636</line></frame>\
         <frame><fn>{closure#0}</fn><file>rt.rs</file><line>3493</line></frame></stack></error>",
    );
    assert_eq!(notify[0].unseen_order(), Some("std's Condvar"));
    // The same `std` named by a toolchain with `rust-src`: helgrind gives the
    // directory and the bare file name apart.
    let src = "/nix/store/x-rust-minimal-1.99.0/lib/rustlib/src/rust/library";
    let from_source = errors(&format!(
        "<error><kind>Race</kind><stack>\
         <frame><fn>atomic_load&lt;u8&gt;</fn><dir>{src}/core/src/sync</dir><file>atomic.rs</file><line>3994</line></frame>\
         <frame><fn>get</fn><dir>{src}/std/src/sync</dir><file>poison.rs</file><line>138</line></frame>\
         <frame><fn>lock&lt;()&gt;</fn><dir>/r/tokio-1.53.1/src/loom/std</dir><file>mutex.rs</file><line>22</line></frame>\
         <frame><fn>&lt;tokio::runtime::park::Inner&gt;::unpark</fn><dir>/r/tokio-1.53.1/src/runtime</dir><file>park.rs</file><line>201</line></frame>\
         </stack></error>"
    ));
    assert_eq!(from_source[0].unseen_order(), Some("std's Mutex"));
    assert_eq!(from_source[0].culprit(), "lock<()>");
}

#[test]
fn a_race_on_a_crates_cached_static_is_theirs_and_one_beside_it_is_ours() {
    let race = |symbol: &str| {
        errors(&format!(
            "<error><kind>Race</kind><xwhat><text>Possible data race</text></xwhat>\
             <stack><frame><fn>graviola::random::fill</fn></frame>\
             <frame><fn>buri_rt::net::park</fn></frame></stack>\
             <auxwhat>This conflicts with a previous write</auxwhat>\
             <stack><frame><fn>graviola::random::fill</fn></frame>\
             <frame><fn>buri_rt::net::park</fn></frame></stack>\
             <auxwhat>Address 0x4867400 is 0 bytes inside data symbol \"{symbol}\"</auxwhat>\
             </error>"
        ))
        .remove(0)
        .unseen_order()
    };
    assert_eq!(
        race(
            "_RNvNtNtCs7KpMq7MW6nX_9getrandom8backends27linux_android_with_fallback12GETRANDOM_FN"
        ),
        Some("getrandom's cached function")
    );
    assert_eq!(
        race(
            "_RNvNvNtNtCsggf0CudehDp_9getrandom8backends27linux_android_with_fallback10fill_inner12GETRANDOM_FN"
        ),
        Some("getrandom's cached function")
    );
    assert_eq!(
        race("_RNvNtNtCsjeBsmaqaAjw_4sha18compress10sha2_hwcap7STORAGE.0"),
        Some("cpufeatures' cached detection")
    );
    assert_eq!(
        race("_RNvNtNtCsjeBsmaqaAjw_4sha18compress11shani_cpuid7STORAGE"),
        Some("cpufeatures' cached detection")
    );
    assert_eq!(
        race("_RNvNtCscyqm7moH52T_8chacha2010avx2_cpuid7STORAGE"),
        Some("cpufeatures' cached detection")
    );
    // The same frames on a static of ours, or one a name merely ends like.
    assert_eq!(race("_RNvNtCs1a2b3c_7buri_rt3net7PENDING"), None);
    assert_eq!(
        race(
            "_RNvNtNtNtNtCs1a2b3c_7buri_rt3net9getrandom8backends27linux_android_with_fallback12GETRANDOM_FN"
        ),
        None
    );
}

#[test]
fn a_failed_test_is_its_own_report() {
    let log = "running 2 tests
test conformance::shard_7 ... FAILED
test conformance::shard_6 ... ok

failures:

---- conformance::shard_7 stdout ----

thread 'conformance::shard_7' panicked at cli/tests/native/conformance.rs:1443:5:
1 files failed:
`numbers/integers.buri` exited 1:
assert.equal failed

failures:
    conformance::shard_7

test result: FAILED. 1 passed; 1 failed
";
    let found = failures(log, "memcheck", "llvm release");
    assert_eq!(found.len(), 1);
    let (signature, report) = &found[0];
    assert!(report.starts_with("memcheck: test failed: conformance::shard_7 (llvm release)\n"));
    assert!(report.contains("`numbers/integers.buri` exited 1:\nassert.equal failed\n```"));
    assert_ne!(*signature, failures(log, "memcheck", "stencil debug")[0].0);
    assert!(failures("test result: ok. 2 passed", "memcheck", "stencil debug").is_empty());
}

/// What a run of the tool leaves for the job's log and summary: each distinct
/// error once, under its title, and the count that fails the job.
#[test]
fn a_report_counts_the_errors_and_summarizes_each_distinct_one() {
    let dir = std::env::temp_dir().join(format!("buri-summary-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("runs")).unwrap();
    let error = r#"<valgrindoutput><error>
  <kind>InvalidRead</kind>
  <what>Invalid read of size 8</what>
  <stack><frame><ip>0x1</ip><fn>buri_rt_list_get</fn><file>list.rs</file><line>12</line></frame></stack>
</error></valgrindoutput>"#;
    // One bug met by two programs.
    for run in ["a", "b"] {
        std::fs::write(dir.join(format!("runs/{run}.xml")), error).unwrap();
        std::fs::write(
            dir.join(format!("runs/{run}.about")),
            format!("memcheck\n/t/{run}\nstencil debug\ncargo test\n"),
        )
        .unwrap();
    }
    assert_eq!(report(&dir), 2);
    std::fs::write(
        dir.join("errors/0.md"),
        "memcheck: test failed: e2e::x (llvm release)\nIt failed.\n",
    )
    .unwrap();
    let text = summary(&dir);
    assert_eq!(text.matches("### ").count(), 2, "{text}");
    assert!(
        text.contains(
            "### memcheck: InvalidRead in buri_rt_list_get\n\nThe memcheck job found this."
        ),
        "{text}"
    );
    assert!(
        text.contains("### memcheck: test failed: e2e::x (llvm release)\n\nIt failed.\n"),
        "{text}"
    );
    assert!(
        text.contains("`/t/a`") && !text.contains("`/t/b`"),
        "{text}"
    );

    let clean = dir.join("clean");
    std::fs::create_dir_all(clean.join("runs")).unwrap();
    assert_eq!(report(&clean), 0);
    assert_eq!(summary(&clean), "");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A run again with origins adds where a value came from to the first run's
/// report, and counts nothing more.
#[test]
fn a_run_again_with_origins_tells_the_first_runs_report_where_the_value_came_from() {
    let dir = std::env::temp_dir().join(format!("buri-origins-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("runs")).unwrap();
    let frame =
        "<frame><ip>0x1</ip><fn>buri_rt_list_get</fn><file>list.rs</file><line>12</line></frame>";
    let without = format!(
        "<valgrindoutput><error><kind>UninitCondition</kind>\
         <what>Conditional jump or move depends on uninitialised value(s)</what>\
         <stack>{frame}</stack></error></valgrindoutput>"
    );
    let with = format!(
        "<valgrindoutput><error><kind>UninitCondition</kind>\
         <what>Conditional jump or move depends on uninitialised value(s)</what>\
         <stack>{frame}</stack>\
         <auxwhat>Uninitialised value was created by a heap allocation</auxwhat>\
         <stack><frame><ip>0x2</ip><fn>malloc</fn></frame></stack></error></valgrindoutput>"
    );
    std::fs::write(dir.join("runs/1-0.4.xml"), &without).unwrap();
    std::fs::write(dir.join("runs/1-0.origins.5.xml"), &with).unwrap();
    std::fs::write(
        dir.join("runs/1-0.about"),
        "memcheck\n/t/a\nstencil debug\ncargo test\n",
    )
    .unwrap();
    assert!(errors(&without)[0].wants_origin());
    assert_eq!(report(&dir), 1);
    let text = summary(&dir);
    assert_eq!(text.matches("### ").count(), 1, "{text}");
    assert!(
        text.contains("Uninitialised value was created by a heap allocation"),
        "{text}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Memcheck runs a program without origins, and one that met an uninitialised
/// value runs again with them, so its report says where the value came from.
#[test]
fn an_uninitialised_value_is_reported_with_where_it_came_from() {
    if chosen_tool() != Some(Tool::Memcheck) {
        crate::ci::deferred_to(
            "native::valgrind",
            "Memcheck",
            "BURI_MEMCHECK isn't set, so valgrind may not be here",
        );
        return;
    }
    let dir = std::env::temp_dir().join(format!("buri-uninit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("uninit.c");
    std::fs::write(
        &source,
        "#include <stdio.h>\n#include <stdlib.h>\n\
         int main(void) {\n  int *p = malloc(sizeof *p);\n  \
         if (*p > 0) puts(\"a\"); else puts(\"b\");\n  free(p);\n  return 0;\n}\n",
    )
    .unwrap();
    let program = dir.join("uninit");
    let compiled = Command::new(std::env::var("CC").unwrap_or_else(|_| "cc".into()))
        .args(["-O0", "-g", "-o"])
        .arg(&program)
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    let reports = dir.join("reports");
    let out = run(
        Tool::Memcheck,
        &reports,
        &Command::new(&program),
        "c",
        "again",
        &[],
    );
    assert!(out.status.success());
    assert_eq!(report(&reports), 1);
    let text = summary(&reports);
    assert!(
        text.contains("Uninitialised value was created by a heap allocation"),
        "{text}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}
