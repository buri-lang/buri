//! A child's instructions, counted inside it: from just before its program
//! starts to just after it ends, laid out the same way on every run, on a
//! performance core, in the real-time band.
//!
//! macOS's `ri_instructions` counts the kernel's work on the process too, and
//! there's no user-only count without root. Most of that work is starting and
//! ending the process, and it moved with the machine's load, so `counted.c`,
//! loaded into the child, counts from after loading to exit, and runs the
//! child with ASLR off, whose layouts put counts of one run on two levels
//! about 17 k apart.
//!
//! What is left is the kernel's work inside the program, which only ever
//! adds. Under load most of it was preemption: a `loop_temps` round of the
//! fewest of 10 runs read over its bound in 0.08% of measurements under a
//! parallel `native` suite. Each preemption costs thousands of instructions,
//! and subtracting an estimate of that cost got some runs wrong by up to
//! 500 k, in both directions. So `counted.c` waits for a performance core and
//! then takes the real-time band, where the machine's other threads can't
//! preempt it. Even there, with a parallel `native` suite and three more
//! `loop_temps` tests at load 15 to 32, 12 of 480 measurements read over the
//! bound: in each, most of the 10 runs had been switched away from. So a run
//! the kernel switched away from or ran on an efficiency core is set aside,
//! and [`fewest`] runs the child until [`RUNS`] runs weren't; under the same
//! load that read none of 480 over the bound. Interrupts are left, a few
//! thousand instructions each, which the fewest of [`RUNS`] runs filters out.

use super::hang::Bounds;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

/// How many undisturbed runs a measurement takes the fewest instructions of.
pub const RUNS: usize = 10;

/// How many runs a measurement makes at most, disturbed ones included.
const ATTEMPTS: usize = 3 * RUNS;

/// One run's count.
pub struct Counted {
    /// The instructions its program retired.
    pub instructions: u64,
    /// Whether the kernel switched away from it or ran it on an efficiency
    /// core, either of which adds thousands of instructions.
    pub disturbed: bool,
}

/// Runs `run` until [`RUNS`] runs were undisturbed, or [`ATTEMPTS`] runs in
/// all, and answers what the first run gave and the fewest instructions an
/// undisturbed run retired, or any run if none was. Where nothing counts
/// them, it runs once and answers `None`.
pub fn fewest<T>(mut run: impl FnMut() -> (T, Option<Counted>)) -> (T, Option<u64>) {
    let (first, count) = run();
    let mut counts: Vec<Counted> = count.into_iter().collect();
    while !counts.is_empty()
        && counts.len() < ATTEMPTS
        && counts.iter().filter(|c| !c.disturbed).count() < RUNS
    {
        counts.extend(run().1);
    }
    let fewest = counts
        .iter()
        .map(|c| (c.disturbed, c.instructions))
        .min()
        .map(|(_, n)| n);
    (first, fewest)
}

/// Spawns `command` with its output piped and answers what it wrote and how it
/// exited, as [`Child::wait_with_output`], and its program's count. `None`
/// where the kernel counts nothing: every platform but macOS, and macOS in a
/// virtual machine, such as CI's.
///
/// The wait is capped as [`super::hang::CappedChild`]'s are, with a tighter
/// ceiling on processor time: [`WORK_SHARE`].
pub fn counted_output(command: &mut Command) -> (Output, Option<Counted>) {
    let standard = Bounds::idle(super::hang::cap());
    let work = standard.work / WORK_SHARE;
    let record = Record::new();
    if cfg!(target_os = "macos") {
        command
            .env("DYLD_INSERT_LIBRARIES", library())
            .env("BURI_COUNTED_RECORD", &record.0);
    }
    let what = format!("{command:?}");
    let child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("{what} did not start: {e}"));
    let (output, kernel) = counted_output_within(child, Bounds { work, ..standard });
    // Where the kernel counts nothing, the program's own reading is 0 too.
    let counted = kernel.map(|_| {
        let read = std::fs::read_to_string(&record.0).unwrap_or_default();
        let fields: Vec<u64> = read
            .split_whitespace()
            .filter_map(|f| f.parse().ok())
            .collect();
        let [instructions, switches, efficient] = fields[..] else {
            panic!(
                "{what} left no count: `counted.c` writes it at exit, so the program \
                 ended without running its destructors, or ignored \
                 DYLD_INSERT_LIBRARIES ({})\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            )
        };
        Counted {
            instructions,
            disturbed: switches > 0 || efficient > 0,
        }
    });
    (output, counted)
}

