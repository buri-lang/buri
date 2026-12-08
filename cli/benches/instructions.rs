//! The instruction-count gate: fixed workloads, counted by cachegrind and held
//! to `instructions/baseline.txt` (design/PERFORMANCE.md §9).
//!
//! ```text
//! cargo bench -p buri --features backend-llvm --bench instructions               # check
//! cargo bench -p buri --features backend-llvm --bench instructions -- --bless    # rewrite the baseline
//! cargo bench -p buri --features backend-llvm --bench instructions -- --runs=3   # and show the spread
//! cargo bench -p buri --features backend-llvm --bench instructions -- run/       # only names containing `run/`
//! cargo bench -p buri --features backend-llvm --bench instructions -- --levels   # stencils against LLVM's levels
//! cargo bench -p buri --features backend-llvm --bench instructions -- --kernels  # the runtime kernels against C and Rust
//! cargo bench -p buri --features rc-counts --bench instructions -- --kernels     # and their retains and releases
//! cargo bench -p buri --bench instructions                                       # aarch64: the runtime benchmark only
//! ```
//!
//! Linux only, but for `--kernels`, which also counts on macOS. On x86_64 it counts every workload but `run-dev/kvstore`; on
//! aarch64 it counts only that one, the stencil build of the runtime benchmark
//! in `kvstore`, so the arm64 job needs no LLVM. Every measured process is
//! pinned to one core, so the compiler and the runtime start no workers and the
//! count doesn't depend on scheduling.

#![allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "benchmark harness, like `compiler.rs`: its printing is its output, \
              and a harness that can't set up a workload should stop rather than \
              report a number."
)]

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// How much a count may grow before the gate fails.
const THRESHOLD: f64 = 0.02;

/// How far apart `--runs` may read before the gate calls a workload unsteady.
/// A twentieth of the threshold; measured spreads are under a thousandth of it.
const STEADY: f64 = 0.001;

/// Fixed rather than temporary, so every machine hands the compiler the same
/// paths. Two gates at once on one machine share it, so don't run two.
const ROOT: &str = "/tmp/buri-instructions";

/// The runtime workloads, each a package under `instructions/programs`.
const PROGRAMS: [&str; 7] = [
    "floats", "lists", "maps", "match", "sort", "strings", "tree",
];

/// The runtime benchmark: a repository of its own, and the binary its soak run
/// builds. `--levels` counts it beside [`PROGRAMS`].
const BENCHMARK: (&str, &str) = ("kvstore", "apps/soak/soak");

/// `--kernels`: the runtime kernels of design/PERFORMANCE.md §6.2, each a
/// package under `instructions/kernels` with a C and a Rust version beside it.
/// They aren't gate rows.
const KERNELS: [&str; 6] = [
    "primes",
    "queens",
    "matmul",
    "pipeline",
    "concat",
    "concat_int",
];

/// What the `buri test` workload adds to one test file before its measured run.
const EDIT: &str =
    "\ntest \"an edit the gate makes\" {\n    assert.equal(fromCents(7), fromCents(7));\n}\n";

