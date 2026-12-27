//! Argument parsing.
//!
//! Exit codes (CLI.md):
//!   0  success; for `test`, every test passed
//!   1  build, lint, or test failure — the thing you asked about is wrong
//!   2  malformed invocation, unparseable build file — the thing you asked
//!      *with* is wrong

/// The release the nightly built, from `BURI_VERSION`. The package version
/// stays `0.0.0-dev`: it feeds rustc's symbol hashes, so bumping it moved the
/// compiler's code layout on every release.
pub const VERSION: &str = match option_env!("BURI_VERSION") {
    Some(release) => release,
    None => env!("CARGO_PKG_VERSION"),
};

// A release is built with `BURI_VERSION` set, and must not carry the retain
// and release counter, which is for measurement only. The nightly's smoke test
// checks `buri version` prints the release, so it ran with this check.
#[cfg(feature = "rc-counts")]
const _: () = assert!(
    option_env!("BURI_VERSION").is_none(),
    "`rc-counts` is for measurement builds, and a release must not carry it"
);

pub struct Args {
    pub command: String,
    pub targets: Vec<String>,
    pub flags: Flags,
    /// Arguments after `--`, which go to the program `buri run` executes.
    pub passthrough: Vec<String>,
}

/// Which of the two builds is being asked for.
///
/// `--release` and `--debug` are one choice, so they are one field. Before,
/// they were two booleans whose fourth state — both set — `parse` rejected and
/// the three other constructors of `Flags` did not; and `debug` was read by
/// nothing, so `--debug` parsed and meant nothing.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum BuildMode {
    #[default]
    Debug,
    Release,
}

impl BuildMode {
    pub fn is_release(self) -> bool {
        self == BuildMode::Release
    }

    /// The spelling that enters a cache key.
    pub fn name(self) -> &'static str {
        match self {
            BuildMode::Debug => "debug",
            BuildMode::Release => "release",
        }
    }
}

#[derive(Default, Clone)]
pub struct Flags {
    pub mode: BuildMode,
    pub check: bool,
    /// Apply the findings that have one mechanical answer. `buri lint` only.
    pub fix: bool,
    pub force: bool,
    /// Run every suite again, even one whose verdicts the cache holds. `buri
    /// test` turns `--force` into this, so its builds still come from the cache.
    pub rerun: bool,
    /// Build twice — a fresh session each time, the cache bypassed, into two
    /// separate output directories — and compare the artifacts byte for byte.
    /// `buri build` only.
    pub check_reproducible: bool,
    pub outputs_only: bool,
    pub output: Option<String>,
    pub filter: Option<String>,
    pub color: Option<bool>,
    pub error_format: ErrorFormat,
    /// How `buri docs` prints a page. Distinct from `--error-format`, which is
    /// about diagnostics and applies to every command.
    pub format: Format,
    /// Print headings and examples only, dropping most prose. For agents.
    pub dense: bool,
    pub self_check: bool,
    pub verbose: bool,
    /// Report each action, its key, and whether the cache served it. The build
    /// system's claims are about *which actions run*, and a claim nothing can
    /// observe from outside is not one anybody can hold the toolchain to.
    pub explain: bool,
    /// Re-run the invocation every time one of its declared inputs moves.
    /// `buri test` and the page `buri run` serves, and refused in the
    /// combinations `parse` names below.
    pub watch: bool,
    /// Where the page `buri run` serves listens. `buri run` only; `Some(0)`
    /// asks the operating system for whatever is free, which is what every
    /// test in this repository that needs a port does.
    pub port: Option<u16>,
    /// Record what `snapshot` painted as the golden instead of comparing
    /// against it. `buri test` only.
    pub update: bool,
    /// How many suites `buri test` builds and runs at once. `None` picks from
    /// the cores and the memory this machine has.
    pub jobs: Option<usize>,
    /// Count the branches each suite takes and report them after the verdicts.
    /// `buri test` only.
    pub coverage: bool,
    /// `--coverage=mcdc`: MC/DC on top of the branches. Implies `coverage`.
    pub mcdc: bool,
    /// Path to a JSON mutation manifest. `buri test` only.
    pub mutations: Option<String>,
    /// Optional path to write the JSON mutation report. `buri test --mutations` only.
    pub mutation_report: Option<String>,
    /// Emit a machine-readable JSON verification report. `buri verify` only.
    pub json: bool,
    /// Export Tier 2 Lean 4 obligations, run `lake build`, and audit guarantees. `buri verify` only.
    pub lean: bool,
}