/// Where one child writes its count, removed once read.
struct Record(PathBuf);

impl Record {
    fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("counted");
        std::fs::create_dir_all(&dir).unwrap();
        Record(dir.join(format!("{}-{n}", std::process::id())))
    }
}

impl Drop for Record {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// `counted.c` built once a process, at a path named by its source, so that
/// test binaries running side by side share it and an edit builds a new one.
fn library() -> &'static Path {
    static BUILT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    BUILT.get_or_init(|| {
        use std::hash::{Hash, Hasher};
        const SOURCE: &str = include_str!("counted.c");
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        SOURCE.hash(&mut hasher);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("counted");
        std::fs::create_dir_all(&dir).unwrap();
        let built = dir.join(format!("counted-{:016x}.dylib", hasher.finish()));
        if built.exists() {
            return built;
        }
        let source = dir.join(format!("counted-{}.c", std::process::id()));
        let partial = dir.join(format!("counted-{}.dylib", std::process::id()));
        std::fs::write(&source, SOURCE).unwrap();
        let cc = std::env::var("CC").unwrap_or_else(|_| String::from("cc"));
        let out = Command::new(&cc)
            .args(["-O2", "-dynamiclib", "-o"])
            .arg(&partial)
            .arg(&source)
            .output()
            .unwrap_or_else(|e| panic!("`{cc}` did not run to build counted.c: {e}"));
        assert!(
            out.status.success(),
            "counted.c did not build:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        std::fs::rename(&partial, &built).unwrap();
        let _ = std::fs::remove_file(&source);
        built
    })
}

/// The share of the standard ceiling on processor time a counted program gets:
/// 20 minutes / 40 = 30 s, or 20 times that under Valgrind.
///
/// The wait had no cap at all, so a counted program that never finished held
/// its test until the job's runner died, and nothing named it: the suspected
/// cause of nightlies 44670440615 and 44693285711 losing the macOS training
/// runner. Of the 576 counted runs in `native` and `language` with the LLVM
/// backend, on 2026-11-20 on an M3 Pro, the most any used was 0.35 s of
/// processor time (a `bun` run) and the longest took 1.2 s. 30 s is 85 times
/// the first, enough for a slower runner, and a program looping for ever fails
/// half a minute in rather than 20 minutes. A program asleep is caught by the
/// standard idle cap.
const WORK_SHARE: u32 = 40;

/// What `child` wrote and how it exited, waited for under `bounds`, and the
/// instructions the kernel counted for the whole process, exec and exit
/// included. [`counted_output`] reads only whether there are any.
#[cfg(target_os = "macos")]
pub fn counted_output_within(mut child: Child, bounds: Bounds) -> (Output, Option<u64>) {
    use std::os::unix::process::ExitStatusExt;
    unsafe extern "C" {
        /// `<libproc.h>`: fills the `rusage_info_v<flavor>` for `pid`.
        fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut u64) -> i32;
        fn waitid(idtype: i32, id: u32, info: *mut u64, options: i32) -> i32;
        fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    }
    const P_PID: i32 = 1;
    const WEXITED: i32 = 4;
    const WNOWAIT: i32 = 32;
    const WNOHANG: i32 = 1;
    const RUSAGE_INFO_V4: i32 = 4;
    drop(child.stdin.take());
    let (out, err) = super::hang::drain(&mut child);
    let pid = child.id();
    let id = i32::try_from(pid).unwrap();
    let what = super::hang::named(pid);
    // Asks whether the child has exited and leaves it a zombie, so its usage
    // can still be read. The status is `waitpid`'s below.
    let exited = |_: &mut Child| {
        let mut info = [0u64; 16];
        // SAFETY: `info` is larger than the 104-byte `siginfo_t`.
        let asked = unsafe { waitid(P_PID, pid, info.as_mut_ptr(), WEXITED | WNOWAIT | WNOHANG) };
        if asked != 0 {
            return Err(std::io::Error::last_os_error());
        }
        // `si_pid`, the fourth `int`, the high half of the second `u64`, is 0
        // while the child still runs.
        Ok((info[1] >> 32 != 0).then(|| std::process::ExitStatus::from_raw(0)))
    };
    if let Err(killed) = super::hang::watch_until(&mut child, &what, bounds, exited) {
        super::hang::fail(&killed);
    }
    let mut usage = [0u64; 37];
    // SAFETY: `rusage_info_v4` is 37 `u64`s.
    let read = unsafe { proc_pid_rusage(id, RUSAGE_INFO_V4, usage.as_mut_ptr()) } == 0;
    // `ri_instructions`.
    let instructions = usage.get(31).copied().filter(|&n| read && n > 0);
    let mut status = 0;
    // SAFETY: `status` is an `int`. This reaps the child, so `child` is
    // never waited on after it.
    let reaped = unsafe { waitpid(id, &mut status, 0) } == id;
    assert!(reaped, "process {pid} could not be reaped");
    let output = Output {
        status: std::process::ExitStatus::from_raw(status),
        stdout: out.take(),
        stderr: err.take(),
    };
    (output, instructions)
}