fn main() {
    let args: Vec<String> = std::env::args()
        .skip(1)
        .filter(|a| a != "--bench")
        .collect();
    let bless = args.iter().any(|a| a == "--bless");
    let runs: usize = args
        .iter()
        .find_map(|a| a.strip_prefix("--runs="))
        .map_or(1, |n| n.parse().expect("--runs=<count>"));
    let filter = args
        .iter()
        .find(|a| !a.starts_with("--"))
        .cloned()
        .unwrap_or_default();

    if args.iter().any(|a| a == "--kernels") {
        if !cfg!(feature = "backend-llvm") {
            eprintln!("`--kernels` needs `--features backend-llvm`: it builds with `--release`");
            std::process::exit(2);
        }
        kernels(
            &filter,
            args.iter()
                .any(|a| a.starts_with("--runs="))
                .then_some(runs),
        );
        return;
    }
    if !cfg!(target_os = "linux") {
        eprintln!("the instruction-count gate runs on Linux only: cachegrind does (design/PERFORMANCE.md §9)");
        std::process::exit(2);
    }
    let arch = std::env::consts::ARCH;
    let levels_asked = args.iter().any(|a| a == "--levels");
    if !cfg!(feature = "backend-llvm") && (arch != "aarch64" || levels_asked) {
        eprintln!("this needs `--features backend-llvm`: it builds with `--release` (design/PERFORMANCE.md §9)");
        std::process::exit(2);
    }
    let gate = Gate::new();
    if levels_asked {
        let passed = levels(&gate, &filter);
        std::process::exit(i32::from(!passed));
    }
    let toolchain = toolchain();

    let mut measured = BTreeMap::new();
    let mut unsteady = Vec::new();
    for name in gate.workloads().into_iter().filter(|n| n.contains(&filter)) {
        let started = std::time::Instant::now();
        let counts: Vec<u64> = (0..runs).map(|_| gate.measure(&name)).collect();
        eprintln!("measured {name}: {counts:?} in {:.1?}", started.elapsed());
        let (lo, hi) = (*counts.iter().min().unwrap(), *counts.iter().max().unwrap());
        if percent(lo, hi) > STEADY * 100.0 {
            unsteady.push(format!("{name}: {lo}..{hi}, {:+.4}%", percent(lo, hi)));
        }
        measured.insert(name, lo);
    }

    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("benches/instructions/baseline.txt");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let baseline = Baseline::parse(&text);
    let next = baseline.with(arch, &toolchain, &measured, filter.is_empty());
    let written = Path::new(ROOT).join("baseline.txt");
    std::fs::write(&written, next.render()).unwrap();

    if bless {
        std::fs::write(&path, next.render()).unwrap();
        println!("wrote {}", path.display());
        return;
    }
    let verdict = compare(&baseline, arch, &toolchain, &measured, filter.is_empty());
    println!("{}", verdict.report.trim_end());
    if verdict.failed {
        println!(
            "\nIf the change is deliberate, re-bless: run the gate with `-- --bless` (design/PERFORMANCE.md §9),\n\
             or commit {} from this run as cli/benches/instructions/baseline.txt.",
            written.display()
        );
    }
    if !unsteady.is_empty() {
        println!(
            "\nThese counts moved between runs, so they can't gate anything. Find what varies; \
             don't raise the threshold:\n  {}",
            unsteady.join("\n  ")
        );
    }
    if verdict.failed || !unsteady.is_empty() {
        std::process::exit(1);
    }
}

fn percent(base: u64, now: u64) -> f64 {
    (now as f64 - base as f64) / base as f64 * 100.0
}

/// The tools a count depends on besides this repository's code. A change to
/// any of them moves counts, so the baseline is only compared under the same.
fn toolchain() -> String {
    let first_line = |program: &str, args: &[&str]| -> String {
        Command::new(program)
            .args(args)
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .and_then(|s| s.lines().next().map(str::to_string))
            .unwrap_or_else(|| format!("{program} ?"))
    };
    let llvm_config = std::env::var("LLVM_SYS_211_PREFIX").map_or_else(
        |_| "llvm-config".to_string(),
        |p| format!("{p}/bin/llvm-config"),
    );
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".to_string());
    [
        first_line("rustc", &["-V"]),
        format!("LLVM {}", first_line(&llvm_config, &["--version"])),
        first_line(&cc, &["--version"]),
        first_line("valgrind", &["--version"]),
        format!("glibc {}", glibc()),
    ]
    .join("; ")
}

/// The C library this binary, and so the `buri` built beside it, runs on.
#[cfg(target_os = "linux")]
fn glibc() -> String {
    unsafe extern "C" {
        fn gnu_get_libc_version() -> *const std::ffi::c_char;
    }
    // SAFETY: glibc returns a static, NUL-terminated string.
    unsafe { std::ffi::CStr::from_ptr(gnu_get_libc_version()) }
        .to_string_lossy()
        .into_owned()
}

#[cfg(not(target_os = "linux"))]
fn glibc() -> String {
    String::from("?")
}

struct Gate {
    buri: PathBuf,
    taskset: PathBuf,
    valgrind: PathBuf,
    /// The builds of each repository, one per [`Level`] asked for, made once
    /// each.
    built: std::cell::RefCell<BTreeMap<(&'static str, &'static str), PathBuf>>,
}

