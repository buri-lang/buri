//! The instruction-count gate: fixed workloads, counted by cachegrind and held
//! to `instructions/baseline.txt`.
//!
//! ```text
//! cargo bench -p buri --features backend-llvm --bench instructions               # check
//! cargo bench -p buri --features backend-llvm --bench instructions -- --bless    # rewrite the baseline
//! cargo bench -p buri --features backend-llvm --bench instructions -- --runs=3   # and show the spread
//! cargo bench -p buri --features backend-llvm --bench instructions -- run/       # only names containing `run/`
//! cargo bench -p buri --features backend-llvm --bench instructions -- --levels   # stencils against LLVM's levels
//! cargo bench -p buri --features backend-llvm --bench instructions -- --kernels  # the runtime kernels against C and Rust
//! cargo bench -p buri --features rc-counts --bench instructions -- --kernels     # and their retains and releases
//! ```
//!
//! Linux only, but for `--kernels`, which also counts on macOS. Both
//! architectures count the runtime kernels; x86_64 adds the compiler workloads
//! and `run/`, aarch64 the runtime benchmark in `kvstore`. Every measured process is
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

#[path = "instructions/gate.rs"]
mod gate;

use gate::{compare, percent, Baseline};

/// What `build/programs` and `test/one-edit` link with. A dev build on Linux
/// is written by `buri` itself (`build/direct_elf.rs`), with no linker, so
/// its count includes the link; these rows count the compiler's own work and
/// leave the link to a child, which cachegrind doesn't count.
/// `build/programs-written` counts the written link.
const A_LINKER: (&str, &str) = ("BURI_LINKER", "mold");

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

/// The runtime kernels, each a package under `instructions/kernels` with a C
/// and a Rust version beside it. The gate counts each one's release and dev
/// builds, and holds each build's [`EXACT`] counts as they are.
const KERNELS: [&str; 6] = [
    "primes",
    "queens",
    "matmul",
    "pipeline",
    "concat",
    "concat_int",
];

/// What `BURI_RT_COUNTS=1` prints that a kernel row holds exactly.
const EXACT: [&str; 2] = ["allocations", "copies"];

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
        eprintln!("the instruction-count gate runs on Linux only: cachegrind does");
        std::process::exit(2);
    }
    let arch = std::env::consts::ARCH;
    let levels_asked = args.iter().any(|a| a == "--levels");
    if !cfg!(feature = "backend-llvm") {
        eprintln!("this needs `--features backend-llvm`: it builds with `--release`");
        std::process::exit(2);
    }
    let gate = Gate::new();
    if levels_asked {
        let passed = levels(&gate, &filter);
        std::process::exit(i32::from(!passed));
    }
    let toolchain = toolchain();

    let workloads: Vec<String> = gate
        .workloads()
        .into_iter()
        .filter(|n| n.contains(&filter))
        .collect();
    let cores = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(workloads.len().max(1));
    let queue = std::sync::Mutex::new(workloads.into_iter());
    let measured = std::sync::Mutex::new(BTreeMap::new());
    let unsteady = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for cpu in 0..cores {
            let gate = &gate;
            let queue = &queue;
            let measured = &measured;
            let unsteady = &unsteady;
            s.spawn(move || loop {
                let Some(name) = queue.lock().unwrap().next() else {
                    break;
                };
                let started = std::time::Instant::now();
                let counts: Vec<u64> = (0..runs).map(|_| gate.measure(&name, cpu)).collect();
                eprintln!(
                    "measured {name} (cpu {cpu}): {counts:?} in {:.1?}",
                    started.elapsed()
                );
                let (lo, hi) = (*counts.iter().min().unwrap(), *counts.iter().max().unwrap());
                if percent(lo, hi) > STEADY * 100.0 {
                    unsteady
                        .lock()
                        .unwrap()
                        .push(format!("{name}: {lo}..{hi}, {:+.4}%", percent(lo, hi)));
                }
                measured.lock().unwrap().insert(name, lo);
            });
        }
    });
    let measured = measured.into_inner().unwrap();
    let unsteady = unsteady.into_inner().unwrap();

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
            "\nIf the change is deliberate, re-bless: run the gate with `-- --bless`,\n\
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
    built: std::sync::Mutex<BTreeMap<(&'static str, &'static str), PathBuf>>,
}