/// How `buri docs` prints a page.
///
/// `Human` is a variant rather than the `None` of an `Option<Format>`: with
/// the option, `--format=human` and no `--format` at all were the same value,
/// so "the default happens to be human" and "the user asked for human" could
/// not be told apart — and this sat next to `ErrorFormat`, which already
/// spelled the same choice as a `#[default]` variant.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum Format {
    /// Rendered for a terminal.
    #[default]
    Human,
    /// The markdown source, unrendered.
    Markdown,
    /// One JSON object, for a tool or a coding agent.
    Json,
}

/// How diagnostics reach the terminal.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum ErrorFormat {
    /// Source snippet, carets, and the `= ...` block.
    #[default]
    Human,
    /// One JSON object per diagnostic, one per line: stable field names, no
    /// escapes, nothing to parse out of a pretty-printed snippet.
    Json,
}

#[inline]
fn parse_cli_cmd(name: &str) -> Option<buri_kernel::cli_args::CliCmd> {
    use buri_kernel::cli_args::CliCmd;
    match name {
        "init" => Some(CliCmd::Init),
        "build" => Some(CliCmd::Build),
        "test" => Some(CliCmd::Test),
        "run" => Some(CliCmd::Run),
        "format" => Some(CliCmd::Format),
        "lint" => Some(CliCmd::Lint),
        "verify" => Some(CliCmd::Verify),
        "gen" => Some(CliCmd::Gen),
        "query" => Some(CliCmd::Query),
        "docs" | "doc" => Some(CliCmd::Docs),
        "add" => Some(CliCmd::Add),
        "lsp" => Some(CliCmd::Lsp),
        "clean" => Some(CliCmd::Clean),
        "version" => Some(CliCmd::Version),
        _ => None,
    }
}

pub fn parse(argv: &[String]) -> Result<Args, String> {
    let mut it = argv.iter().peekable();
    let Some(command) = it.next().cloned() else {
        return Err(String::new());
    };
    let mut targets = Vec::new();
    let mut passthrough = Vec::new();
    let mut flags = Flags::default();
    let mut after_dashdash = false;
    // Which of `--release` / `--debug` was written, so that naming both is
    // still refused. It lives here rather than on `Flags` because "both" is a
    // property of the argument list, not a state a build can be in.
    let mut mode_named: Option<buri_kernel::cli_args::BuildMode> = None;
    // `help` is not in the table — it prints the table — so flag checking is
    // skipped for it rather than special-cased inside the loop.
    let known_command = crate::commands::find(&command).is_some();

    for argument in it {
        if after_dashdash {
            passthrough.push(argument.clone());
            continue;
        }
        if argument == "--" {
            #[expect(
                clippy::single_match,
                reason = "match avoids branch-coverage counters on passthrough command validation"
            )]
            match parse_cli_cmd(&command).map(buri_kernel::cli_args::allows_passthrough_args) {
                Some(false) => {
                    return Err(format!(
                        "`buri {command}` does not take `--`; `buri run` and `buri test` do"
                    ));
                }
                _ => {}
            }
            after_dashdash = true;
            continue;
        }
        if let Some(rest) = argument.strip_prefix("--") {
            let (name, value) = match rest.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (rest, None),
            };
            if name == "help" {
                return Err(String::new());
            }
            let Some(flag) = crate::commands::flag(name) else {
                return Err(unknown_flag(name));
            };
            // A flag that exists but belongs to another command is a different
            // mistake from one that does not exist, and saying which commands
            // do take it is the fix.
            if known_command && !crate::commands::accepts(&command, name) {
                let takers = crate::commands::commands_taking(name);
                return Err(format!(
                    "`buri {command}` does not take `--{name}`; {}",
                    match takers.as_slice() {
                        [] => "no command does".to_string(),
                        [only] => format!("`buri {only}` does"),
                        _ => format!("`buri {}` do", takers.join("`, `buri ")),
                    }
                ));
            }
            if matches!(flag.value, crate::commands::Value::Required(_)) && value.is_none() {
                return Err(format!("`--{name}` needs a value, as in `--{name}=...`"));
            }
            if matches!(flag.value, crate::commands::Value::None) && value.is_some() {
                return Err(format!("`--{name}` takes no value"));
            }
            match name {
                "release" => {
                    mode_named = Some(
                        buri_kernel::cli_args::validate_build_mode(
                            mode_named,
                            buri_kernel::cli_args::BuildMode::Release,
                        )
                        .map_err(|_| "`--release` and `--debug` are exclusive".to_string())?,
                    );
                }
                "debug" => {
                    mode_named = Some(
                        buri_kernel::cli_args::validate_build_mode(
                            mode_named,
                            buri_kernel::cli_args::BuildMode::Debug,
                        )
                        .map_err(|_| "`--release` and `--debug` are exclusive".to_string())?,
                    );
                }
                _ => {}
            }
            (flag.set)(&mut flags, value.as_deref())?;
            continue;
        }
        targets.push(argument.clone());
    }

    if flags.watch {
        refuse_watch(&command, &flags)?;
    }
    Ok(Args {
        command,
        targets,
        flags,
        passthrough,
    })
}