impl Gate {
    fn new() -> Gate {
        let root = fresh_root();
        let need = |tool: &str| which(tool).unwrap_or_else(|| panic!("`{tool}` is not on PATH"));
        let gate = Gate {
            buri: PathBuf::from(env!("CARGO_BIN_EXE_buri")),
            taskset: need("taskset"),
            valgrind: need("valgrind"),
            built: std::cell::RefCell::default(),
        };
        // The first native build on a machine records the linker's identity
        // and its command under `~/.buri`. A user pays that once, so no
        // measured run does.
        let prime = root.join("work/prime");
        copy(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("benches/instructions/programs"),
            &prime,
        );
        gate.unmeasured(&gate.buri, &["build", "//..."], &prime, &[]);
        gate
    }

    fn workloads(&self) -> Vec<String> {
        if std::env::consts::ARCH == "aarch64" {
            return vec![format!("run-dev/{}", BENCHMARK.0)];
        }
        let mut names: Vec<String> = [
            "build/mixed-10k",
            "lint/mixed-10k",
            "build/programs",
            "test/one-edit",
        ]
        .map(String::from)
        .to_vec();
        names.extend(PROGRAMS.iter().map(|p| format!("run/{p}")));
        names
    }

    fn measure(&self, name: &str) -> u64 {
        let buri = &self.buri;
        let fresh = |from: &Path| -> PathBuf {
            let to = Path::new(ROOT).join("work").join(name.replace('/', "-"));
            let _ = std::fs::remove_dir_all(&to);
            copy(from, &to);
            to
        };
        let benches = Path::new(env!("CARGO_MANIFEST_DIR")).join("benches");
        match name {
            "build/mixed-10k" => {
                self.counted(name, buri, &["build", "//..."], &fresh(&mixed_10k()))
            }
            "lint/mixed-10k" => self.counted(name, buri, &["lint", "//..."], &fresh(&mixed_10k())),
            "build/programs" => self.counted(
                name,
                buri,
                &["build", "//..."],
                &fresh(&benches.join("instructions/programs")),
            ),
            "test/one-edit" => {
                let repo = fresh(&benches.join("instructions/tested"));
                self.unmeasured(buri, &["test", "//..."], &repo, &[]);
                let file = repo.join("lib/money/test/cents.buri");
                let text = std::fs::read_to_string(&file).unwrap();
                std::fs::write(&file, text + EDIT).unwrap();
                self.counted(name, buri, &["test", "//..."], &repo)
            }
            "run-dev/kvstore" => self.run_program(name, &LEVELS[0], BENCHMARK.0),
            _ => {
                let program = name
                    .strip_prefix("run/")
                    .unwrap_or_else(|| panic!("no workload {name}"));
                self.run_program(name, &RELEASE, program)
            }
        }
    }

    /// Counts `program`, from [`PROGRAMS`] or the [`BENCHMARK`], as `level`
    /// builds it.
    fn run_program(&self, name: &str, level: &Level, program: &str) -> u64 {
        let (source, binary) = if program == BENCHMARK.0 {
            (BENCHMARK.0, PathBuf::from(BENCHMARK.1))
        } else {
            ("instructions/programs", Path::new(program).join(program))
        };
        let built = self
            .built
            .borrow_mut()
            .entry((source, level.name))
            .or_insert_with(|| {
                let repo = Path::new(ROOT).join(format!(
                    "work/{}-{}",
                    source.replace('/', "-"),
                    level.name
                ));
                let benches = Path::new(env!("CARGO_MANIFEST_DIR")).join("benches");
                copy(&benches.join(source), &repo);
                let mut args = vec!["build"];
                args.extend(level.flags);
                args.push("//...");
                self.unmeasured(&self.buri, &args, &repo, level.env);
                repo.join(".buri/out/native").join(host_variant())
            })
            .clone();
        self.counted(name, &built.join(binary), &[], Path::new(ROOT))
    }