/// What `child` wrote and how it exited, waited for under `bounds`. No kernel
/// here counts instructions.
#[cfg(not(target_os = "macos"))]
pub fn counted_output_within(mut child: Child, bounds: Bounds) -> (Output, Option<u64>) {
    drop(child.stdin.take());
    let what = super::hang::named(child.id());
    let (out, err) = super::hang::drain(&mut child);
    let status = match super::hang::watch(&mut child, &what, bounds) {
        Ok(status) => status,
        Err(killed) => super::hang::fail(&killed),
    };
    let output = Output {
        status,
        stdout: out.take(),
        stderr: err.take(),
    };
    (output, None)
}

#[cfg(test)]
mod counted_tests {
    use super::*;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    /// **A counted program that never exits fails its test by name.** The
    /// wait had no cap, so a hang here ran until the runner died, with no log
    /// naming anything. The cap is 200 ms here.
    #[test]
    fn a_counted_program_that_never_exits_fails_naming_it() {
        let child = std::process::Command::new("sleep")
            .arg("600")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("`sleep` is on PATH");
        let id = child.id();
        let start = Instant::now();
        let bounds = Bounds::idle(Duration::from_millis(200));
        let fired = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            counted_output_within(child, bounds)
        }));
        let waited = start.elapsed();

        let panic = fired.expect_err("a program that sleeps for ten minutes outlives the cap");
        let said = panic
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied())
            .unwrap_or("");
        assert!(
            said.contains("the hang cap fired") && said.contains("sleep"),
            "the cap fired and did not name the program: {said:?}"
        );
        assert!(
            said.contains("a_counted_program_that_never_exits_fails_naming_it"),
            "the cap fired and did not name the test: {said:?}"
        );
        assert!(
            waited < Duration::from_secs(300),
            "a 200 ms cap took {waited:?} to fire"
        );
        let alive = std::process::Command::new("kill")
            .args(["-0", &id.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("`kill` is on PATH");
        assert!(
            !alive.success(),
            "the cap fired and left process {id} running"
        );
    }
}