impl Gate {
    fn new() -> Gate {
        let root = fresh_root();
        let need = |tool: &str| which(tool).unwrap_or_else(|| panic!("`{tool}` is not on PATH"));
        let gate = Gate {
            buri: PathBuf::from(env!("CARGO_BIN_EXE_buri")),
            taskset: need("taskset"),
            valgrind: need("valgrind"),
            built: std::sync::Mutex::default(),
        };
        // The first native build on a machine records the linker's identity
        // and its command under `~/.buri`. A user pays that once, so no
        // measured run does.
        let prime = root.join("work/prime");
        copy(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("benches/instructions/programs"),
            &prime,
        );
        gate.unmeasured(&gate.buri, &["build", "//..."], &prime, &[], 0);
        gate.unmeasured(&gate.buri, &["build", "//..."], &prime, &[A_LINKER], 0);
        gate
    }

    fn workloads(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        if std::env::consts::ARCH == "aarch64" {
            names.push(format!("run-dev/{}", BENCHMARK.0));
        } else {
            names.extend(
                [
                    "build/mixed-10k",
                    "lint/mixed-10k",
                    "build/programs",
                    "build/programs-written",
                    "test/one-edit",
                    "verify/contracts",
                ]
                .map(String::from),
            );
            names.extend(PROGRAMS.iter().map(|p| format!("run/{p}")));
        }
        for kernel in KERNELS {
            for level in ["kernel", "kernel-dev"] {
                names.push(format!("{level}/{kernel}"));
                names.extend(EXACT.map(|what| format!("{level}/{kernel}:{what}")));
            }
        }
        names
    }

    fn measure(&self, name: &str, cpu: usize) -> u64 {
        let buri = &self.buri;
        let fresh = |from: &Path| -> PathBuf {
            let to = Path::new(ROOT).join("work").join(name.replace('/', "-"));
            let _ = std::fs::remove_dir_all(&to);
            copy(from, &to);
            to
        };
        let benches = Path::new(env!("CARGO_MANIFEST_DIR")).join("benches");
        match name {
            "build/mixed-10k" => self.counted(
                name,
                buri,
                &["build", "//..."],
                &fresh(&mixed_10k()),
                &[],
                cpu,
            ),
            "lint/mixed-10k" => self.counted(
                name,
                buri,
                &["lint", "//..."],
                &fresh(&mixed_10k()),
                &[],
                cpu,
            ),
            "verify/contracts" => self.counted(
                name,
                buri,
                &["verify", "--force", "//..."],
                &fresh(&benches.join("instructions/verify")),
                &[],
                cpu,
            ),
            "build/programs" | "build/programs-written" => self.counted(
                name,
                buri,
                &["build", "//..."],
                &fresh(&benches.join("instructions/programs")),
                if name == "build/programs" {
                    &[A_LINKER]
                } else {
                    &[]
                },
                cpu,
            ),
            "test/one-edit" => {
                let repo = fresh(&benches.join("instructions/tested"));
                self.unmeasured(buri, &["test", "//..."], &repo, &[A_LINKER], cpu);
                let file = repo.join("lib/money/test/cents.buri");
                let text = std::fs::read_to_string(&file).unwrap();
                std::fs::write(&file, text + EDIT).unwrap();
                self.counted(name, buri, &["test", "//..."], &repo, &[A_LINKER], cpu)
            }
            "run-dev/kvstore" => self.run_program(name, &LEVELS[0], BENCHMARK.0, cpu),
            _ if name.starts_with("kernel") => {
                let (workload, exact) = name.split_once(':').unzip();
                let (level, kernel) = workload.unwrap_or(name).split_once('/').unwrap();
                let level = if level == "kernel" {
                    &RELEASE
                } else {
                    &LEVELS[0]
                };
                let program = self
                    .built("instructions/kernels", level, cpu)
                    .join(kernel)
                    .join(kernel);
                match exact {
                    None => self.counted(name, &program, &[], Path::new(ROOT), &[], cpu),
                    Some(what) => self.exact(&program, what, cpu),
                }
            }
            _ => {
                let program = name
                    .strip_prefix("run/")
                    .unwrap_or_else(|| panic!("no workload {name}"));
                self.run_program(name, &RELEASE, program, cpu)
            }
        }
    }