    /// Runs `program` under cachegrind, on one core, and returns the
    /// instructions it executed. Its children aren't counted.
    fn counted(&self, name: &str, program: &Path, args: &[&str], cwd: &Path) -> u64 {
        let out = Path::new(ROOT)
            .join("out")
            .join(format!("{}.cachegrind", name.replace('/', "-")));
        let mut argv: Vec<OsString> = vec![
            "--cpu-list".into(),
            "0".into(),
            self.valgrind.clone().into(),
            "--tool=cachegrind".into(),
        ];
        argv.push("--cache-sim=no".into());
        argv.push(format!("--cachegrind-out-file={}", out.display()).into());
        argv.push(program.into());
        argv.extend(args.iter().map(OsString::from));
        let ran = run(&self.taskset, &argv, cwd, &[]);
        // `buri lint` exits 1 when it has findings, and the generated corpus has some.
        if !(name.starts_with("lint/") && ran.status.code() == Some(1)) {
            checked(ran, name);
        }
        let text = std::fs::read_to_string(&out).unwrap();
        text.lines()
            .find_map(|l| l.strip_prefix("summary:"))
            .and_then(|s| s.split_whitespace().next())
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| panic!("no summary in {}", out.display()))
    }

    /// Setup: the same pinning and environment, without the count.
    fn unmeasured(&self, program: &Path, args: &[&str], cwd: &Path, env: &[(&str, &str)]) {
        let mut argv: Vec<OsString> = vec!["--cpu-list".into(), "0".into(), program.into()];
        argv.extend(args.iter().map(OsString::from));
        checked(
            run(&self.taskset, &argv, cwd, env),
            &format!("{} {}", program.display(), args.join(" ")),
        );
    }
}

/// One way of building [`PROGRAMS`]: `buri build`'s flags and the environment
/// it gets.
struct Level {
    name: &'static str,
    flags: &'static [&'static str],
    env: &'static [(&'static str, &'static str)],
}

/// What `run/` measures: `--release`, which is LLVM at its default level.
const RELEASE: Level = Level {
    name: "release",
    flags: &["--release"],
    env: &[],
};

/// `--kernels` under `--features rc-counts`: the release build again, with
/// retains and releases counted. Only its counts are read.
const COUNTED: Level = Level {
    name: "counted",
    flags: &["--release"],
    env: &[("BURI_RC_COUNTS", "1")],
};

/// What `--levels` compares: the debug build's stencils, LLVM at `-O0` and
/// `-O1` through `BURI_LLVM_OPT`, and the release build.
const LEVELS: [Level; 4] = [
    Level {
        name: "stencil",
        flags: &[],
        env: &[],
    },
    Level {
        name: "O0",
        flags: &["--release"],
        env: &[("BURI_LLVM_OPT", "0")],
    },
    Level {
        name: "O1",
        flags: &["--release"],
        env: &[("BURI_LLVM_OPT", "1")],
    },
    RELEASE,
];

/// `--levels`: each program's count, and the [`BENCHMARK`]'s, at every one of
/// [`LEVELS`], worst stencil-to-`-O0` ratio first. Fails when a stencil build
/// runs more instructions than LLVM's `-O0` build of the same program.
fn levels(gate: &Gate, filter: &str) -> bool {
    let mut rows: Vec<(&str, Vec<u64>)> = PROGRAMS
        .iter()
        .chain([&BENCHMARK.0])
        .filter(|p| p.contains(filter))
        .map(|&program| {
            let counts = LEVELS
                .iter()
                .map(|level| {
                    let name = format!("{}/{program}", level.name);
                    let count = gate.run_program(&name, level, program);
                    eprintln!("measured {name}: {count}");
                    count
                })
                .collect();
            (program, counts)
        })
        .collect();
    let ratio = |counts: &[u64], of: usize| counts[0] as f64 / counts[of] as f64;
    rows.sort_by(|a, b| ratio(&b.1, 1).total_cmp(&ratio(&a.1, 1)));
    println!(
        "{:<8} {:>14} {:>14} {:>14} {:>14} {:>11} {:>11}",
        "program", "stencil", "-O0", "-O1", "release", "stencil/O0", "stencil/O1"
    );
    let mut over = Vec::new();
    for (program, counts) in &rows {
        let mark = if counts[0] > counts[1] {
            over.push(*program);
            "  OVER -O0"
        } else {
            ""
        };
        println!(
            "{program:<8} {:>14} {:>14} {:>14} {:>14} {:>11.3} {:>11.3}{mark}",
            counts[0],
            counts[1],
            counts[2],
            counts[3],
            ratio(counts, 1),
            ratio(counts, 2)
        );
    }
    if !over.is_empty() {
        println!(
            "\nThe stencil build runs more instructions than LLVM's -O0 build of: {}",
            over.join(", ")
        );
    }
    over.is_empty()
}

