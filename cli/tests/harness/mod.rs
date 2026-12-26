//! Shared machinery for the suites that drive the real `buri` binary.
//!
//! Everything a suite needs that is not about what it is proving: where the
//! binary is, a repository nobody else can see, running the CLI in it, and the
//! bless-or-compare loop that turns printed output into a diff.
//!
//! Nothing here writes inside a checked-in tree. A test that builds in
//! `cli/tests/example` leaves `.buri/` and an `out` symlink behind, and a
//! test that edits a fixture in place corrupts it if it panics first — so every
//! suite works on a copy under `CARGO_TARGET_TMPDIR` instead.
// Each test binary gets its own copy of this module and uses a subset of it.
#![allow(dead_code, unused_imports)]

use self::hang::Capped;
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

pub mod browser;
pub(crate) mod case;
pub mod ci;
pub mod counted;
pub mod hang;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod inherited;
pub mod pool;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod pty;
pub mod restricted;
pub mod shape;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) mod signals;
#[macro_use]
pub mod shard;
pub mod source_tree;
pub mod sweep;
pub mod web_pages;
// The far side of a `core/net/websocket` row: a hand-written server, because a
// client needs somebody to dial and this repository may not depend on an RFC
// 6455 crate outside the runtime archive.
pub mod websocket;
pub use case::{
    load_case, no_golden_has_collapsed, run_case, run_corpus, Case, Step,
    A_RUN_THAT_ASSERTED_NOTHING,
};
pub use restricted::{restrict, restrict_tree, Restricted};

// ---------------------------------------------------------------------------
// Where things are
// ---------------------------------------------------------------------------

pub fn buri() -> &'static str {
    env!("CARGO_BIN_EXE_buri")
}

pub fn tests_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests")
}

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

pub fn example_repo() -> PathBuf {
    repo_root().join("cli/tests/example")
}

/// The JavaScript runtime the toolchain's own artifacts run on.
///
/// `BURI_JS` wins; otherwise the first of `bun` and `node` that answers
/// `--version`. Probing rather than defaulting to `bun`, because a host with
/// only `node` is a host this suite can run on — and cached, because the
/// answer cannot change inside one process and every artifact run asks.
pub fn js_runtime() -> String {
    static FOUND: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    FOUND
        .get_or_init(|| {
            if let Ok(named) = std::env::var("BURI_JS") {
                return named;
            }
            for candidate in ["bun", "node"] {
                let ran = Command::new(candidate)
                    .arg("--version")
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .capped_status();
                if ran.is_ok_and(|s| s.success()) {
                    return candidate.to_string();
                }
            }
            panic!("neither `bun` nor `node` is on PATH; a JavaScript artifact needs one to run")
        })
        .clone()
}

/// The `REPO.buri` every scratch repository gets: no tags, and nothing else to
/// say. The file's presence is what makes the directory a repository root, so
/// its contents can be a comment and often are.
pub const REPO_BURI: &str =
    "# A scratch repository. The file's presence is what makes this a root.\n";

/// The build file for a single-package JS binary, which is what most scratch
/// repositories are.
pub const JS_BINARY: &str = "binary {\n  outputs: [{ platform: \"node\" }]\n}\n";

/// The same for a page. A program that binds `Ui` builds only here, because a
/// platform is the set of effects its host exports and `JS` exports no `ui`.
pub const WEB_BINARY: &str = "binary {\n  outputs: [{ platform: \"web\" }]\n}\n";

/// The annotation a corpus program writes to ask for a platform other than
/// `JS`: `// PLATFORM: WEB` on a line of its own.
///
/// It is in the program rather than in a second file because a program's
/// platform is a fact about the program — one that binds `Ui: host.ui` builds
/// for WEB and nothing else — so it reads beside the context that needs it.
pub const PLATFORM_ANNOTATION: &str = "// PLATFORM:";

/// The platform a corpus program asks for: the first word after the
/// annotation, so the rest of the line can say why.
fn asked_platform(source: &str) -> Option<String> {
    let line = annotation(source, PLATFORM_ANNOTATION)?;
    Some(
        line.split_whitespace()
            .next()
            .unwrap_or_default()
            .to_string(),
    )
}

/// The build file a corpus program asks for.
pub fn build_file_for(source: &str) -> &'static str {
    match asked_platform(source).as_deref() {
        Some("WEB") => WEB_BINARY,
        Some("JS") | None => JS_BINARY,
        Some(other) => {
            panic!("`{PLATFORM_ANNOTATION} {other}` is not a platform a case can ask for")
        }
    }
}

/// The `.buri/out` directory a corpus program's artifact lands in.
pub fn output_dir_for(source: &str) -> &'static str {
    match asked_platform(source).as_deref() {
        Some("WEB") => "web",
        _ => "node",
    }
}