/// The two things `--watch` will not be combined with.
///
/// Both at parsing rather than in `command_test`, because neither is a question
/// about a repository: each is a way of asking for a loop that would not be the
/// mode it is named after.
///
/// The order is deliberate. A flag combination is a mistake in the command
/// line, and it is the one a person can fix by reading; the terminal check is
/// about where the command is running and comes last, so that
/// `buri test --watch --force` in a pipe says which flag is wrong rather than
/// which pipe it is in.
///
/// The terminal check is `buri test`'s alone, and the command name is here to
/// say so. It asks whether anybody is watching a loop that would otherwise
/// re-run for ever — and `buri run` on a page does not answer that question,
/// because it blocks with or without the flag: it is a server, and a server in
/// a pipe is still a server. Applying the check there would refuse the one
/// invocation `cli/tests/build/serving.rs` needs and would refuse nothing a
/// person could have meant differently.
fn refuse_watch(command: &str, flags: &Flags) -> Result<(), String> {
    use buri_kernel::cli_args::WatchRefusal;
    use std::io::IsTerminal as _;
    match buri_kernel::cli_args::validate_watch_mode(
        flags.watch,
        command == "run",
        flags.coverage,
        flags.mutations.is_some(),
        flags.force,
        !std::io::stdout().is_terminal(),
    ) {
        Ok(()) => Ok(()),
        Err(WatchRefusal::ExclusiveWithCoverage) => Err(
            "`--watch` and `--coverage` are exclusive: the coverage report comes after the last \
             suite, and a watch loop has no last suite"
                .into(),
        ),
        Err(WatchRefusal::ExclusiveWithMutations) => Err(
            "`--watch` and `--mutations` are exclusive: mutation testing runs a finite manifest \
             and reports a summary"
                .into(),
        ),
        Err(WatchRefusal::ExclusiveWithForce) => Err(
            "`--watch` and `--force` are exclusive: `--force` turns every cache hit into a run, \
             so every save would re-run every suite in the selection — and the cache is the whole \
             of what makes a watch loop cheap"
                .into(),
        ),
        Err(WatchRefusal::NeedsTerminal) => Err(
            "`--watch` needs a terminal: a watch loop with nothing watching it is a hung job, \
             which in CI is a build that never finishes — run `buri test` instead, which is the \
             same selection run once"
                .into(),
        ),
    }
}

/// An unknown flag, with the nearest real one when there is a plausible
/// candidate — the same treatment an unknown identifier gets.
fn unknown_flag(name: &str) -> String {
    let known: Vec<&str> = crate::commands::FLAGS.iter().map(|f| f.name).collect();
    match crate::build::buildfile::nearest(name, &known) {
        Some(near) => format!("unknown flag `--{name}`; did you mean `--{near}`?"),
        None => format!("unknown flag `--{name}`"),
    }
}