/// One environment for every process the gate starts, whatever the shell's.
fn run(program: &Path, args: &[OsString], cwd: &Path, env: &[(&str, &str)]) -> Output {
    let root = Path::new(ROOT);
    Command::new(program)
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .env("PATH", root.join("bin"))
        .env("HOME", root.join("home"))
        .env("CC", root.join("bin/cc"))
        .envs(env.iter().copied())
        .output()
        .unwrap_or_else(|e| panic!("cannot start {}: {e}", program.display()))
}

fn checked(out: Output, what: &str) {
    if !out.status.success() {
        panic!(
            "{what} failed with {}\n{}\n{}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

fn which(program: &str) -> Option<PathBuf> {
    if program.contains('/') {
        return Some(PathBuf::from(program));
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|p| p.is_file())
}

fn host_variant() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "macos-arm64",
        ("macos", _) => "macos-x86_64",
        (_, "aarch64") => "linux-arm64",
        _ => "linux-x86_64",
    }
}

/// Empties [`ROOT`] and links the tools every measured process may look for.
fn fresh_root() -> &'static Path {
    let root = Path::new(ROOT);
    let _ = std::fs::remove_dir_all(root);
    for dir in ["bin", "home", "out", "work"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    // The measured processes get a PATH of these links alone, so a probe
    // for a linker walks the same directories on every machine.
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".to_string());
    let mut linked = vec![("cc", which(&cc))];
    for tool in ["clang", "mold", "ld.mold", "ld.lld", "lld"] {
        linked.push((tool, which(tool)));
    }
    for (name, found) in linked {
        if let Some(found) = found {
            std::os::unix::fs::symlink(found, root.join("bin").join(name)).unwrap();
        }
    }
    root
}

/// `--kernels`: each kernel's instructions as `buri build --release` and the
/// dev build make it, and as `cc -O2` and `rustc -O` make its C and Rust
/// versions, with each Buri count read as a multiple of C's and Rust's. Then
/// what `BURI_RT_COUNTS=1` says of each Buri build. Every version must print
/// the same answer. Under `--features rc-counts`, the release counts come from
/// a second release build that also counts retains and releases.
///
/// Linux counts with cachegrind, so `runs` defaults to 1. macOS reads the
/// kernel's own count, which a busy machine inflates, so it keeps the lowest
/// of `runs`, 5 by default.
fn kernels(filter: &str, runs: Option<usize>) {
    let runs = runs.unwrap_or(if cfg!(target_os = "linux") { 1 } else { 5 });
    let root = fresh_root();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("benches/instructions/kernels");
    let buri = PathBuf::from(env!("CARGO_BIN_EXE_buri"));
    let native = root.join("work/native");
    std::fs::create_dir_all(&native).unwrap();
    let mut levels = vec![&RELEASE, &LEVELS[0]];
    if cfg!(feature = "rc-counts") {
        levels.push(&COUNTED);
    }
    let builds: Vec<PathBuf> = levels
        .iter()
        .map(|level| {
            let repo = root.join(format!("work/kernels-{}", level.name));
            copy(&source, &repo);
            let mut args: Vec<OsString> = vec!["build".into()];
            args.extend(level.flags.iter().map(OsString::from));
            args.push("//...".into());
            checked(run(&buri, &args, &repo, level.env), "buri build");
            repo.join(".buri/out/native").join(host_variant())
        })
        .collect();
    let rustc = which("rustc").expect("`rustc` is on PATH");
    let cc = root.join("bin/cc");
    println!(
        "{:<18} {:>13} {:>13} {:>13} {:>7} {:>7} {:>13} {:>7}   counts (release | dev)",
        "workload", "C", "Rust", "release", "×C", "×Rust", "dev", "×C"
    );
    for kernel in KERNELS.iter().filter(|k| k.contains(filter)) {
        let dir = source.join(kernel);
        let c = native.join(format!("{kernel}-c"));
        let rust = native.join(format!("{kernel}-rust"));
        let c_args: Vec<OsString> = vec![
            "-O2".into(),
            dir.join(format!("{kernel}.c")).into(),
            "-o".into(),
            c.clone().into(),
        ];
        checked(run(&cc, &c_args, root, &[]), "cc");
        let rust_args: Vec<OsString> = vec![
            "-O".into(),
            "--edition".into(),
            "2021".into(),
            dir.join(format!("{kernel}.rs")).into(),
            "-o".into(),
            rust.clone().into(),
        ];
        checked(run(&rustc, &rust_args, root, &[]), "rustc");
        let programs = [
            c,
            rust,
            builds[0].join(kernel).join(kernel),
            builds[1].join(kernel).join(kernel),
        ];
        let mut answer = None;
        let counts: Vec<u64> = programs
            .iter()
            .map(|program| {
                (0..runs)
                    .map(|_| {
                        let (said, count) = instructions(program, &[]);
                        let said = String::from_utf8_lossy(&said.stdout).into_owned();
                        let expected = answer.get_or_insert_with(|| said.clone());
                        assert_eq!(&said, expected, "{} disagrees", program.display());
                        count
                    })
                    .min()
                    .unwrap()
            })
            .collect();
        let counted = builds.get(2).map(|b| b.join(kernel).join(kernel));
        let memory: Vec<String> = [counted.as_ref().unwrap_or(&programs[2]), &programs[3]]
            .into_iter()
            .map(|program| {
                let said = run(program, &[], root, &[("BURI_RT_COUNTS", "1")]);
                let stderr = String::from_utf8_lossy(&said.stderr).into_owned();
                stderr
                    .lines()
                    .find_map(|l| l.strip_prefix("buri counts: "))
                    .unwrap_or("none")
                    .to_string()
            })
            .collect();
        let times = |of: usize, by: usize| counts[of] as f64 / counts[by] as f64;
        println!(
            "{:<18} {:>13} {:>13} {:>13} {:>7.2} {:>7.2} {:>13} {:>7.2}   {}",
            format!("run/{kernel}"),
            counts[0],
            counts[1],
            counts[2],
            times(2, 0),
            times(2, 1),
            counts[3],
            times(3, 0),
            memory.join(" | ")
        );
    }
}

/// Runs `program` and returns its output and the instructions it executed:
/// cachegrind's count on Linux, the kernel's on macOS less its preemptions,
/// as `cli/tests/harness/counted.rs` reads it.
#[cfg(target_os = "linux")]
fn instructions(program: &Path, args: &[OsString]) -> (Output, u64) {
    let out = Path::new(ROOT).join("out/kernel.cachegrind");
    let valgrind = which("valgrind").expect("`valgrind` is on PATH");
    let mut argv: Vec<OsString> = vec![
        "--tool=cachegrind".into(),
        "--cache-sim=no".into(),
        format!("--cachegrind-out-file={}", out.display()).into(),
        program.into(),
    ];
    argv.extend(args.iter().cloned());
    let ran = run(&valgrind, &argv, Path::new(ROOT), &[]);
    checked(ran.clone(), &program.display().to_string());
    let text = std::fs::read_to_string(&out).unwrap();
    let count = text
        .lines()
        .find_map(|l| l.strip_prefix("summary:"))
        .and_then(|s| s.split_whitespace().next())
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("no summary in {}", out.display()));
    (ran, count)
}