// ---------------------------------------------------------------------------
// The heap check, on every process this harness starts
// ---------------------------------------------------------------------------
//
// **Every Buri program a suite in this repository runs is asked, on its way
// out, whether it gave back every block it took.** `cli/tests/native/main.rs`
// is the long argument for why: `middle::rc` is a whole-program analysis whose
// failures are silent, five of them have shipped, and every one was found by a
// person noticing a wrong answer. The native domain has asked this of every
// program it runs for a while; what was missing is the other half of the
// population — the programs a *user's* commands produce, which is what the
// suites that drive the real `buri` binary run.
//
// So it is one variable, set here rather than per suite, and one assertion,
// made where a `Run` is built rather than in whatever the caller went on to
// assert. The two together are what make it impossible for a new test to run a
// Buri program without the question being asked:
//
//   * `buri run` hands a native artifact this process's own environment, so the
//     artifact is checked with nothing further to arrange;
//   * `buri test` forwards the variable into the test binaries it spawns
//     (`cli/src/commands/test.rs`'s `HEAP_CHECK`) and reports a failure as a
//     diagnostic naming the suite, which lands in the same `Run`;
//   * a suite that runs a built artifact itself uses [`heap_checked`].
//
// A JavaScript artifact is unaffected: the check is the native runtime's, and
// `bun` ignores the variable. That is the one hole, and it is the backend's
// rather than this harness's.

/// The mode every process here runs under: the exit audit **and** the
/// quarantine.
///
/// `1` rather than `leak`, which would be the audit alone. Two reasons, and the
/// first is that it costs nothing measurable — the programs these suites run
/// are small, and a `buri test //...` over the worked repository takes the same
/// 0.48s under either. The second is that `cli/tests/native/shared.rs` already
/// runs its whole corpus under `1`, and one answer to "which mode does this
/// repository check in" is worth more than a saving nobody can measure.
pub const HEAP_CHECK: (&str, &str) = ("BURI_RT_HEAP_CHECK", "1");

/// The status `cli/runtime/memory.rs` stops a program with when the check
/// fails. Not 1, which is an ordinary abort's, and not a signal.
pub const HEAP_CHECK_STATUS: i32 = 97;

/// The prefix on every line the check prints.
pub const HEAP_CHECK_LINE: &str = "buri heap check:";

/// Asks a test-hooks `buri` for linked test runners where its debug suites
/// would load into the test host, for a test about what a linked runner does.
/// Linux and release suites link anyway.
pub const LINKED: (&str, &str) = ("BURI_TEST_LINKED", "1");

/// Asks for a linker where a dev build would be written without one, for a
/// test about what a linker does: lld on macOS arm64 (`build/direct.rs`),
/// mold on Linux (`build/direct_elf.rs`). Elsewhere it asks for nothing, and
/// the platform's own linker links.
pub const A_LINKER: &[(&str, &str)] = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    &[("BURI_LINKER", "lld")]
} else if cfg!(target_os = "linux") {
    &[("BURI_LINKER", "mold")]
} else {
    &[]
};

/// A `Command` for the `buri` binary, under the heap check.
///
/// Every suite that spawns the binary itself rather than through [`run_in`]
/// starts here, so that "the harness checks every program" is a property of one
/// function instead of a habit.
///
/// It also gets the harness's cross-build home as `BURI_HOME`
/// (`kept::shared_cross_home`), and no rustc wrapper. `buri` builds a cross
/// runtime with a nested `cargo`, and a wrapper such as sccache compiles in a
/// server that is not in `buri`'s process tree. The hang cap reads that tree,
/// so a step compiling that way looks asleep and can be killed. Without the
/// wrapper, the compile is `buri`'s own child and the cap sees it working.
/// Corpora build the runtime up front anyway (`kept::warm_cross_runtime`).
pub fn buri_command() -> Command {
    buri_command_at(Path::new(buri()))
}

/// [`buri_command`], for a copy of `buri` at `exe`.
pub fn buri_command_at(exe: &Path) -> Command {
    let mut cmd = Command::new(exe);
    cmd.env(HEAP_CHECK.0, HEAP_CHECK.1);
    cmd.env("BURI_HOME", sweep::kept::shared_cross_home());
    cmd.env_remove("RUSTC_WRAPPER")
        .env_remove("RUSTC_WORKSPACE_WRAPPER");
    cmd
}

/// The same, for a program the suite built and is running itself.
pub fn heap_checked(cmd: &mut Command) -> &mut Command {
    cmd.env(HEAP_CHECK.0, HEAP_CHECK.1)
}

/// Types Ctrl-C into a `--watch` loop running under `script`, and waits for it
/// to end. Call it once the loop is waiting for an edit.
///
/// Killing `script` instead hangs up the terminal under `buri`, and whether
/// `buri` then exits cleanly, panics on its next print, or dies of a second
/// `SIGHUP` is a race. Ctrl-C keeps the terminal, so `buri` always exits by
/// itself with 130.
pub fn ctrl_c(child: &mut std::process::Child, what: &str) -> std::process::ExitStatus {
    use std::io::Write as _;
    let mut stdin = child.stdin.take().expect("`script` has a piped stdin");
    stdin.write_all(b"\x03").expect("Ctrl-C reaches `script`");
    let status = hang::wait_capped(child, what, hang::cap());
    drop(stdin);
    status
}

/// What the heap check said about a run, if what it said was a failure.
///
/// Two signs, because a run reaches a caller two ways. A program run directly
/// — by `buri run`, or by a suite — *is* the process, so its status is the
/// check's. A program `buri test` ran is a child, and what comes back is the
/// runner's own exit code with the check's sentence in the diagnostic; so the
/// text is read too, and read for a line that is not the `ok` receipt
/// `BURI_RT_HEAP_REPORT` prints on a clean audit.
pub fn heap_check_failure(code: i32, text: &str) -> Option<String> {
    let said = text
        .lines()
        .find(|l| l.contains(HEAP_CHECK_LINE) && !l.contains("buri heap check: ok"))
        .map(str::trim);
    match (code == HEAP_CHECK_STATUS, said) {
        (_, Some(line)) => Some(line.to_string()),
        (true, None) => Some(format!(
            "a process exited {HEAP_CHECK_STATUS} — the heap-check status — and said nothing"
        )),
        (false, None) => None,
    }
}