/// Writes to standard output, ending the process quietly if the reader has
/// gone ([`reader_gone`]).
#[expect(
    clippy::print_stderr,
    reason = "a failed write to stdout is the one thing that cannot be reported on stdout"
)]
pub fn out(text: &str) {
    use std::io::Write;
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    match lock.write_all(text.as_bytes()).and_then(|()| lock.flush()) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => reader_gone(),
        Err(e) => {
            eprintln!("error: cannot write to stdout: {e}");
            std::process::exit(2);
        }
    }
}

/// Ends the process the way a Unix tool ends when its reader goes away, as in
/// `buri test //... | head -1`: by `SIGPIPE`, saying nothing.
///
/// Rust ignores `SIGPIPE`, so a write to a closed pipe fails instead and
/// `println!` panics. The default can't be put back for the whole run, because
/// `buri` writes to its children's stdin, and a child that exits unread must
/// not kill it. So `SIGPIPE` is raised here, once stdout is known to be gone.
/// The shell reads 141, and `set -o pipefail` sees a command that didn't
/// finish, which is the truth.
pub fn reader_gone() -> ! {
    // Declared rather than depended on, as in `commands::run`.
    unsafe extern "C" {
        fn signal(sig: i32, handler: usize) -> usize;
        fn raise(sig: i32) -> i32;
    }
    const SIGPIPE: i32 = 13;
    const SIG_DFL: usize = 0;
    // SAFETY: both take integers and touch nothing of ours.
    unsafe {
        signal(SIGPIPE, SIG_DFL);
        raise(SIGPIPE);
    }
    // Reached only if the signal is blocked: the status a shell would show.
    std::process::exit(141)
}

/// Ends the process if a panic message is a failed `print!`, the way [`out`]
/// does: [`reader_gone`] when the reader has gone, an error otherwise.
///
/// Every `print!` in the toolchain, on any thread, panics with it, and `main`'s
/// panic hook asks this. The wording is the standard library's; the build
/// suite's `closed_stdout` fails if it ever changes.
#[expect(
    clippy::print_stderr,
    reason = "a failed write to stdout is the one thing that cannot be reported on stdout"
)]
pub fn failed_print(message: &str) {
    let Some(why) = message.strip_prefix("failed printing to stdout: ") else {
        return;
    };
    if why.ends_with("(os error 32)") {
        reader_gone();
    }
    eprintln!("error: cannot write to stdout: {why}");
    std::process::exit(2);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn release_and_debug_are_mutually_exclusive() {
        assert!(parse(&argv(&["build", "--release", "--debug"])).is_err());
        assert!(parse(&argv(&["build", "--debug", "--release"])).is_err());
        assert_eq!(
            parse(&argv(&["build", "--release", "--release"]))
                .unwrap()
                .flags
                .mode,
            BuildMode::Release
        );
        assert_eq!(
            parse(&argv(&["build", "--debug", "--debug"]))
                .unwrap()
                .flags
                .mode,
            BuildMode::Debug
        );
    }

    #[test]
    fn passthrough_only_accepted_by_run_and_test() {
        assert_eq!(
            parse(&argv(&["run", "//app", "--", "--flag"]))
                .unwrap()
                .passthrough,
            vec!["--flag"]
        );
        assert_eq!(
            parse(&argv(&["test", "//...", "--", "arg"]))
                .unwrap()
                .passthrough,
            vec!["arg"]
        );
        assert!(parse(&argv(&["build", "//...", "--", "arg"])).is_err());
        assert!(parse(&argv(&["lint", "//...", "--", "arg"])).is_err());
    }

    #[test]
    fn jobs_must_be_positive() {
        assert!(parse(&argv(&["test", "--jobs=0"])).is_err());
        assert_eq!(
            parse(&argv(&["test", "--jobs=4"])).unwrap().flags.jobs,
            Some(4)
        );
    }

    #[test]
    fn watch_conflicts_report_before_tty() {
        let err = parse(&argv(&["test", "--watch", "--coverage"]))
            .err()
            .unwrap();
        assert!(err.contains("--coverage"));
        let err = parse(&argv(&["test", "--watch", "--force"])).err().unwrap();
        assert!(err.contains("--force"));
    }
}