#[cfg(target_os = "macos")]
fn instructions(program: &Path, args: &[OsString]) -> (Output, u64) {
    use std::os::unix::process::ExitStatusExt;
    use std::process::Stdio;
    unsafe extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut u64) -> i32;
        fn waitid(idtype: i32, id: u32, info: *mut u64, options: i32) -> i32;
        fn wait4(pid: i32, status: *mut i32, options: i32, usage: *mut i64) -> i32;
    }
    const P_PID: i32 = 1;
    const WEXITED: i32 = 4;
    const WNOWAIT: i32 = 32;
    const RUSAGE_INFO_V4: i32 = 4;
    const PER_PREEMPTION: u64 = 11_000;
    let root = Path::new(ROOT);
    let stdout = root.join("out/kernel.stdout");
    #[allow(
        clippy::zombie_processes,
        reason = "`wait4` below reaps it, after its usage is read"
    )]
    let child = Command::new(program)
        .args(args)
        .current_dir(root)
        .env_clear()
        .env("PATH", root.join("bin"))
        .env("HOME", root.join("home"))
        .stdin(Stdio::null())
        .stdout(std::fs::File::create(&stdout).unwrap())
        .stderr(Stdio::null())
        .spawn()
        .unwrap_or_else(|e| panic!("cannot start {}: {e}", program.display()));
    let pid = child.id();
    let id = i32::try_from(pid).unwrap();
    let mut info = [0u64; 16];
    // SAFETY: `info` is larger than the 104-byte `siginfo_t`. It waits for the
    // exit and leaves the child a zombie, so its usage can still be read.
    assert_eq!(
        unsafe { waitid(P_PID, pid, info.as_mut_ptr(), WEXITED | WNOWAIT) },
        0
    );
    let mut usage = [0u64; 37];
    // SAFETY: `rusage_info_v4` is 37 `u64`s.
    assert_eq!(
        unsafe { proc_pid_rusage(id, RUSAGE_INFO_V4, usage.as_mut_ptr()) },
        0
    );
    let mut status = 0;
    let mut rusage = [0i64; 18];
    // SAFETY: `rusage` is the 144-byte `struct rusage`. This reaps the child.
    assert_eq!(
        unsafe { wait4(id, &mut status, 0, rusage.as_mut_ptr()) },
        id
    );
    let ran = Output {
        status: std::process::ExitStatus::from_raw(status),
        stdout: std::fs::read(&stdout).unwrap(),
        stderr: Vec::new(),
    };
    checked(ran.clone(), &program.display().to_string());
    let preemptions = u64::try_from(rusage[17]).unwrap_or(0);
    (ran, usage[31].saturating_sub(preemptions * PER_PREEMPTION))
}