// ---------------------------------------------------------------------------
// Running the CLI
// ---------------------------------------------------------------------------

pub fn strip_ansi(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            for n in chars.by_ref() {
                if n == 'm' {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn indent(s: &str) -> String {
    s.lines()
        .map(|l| format!("    {l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The codes whose `expected` and `actual` lines *are* the edit, so a `fix`
/// beside them would only repeat what a reader has already read.
///
/// `type-mismatch` is the one: "produce a `Str` here, or change what surrounds
/// it to accept an `Int`" says nothing the two lines above it have not already
/// said. Its numeric branch still carries a fix, because naming `.toI64()` is
/// a fact neither line holds.
const THE_MISMATCH_IS_THE_FIX: &[&str] = &["type-mismatch"];

/// Whether a `--error-format=json` line is a diagnostic that owes a `fix` and
/// does not carry one. A diagnostic that cannot say what to do about it is not
/// finished, which is what the reject corpus and the repository corpus both
/// enforce with this.
pub fn is_a_diagnostic_with_no_fix(line: &str) -> bool {
    if !line.starts_with('{') || line.contains("\"fix\":") {
        return false;
    }
    !THE_MISMATCH_IS_THE_FIX
        .iter()
        .any(|code| line.contains(&format!("\"code\":\"{code}\"")))
}

pub struct Run {
    /// The exit status, or -1 when a signal ended the process.
    pub code: i32,
    /// The signal that ended the process, if one did.
    pub signal: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    /// What was run, so a failure can say so without the caller repeating it.
    pub what: String,
}

impl Run {
    /// stdout then stderr. Diagnostics go to stderr and summaries to stdout,
    /// and a case is usually about both.
    pub fn all(&self) -> String {
        format!("{}{}", self.stdout, self.stderr)
    }

    /// **Panics if any Buri program this run started leaked a block**, or
    /// reached one it had already given back.
    ///
    /// Called where a `Run` is *built* rather than from `ok` or `exits`, and
    /// that is the whole point: a suite that expects a non-zero status — a
    /// failing test suite, a program that aborts, a refusal — asserts the
    /// status it expected and would never think to ask this. The question is
    /// independent of the answer the caller wanted, so it is asked before the
    /// caller gets the chance to want anything.
    ///
    pub fn heap_ok(&self) -> &Run {
        if let Some(said) = heap_check_failure(self.code, &self.all()) {
            panic!(
                "`{}` did not give back every block it allocated:\n    {said}\n\n\
                 A leak or a use-after-free is a bug in the toolchain rather than in this \
                 test — the code that releases a program's memory is code the compiler \
                 inserted. `BURI_RT_HEAP_CHECK=trace` prints every surviving block. What \
                 the run printed:\n{}",
                self.what,
                indent(&self.all())
            );
        }
        self
    }

    pub fn ok(&self) -> &Run {
        self.exits(0)
    }

    pub fn exits(&self, want: i32) -> &Run {
        assert!(
            self.code == want,
            "`{}` exited {} rather than {want}:\n{}",
            self.what,
            self.code,
            indent(&self.all())
        );
        self
    }

    pub fn says(&self, needle: &str) -> &Run {
        assert!(
            self.all().contains(needle),
            "`{}` never said {needle:?}:\n{}",
            self.what,
            indent(&self.all())
        );
        self
    }

    pub fn says_once(&self, needle: &str) -> &Run {
        assert_eq!(
            self.all().matches(needle).count(),
            1,
            "`{}` should say {needle:?} exactly once:\n{}",
            self.what,
            indent(&self.all())
        );
        self
    }

    pub fn silent_about(&self, needle: &str) -> &Run {
        assert!(
            !self.all().contains(needle),
            "`{}` said {needle:?} and should not have:\n{}",
            self.what,
            indent(&self.all())
        );
        self
    }

    /// `N` from the test runner's `N passed, M failed (1.2s)` summary line.
    ///
    /// A suite that compiled to nothing exits 0 having asserted nothing, so
    /// every caller of this pairs it with a floor.
    pub fn tests_passed(&self) -> usize {
        let out = self.all();
        let summary = out
            .lines()
            .rev()
            .find(|l| l.contains(" passed, "))
            .unwrap_or_else(|| panic!("no summary line from `{}`:\n{}", self.what, indent(&out)));
        summary
            .split_whitespace()
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| panic!("unreadable summary from `{}`: {summary:?}", self.what))
    }

    /// Output with the three fields that move between runs replaced, so it can
    /// be recorded. Everything else is already deterministic: file names are
    /// repository-relative, targets are sorted, and diagnostics are sorted.
    pub fn normalised(&self, root: &Path) -> String {
        normalise(&self.all(), root)
    }
}

/// The same, for one stream on its own. A case that records only stdout or
/// only stderr needs the same three substitutions — an elapsed time in a
/// golden is an elapsed time in a golden whichever pipe it came down.
pub fn normalise(text: &str, root: &Path) -> String {
    // An absolute path. Only a toolchain failure can print one, so it is
    // replaced rather than deleted: a golden holding `<scratch>` is a visible
    // bug rather than a silent one.
    let mut s = text.replace(&root.display().to_string(), "<scratch>");
    // `(0.4s, 11 cached)` first: the elapsed time is the same quantity in both
    // spellings, and the two-part form does not end at the `s`.
    s = replace_between(&s, "(", "s, ", "(0.0s, ");
    s = replace_between(&s, "(", "s)", "(0.0s)");
    s = replace_between(&s, "(", " bytes)", "(N bytes)");
    s = replace_between(&s, "(", " bytes, cached)", "(N bytes, cached)");
    // The language server's `verbose` trace line. The counters on it are the
    // same number every run and are pinned; the milliseconds are not, and
    // neither is the byte count — a report names the files it is about, and a
    // scratch path carries this process's id.
    s = replace_between(&s, "answered in ", "ms;", "answered in 0ms;");
    s = replace_between(&s, "bytes written ", "\"", "bytes written N\"");
    // The toolchain's own version: the release under the nightly's training,
    // `0.0.0-dev` elsewhere, so a golden never pins it.
    s = s.replace(
        option_env!("BURI_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")),
        "<version>",
    );
    s = scrub_explain_keys(&s);
    // Work that ran a minute says so, and how long a step takes is the
    // machine's business, not the golden's.
    s = s
        .split('\n')
        .filter(|line| !line.starts_with("still running: "))
        .map(blank_test_time)
        .collect::<Vec<_>>()
        .join("\n");
    s
}

/// One `buri test --verbose` line with its times replaced by `<time>`, or the
/// line unchanged when it holds none. A test line starts `  ok  ` or `  FAIL`
/// and ends in its time. A suite line starts `//` and holds its tests' time
/// after two spaces and its build's after `built in`, and the `shared build`
/// line ends in one. Only a time the runner spells is replaced: whole
/// microseconds, or milliseconds and seconds to one decimal. A time in any
/// other shape stays, so the golden fails on it.
pub fn blank_test_time(line: &str) -> String {
    let suite = line.starts_with("//") || line.starts_with("shared build  ");
    if !suite && !line.starts_with("  ok  ") && !line.starts_with("  FAIL  ") {
        return line.to_string();
    }
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let spelled = |number: &str, unit: &str| match unit {
        "µs" => digits(number),
        "ms" | "s" => number
            .split_once('.')
            .is_some_and(|(whole, tenth)| digits(whole) && tenth.len() == 1 && digits(tenth)),
        _ => false,
    };
    let words: Vec<&str> = line.split(' ').collect();
    let mut out: Vec<&str> = Vec::with_capacity(words.len());
    let mut i = 0;
    while let Some(&word) = words.get(i) {
        let unit = words.get(i + 1).copied().unwrap_or_default();
        // A test line's time is its last two words; a title may hold others.
        let placed = suite || i + 2 == words.len();
        // Two spaces before a time leave an empty word, unless it's a build's.
        let after = i > 0 && matches!(words.get(i - 1), Some(&"" | &"in"));
        if placed && after && spelled(word, unit) {
            out.push("<time>");
            i += 2;
        } else {
            out.push(word);
            i += 1;
        }
    }
    out.join(" ")
}

/// Blanks the key column of every `--explain` line. The key folds the running
/// binary's hash, so it moves on every rebuild of `buri`; `incrementality`
/// compares real keys between two runs of one binary, but a recorded transcript
/// cannot and must not try. What is left — status, action, label, platform — is
/// what a golden is actually about.
fn scrub_explain_keys(s: &str) -> String {
    let lines: Vec<String> = s.split('\n').map(blank_explain_key).collect();
    lines.join("\n")
}

/// One `--explain` line with its trailing 12-hex key replaced by `<key>`, or the
/// line unchanged when it is not one. The status prefix and the exact 12 hex
/// digits together are what mark the column, so nothing else is touched.
fn blank_explain_key(line: &str) -> String {
    let fields: Vec<&str> = line.split_whitespace().collect();
    let is_explain = fields.len() == 5
        && matches!(fields[0], "run" | "cached" | "keyed")
        && fields[4].len() == 12
        && fields[4].bytes().all(|b| b.is_ascii_hexdigit());
    match is_explain.then(|| line.rfind(fields[4])).flatten() {
        Some(pos) => format!("{}<key>", &line[..pos]),
        None => line.to_string(),
    }
}

/// Replaces `(<digits and dots>s)` and `(<digits> bytes)` — elapsed time and
/// artifact size, the two things a golden must not depend on. Hand-rolled
/// because the toolchain has no regex and is not getting one.
fn replace_between(s: &str, open: &str, close: &str, with: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find(open) {
        let after = &rest[i + open.len()..];
        let Some(j) = after.find(close) else {
            out.push_str(&rest[..i + open.len()]);
            rest = after;
            continue;
        };
        let inner = &after[..j];
        if !inner.is_empty() && inner.chars().all(|c| c.is_ascii_digit() || c == '.') {
            out.push_str(&rest[..i]);
            out.push_str(with);
            rest = &after[j + close.len()..];
        } else {
            out.push_str(&rest[..i + open.len()]);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

pub fn run_in(dir: &Path, args: &[&str]) -> Run {
    run_in_with_stdin(dir, args, None)
}

/// The same, with variables added to the parent environment the CLI inherits.
///
/// Perturbing the environment is what `hermeticity` asserts against, and it
/// used to hand-roll the whole of `run_in` to do it — a second copy of the
/// `--color=never` placement, the ANSI stripping and the `what` string, which
/// is three ways for a perturbed run to stop being comparable with a clean one.
pub fn run_in_with_env(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Run {
    run_in_full(Path::new(buri()), dir, args, None, env, None)
}

/// The same, with bytes on standard input.
///
/// `buri lsp` is the only command that reads stdin, and it reads until the
/// stream closes — so the input has to be handed over whole and the pipe shut,
/// which `Command::output` does not do on its own.
pub fn run_in_with_stdin(dir: &Path, args: &[&str], stdin: Option<&[u8]>) -> Run {
    run_in_full(Path::new(buri()), dir, args, stdin, &[], None)
}

/// The same, with both descriptors on *one* file rather than two pipes.
///
/// Two pipes are two captures, and concatenating them records an order neither
/// stream ever had. A terminal and a CI log are one descriptor, so a case about
/// *where a line lands among the others* has to be run this way to mean
/// anything: what comes back is the interleave a person would have read.
pub fn run_in_merged(dir: &Path, args: &[&str]) -> Run {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("merged-{}-{n}.txt", std::process::id()));
    let mut run = {
        let file = std::fs::File::create(&path).expect("a capture file");
        // One file description, duplicated: the two descriptors share an
        // offset, so a write appends after whatever was written last.
        let second = file.try_clone().expect("the capture file duplicates");
        // The raw form: what the child said went into a file rather than down a
        // pipe, so there is nothing for the heap assertion to read until the
        // file has been read back. It is asked below instead.
        run_in_raw(
            Path::new(buri()),
            dir,
            args,
            None,
            &[],
            Some((file, second)),
        )
    };
    let text = std::fs::read_to_string(&path).expect("the capture file reads back");
    let _ = std::fs::remove_file(&path);
    run.stdout = strip_ansi(&text);
    run.stderr = String::new();
    run.heap_ok();
    run
}

/// Every path that runs the CLI, with the heap assertion made on the way out.
///
/// The assertion is here rather than in the callers because here is the one
/// place every one of them passes through: `run_in`, `run_in_with_env`,
/// `run_in_with_stdin`, `Scratch::run` and everything built on them.
///
/// There is no exception and no way to ask for one: every run is checked, and
/// a leak is a failing test.
fn run_in_full(
    exe: &Path,
    dir: &Path,
    args: &[&str],
    stdin: Option<&[u8]>,
    env: &[(&str, &str)],
    capture: Option<(std::fs::File, std::fs::File)>,
) -> Run {
    let run = run_in_raw(exe, dir, args, stdin, env, capture);
    run.heap_ok();
    run
}

fn run_in_raw(
    exe: &Path,
    dir: &Path,
    args: &[&str],
    stdin: Option<&[u8]>,
    env: &[(&str, &str)],
    capture: Option<(std::fs::File, std::fs::File)>,
) -> Run {
    let mut cmd = buri_command_at(exe);
    // `--color=never` belongs to `buri`, so it goes *before* any `--`.
    // Appended, it would land in the argument list `buri run` hands to the
    // program, and a golden would record the harness rather than the product.
    let mut argv: Vec<&str> = Vec::new();
    match args.iter().position(|a| *a == "--") {
        Some(i) => {
            argv.extend_from_slice(&args[..i]);
            argv.push("--color=never");
            argv.extend_from_slice(&args[i..]);
        }
        None => {
            argv.extend_from_slice(args);
            argv.push("--color=never");
        }
    }
    cmd.args(&argv).current_dir(dir);
    for (name, value) in env {
        cmd.env(name, value);
    }
    let what = format!("buri {}", args.join(" "));
    if let Some((out, err)) = capture {
        use std::process::Stdio;
        let mut child = cmd
            .stdout(Stdio::from(out))
            .stderr(Stdio::from(err))
            .spawn()
            .expect("the buri binary runs");
        let status = hang::wait_capped(&mut child, &what, hang::cap());
        // The caller reads the file back; nothing came down a pipe.
        return Run {
            code: status.code().unwrap_or(-1),
            signal: status.signal(),
            stdout: String::new(),
            stderr: String::new(),
            what,
        };
    }
    let out = match stdin {
        None => hang::capped_output(cmd, &what, hang::cap()),
        Some(bytes) => {
            use std::io::Write;
            use std::process::Stdio;
            let mut child = cmd
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("the buri binary runs");
            // Dropped at the end of the statement, which closes the pipe and is
            // what tells the server the session is over.
            child
                .stdin
                .take()
                .expect("stdin is piped")
                .write_all(bytes)
                .expect("writing stdin");
            // Drained before the wait, for the reason `hang::capped_output`
            // gives: a child blocked writing to a full pipe and a parent
            // waiting for it to exit are two processes waiting on each other.
            let (stdout, stderr) = hang::drain(&mut child);
            let status = hang::wait_capped(&mut child, &what, hang::cap());
            std::process::Output {
                status,
                stdout: stdout.take(),
                stderr: stderr.take(),
            }
        }
    };
    Run {
        code: out.status.code().unwrap_or(-1),
        signal: out.status.signal(),
        stdout: strip_ansi(&String::from_utf8_lossy(&out.stdout)),
        stderr: strip_ansi(&String::from_utf8_lossy(&out.stderr)),
        what,
    }
}

// ---------------------------------------------------------------------------
// A repository nobody else can see
// ---------------------------------------------------------------------------

static SEQ: AtomicUsize = AtomicUsize::new(0);

/// A repository on disk that no other test can see.
///
/// Rooted under `CARGO_TARGET_TMPDIR` rather than the system temp directory,
/// and named with the process id and a counter, so two tests in one run and
/// two `cargo test` runs in two shells never share a directory.
pub struct Scratch {
    pub root: PathBuf,
    name: String,
}

impl Scratch {
    /// An empty directory, and deliberately *not* a repository: the cases that
    /// check what happens outside one need this.
    pub fn empty(name: &str) -> Scratch {
        sweep::once();
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("{name}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // A `REPO.buri` in an ancestor would make `find_root` succeed where a
        // test needs it to fail, and that failure would be baffling.
        let mut up = root.as_path();
        while let Some(parent) = up.parent() {
            assert!(
                !parent.join("REPO.buri").is_file(),
                "{} holds a REPO.buri, so a scratch directory beneath it is not outside a repository",
                parent.display()
            );
            up = parent;
        }
        Scratch {
            root,
            name: name.to_string(),
        }
    }

    /// An empty repository: a directory holding only a `REPO.buri`.
    pub fn repo(name: &str) -> Scratch {
        let s = Scratch::empty(name);
        s.write("REPO.buri", REPO_BURI);
        s
    }

    /// A copy of a checked-in tree, leaving behind what a previous build wrote.
    /// This is how a suite tests `cli/tests/example` or the conformance
    /// repository without writing into either.
    pub fn copy_of(name: &str, source: &Path) -> Scratch {
        let s = Scratch::empty(name);
        copy_tree(source, &s.root, &[".buri", "out"]);
        s
    }

    pub fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    pub fn write(&self, rel: &str, contents: &str) -> PathBuf {
        let path = self.path(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, contents)
            .unwrap_or_else(|e| panic!("cannot write {}: {e}", path.display()));
        path
    }

    /// [`write`](Self::write), for a file a child process will run.
    pub fn write_executable(&self, rel: &str, contents: &str) -> PathBuf {
        let path = self.path(rel);
        write_executable(&path, contents);
        path
    }

    /// Builds `target` so the repository's one tool is compiled, then puts
    /// `script` where its executable was, and the executable at `built-tool`.
    /// A tool answers whatever it was built from, so a script is how a test
    /// gets one that answers each request differently. The answers the build
    /// recorded stay, so only a request with other inputs reaches the script.
    pub fn replace_the_tool(&self, target: &str, script: &str) {
        self.run(&["build", target]);
        let tools = self.path(".buri/out/tools");
        let built: Vec<PathBuf> = std::fs::read_dir(&tools)
            .unwrap_or_else(|e| panic!("no tool was built into {}: {e}", tools.display()))
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.extension().is_none())
            .collect();
        let [tool] = built.as_slice() else {
            panic!("expected one tool executable, found {built:?}");
        };
        std::fs::copy(tool, self.path("built-tool")).expect("keep the built tool");
        write_executable(tool, script);
    }

    pub fn read(&self, rel: &str) -> String {
        let path = self.path(rel);
        std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
    }

    /// Replaces the first occurrence of `from` with `to`, and panics if it is
    /// not there. A substitution that silently does nothing is a test that
    /// silently proves nothing.
    pub fn edit(&self, rel: &str, from: &str, to: &str) {
        let before = self.read(rel);
        let after = before.replacen(from, to, 1);
        assert!(
            after != before,
            "{rel} does not contain {from:?}, so the edit changed nothing:\n{}",
            indent(&before)
        );
        self.write(rel, &after);
    }

    /// A single-package binary at `<path>`: a `BUILD.buri` and a `main.buri`.
    ///
    /// The platform is the program's — `JS` unless it carries a
    /// `// PLATFORM: WEB` line — so a corpus case that binds a UI effect needs
    /// no second file and no per-suite table to say so.
    pub fn binary_package(&self, path: &str, source: &str) {
        self.write(&format!("{path}/BUILD.buri"), build_file_for(source));
        self.write(&format!("{path}/main.buri"), source);
    }

    pub fn run(&self, args: &[&str]) -> Run {
        run_in(&self.root, args)
    }

    pub fn run_with_stdin(&self, args: &[&str], stdin: &[u8]) -> Run {
        run_in_with_stdin(&self.root, args, Some(stdin))
    }

    /// The same, with standard input redirected from the file at `rel` rather
    /// than written down a pipe, as `buri run //x < file` does. A regular file
    /// is a different object to a reader than a pipe is.
    pub fn run_with_stdin_from(&self, args: &[&str], rel: &str) -> Run {
        use std::process::Stdio;
        let mut cmd = buri_command();
        cmd.args(args).arg("--color=never").current_dir(&self.root);
        let what = format!("buri {} < {rel}", args.join(" "));
        let input = std::fs::File::open(self.path(rel)).expect("the input file opens");
        let mut child = cmd
            .stdin(Stdio::from(input))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the buri binary runs");
        let (stdout, stderr) = hang::drain(&mut child);
        let status = hang::wait_capped(&mut child, &what, hang::cap());
        let run = Run {
            code: status.code().unwrap_or(-1),
            signal: status.signal(),
            stdout: strip_ansi(&String::from_utf8_lossy(&stdout.take())),
            stderr: strip_ansi(&String::from_utf8_lossy(&stderr.take())),
            what,
        };
        run.heap_ok();
        run
    }

    /// The same, with variables added to the environment the CLI inherits.
    pub fn run_with_env(&self, args: &[&str], env: &[(&str, &str)]) -> Run {
        run_in_with_env(&self.root, args, env)
    }

    /// Both: bytes on standard input and variables in the environment.
    pub fn run_with_stdin_and_env(&self, args: &[&str], stdin: &[u8], env: &[(&str, &str)]) -> Run {
        run_in_full(Path::new(buri()), &self.root, args, Some(stdin), env, None)
    }

    /// [`run_with_env`](Self::run_with_env), with the copy of `buri` at `exe`.
    pub fn run_as(&self, exe: &Path, args: &[&str], env: &[(&str, &str)]) -> Run {
        run_in_full(exe, &self.root, args, None, env, None)
    }

    /// The artifact `//<package_path>` builds to, under the JS runtime.
    pub fn artifact(&self, package_path: &str) -> PathBuf {
        self.artifact_in("node", package_path)
    }

    /// The same, in a named output directory. A page's module is `main.mjs`,
    /// the name the `index.html` `web` ships loads.
    pub fn artifact_in(&self, dir: &str, package_path: &str) -> PathBuf {
        let leaf = package_path.rsplit('/').next().unwrap();
        let name = if dir == "web" { "main" } else { leaf };
        self.path(&format!(".buri/out/{dir}/{package_path}/{name}.mjs"))
    }

    /// Runs that artifact. Not through `buri run`, because several suites need
    /// the artifact's own exit code and streams rather than the CLI's.
    pub fn exec_js(&self, package_path: &str) -> Run {
        self.exec_js_in("node", package_path)
    }

    /// Runs that artifact with both streams redirected to **files** rather
    /// than to pipes, and answers what the files hold once it is gone.
    ///
    /// The two are different objects to a JavaScript host's writer, and its
    /// exit path treated them differently: output that survived a `process.exit`
    /// through a pipe was dropped whole through a file (buri-lang/buri#37,
    /// buri-lang/buri#42). A suite that only ever captures pipes — which is
    /// what `output()` does — cannot see that difference, so the flushing
    /// claims are asserted through both.
    pub fn exec_js_to_files(&self, package_path: &str) -> Run {
        let artifact = self.artifact_in("node", package_path);
        let leaf = package_path.rsplit('/').next().unwrap();
        let out_path = self.path(&format!(".buri/{leaf}.stdout"));
        let err_path = self.path(&format!(".buri/{leaf}.stderr"));
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let status = Command::new(js_runtime())
            .arg(&artifact)
            .stdout(std::fs::File::create(&out_path).unwrap())
            .stderr(std::fs::File::create(&err_path).unwrap())
            .capped_status()
            .expect("the javascript runtime runs");
        Run {
            code: status.code().unwrap_or(-1),
            signal: status.signal(),
            stdout: std::fs::read_to_string(&out_path).unwrap(),
            stderr: std::fs::read_to_string(&err_path).unwrap(),
            what: format!("{} {} > file 2> file", js_runtime(), artifact.display()),
        }
    }

    /// The same, from a named output directory. A page runs headlessly here:
    /// the runtime supplies a document where the host has none, so `mount`
    /// mounts and whatever `main` printed is printed.
    pub fn exec_js_in(&self, dir: &str, package_path: &str) -> Run {
        let artifact = self.artifact_in(dir, package_path);
        let out = Command::new(js_runtime())
            .arg(&artifact)
            .capped_output()
            .expect("the javascript runtime runs");
        Run {
            code: out.status.code().unwrap_or(-1),
            signal: out.status.signal(),
            stdout: String::from_utf8_lossy(&out.stdout).to_string(),
            stderr: String::from_utf8_lossy(&out.stderr).to_string(),
            what: format!("{} {}", js_runtime(), artifact.display()),
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // A failing test's evidence is the directory it failed in.
        if std::thread::panicking() || std::env::var_os("BURI_KEEP").is_some() {
            eprintln!("scratch `{}` kept at {}", self.name, self.root.display());
            return;
        }
        // Checked here because every test's output passes through here. A
        // file that fails keeps the directory: the panic unwinds through this
        // drop before the removal below.
        sweep::js_syntax::assert_parses(&self.root);
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Writes `contents` to `path` as an executable, without this process ever
/// opening `path` for writing.
///
/// Linux refuses to run a file any process holds open for writing
/// (`ETXTBSY`). A child that another test's thread forks while this one writes
/// inherits the open file and holds it until its own `exec`. So the bytes go
/// to a staging file here, and `cp` writes `path` from its own process.
///
/// A link at `path` is replaced, not written through: a built program is a
/// link into the home's shared store on macOS, and writing through it would
/// put `contents` in place of every other repository's copy of that program.
pub fn write_executable(path: &Path, contents: impl AsRef<[u8]>) {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    if path.is_symlink() {
        std::fs::remove_file(path)
            .unwrap_or_else(|e| panic!("cannot remove the link {}: {e}", path.display()));
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let staged = path.with_file_name(format!(".{name}.{}.{n}.staged", std::process::id()));
    std::fs::write(&staged, contents)
        .unwrap_or_else(|e| panic!("cannot write {}: {e}", staged.display()));
    let copied = Command::new("cp").arg(&staged).arg(path).capped_status();
    let _ = std::fs::remove_file(&staged);
    assert!(
        copied.is_ok_and(|s| s.success()),
        "`cp` could not write {}",
        path.display()
    );
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// Copies a source tree, leaving behind the named entries — anything a
/// previous build wrote.
pub fn copy_tree(from: &Path, to: &Path, skip: &[&str]) {
    std::fs::create_dir_all(to).unwrap();
    let mut entries: Vec<_> = std::fs::read_dir(from)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", from.display()))
        .filter_map(Result::ok)
        .collect();
    entries.sort_by_key(|e| e.path());
    for e in entries {
        let name = e.file_name();
        if skip.iter().any(|s| name == *s) {
            continue;
        }
        let (src, dst) = (e.path(), to.join(&name));
        if src.is_dir() {
            copy_tree(&src, &dst, skip);
        } else {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

// ---------------------------------------------------------------------------
// Corpus discovery
// ---------------------------------------------------------------------------

/// Directories under `dir` holding `marker`, sorted.
///
/// `floor` is not optional. A corpus that discovers nothing passes every
/// assertion anyone makes about it, so the count is itself an assertion.
pub fn case_dirs(dir: &Path, marker: &str, floor: usize) -> Vec<PathBuf> {
    let mut cases: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{} does not exist: {e}", dir.display()))
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.join(marker).is_file())
        .collect();
    cases.sort();
    assert!(
        cases.len() >= floor,
        "expected at least {floor} cases in {}, found {}",
        dir.display(),
        cases.len()
    );
    cases
}

/// Files directly under `dir` with the given extension, sorted, same floor.
pub fn case_files(dir: &Path, ext: &str, floor: usize) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{} does not exist: {e}", dir.display()))
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == ext))
        .collect();
    files.sort();
    assert!(
        files.len() >= floor,
        "expected at least {floor} cases in {}, found {}",
        dir.display(),
        files.len()
    );
    files
}

/// The one-phrase expectation a corpus file carries on its first lines:
/// `// EXPECT:` in `tests/reject`, `// CRASH:` in `tests/crash`.
pub fn annotation(text: &str, prefix: &str) -> Option<String> {
    text.lines()
        .find_map(|l| l.trim().strip_prefix(prefix).map(|s| s.trim().to_string()))
}

pub fn require_annotation(text: &str, prefix: &str, case: &str) -> String {
    annotation(text, prefix).unwrap_or_else(|| panic!("{case}: no `{prefix}` line"))
}

// ---------------------------------------------------------------------------
// Recorded output
// ---------------------------------------------------------------------------

/// The bless-or-compare half of every recorded-output suite.
///
/// `BURI_BLESS=1` records; otherwise a mismatch is a collected failure, so one
/// run reports every case that moved rather than only the first.
pub struct Golden {
    bless: bool,
    blessed: usize,
    failures: Vec<String>,
}

impl Golden {
    pub fn new() -> Golden {
        Golden {
            bless: std::env::var_os("BURI_BLESS").is_some(),
            blessed: 0,
            failures: Vec::new(),
        }
    }

    pub fn fail(&mut self, msg: String) {
        self.failures.push(msg);
    }

    /// Folds one case's findings into the run's.
    ///
    /// A corpus gives each case a `Golden` of its own so the cases can run at
    /// once, then absorbs them in the corpus's order — which is why a run
    /// reports exactly what a one-case-at-a-time run reported.
    pub fn absorb(&mut self, other: Golden) {
        self.blessed += other.blessed;
        self.failures.extend(other.failures);
    }

    /// `label` is what a reader needs in order to find the case, as in
    /// `missing_dep/lint.txt`.
    pub fn check(&mut self, path: &Path, label: &str, actual: &str) {
        if self.bless {
            if let Some(p) = path.parent() {
                let _ = std::fs::create_dir_all(p);
            }
            // Only when it moved: a file rewritten in place reads as empty to
            // a test in another thread that samples these files as sources.
            if std::fs::read_to_string(path).ok().as_deref() != Some(actual) {
                std::fs::write(path, actual).unwrap();
            }
            self.blessed += 1;
            return;
        }
        match std::fs::read_to_string(path) {
            Ok(golden) if golden == actual => {}
            Ok(golden) => self.failures.push(format!(
                "{label} does not match what the toolchain prints.\n  recorded:\n{}\n  printed:\n{}",
                indent(&golden),
                indent(actual)
            )),
            Err(_) => self.failures.push(format!(
                "{label} is missing — run with BURI_BLESS=1 to record:\n{}",
                indent(actual)
            )),
        }
    }

    /// `what` names the corpus for the one line a passing run prints.
    ///
    /// Failures are asserted whether or not this run is blessing. Blessing
    /// records prose; it must not launder a case that stopped failing, a
    /// diagnostic that lost its `fix`, or a flipped exit code.
    pub fn finish(self, what: &str, cases: usize) {
        assert!(
            self.failures.is_empty(),
            "{} {what} case(s) wrong:\n\n{}",
            self.failures.len(),
            self.failures.join("\n\n")
        );
        if self.bless {
            eprintln!("{what}: recorded {} files", self.blessed);
            return;
        }
        eprintln!("{what}: {cases} cases");
    }
}

impl Default for Golden {
    fn default() -> Golden {
        Golden::new()
    }
}