    /// Counts `program`, from [`PROGRAMS`] or the [`BENCHMARK`], as `level`
    /// builds it.
    fn run_program(&self, name: &str, level: &Level, program: &str, cpu: usize) -> u64 {
        let (source, binary) = if program == BENCHMARK.0 {
            (BENCHMARK.0, PathBuf::from(BENCHMARK.1))
        } else {
            ("instructions/programs", Path::new(program).join(program))
        };
        let built = self.built(source, level, cpu);
        self.counted(name, &built.join(binary), &[], Path::new(ROOT), &[], cpu)
    }

    /// The native outputs of the repository at `benches/<source>`, as
    /// `level` builds it, built on first use.
    fn built(&self, source: &'static str, level: &Level, cpu: usize) -> PathBuf {
        self.built
            .lock()
            .unwrap()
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
                self.unmeasured(&self.buri, &args, &repo, level.env, cpu);
                repo.join(".buri/out/native").join(host_variant())
            })
            .clone()
    }

    /// `program`'s `what=` count from `BURI_RT_COUNTS=1`, run on one core.
    fn exact(&self, program: &Path, what: &str, cpu: usize) -> u64 {
        let argv: Vec<OsString> = vec!["--cpu-list".into(), cpu.to_string().into(), program.into()];
        let ran = run(
            &self.taskset,
            &argv,
            Path::new(ROOT),
            &[("BURI_RT_COUNTS", "1")],
        );
        let stderr = String::from_utf8_lossy(&ran.stderr).into_owned();
        checked(ran, &program.display().to_string());
        rt_counts(&stderr)
            .split_whitespace()
            .find_map(|field| field.strip_prefix(what)?.strip_prefix('='))
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| panic!("{} printed no {what}:\n{stderr}", program.display()))
    }

    /// Runs `program` under cachegrind, on one core, and returns the
    /// instructions it executed. Its children aren't counted.
    fn counted(
        &self,
        name: &str,
        program: &Path,
        args: &[&str],
        cwd: &Path,
        env: &[(&str, &str)],
        cpu: usize,
    ) -> u64 {
        let out = Path::new(ROOT)
            .join("out")
            .join(format!("{}.cachegrind", name.replace('/', "-")));
        let mut argv: Vec<OsString> = vec![
            "--cpu-list".into(),
            cpu.to_string().into(),
            self.valgrind.clone().into(),
            "--tool=cachegrind".into(),
        ];
        argv.push("--cache-sim=no".into());
        argv.push(format!("--cachegrind-out-file={}", out.display()).into());
        argv.push(program.into());
        argv.extend(args.iter().map(OsString::from));
        let ran = run(&self.taskset, &argv, cwd, env);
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
    fn unmeasured(
        &self,
        program: &Path,
        args: &[&str],
        cwd: &Path,
        env: &[(&str, &str)],
        cpu: usize,
    ) {
        let mut argv: Vec<OsString> =
            vec!["--cpu-list".into(), cpu.to_string().into(), program.into()];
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
                    let count = gate.run_program(&name, level, program, 0);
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
                rt_counts(&String::from_utf8_lossy(&said.stderr)).to_string()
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

/// The fields of the `buri counts:` line `BURI_RT_COUNTS=1` prints, or `none`.
fn rt_counts(stderr: &str) -> &str {
    stderr
        .lines()
        .find_map(|l| l.strip_prefix("buri counts: "))
        .unwrap_or("none")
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
    static REPO: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    REPO.get_or_init(|| {
        let repo = Path::new(ROOT).join("work/mixed-10k-source");
        if !repo.exists() {
            let corpus =
                Path::new(env!("CARGO_MANIFEST_DIR")).join("benches/corpora/mixed-10k/src");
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
    })
    .clone()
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