/// `cli/benches/corpora/mixed-10k` as a repository: one package, one binary.
fn mixed_10k() -> PathBuf {
    let repo = Path::new(ROOT).join("work/mixed-10k-source");
    if !repo.exists() {
        let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("benches/corpora/mixed-10k/src");
        copy(&corpus, &repo.join("bench"));
        let mut sources: Vec<String> = std::fs::read_dir(&corpus)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name != "main.buri")
            .map(|name| format!("{name:?}"))
            .collect();
        sources.sort();
        let build = format!(
            "binary {{\n    sources: [{}]\n    outputs: [{{ platform: \"node\" }}]\n}}\n",
            sources.join(", ")
        );
        std::fs::write(repo.join("REPO.buri"), "# The gate's copy of mixed-10k.\n").unwrap();
        std::fs::write(repo.join("bench/BUILD.buri"), build).unwrap();
    }
    repo
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    let mut entries: Vec<_> = std::fs::read_dir(from)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for entry in entries {
        let target = to.join(entry.file_name().unwrap());
        // A local build leaves an `out` link into `.buri`, which isn't copied.
        if entry.is_symlink() {
            continue;
        }
        if entry.is_dir() {
            if entry.file_name().is_some_and(|n| n == ".buri") {
                continue;
            }
            copy(&entry, &target);
        } else {
            std::fs::copy(&entry, &target).unwrap();
        }
    }
}

/// `baseline.txt`: per architecture, the toolchain line and one line per workload.
#[derive(Default)]
struct Baseline {
    toolchains: BTreeMap<String, String>,
    counts: BTreeMap<(String, String), u64>,
    /// The `#` lines just above a workload's row, which say why its count is
    /// what it is. A re-bless keeps them.
    notes: BTreeMap<(String, String), Vec<String>>,
}

const HEADER: &str = "\
# Instructions each workload executes under cachegrind, per architecture.
# The gate fails when one grows by more than 2%. design/PERFORMANCE.md §9 says
# how to run it and re-bless; never edit a count by hand.
";

impl Baseline {
    fn parse(text: &str) -> Baseline {
        let mut b = Baseline::default();
        let mut note = Vec::new();
        for line in text.lines() {
            if line.trim().is_empty() {
                note.clear();
                continue;
            }
            if line.starts_with('#') {
                note.push(line.to_string());
                continue;
            }
            if let Some(rest) = line.strip_prefix("toolchain ") {
                let (arch, tools) = rest.split_once(' ').unwrap_or((rest, ""));
                b.toolchains.insert(arch.to_string(), tools.to_string());
                note.clear();
                continue;
            }
            let fields: Vec<&str> = line.split_whitespace().collect();
            if let [arch, name, count] = fields[..] {
                if let Ok(count) = count.parse() {
                    let key = (arch.to_string(), name.to_string());
                    if !note.is_empty() {
                        b.notes.insert(key.clone(), std::mem::take(&mut note));
                    }
                    b.counts.insert(key, count);
                }
            }
            note.clear();
        }
        b
    }

    /// This baseline with `arch`'s lines replaced: all of them when `whole`,
    /// otherwise only the measured ones.
    fn with(
        &self,
        arch: &str,
        toolchain: &str,
        measured: &BTreeMap<String, u64>,
        whole: bool,
    ) -> Baseline {
        let mut next = Baseline {
            toolchains: self.toolchains.clone(),
            counts: self.counts.clone(),
            notes: self.notes.clone(),
        };
        if whole {
            next.counts.retain(|(a, _), _| a != arch);
        }
        next.toolchains
            .insert(arch.to_string(), toolchain.to_string());
        for (name, count) in measured {
            next.counts.insert((arch.to_string(), name.clone()), *count);
        }
        next
    }

    fn render(&self) -> String {
        let mut out = String::from(HEADER);
        for (arch, tools) in &self.toolchains {
            out.push_str(&format!("\ntoolchain {arch} {tools}\n"));
            let width = self
                .counts
                .keys()
                .filter(|(a, _)| a == arch)
                .map(|(_, n)| n.len())
                .max()
                .unwrap_or(0);
            for ((a, name), count) in &self.counts {
                if a == arch {
                    for line in self
                        .notes
                        .get(&(a.clone(), name.clone()))
                        .into_iter()
                        .flatten()
                    {
                        out.push_str(line);
                        out.push('\n');
                    }
                    out.push_str(&format!("{arch} {name:<width$} {count:>14}\n"));
                }
            }
        }
        out
    }
}

struct Verdict {
    report: String,
    failed: bool,
}

fn compare(
    baseline: &Baseline,
    arch: &str,
    toolchain: &str,
    measured: &BTreeMap<String, u64>,
    whole: bool,
) -> Verdict {
    let mut report = String::new();
    let mut failed = false;
    let mut improved = false;
    report.push_str(&format!("toolchain {arch} {toolchain}\n\n"));
    report.push_str(&format!(
        "{:<18} {:>15} {:>15} {:>9}\n",
        "workload", "baseline", "now", "change"
    ));
    for (name, &now) in measured {
        match baseline.counts.get(&(arch.to_string(), name.clone())) {
            None => {
                failed = true;
                report.push_str(&format!("{name:<18} {:>15} {now:>15}   no baseline\n", "-"));
            }
            Some(&base) => {
                let change = percent(base, now);
                let mark = if change > THRESHOLD * 100.0 {
                    failed = true;
                    "  REGRESSED"
                } else if change < -THRESHOLD * 100.0 {
                    improved = true;
                    "  improved"
                } else {
                    ""
                };
                report.push_str(&format!(
                    "{name:<18} {base:>15} {now:>15} {change:>+8.3}%{mark}\n"
                ));
            }
        }
    }
    if whole {
        for (a, name) in baseline.counts.keys() {
            if a == arch && !measured.contains_key(name) {
                failed = true;
                report.push_str(&format!(
                    "{name:<18} is in the baseline but is no longer a workload\n"
                ));
            }
        }
    }
    match baseline.toolchains.get(arch) {
        Some(was) if was == toolchain => {}
        Some(was) => {
            failed = true;
            report.push_str(&format!(
                "\nThe toolchain changed, and counts move with it, so re-bless:\n  was {was}\n  now {toolchain}\n"
            ));
        }
        None => {
            failed = true;
            report.push_str(&format!("\nNo baseline for {arch} yet.\n"));
        }
    }
    if improved && !failed {
        report.push_str("\nSome counts fell by more than 2%. Re-bless to hold the gain.\n");
    }
    Verdict { report, failed }
}
