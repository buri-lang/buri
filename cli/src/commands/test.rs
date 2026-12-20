//! `buri test`.
//!
//! Tests are ordinary build actions. Because there is no mutable global state,
//! no ambient I/O, and no observable ordering, the runner is free to shard
//! across processes and to run a suite's tests in any order. Nothing about a
//! suite's result may depend on that freedom, so the runner does not offer a
//! knob to turn it off — there is no `--shuffle`, and a suite that would need
//! one is a suite with a dependency it has not admitted to
//! (TESTING.md, "Running").
//!
//! `test` is the only action that leaves this process, so it is the only one
//! whose spawn has to be made deterministic: `build/spawn.rs` gives it an
//! explicit environment and a clock frozen at `1970-01-01T00:00:00Z`. That is
//! about determinism rather than confinement — what keeps a suite from reaching
//! the machine is that a test source is never handed a host: only an entry is,
//! and only a `platform.buri` may import `platform/host`. Its capabilities are
//! fakes this runner injects.
#![allow(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "a failure, a diff, and the summary line are this command's output; \
              every diagnostic about the code still leaves through `Session::emit`"
)]
#![allow(
    clippy::arithmetic_side_effects,
    reason = "the arithmetic here counts cases the runner already produced, walks \
              offsets inside a string that bounds them, and juggles two line \
              vectors against a common prefix computed from both — all bounded by \
              a result that already exists in memory"
)]

use crate::build::actions;
use crate::build::buildfile::Platform;
use crate::build::session::{self, Session};
use crate::build::workspace::TargetId;
use crate::commands::arguments;
use crate::commands::test_times;
use crate::commands::watch;
use crate::compiler::backend::js::javascript;
use crate::compiler::middle::monomorphize;
use crate::compiler::modules::Unit;
use crate::compiler::semantics::layered::Dense;
use crate::compiler::semantics::types::FuncIdx;
use crate::diagnostics::{Diagnostic, Diagnostics, FileId, SourceMap, Span};
use crate::json::Value;
use crate::progress::{self, Kind};
use std::io::Write;
use std::time::{Duration, Instant};

/// The JavaScript runtime `buri run` and the test runner execute artifacts
/// with. `bun` unless `BURI_JS` says otherwise.
pub fn js_runtime() -> String {
    std::env::var("BURI_JS").unwrap_or_else(|_| "bun".to_string())
}

/// Whether a result was produced by this run or served from the cache.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Provenance {
    Ran,
    Cache,
}

/// The two sides of a failed comparison.
///
/// One value rather than two `Option`s: with two, `actual: Some` and
/// `expected: None` is representable, and a half diff is one there is nothing
/// to compare against.
struct Diff {
    actual: String,
    expected: String,
}

/// What one test did.
///
/// A message and a diff belong to a failure and to nothing else, so they live
/// inside the failing variant. A passing test carrying a diff is no longer a
/// value anything can build.
///
/// `order` is the same argument a third time: the sentence naming the order the
/// tasks completed in, and the seed that replays it, is something only a failure
/// has. A block that scheduled nothing — which is almost every block — has
/// `None`, and a passing one has nowhere to put it.
enum Verdict {
    Passed,
    Failed {
        message: String,
        diff: Option<Diff>,
        order: Option<String>,
    },
}

struct Case {
    provenance: Provenance,
    name: String,
    module: String,
    /// `None` until [`locate`] places it, and for a verdict served from the
    /// cache, which only ever passed.
    location: Option<String>,
    /// Where the assertion that failed was written, as the runtime reported
    /// it ([`site_location`]). [`locate`] prefers it to the test's own line.
    site: Option<String>,
    verdict: Verdict,
    /// How long the test took, in nanoseconds, as the runner timed it inside
    /// its process. `None` in a record cached before tests were timed.
    ns: Option<u64>,
}

/// The tests a `--filter` left out, by name and module, in block order.
type Skipped = Vec<(String, String)>;

/// What one suite produced: the cases that ran, and the ones a `--filter` left
/// out. A skipped test is reported rather than silently absent, so a filter
/// that matches nothing looks different from a suite that holds nothing.
#[derive(Default)]
struct Outcome {
    cases: Vec<Case>,
    skipped: Skipped,
    /// `None` when no step built it this run, or a cached record doesn't say.
    build: Option<Build>,
}

/// How long a suite's build took, as `--verbose` tells it.
///
/// Only the steps that served this suite alone are its own. A step that served
/// several, such as loading the sources or one binary linked for a batch, is
/// added to the pass's `shared build` line instead, so nothing is counted twice.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Build {
    /// Its own steps took this many nanoseconds.
    Own(u64),
    /// Every step that built it served other suites too.
    Shared,
}

/// A step that served `suites` suites and took `ns`: the suite's own when it
/// is the only one, and otherwise told to [`drive`] as shared.
fn settle(suites: usize, ns: u64, tell: &Tell) -> Build {
    if suites == 1 {
        Build::Own(ns)
    } else {
        tell.tell(Done::Shared { ns });
        Build::Shared
    }
}

/// Nanoseconds since `began`.
fn since(began: Instant) -> u64 {
    u64::try_from(began.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

/// Adds a shared step's `ns` to the pass's `shared build` line.
fn add_shared(total: &mut Option<u64>, ns: u64) {
    *total = Some(total.unwrap_or(0).saturating_add(ns));
}

/// The verdict record's first line, saying how the suite was built.
fn build_line(build: Option<Build>) -> String {
    match build {
        Some(Build::Own(ns)) => format!("{{\"build\":{ns}}}\n"),
        Some(Build::Shared) => "{\"build\":\"shared\"}\n".to_string(),
        None => String::new(),
    }
}

/// The inverse of [`build_line`]. `None` for a record written before builds
/// were timed, which starts with its array.
fn build_of(record: &str) -> Option<Build> {
    let first = record
        .lines()
        .next()?
        .strip_prefix("{\"build\":")?
        .strip_suffix('}')?;
    if first == "\"shared\"" {
        return Some(Build::Shared);
    }
    first.parse().ok().map(Build::Own)
}

/// Where a run's platform came from.
///
/// Not a fallback rule any more — nothing gives way — but the two are still
/// different questions, and two sentences answer them. A platform the suite
/// wrote down, or the command line named, is a *request*, and a request this
/// toolchain cannot serve is refused in the words that name the request: drop
/// it from `test.platforms`. A platform nobody asked for is the *default*, and
/// a default this toolchain cannot serve is refused in the words that name the
/// toolchain: here is what a native run needs, and here is how to ask for
/// JavaScript instead.
///
/// **Neither of them re-routes a suite.** Running a suite on a backend nobody
/// chose is how a named gap becomes a wrong answer: the suite passes, and what
/// it proves is that the other backend agrees with itself.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Chosen {
    /// `test { platforms: [...] }`, or `--output=`.
    Asked,
    /// Nobody said, so the host's own platform did.
    Default,
}

/// Where a pass's own output goes.
///
/// Without `--watch` a failure is printed the moment it is known, interleaved
/// with whatever `--explain` is streaming, which is what `buri test` has always
/// done and what the recorded cases hold it to. Under `--watch` the same text
/// is held instead, because the loop cannot know whether a pass is worth a run
/// separator until the pass has finished: a pass served entirely from the cache
/// prints nothing at all.
enum Out {
    Direct,
    Held(String),
}

impl Out {
    fn line(&mut self, text: &str) {
        match self {
            Out::Direct => println!("{text}"),
            Out::Held(buffer) => {
                buffer.push_str(text);
                buffer.push('\n');
            }
        }
    }

    fn blank(&mut self) {
        self.line("");
    }

    fn take(self) -> String {
        match self {
            Out::Direct => String::new(),
            Out::Held(buffer) => buffer,
        }
    }
}

pub fn command_test(args: &arguments::Args) -> i32 {
    let args = &arguments::Args {
        command: args.command.clone(),
        targets: args.targets.clone(),
        flags: arguments::Flags {
            force: false,
            rerun: args.flags.force,
            ..args.flags.clone()
        },
        passthrough: args.passthrough.clone(),
    };
    // A selector naming no platform is the thing you asked *with* being wrong,
    // and it is refused here rather than per suite: a run that silently used
    // the default because the selector matched nothing would report a pass for
    // a backend nobody chose. `buri build` refuses the same mistake in the same
    // shape, against the outputs a target declares; here the set is closed, so
    // the fix can name all of it.
    if args.flags.output.is_some() && selected_platform(&args.flags).is_none() {
        let selector = args.flags.output.as_deref().unwrap_or_default();
        eprintln!("error: no backend matches `--output={selector}`");
        eprintln!("  = a suite runs on one of: native, js");
        eprintln!("  = fix: name one of them, as in `--output=js`");
        return 2;
    }
    if !args.flags.watch {
        return one_pass(args, Asked::Once, None).code;
    }
    // The three combinations `--watch` refuses were refused at parsing, so by
    // here a watch loop is a loop: a pass, the declared set that pass computed,
    // and a sweep of it. The repository is opened once for the whole loop and
    // kept: `build::sources` re-reads and re-parses the files whose bytes
    // moved and nothing else, so a pass after a one-file edit is a pass that
    // parses one file.
    let root = std::env::current_dir()
        .ok()
        .and_then(|cwd| crate::build::workspace::find_root(&cwd))
        .unwrap_or_default();
    let mut sources = crate::build::sources::Sources::at(&root, args.flags.clone());
    watch::Watch::on(root, args.flags.explain)
        .drive(|_| one_pass(args, Asked::Watching, Some(&mut sources)))
}

/// One named test, run for the language server's `buri.runTest` lens.
///
/// The exit code and everything the pass printed, rather than a printed pass:
/// stdout carries protocol in that process, so a run whose output went there
/// would corrupt the stream. `--filter` is `contains`, which is what it means
/// at the terminal too — a name that is a substring of another test's runs both.
///
/// The root is named rather than found, because an editor may hold two
/// repositories open and the process's directory says nothing about which one a
/// request is about.
pub fn run_one(root: &std::path::Path, label: &str, name: &str) -> (i32, String) {
    let args = arguments::Args {
        command: "test".to_string(),
        targets: vec![label.to_string()],
        flags: arguments::Flags {
            filter: Some(name.to_string()),
            // The transcript is going into a JSON message; escape codes in one
            // are noise a client has to strip.
            color: Some(false),
            ..arguments::Flags::default()
        },
        passthrough: Vec::new(),
    };
    crate::build::actions::begin_round();
    let pass = one_pass(&args, Asked::Served { root }, None);
    (pass.code, pass.output)
}

/// Who asked for a pass, which decides where its output goes, where its
/// repository is, and whether the declared input set is collected.
#[derive(Clone, Copy)]
enum Asked<'a> {
    /// `buri test` at a terminal: printed as it happens, in the repository the
    /// process is standing in.
    Once,
    /// `buri test --watch`: held for the loop to place, because the loop cannot
    /// know whether a pass is worth a run separator until it has finished — and
    /// the input set is collected from the session that just ran, which is what
    /// makes the watch set and the keys one enumeration rather than two kept in
    /// step.
    Watching,
    /// The language server: one repository named by the caller, and the output
    /// held because it is going into a protocol message.
    Served { root: &'a std::path::Path },
}

/// One `buri test` invocation, whole.
///
/// `sources` is the repository kept across the passes of a watch loop; without
/// one the repository is opened for this pass alone.
fn one_pass(
    args: &arguments::Args,
    asked: Asked,
    sources: Option<&mut crate::build::sources::Sources>,
) -> watch::Pass {
    let watching = matches!(asked, Asked::Watching);
    let mut out = if matches!(asked, Asked::Once) {
        Out::Direct
    } else {
        Out::Held(String::new())
    };
    let mut sources = sources;
    // A repository kept across passes has run every generator. One opened for
    // this pass alone runs only the generators its suites read, once they are
    // resolved below.
    let prepared = sources.is_some();
    let opened = match sources.as_deref_mut() {
        Some(sources) => {
            sources.begin_round();
            sources
                .session(&crate::build::sources::Overlay::new())
                .map(|session| (session, sources.listing()))
        }
        None => match asked {
            Asked::Served { root } => session::open_graph_listed(root, &args.flags),
            Asked::Once | Asked::Watching => session::root_of_cwd()
                .and_then(|root| session::open_graph_listed(&root, &args.flags)),
        },
    };
    let (mut session, listing) = match opened {
        Ok(opened) => opened,
        Err(msg) => {
            eprintln!("error: {msg}");
            return watch::Pass {
                code: 2,
                inputs: watch::Watched::default(),
                output: out.take(),
                quiet: false,
            };
        }
    };
    // A graph with errors in it is still a graph: `Workspace::load` keeps every
    // package it found, whether or not its build file parsed. So the declared
    // set is collected before the refusal rather than after it — under `--watch`
    // an unparseable `BUILD.buri` shows its diagnostics and the loop carries on
    // watching, with the file that broke it in the set. An error state is a
    // state, not an exit.
    let broken = session.report();
    if broken && !watching {
        return watch::Pass {
            code: 1,
            inputs: watch::Watched::default(),
            output: out.take(),
            quiet: false,
        };
    }
    let targets = match session.resolve_targets(&args.targets) {
        Ok(t) => t,
        Err(msg) => {
            eprintln!("error: {msg}");
            // Nothing to watch and nothing to run: a selection that names no
            // target is a mistake in the invocation, which no edit will fix.
            return watch::Pass {
                code: 2,
                inputs: watch::Watched::default(),
                output: out.take(),
                quiet: false,
            };
        }
    };
    let inputs = if watching {
        watch::inputs(&session, &targets)
    } else {
        watch::Watched::default()
    };
    if broken {
        return watch::Pass {
            code: 1,
            inputs,
            output: out.take(),
            quiet: false,
        };
    }
    // A graph that does not describe the code tests nothing: a file no rule
    // lists, a dependency named twice, a cycle.
    // `check_during_build` opens the lint records first: their listing of the
    // repository holds the files each package's graph errors read.
    let lints = session.workspace.repo.lint.check_during_build;
    let mut store = lints
        .then(|| crate::commands::lint_cache::Store::open(&session.root, &args.flags, listing));
    let listing = store
        .as_mut()
        .map(crate::commands::lint_cache::Store::listing);
    let graph = crate::commands::lint::graph_errors(&session, &targets, listing.as_deref());
    if session.print(&graph) {
        return watch::Pass {
            code: 1,
            inputs,
            output: out.take(),
            quiet: false,
        };
    }
    // A watch loop prints each pass whole, and `--explain` writes from every
    // thread, so neither has a block under its output.
    let reporter = (matches!(asked, Asked::Once) && !args.flags.explain).then(|| {
        let color = args
            .flags
            .color
            .unwrap_or_else(|| std::env::var("NO_COLOR").is_err());
        progress::start(color, true)
    });
    if !prepared {
        crate::build::generators::prepare_for(&mut session, &args.flags, &targets);
    }

    let mut coverage = None;
    if args.flags.coverage {
        let begun = crate::build::coverage::begin(&session.root, args.flags.mcdc);
        if let Err(msg) = &begun {
            let _above = progress::hold();
            eprintln!("error: {msg}");
            return watch::Pass {
                code: 2,
                inputs,
                output: out.take(),
                quiet: false,
            };
        }
        coverage = begun.ok();
    }
    let started = Instant::now();
    warm_linker(args);
    let linting = store.and_then(|store| {
        crate::commands::lint::Linting::before_build(&mut session, &targets, store)
    });
    let lint_units = linting
        .as_ref()
        .map(|l| l.units(&targets))
        .unwrap_or_default();
    let mut pre = Prepass {
        lints,
        analyses: Vec::new(),
        promised: Vec::new(),
        linting,
        lint_units,
        checks: None,
    };
    // Every suite's cache lookup first: on an unedited repository that is the
    // whole pass. The keys read and hash every suite's sources, so they are
    // taken side by side before the lookups.
    let with_tests: Vec<(TargetId, Suite)> = targets
        .iter()
        .filter_map(|&t| tested(&session, t).map(|suite| (t, suite)))
        .collect();
    let keys = verdict_keys(&session, &with_tests, &args.flags);
    let mut slots = Slots::default();
    let mut plans: Vec<Plan> = Vec::new();
    let mut linkers = actions::Linkers::default();
    for ((target, suite), keys) in with_tests.iter().zip(&keys) {
        plans.push(plan(
            &mut session,
            *target,
            suite,
            args,
            keys,
            &mut linkers,
            &mut slots,
        ));
    }
    let suites = plans.len();
    let shared = Shared {
        root: session.root.clone(),
        flags: args.flags.clone(),
        sharing: sharing(&slots),
        painting: std::sync::Mutex::new(Vec::new()),
        workspace: std::sync::Arc::clone(&session.workspace),
        coverage,
        times: test_times::Times::load(&session.root),
        taken: Taken::new(),
    };
    let width = if slots.iter().all(|s| s.answer.is_some()) {
        1
    } else {
        jobs_of(&args.flags)
    };
    progress::suites(
        slots.iter().count(),
        slots.iter().filter(|s| s.answer.is_some()).count(),
    );
    let tally = crate::parallel::pool(
        width,
        memory_budget(),
        |job, held, queue, tell| work(job, held, queue, tell, &shared),
        |queue, done| {
            drive(
                &mut session,
                args,
                &mut pre,
                &plans,
                &mut slots,
                queue,
                done,
                &mut out,
            )
        },
    )
    .unwrap_or_else(|| {
        eprintln!("error: no test could run: the machine has no thread to run one on");
        Tally {
            hard_error: true,
            ..Tally::default()
        }
    });
    let Tally {
        passed,
        failed,
        skipped,
        cached,
        uncompiled,
        unrun,
        printed,
        mut hard_error,
        listed,
        held,
        shared_build,
        times,
        ..
    } = tally;
    // Every suite has its answer: what's left prints with no block under it.
    drop(reporter);
    shared.times.save(&shared.root, times);

    // `check_during_build`: the catalogue runs over a test pass too, but only
    // one nothing already stopped — a suite that could not be built has an
    // answer, and it is not a lint finding.
    if !hard_error && session.workspace.repo.lint.check_during_build {
        let analyses = std::mem::take(&mut pre.analyses);
        let findings = match pre.linting.take() {
            Some(linting) => {
                let checks = pre.checks.take_if(|c| c.linted);
                let shared = checks.map(|c| {
                    let held = std::sync::Arc::clone(&c.shared.analysis);
                    let_go(&asked, (held, c.tables, c.imports, c.fronts));
                    c.shared
                });
                linting.finish(&mut session, &targets, analyses, shared).0
            }
            None => crate::commands::lint::findings_reusing(
                &mut session,
                &targets,
                &args.flags,
                analyses,
            ),
        };
        hard_error |= session.print(&findings);
        // The same line `buri lint` prints: a rule this repository turned off
        // is absent from the report, and an absence nothing explains reads as
        // a check that passed.
        if let Some(note) = crate::commands::lint::rules_note(&session) {
            out.line(&note);
        }
    }
    let_go(
        &asked,
        (std::mem::take(&mut pre.analyses), pre.checks.take()),
    );
    // Everything this pass read and parsed, kept for the next one. After the
    // compiling and before either exit below, which are the two the loop can
    // reach once a suite has been built.
    if let Some(sources) = sources {
        sources.keep(&session);
    }

    let elapsed = started.elapsed().as_secs_f64();
    if suites == 0 {
        out.line("no test suites");
        // Nothing ran, so the only thing that can have failed is the catalogue.
        let code = i32::from(hard_error);
        return watch::Pass {
            code,
            inputs,
            output: out.take(),
            quiet: false,
        };
    }
    let note = if cached > 0 {
        format!(", {cached} cached")
    } else {
        String::new()
    };
    // Elided at zero, the way the cached note is: a clean run says nothing
    // about a suite that did not fail to compile.
    let uncompiled_note = if uncompiled > 0 {
        format!(", {uncompiled} failed to compile")
    } else {
        String::new()
    };
    let unrun_note = if unrun > 0 {
        format!(", {unrun} failed to run")
    } else {
        String::new()
    };
    // `--verbose` lists every suite first and the failures after it.
    if listed {
        if let Some(ns) = shared_build {
            out.line(&format!("shared build  {}", duration(ns)));
        }
        out.blank();
    }
    if !held.is_empty() {
        held.lines().for_each(|line| out.line(line));
    }
    if printed {
        out.blank();
    }
    // Why debug suites linked runners where they'd load into the test host
    // (`build/test_host.rs`): the one way they differ, for someone asking.
    if args.flags.verbose || args.flags.explain {
        crate::build::fell_back::said()
            .iter()
            .for_each(|said| out.line(said));
    }
    // The diagnostics went to stderr and this line goes to stdout. Flushing
    // here is what fixes their order when both descriptors are one terminal.
    let _ = std::io::stderr().flush();
    out.line(&format!(
        "{passed} passed, {failed} failed, {skipped} skipped{uncompiled_note}{unrun_note} ({elapsed:.1}s{note})"
    ));
    if let Some(run) = shared.coverage {
        run.report(&session.root, &mut |line| out.line(line));
    }
    // Silent only when there was nothing to do: every case came out of the
    // cache, none failed, and nothing was asked for by name. `--explain` is
    // never silent — a transcript of what the cache did is exactly what
    // somebody running it wants to read.
    // Only a failure prints between the lines, so `failed == 0` is also
    // nothing printed.
    let quiet = !args.flags.explain && !hard_error && failed == 0 && passed > 0 && cached == passed;
    // A filter that keeps no test ran nothing, which is no pass.
    let unmatched = args
        .flags
        .filter
        .as_deref()
        .filter(|_| passed + failed == 0 && uncompiled == 0 && unrun == 0);
    if let Some(filter) = unmatched {
        eprintln!("error: no test name contains `{filter}`, so nothing ran");
    }
    let code = if hard_error || failed > 0 || unmatched.is_some() {
        1
    } else {
        0
    };
    if matches!(asked, Asked::Once) {
        crate::parallel::leave(session);
    }
    watch::Pass {
        code,
        inputs,
        output: out.take(),
        quiet,
    }
}

/// Lets go of what a pass compiled: not freed at all where the process ends
/// with the pass, and otherwise freed off this thread, since a second or two
/// of `free` on a large repository comes after the answer exists.
fn let_go<T: Send + 'static>(asked: &Asked, value: T) {
    match asked {
        Asked::Once => crate::parallel::leave(value),
        Asked::Watching | Asked::Served { .. } => crate::parallel::discard(value),
    }
}

/// Whether a run's verdicts may be written to the cache.
///
/// Only a clean run is worth remembering: a failure is what you are trying to
/// fix, and re-running it should re-run it. `--filter` is outside the cache in
/// both directions, because the verdicts of a subset are not the suite's. An
/// empty run would be remembered as "everything passed" for a suite that never
/// ran, so it never gets here: a suite with no tests is answered before it is
/// run, and an unfiltered run answers for each of its tests.
fn may_cache(cases: &[Case], flags: &arguments::Flags) -> bool {
    if flags.filter.is_some() {
        return false;
    }
    crate::diagnostics::invariant(
        !cases.is_empty(),
        "a suite with no tests is answered before it runs",
    );
    cases.iter().all(|c| matches!(c.verdict, Verdict::Passed))
}

/// A target's `test` block, shared by every run of its suite.
type Suite = std::sync::Arc<crate::build::buildfile::TestSuite>;

/// `target`'s suite, when its `test` block names a source.
fn tested(session: &Session, target: TargetId) -> Option<Suite> {
    session
        .workspace
        .package(target.package)
        .test_suite(target.kind)
        .filter(|t| !t.sources.is_empty())
        .map(|t| std::sync::Arc::new(t.clone()))
}

// ---------------------------------------------------------------------------
// Scheduling
// ---------------------------------------------------------------------------
//
// A pass has four stages, and only the first two share the session:
//
// - **Plan** ([`plan`]): every suite's policy check, platforms, key and cache
//   lookup, in target order.
// - **Loading** ([`drive`]): this thread loads what the cache did not answer,
//   a batch at a time and then a suite at a time, and queues each for the
//   pool. Loading reads files and mints their ids in the session's source map,
//   so it stays on the thread that owns the map, and the ids come out in the
//   same order every run.
// - **Front ends** ([`front`], [`batch_job`]): the pool's workers type-check
//   and monomorphize, side by side.
// - **Back ends**: the same worker goes on to lower, generate and link, then
//   runs the binary. A batch's binary runs each member in a process of its
//   own, so its suites run side by side too. Those runs queue behind every
//   build, so every binary is linked as early as it can be.
//
// A front end and its back end are one heavy job, queued with the memory its
// size says it will hold ([`build_bytes`]), and the jobs holding a whole program
// at once stay within [`memory_budget`] (`parallel::Queue`).
//
// The report never depends on which worker finished first. Each run fills its
// own [`Slot`], `--explain` lines included, and a suite is printed only once
// every suite before it has been.

/// A spawned runner's pipes: what it is sent, a thread collecting what it
/// prints to standard error, and what it prints to standard output.
///
/// The error stream is read on a thread of its own, so a process that fills
/// the pipe never waits on the caller.
fn pipes(
    streams: crate::build::launcher::Streams,
) -> (
    Option<std::io::PipeWriter>,
    std::thread::JoinHandle<String>,
    std::io::PipeReader,
) {
    use std::io::Read as _;
    let mut errors = streams.stderr;
    let reading_err = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = errors.read_to_string(&mut text);
        text
    });
    (streams.stdin, reading_err, streams.stdout)
}

/// A slot of this pass. Only the pass's [`Slots`] mints one, so every lookup
/// finds its slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct SlotId(usize);

impl crate::compiler::semantics::layered::DenseId for SlotId {
    fn from_index(i: usize, _: crate::compiler::semantics::layered::Mint) -> Self {
        SlotId(i)
    }

    fn to_index(self) -> usize {
        self.0
    }
}

/// Every slot of one pass, by its id.
type Slots = Dense<SlotId, Slot>;

/// One run of one suite on one platform: what the report is written in.
struct Slot {
    target: TargetId,
    suite: Suite,
    platform: Platform,
    chosen: Chosen,
    key: crate::build::cache::ActionKey,
    /// Where this run's build is recorded ([`actions::test_build_key`]), for a
    /// suite the verdict cache did not answer.
    build: Option<crate::build::cache::ActionKey>,
    /// The binary or bundle the last run built for this suite, when the record
    /// had one and it is to be run again rather than built ([`rerun`]).
    served: Option<Again>,
    /// This run's `--explain` lines, printed when the suite is reported.
    explain: String,
    /// Lines for standard error, such as a heap check's receipt.
    notes: String,
    answer: Option<Result<Outcome, Diagnostics>>,
    /// Handed to the pool, so nothing else should start it.
    queued: bool,
    /// The first member of a batch whose link has not reported yet. Its
    /// `--explain` lines belong in front of the suite's.
    awaiting_build: bool,
}

/// One suite: what refused it before anything ran, and its runs.
struct Plan {
    target: TargetId,
    refused: Diagnostics,
    slots: Vec<SlotId>,
}

/// The platforms a suite runs on, and whether anyone asked for each.
fn runs_of(
    session: &Session,
    target: TargetId,
    suite: &Suite,
    flags: &arguments::Flags,
) -> Vec<(Platform, Chosen)> {
    let declared: Vec<Platform> = session.workspace.suite_platforms(target, suite);
    if !declared.is_empty() {
        declared.into_iter().map(|p| (p, Chosen::Asked)).collect()
    } else if let Some(p) = selected_platform(flags) {
        // `--output` names the platform for the suites that have not named
        // one, and does not overrule a suite that has.
        vec![(p, Chosen::Asked)]
    } else {
        vec![(
            crate::compiler::driver::host_native_platform(),
            Chosen::Default,
        )]
    }
}

/// [`actions::test_key`] for each run of each suite, in `suites`' order.
///
/// Each key reads and hashes its own suite's test sources, and nothing one
/// key computes is another's input, so they are taken on all cores. A run
/// [`plan`] refuses has a key nobody reads.
fn verdict_keys(
    session: &Session,
    suites: &[(TargetId, Suite)],
    flags: &arguments::Flags,
) -> Vec<Vec<(Platform, crate::build::cache::ActionKey)>> {
    let platforms: Vec<Vec<Platform>> = suites
        .iter()
        .map(|(t, suite)| {
            runs_of(session, *t, suite, flags)
                .into_iter()
                .map(|(p, _)| p)
                .collect()
        })
        .collect();
    let runs: Vec<(TargetId, &Suite, Platform)> = suites
        .iter()
        .zip(&platforms)
        .flat_map(|((t, suite), ps)| ps.iter().map(move |&p| (*t, suite, p)))
        .collect();
    let targets: Vec<TargetId> = suites.iter().map(|(t, _)| *t).collect();
    actions::prepare_test_keys(session, &targets);
    let keys = crate::parallel::map_items(&runs, |_, &(target, suite, platform)| {
        let output = crate::build::buildfile::Output::for_platform(platform, Span::NONE);
        actions::test_key(session, target, suite, &output, flags)
    });
    // Each suite takes as many keys as it has runs, in order.
    let mut keys = keys.into_iter();
    platforms
        .into_iter()
        .map(|ps| ps.into_iter().zip(keys.by_ref()).collect())
        .collect()
}

/// One suite's policy check, platforms, keys and cache lookups.
///
/// A suite inherits its target's tags and platform restrictions, so a suite for
/// a `server` library is checked as server code without saying anything. A
/// suite that names no platforms runs once, natively, on the host it is checked
/// against; `test { backends: [JS] }` and `--output=js` are the two ways to ask
/// for JavaScript. A platform this toolchain cannot run is refused by name
/// ([`not_ready`]) rather than routed somewhere nobody chose.
///
/// A suite the verdict cache does not answer is looked up a second time, by
/// its build ([`recall`]): the errors that stopped it last time are its answer
/// again, and a binary it linked or a bundle it emitted is run again rather
/// than built. `graph` is
/// [`actions::graph_key`], worked out the first time a suite needs it. `keys`
/// are [`verdict_keys`]' for this suite.
fn plan(
    session: &mut Session,
    target: TargetId,
    suite: &Suite,
    args: &arguments::Args,
    keys: &[(Platform, crate::build::cache::ActionKey)],
    linkers: &mut actions::Linkers,
    slots: &mut Slots,
) -> Plan {
    let mut refused = Diagnostics::new();
    let declared: Vec<Platform> = session.workspace.suite_platforms(target, suite);
    let checked: Vec<Platform> = if declared.is_empty() {
        vec![crate::compiler::driver::host_native_platform()]
    } else {
        declared
    };
    // A platform a suite names must be one the target admits: asking for a JS
    // run of a `[LINUX, MACOS]` library is an error, not a skip
    // (TAGS.md, "Tags and tests").
    for p in &checked {
        let held = session.workspace.suite_output_platform(target, *p);
        let asked = suite.backends.iter().find(|b| match b.value {
            crate::build::buildfile::Backend::Native => p.is_native(),
            crate::build::buildfile::Backend::Js => {
                crate::build::buildfile::Backend::Js.platforms().contains(p)
            }
        });
        match asked {
            Some(backend) => {
                actions::check_suite_policy(session, target, &held, backend, &mut refused);
            }
            None => actions::check_policy(session, target, &held, &mut refused),
        }
    }
    if refused.has_errors() {
        return Plan {
            target,
            refused,
            slots: Vec::new(),
        };
    }
    let runs = runs_of(session, target, suite, &args.flags);
    let mut mine = Vec::new();
    for (platform, chosen) in runs {
        if platform.is_native() && !native_ready(platform, &args.flags) {
            let span = suite.span;
            refused.push(not_ready(platform, &args.flags, chosen, span));
            continue;
        }
        let output = crate::build::buildfile::Output::for_platform(platform, Span::NONE);
        let key = match keys.iter().find(|(p, _)| *p == platform) {
            Some((_, key)) => key.clone(),
            None => actions::test_key(session, target, suite, &output, &args.flags),
        };
        let (cached, mut explain) =
            crate::build::cache::holding_explain(|| served(session, target, platform, &key, args));
        let mut answer = cached.map(Ok);
        if answer.is_none() {
            // A suite the filter leaves no test in is answered unbuilt.
            let filter = args.flags.filter.as_deref();
            answer = filter
                .and_then(|f| left_out(session, target, suite, f))
                .map(|skipped| {
                    Ok(Outcome {
                        cases: Vec::new(),
                        skipped,
                        build: None,
                    })
                });
        }
        let mut build = None;
        let mut linked = None;
        if answer.is_none() {
            let label = session.workspace.label(target);
            let say = |status, action, key: &crate::build::cache::ActionKey| {
                crate::build::cache::holding_explain(|| {
                    crate::build::cache::explain(
                        args.flags.explain,
                        status,
                        action,
                        &label,
                        platform.slug(),
                        key,
                    );
                })
                .1
            };
            explain = say(
                crate::build::cache::Status::Run,
                crate::build::cache::Action::Test,
                &key,
            );
            let at = actions::test_build_key(session, target, suite, &output, &args.flags, linkers);
            // `--coverage` builds again: a recorded build may put its probes
            // on lines an edit has moved.
            let recalled = if args.flags.coverage {
                None
            } else {
                recall(session, &at, &key)
            };
            let status = match recalled {
                Some(_) => crate::build::cache::Status::Cached,
                None => crate::build::cache::Status::Run,
            };
            explain.push_str(&say(status, crate::build::cache::Action::Build, &at));
            match recalled {
                Some(Recalled::Refused(diagnostics)) => answer = Some(Err(diagnostics)),
                Some(Recalled::Nothing { skipped }) => {
                    answer = Some(Ok(Outcome {
                        cases: Vec::new(),
                        skipped,
                        build: None,
                    }));
                }
                Some(Recalled::Linked(l)) => linked = Some(Again::Linked(l)),
                Some(Recalled::Bundled(b)) => linked = Some(Again::Bundled(b)),
                None => {}
            }
            build = Some(at);
        }
        let id = slots.push(Slot {
            target,
            suite: Suite::clone(suite),
            platform,
            chosen,
            key,
            build,
            served: linked,
            explain,
            notes: String::new(),
            answer,
            queued: false,
            awaiting_build: false,
        });
        mine.push(id);
    }
    Plan {
        target,
        refused,
        slots: mine,
    }
}

/// How many builds and runs the pool holds at once: `--jobs`, or one per core.
fn jobs_of(flags: &arguments::Flags) -> usize {
    flags
        .jobs
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |c| c.get()))
        .max(1)
}

/// The bytes the builds in flight may be expected to hold between them: half
/// this machine's memory, leaving the rest to the system, the suites' own
/// processes and the analyses the lint keeps. A suite's run holds no program,
/// so it never counts against this, and `jobs` runs can always go side by side.
/// A machine that cannot say how much memory it has is not limited.
fn memory_budget() -> u64 {
    std::env::var(MEMORY_VARIABLE)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .or_else(crate::parallel::memory_bytes)
        .map_or(u64::MAX, |bytes: u64| bytes / 2)
}

/// The environment variable that replaces this machine's memory, in bytes, in
/// [`memory_budget`].
const MEMORY_VARIABLE: &str = "BURI_TEST_MEMORY_BYTES";

/// The memory a build of `source` bytes of repository code is expected to
/// hold, from its check to its link.
///
/// An upper bound on what was measured, rather than a guess. On an 82-suite
/// repository, one suite at a time, a build grew the process's peak by 25 MB
/// for a suite of half a kilobyte, by 40 to 100 MB for most suites, and by at
/// most 440 MB for one loading 1.8 MB of source. The batch of all 58 suites
/// that could share a binary loaded 4.7 MB of source, and the whole run peaked
/// at 1.9 GB. The size of the source predicts a build only loosely, so this
/// bound is above every one of those, and as much as three times above some.
fn build_bytes(source: u64) -> u64 {
    BUILD_BASE.saturating_add(source.saturating_mul(BUILD_PER_SOURCE_BYTE))
}

/// What a build holds whatever its size.
const BUILD_BASE: u64 = 64 * 1024 * 1024;

/// What a build holds per byte of repository source it compiles.
const BUILD_PER_SOURCE_BYTE: u64 = 400;

/// What the reporting loop counted.
#[derive(Default)]
struct Tally {
    passed: usize,
    failed: usize,
    skipped: usize,
    cached: usize,
    uncompiled: usize,
    /// Suites that built and then failed while running.
    unrun: usize,
    printed: bool,
    hard_error: bool,
    /// `--verbose`: whether any suite was listed, and the failure reports held
    /// back to print after the list.
    listed: bool,
    held: String,
    /// What the steps that served several suites took, in nanoseconds: `None`
    /// when no such step ran.
    shared_build: Option<u64>,
    /// The tests this run timed, by suite, for the next run's order.
    times: Vec<(String, std::collections::HashMap<String, u64>)>,
}

/// Loads every suite the cache did not answer, on this thread, and queues it;
/// then the report, in target order, as the pool's answers arrive.
#[allow(
    clippy::too_many_arguments,
    reason = "the session, the invocation, the lint's analyses, the plans and their \
              slots, the pool's two ends and where output goes: none derivable from another"
)]
fn drive(
    session: &mut Session,
    args: &arguments::Args,
    pre: &mut Prepass,
    plans: &[Plan],
    slots: &mut Slots,
    queue: &Queue,
    done: &crate::parallel::Results<'_, Done>,
    out: &mut Out,
) -> Tally {
    RULE_PATHS.with(|paths| paths.borrow_mut().clear());
    TAKEN.with(|taken| taken.borrow_mut().clear());
    let mut tally = Tally::default();
    // Every suite, unfiltered, on the host: a binary kept by an earlier run is
    // one this run starts again, or nobody's.
    let whole = args.flags.filter.is_none()
        && args.flags.output.is_none()
        && plans.len()
            == session
                .workspace
                .targets()
                .into_iter()
                .filter(|&t| tested(session, t).is_some())
                .count();
    // Held for the pass, so no link this pass writes over a restored binary
    // the next pass will start again.
    let _restored = rerun(session, slots, queue, whole);
    check_once(session, args, pre, slots, &mut tally.shared_build);
    batch(session, args, pre, slots, queue, &mut tally.shared_build);
    for i in slots.ids() {
        solo(session, args, pre, slots, i, queue, &mut tally.shared_build);
    }
    let mut next = 0;
    loop {
        while let Some(plan) = plans.get(next) {
            let ready = plan.slots.iter().all(|&i| {
                let s = slots.get(i);
                s.answer.is_some() && !s.awaiting_build
            });
            if !ready {
                break;
            }
            {
                let _above = progress::hold();
                report(session, plan, slots, &args.flags, &mut tally, out);
            }
            progress::failed(tally.failed + tally.uncompiled + tally.unrun);
            next += 1;
        }
        if next >= plans.len() {
            return tally;
        }
        match done.recv() {
            Done::Answer {
                slot,
                answer,
                explain,
                notes,
                built,
            } => {
                progress::answered(slot.0);
                let s = slots.get_mut(slot);
                // A suite that was built was planned with a build key.
                if let (Some(built), Some(at)) = (built, &s.build) {
                    remember(session, at, &s.key, &built);
                }
                s.explain.push_str(&explain);
                s.notes.push_str(&notes);
                s.answer = Some(answer.map(|ran| located(session, ran)));
            }
            Done::Progress => {}
            Done::Shared { ns } => add_shared(&mut tally.shared_build, ns),
            Done::Checked { target, analysis } => pre.analyses.push((target, *analysis)),
            Done::Linking { slot } => slots.get_mut(slot).awaiting_build = true,
            // A batch whose type check failed: again without the members whose
            // code failed it, and those alone, where a diagnostic names them.
            Done::Broken {
                members,
                member_slots,
                diagnostics,
            } => {
                let broken = broken_members(session, &members, &diagnostics);
                let kept: Vec<(TargetId, SlotId)> = members
                    .iter()
                    .copied()
                    .zip(member_slots.iter().copied())
                    .filter(|(m, _)| !broken.is_empty() && !broken.contains(m))
                    .collect();
                for &i in &member_slots {
                    slots.get_mut(i).queued = false;
                }
                if kept.len() >= 2 {
                    let (members, member_slots): (Vec<TargetId>, Vec<SlotId>) =
                        kept.into_iter().unzip();
                    queue_batch(
                        session,
                        None,
                        &members,
                        &member_slots,
                        slots,
                        queue,
                        &mut tally.shared_build,
                    );
                }
                for &i in &member_slots {
                    solo(session, args, pre, slots, i, queue, &mut tally.shared_build);
                }
            }
            Done::Built {
                slots: waiting,
                explain,
            } => {
                for i in waiting {
                    let s = slots.get_mut(i);
                    s.explain.push_str(&explain);
                    s.awaiting_build = false;
                }
            }
            // A batch that could not be trusted, or a member whose process
            // ended badly: each goes back to run alone, where a diagnostic
            // can name it.
            Done::Abandoned {
                slots: abandoned,
                mut explain,
            } => {
                for &i in &abandoned {
                    progress::sent_back(i.0);
                    let s = slots.get_mut(i);
                    // The first member says why for the batch.
                    s.explain.push_str(&std::mem::take(&mut explain));
                    s.queued = false;
                    s.awaiting_build = false;
                    solo(session, args, pre, slots, i, queue, &mut tally.shared_build);
                }
            }
        }
    }
}

/// Prints one suite: its `--explain` lines, its notes and its failures, and
/// under `--verbose` the list of its tests.
fn report(
    session: &Session,
    plan: &Plan,
    slots: &mut Slots,
    flags: &arguments::Flags,
    tally: &mut Tally,
    out: &mut Out,
) {
    let target = plan.target;
    let mut diagnostics = plan.refused.clone();
    let mut runs: Vec<(Platform, Outcome)> = Vec::new();
    // Whether every refusal came from a program that had been built.
    let mut ran_failed = diagnostics.items.is_empty();
    for &i in &plan.slots {
        let slot = slots.get_mut(i);
        print!("{}", slot.explain);
        eprint!("{}", slot.notes);
        match slot.answer.take() {
            Some(Ok(one)) => runs.push((slot.platform, one)),
            Some(Err(d)) => {
                ran_failed &= d.at_run;
                diagnostics.extend(d.items);
            }
            None => {}
        }
    }
    if diagnostics.has_errors() {
        // A suite that never compiled produced no cases, so it lands in no
        // other counter and the summary would say nothing about it.
        if ran_failed {
            tally.unrun += 1;
        } else {
            tally.uncompiled += 1;
        }
        for d in &diagnostics.items {
            session.emit(d);
            tally.hard_error |= d.is_error();
        }
        return;
    }
    for (platform, outcome) in &runs {
        let ran = outcome
            .cases
            .iter()
            .filter(|c| c.provenance == Provenance::Ran);
        let tests: std::collections::HashMap<String, u64> =
            ran.filter_map(|c| Some((c.name.clone(), c.ns?))).collect();
        if platform.is_native() && !tests.is_empty() {
            tally
                .times
                .push((session.workspace.label(target).to_string(), tests));
        }
        if flags.verbose {
            list_suite(session, target, *platform, outcome, out);
            tally.listed = true;
        }
        tally.skipped += outcome.skipped.len();
        for c in &outcome.cases {
            if c.provenance == Provenance::Cache {
                tally.cached += 1;
            }
            match &c.verdict {
                Verdict::Passed => tally.passed += 1,
                Verdict::Failed {
                    message,
                    diff,
                    order,
                } => {
                    tally.failed += 1;
                    // Under `--verbose` a failure is told after the list,
                    // where it would be found without it.
                    let mut held = Out::Held(String::new());
                    let to = if flags.verbose { &mut held } else { &mut *out };
                    report_failure(
                        session,
                        target,
                        c,
                        message,
                        diff.as_ref(),
                        order.as_deref(),
                        to,
                    );
                    tally.held.push_str(&held.take());
                    tally.printed = true;
                }
            }
        }
    }
}

/// One suite's `--verbose` list: a line for the suite, then one per test in
/// the order the tests ran, then the ones a `--filter` left out.
///
/// The suite's time is its tests' times added up, so it leaves out what the
/// build and the processes cost. Its build comes after ([`Build`]). A cached
/// suite shows the times of the run that cached it, and a record cached before
/// tests or builds were timed shows none.
fn list_suite(
    session: &Session,
    target: TargetId,
    platform: Platform,
    outcome: &Outcome,
    out: &mut Out,
) {
    let cases = &outcome.cases;
    let count = cases.len();
    let mut head = format!(
        "{}  {}  {count} test{}",
        session.workspace.label(target),
        if platform.is_native() { "native" } else { "js" },
        if count == 1 { "" } else { "s" },
    );
    if !cases.is_empty() && cases.iter().all(|c| c.provenance == Provenance::Cache) {
        head.push_str("  cached");
    }
    let total = cases.iter().map(|c| c.ns).sum::<Option<u64>>();
    if let Some(ns) = total.filter(|_| !cases.is_empty()) {
        head.push_str("  ");
        head.push_str(&duration(ns));
    }
    match outcome.build {
        Some(Build::Own(ns)) => head.push_str(&format!("  built in {}", duration(ns))),
        Some(Build::Shared) => head.push_str("  built with others"),
        None => {}
    }
    out.line(&head);
    let file_of = |module: &str| {
        let file = module.trim_start_matches("//");
        let file = file
            .strip_prefix(&session.workspace.package(target.package).path)
            .unwrap_or(file);
        let file = file.trim_start_matches('/');
        file.strip_prefix("test/").unwrap_or(file).to_string()
    };
    let rows: Vec<(&str, String, String, Option<u64>)> = cases
        .iter()
        .map(|c| {
            let status = if matches!(c.verdict, Verdict::Passed) {
                "ok"
            } else {
                "FAIL"
            };
            (status, file_of(&c.module), escaped(&c.name), c.ns)
        })
        .chain(
            outcome
                .skipped
                .iter()
                .map(|(name, module)| ("skip", file_of(module), escaped(name), None)),
        )
        .collect();
    let file_width = rows.iter().map(|r| r.1.chars().count()).max().unwrap_or(0);
    let name_width = rows.iter().map(|r| r.2.chars().count()).max().unwrap_or(0);
    for (status, file, name, ns) in rows {
        let time = ns
            .map(|ns| format!("  {}", duration(ns)))
            .unwrap_or_default();
        let line = format!("  {status:<4}  {file:<file_width$}  {name:<name_width$}{time}");
        out.line(line.trim_end());
    }
}

/// A test's time: whole microseconds under a millisecond, milliseconds to one
/// decimal under a second, then seconds to one decimal.
fn duration(ns: u64) -> String {
    if ns < 1_000_000 {
        return format!("{} µs", ns / 1_000);
    }
    let tenths = ns.saturating_add(50_000) / 100_000;
    if tenths < 10_000 {
        return format!("{}.{} ms", tenths / 10, tenths % 10);
    }
    let tenths = ns.saturating_add(50_000_000) / 100_000_000;
    format!("{}.{} s", tenths / 10, tenths % 10)
}

/// The pool's queue, of the jobs below.
type Queue = crate::parallel::Queue<Job>;

/// A job's claim on the pool's room for programs.
type Held<'a> = crate::parallel::Held<'a>;

/// What a worker needs that is the same for every job.
struct Shared {
    root: std::path::PathBuf,
    flags: arguments::Flags,
    /// Which suite is painting into each snapshot directory, by slot. Two
    /// suites never write one directory's goldens at once, and a suite that
    /// paints runs one process at a time ([`queue_members`]), so a suite
    /// never claims a directory it holds.
    painting: std::sync::Mutex<Vec<(String, SlotId)>>,
    /// The graph a front end is checked against.
    workspace: std::sync::Arc<crate::build::workspace::Workspace>,
    /// The coverage run, under `--coverage`.
    coverage: Option<crate::build::coverage::Run>,
    /// The suites whose binaries may take the shared runner file ([`sharing`]).
    sharing: Vec<SlotId>,
    /// How long each test took when it last ran, which orders the runs.
    times: test_times::Times,
    /// The snapshots this pass has taken ([`SNAPSHOT_RUN`]).
    taken: Taken,
}

/// The file the runtime lists each snapshot it takes in, and the block that
/// took it, one per pass.
///
/// A failing snapshot exits its process, so the blocks after it run in another
/// one. Only a file every process of the pass shares can tell a later block
/// that a name is already taken. Removed when the pass is done.
struct Taken(std::path::PathBuf);

impl Taken {
    fn new() -> Self {
        static PASSES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let pass = PASSES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        Taken(std::env::temp_dir().join(format!(
            "buri-snapshot-taken-{}-{pass}-{nanos}",
            std::process::id()
        )))
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Each platform's first suite to build, in the pass's order: the one binary
/// that may take that platform's shared runner file
/// ([`actions::link_test_binary`]). Chosen before anything builds, so where a
/// binary lands is the repository's choice and not the schedule's.
fn sharing(slots: &Slots) -> Vec<SlotId> {
    let mut first: Vec<(Platform, SlotId)> = Vec::new();
    for (i, slot) in slots.entries() {
        let builds = slot.answer.is_none() && slot.served.is_none();
        if builds && first.iter().all(|(p, _)| *p != slot.platform) {
            first.push((slot.platform, i));
        }
    }
    first.into_iter().map(|(_, i)| i).collect()
}

impl Shared {
    /// Whether a binary holding the suite in `slot` may take the shared runner
    /// file.
    fn shares(&self, slot: SlotId) -> bool {
        self.sharing.contains(&slot)
    }

    /// Takes `dir` for the suite in `slot`, unless another suite has it.
    fn claim(&self, dir: &str, slot: SlotId) -> bool {
        let mut painters = self
            .painting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if painters.iter().any(|(d, _)| d == dir) {
            drop(painters);
            #[cfg(feature = "test-hooks")]
            REFUSED.held();
            return false;
        }
        painters.push((dir.to_string(), slot));
        true
    }

    /// Waits until [`Shared::claim`] succeeds. For a suite whose job can't be put back.
    fn claim_waiting(&self, dir: &str, slot: SlotId) {
        while !self.claim(dir, slot) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn release(&self, dir: &str, slot: SlotId) {
        self.painting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            // `&`: one decision, and only the suite holding `dir` lets go of it.
            .retain(|(d, s)| !((d == dir) & (*s == slot)));
    }
}

/// Where a test holds `buri test` once a suite has been refused a snapshot
/// directory another suite is painting into ([`crate::hold`]).
#[cfg(feature = "test-hooks")]
static REFUSED: crate::hold::Point = crate::hold::Point::new("refused");

/// Work for the pool. Each one owns what it compiles, so a worker needs no
/// session.
enum Job {
    /// One suite, loaded: checked, built and run.
    Front(Box<FrontJob>),
    /// One batch, loaded: checked once, then built as one binary or several.
    Batch(Box<BatchJob>),
    /// One binary of a batch that is several, from the batch's one check.
    Part(Box<PartJob>),
    /// One member's blocks, in a binary a batch linked.
    Member(MemberJob),
    /// A binary a run before this one linked, put back where it runs from.
    Served(Box<ServedJob>),
    /// A bundle a run before this one emitted, written out and run again.
    Bundled(Box<BundledJob>),
}

/// What a job hands back to [`drive`].
enum Done {
    /// A slot's answer. `explain` and `notes` are what the job printed, and
    /// `built` is what the next run may start from instead of building.
    Answer {
        slot: SlotId,
        answer: Result<Ran, Diagnostics>,
        explain: String,
        notes: String,
        built: Option<Built>,
    },
    /// A binary is linked and its members are queued. `slots` is the member
    /// told [`Done::Linking`], whose report carries the link's `--explain`
    /// lines.
    Built { slots: Vec<SlotId>, explain: String },
    /// A batch's binary is about to be linked, and `slot` is its first member:
    /// that member waits for [`Done::Built`] before it is reported.
    Linking { slot: SlotId },
    /// These slots go back to run alone.
    Abandoned { slots: Vec<SlotId>, explain: String },
    /// A batch whose type check reported errors.
    Broken {
        members: Vec<TargetId>,
        member_slots: Vec<SlotId>,
        diagnostics: Diagnostics,
    },
    /// A suite's analysis, for the lint ([`Prepass`]).
    Checked {
        target: TargetId,
        analysis: Box<crate::compiler::driver::Analysis>,
    },
    /// One of a member's processes finished, and others haven't yet.
    Progress,
    /// A build step that served several suites took `ns` ([`Build`]).
    Shared { ns: u64 },
}

/// How a job hands [`drive`] a [`Done`] before its last.
type Tell<'r> = crate::parallel::Tell<'r, Done>;

/// One test of a program, as the report locates it.
#[derive(Clone)]
struct Root {
    name: String,
    module: String,
    span: Span,
}

/// What a run produced, before its cases are located in the source.
struct Ran {
    cases: Vec<Case>,
    skipped: Skipped,
    roots: Vec<Root>,
    build: Option<Build>,
}

/// Locates each case at the test it names ([`locate`]).
fn located(session: &Session, ran: Ran) -> Outcome {
    let Ran {
        mut cases,
        skipped,
        roots,
        build,
    } = ran;
    locate(session, &roots, &mut cases);
    Outcome {
        cases,
        skipped,
        build,
    }
}

/// The roots of a program's tests, for [`locate`].
fn roots_of(program: &monomorphize::Program) -> Vec<Root> {
    program
        .roots
        .tests()
        .iter()
        .map(|t| Root {
            name: t.name.clone(),
            module: t.module.clone(),
            span: t.span,
        })
        .collect()
}

/// Runs one job. A job that builds drops `held` with its program, before it
/// runs anything, so a run never stands in the way of the next build.
fn work(job: Job, held: Held, queue: &Queue, tell: &Tell, shared: &Shared) -> Done {
    match job {
        Job::Front(job) => front(*job, held, queue, tell, shared),
        Job::Batch(job) => batch_job(*job, held, queue, tell, shared),
        Job::Part(job) => part(*job, held, queue, tell, shared),
        Job::Member(job) => run_member(job, queue, shared),
        Job::Served(job) => {
            drop(held);
            serve(*job, queue, tell, shared)
        }
        Job::Bundled(job) => {
            drop(held);
            serve_bundle(*job, shared)
        }
    }
}

/// Loads slot `i` on its own and queues it, unless it is answered or already
/// queued.
///
/// `None`, not the platform, as the unit's platform: a test is never handed a
/// host, so there is no host to check it against (`Unit::platform`).
///
/// The load is shared: what it parses, the standard library first of all, is
/// kept for every later load of the pass.
fn solo(
    session: &mut Session,
    args: &arguments::Args,
    pre: &mut Prepass,
    slots: &mut Slots,
    i: SlotId,
    queue: &Queue,
    shared_build: &mut Option<u64>,
) {
    let slot = slots.get_mut(i);
    if slot.answer.is_some() || slot.queued {
        return;
    }
    slot.queued = true;
    progress::queued(i.0);
    let (target, platform, chosen, key) =
        (slot.target, slot.platform, slot.chosen, slot.key.clone());
    let suite = Suite::clone(&slot.suite);
    let began = Instant::now();
    let handed = pre.checks.as_mut().and_then(|checks| {
        let (front, holds) = checks.take(target)?;
        let loaded = &checks.shared.analysis.loaded;
        note_reads(session, target, &key, loaded, &checks.imports);
        let source = checks.shared.source_bytes(&holds, &session.map);
        Some((Check::Shared(front), source))
    });
    let (check, source) = handed.unwrap_or_else(|| {
        let loading = crate::compiler::driver::load_all(
            Some(&session.workspace),
            &mut session.map,
            &mut session.parsed,
            std::slice::from_ref(&suite_unit(target)),
        );
        let loaded = loading.loaded();
        note_reads(session, target, &key, loaded, &actions::Imports::of(loaded));
        let source = loading.source_bytes(&session.map);
        (Check::Own(Box::new(loading)), source)
    });
    add_shared(shared_build, since(began));
    let bytes = build_bytes(source);
    // The lint reads a share from the pass's check.
    let keep = pre.promise(target) && matches!(check, Check::Own(_));
    let output = crate::build::buildfile::Output::for_platform(platform, Span::NONE);
    let limit = suite.timeout_seconds.as_ref().map(|t| t.value);
    let js = bundle_path(session, target);
    let job = FrontJob {
        slot: i,
        target,
        platform,
        chosen,
        key,
        check,
        map: session.map.shared(),
        keep,
        label: session.workspace.label(target),
        limit,
        on_timeout: timed_out(session, target, &suite),
        private: private_test_binary(session, target, &output),
        output,
        js,
        snapshot_dir: snapshot_dir(session, target),
        filter: args.flags.filter.clone(),
    };
    queue.push(Job::Front(Box::new(job)), bytes);
}

/// Where a suite's JavaScript bundle is written to be run.
fn bundle_path(session: &Session, target: TargetId) -> BundlePath {
    let dir = session
        .root
        .join(".buri/out/node")
        .join(&session.workspace.package(target.package).path);
    let file = dir.join(format!("test-{}.mjs", target.kind.name()));
    BundlePath { dir, file }
}

/// A bundle's file and the directory it is written in.
struct BundlePath {
    dir: std::path::PathBuf,
    file: std::path::PathBuf,
}

/// One suite, loaded, and everything about it a worker would otherwise ask the
/// session.
struct FrontJob {
    slot: SlotId,
    target: TargetId,
    platform: Platform,
    chosen: Chosen,
    key: crate::build::cache::ActionKey,
    check: Check,
    /// The session's map as the load left it, which names every file the
    /// check can report on.
    map: std::sync::Arc<crate::diagnostics::SourceMap>,
    /// Whether the lint reads this suite's analysis.
    keep: bool,
    label: String,
    limit: Option<u32>,
    on_timeout: Diagnostics,
    private: std::path::PathBuf,
    output: crate::build::buildfile::Output,
    /// Where a JavaScript run writes its bundle.
    js: BundlePath,
    snapshot_dir: String,
    filter: Option<String>,
}

/// One suite's front end, and then its back end on the same worker.
fn front(job: FrontJob, held: Held, queue: &Queue, tell: &Tell, shared: &Shared) -> Done {
    let FrontJob {
        slot,
        target,
        platform,
        chosen,
        key,
        check,
        map,
        keep,
        label,
        limit,
        on_timeout,
        private,
        output,
        js,
        snapshot_dir,
        filter,
    } = job;
    let work = progress::begin(Kind::Build, &label);
    let began = Instant::now();
    let answer = |answer, built| Done::Answer {
        slot,
        answer,
        explain: String::new(),
        notes: String::new(),
        built,
    };
    let front = match check.run(&shared.workspace, &map) {
        Ok(front) => front,
        Err(refused) => return answer(Err(refused.clone()), Some(Built::Refused(refused))),
    };
    let mut diagnostics = Diagnostics::new();
    // Coverage reports each instantiation of a generic on its own, and only
    // native code narrows a context.
    let erase = shared.coverage.is_none();
    let narrow = erase && platform.is_native();
    let mut program = front.monomorphize(None, &mut diagnostics, erase, narrow);
    if diagnostics.has_errors() {
        return answer(Err(diagnostics.clone()), Some(Built::Refused(diagnostics)));
    }
    if let Some(run) = &shared.coverage {
        run.instrument(front.analysis(), &map, &mut program);
    }
    drop(map);
    let tables = match (keep, front) {
        (true, Front::Own(analysis)) => {
            let tables = std::sync::Arc::new(analysis.checked.tables.clone());
            tell.tell(Done::Checked { target, analysis });
            tables
        }
        (_, front) => front.into_tables(),
    };
    if program.roots.tests().is_empty() {
        let nothing = Built::Nothing {
            skipped: Vec::new(),
        };
        let build = Some(Build::Own(since(began)));
        return answer(
            Ok(Ran {
                cases: Vec::new(),
                skipped: Vec::new(),
                roots: Vec::new(),
                build,
            }),
            Some(nothing),
        );
    }
    // Counted here rather than in the runner: the names are known before the
    // binary is built, so the summary can always print the count.
    let filter = filter.as_deref();
    let skipped: Skipped = match filter {
        Some(f) => program
            .roots
            .tests()
            .iter()
            .filter(|t| !t.name.contains(f))
            .map(|t| (t.name.clone(), t.module.clone()))
            .collect(),
        None => Vec::new(),
    };
    // The gap, asked of the program before a second is spent on codegen, and
    // only for a platform nobody asked for.
    if platform.is_native() && chosen == Chosen::Default {
        if let Some(gap) = native_gap(platform, &shared.flags, &program, &tables) {
            return answer(Err(gap_refusal(&label, &program, gap)), None);
        }
    }
    if !platform.is_native() {
        let job = JsJob {
            slot,
            label,
            program,
            tables,
            key,
            path: js,
            limit,
            on_timeout,
            skipped,
            began,
        };
        return run_js(job, held, shared, work);
    }
    // A filtered native run does not even generate the tests it leaves out.
    if let Some(f) = filter {
        retain_tests(&mut program, |t| t.name.contains(f));
    }
    let tests: Vec<(String, String)> = program
        .roots
        .tests()
        .iter()
        .map(|t| (t.name.clone(), t.module.clone()))
        .collect();
    // [`left_out`] answers most of these unbuilt, but not a suite whose
    // sources it can't read ahead, such as one that isn't a `.buri` file.
    if tests.is_empty() {
        let nothing = Built::Nothing {
            skipped: skipped.clone(),
        };
        let build = Some(Build::Own(since(began)));
        return answer(
            Ok(Ran {
                cases: Vec::new(),
                skipped,
                roots: Vec::new(),
                build,
            }),
            Some(nothing),
        );
    }
    let paints = program
        .funcs
        .iter()
        .any(|f| f.intrinsic_key() == Some(PAINT_KEY));
    let job = SoloJob {
        slot,
        label,
        private,
        output,
        roots: roots_of(&program),
        program,
        tables,
        key,
        limit,
        on_timeout,
        snapshot_dir,
        paints,
        tests,
        skipped,
        began,
    };
    run_solo(job, held, queue, tell, shared, work)
}

/// One suite's own native binary: link it, then run every block.
struct SoloJob {
    slot: SlotId,
    label: String,
    private: std::path::PathBuf,
    output: crate::build::buildfile::Output,
    program: monomorphize::Program,
    tables: std::sync::Arc<crate::compiler::semantics::types::Tables>,
    key: crate::build::cache::ActionKey,
    limit: Option<u32>,
    on_timeout: Diagnostics,
    snapshot_dir: String,
    paints: bool,
    /// Each block's title and module, in block order.
    tests: Vec<(String, String)>,
    roots: Vec<Root>,
    skipped: Skipped,
    /// When the suite's front end started, which its build is timed from.
    began: Instant,
}

/// One suite, executed as a native binary.
///
/// The report is the JavaScript one, to the byte, because it is assembled from
/// the same record: this produces the array `$run` writes, and
/// [`report_failure`] states the format once for both backends.
///
/// **A failed assertion is still an abort.** SPEC 6.9 leaves nothing to catch,
/// so one process reports one failure, and the next block runs in another.
///
/// The blocks are spread over the pool the way a batch member's are
/// ([`queue_members`]), so a suite named alone runs as fast as one named beside
/// another. A suite with a `timeout_seconds` keeps its one process
/// ([`run_alone`]), for the reason a batch refuses it.
fn run_solo(
    job: SoloJob,
    held: Held,
    queue: &Queue,
    tell: &Tell,
    shared: &Shared,
    mut work: progress::Work,
) -> Done {
    let SoloJob {
        slot,
        label,
        private,
        output,
        mut program,
        tables,
        key,
        limit,
        on_timeout,
        snapshot_dir,
        paints,
        tests,
        roots,
        skipped,
        began,
    } = job;
    // Taken before the link, which changes the program.
    let sheet = program.stylesheet.clone();
    let mut diagnostics = Diagnostics::new();
    work.set(Kind::Link);
    let (built, explain) = crate::build::cache::holding_explain(|| {
        actions::link_test_binary(
            &shared.root,
            &label,
            private,
            shared.shares(slot),
            &output,
            &shared.flags,
            &mut program,
            &tables,
            &mut diagnostics,
        )
    });
    drop(program);
    drop(tables);
    drop(held);
    drop(work);
    let answer = |answer| Done::Answer {
        slot,
        answer,
        explain: explain.clone(),
        notes: String::new(),
        built: None,
    };
    let actions::LinkedTests {
        binary,
        link,
        prints,
    } = match built {
        Ok(built) => built,
        Err(d) => return answer(Err(d)),
    };
    let written = write_stylesheet(binary.path(), &sheet);
    let build = Some(Build::Own(since(began)));
    let spec = MemberSpec {
        slot,
        key,
        ranges: vec![(0, tests.len())],
        tests,
        roots,
        skipped,
        snapshot_dir,
        paints,
        limit,
        on_timeout,
        remember: Some((
            link,
            std::sync::Arc::new(sheet),
            ran_at(&shared.root, &binary),
        )),
        label,
        alone: true,
        build,
        prints,
        cases: Vec::new(),
    };
    if spec.limit.is_some() {
        let program = binary.program().display().to_string();
        let mut snapshots = snapshot_env(&spec, shared, written);
        snapshots.extend(binary.environment());
        let done = run_alone(&program, &spec, &snapshots, shared);
        // A failing verdict isn't cached, so the next run starts this binary again.
        if let Done::Answer {
            answer,
            built: Some(_),
            ..
        } = &done
        {
            if !answer.as_ref().is_ok_and(|ran| {
                ran.cases
                    .iter()
                    .all(|c| matches!(c.verdict, Verdict::Passed))
            }) {
                binary.keep();
            }
        }
        drop(binary);
        return match done {
            Done::Answer {
                slot,
                answer,
                notes,
                built,
                ..
            } => Done::Answer {
                slot,
                answer,
                explain,
                notes,
                built,
            },
            other => other,
        };
    }
    // Told before any process starts, so the report waits for the link's
    // `--explain` lines however soon an answer arrives.
    tell.tell(Done::Linking { slot });
    queue_members(binary, written, vec![spec], queue, shared);
    Done::Built {
        slots: vec![slot],
        explain,
    }
}

/// Runs every block of a suite in a binary of its own, one process after
/// another, and answers for it.
///
/// One process plus one per failure ([`run_blocks`]). A suite with a
/// `timeout_seconds` runs this way, and so does a suite whose blocks were
/// spread over several processes when one of them ended without a verdict:
/// one process at a time is what lets a heap check, or a death after the last
/// block, be reported against the suite.
fn run_alone(
    program: &str,
    spec: &MemberSpec,
    snapshots: &[(&str, String)],
    shared: &Shared,
) -> Done {
    progress::testing(spec.slot.0, &spec.label);
    let MemberSpec {
        slot,
        ref tests,
        ref roots,
        ref skipped,
        ref snapshot_dir,
        paints,
        limit,
        ..
    } = *spec;
    let label = spec.label.as_str();
    if paints {
        shared.claim_waiting(snapshot_dir, slot);
    }
    let mut notes = String::new();
    let ran = run_blocks(
        program,
        limit,
        (0, tests.len()),
        &spec.seed(),
        snapshots,
        &mut notes,
    );
    if paints {
        shared.release(snapshot_dir, slot);
    }
    let answer = |answer, notes| Done::Answer {
        slot,
        answer,
        explain: String::new(),
        notes,
        built: None,
    };
    // A binary that ran to a verdict, or out of time, is worth running again
    // next time. One that died is built again, where the death is reported.
    let blocks = match ran {
        Ok(Verdicts::Blocks(blocks)) => blocks,
        Ok(Verdicts::TimedOut) => {
            let answer = Err(spec.on_timeout.clone());
            return Done::Answer {
                slot,
                answer,
                explain: String::new(),
                notes,
                built: linked_of(spec),
            };
        }
        Ok(Verdicts::HeapCheck(line)) => {
            return answer(Err(heap_check_failed(label, &line)), notes)
        }
        Ok(Verdicts::Died(how)) => return answer(Err(the_binary_died(label, &how)), notes),
        Ok(Verdicts::NotStarted(how)) => {
            return answer(Err(the_binary_did_not_start(label, &how)), notes)
        }
        Ok(Verdicts::Unreported(silent)) => {
            let names: Vec<&str> = silent
                .iter()
                .filter_map(|i| tests.get(*i))
                .map(|(name, _)| name.as_str())
                .collect();
            return answer(Err(the_binary_said_nothing(label, &names)), notes);
        }
        Err(e) => {
            let mut d = Diagnostics::new();
            d.push(
                Diagnostic::error(Span::NONE, format!("cannot run the test binary: {e}"))
                    .with_fix("the link produced it, so this is a toolchain bug"),
            );
            return answer(Err(d.at_run()), notes);
        }
    };
    let cases = recorded(shared, &spec.key, tests, blocks.iter(), spec.build);
    keep_cases(shared, spec, blocks.iter(), &[]);
    let ran = Ran {
        cases,
        skipped: skipped.clone(),
        roots: roots.clone(),
        build: spec.build,
    };
    Done::Answer {
        slot,
        answer: Ok(ran),
        explain: String::new(),
        notes,
        built: linked_of(spec),
    }
}

/// The environment that tells a test binary where its goldens are, and what
/// each of its blocks is called.
fn snapshot_env(
    spec: &MemberSpec,
    shared: &Shared,
    sheet: Option<String>,
) -> Vec<(&'static str, String)> {
    let mut env = vec![
        (SNAPSHOT_DIR, spec.snapshot_dir.clone()),
        (SNAPSHOT_RUN, shared.taken.0.display().to_string()),
    ];
    if spec.paints {
        let numbers = spec.ranges.iter().flat_map(|&(from, to)| from..to);
        let blocks: Vec<String> = numbers
            .zip(&spec.tests)
            .map(|(at, (title, module))| {
                let module = module.trim_start_matches("//");
                format!("{at}\t{module} {}", quote_title(title))
            })
            .collect();
        env.push((SNAPSHOT_BLOCKS, blocks.join("\n")));
    }
    if shared.flags.update {
        env.push((SNAPSHOT_UPDATE, "1".to_string()));
    }
    if let Some(path) = sheet {
        env.push((SNAPSHOT_SHEET, path));
    }
    env
}

/// One suite's JavaScript bundle: emit it, write it, run it.
struct JsJob {
    slot: SlotId,
    /// The suite's label.
    label: String,
    program: monomorphize::Program,
    tables: std::sync::Arc<crate::compiler::semantics::types::Tables>,
    key: crate::build::cache::ActionKey,
    path: BundlePath,
    limit: Option<u32>,
    on_timeout: Diagnostics,
    skipped: Skipped,
    /// When the suite's front end started, which its build is timed from.
    began: Instant,
}

fn run_js(job: JsJob, held: Held, shared: &Shared, work: progress::Work) -> Done {
    let JsJob {
        slot,
        label,
        mut program,
        tables,
        key,
        path,
        limit,
        on_timeout,
        skipped,
        began,
    } = job;
    let mut diagnostics = Diagnostics::new();
    let roots = roots_of(&program);
    let bundle =
        match actions::emit_test_bundle(&mut program, &tables, &shared.flags, &mut diagnostics) {
            Ok(bundle) => bundle,
            Err(d) => {
                return Done::Answer {
                    slot,
                    answer: Err(d),
                    explain: String::new(),
                    notes: String::new(),
                    built: None,
                }
            }
        };
    drop(program);
    drop(tables);
    drop(held);
    drop(work);
    let run = JsRun {
        label,
        key,
        path,
        limit,
        on_timeout,
        build: Some(Build::Own(since(began))),
    };
    let suite = JsSuite {
        slot,
        origin: JsOrigin::Emitted(bundle),
        skipped,
        roots,
        run,
    };
    start_js(suite, shared)
}

/// How a bundle is run, whether it was emitted just now or by an earlier run.
struct JsRun {
    /// The suite's label.
    label: String,
    key: crate::build::cache::ActionKey,
    path: BundlePath,
    limit: Option<u32>,
    on_timeout: Diagnostics,
    /// How the bundle was built, or restored, for this run.
    build: Option<Build>,
}

/// What running a bundle came to.
enum JsRan {
    /// Its cases, or the suite's timeout.
    Ran(Result<Vec<Case>, Diagnostics>),
    /// It could not be written or started, or it ended before reporting.
    NotRun(Diagnostics),
}

/// Where a bundle came from, which decides what its answer leaves for the next
/// run.
enum JsOrigin {
    /// Emitted by this run, and worth recording unless the cache now serves
    /// its verdict.
    Emitted(String),
    /// Recorded by an earlier run, so it is recorded already.
    Served(String),
}

impl JsOrigin {
    fn bundle(&self) -> &str {
        match self {
            JsOrigin::Emitted(bundle) | JsOrigin::Served(bundle) => bundle,
        }
    }
}

/// One suite's bundle, to be run.
struct JsSuite {
    slot: SlotId,
    origin: JsOrigin,
    skipped: Skipped,
    /// The suite's tests, in the bundle's order.
    roots: Vec<Root>,
    run: JsRun,
}

/// The suite's answer, from what running its bundle came to.
///
/// A bundle this run emitted that ran to a verdict, or out of time, is worth
/// running again next time, unless the verdict is one the cache now serves.
/// Under `--force` it is kept either way, for the next forced run. A
/// recorded bundle that could not be run sends its suite to be built, and the
/// build reports what went wrong.
fn answer_js(suite: &JsSuite, ran: JsRan, shared: &Shared) -> Done {
    let slot = suite.slot;
    let (skipped, roots, build) = (suite.skipped.clone(), suite.roots.clone(), suite.run.build);
    let answer = |answer, built| Done::Answer {
        slot,
        answer,
        explain: String::new(),
        notes: String::new(),
        built,
    };
    match (&suite.origin, ran) {
        (JsOrigin::Emitted(bundle), JsRan::Ran(ran)) => {
            let served =
                !shared.flags.rerun && matches!(&ran, Ok(cases) if may_cache(cases, &shared.flags));
            let built = (!served).then(|| {
                let bundle = actions::put_test_bundle(&shared.root, bundle);
                Built::Bundled(Box::new(Bundled {
                    bundle,
                    skipped: skipped.clone(),
                    roots: roots.clone(),
                }))
            });
            answer(
                ran.map(|cases| Ran {
                    cases,
                    skipped,
                    roots,
                    build,
                }),
                built,
            )
        }
        (JsOrigin::Served(_), JsRan::Ran(ran)) => answer(
            ran.map(|cases| Ran {
                cases,
                skipped,
                roots,
                build,
            }),
            None,
        ),
        (JsOrigin::Emitted(_), JsRan::NotRun(d)) => answer(Err(d), None),
        (JsOrigin::Served(_), JsRan::NotRun(_)) => Done::Abandoned {
            slots: vec![slot],
            explain: String::new(),
        },
    }
}

/// Runs a suite's bundle in one process, so the runtime and the suite's
/// modules load once whatever its length.
fn start_js(suite: JsSuite, shared: &Shared) -> Done {
    progress::testing(suite.slot.0, &suite.run.label);
    let ran = run_bundle(suite.origin.bundle(), &suite.run, &suite.roots, shared);
    answer_js(&suite, ran, shared)
}

/// The bundle with this run's seed, clock and `driver`, written where it runs.
///
/// The bundle is the whole program: a test program is never split into
/// `core/lazy` chunks (`middle::chunks`), and its stylesheet is inside it.
fn write_bundle(bundle: &str, run: &JsRun, driver: &str) -> Result<(), Diagnostics> {
    let source = bundle_source(bundle, seed_of(&run.key), driver);
    // A file already holding these bytes is left alone, as `place_from` leaves a runner.
    let path = &run.path.file;
    let holds = std::fs::metadata(path).is_ok_and(|m| m.len() == source.len() as u64)
        && std::fs::read(path).is_ok_and(|on_disk| on_disk == source.as_bytes());
    if holds {
        return Ok(());
    }
    let _ = std::fs::create_dir_all(&run.path.dir);
    std::fs::write(path, &source).map_err(|e| {
        let mut d = Diagnostics::new();
        d.push(
            Diagnostic::error(Span::NONE, format!("cannot write {}: {e}", path.display()))
                .with_fix("check the directory exists and is writable"),
        );
        d.at_run()
    })
}

/// The bundle, then the order `anyOrder()` schedules with and the action's
/// clock, spliced in after the runtime is defined and before a test could
/// reach either, then `driver`.
///
/// Sized once: a bundle is the whole program, and growing a copy of it to fit
/// the rest could copy all of it again.
fn bundle_source(bundle: &str, seed: u128, driver: &str) -> String {
    let seed = format!("\n$t.seed={seed}n;\n");
    let clock = crate::build::spawn::FIXED_CLOCK_JS;
    let mut source = String::with_capacity(bundle.len() + seed.len() + clock.len() + driver.len());
    for part in [bundle, &seed, clock, driver] {
        source.push_str(part);
    }
    source
}

fn cannot_run(why: &str) -> Diagnostics {
    let mut d = Diagnostics::new();
    d.push(
        Diagnostic::error(Span::NONE, format!("cannot run the test binary: {why}"))
            .with_fix("install bun, or point BURI_JS at a JavaScript runtime"),
    );
    d.at_run()
}

fn did_not_run(stderr: &str) -> Diagnostics {
    let message = stderr.trim();
    let error = Diagnostic::error(Span::NONE, "the test binary did not run");
    let mut d = Diagnostics::new();
    d.push(if message.is_empty() {
        error.with_fix("the runtime wrote no message; check BURI_JS names a JavaScript runtime")
    } else {
        error
            .with_fix("read the runtime's own message above; it is what failed")
            .with_note(message.to_string())
    });
    d.at_run()
}

/// The cases in a suite's record array, stored with its build where
/// [`may_cache`] allows. `None` when no array was written, or when it isn't
/// a record of each test the filter keeps, in the suite's order: a runtime
/// that answered for other tests ran nothing of this suite's.
fn cases_of(stdout: &str, run: &JsRun, roots: &[Root], shared: &Shared) -> Option<Vec<Case>> {
    let cases = cases_in(&records_of(stdout)?);
    let filter = shared.flags.filter.as_deref();
    let kept = roots
        .iter()
        .filter(|t| filter.is_none_or(|f| t.name.contains(f)));
    let answered = cases.len() == kept.clone().count()
        && cases
            .iter()
            .zip(kept)
            .all(|(c, t)| (&c.name, &c.module) == (&t.name, &t.module));
    if !answered {
        return None;
    }
    if may_cache(&cases, &shared.flags) {
        let record = build_line(run.build) + stdout;
        store_verdict(&shared.root, &run.key, record.as_bytes());
    }
    Some(cases)
}

/// Writes a bundle with this run's driver and runs it in one process, storing
/// its verdicts where [`may_cache`] allows.
fn run_bundle(bundle: &str, run: &JsRun, roots: &[Root], shared: &Shared) -> JsRan {
    let filter = shared
        .flags
        .filter
        .as_ref()
        .map(|f| {
            let mut quoted = String::new();
            javascript::quote(&mut quoted, f);
            quoted
        })
        .unwrap_or_else(|| "null".into());
    // `$run` is `async`, and chained rather than awaited at module top level
    // for the reason `runtime.js`'s `$actorQuiet` gives.
    let driver = format!("$run({filter}).then((r)=>$write(1,JSON.stringify(r)));\n");
    if let Err(d) = write_bundle(bundle, run, &driver) {
        return JsRan::NotRun(d);
    }
    let out = match execute(&js_runtime(), Some(&run.path.file), run.limit, &[]) {
        Ok(Execution::Finished(out)) => out,
        Ok(Execution::TimedOut) => return JsRan::Ran(Err(run.on_timeout.clone())),
        Err(e) => return JsRan::NotRun(cannot_run(&e.to_string())),
    };
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    // A run that wrote no array ran nothing, however it exited.
    let Some(cases) = cases_of(&stdout, run, roots, shared) else {
        return JsRan::NotRun(did_not_run(&String::from_utf8_lossy(&out.stderr)));
    };
    JsRan::Ran(Ok(cases))
}

/// Whether a suite may be *executed* on `platform`.
///
/// The same three questions a native build asks — a backend compiled in for
/// this target and profile, a runtime archive for this host, a host that can
/// link it — asked through the same function, so that `buri test` and
/// `buri build` cannot disagree about what this toolchain can do. The profile
/// comes from the flags rather than being pinned to `Debug`, so that
/// `buri test --release` on a toolchain without `backend-llvm` is refused
/// rather than quietly run through the development backend.
fn native_ready(platform: Platform, flags: &arguments::Flags) -> bool {
    let output = crate::build::buildfile::Output::for_platform(platform, Span::NONE);
    let target = actions::target_of(&output);
    // A test must *run*, so its artifact has to be one this host can execute —
    // its own. `buri build` cross-links a Linux artifact from a mac, but a suite
    // only ever names the host's own native platform ([`runs_of`]), so that is
    // held rather than asked.
    crate::build::spawn::resolve(&linker_name()).is_some()
        && actions::native_ready(target, actions::profile_of(flags))
}

/// Starts the linker-identity probe for the platform this pass will mostly run
/// on, before the first suite is compiled.
///
/// The probe is two `--version` spawns and its answer is a term in every `link`
/// key ([`crate::build::link::warm`]). It already ran on a thread, but the
/// thread was started inside the suite's own link step, and on a repository
/// whose suites compile in a millisecond there is nothing between the two to
/// hide it behind — so the whole pass paid the wait once per suite. Started
/// here, one probe runs beside the whole pass.
///
/// A guess, and one that costs nothing when it is wrong: a suite that declared
/// a different platform, or JavaScript, selects its own linker and the probe
/// that ran was for a linker nobody asked. What it must not do is *decide*
/// anything, and it does not: a pass this toolchain cannot serve is refused by
/// [`not_ready`], per suite and by name, rather than being turned away here.
fn warm_linker(args: &arguments::Args) {
    let platform = match selected_platform(&args.flags) {
        Some(p) => p,
        None => crate::compiler::driver::host_native_platform(),
    };
    if !platform.is_native() || !native_ready(platform, &args.flags) {
        return;
    }
    let output = crate::build::buildfile::Output::for_platform(platform, Span::NONE);
    crate::build::link::warm(
        actions::target_of(&output),
        actions::profile_of(&args.flags),
    );
}

/// The C compiler the link is driven through, which is `cc` unless `CC` names
/// another (`build/link.rs::select`).
///
/// Asked here as well as there because the two questions are different: `select`
/// is where a link that was asked for finds its driver, and this is where a run
/// nobody asked for decides not to need one. A machine with a backend, an
/// archive and no C toolchain used to run its suites on JavaScript, and it still
/// does.
fn linker_name() -> String {
    std::env::var("CC").unwrap_or_else(|_| String::from("cc"))
}

/// The platform `--output=` names, if it names one.
///
/// On `buri test` the selector names a backend, `js` or `native`, because a
/// suite runs on a backend. A selector naming nothing is not an error at this
/// seam: `command_test` refuses it once, for the invocation, rather than once
/// per suite.
fn selected_platform(flags: &arguments::Flags) -> Option<Platform> {
    match flags.output.as_deref()? {
        "js" => Some(Platform::Js),
        "native" => Some(crate::compiler::driver::host_native_platform()),
        _ => None,
    }
}

/// A native run this toolchain cannot produce, refused.
///
/// The toolchain's half of the answer, and it is the same for every suite in a
/// pass: `--no-default-features`, a host outside macOS and Linux, a host the
/// development backend has no stencil library for (macOS on x86-64), a machine
/// with no C toolchain, and `--release` without `backend-llvm`. The last of
/// those is why the profile comes from the flags rather than being pinned to
/// `Debug`: the release profile routes to LLVM (`backend::select`), and a
/// toolchain that does not have it must not be quietly handed the debug
/// backend. The suite's half — whether the native backend has a body for
/// everything this program reaches — is [`native_gap`], asked once the program
/// exists.
///
/// It used to be a JavaScript run with a note on stderr, and the note was the
/// problem: a suite reported as passing had run on a backend nobody chose, and
/// the only record of that went into a stream a green run's reader does not
/// read. What replaced it is this, in both directions — a platform somebody
/// *asked* for is refused in the words that name the request, and the default
/// is refused in the words that name the toolchain, because "drop it from
/// `test.platforms`" is not an instruction a suite with no `platforms` can
/// follow (buri-lang/buri#4).
fn not_ready(
    platform: Platform,
    flags: &arguments::Flags,
    chosen: Chosen,
    span: Span,
) -> Diagnostic {
    // The *reason*, from the one function `buri build` asks
    // (`actions::native_gap`), rather than "this toolchain emits JavaScript" —
    // which was false on a host that runs its other suites natively, and is the
    // same wrong sentence buri-lang/buri#25 and buri-lang/buri#26 were about on
    // the build side. A suite runs on this host's own variant, so what is
    // missing is the toolchain's half.
    //
    // Both branches name it. The default once listed every piece a native run
    // needs and left the reader to guess which one this toolchain lacked, so a
    // `--release` run on a binary built without `backend-llvm` read the same as
    // one on a machine with no C compiler.
    let output = crate::build::buildfile::Output::for_platform(platform, Span::NONE);
    let target = actions::target_of(&output);
    let why = actions::native_gap(target, actions::profile_of(flags))
        .map(|gap| gap.reason)
        .unwrap_or_else(|| "this host has no C toolchain to link one with".to_string());
    let slug = platform.slug();
    match chosen {
        Chosen::Asked => {
            let backend = platform.backend().proto();
            Diagnostic::templated("test-run-unavailable", span)
                .with_bind("platform", slug)
                .with_note(format!(
                    "{why}, so this suite can be executed only on JavaScript"
                ))
                .with_fix(format!(
                    "drop {backend} from `test.backends`, or run this suite where a {slug} \
                     artifact can be built"
                ))
        }
        Chosen::Default => Diagnostic::templated("test-run-unavailable", span)
            .with_bind("platform", slug)
            .with_note(format!(
                "a suite that names no backend runs natively in the {} profile, but {why}",
                flags.mode.name()
            ))
            .with_fix(
                "run the suite on JavaScript with `buri test --output=js`, or declare \
                 `test { backends: [JS] }` if that is where it belongs",
            ),
    }
}

/// What a program reaches that the native backend for its suite has nothing
/// for: the backend's name and every key.
struct Gap {
    backend: &'static str,
    keys: Vec<String>,
}

/// What this program reaches that a native run cannot answer, or `None` when it
/// reaches nothing of the kind.
///
/// The answer is the backend's own, not a list kept here: keeping one would be
/// a second statement of the surface that drifts from the first the day a gap
/// closes, and a gap closing is the frequent event.
fn native_gap(
    platform: Platform,
    flags: &arguments::Flags,
    program: &monomorphize::Program,
    tables: &crate::compiler::semantics::types::Tables,
) -> Option<Gap> {
    let output = crate::build::buildfile::Output::for_platform(platform, Span::NONE);
    let backend =
        crate::compiler::backend::select(actions::target_of(&output), actions::profile_of(flags))
            .ok()?;
    // This prepass asks the backend of the *monomorphized* program, before
    // `middle::chunks` has run — where the real native build asks the same
    // question a step later, of the program that pass has already lowered
    // (`build::actions`). `core/lazy`'s `load` is the one intrinsic that
    // difference matters for: `middle::chunks` replaces every call to it with
    // its argument on a native build (`intrinsic_keys::LAZY_LOAD`), so no
    // backend is ever asked to emit it, and a suite that reaches one compiles
    // and runs natively exactly as three doc pages say it does. Counting it
    // here — and here alone, because it is gone by the time the build checks —
    // is what refused those suites onto JavaScript.
    let missing: Vec<String> = backend
        .missing_intrinsics(program, tables)
        .into_iter()
        .filter(|k| k != crate::compiler::backend::intrinsic_keys::LAZY_LOAD)
        .collect();
    if missing.is_empty() {
        return None;
    }
    Some(Gap {
        backend: backend.name(),
        keys: missing,
    })
}

/// What to do about a native gap, in the one sentence a reader needs.
///
/// Naming a platform is a statement in the build file rather than a decision
/// the runner takes on a program's behalf, which is the whole difference
/// between this and what it replaced.
const GAP_FIX: &str = "declare `test { backends: [JS] }` for this suite if it belongs \
                       on JavaScript, or report the gap: a program the front end \
                       accepted is one the backend should compile";

/// A native gap, reported rather than routed around.
///
/// Rerouting a suite onto JavaScript because the native backend has no body for
/// an operation is how a *named* gap becomes a wrong answer: the suite passes,
/// on a backend nobody chose, and what it proves is that the other backend
/// agrees with itself. `buri build` has always refused this; `buri test` does
/// now too (buri-lang/buri#4).
///
/// One diagnostic per cause, [`crate::compiler::backend::refusals`]'s. Only
/// a key the backend has no body for gets [`GAP_FIX`]: an operation the
/// toolchain was built without, one a platform supplies to its own build, and
/// one that needs a document each have their own page, and their own fix.
fn gap_refusal(label: &str, program: &monomorphize::Program, gap: Gap) -> Diagnostics {
    let features = (
        crate::compiler::backend::runtime_native::net(),
        crate::compiler::backend::runtime_native::crypto(),
    );
    crate::compiler::backend::refusals(&gap.keys, program, features, &|keys| {
        no_body(label, gap.backend, keys)
    })
}

/// The refusal of a suite whose backend has no body for `keys`.
///
/// Every key, not a count: a run that is refused for a gap should be able to
/// show the whole gap, in the human sentence and, because the message is what
/// the JSON carries, in the JSON too (buri-lang/buri#199).
fn no_body(label: &str, backend: &str, keys: &[String]) -> Diagnostic {
    let reason = format!(
        "the {backend} backend has no implementation of {}",
        keys.join(", ")
    );
    Diagnostic::error(Span::NONE, format!("{label} cannot run natively: {reason}"))
        .with_fix(GAP_FIX)
}

/// The analyses `check_during_build` reuses.
///
/// A suite compiled on its own is the same unit the lint asks about, so the
/// lint reads its analysis rather than analysing it again.
struct Prepass {
    /// Whether `check_during_build` will lint this pass's targets.
    lints: bool,
    /// The analyses the workers handed back ([`Done::Checked`]).
    analyses: Vec<(TargetId, crate::compiler::driver::Analysis)>,
    /// The targets whose analysis a queued front end will hand back.
    promised: Vec<TargetId>,
    /// The lint's records, read before anything is checked, so the targets
    /// they don't answer are checked in [`Checks`] too.
    linting: Option<crate::commands::lint::Linting>,
    /// The units of the targets `linting` doesn't answer.
    lint_units: Vec<Unit>,
    /// The pass's one check ([`check_once`]).
    checks: Option<Checks>,
}

/// Every suite a pass builds, and every target the lint reads, checked as one
/// compilation, so a library twenty suites reach is checked once.
///
/// A suite whose share reports an error is checked on its own, as before, so
/// its diagnostics and their order are its own compilation's. A clean one is
/// built from its own styles and rooted at its own tests, so what it builds
/// doesn't depend on what else the pass checked.
struct Checks {
    shared: crate::compiler::driver::Shared,
    /// The compilation's tables, which every program built from it reads.
    tables: std::sync::Arc<crate::compiler::semantics::types::Tables>,
    imports: actions::Imports,
    /// Whether it holds the lint's targets.
    linted: bool,
    /// The JavaScript suites' fronts, restyled side by side up front: no
    /// batch takes them, and restyling is most of what each costs.
    fronts: crate::hash::Map<TargetId, Option<SharedFront>>,
}

/// A program's share of [`Checks`], and the modules it holds.
type SharedFront = (SharedCheck, crate::compiler::modules::PerModule<bool>);

impl Checks {
    /// Whether `target`'s share reports no error.
    fn clean(&self, target: TargetId) -> bool {
        self.shared
            .shares
            .get(&(target, true))
            .is_some_and(|share| !share.reported.iter().any(Diagnostic::is_error))
    }

    /// The program of `members`' suites together, from their shares, and the
    /// modules it holds. `None` where a share or its styles report an error.
    fn front(&self, members: &[TargetId]) -> Option<SharedFront> {
        let analysis = &self.shared.analysis;
        let modules = &analysis.loaded.modules;
        let mut holds = modules.per_module(false);
        for &target in members {
            if !self.clean(target) {
                return None;
            }
            let share = self.shared.shares.get(&(target, true))?;
            for m in modules.iter().filter(|m| *share.holds.get(m.id)) {
                *holds.get_mut(m.id) = true;
            }
        }
        let restyled = self.shared.restyled(holds.clone())?;
        let tests = modules
            .iter()
            .filter(|m| *holds.get(m.id) && m.role == crate::compiler::modules::Role::TestSource)
            .map(|m| m.path.clone())
            .collect();
        let front = SharedCheck {
            analysis: std::sync::Arc::clone(analysis),
            restyled: std::sync::Arc::new(restyled),
            tables: std::sync::Arc::clone(&self.tables),
            tests,
        };
        Some((front, holds))
    }

    /// [`Checks::front`] of one suite, made up front where it was.
    fn take(&mut self, target: TargetId) -> Option<SharedFront> {
        match self.fronts.remove(&target) {
            Some(front) => front,
            None => self.front(&[target]),
        }
    }
}

/// One program's share of [`Checks`].
struct SharedCheck {
    analysis: std::sync::Arc<crate::compiler::driver::Analysis>,
    /// Its own styles ([`crate::compiler::driver::Shared::restyled`]).
    restyled: std::sync::Arc<crate::compiler::semantics::resolve::Restyled>,
    tables: std::sync::Arc<crate::compiler::semantics::types::Tables>,
    /// The test sources whose tests root it.
    tests: Vec<String>,
}

/// A program to check on a worker: loaded on its own, or its share of
/// [`Checks`].
enum Check {
    Own(Box<crate::compiler::driver::Loading>),
    Shared(SharedCheck),
}

impl Check {
    /// The program, checked, or the errors its own check reported.
    fn run(
        self,
        ws: &crate::build::workspace::Workspace,
        map: &crate::diagnostics::SourceMap,
    ) -> Result<Front, Diagnostics> {
        match self {
            Check::Own(loading) => {
                let analysis = crate::compiler::driver::check(*loading, Some(ws), map);
                match analysis.diagnostics.has_errors() {
                    true => Err(analysis.diagnostics),
                    false => Ok(Front::Own(Box::new(analysis))),
                }
            }
            Check::Shared(front) => Ok(Front::Shared(front)),
        }
    }
}

/// A program, checked.
enum Front {
    Own(Box<crate::compiler::driver::Analysis>),
    Shared(SharedCheck),
}

impl Front {
    fn analysis(&self) -> &crate::compiler::driver::Analysis {
        match self {
            Front::Own(analysis) => analysis,
            Front::Shared(front) => &front.analysis,
        }
    }

    /// The program rooted at the tests of `modules`, or of every suite it
    /// was checked for.
    fn monomorphize(
        &self,
        modules: Option<&[String]>,
        diagnostics: &mut Diagnostics,
        erase: bool,
        narrow: bool,
    ) -> monomorphize::Program {
        let (mut program, unfinished) =
            self.monomorphize_unfinished(modules, diagnostics, erase, narrow);
        unfinished.finish(&mut program, diagnostics);
        program
    }

    /// [`Front::monomorphize`], stopping short of what only a program that
    /// will be compiled needs ([`monomorphize::run_unfinished`]).
    fn monomorphize_unfinished(
        &self,
        modules: Option<&[String]>,
        diagnostics: &mut Diagnostics,
        erase: bool,
        narrow: bool,
    ) -> (monomorphize::Program, monomorphize::Unfinished<'_>) {
        let analysis = self.analysis();
        let paths = analysis
            .loaded
            .modules
            .iter()
            .map(|m| m.path.clone())
            .collect();
        let trees = analysis
            .loaded
            .modules
            .iter()
            .map(|m| &m.ast.tree)
            .collect();
        let (extracted, roots) = match self {
            Front::Own(analysis) => (
                analysis.checked.extracted(),
                modules.map_or(monomorphize::Roots::Tests, monomorphize::Roots::TestsIn),
            ),
            Front::Shared(front) => (
                front.restyled.extracted(),
                monomorphize::Roots::TestsIn(modules.unwrap_or(&front.tests)),
            ),
        };
        monomorphize::run_unfinished(
            &analysis.checked,
            extracted,
            paths,
            diagnostics,
            roots,
            erase,
            narrow,
            trees,
        )
    }

    /// Its tables, for programs built from it.
    fn tables(&self) -> std::sync::Arc<crate::compiler::semantics::types::Tables> {
        match self {
            Front::Own(analysis) => std::sync::Arc::new(analysis.checked.tables.clone()),
            Front::Shared(front) => std::sync::Arc::clone(&front.tables),
        }
    }

    /// Its tables, for the one program built from it.
    fn into_tables(self) -> std::sync::Arc<crate::compiler::semantics::types::Tables> {
        match self {
            Front::Own(mut analysis) => {
                std::sync::Arc::new(std::mem::take(&mut analysis.checked.tables))
            }
            Front::Shared(front) => front.tables,
        }
    }
}

/// Checks every suite the cache left to build, and the targets the lint reads,
/// as one compilation ([`Checks`]). Not for a coverage run, whose probes go in
/// where each suite's own front end sees its program.
fn check_once(
    session: &mut Session,
    args: &arguments::Args,
    pre: &mut Prepass,
    slots: &Slots,
    shared_build: &mut Option<u64>,
) {
    if args.flags.coverage {
        return;
    }
    let mut units: Vec<Unit> = Vec::new();
    let mut js: Vec<TargetId> = Vec::new();
    for s in slots.iter().filter(|s| s.answer.is_none() && !s.queued) {
        if !units.iter().any(|u| u.target == Some(s.target)) {
            units.push(suite_unit(s.target));
        }
        if !s.platform.is_native() {
            js.push(s.target);
        }
    }
    js.sort_unstable();
    js.dedup();
    if units.is_empty() {
        return;
    }
    let lint_units = std::mem::take(&mut pre.lint_units);
    let linted = !lint_units.is_empty();
    units.extend(lint_units);
    let began = Instant::now();
    let shared = crate::compiler::driver::shared(
        &session.workspace,
        &mut session.map,
        &mut session.parsed,
        &units,
        crate::compiler::driver::Checking::Tests,
    );
    if let Some(shared) = shared {
        let tables = std::sync::Arc::new(shared.analysis.checked.tables.clone());
        let imports = actions::Imports::of(&shared.analysis.loaded);
        let mut checks = Checks {
            shared,
            tables,
            imports,
            linted,
            fronts: crate::hash::Map::default(),
        };
        let fronts = crate::parallel::map_items(&js, |_, &t| checks.front(&[t]));
        checks.fronts = js.into_iter().zip(fronts).collect();
        pre.checks = Some(checks);
    }
    add_shared(shared_build, since(began));
}

/// One suite's unit: its target, tests included. `None`, not a platform: a
/// test is never handed a host, so there is no host to check it against
/// (`Unit::platform`).
fn suite_unit(target: TargetId) -> Unit {
    Unit {
        target: Some(target),
        platform: None,
        entry: None,
        with_tests: true,
    }
}

impl Prepass {
    /// Whether the lint wants the analysis of the suite about to be queued,
    /// and if so, notes that it is coming. A suite run on two platforms is one
    /// unit, so its first analysis is the one.
    fn promise(&mut self, target: TargetId) -> bool {
        if !self.lints || self.promised.contains(&target) {
            return false;
        }
        self.promised.push(target);
        true
    }
}

/// What each suite's load read that its keys don't hash
/// ([`actions::suite_unkeyed_reads`]), by verdict key. Noted on the thread that
/// loads, or from a recorded build that still holds, and written into the
/// verdict and the build record so a hit can check them ([`actions::held_record`]).
static READS: std::sync::Mutex<Option<std::collections::HashMap<String, String>>> =
    std::sync::Mutex::new(None);

fn note(key: &crate::build::cache::ActionKey, reads: String) {
    let mut noted = READS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    noted
        .get_or_insert_with(Default::default)
        .insert(key.as_str().to_string(), reads);
}

fn noted_reads(key: &crate::build::cache::ActionKey) -> Option<String> {
    let noted = READS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    noted.as_ref()?.get(key.as_str()).cloned()
}

/// [`note`]s what a suite's load read.
fn note_reads(
    session: &Session,
    target: TargetId,
    key: &crate::build::cache::ActionKey,
    loaded: &crate::compiler::modules::Loaded,
    imports: &actions::Imports,
) {
    let files = RULE_PATHS.with(|paths| {
        actions::suite_unkeyed_reads(session, target, loaded, imports, &mut paths.borrow_mut())
    });
    note(key, actions::encode_reads(session, &files));
}

thread_local! {
    /// Each rule's files as paths, for one pass's [`note_reads`]: emptied when
    /// [`drive`] starts, since a pass may run against a new graph.
    static RULE_PATHS: std::cell::RefCell<actions::RulePaths> = std::cell::RefCell::new(actions::RulePaths::default());
}

/// Stores a verdict with its reads, which the suite's load or its recalled
/// build noted. Every suite that runs was loaded ([`note_reads`]) or recalled
/// ([`recall`]); one whose reads nobody noted would be stored without what
/// decides when it goes stale, so it isn't stored.
fn store_verdict(root: &std::path::Path, key: &crate::build::cache::ActionKey, record: &[u8]) {
    noted_reads(key).iter().for_each(|reads| {
        crate::build::cache::Cache::open(root).put(key, &actions::with_reads(reads, record));
    });
}

/// The verdicts the cache holds for this key, where it may serve them.
///
/// A suite whose inputs are unchanged is not re-run and reports as cached;
/// `--force` re-runs anyway, which is the honest way to check that a suite is
/// not accidentally depending on the cache.
fn served(
    session: &Session,
    target: TargetId,
    platform: Platform,
    key: &crate::build::cache::ActionKey,
    args: &arguments::Args,
) -> Option<Outcome> {
    // `--update` is a request to write the goldens, and a cached verdict writes
    // nothing. The sources did not move, so the key is the same and the record
    // a recording run stores is the record a later plain run wants.
    // `--coverage` runs again too: a cached verdict holds no counts.
    if args.flags.rerun || args.flags.update || args.flags.filter.is_some() || args.flags.coverage {
        return None;
    }
    let bytes = crate::build::cache::Cache::open(&session.root).get(key)?;
    let (_, body) = actions::held_record(&session.root, &bytes)?;
    let text = String::from_utf8_lossy(body).to_string();
    let mut cases = parse_results(&text);
    if cases.is_empty() {
        return None;
    }
    for c in &mut cases {
        c.provenance = Provenance::Cache;
    }
    crate::build::cache::explain(
        args.flags.explain,
        crate::build::cache::Status::Cached,
        crate::build::cache::Action::Test,
        &session.workspace.label(target),
        platform.slug(),
        key,
    );
    Some(Outcome {
        cases,
        skipped: Vec::new(),
        build: build_of(&text),
    })
}

// ---------------------------------------------------------------------------
// What a build leaves for the next run
// ---------------------------------------------------------------------------
//
// A failing verdict is never cached: a failure is what somebody is fixing, and
// running the suite again has to run it. Building it again is another matter.
// Without an edit the binary is the same binary and a compile error is the
// same error, so each suite's build is recorded under a key known before the
// front end runs ([`actions::test_build_key`]), and a suite the verdict cache
// does not answer is looked up there next:
//
// - **Refused**: the errors the front end reported are printed again, from the
//   record, without checking anything.
// - **Nothing**: the suite had no test to run, or a `--filter` left it none.
// - **Linked**: the binary is still in the link cache under its `link` key, so
//   it is put back where it runs from ([`serve`]) and its blocks are run again.
// - **Bundled**: the JavaScript bundle is in the cache under its own key, so it
//   is written out with this run's driver and run again ([`serve_bundle`]). A
//   bundle whose verdict the cache took is not stored: nothing would run it.
//
// A batch's binary is recorded once per member, with the member's blocks in
// it, under the member's own key. That is sound for the reason a batched
// verdict is: a root neither changes another root's code nor can be reached
// from it, so a member's blocks behave the same in any binary that holds them.
// Members whose records name one binary share one copy of it again.
//
// A binary that ran again and then died, failed the heap check or never
// started is built again ([`Done::Abandoned`]), and the build reports it. So
// is a bundle that could not be run to a verdict.

/// What a suite's build left for the next run, as a job hands it to [`drive`].
enum Built {
    /// The front end refused it, with these diagnostics.
    Refused(Diagnostics),
    /// It had no test to run.
    Nothing { skipped: Skipped },
    /// A binary in the link cache, and where the suite's tests are in it.
    Linked(Box<Linked>),
    /// A JavaScript bundle in the cache, and the suite's tests.
    Bundled(Box<Bundled>),
}

/// One suite's JavaScript bundle, as the cache holds it
/// ([`actions::put_test_bundle`]).
struct Bundled {
    bundle: crate::build::cache::ActionKey,
    /// What the `--filter` left out.
    skipped: Skipped,
    /// The suite's tests, in block order.
    roots: Vec<Root>,
}

/// What a recorded build has left to run again ([`rerun`]).
enum Again {
    Linked(Box<Linked>),
    Bundled(Box<Bundled>),
}

/// One suite's place in a test binary the link cache holds.
struct Linked {
    link: crate::build::cache::ActionKey,
    /// Where the binary ran, under the repository root, so a run after starts
    /// it there again rather than as a new file.
    at: std::path::PathBuf,
    /// The program's stylesheet, written beside the binary for a snapshot.
    sheet: String,
    paints: bool,
    /// What the `--filter` left out.
    skipped: Skipped,
    /// The suite's blocks, in the binary's numbering.
    ranges: Vec<(usize, usize)>,
    /// The suite's tests, in block order.
    roots: Vec<Root>,
    /// Each test's print, in block order, or empty ([`MemberSpec::prints`]).
    prints: Vec<Option<u128>>,
}

/// A record read back ([`recall`]).
enum Recalled {
    Refused(Diagnostics),
    Nothing { skipped: Skipped },
    Linked(Box<Linked>),
    Bundled(Box<Bundled>),
}

/// The shape of a build record, so that a change to the encoding is a miss
/// rather than a misreading.
const BUILD_FORMAT: &[u8] = b"buri-test-build-5\n";

/// Writes down what a suite's build left, under `at`.
///
/// On this thread rather than a worker's, because a span is written as the
/// name of its file and the session's map is what knows the names.
fn remember(
    session: &Session,
    at: &crate::build::cache::ActionKey,
    key: &crate::build::cache::ActionKey,
    built: &Built,
) {
    use crate::commands::lint_cache::{put_diagnostic_with, put_text, put_u32};
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    let mut anchors = Anchors::default();
    let mut out = BUILD_FORMAT.to_vec();
    match built {
        Built::Refused(diagnostics) => {
            out.push(0);
            put_u32(&mut out, count(diagnostics.items.len()));
            for d in &diagnostics.items {
                put_diagnostic_with(&mut out, d, &mut |out, span| {
                    anchors.put(out, &session.map, span)
                });
            }
        }
        Built::Nothing { skipped } => {
            out.push(1);
            put_skipped(&mut out, skipped);
        }
        Built::Linked(l) => {
            out.push(2);
            put_text(&mut out, l.link.as_str());
            put_text(&mut out, &l.at.to_string_lossy());
            put_text(&mut out, &l.sheet);
            out.push(u8::from(l.paints));
            put_skipped(&mut out, &l.skipped);
            put_u32(&mut out, count(l.ranges.len()));
            for &(from, to) in &l.ranges {
                put_u32(&mut out, count(from));
                put_u32(&mut out, count(to));
            }
            put_roots(&mut out, &session.map, &mut anchors, &l.roots);
            put_u32(&mut out, count(l.prints.len()));
            for print in &l.prints {
                put_text(
                    &mut out,
                    &print.map_or(String::new(), |p| format!("{p:032x}")),
                );
            }
        }
        Built::Bundled(b) => {
            out.push(3);
            put_text(&mut out, b.bundle.as_str());
            put_skipped(&mut out, &b.skipped);
            put_roots(&mut out, &session.map, &mut anchors, &b.roots);
        }
    }
    // As [`store_verdict`]: a build is stored only with its reads.
    noted_reads(key).iter().for_each(|reads| {
        crate::build::cache::Cache::open(&session.root).put(at, &actions::with_reads(reads, &out));
    });
}

/// What a `--filter` left out of a suite, in a build record.
fn put_skipped(out: &mut Vec<u8>, skipped: &Skipped) {
    use crate::commands::lint_cache::{put_text, put_u32};
    put_u32(out, u32::try_from(skipped.len()).unwrap_or(u32::MAX));
    for (name, module) in skipped {
        put_text(out, name);
        put_text(out, module);
    }
}

/// The inverse of [`put_skipped`].
fn read_skipped(r: &mut crate::commands::lint_cache::Reader) -> Option<Skipped> {
    (0..r.u32()?)
        .map(|_| Some((r.text()?, r.text()?)))
        .collect()
}

/// A suite's tests, in a build record.
fn put_roots(
    out: &mut Vec<u8>,
    map: &crate::diagnostics::SourceMap,
    anchors: &mut Anchors,
    roots: &[Root],
) {
    use crate::commands::lint_cache::{put_text, put_u32};
    put_u32(out, u32::try_from(roots.len()).unwrap_or(u32::MAX));
    for root in roots {
        put_text(out, &root.name);
        put_text(out, &root.module);
        anchors.put(out, map, root.span);
    }
}

/// The inverse of [`put_roots`], with the spans in this run's map.
fn read_roots(
    r: &mut crate::commands::lint_cache::Reader,
    map: &mut crate::diagnostics::SourceMap,
    anchors: &mut Anchors,
    root: &std::path::Path,
) -> Option<Vec<Root>> {
    let mut roots = Vec::new();
    for _ in 0..r.u32()? {
        let name = r.text()?;
        let module = r.text()?;
        let span = anchors.read(r, map, root)?;
        roots.push(Root { name, module, span });
    }
    Some(roots)
}

/// Where each token of a source file starts and ends.
type TokenLocations = Vec<(u32, u32)>;

/// A build record's spans, written relative to the tokens around them and read
/// back against the sources as they are now.
///
/// A record is keyed on what the compiler sees ([`actions::test_build_key`]), so
/// it outlives a comment or whitespace edit that moves every offset it holds.
/// Each end of a span is written as the token it falls in or after, and how far
/// past that token's start it is. Read back, it is that far past the same
/// token's start in the edited file. The key guarantees the tokens are the same
/// tokens, so an end inside a token lands on the same character it did. An end
/// in the comments and whitespace between two tokens also carries that text,
/// and a record whose text there changed is a miss, so the suite is built.
///
/// That makes a recalled span the span a cold build would report, because the
/// front end's offsets are its tokens' offsets: the parser and checker read
/// them off the lexer, and nothing above the lexer counts lines. A span's line,
/// column and quoted line are then rendered from the file as it is now, the
/// way a cold build's are.
///
/// A file keyed on its bytes instead, because it isn't a source or doesn't lex,
/// has its offsets written as they are: its bytes are the same bytes.
#[derive(Default)]
struct Anchors {
    files: std::collections::HashMap<crate::diagnostics::FileId, Option<TokenLocations>>,
}

impl Anchors {
    /// The tokens of `file`, or `None` for a file keyed on its bytes. The same
    /// test as [`actions::read_as`]'s.
    fn of(
        &mut self,
        map: &crate::diagnostics::SourceMap,
        file: crate::diagnostics::FileId,
    ) -> Option<&TokenLocations> {
        self.files
            .entry(file)
            .or_insert_with(|| {
                let source = map.get(file);
                if !source.name.ends_with(".buri") {
                    return None;
                }
                let lexed =
                    crate::parsing::lexer::lex(&source.text, crate::diagnostics::FileId::NONE);
                if !lexed.errors.is_empty() {
                    return None;
                }
                let tokens = &lexed.tokens;
                Some(
                    (0..tokens.len())
                        .map(|i| (tokens.loc(i).start, tokens.loc(i).end))
                        .collect(),
                )
            })
            .as_ref()
    }

    fn put(&mut self, out: &mut Vec<u8>, map: &crate::diagnostics::SourceMap, span: Span) {
        use crate::commands::lint_cache::{put_text, put_u32};
        if span.is_none() {
            put_text(out, "");
            out.push(0);
            put_u32(out, span.start);
            put_u32(out, span.end);
            return;
        }
        put_text(out, map.name(span.file));
        let text = &map.get(span.file).text;
        let Some(tokens) = self.of(map, span.file) else {
            out.push(0);
            put_u32(out, span.start);
            put_u32(out, span.end);
            return;
        };
        out.push(1);
        for at in [span.start, span.end] {
            let (token, from, gap) = anchor(text, tokens, at);
            put_u32(out, token);
            put_u32(out, at.saturating_sub(from));
            put_text(out, gap);
        }
    }

    /// The inverse of [`Anchors::put`], against this run's map. `None` when
    /// the file is gone, or an end sat in comments or whitespace that changed.
    fn read(
        &mut self,
        r: &mut crate::commands::lint_cache::Reader,
        map: &mut crate::diagnostics::SourceMap,
        root: &std::path::Path,
    ) -> Option<Span> {
        let name = r.text()?;
        let file = crate::commands::lint_cache::place(map, root, &name)?;
        if r.byte()? == 0 {
            return Some(Span {
                file,
                start: r.u32()?,
                end: r.u32()?,
            });
        }
        let mut ends = [0u32; 2];
        for end in &mut ends {
            let (token, past, gap) = (r.u32()?, r.u32()?, r.text()?);
            let text = &map.get(file).text;
            let (from, last, between) = locate_anchor(text, self.of(map, file)?, token)?;
            let at = from.checked_add(past)?;
            // Equal text between the tokens also keeps `at` inside it.
            let now = match between.filter(|_| at > last) {
                Some(g) => text.get(g.start as usize..g.end as usize)?,
                None if at > last => return None,
                None => "",
            };
            if now != gap {
                return None;
            }
            *end = at;
        }
        Some(Span {
            file,
            start: ends[0],
            end: ends[1],
        })
    }
}

/// The token `at` falls in or after, that token's start, and the text between
/// it and the next one when `at` is in that text rather than in the token. A
/// point before the first token is written after a token numbered
/// [`u32::MAX`], which starts at 0 and is empty.
fn anchor<'a>(text: &'a str, tokens: &TokenLocations, at: u32) -> (u32, u32, &'a str) {
    let i = tokens.partition_point(|&(start, _)| start <= at);
    // The token before `i`, when there is one, and the one at `i`.
    let mut near = tokens.iter().enumerate().skip(i.saturating_sub(1));
    let (token, from, end) = match near.next().filter(|_| i > 0) {
        Some((before, &(start, end))) => (u32::try_from(before).unwrap_or(u32::MAX), start, end),
        None => (u32::MAX, 0, 0),
    };
    let len = u32::try_from(text.len()).unwrap_or(u32::MAX);
    let next = match i {
        0 => tokens.first(),
        _ => near.next().map(|(_, token)| token),
    }
    .map_or(len, |&(start, _)| start);
    let between = (next > end)
        .then_some(end..next)
        .filter(|_| at > end)
        .and_then(|g| text.get(g.start as usize..g.end as usize));
    (token, from, between.unwrap_or(""))
}

/// Where token `token` starts and ends, and the comments and whitespace after
/// it up to the next token.
fn locate_anchor(
    text: &str,
    tokens: &TokenLocations,
    token: u32,
) -> Option<(u32, u32, Option<std::ops::Range<u32>>)> {
    let len = u32::try_from(text.len()).ok()?;
    let (from, end, next) = if token == u32::MAX {
        (0, 0, tokens.first().map_or(len, |&(start, _)| start))
    } else {
        let i = usize::try_from(token).ok()?;
        let &(start, end) = tokens.get(i)?;
        (
            start,
            end,
            tokens
                .get(i.checked_add(1)?)
                .map_or(len, |&(start, _)| start),
        )
    };
    Some((from, end, (next > end).then_some(end..next)))
}

/// What the build recorded under `at` left, with its spans in this run's map.
///
/// `None` for no record, one this toolchain can't read, or one naming a file
/// that isn't there. The suite is then built.
fn recall(
    session: &mut Session,
    at: &crate::build::cache::ActionKey,
    key: &crate::build::cache::ActionKey,
) -> Option<Recalled> {
    use crate::commands::lint_cache::{read_diagnostic_with, Reader};
    let bytes = crate::build::cache::Cache::open(&session.root).get(at)?;
    let (reads, body) = actions::held_record(&session.root, &bytes)?;
    note(key, reads);
    let mut r = Reader::after(BUILD_FORMAT, body)?;
    let root = session.root.clone();
    let mut anchors = Anchors::default();
    let count = |r: &mut Reader| r.u32().and_then(|n| usize::try_from(n).ok());
    match r.byte()? {
        0 => {
            let mut diagnostics = Diagnostics::new();
            let map = &mut session.map;
            for _ in 0..r.u32()? {
                let read = &mut |r: &mut Reader| anchors.read(r, map, &root);
                diagnostics.push(read_diagnostic_with(&mut r, read)?);
            }
            Some(Recalled::Refused(diagnostics))
        }
        1 => Some(Recalled::Nothing {
            skipped: read_skipped(&mut r)?,
        }),
        2 => {
            let link = crate::build::cache::ActionKey::parse(&r.text()?)?;
            let at = std::path::PathBuf::from(r.text()?);
            let sheet = r.text()?;
            let paints = r.byte()? == 1;
            let skipped = read_skipped(&mut r)?;
            let mut ranges = Vec::new();
            for _ in 0..r.u32()? {
                ranges.push((count(&mut r)?, count(&mut r)?));
            }
            let roots = read_roots(&mut r, &mut session.map, &mut anchors, &root)?;
            let mut prints = Vec::new();
            for _ in 0..r.u32()? {
                let print = r.text()?;
                prints.push(match print.as_str() {
                    "" => None,
                    hex => Some(u128::from_str_radix(hex, 16).ok()?),
                });
            }
            Some(Recalled::Linked(Box::new(Linked {
                link,
                at,
                sheet,
                paints,
                skipped,
                ranges,
                roots,
                prints,
            })))
        }
        3 => {
            let bundle = crate::build::cache::ActionKey::parse(&r.text()?)?;
            let skipped = read_skipped(&mut r)?;
            let roots = read_roots(&mut r, &mut session.map, &mut anchors, &root)?;
            Some(Recalled::Bundled(Box::new(Bundled {
                bundle,
                skipped,
                roots,
            })))
        }
        _ => None,
    }
}

/// Queues every slot whose binary or bundle is to be run again: one
/// [`Job::Served`] per binary, so members of one batch share one copy of it
/// again, and one [`Job::Bundled`] per bundle. Answers the binaries' holds on
/// the shared runner file.
///
/// A binary still where it ran starts from there, so it isn't a new file. In a
/// `whole` run that starts none at the shared runner file, links may write
/// over a binary kept there ([`actions::release_kept_runner`]).
fn rerun(
    session: &Session,
    slots: &mut Slots,
    queue: &Queue,
    whole: bool,
) -> Vec<std::sync::Arc<actions::Claim>> {
    // Each binary, where it ran, and its first member's target and output.
    let mut found: Vec<(
        ServedJob,
        std::path::PathBuf,
        TargetId,
        crate::build::buildfile::Output,
    )> = Vec::new();
    for (i, slot) in slots.entries_mut() {
        // Nothing is queued yet: this is the pass's first step ([`drive`]).
        if slot.answer.is_some() {
            continue;
        }
        let Some(again) = slot.served.take() else {
            continue;
        };
        slot.queued = true;
        let target = slot.target;
        let suite = Suite::clone(&slot.suite);
        let limit = suite.timeout_seconds.as_ref().map(|t| t.value);
        let linked = match again {
            Again::Linked(linked) => linked,
            Again::Bundled(bundled) => {
                let run = JsRun {
                    label: session.workspace.label(target),
                    key: slot.key.clone(),
                    path: bundle_path(session, target),
                    limit,
                    on_timeout: timed_out(session, target, &suite),
                    build: None,
                };
                queue.push_later(
                    Job::Bundled(Box::new(BundledJob {
                        slot: i,
                        bundled: *bundled,
                        run,
                    })),
                    0,
                );
                continue;
            }
        };
        let Linked {
            link,
            at,
            sheet,
            paints,
            skipped,
            ranges,
            roots,
            prints,
        } = *linked;
        let output = crate::build::buildfile::Output::for_platform(slot.platform, Span::NONE);
        let spec = MemberSpec {
            slot: i,
            key: slot.key.clone(),
            tests: roots
                .iter()
                .map(|r| (r.name.clone(), r.module.clone()))
                .collect(),
            ranges,
            roots,
            skipped,
            snapshot_dir: snapshot_dir(session, target),
            paints,
            limit,
            on_timeout: timed_out(session, target, &suite),
            remember: None,
            label: session.workspace.label(target),
            alone: false,
            build: None,
            prints,
            cases: Vec::new(),
        };
        match found.iter_mut().find(|(j, ..)| j.link == link) {
            Some((job, ..)) => job.members.push(spec),
            None => {
                let job = ServedJob {
                    binary: None,
                    link,
                    sheet,
                    members: vec![spec],
                };
                found.push((job, session.root.join(at), target, output));
            }
        }
    }
    // Every binary still where it ran stays there, before any other is put in
    // a file one of them might be in.
    let kept: Vec<Option<actions::TestBinary>> = found
        .iter()
        .map(|(job, at, _, output)| actions::kept_test_binary(&session.root, output, at, &job.link))
        .collect();
    for binary in kept.iter().flatten() {
        reserve(binary.path().to_path_buf());
    }
    if whole && kept.iter().flatten().all(|b| b.claim().is_none()) {
        let platform = crate::compiler::driver::host_native_platform();
        let output = crate::build::buildfile::Output::for_platform(platform, Span::NONE);
        actions::release_kept_runner(&session.root, &output);
    }
    let mut claims = Vec::new();
    for ((mut job, _, target, output), binary) in found.into_iter().zip(kept) {
        job.binary = binary.or_else(|| {
            let private = private_test_binary(session, target, &output);
            reserve(private.clone());
            actions::restored_test_binary(&session.root, &output, private, &job.link)
        });
        claims.extend(job.binary.as_ref().and_then(actions::TestBinary::claim));
        queue.push(Job::Served(Box::new(job)), 0);
    }
    claims
}

thread_local! {
    /// The private files this pass's binaries run from, so no two share one:
    /// emptied when [`drive`] starts.
    static TAKEN: std::cell::RefCell<Vec<std::path::PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn reserve(path: std::path::PathBuf) {
    TAKEN.with(|taken| taken.borrow_mut().push(path));
}

fn is_reserved(path: &std::path::Path) -> bool {
    TAKEN.with(|taken| taken.borrow().iter().any(|p| p == path))
}

/// Where a test binary whose first suite is `target` goes when the shared
/// runner file is taken: [`actions::private_test_binary`], or a name beside it
/// when a binary this pass restored runs from there.
fn private_test_binary(
    session: &Session,
    target: TargetId,
    output: &crate::build::buildfile::Output,
) -> std::path::PathBuf {
    let own = actions::private_test_binary(session, target, output);
    let mut path = own.clone();
    let mut n = 1;
    while is_reserved(&path) {
        n += 1;
        path = own.with_extension(n.to_string());
    }
    if path != own {
        reserve(path.clone());
    }
    path
}

/// A binary an earlier run linked, and the suites to run in it.
struct ServedJob {
    link: crate::build::cache::ActionKey,
    sheet: String,
    /// Where the binary goes ([`actions::restored_test_binary`]), or `None`
    /// when the cache no longer holds it.
    binary: Option<actions::TestBinary>,
    members: Vec<MemberSpec>,
}

/// Puts a recorded binary back where it runs from and queues its members'
/// processes. A binary the cache no longer holds sends its members to be built.
///
/// Putting it back is the build of every suite in it: its own when it holds
/// one suite, and shared when it holds several.
fn serve(job: ServedJob, queue: &Queue, tell: &Tell, shared: &Shared) -> Done {
    let ServedJob {
        link,
        sheet,
        binary,
        mut members,
    } = job;
    let began = Instant::now();
    let Some(binary) =
        binary.and_then(|binary| actions::place_test_binary(&shared.root, &link, binary))
    else {
        let slots = members.iter().map(|m| m.slot).collect();
        return Done::Abandoned {
            slots,
            explain: String::new(),
        };
    };
    let sheet = write_stylesheet(binary.path(), &sheet);
    let build = settle(members.len(), since(began), tell);
    for member in &mut members {
        member.build = Some(build);
    }
    queue_members(binary, sheet, members, queue, shared);
    Done::Progress
}

/// A bundle an earlier run emitted, and the suite to run in it.
struct BundledJob {
    slot: SlotId,
    bundled: Bundled,
    run: JsRun,
}

/// Runs a recorded bundle again. One the cache no longer holds, or one that
/// can't be run to a verdict, sends its suite to be built, and the build
/// reports what went wrong.
fn serve_bundle(job: BundledJob, shared: &Shared) -> Done {
    let BundledJob {
        slot,
        bundled,
        mut run,
    } = job;
    let Bundled {
        bundle,
        skipped,
        roots,
    } = bundled;
    let began = Instant::now();
    let Some(bundle) = actions::get_test_bundle(&shared.root, &bundle) else {
        return Done::Abandoned {
            slots: vec![slot],
            explain: String::new(),
        };
    };
    run.build = Some(Build::Own(since(began)));
    start_js(
        JsSuite {
            slot,
            origin: JsOrigin::Served(bundle),
            skipped,
            roots,
            run,
        },
        shared,
    )
}

/// The environment variable a native test binary reads the block to start at
/// from. `cli/runtime/testing.rs` is the other half.
const RESUME: &str = "BURI_TEST_FROM";

/// The environment variable a native test binary reads the block to stop
/// before from, so several processes can share one binary's blocks.
const STOP: &str = "BURI_TEST_TO";

/// The environment variable a native test binary reads the seed
/// `tasks().anyOrder()` schedules with from. `cli/runtime/testing.rs` is the
/// other half, and the JavaScript path splices `$t.seed` instead of setting an
/// environment variable because it writes the artifact itself.
///
/// One number applies to every block. A comma-separated list is per block, in
/// the binary's own numbering, which is what a batched binary needs: its blocks
/// belong to several suites and a suite's order is its own.
const SEED: &str = "BURI_TEST_SEED";

/// The directory `platform/effect/testing`'s `snapshot` compares against and records into:
/// the package's own `test/__snapshots__`. `cli/runtime/snapshot.rs` is the
/// other half of this and of the three below.
const SNAPSHOT_DIR: &str = "BURI_SNAPSHOT_DIR";

/// Set to `1` by `--update`, which records what was painted instead of
/// comparing it.
const SNAPSHOT_UPDATE: &str = "BURI_SNAPSHOT_UPDATE";

/// The file listing the snapshots this pass took ([`Taken`]), so a second
/// block that names one is refused.
const SNAPSHOT_RUN: &str = "BURI_SNAPSHOT_RUN";

/// Each block's number and what a report calls it, one a line, for the
/// refusal that names the block that took a snapshot first.
const SNAPSHOT_BLOCKS: &str = "BURI_SNAPSHOT_BLOCKS";

/// The file the artifact's extracted stylesheet was written to.
///
/// `platform/effect/testing`'s `stylesheet()` is a JavaScript intrinsic: the sheet is a
/// string the JavaScript backend splices into the artifact, and a native binary
/// has nowhere to be handed one. A snapshot runs natively, so `buri test` hands
/// the sheet over the way it hands over the directory above. A program with no
/// static styles writes no file and sets nothing.
const SNAPSHOT_SHEET: &str = "BURI_SNAPSHOT_SHEET";

/// Where a package's goldens live, absolutely — the test binary runs from a
/// working directory of its own.
fn snapshot_dir(session: &Session, target: TargetId) -> String {
    session
        .root
        .join(&session.workspace.package(target.package).path)
        .join("test")
        .join("__snapshots__")
        .display()
        .to_string()
}

/// The intrinsic `platform/effect/testing`'s `snapshot` reaches, which is the whole of what
/// paints a golden.
///
/// Whether a suite takes a snapshot is asked of the monomorphized program
/// rather than of the sources ([`groups_of`]), for [`native_gap`]'s reason: what
/// a suite *reaches* is a property of the program and a list kept here would
/// drift from the runtime table the day the key moves.
const PAINT_KEY: &str = "host_testing.paint";

/// Writes the artifact's stylesheet beside the binary, and answers its path.
///
/// Beside the binary because that directory is one the build already owns:
/// nothing lands in a checked-in tree. An empty sheet writes nothing.
fn write_stylesheet(binary: &std::path::Path, sheet: &str) -> Option<String> {
    if sheet.is_empty() {
        return None;
    }
    let path = binary.with_extension("css");
    std::fs::write(&path, sheet).ok()?;
    Some(path.display().to_string())
}

/// The runtime's test-mode heap check, and its report knob
/// (`cli/runtime/memory.rs`).
///
/// **Both are handed to the test binary from this process's own environment**,
/// which is the one place `build/spawn.rs`'s cleared environment is deliberately
/// leaked through. The reason is that the audit is a question about the program
/// the toolchain *produced* — did it give back every block it took? — and there
/// is no other way to ask it of a binary this process spawned. A suite's record
/// does not depend on the answer: a clean run produces the same verdicts it
/// would have produced without the check, and a run that fails it produces no
/// record at all.
const HEAP_CHECK: [&str; 2] = ["BURI_RT_HEAP_CHECK", "BURI_RT_HEAP_REPORT"];

/// The status `cli/runtime/memory.rs` stops a program with when the heap check
/// fails. Not 1, which is what an ordinary abort exits with, so this number
/// means "the program finished and then failed the invariant".
const HEAP_CHECK_STATUS: i32 = 97;

/// The prefix every line the heap check prints carries.
const HEAP_CHECK_LINE: &str = "buri heap check:";

/// What the heap check said, out of a run's standard error.
fn heap_check_said(stderr: &str) -> Option<&str> {
    stderr.lines().find(|l| l.starts_with(HEAP_CHECK_LINE))
}

/// The order `anyOrder()` schedules with, for a suite whose key is `key`.
///
/// **The action key is the content hash** (D-10). It is a hash of every source
/// in the suite's closure and of the invocation that would build it, which is
/// exactly the question "is the record this run would produce still the record
/// the cache holds?" — so deriving the seed from it makes the two move together
/// by construction: an order changes exactly when the verdict that order
/// produced stops being reusable, and never on a run that changed nothing.
/// That is the whole of what keeps [`crate::build::cache::Cache::put`] pure
/// here; a clock or a generator in this position would store a record that the
/// next run could not have produced.
///
/// The first 32 hex digits, because a rank is taken modulo `n!` and a `u128`
/// holds `34!`. Which half of the digest is used is arbitrary and this is the
/// half `--explain` already prints the front of.
fn seed_of(key: &crate::build::cache::ActionKey) -> u128 {
    u128::from_str_radix(key.as_str().get(..32).unwrap_or("0"), 16).unwrap_or(0)
}

/// What one numbered block of a test binary did.
///
/// Numbered **per binary**, which is what makes this the same value whether the
/// binary holds one suite's tests or five: a block is a position in the entry
/// point the backend generated, and who owns it is the caller's question rather
/// than the runtime's.
///
/// `ns` is how long the block took, as the process timed it: `cli/runtime/testing.rs`
/// puts it on the `left` line a block writes when it returns, and on the line
/// an abort writes. `None` where the process said nothing, such as a block it
/// died in.
enum Block {
    Passed {
        ns: Option<u64>,
    },
    Failed {
        message: String,
        diff: Option<Diff>,
        order: Option<String>,
        /// See [`Case::site`].
        site: Option<String>,
        ns: Option<u64>,
    },
}

/// What running a test binary's blocks produced.
///
/// Four answers rather than one, because two of the ways a binary can end are
/// not a verdict on any block: the blocks all ran and every one of them may
/// have passed, and what failed is the *binary* — it did not give back every
/// block it allocated ([`Verdicts::HeapCheck`]), or it died with every block
/// already reported ([`Verdicts::Died`]). Attributing either to whichever block
/// happened to be last would name a test that is not the problem, so each comes
/// back as its own thing and the caller reports it against the suite.
enum Verdicts {
    /// One verdict per block, in the binary's own numbering.
    Blocks(Vec<Block>),
    /// The suite's `timeout_seconds` elapsed.
    TimedOut,
    /// The runtime's heap check stopped the binary, and this is the line it
    /// printed.
    HeapCheck(String),
    /// The binary ended badly with **no block of it left to blame**: every
    /// block it was asked to run wrote its `left` line and the process then
    /// died anyway — in a static initialiser after the last one, or on the way
    /// out through `exit`. This is how it ended.
    Died(String),
    /// The binary ended badly **before its first block**: it never wrote the
    /// line a process writes on reaching one (`cli/runtime/testing.rs`'s
    /// `note_started`). The operating system refusing to load it is the usual
    /// cause, and starting it again at the next block would fail the same way,
    /// once per block. This is how it ended.
    NotStarted(String),
    /// The binary ended well, but these blocks, in the binary's numbering,
    /// never wrote their `left` line. A block nothing was said about has no
    /// result, and that is not a pass.
    Unreported(Vec<usize>),
}

/// Runs a native test binary until every block in `range` has a verdict, and
/// says what each did. `range` is `(from, to)` in the binary's numbering, `to`
/// exclusive, so several processes can share one binary.
///
/// One process per failure plus one. A block that aborted ended the process it
/// was in, so the blocks after it are run by the next: `RESUME` names the one to
/// start at and `buri_rt_test_enter` skips what is already reported. A clean run
/// is one process, which is the case that has to stay cheap.
///
/// `seed` is [`SEED`]'s value, the same for every process this makes: the order
/// a block schedules in is a fact about the program and not about which process
/// happened to reach it, so a suite resumed after a failure is a suite scheduled
/// the way the run before it was.
///
/// A heap check's receipt goes to `notes`, for the report to print in order.
fn run_blocks(
    program: &str,
    limit: Option<u32>,
    range: (usize, usize),
    seed: &str,
    snapshots: &[(&str, String)],
    notes: &mut String,
) -> std::io::Result<Verdicts> {
    let (first, count) = range;
    let mut blocks: Vec<Block> = Vec::with_capacity(count.saturating_sub(first));
    let mut from = first;
    let stop = count.to_string();
    while from < count {
        let start = from.to_string();
        // The snapshot entries are the same for every process this makes, for
        // `seed`'s reason: where a golden lives is a fact about the package
        // and not about which process reached the block.
        let mut env: Vec<(&str, &str)> = vec![
            (RESUME, start.as_str()),
            (STOP, stop.as_str()),
            (SEED, seed),
        ];
        env.extend(
            snapshots
                .iter()
                .map(|(name, value)| (*name, value.as_str())),
        );
        let out = match execute(program, None, limit, &env)? {
            Execution::Finished(out) => out,
            Execution::TimedOut => return Ok(Verdicts::TimedOut),
        };
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        // The heap check's own line is **never swallowed**, whichever way the
        // run ended. A failure comes back as [`Verdicts::HeapCheck`] and is
        // reported against the suite; the other line it can print is the
        // `BURI_RT_HEAP_REPORT` receipt of a clean audit, which a reader asked
        // for and would not otherwise see, because a test binary's standard
        // error belongs to the runner rather than to the terminal.
        if out.status.code() == Some(HEAP_CHECK_STATUS) {
            return Ok(Verdicts::HeapCheck(
                heap_check_said(&stderr)
                    .unwrap_or("the test binary exited with the heap-check status and said nothing")
                    .to_string(),
            ));
        }
        if let Some(line) = heap_check_said(&stderr) {
            notes.push_str(line);
            notes.push('\n');
        }
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        lines_of(&stdout).for_each(|line| charge_walked(&line));
        let times = left_times(&stdout);
        let passed = |at: usize| Block::Passed {
            ns: times.get(&at).copied(),
        };
        // A run that ended without aborting is a verdict for **every** block
        // from here on, because every one of them ran and none of them stopped
        // the process. Those verdicts are real, not assumed.
        if out.status.success() {
            let silent = unreported(&stdout, first + blocks.len(), count);
            if !silent.is_empty() {
                return Ok(Verdicts::Unreported(silent));
            }
            while first + blocks.len() < count {
                blocks.push(passed(first + blocks.len()));
            }
            break;
        }
        // A process that never reached a block is a verdict on none of them,
        // and the next process would never reach one either. A failed
        // assertion is not this: its process started and says which block
        // ended it, so it is still one process per failing block.
        if !started(&stdout) {
            return Ok(Verdicts::NotStarted(how_it_ended(&out.status, &stderr)));
        }
        // The block the process was in, from the process itself. A run that
        // ended some other way — a signal — wrote no failure line, and the
        // block it was in is then the first one that never wrote a `left` line
        // either ([`died_after`]). A death with no block left to blame is not a
        // verdict on any test and is reported against the suite.
        let noted = noted_failure(&stdout).filter(|n| (from..count).contains(&n.at));
        let at = match &noted {
            Some(n) => n.at,
            None => match died_after(&stdout, from, count) {
                Some(at) => at,
                None => return Ok(Verdicts::Died(how_it_ended(&out.status, &stderr))),
            },
        };
        let message = match &noted {
            Some(n) => n.message.clone(),
            None => how_it_ended(&out.status, &stderr),
        };
        while first + blocks.len() < at {
            blocks.push(passed(first + blocks.len()));
        }
        let (diff, order, site, ns) = match noted {
            Some(n) => (n.diff, n.order, n.site, n.ns),
            None => (None, None, None, None),
        };
        blocks.push(Block::Failed {
            message,
            diff,
            order,
            site,
            ns,
        });
        from = at + 1;
    }
    Ok(Verdicts::Blocks(blocks))
}

/// Each block's time, off the `left` line it wrote on returning. A block that
/// ran more than once wrote one per run, and the last covers them all.
fn left_times(stdout: &str) -> std::collections::HashMap<usize, u64> {
    lines_of(stdout)
        .filter(|line| line.get("left").is_some())
        .filter_map(|line| Some((index_of(&line, "i")?, nanoseconds_of(&line)?)))
        .collect()
}

/// The blocks from `from` to `count`, exclusive, that never wrote a `left`
/// line: those a process that ended well said nothing about.
fn unreported(stdout: &str, from: usize, count: usize) -> Vec<usize> {
    let said: std::collections::HashSet<usize> = lines_of(stdout)
        .filter(|line| line.get("left").is_some())
        .filter_map(|line| index_of(&line, "i"))
        .collect();
    (from..count).filter(|i| !said.contains(i)).collect()
}

/// Whether a process reached its first block, which it says with one line on
/// standard output (`cli/runtime/testing.rs`'s `note_started`).
fn started(stdout: &str) -> bool {
    lines_of(stdout).any(|line| line.get("started").is_some())
}

/// Each line a native test binary wrote to standard output, as JSON.
///
/// The runtime writes one object per line. A line that is not one — the end of
/// a process killed mid-write — says nothing, and is skipped.
fn lines_of(stdout: &str) -> impl DoubleEndedIterator<Item = Value> + '_ {
    stdout
        .lines()
        .filter_map(|line| crate::json::parse(line).ok())
}

/// A field of a record that is a string.
fn text_of(value: &Value, name: &str) -> Option<String> {
    value.get(name).and_then(Value::as_str).map(str::to_string)
}

/// Charges to the profile the keys of the testing filesystem a block's `left`
/// line says it walked (`cli/runtime/testing.rs`'s `FS_WALKED`).
fn charge_walked(line: &Value) {
    let walked = match line.get("fs") {
        Some(Value::Int(n)) => usize::try_from(*n).unwrap_or(0),
        _ => 0,
    };
    crate::profile::work(crate::profile::Work::TestFsKeysWalked, walked);
}

/// How long a block or a test took, where its record says. A record cached
/// before tests were timed has `ms` instead, which was always 0.
fn nanoseconds_of(value: &Value) -> Option<u64> {
    let ns = match value.get("ns") {
        Some(Value::Int(n)) => u64::try_from(*n).ok(),
        _ => None,
    };
    #[cfg(feature = "test-hooks")]
    let ns = ns.map(|ns| TIMED.time(ns));
    ns
}

/// Where a test holds `buri test` once a runner holds a test, or kills it there
/// ([`crate::hold`]).
#[cfg(feature = "test-hooks")]
static HANDED: crate::hold::Point = crate::hold::Point::new("handed");

/// Where a test holds `buri test` once a runner has asked for a test and none is
/// left, or kills the runner there ([`crate::hold`]).
#[cfg(feature = "test-hooks")]
static DRAINED: crate::hold::Point = crate::hold::Point::new("drained");

/// Where a test sets the time `buri test` reads ([`crate::hold`]).
#[cfg(feature = "test-hooks")]
static TIMED: crate::hold::Point = crate::hold::Point::new("time");

/// A field of a record that is a block index.
fn index_of(value: &Value, name: &str) -> Option<usize> {
    match value.get(name) {
        Some(Value::Int(n)) => usize::try_from(*n).ok(),
        _ => None,
    }
}

/// The block a process that said nothing died in: the first one from `from` on
/// that never wrote its `left` line. `None` when every block wrote one, which
/// is a death outside all of them.
///
/// The runtime writes that line at the end of every block it runs
/// (`cli/runtime/testing.rs`'s `note_left`), so the blocks a dead process
/// finished are a *fact* rather than the guess this used to make. The guess was
/// "the block it was told to start at", and it cost a passing test its verdict
/// every time: a binary that died in its second block reported the first as
/// failing, then re-ran from the second and reported that one the same way, and
/// so on to the end of the suite — which is how one bad block became
/// `the run exited -1` against every test in a file.
fn died_after(stdout: &str, from: usize, count: usize) -> Option<usize> {
    let mut at = from;
    for line in lines_of(stdout).filter(|line| line.get("left").is_some()) {
        if let Some(i) = index_of(&line, "i") {
            at = at.max(i.saturating_add(1));
        }
    }
    (at < count).then_some(at)
}

/// How a run that reported no failure of its own ended, in the words the report
/// prints.
///
/// Whatever the binary wrote to standard error, where it wrote anything — that
/// is the program's own account and beats any of ours. Otherwise the status:
/// an exit code where there is one, and **a signal named as a signal** where
/// there is not, named by the signal that did it. `ExitStatus::code` is `None` for a process a signal killed, and
/// printing `-1` for it said the one thing that was certainly untrue.
fn how_it_ended(status: &std::process::ExitStatus, stderr: &str) -> String {
    // An abort's line is `abort: ` and its reason. The reason is what a test
    // that failed some other way reports, and what a JavaScript run reports.
    let text = stderr.trim();
    let text = text.strip_prefix("abort: ").unwrap_or(text);
    if !text.is_empty() {
        return text.to_string();
    }
    match status.code() {
        Some(code) => format!("the run exited {code}"),
        None => format!("the run {}", crate::build::generators::how_it_ended(status)),
    }
}

/// One block's verdict as the runner's JSON, which is where a native record and
/// a JavaScript one become the same value.
///
/// A failure has the shape `$run` writes for a caught throw: the message and,
/// where the assertion had them, both rendered values. `order` is a sibling of
/// `error` rather than a field inside it, on both backends, because it is a
/// fact about the *run* and not about the throw. It is left out where there is
/// none.
fn record_of(name: &str, module: &str, block: &Block) -> Value {
    let mut fields = vec![("name", Value::str(name)), ("module", Value::str(module))];
    let ns = match block {
        Block::Passed { ns } | Block::Failed { ns, .. } => *ns,
    };
    if let Some(ns) = ns.and_then(|ns| i64::try_from(ns).ok()) {
        fields.push(("ns", Value::Int(ns)));
    }
    match block {
        Block::Passed { .. } => fields.push(("ok", Value::Bool(true))),
        Block::Failed {
            message,
            diff,
            order,
            site,
            ..
        } => {
            fields.push(("ok", Value::Bool(false)));
            let mut error = vec![("message", Value::str(message))];
            if let Some(d) = diff {
                error.push(("actual", Value::str(&d.actual)));
                error.push(("expected", Value::str(&d.expected)));
            }
            if let Some(site) = site {
                error.push(("site", Value::str(site)));
            }
            fields.push(("error", Value::object(error)));
            if let Some(note) = order {
                fields.push(("order", Value::str(note)));
            }
        }
    }
    Value::object(fields)
}

/// A native run's verdicts: recorded, cached with the suite's build where
/// [`may_cache`] allows, and read back.
///
/// Read back out of the record, so a verdict served from the cache and one just
/// produced are the same value by construction.
fn recorded<'b>(
    shared: &Shared,
    key: &crate::build::cache::ActionKey,
    tests: &[(String, String)],
    blocks: impl Iterator<Item = &'b Block>,
    build: Option<Build>,
) -> Vec<Case> {
    let records = tests
        .iter()
        .zip(blocks)
        .map(|((name, module), block)| record_of(name, module, block));
    let record = Value::Array(records.collect()).to_string();
    let cases = parse_results(&record);
    if may_cache(&cases, &shared.flags) {
        store_verdict(&shared.root, key, (build_line(build) + &record).as_bytes());
    }
    cases
}

// ---------------------------------------------------------------------------
// One binary for several suites
// ---------------------------------------------------------------------------
//
// A native suite's cost is almost none of it compilation. On the example
// monorepo — five suites, 19 tests, ~700 lines — the whole compiler is 1% of a
// cold `buri test //...`, and what is left is three charges paid *per suite*:
// one `cc` invocation (~100 ms, three quarters of it the C driver working out
// where libc is), one macOS first execution of a file nothing has run before
// (~200 ms, and it does not parallelise), and one front end. All three figures
// are measurements taken on that repository, on an M-series mac, rather than
// estimates: what makes the strategy below worth its complexity is that the
// per-suite charges are most of a cold run and the compiler is 1% of it.
//
// One binary for several suites collects the first two at once, and this is it.
// It is an **execution strategy and nothing else**: the same programs, the same
// verdicts, the same per-suite cache keys, and a suite that cannot join a batch
// runs exactly as it did before.
//
// # Which suites may share a binary
//
// A batch is one artifact, and `check_tags` is the rule about what may be in
// one: two tags that forbid each other may not appear anywhere in its closure
// (TAGS.md, and `actions::check_tags`). So the predicate is that rule applied to
// the *union* — a `client` suite and a `server` suite are two batches, however
// convenient one would have been. [`artifact_tags`] takes the union over the
// production closure **and** the test dependencies' closures, which is more than
// `check_tags` asks of a single suite and is the honest set for a binary that
// links both.
//
// Three more conditions, and each of them is a way for two suites to disagree
// about what building or running them means:
//
// - **The same platform.** Every member runs on [`default_platform`]'s answer,
//   which is one fact about the pass; a suite that *named* its platforms made a
//   request, and a request is served on its own.
// - **The same profile.** `--release` is the invocation's, so this is free — but
//   it is named because it is in every `codegen` key and a batch has one link.
// - **No `timeout_seconds`.** A limit is a suite's own, and a shared process
//   would make it a limit on everybody's tests together. A suite that declares
//   one keeps its own process.
//
// # Isolation, and where a verdict comes from
//
// A failed assertion is an abort and takes its process down, so the answer is
// the resuming runner the report-parity wave landed: blocks are numbered **per
// binary**, `BURI_TEST_FROM` names the one to start at, and `buri_rt_test_enter`
// skips what is already reported ([`run_blocks`]). Batching generalises the
// attribution rather than the mechanism — a block still names itself, and this
// maps the block to the suite that owns it through the module the test was
// declared in. One suite aborting therefore costs one process and no suite's
// report, which is exactly the isolation a binary per suite was buying.
//
// Each member runs in processes of its own, which ask for the member's blocks
// one at a time (`BURI_TEST_PULL`, [`run_pulled`]), so a batch's suites run side
// by side and a member whose process ends badly goes back to run alone without
// its neighbours.
//
// # Why no verdict can be served from the wrong place
//
// Nothing here is a cache key. `test_key` is unchanged, one per suite, and each
// suite's verdict is stored under its own — so an edit invalidates the suites it
// reaches and no others, and a suite whose verdict is already cached is not
// compiled into the batch at all. What is stored is the same JSON array the same
// suite would have produced alone, because it *is* the same monomorphized
// bodies: batching adds other suites' roots to the program, and a root neither
// changes another root's code nor can be reached from it. A suite's tests may
// not depend on the order they run in or on anything another test left behind
// (this module's header, TESTING.md "Running"), which is the same premise the
// resuming runner already rests on.
//
// The one thing a batch does change is the `link` key, which is the ordered list
// of the batch's `codegen` keys — so it is a different key rather than a wrong
// one, and two runs that batch different suites simply link twice.
//
// # Abandoning a batch
//
// Any reason at all to doubt the batch abandons it, silently, and every member
// then runs the way it would have. A failed front end, a failed monomorphization,
// an intrinsic the backend has no body for, a failed link: all four are answered
// per suite below, which is where the diagnostic can name one suite instead of
// five.
//
// # One batch, several binaries
//
// A batch that cannot be one binary is divided after monomorphization
// ([`groups_of`]) by an estimate of its code size.
// Each group links on its own, and a group that fails to link sends only its
// own members back to run alone.

/// Loads the suites that can share binaries, a batch at a time, and queues a
/// [`Job::Batch`] for each.
///
/// Nothing at all is the answer that costs nothing and changes nothing: a pass
/// with one uncached suite, `--output=`, a toolchain with no native backend.
/// A slot this leaves unqueued is compiled on its own by [`solo`].
fn batch(
    session: &mut Session,
    args: &arguments::Args,
    pre: &Prepass,
    slots: &mut Slots,
    queue: &Queue,
    shared_build: &mut Option<u64>,
) {
    // A batch is only ever the *default's* answer: `--output=` is a request,
    // and a request is served one suite at a time. So is a coverage run, whose
    // probes go in where each suite's own front end sees its program.
    if args.flags.output.is_some() || args.flags.coverage {
        return;
    }
    let platform = crate::compiler::driver::host_native_platform();
    if !native_ready(platform, &args.flags) {
        return;
    }
    // Policy was checked when the slot was planned, so every suite here may be
    // compiled into a shared artifact as far as its own closure goes.
    let fresh: Vec<(TargetId, SlotId)> = slots
        .entries()
        .filter(|(_, s)| {
            s.answer.is_none()
                && !s.queued
                // The default is the host's own platform ([`runs_of`]).
                && s.chosen == Chosen::Default
                && may_batch(&s.suite)
                // One whose share reports an error is checked on its own.
                && pre.checks.as_ref().is_none_or(|c| c.clean(s.target))
        })
        .map(|(i, s)| (s.target, i))
        .collect();
    if fresh.len() < 2 {
        return;
    }
    let targets: Vec<TargetId> = fresh.iter().map(|(t, _)| *t).collect();
    for members in batches_of(session, &targets) {
        // A batch of one is the path that already exists.
        if members.len() < 2 {
            continue;
        }
        let member_slots: Vec<SlotId> = members
            .iter()
            .filter_map(|m| fresh.iter().find(|(t, _)| t == m).map(|(_, i)| *i))
            .collect();
        let checks = pre.checks.as_ref();
        queue_batch(
            session,
            checks,
            &members,
            &member_slots,
            slots,
            queue,
            shared_build,
        );
    }
}

/// The members whose code holds one of `diagnostics`' errors, so a batch can go
/// on without them. Empty when an error is in nobody's code, or in everybody's.
fn broken_members(
    session: &Session,
    members: &[TargetId],
    diagnostics: &Diagnostics,
) -> Vec<TargetId> {
    let mut packages: Vec<crate::build::workspace::PackageId> = Vec::new();
    for d in diagnostics.items.iter().filter(|d| d.is_error()) {
        if d.span.file == crate::diagnostics::FileId::NONE {
            return Vec::new();
        }
        let file = session.map.get(d.span.file);
        match session.workspace.owning_package(&file.abs_path) {
            Some(p) => packages.push(p),
            None => return Vec::new(),
        }
    }
    let broken: Vec<TargetId> = members
        .iter()
        .copied()
        .filter(|&m| {
            let mut roots = vec![m];
            roots.extend(
                session
                    .workspace
                    .test_dep_edges(m)
                    .into_iter()
                    .map(|(dep, _)| dep),
            );
            roots.iter().any(|&r| {
                session
                    .workspace
                    .closure(r)
                    .iter()
                    .any(|t| packages.contains(&t.package))
            })
        })
        .collect();
    if broken.len() == members.len() {
        return Vec::new();
    }
    broken
}

/// Whether a suite's *build file* leaves it free to share a binary.
///
/// Everything here is decidable before a byte is compiled, and each condition is
/// a way two suites would disagree about what building or running them means —
/// a declared platform is a request rather than a preference, and a declared
/// timeout has to bound one suite's process rather than several suites'.
///
/// A suite that declares its backends is never offered: it runs where it
/// asked ([`Chosen::Asked`]), so only its timeout is asked here.
fn may_batch(suite: &Suite) -> bool {
    suite.timeout_seconds.is_none()
}
/// Every tag that would be carried by a suite's own test binary: its production
/// closure's, and its test dependencies' closures' too.
///
/// Wider than [`actions::check_tags`] asks of one suite, and deliberately: that
/// check is about what a target *ships*, and `test { dependencies }` is not
/// shipped — but it is linked into the suite's binary, so it is part of what a
/// shared binary would contain. A batch is refused on the wider set, which can
/// only ever refuse more.
fn artifact_tags(session: &Session, target: TargetId) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    let mut roots = vec![target];
    roots.extend(
        session
            .workspace
            .test_dep_edges(target)
            .into_iter()
            .map(|(dep, _)| dep),
    );
    for root in roots {
        for member in session.workspace.closure(root) {
            for tag in session.workspace.tags(member) {
                out.insert(tag.value.clone());
            }
        }
    }
    out
}

/// Whether two tags forbid each other. `forbids` is symmetric, so it is enough
/// for either declaration to name the other (TAGS.md).
fn tags_forbid(session: &Session, a: &str, b: &str) -> bool {
    let forbids = |one: &str, other: &str| {
        session
            .workspace
            .repo
            .tag(one)
            .is_some_and(|d| d.forbids_tags.iter().any(|f| f.value == other))
    };
    forbids(a, b) || forbids(b, a)
}

/// Partitions the candidates into batches no one of which could fail
/// `check_tags`.
///
/// Greedy and first-fit, over the pass's own target order, so the partition is a
/// function of the repository rather than of anything this run happened to do.
/// Each candidate is already internally consistent — `check_policy` said so —
/// so a union is consistent exactly when no tag of one member forbids a tag of
/// another, which is what the cross product below asks.
///
/// First-fit rather than optimal: the packing that minimises the number of
/// batches is the graph-colouring problem, and what this is for is turning five
/// links into one on a repository whose tags mostly do not forbid anything.
fn batches_of(session: &Session, candidates: &[TargetId]) -> Vec<Vec<TargetId>> {
    let mut batches: Vec<(std::collections::BTreeSet<String>, Vec<TargetId>)> = Vec::new();
    for &target in candidates {
        let tags = artifact_tags(session, target);
        let slot = batches.iter_mut().find(|(carried, _)| {
            !carried
                .iter()
                .any(|a| tags.iter().any(|b| tags_forbid(session, a, b)))
        });
        match slot {
            Some((carried, members)) => {
                carried.extend(tags);
                members.push(target);
            }
            None => batches.push((tags, vec![target])),
        }
    }
    batches.into_iter().map(|(_, members)| members).collect()
}

/// The module path each of a suite's test sources becomes.
///
/// The loader's own rule (`modules.rs::load_package_source`), restated here
/// because this is the only thing that maps a block back to the suite that owns
/// it: a root records the module its `test` block was declared in, and a module
/// is named by its package-relative path from the repository root.
fn test_modules_of(session: &Session, target: TargetId, suite: &Suite) -> Vec<String> {
    let pkg = session.workspace.package(target.package);
    suite
        .sources
        .iter()
        .map(|src| pkg.module_path(&src.value))
        .collect()
}

/// Every test in `target`'s suite, in block order, when `filter` matches none
/// of them: read off the parsed sources, so the suite needn't be compiled.
/// `None` when one matches, or a source doesn't parse, and the suite is built.
fn left_out(
    session: &mut Session,
    target: TargetId,
    suite: &Suite,
    filter: &str,
) -> Option<Skipped> {
    use crate::build::workspace::{ModuleKind, ModuleLocation};
    let mut skipped = Vec::new();
    for module in test_modules_of(session, target, suite) {
        let Ok(ModuleLocation::InPackage(found)) = session.workspace.resolve_module(&module) else {
            return None;
        };
        if matches!(found.kind, ModuleKind::Generated) {
            return None;
        }
        let file = session.map.load(&found.rel, &found.file).ok()?;
        let (ast, errors) = session
            .parsed
            .parse(session.map.shared_text(file), file, false);
        if !errors.is_empty() {
            return None;
        }
        for item in &ast.items {
            if let crate::parsing::tree::Item::Test(test) = item {
                if test.name.contains(filter) {
                    return None;
                }
                skipped.push((test.name.clone(), module.clone()));
            }
        }
    }
    Some(skipped)
}

/// Loads one batch as one compilation, or takes it from the pass's check, and
/// queues its [`Job::Batch`].
///
/// A broken member is found once the batch is checked ([`Done::Broken`]), and
/// [`drive`] queues the batch again without it.
fn queue_batch(
    session: &mut Session,
    checks: Option<&Checks>,
    members: &[TargetId],
    member_slots: &[SlotId],
    slots: &mut Slots,
    queue: &Queue,
    shared_build: &mut Option<u64>,
) {
    // One unit per member, in the pass's order, which is the order their test
    // sources load in and therefore the order the binary's blocks come out in.
    let units: Vec<Unit> = members.iter().map(|&target| suite_unit(target)).collect();
    let began = Instant::now();
    let reads = |session: &Session,
                 loaded: &crate::compiler::modules::Loaded,
                 imports: &actions::Imports| {
        for (&target, &i) in members.iter().zip(member_slots) {
            note_reads(session, target, &slots.get(i).key, loaded, imports);
        }
    };
    let handed = checks.and_then(|checks| {
        let (front, holds) = checks.front(members)?;
        reads(session, &checks.shared.analysis.loaded, &checks.imports);
        let source = checks.shared.source_bytes(&holds, &session.map);
        Some((Check::Shared(front), source))
    });
    let (check, source) = handed.unwrap_or_else(|| {
        let loading = crate::compiler::driver::load_all(
            Some(&session.workspace),
            &mut session.map,
            &mut session.parsed,
            &units,
        );
        let loaded = loading.loaded();
        reads(session, loaded, &actions::Imports::of(loaded));
        let source = loading.source_bytes(&session.map);
        (Check::Own(Box::new(loading)), source)
    });
    // Which suite owns each module that declares tests. Built from the build
    // files rather than from the program, so a module the batch loaded for
    // some other reason cannot be mistaken for a suite's.
    let mut owners = Vec::new();
    for (n, (&target, &i)) in members.iter().zip(member_slots).enumerate() {
        let slot = slots.get(i);
        let modules = test_modules_of(session, target, &slot.suite);
        owners.extend(modules.into_iter().map(|m| (m, n)));
    }
    add_shared(shared_build, since(began));
    let platform = crate::compiler::driver::host_native_platform();
    let output = crate::build::buildfile::Output::for_platform(platform, Span::NONE);
    let key_of = |i: SlotId| slots.get(i).key.clone();
    let info = BatchInfo {
        members: members.to_vec(),
        member_slots: member_slots.to_vec(),
        owners: owners.into_iter().collect(),
        keys: member_slots.iter().map(|&i| key_of(i)).collect(),
        labels: members
            .iter()
            .map(|&t| session.workspace.label(t))
            .collect(),
        privates: members
            .iter()
            .map(|&t| private_test_binary(session, t, &output))
            .collect(),
        dirs: members.iter().map(|&t| snapshot_dir(session, t)).collect(),
        platform,
        output,
    };
    for &i in member_slots {
        slots.get_mut(i).queued = true;
        progress::queued(i.0);
    }
    let bytes = build_bytes(source);
    let job = BatchJob {
        info: std::sync::Arc::new(info),
        check,
        map: session.map.shared(),
        bytes,
    };
    queue.push(Job::Batch(Box::new(job)), bytes);
}

/// What every binary of one batch shares, each member's at its position.
struct BatchInfo {
    members: Vec<TargetId>,
    member_slots: Vec<SlotId>,
    /// Each test source's module and the member that owns it.
    owners: Vec<(String, usize)>,
    keys: Vec<crate::build::cache::ActionKey>,
    labels: Vec<String>,
    /// Where each member's own binary would go; a group's goes where its first
    /// member's would.
    privates: Vec<std::path::PathBuf>,
    /// Each member's snapshot directory.
    dirs: Vec<String>,
    platform: Platform,
    output: crate::build::buildfile::Output,
}

impl BatchInfo {
    /// The member that owns a test module, where one lists it as a test
    /// source.
    fn owner_of(&self, module: &str) -> Option<usize> {
        self.owners
            .iter()
            .find(|(m, _)| m == module)
            .map(|(_, i)| *i)
    }

    fn slot_of(&self, member: usize) -> Option<SlotId> {
        self.member_slots.get(member).copied()
    }
}

/// One batch, loaded.
struct BatchJob {
    info: std::sync::Arc<BatchInfo>,
    check: Check,
    /// The session's map as the load left it.
    map: std::sync::Arc<crate::diagnostics::SourceMap>,
    /// What the build is expected to hold ([`build_bytes`]).
    bytes: u64,
}

/// One batch's front end: one type check, one program per group ([`groups_of`]),
/// and a binary for each.
///
/// Every abandonment says nothing. That is the whole of the safety argument: a
/// batch that is not certain is not a batch, and its suites are compiled on
/// their own by [`solo`], where a diagnostic — a gap the backend has no body
/// for, most of all — can name the one suite it belongs to.
///
/// A type check that fails goes back as [`Done::Broken`], so [`drive`] can try
/// again without the members whose code failed it ([`broken_members`]).
fn batch_job(job: BatchJob, held: Held, queue: &Queue, tell: &Tell, shared: &Shared) -> Done {
    let BatchJob {
        info,
        check,
        map,
        bytes,
    } = job;
    let work = progress::begin(
        Kind::Build,
        &several(info.labels.iter().map(String::as_str)),
    );
    // Everything here serves every member, so it is all shared.
    let began = Instant::now();
    let abandoned = || {
        tell.tell(Done::Shared { ns: since(began) });
        Done::Abandoned {
            slots: info.member_slots.clone(),
            explain: String::new(),
        }
    };
    let checked = check.run(&shared.workspace, &map);
    drop(map);
    let front = match checked {
        Ok(front) => front,
        Err(diagnostics) => {
            tell.tell(Done::Shared { ns: since(began) });
            return Done::Broken {
                members: info.members.clone(),
                member_slots: info.member_slots.clone(),
                diagnostics,
            };
        }
    };
    let mut diagnostics = Diagnostics::new();
    let (mut program, unfinished) =
        front.monomorphize_unfinished(None, &mut diagnostics, true, true);
    if diagnostics.has_errors() || program.roots.tests().is_empty() {
        return abandoned();
    }
    // The gap probe cannot say *which* member reaches the intrinsic it names, so
    // a batch with a gap in it is abandoned and each member asks for itself.
    if native_gap(
        info.platform,
        &shared.flags,
        &program,
        &front.analysis().checked.tables,
    )
    .is_some()
    {
        return abandoned();
    }
    let mut selected = selected_of(&mut program, &info);
    // What a `--filter` leaves out, per suite, counted before the roots are
    // narrowed.
    // By member.
    let mut skipped: std::collections::BTreeMap<usize, Skipped> = std::collections::BTreeMap::new();
    if let Some(f) = &shared.flags.filter {
        for test in &selected {
            if !test.name.contains(f.as_str()) {
                skipped
                    .entry(test.owner)
                    .or_default()
                    .push((test.name.clone(), test.module.clone()));
            }
        }
        retain_tests(&mut program, |t| t.name.contains(f.as_str()));
        selected.retain(|t| t.name.contains(f.as_str()));
    }
    let groups = groups_of(info.members.len(), &program, &selected, batch_limit());
    if let [group] = groups.as_slice() {
        unfinished.finish(&mut program, &diagnostics);
        let tables = front.into_tables();
        let step = Step {
            began,
            suites: info.members.len(),
        };
        drop(work);
        return submit_group(
            &info, &skipped, group, &selected, program, tables, step, held, queue, tell, shared,
        );
    }
    // Each group is monomorphized again from the batch's one check, rooted at
    // its own tests, so each binary holds only its own code. Each is a heavy
    // job of its own, so the groups build side by side within the budget. The
    // batch's bytes are divided between them: together they hold its check,
    // and a program each.
    drop(unfinished);
    drop(program);
    let share = bytes / u64::try_from(groups.len()).unwrap_or(1).max(1);
    let tables = front.tables();
    let analysis = std::sync::Arc::new(front);
    let skipped = std::sync::Arc::new(skipped);
    tell.tell(Done::Shared { ns: since(began) });
    for group in groups {
        let modules: Vec<String> = info
            .owners
            .iter()
            .filter(|(_, i)| group.members.contains(i))
            .map(|(m, _)| m.clone())
            .collect();
        queue.push(
            Job::Part(Box::new(PartJob {
                info: std::sync::Arc::clone(&info),
                analysis: std::sync::Arc::clone(&analysis),
                tables: std::sync::Arc::clone(&tables),
                skipped: std::sync::Arc::clone(&skipped),
                group,
                modules,
            })),
            share,
        );
    }
    drop(held);
    Done::Progress
}

/// One binary of a batch that divides into several.
struct PartJob {
    info: std::sync::Arc<BatchInfo>,
    /// The batch's one check, which every part reads.
    analysis: std::sync::Arc<Front>,
    tables: std::sync::Arc<crate::compiler::semantics::types::Tables>,
    skipped: std::sync::Arc<std::collections::BTreeMap<usize, Skipped>>,
    group: Group,
    /// The test modules of the group's members, which root its program.
    modules: Vec<String>,
}

/// Monomorphizes one group of a batch from the batch's check, and builds it.
/// A group that fails sends only its own members back to run alone.
fn part(job: PartJob, held: Held, queue: &Queue, tell: &Tell, shared: &Shared) -> Done {
    let PartJob {
        info,
        analysis,
        tables,
        skipped,
        group,
        modules,
    } = job;
    let step = Step {
        began: Instant::now(),
        suites: group.members.len(),
    };
    let work = progress::begin(
        Kind::Build,
        &several(
            (group.members.iter())
                .filter_map(|&i| info.labels.get(i))
                .map(String::as_str),
        ),
    );
    let mut diagnostics = Diagnostics::new();
    let mut program = analysis.monomorphize(Some(&modules), &mut diagnostics, true, true);
    drop(analysis);
    // The whole batch monomorphized without an error before it was divided,
    // and a part is a subset of its roots.
    crate::diagnostics::invariant(
        !diagnostics.has_errors(),
        "a part of a batch that monomorphized cleanly does too",
    );
    if let Some(f) = &shared.flags.filter {
        retain_tests(&mut program, |t| t.name.contains(f.as_str()));
    }
    let mine = selected_of(&mut program, &info);
    drop(work);
    submit_group(
        &info, &skipped, &group, &mine, program, tables, step, held, queue, tell, shared,
    )
}

/// The build step a group's binary ends: when it began, and how many suites it
/// served ([`settle`]).
#[derive(Clone, Copy)]
struct Step {
    began: Instant,
    suites: usize,
}

/// Links one group's binary and queues its members' processes, or answers its
/// members when a `--filter` left it nothing to run.
#[allow(
    clippy::too_many_arguments,
    reason = "the batch, what the filter skipped, the group, its tests, its program and \
              tables, the step it ends, the job's claim, the queue, the channel and the \
              worker's shared state: none derivable from another"
)]
fn submit_group(
    info: &BatchInfo,
    skipped: &std::collections::BTreeMap<usize, Skipped>,
    group: &Group,
    selected: &[Selected],
    program: monomorphize::Program,
    tables: std::sync::Arc<crate::compiler::semantics::types::Tables>,
    step: Step,
    held: Held,
    queue: &Queue,
    tell: &Tell,
    shared: &Shared,
) -> Done {
    let skipped_of = |i: usize| skipped.get(&i).cloned().unwrap_or_default();
    let nothing = |i: usize, build| {
        Some(Done::Answer {
            slot: info.slot_of(i)?,
            answer: Ok(Ran {
                cases: Vec::new(),
                skipped: skipped_of(i),
                roots: Vec::new(),
                build: Some(build),
            }),
            explain: String::new(),
            notes: String::new(),
            built: Some(Built::Nothing {
                skipped: skipped_of(i),
            }),
        })
    };
    if selected.is_empty() {
        let build = settle(step.suites, since(step.began), tell);
        for answer in group.members.iter().filter_map(|&i| nothing(i, build)) {
            tell.tell(answer);
        }
        return Done::Progress;
    }
    let tests = program.roots.tests();
    let members: Vec<(usize, MemberSpec)> = group
        .members
        .iter()
        .filter_map(|&i| {
            let mine: Vec<usize> = (0..selected.len())
                .filter(|&b| selected.get(b).is_some_and(|s| s.owner == i))
                .collect();
            Some((
                i,
                MemberSpec {
                    slot: info.slot_of(i)?,
                    key: info.keys.get(i)?.clone(),
                    ranges: ranges_of(&mine),
                    tests: mine
                        .iter()
                        .filter_map(|&b| selected.get(b))
                        .map(|s| (s.name.clone(), s.module.clone()))
                        .collect(),
                    roots: mine
                        .iter()
                        .filter_map(|&b| tests.get(b))
                        .map(|t| Root {
                            name: t.name.clone(),
                            module: t.module.clone(),
                            span: t.span,
                        })
                        .collect(),
                    skipped: skipped_of(i),
                    snapshot_dir: info.dirs.get(i)?.clone(),
                    paints: group.painters.contains(&i),
                    // A suite that declared a limit is not in a batch.
                    limit: None,
                    on_timeout: Diagnostics::new(),
                    remember: None,
                    label: info.labels.get(i)?.clone(),
                    alone: false,
                    build: None,
                    prints: Vec::new(),
                    cases: Vec::new(),
                },
            ))
        })
        .collect();
    // A member a `--filter` left nothing in is answered here, with no process.
    // Another member has tests, so the build served it too.
    let (members, empty): (Vec<_>, Vec<_>) =
        members.into_iter().partition(|(_, m)| !m.ranges.is_empty());
    for answer in empty.iter().filter_map(|(i, _)| nothing(*i, Build::Shared)) {
        tell.tell(answer);
    }
    let members: Vec<MemberSpec> = members.into_iter().map(|(_, m)| m).collect();
    // Told before the link queues anything, so `drive` knows the first member
    // waits for it before any member's answer can arrive.
    for m in members.iter().take(1) {
        tell.tell(Done::Linking { slot: m.slot });
    }
    let label = group
        .members
        .iter()
        .filter_map(|&i| info.labels.get(i).cloned())
        .collect::<Vec<_>>()
        .join(",");
    let job = GroupJob {
        label,
        private: (group.members.first())
            .and_then(|&first| info.privates.get(first))
            .cloned()
            .unwrap_or_default(),
        output: info.output.clone(),
        program,
        tables,
        members,
        step,
    };
    build_group(job, held, queue, tell, shared)
}

/// How a row of the progress block names the suites one binary serves: the
/// first, and how many more.
fn several<'a>(mut labels: impl Iterator<Item = &'a str>) -> String {
    let first = labels.next().unwrap_or_default();
    match labels.count() {
        0 => first.to_string(),
        more => format!("{first} +{more}"),
    }
}

/// Consecutive runs of block indices, as `(from, to)` with `to` exclusive.
fn ranges_of(blocks: &[usize]) -> Vec<(usize, usize)> {
    blocks
        .chunk_by(|a, b| a + 1 == *b)
        .filter_map(|run| run.first().zip(run.last()))
        .map(|(&from, &last)| (from, last + 1))
        .collect()
}

/// One binary for some of a batch's members.
struct GroupJob {
    label: String,
    private: std::path::PathBuf,
    output: crate::build::buildfile::Output,
    program: monomorphize::Program,
    tables: std::sync::Arc<crate::compiler::semantics::types::Tables>,
    members: Vec<MemberSpec>,
    /// The build step the link ends.
    step: Step,
}

/// One member of a group, as its own process will run it.
struct MemberSpec {
    slot: SlotId,
    key: crate::build::cache::ActionKey,
    /// The member's blocks, in the binary's numbering.
    ranges: Vec<(usize, usize)>,
    /// Each block's title and module, in block order.
    tests: Vec<(String, String)>,
    roots: Vec<Root>,
    skipped: Skipped,
    snapshot_dir: String,
    paints: bool,
    /// The suite's `timeout_seconds`. Only a binary run again has one: a
    /// suite that declared a limit is not in a batch.
    limit: Option<u32>,
    on_timeout: Diagnostics,
    /// The `link` key, stylesheet and file of a binary this run linked, so the
    /// member's answer can record them. `None` for a binary run again.
    remember: Option<(
        crate::build::cache::ActionKey,
        std::sync::Arc<String>,
        std::path::PathBuf,
    )>,
    /// The suite's label.
    label: String,
    /// Whether the binary is the suite's own and was just linked
    /// ([`run_solo`]). A process that ends without a verdict then runs the
    /// suite again one process at a time ([`run_alone`]), rather than sending
    /// it back to be built alone, which is where it already is.
    alone: bool,
    /// How the member was built, or put back, for this run.
    build: Option<Build>,
    /// Each test's print, in block order, or empty where the binary's tests
    /// have none ([`actions::LinkedTests`]).
    prints: Vec<Option<u128>>,
    /// Each test's case, in block order, where its verdict is kept on its own
    /// ([`cases`]), or empty. Filled in as the member is queued.
    cases: Vec<Option<u128>>,
}

impl MemberSpec {
    /// [`SEED`]'s value for the member's processes: its own seed, which the
    /// runtime reads as every block's. A process runs only its member's
    /// blocks, so the other members' blocks need none, and one entry keeps
    /// what each process is handed the same size however many tests the
    /// binary holds.
    ///
    /// A member whose tests have cases is seeded from its label instead, so a
    /// verdict kept for a case was scheduled the way the test would be run
    /// again: an edit elsewhere in the suite doesn't move the seed. Verdicts
    /// are kept by suite ([`kept_key`]), so no served verdict ran under
    /// another label.
    fn seed(&self) -> String {
        if self.cases.iter().all(Option::is_none) {
            return seed_of(&self.key).to_string();
        }
        let digest = crate::build::cache::hash_bytes(self.label.as_bytes());
        u128::from_str_radix(digest.get(..32).unwrap_or("0"), 16)
            .unwrap_or(0)
            .to_string()
    }
}

/// Each of `spec`'s tests' **case**, in block order: its print, with its
/// module and name, which a passing verdict is kept for ([`kept_key`]). An
/// edit that leaves a test's print where it was finds its verdict, and the
/// test isn't run again (`build/test_prints.rs` says what a print covers).
///
/// `None` for a test with no print, which always runs, and none at all where
/// a test's verdict isn't the test's alone:
///
/// - under `--update`, `--filter` or `--coverage`, whose runs aren't kept;
/// - for a suite with a `timeout_seconds`, which limits all its tests at once;
/// - for a suite that paints, where the first test to name a snapshot takes
///   its golden, and a golden is not in any print.
fn cases(shared: &Shared, spec: &MemberSpec) -> Vec<Option<u128>> {
    let flags = &shared.flags;
    let kept_apart = !flags.update && flags.filter.is_none() && !flags.coverage;
    if !kept_apart || spec.limit.is_some() || spec.paints {
        return Vec::new();
    }
    (spec.prints.iter().zip(&spec.tests))
        .map(|(print, (name, module))| Some(crate::build::test_case(module, name, (*print)?)))
        .collect()
}

/// Where the cache keeps the cases of `spec`'s suite that passed, with the
/// toolchain and the mode: one entry per suite, which a run that runs any of
/// its tests writes again. Each case is 16 bytes, then its time in
/// nanoseconds in 16 more, all ones for a test with no time. A case is a hash
/// of the code its test ran, so a verdict kept for one is the verdict of any
/// test with that case.
fn kept_key(shared: &Shared, spec: &MemberSpec) -> crate::build::cache::ActionKey {
    let mut k =
        crate::build::cache::KeyBuilder::new(crate::build::cache::Action::Test, shared.flags.mode);
    k.input("cases", spec.label.as_bytes());
    k.finish()
}

/// The prints of a member's blocks, `ranges`, from `prints`, the binary's by
/// block.
fn member_prints(prints: &[Option<u128>], ranges: &[(usize, usize)]) -> Vec<Option<u128>> {
    let blocks = ranges.iter().flat_map(|&(from, to)| from..to);
    blocks.map(|b| prints.get(b).copied().flatten()).collect()
}

/// The verdict the cache keeps for each of `spec`'s tests' cases
/// ([`kept_key`]), in block order, or empty where nothing is served: under
/// `--force`, or where no test has a case. A test is served only a pass.
fn served_cases(shared: &Shared, spec: &MemberSpec) -> Vec<Option<Block>> {
    if shared.flags.rerun || spec.cases.iter().all(Option::is_none) {
        return Vec::new();
    }
    let cache = crate::build::cache::Cache::open(&shared.root);
    let record = cache.get(&kept_key(shared, spec)).unwrap_or_default();
    let words: Vec<u128> = (record.as_chunks::<16>().0.iter())
        .map(|w| u128::from_le_bytes(*w))
        .collect();
    let passed: crate::hash::Map<u128, Option<u64>> = (words.iter().step_by(2))
        .zip(words.iter().skip(1).step_by(2))
        .map(|(&case, &ns)| (case, u64::try_from(ns).ok()))
        .collect();
    (spec.cases.iter())
        .map(|case| {
            Some(Block::Passed {
                ns: *passed.get(&(*case)?)?,
            })
        })
        .collect()
}

/// Keeps the cases of `spec`'s tests that passed in `blocks`, `spec`'s by
/// position, where any test ran rather than being served from the cache, as
/// `served` says, unless the cache has them already. A test that ran and
/// failed drops out of the entry, so it runs again.
fn keep_cases<'b>(
    shared: &Shared,
    spec: &MemberSpec,
    blocks: impl Iterator<Item = &'b Block>,
    served: &[bool],
) {
    let mut ran = false;
    let mut record = Vec::new();
    for (at, (block, case)) in blocks.zip(&spec.cases).enumerate() {
        ran |= served.get(at) != Some(&true);
        let ns = match block {
            Block::Passed { ns } => Some(*ns),
            _ => None,
        };
        for (case, ns) in case.iter().zip(ns) {
            record.extend_from_slice(&case.to_le_bytes());
            record.extend_from_slice(&ns.map_or(u128::MAX, u128::from).to_le_bytes());
        }
    }
    if !ran {
        return;
    }
    // A run of failing tests alone, as a rerun of a failing suite is, keeps
    // what was kept.
    let cache = crate::build::cache::Cache::open(&shared.root);
    let key = kept_key(shared, spec);
    if cache.get(&key).unwrap_or_default() != record {
        cache.put(&key, &record);
    }
}

/// Links a group's binary and queues a process per member, ahead of any new
/// build: those finish work already paid for.
///
/// A link that fails sends every member back to run alone.
fn build_group(job: GroupJob, held: Held, queue: &Queue, tell: &Tell, shared: &Shared) -> Done {
    let GroupJob {
        label,
        private,
        output,
        mut program,
        tables,
        members,
        step,
    } = job;
    let sheet = program.stylesheet.clone();
    let mut diagnostics = Diagnostics::new();
    let work = progress::begin(
        Kind::Link,
        &several(members.iter().map(|m| m.label.as_str())),
    );
    let (built, explain) = crate::build::cache::holding_explain(|| {
        actions::link_test_binary(
            &shared.root,
            &label,
            private,
            members.iter().any(|m| shared.shares(m.slot)),
            &output,
            &shared.flags,
            &mut program,
            &tables,
            &mut diagnostics,
        )
    });
    drop(program);
    drop(tables);
    drop(held);
    drop(work);
    let Ok(actions::LinkedTests {
        binary,
        link,
        prints,
    }) = built
    else {
        tell.tell(Done::Shared {
            ns: since(step.began),
        });
        return Done::Abandoned {
            slots: members.iter().map(|m| m.slot).collect(),
            explain,
        };
    };
    let written = write_stylesheet(binary.path(), &sheet);
    let build = settle(step.suites, since(step.began), tell);
    let sheet = std::sync::Arc::new(sheet);
    // The member `run_group` told it was linking.
    let first: Vec<SlotId> = members.iter().take(1).map(|m| m.slot).collect();
    let at = ran_at(&shared.root, &binary);
    let members = members
        .into_iter()
        .map(|mut m| {
            m.remember = Some((link.clone(), std::sync::Arc::clone(&sheet), at.clone()));
            m.build = Some(build);
            m.prints = member_prints(&prints, &m.ranges);
            m
        })
        .collect();
    queue_members(binary, written, members, queue, shared);
    Done::Built {
        slots: first,
        explain,
    }
}

/// Queues the work of running each member of a linked binary.
///
/// **A member's blocks are handed out one at a time to the processes running
/// them** ([`run_pulled`]), so a member is one process unless it is worth more.
/// All of it is queued behind every build ([`crate::parallel::Queue::push_later`]),
/// so no binary waits to be linked while another is run. Each member gets one
/// job, and up to `width - 1` helpers behind it, fewer when the times its
/// tests took last run say it is short ([`worth`]). A helper starts another
/// process for the member only if blocks are still waiting when a worker
/// reaches it: a long suite is spread over the machine, and a short one does
/// not pay a launch per few blocks.
///
/// **The slowest work goes first**, so it doesn't start last and run on while
/// every other slot is idle. The times each test took when it last ran
/// ([`test_times`]) say which that is: a member's `k`th job is ranked by its
/// `k`th slowest test, and each of its processes starts at its slowest
/// waiting test ([`starts_of`]). A suite with no recorded times goes by size,
/// ahead of every timed one: its jobs are ranked by how many tests it has,
/// and start at the test with the longest source. Only the schedule moves.
/// Each block keeps its number, so verdicts are reported in block order
/// whichever ran first.
///
/// **A member of one job runs its blocks in order.** Its process can't go
/// back to a block it passed, so one started at its slowest test would leave
/// the earlier ones to another, and how many processes that took would depend
/// on the times recorded last run. In order, it's one process, and one more
/// per block that aborts, on every run.
///
/// A suite with a `timeout_seconds` has one job: a limit bounds the suite's
/// one process, so it is not divided between several. So does a suite that
/// paints, whose blocks also run in order: the first block to use a snapshot
/// name takes its golden, and that has to be the first in source order.
fn queue_members(
    binary: actions::TestBinary,
    sheet: Option<String>,
    members: Vec<MemberSpec>,
    queue: &Queue,
    shared: &Shared,
) {
    let binary = std::sync::Arc::new(binary);
    let width = jobs_of(&shared.flags);
    for mut spec in members {
        spec.cases = cases(shared, &spec);
        let ordered = spec.limit.is_some() || spec.paints;
        let blocks: Vec<usize> = spec
            .ranges
            .iter()
            .flat_map(|&(from, to)| from..to)
            .collect();
        let recorded = shared.times.suite(&spec.label);
        let jobs = if ordered {
            1
        } else {
            let most = blocks.len().clamp(1, width.max(1));
            worth(&spec.roots, blocks.len(), recorded).map_or(most, |worth| worth.clamp(1, most))
        };
        // One job goes through the blocks in order, so it's one process, plus
        // one per block that aborts, however long each test took last time.
        let starts = if jobs == 1 {
            (0..blocks.len()).collect()
        } else {
            starts_of(&spec.roots, blocks.len(), recorded)
        };
        // The time the test at `at` took, or the suite's size, above every
        // time, for a suite with none recorded: one that has never run might
        // be the slowest.
        let rank = |at: usize| match recorded {
            Some(times) => spec
                .roots
                .get(at)
                .and_then(|r| times.get(&r.name))
                .map_or(0, |&ns| ns.min(UNTIMED - 1)),
            None => UNTIMED | u64::try_from(blocks.len()).unwrap_or(0),
        };
        // Job `k` by the `k`th test it'd start at, and a member of one job,
        // run in order, by its slowest test.
        let ranks: Vec<u64> = if jobs == 1 {
            vec![(0..blocks.len()).map(rank).max().unwrap_or(0)]
        } else {
            starts.iter().take(jobs).map(|&at| rank(at)).collect()
        };
        // A test the cache serves is handed to no process.
        let served = served_cases(shared, &spec);
        let taken: Vec<bool> = (0..blocks.len())
            .map(|at| served.get(at).is_some_and(Option::is_some))
            .collect();
        let mut state = Gathered {
            served: taken.clone(),
            taken,
            blocks,
            starts,
            ..Gathered::default()
        };
        state.verdicts = (served.into_iter().zip(&state.blocks))
            .flat_map(|(block, &number)| block.map(|block| (number, block)))
            .collect();
        state.handed = state.verdicts.len();
        let spec = std::sync::Arc::new(spec);
        let gathered = std::sync::Arc::new(Gathering {
            state: std::sync::Mutex::new(state),
            changed: std::sync::Condvar::new(),
        });
        for rank in ranks {
            let job = Job::Member(MemberJob {
                binary: std::sync::Arc::clone(&binary),
                sheet: sheet.clone(),
                spec: std::sync::Arc::clone(&spec),
                gathered: std::sync::Arc::clone(&gathered),
            });
            queue.push_later(job, rank);
        }
    }
}

/// Ranks a job of a suite with no recorded times above every timed one.
const UNTIMED: u64 = 1 << 63;

/// The recorded test time a process is started for. Starting one, and
/// loading the suite's code into it, costs tens of milliseconds, so a suite
/// whose tests took less than this runs in one process.
const PROCESS_WORTH_NS: u64 = 100_000_000;

/// How many processes a member's `count` blocks are worth: one per
/// [`PROCESS_WORTH_NS`] of the times `recorded` for their tests, or `None`
/// when a test has no time, so it might be slow.
fn worth(
    roots: &[Root],
    count: usize,
    recorded: Option<&std::collections::HashMap<String, u64>>,
) -> Option<usize> {
    let times = recorded?;
    let total = (0..count)
        .map(|at| times.get(&roots.get(at)?.name).copied())
        .try_fold(0u64, |sum, ns| Some(sum.saturating_add(ns?)))?;
    usize::try_from(total.div_ceil(PROCESS_WORTH_NS)).ok()
}

/// The positions of a member's `count` blocks, slowest test first: by the
/// times `recorded` for the tests at those positions in `roots`, or for a
/// suite with none, by the length of their source. Tests of one estimate keep
/// their order.
fn starts_of(
    roots: &[Root],
    count: usize,
    recorded: Option<&std::collections::HashMap<String, u64>>,
) -> Vec<usize> {
    let estimate = |at: usize| {
        roots.get(at).map_or(0, |r| match recorded {
            Some(times) => times.get(&r.name).copied().unwrap_or(0),
            None => u64::from(r.span.end.saturating_sub(r.span.start)),
        })
    };
    let mut starts: Vec<usize> = (0..count).collect();
    starts.sort_by_key(|&at| std::cmp::Reverse(estimate(at)));
    starts
}

/// One of the jobs running one member's blocks, in its group's binary. The
/// binary is released when the last of them has finished with it.
struct MemberJob {
    binary: std::sync::Arc<actions::TestBinary>,
    sheet: Option<String>,
    spec: std::sync::Arc<MemberSpec>,
    gathered: std::sync::Arc<Gathering>,
}

/// One member's blocks: which have been handed to a process, and what the
/// processes have reported so far.
#[derive(Default)]
struct Gathered {
    /// The member's blocks, in the binary's numbering, in order.
    blocks: Vec<usize>,
    /// Positions in `blocks`, in the order a process starts at them.
    starts: Vec<usize>,
    /// Which of `blocks` have been handed to a process, by position.
    taken: Vec<bool>,
    /// How many of `blocks` have been handed to a process, or served.
    handed: usize,
    /// Which of `blocks` the cache served, by position ([`served_cases`]).
    served: Vec<bool>,
    /// The member's processes still running.
    running: usize,
    /// Each block's verdict with its index, and each process's notes with
    /// its first block, so the answer doesn't depend on which finished first.
    verdicts: Vec<(usize, Block)>,
    notes: Vec<(usize, String)>,
    failed: bool,
    timed_out: bool,
    /// The member's answer has been given.
    answered: bool,
    /// A process has been launched, and one has reached a block. Helpers
    /// launch only once one has, so a binary that cannot start is started once.
    launched: bool,
    started: bool,
    /// How a process that never reached a block ended.
    not_started: Option<String>,
}

impl Gathered {
    /// Whether any block is still waiting for a process. A member times out
    /// only once [`run_limited`] has handed out every block.
    fn waiting(&self) -> bool {
        !self.failed && self.handed < self.blocks.len()
    }

    /// The next block to hand a process, with its position in the member:
    /// the first one [`Gathered::starts`] names that is waiting, or, for a
    /// process last handed the block at `after`, the next waiting one after
    /// it. A process enters its blocks in program order and can't go back to
    /// one it passed (`cli/runtime/testing.rs`'s `handed_this`), so `None`
    /// there ends the process, and the next one starts again.
    fn claim(&mut self, after: Option<usize>) -> Option<(usize, usize)> {
        if !self.waiting() {
            return None;
        }
        let free = |at: &usize| self.taken.get(*at) == Some(&false);
        let at = match after {
            None => self.starts.iter().copied().find(free),
            Some(last) => (last.saturating_add(1)..self.blocks.len()).find(free),
        }?;
        let block = *self.blocks.get(at)?;
        *self.taken.get_mut(at)? = true;
        self.handed += 1;
        Some((block, at))
    }

    /// What one process reported.
    fn take(&mut self, ran: Pulled) {
        self.running = self.running.saturating_sub(1);
        match ran {
            Pulled::Ran { verdicts, notes } => {
                let first = verdicts.iter().map(|(i, _)| *i).min().unwrap_or(usize::MAX);
                self.verdicts.extend(verdicts);
                self.notes.push((first, notes));
            }
            Pulled::Broken => self.failed = true,
            Pulled::NotStarted(how) => {
                self.failed = true;
                self.not_started = Some(how);
            }
        }
    }
}

/// A member's [`Gathered`], and word for the jobs waiting on its first
/// process that the process has reached a block or ended.
struct Gathering {
    state: std::sync::Mutex<Gathered>,
    changed: std::sync::Condvar,
}

fn gathered_of(gathered: &Gathering) -> std::sync::MutexGuard<'_, Gathered> {
    gathered
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Runs one member's waiting blocks, and answers for the member once its last
/// block has a verdict and its last process has ended.
///
/// A process that ends any way but with a verdict per block it was handed — a
/// heap check that failed, a death after its last block, a binary that did not
/// start — sends the member back to run alone, where the same binary is built
/// for it and the problem is reported against it. A suite already in a binary
/// of its own runs again in it, one process at a time ([`run_alone`]).
fn run_member(job: MemberJob, queue: &Queue, shared: &Shared) -> Done {
    if !gathered_of(&job.gathered).waiting() {
        // A member the cache served every test of has no process to answer
        // for it, so its first job does.
        let all = gathered_of(&job.gathered);
        let every_served = all.served.iter().all(|s| *s);
        drop(all);
        if every_served {
            return answer_member(&job.gathered, &job.spec, shared);
        }
        return Done::Progress;
    }
    if job.spec.paints && !shared.claim(&job.spec.snapshot_dir, job.spec.slot) {
        // Another suite is painting there. Back of the queue, rather than a
        // worker held waiting.
        std::thread::sleep(Duration::from_millis(20));
        queue.push_later(Job::Member(job), 0);
        return Done::Progress;
    }
    // Until the first process reaches a block, or shows the binary cannot
    // start. That takes milliseconds, and the wait ends with the process.
    let mut all = gathered_of(&job.gathered);
    while all.launched && !all.started && all.waiting() {
        all = job
            .gathered
            .changed
            .wait(all)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
    }
    all.launched = true;
    drop(all);
    let MemberJob {
        binary,
        sheet,
        spec,
        gathered,
    } = job;
    let mut snapshots = snapshot_env(&spec, shared, sheet);
    snapshots.extend(binary.environment());
    let program = binary.program().display().to_string();
    if spec.limit.is_some() {
        run_limited(&program, &spec, &gathered, &snapshots);
    } else {
        loop {
            {
                let mut all = gathered_of(&gathered);
                if !all.waiting() {
                    break;
                }
                all.running += 1;
            }
            let ran = run_pulled(&program, &spec, &gathered, &snapshots);
            gathered_of(&gathered).take(ran);
            gathered.changed.notify_all();
        }
    }
    if spec.paints {
        shared.release(&spec.snapshot_dir, spec.slot);
    }
    // A failing verdict isn't cached, so the next run starts this binary again.
    let all = gathered_of(&gathered);
    if all.timed_out
        || all
            .verdicts
            .iter()
            .any(|(_, b)| matches!(b, Block::Failed { .. }))
    {
        binary.keep();
    }
    drop(all);
    match answer_member(&gathered, &spec, shared) {
        Done::Abandoned { .. } if spec.alone => {
            // A binary that could not start once would not start again.
            let not_started = gathered_of(&gathered).not_started.take();
            match not_started {
                Some(how) => Done::Answer {
                    slot: spec.slot,
                    answer: Err(the_binary_did_not_start(&spec.label, &how)),
                    explain: String::new(),
                    notes: String::new(),
                    built: None,
                },
                None => run_alone(&program, &spec, &snapshots, shared),
            }
        }
        done => done,
    }
}

/// Runs the blocks of a member with a `timeout_seconds`, a range at a time,
/// each in the processes [`run_blocks`] makes.
fn run_limited(
    program: &str,
    spec: &MemberSpec,
    gathered: &Gathering,
    snapshots: &[(&str, String)],
) {
    progress::testing(spec.slot.0, &spec.label);
    {
        let mut all = gathered_of(gathered);
        all.handed = all.blocks.len();
        all.running += 1;
    }
    for &range in &spec.ranges {
        let mut notes = String::new();
        let ran = run_blocks(
            program,
            spec.limit,
            range,
            &spec.seed(),
            snapshots,
            &mut notes,
        );
        let mut all = gathered_of(gathered);
        match ran {
            Ok(Verdicts::Blocks(mine)) => {
                all.verdicts.extend((range.0..).zip(mine));
                all.notes.push((range.0, notes));
            }
            Ok(Verdicts::TimedOut) => {
                all.timed_out = true;
                all.notes.push((range.0, notes));
            }
            _ => all.failed = true,
        }
        if all.failed || all.timed_out {
            break;
        }
    }
    let mut all = gathered_of(gathered);
    all.running = all.running.saturating_sub(1);
}

/// The member's answer, from whichever of its jobs finishes last.
fn answer_member(gathered: &Gathering, spec: &MemberSpec, shared: &Shared) -> Done {
    // Nothing waits once [`run_member`] has run: blocks are only ever handed
    // out, and a failure or a timeout stays.
    let mut all = gathered_of(gathered);
    if all.answered || all.running > 0 {
        return Done::Progress;
    }
    all.answered = true;
    all.notes.sort_by_key(|(i, _)| *i);
    let notes: String = all.notes.iter().map(|(_, n)| n.as_str()).collect();
    if all.timed_out {
        let answer = Err(spec.on_timeout.clone());
        return Done::Answer {
            slot: spec.slot,
            answer,
            explain: String::new(),
            notes,
            built: linked_of(spec),
        };
    }
    if all.failed {
        return Done::Abandoned {
            slots: vec![spec.slot],
            explain: String::new(),
        };
    }
    all.verdicts.sort_by_key(|(i, _)| *i);
    let mut cases = recorded(
        shared,
        &spec.key,
        &spec.tests,
        all.verdicts.iter().map(|(_, block)| block),
        spec.build,
    );
    keep_cases(
        shared,
        spec,
        all.verdicts.iter().map(|(_, block)| block),
        &all.served,
    );
    for (case, served) in cases.iter_mut().zip(&all.served) {
        if *served {
            case.provenance = Provenance::Cache;
        }
    }
    Done::Answer {
        slot: spec.slot,
        answer: Ok(Ran {
            cases,
            skipped: spec.skipped.clone(),
            roots: spec.roots.clone(),
            build: spec.build,
        }),
        explain: String::new(),
        notes,
        built: linked_of(spec),
    }
}

/// The environment variable that makes a native test binary ask for each
/// block it runs ([`run_pulled`]). `cli/runtime/testing.rs` is the other half.
const PULL: &str = "BURI_TEST_PULL";

/// A command native test processes start under, such as a Valgrind tool:
/// its words, split on whitespace, then the test binary and its arguments,
/// as cargo's `runner`. Only a build with the `test-hooks` feature reads it,
/// so the e2e harness can check what a test process does under a tool.
#[cfg(feature = "test-hooks")]
const RUNNER: &str = "BURI_TEST_RUNNER";

/// [`RUNNER`]'s command, when one is set.
#[cfg(feature = "test-hooks")]
fn runner() -> Option<String> {
    std::env::var(RUNNER).ok().filter(|r| !r.trim().is_empty())
}

#[cfg(not(feature = "test-hooks"))]
fn runner() -> Option<String> {
    None
}

/// Watches `pid`, a native test process just started, for being idle
/// ([`crate::parallel::aside_while_idle`]), unless it's [`RUNNER`]'s: a
/// runner that only waits on the test binary is never runnable, so its job
/// would be set aside while the binary runs, and more test processes would
/// run at once than the pool is wide.
fn aside_unless_runner(pid: u32) -> Option<crate::parallel::Aside> {
    runner()
        .is_none()
        .then(|| crate::parallel::aside_while_idle(pid))
}

/// The command that starts `program`, a native test binary: under
/// [`RUNNER`] when it is set, and as is otherwise.
fn test_process(program: &str) -> Option<std::process::Command> {
    if let Some(runner) = runner() {
        let mut words = runner.split_whitespace();
        let mut cmd = crate::build::spawn::command(words.next()?)?;
        cmd.args(words).arg(crate::build::spawn::resolve(program)?);
        return Some(cmd);
    }
    crate::build::spawn::command(program)
}

/// What one process [`run_pulled`] started reported.
enum Pulled {
    /// A verdict for every block it was handed, and the heap check's receipt,
    /// if it printed one.
    Ran {
        verdicts: Vec<(usize, Block)>,
        notes: String,
    },
    /// It ended in a way that is no verdict on a block: see [`Verdicts`].
    Broken,
    /// It ended before reaching a block, and this is how.
    NotStarted(String),
}

/// Runs one process of a member's binary, handing it the member's waiting
/// blocks one at a time until none is left or the process ends.
///
/// The process asks for a block before each one it holds none for
/// (`cli/runtime/testing.rs`'s `handed_this`), and asking again means the block
/// it held returned. Closing its input says nothing is left. A block that
/// aborts ends the process, and the caller starts another for the blocks still
/// waiting, so a failure costs one launch, as it does in [`run_blocks`].
///
/// The verdicts are the same facts [`run_blocks`] reads: the block a failure
/// line names, or, for a process that died without one, the block it held if
/// that block never wrote its `left` line.
fn run_pulled(
    program: &str,
    spec: &MemberSpec,
    gathered: &Gathering,
    snapshots: &[(&str, String)],
) -> Pulled {
    use std::io::BufRead as _;
    progress::testing(spec.slot.0, &spec.label);
    let _phase = crate::profile::enter(crate::profile::Phase::Run);
    let Some(mut cmd) = test_process(program) else {
        return Pulled::Broken;
    };
    cmd.env(RESUME, "0").env(PULL, "1").env(SEED, spec.seed());
    for (name, value) in snapshots {
        cmd.env(name, value);
    }
    // Forwarded for `execute`'s reason.
    for name in HEAP_CHECK {
        if let Some(value) = std::env::var_os(name) {
            cmd.env(name, value);
        }
    }
    let started = crate::build::launcher::start(&cmd, true);
    let Ok((child, streams)) = started else {
        return Pulled::Broken;
    };
    crate::build::counted::add(crate::build::counted::Count::TestProcesses);
    let (mut input, reading_err, output) = pipes(streams);
    // Watched from its first block rather than its launch: a binary just
    // written waits on the system's check before it runs, and a job let go
    // then would start a schedule that depends on how long that took.
    let mut idle = None;
    let mut verdicts: Vec<(usize, Block)> = Vec::new();
    let mut reached = false;
    let mut held: Option<usize> = None;
    // Where in the member the block last handed over is.
    let mut last: Option<usize> = None;
    let mut returned = false;
    let mut asked = false;
    // A block was handed over and never reported before the next was asked for.
    let mut dropped = false;
    let mut took: Option<u64> = None;
    let mut noted: Option<Noted> = None;
    let lines = std::io::BufReader::new(output)
        .lines()
        .map_while(Result::ok);
    for value in lines.filter_map(|line| crate::json::parse(&line).ok()) {
        if value.get("started").is_some() {
            reached = true;
            gathered_of(gathered).started = true;
            gathered.changed.notify_all();
            idle = aside_unless_runner(child.id());
        } else if value.get("next").is_some() {
            asked = true;
            if let Some(block) = held.take() {
                if returned {
                    verdicts.push((block, Block::Passed { ns: took.take() }));
                } else {
                    dropped = true;
                }
            }
            // Nothing is claimed once the input is closed.
            match input
                .as_mut()
                .and_then(|pipe| Some((gathered_of(gathered).claim(last)?, pipe)))
            {
                Some(((block, at), pipe)) => {
                    last = Some(at);
                    // `tests` has an entry for each of the member's blocks.
                    let name = spec.tests.get(at).map_or("", |(name, _)| name.as_str());
                    crate::build::counted::handed(&spec.label, name);
                    // A write to a process that has just died fails, and
                    // its status below says how it ended.
                    let _ = writeln!(pipe, "{block}");
                    let _ = pipe.flush();
                    held = Some(block);
                    returned = false;
                    took = None;
                    #[cfg(feature = "test-hooks")]
                    HANDED.raised();
                }
                None => {
                    input = None;
                    #[cfg(feature = "test-hooks")]
                    DRAINED.held();
                }
            }
        } else if text_of(&value, "message").is_some() {
            noted = noted_of(&value);
        } else if value.get("left").is_some() && held.is_some() && index_of(&value, "i") == held {
            charge_walked(&value);
            returned = true;
            took = nanoseconds_of(&value);
        }
    }
    drop(input);
    drop(idle);
    let status = child.wait();
    let stderr = reading_err.join().unwrap_or_default();
    let Some(status) = status
        .ok()
        .filter(|status| status.code() != Some(HEAP_CHECK_STATUS))
    else {
        return Pulled::Broken;
    };
    let mut notes = String::new();
    if let Some(line) = heap_check_said(&stderr) {
        notes.push_str(line);
        notes.push('\n');
    }
    // A block with no `left` line has no result, so the member runs alone, where
    // the blocks that said nothing are named.
    if dropped {
        return Pulled::Broken;
    }
    if status.success() {
        if !asked || (held.is_some() && !returned) {
            return Pulled::Broken;
        }
        verdicts.extend(held.map(|block| (block, Block::Passed { ns: took })));
        return Pulled::Ran { verdicts, notes };
    }
    if !reached {
        return Pulled::NotStarted(how_it_ended(&status, &stderr));
    }
    let Some(block) = held else {
        return Pulled::Broken;
    };
    let failed = match noted {
        Some(n) if n.at == block => Block::Failed {
            message: n.message,
            diff: n.diff,
            order: n.order,
            site: n.site,
            ns: n.ns,
        },
        _ if !returned => Block::Failed {
            message: how_it_ended(&status, &stderr),
            diff: None,
            order: None,
            site: None,
            ns: None,
        },
        _ => return Pulled::Broken,
    };
    verdicts.push((block, failed));
    Pulled::Ran { verdicts, notes }
}

/// Where `binary` runs, under `root`, for its record.
fn ran_at(root: &std::path::Path, binary: &actions::TestBinary) -> std::path::PathBuf {
    binary
        .path()
        .strip_prefix(root)
        .map(std::path::Path::to_path_buf)
        .unwrap_or_default()
}

/// The record of a member's place in a binary this run linked.
fn linked_of(spec: &MemberSpec) -> Option<Built> {
    let (link, sheet, at) = spec.remember.as_ref()?;
    Some(Built::Linked(Box::new(Linked {
        link: link.clone(),
        at: at.clone(),
        sheet: sheet.to_string(),
        paints: spec.paints,
        skipped: spec.skipped.clone(),
        ranges: spec.ranges.clone(),
        roots: spec.roots.clone(),
        prints: spec.prints.clone(),
    })))
}

/// Each of a program's tests with the member that owns it, in block order.
///
/// The program keeps only those tests: a test in a module that is no member's
/// test source is none of the batch's suites', so it is not run.
fn selected_of(program: &mut monomorphize::Program, info: &BatchInfo) -> Vec<Selected> {
    let mut selected = Vec::new();
    retain_tests(program, |test| {
        info.owner_of(&test.module)
            .map(|owner| {
                selected.push(Selected {
                    owner,
                    name: test.name.clone(),
                    module: test.module.clone(),
                    func: test.func.func(),
                });
            })
            .is_some()
    });
    selected
}

/// Keeps the tests a program is rooted at that `keep` answers yes for.
fn retain_tests(
    program: &mut monomorphize::Program,
    keep: impl FnMut(&monomorphize::TestEntry) -> bool,
) {
    match &mut program.roots {
        monomorphize::ProgramRoots::Tests(tests) => tests.retain(keep),
        monomorphize::ProgramRoots::Main(_) => {}
    }
}

/// One test block of a batch: the member that owns it, its title and module,
/// and the function it is.
struct Selected {
    owner: usize,
    name: String,
    module: String,
    func: FuncIdx,
}

/// Some of a batch's members, which share one binary.
struct Group {
    /// Positions in the batch's member list, in that list's order.
    members: Vec<usize>,
    /// The members whose tests take a snapshot.
    painters: Vec<usize>,
    /// Whether the members' tests reach each function of the batch's program.
    reaches: Dense<FuncIdx, bool>,
}

/// The most code one batched test binary may hold, in bytes, by default.
///
/// macOS cannot load an executable of about two gigabytes: dyld reports
/// `Library not loaded: libSystem.B.dylib`, intermittently from 1.96 GB and
/// always at 2.09 GB, and every test in the binary fails.
///
/// 128 MB is far below that, and it is about speed and memory. Groups build side
/// by side, so a gigabyte group was the slowest build in the pass, and it doubled
/// peak memory: 22 GB against 12 GB on an 80-suite repository, for no faster run.
const BATCH_BYTES: u64 = 128 * 1024 * 1024;

/// The environment variable that replaces [`BATCH_BYTES`].
const BATCH_BYTES_VARIABLE: &str = "BURI_TEST_BATCH_BYTES";

/// The most code one batched test binary may hold: `BURI_TEST_BATCH_BYTES`
/// where it is set to a number, and [`BATCH_BYTES`] otherwise.
fn batch_limit() -> u64 {
    std::env::var(BATCH_BYTES_VARIABLE)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(BATCH_BYTES)
}

/// Machine code per node of a function's tree, in bytes.
///
/// Measured rather than derived. A debug test binary of 42 suites from the
/// repository the limit was set against was 2.18 GB, for 11.9 million nodes of
/// monomorphized tree in the functions its tests reach: 183 bytes a node. This
/// rounds up.
const BYTES_PER_NODE: u64 = 192;

/// Divides a batch's members between binaries.
///
/// Once their tags allow it, only size stops two suites from sharing a
/// binary: a binary's code has a size past which it cannot be loaded
/// ([`batch_limit`]). Where a suite paints doesn't matter. Each member runs in
/// processes of its own, each handed that member's snapshot directory
/// ([`snapshot_env`]), so suites that paint into different packages share a
/// binary and its code is compiled once.
///
/// First fit, largest suite first, so the division is a function of the
/// repository rather than of anything this run happened to do. A group's size
/// is the code its members reach between them, each function counted once,
/// which is what its binary will hold. A suite larger than the limit on its own
/// is a group of one, which is what it would have been without batching.
///
/// Largest first, because code two groups both reach is compiled twice. Placed
/// in the batch's order, small suites filled the first groups before the large
/// ones arrived, and on a 106-suite repository the groups held 32% more code
/// than the suites reach between them. Largest first, 21%.
///
/// `members` is the number of members in the batch.
fn groups_of(
    members: usize,
    program: &monomorphize::Program,
    selected: &[Selected],
    limit: u64,
) -> Vec<Group> {
    // Each function's callees, and the machine code it is likely to become:
    // an estimate, taken before the middle end and the backend have run,
    // because it decides which suites share a binary and so has to be known
    // before any of them is compiled. Inlining moves code between functions
    // without changing how much there is by much, so a count of the tree's
    // nodes is a fair measure.
    let ids: Vec<FuncIdx> = program.funcs.ids().collect();
    let (callees, bytes): (Vec<Vec<FuncIdx>>, Vec<u64>) =
        crate::parallel::map_items(&ids, |_, &f| {
            let (callees, nodes) = crate::compiler::middle::dce::callees_and_nodes(program, f);
            (callees, nodes.saturating_mul(BYTES_PER_NODE))
        })
        .into_iter()
        .unzip();
    let callees: Dense<FuncIdx, Vec<FuncIdx>> = callees.into_iter().collect();
    let bytes: Dense<FuncIdx, u64> = bytes.into_iter().collect();

    // What each member reaches from its own test blocks. `seen` holds the
    // last member that reached each function, so one table serves them all.
    let mut seen: Dense<FuncIdx, usize> = program.funcs.map(|_| usize::MAX);
    let mut reach = |member: usize| -> Vec<FuncIdx> {
        let mut work: Vec<FuncIdx> = selected
            .iter()
            .filter(|s| s.owner == member)
            .map(|s| s.func)
            .collect();
        let mut out = Vec::new();
        while let Some(f) = work.pop() {
            let s = seen.get_mut(f);
            if *s != member {
                *s = member;
                out.push(f);
                work.extend(callees.get(f).iter().copied());
            }
        }
        out
    };

    // Each member with what it reaches, largest first, and in the batch's
    // order among equals.
    let mut order: Vec<(u64, usize, Vec<FuncIdx>)> = (0..members)
        .map(|member| {
            let reached = reach(member);
            let size = reached
                .iter()
                .map(|&f| *bytes.get(f))
                .fold(0u64, u64::saturating_add);
            (size, member, reached)
        })
        .collect();
    order.sort_by_key(|&(size, member, ..)| (std::cmp::Reverse(size), member));
    let mut groups: Vec<(Group, u64)> = Vec::new();
    for (_, member, reached) in order {
        let paints = reached
            .iter()
            .any(|&f| program.funcs.get(f).intrinsic_key() == Some(PAINT_KEY));
        let added = |held: &Dense<FuncIdx, bool>| -> u64 {
            reached
                .iter()
                .filter(|&&f| !*held.get(f))
                .map(|&f| *bytes.get(f))
                .fold(0u64, u64::saturating_add)
        };
        let fits = groups
            .iter_mut()
            .find(|(group, size)| size.saturating_add(added(&group.reaches)) <= limit);
        let mut fresh: Option<(Group, u64)> = None;
        {
            let (group, size) = match fits {
                Some((group, size)) => (group, size),
                None => {
                    let (group, size) = fresh.insert((
                        Group {
                            members: Vec::new(),
                            painters: Vec::new(),
                            reaches: program.funcs.map(|_| false),
                        },
                        0,
                    ));
                    (group, size)
                }
            };
            *size = size.saturating_add(added(&group.reaches));
            for &f in &reached {
                *group.reaches.get_mut(f) = true;
            }
            group.members.push(member);
            if paints {
                group.painters.push(member);
            }
        }
        groups.extend(fresh);
    }
    let mut groups: Vec<Group> = groups.into_iter().map(|(group, _)| group).collect();
    for group in &mut groups {
        group.members.sort_unstable();
        group.painters.sort_unstable();
    }
    groups.sort_by_key(|group| group.members.first().copied());
    groups
}

/// What a native test binary said about the block that ended it.
struct Noted {
    at: usize,
    message: String,
    diff: Option<Diff>,
    /// The order sentence the runtime assembled, where the block scheduled
    /// anything. `cli/runtime/testing.rs`'s `task_order_note` writes it and
    /// `note_failure` puts it on the line; this is the field it arrives in.
    order: Option<String>,
    /// See [`Case::site`].
    site: Option<String>,
    /// How long the block ran before it aborted.
    ns: Option<u64>,
}

/// The line a native test binary writes when a block aborts.
///
/// The last object on standard output that carries a message, because the
/// process writes one and then stops; reading the last rather than the first
/// means a suite that somehow produced two is reported by the one that ended
/// it.
fn noted_failure(stdout: &str) -> Option<Noted> {
    // The last object **carrying a message**: the stream also holds one line
    // per block that returned, and those carry an index and nothing else
    // (`cli/runtime/testing.rs`'s `note_left`). A block that aborted writes its
    // line after them, so the last message is still this process's failure.
    let line = lines_of(stdout)
        .rev()
        .find(|line| text_of(line, "message").is_some())?;
    noted_of(&line)
}

/// One failure line, read.
fn noted_of(line: &Value) -> Option<Noted> {
    Some(Noted {
        at: index_of(line, "i")?,
        message: text_of(line, "message").unwrap_or_default(),
        diff: diff_of(line),
        order: text_of(line, "order"),
        site: text_of(line, "site"),
        ns: nanoseconds_of(line),
    })
}

/// Both rendered values of a failed comparison. Half a diff is no diff: one
/// side alone is not something the other can be printed against.
fn diff_of(value: &Value) -> Option<Diff> {
    Some(Diff {
        actual: text_of(value, "actual")?,
        expected: text_of(value, "expected")?,
    })
}

/// Attaches each case to the source location of the test it names.
///
/// By title *and module*. Two files of one suite may use one title — that is
/// legal, and each reports its own failure at its own line — so a match on the
/// title alone gives the second file's failure the first file's location, in
/// the first file. Two tests sharing a title inside one file cannot arise:
/// `duplicate-test` refuses them before anything is compiled.
fn locate(session: &Session, roots: &[Root], cases: &mut [Case]) {
    for c in cases.iter_mut() {
        // A runner's record is of a test it was handed ([`cases_of`]), and a
        // test block has a place.
        let test = roots
            .iter()
            .find(|t| (&t.name, &t.module) == (&c.name, &c.module));
        let site =
            (c.site.as_deref()).and_then(|s| site_location(session, s, test.map(|t| t.span.file)));
        c.location = site.or_else(|| {
            test.filter(|t| !t.span.is_none()).map(|t| {
                let f = session.map.get(t.span.file);
                let (line, col) = f.line_col(t.span.start);
                format!("{}:{line}:{col}", f.name)
            })
        });
    }
}

/// An assertion's site, the number `middle::monomorphize::assertion_site`
/// makes, as `<file>:<line>:<col>` in the file as it is now. The site names
/// the call's node in the file's syntax tree, which a comment or whitespace
/// edit since the build does not move. A short site is in `test_file`, the
/// failing test's; a long one is in the one file with its module tag, or
/// nowhere.
fn site_location(session: &Session, site: &str, test_file: Option<FileId>) -> Option<String> {
    use crate::parsing::flat::{ExprId, Kind};
    let site: u64 = site.parse().ok()?;
    let (tag, node) = (site >> 32, ExprId(site as u32));
    let read;
    let f = if tag == 0 {
        session.map.get(test_file?)
    } else {
        let mut tagged = session
            .map
            .entries()
            .filter(|(_, f)| monomorphize::module_tag(&format!("//{}", f.name)) == tag);
        match tagged.next() {
            Some((_, f)) => tagged.next().is_none().then_some(f)?,
            None => {
                read = declared_file(session, tag)?;
                read.0.get(read.1)
            }
        }
    };
    let tree = crate::parsing::parser::parse(&f.text, FileId::NONE)
        .module
        .tree;
    let call = tree.nodes().get(node.index()).map(|n| n.kind) == Some(Kind::Call);
    let (line, col) = f.line_col(call.then(|| tree.span(node).start)?);
    Some(format!("{}:{line}:{col}", f.name))
}

/// The one file a package declares whose module tag is `tag`, read from
/// disk.
///
/// A build the cache recalled loaded only the suite's own test files, so a
/// site in another module of the repository has no loaded file to name it.
fn declared_file(session: &Session, tag: u64) -> Option<(SourceMap, FileId)> {
    let ws = &session.workspace;
    let declared = ws.ids().flat_map(|id| {
        let dir = &ws.package(id).dir;
        ws.declared_sources(id)
            .into_iter()
            .map(move |s| dir.join(s))
    });
    let mut tagged =
        declared.filter(|p| monomorphize::module_tag(&format!("//{}", ws.rel_of(p))) == tag);
    let path = tagged.next().filter(|_| tagged.next().is_none())?;
    let mut map = SourceMap::default();
    let id = map.load(&ws.rel_of(&path), &path).ok()?;
    Some((map, id))
}

/// The diagnostic a suite that ran past its own `timeout_seconds` gets.
fn timed_out(session: &Session, target: TargetId, suite: &Suite) -> Diagnostics {
    let mut diagnostics = Diagnostics::new();
    let (seconds, span) =
        (suite.timeout_seconds.as_ref()).map_or((0, suite.span), |t| (t.value, t.span));
    diagnostics.push(
        Diagnostic::templated("test-timeout", span)
            .with_bind("target", session.workspace.label(target))
            .with_bind("seconds", seconds.to_string()),
    );
    diagnostics.at_run()
}

/// The diagnostic a suite whose binary failed the runtime's heap check gets.
///
/// **A leak is the toolchain's bug and not the suite's**, which is why this
/// says so rather than pointing at a test: the blocks a program allocates are
/// released by code `middle::rc` inserted, and a block that outlived the
/// program means that pass got the count wrong. `line` is the runtime's own
/// sentence — how many blocks, how many bytes, or which reference operation
/// reached a freed one — because the number is what a report needs and this
/// process has no better words for it.
fn heap_check_failed(label: &str, line: &str) -> Diagnostics {
    let mut diagnostics = Diagnostics::new();
    diagnostics.push(
        Diagnostic::error(
            Span::NONE,
            format!("the test binary for {label} failed the heap check: {line}"),
        )
        .with_fix(
            "this is a toolchain bug rather than a bug in the suite: a program's memory is \
             released by code the compiler inserted. Please report it with the suite that \
             provoked it",
        ),
    );
    diagnostics.at_run()
}

/// The diagnostic a suite gets whose binary died with every block of it already
/// reported.
///
/// **Against the suite and not against a test**, for [`heap_check_failed`]'s
/// reason: every block ran and said so, so there is no test whose behaviour
/// this is. What is left is a program that could not get out of its own `main`
/// — a static initialiser after the last block, or the way out through `exit` —
/// and naming a passing test for it is what this whole path exists to stop.
fn the_binary_died(label: &str, how: &str) -> Diagnostics {
    let mut diagnostics = Diagnostics::new();
    diagnostics.push(
        Diagnostic::error(
            Span::NONE,
            format!("the test binary for {label} ran every block and then died: {how}"),
        )
        .with_fix(
            "this is a toolchain bug rather than a bug in the suite: every test in it \
             finished. Please report it with the suite that provoked it",
        ),
    );
    diagnostics.at_run()
}

/// The diagnostic a suite gets whose binary ended before its first block.
///
/// Against the suite, for [`the_binary_died`]'s reason: no test ran, so no test
/// is to blame. `how` is what the process said on its way out, which for a
/// binary the operating system would not load is the loader's own sentence.
fn the_binary_did_not_start(label: &str, how: &str) -> Diagnostics {
    let mut diagnostics = Diagnostics::new();
    diagnostics.push(
        Diagnostic::error(
            Span::NONE,
            format!("the test binary for {label} could not start: {how}"),
        )
        .with_fix(
            "no test in it ran. If the message is the loader's, the binary may be too large \
             to load; otherwise this is a toolchain bug, so please report it with the suite \
             that provoked it",
        ),
    );
    diagnostics.at_run()
}

/// The diagnostic a suite gets whose binary exited without a result for some of
/// its tests, which are `names`.
///
/// Against the suite, for [`the_binary_died`]'s reason, but naming the tests,
/// because they are the ones nobody can say anything about.
fn the_binary_said_nothing(label: &str, names: &[&str]) -> Diagnostics {
    let quoted: Vec<String> = names.iter().map(|n| format!("\"{n}\"")).collect();
    let mut diagnostics = Diagnostics::new();
    diagnostics.push(
        Diagnostic::error(
            Span::NONE,
            format!(
                "the test binary for {label} gave no result for {}",
                quoted.join(", ")
            ),
        )
        .with_fix(
            "it exited without reporting these tests, so they did not run to a verdict. \
             This is a toolchain bug, so please report it with the suite that provoked it",
        ),
    );
    diagnostics.at_run()
}

enum Execution {
    Finished(std::process::Output),
    TimedOut,
}

/// Runs the test binary, killing it if the suite declared a `timeout_seconds`
/// and it runs past one.
///
/// A test cannot block on I/O — every effect it can reach is one the runner
/// supplied — so the only way to run forever is a loop with no exit, and the
/// only thing to do about one is to stop it. The wait blocks until the
/// process ends or the deadline passes ([`crate::build::launcher::finish_within`]),
/// so a long run costs this process nothing while it lasts.
///
/// **The clock starts here, at the spawn.** Compiling and linking the suite
/// happened before this call and are not on the budget, which is what makes
/// `timeout_seconds` a bound on the run rather than on the build — a suite's
/// budget does not have to be re-argued because a machine got slower at
/// compiling. What the budget does cover, besides the tests, is what the
/// machine charges to start a process: a fork, an exec, and on macOS the
/// validation of a binary that was just written. That is hundreds of
/// milliseconds on a loaded machine, so a declared budget is a bound with room
/// in it rather than a measurement of the work.
///
/// The command comes from `build/spawn.rs` rather than from
/// `Command::new(js_runtime())`, which is the whole of what distinguishes an
/// action's process from any other: an explicit environment and a frozen clock,
/// so that the same suite produces the same record on a machine set to a
/// different time zone.
fn execute(
    program: &str,
    module: Option<&std::path::Path>,
    limit: Option<u32>,
    env: &[(&str, &str)],
) -> std::io::Result<Execution> {
    let _phase = crate::profile::enter(crate::profile::Phase::Run);
    // A module is JavaScript's to run, and a binary without one is native.
    let started = if module.is_some() {
        crate::build::spawn::command(program)
    } else {
        test_process(program)
    };
    let Some(mut cmd) = started else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("`{program}` is not on PATH"),
        ));
    };
    if let Some(module) = module {
        crate::build::js_stack::engine(&mut cmd, program);
        crate::build::spawn::pass_ignored_signals(cmd.arg(module));
    }
    // Added to the explicit environment `spawn::command` built rather than
    // instead of it: what the runner tells a test binary is one more input to
    // the action, and everything else about the process — the frozen clock, the
    // rest of the environment — is unchanged by there being one.
    for (name, value) in env {
        cmd.env(name, value);
    }
    // The heap check, forwarded from this process rather than invented here.
    // `HEAP_CHECK`'s own comment is the argument; the shape of it is that a
    // harness — or a person — says `BURI_RT_HEAP_CHECK=1 buri test` and the
    // binary that runs the blocks is the process that answers.
    for name in HEAP_CHECK {
        if let Some(value) = std::env::var_os(name) {
            cmd.env(name, value);
        }
    }
    // Its input is this process's own.
    let (child, streams) = crate::build::launcher::start(&cmd, false)?;
    crate::build::counted::add(crate::build::counted::Count::TestProcesses);
    let _idle = if module.is_some() {
        Some(crate::parallel::aside_while_idle(child.id()))
    } else {
        aside_unless_runner(child.id())
    };
    let limit = limit.map(|limit| Duration::from_secs(u64::from(limit)));
    let within = crate::build::launcher::finish_within(child, streams, limit)?;
    Ok(within.map_or(Execution::TimedOut, Execution::Finished))
}

/// The runner's one JSON array of records, as `$run` writes it and as the
/// cache stores it.
///
/// The array is the last line of what the runner wrote, from its first `[`. A
/// record that is not a whole array is no record, so a run cut off part way
/// reads as a run that produced nothing rather than as the tests it got to.
fn parse_results(text: &str) -> Vec<Case> {
    records_of(text)
        .map(|records| cases_in(&records))
        .unwrap_or_default()
}

/// The record array in what a runner wrote, if it wrote one.
fn records_of(text: &str) -> Option<Vec<Value>> {
    let last = text.trim_end().lines().next_back().unwrap_or_default();
    let array = last
        .find('[')
        .and_then(|i| last.get(i..))
        .unwrap_or_default();
    match crate::json::parse(array) {
        Ok(Value::Array(records)) => Some(records),
        _ => None,
    }
}

/// The cases a record array holds.
fn cases_in(records: &[Value]) -> Vec<Case> {
    records
        .iter()
        .map(|record| {
            let error = record.get("error");
            let verdict = if record.get("ok") == Some(&Value::Bool(true)) {
                Verdict::Passed
            } else {
                Verdict::Failed {
                    message: error
                        .and_then(|e| text_of(e, "message"))
                        .unwrap_or_default(),
                    diff: error.and_then(diff_of),
                    order: text_of(record, "order"),
                }
            };
            Case {
                provenance: Provenance::Ran,
                name: text_of(record, "name").unwrap_or_default(),
                module: text_of(record, "module").unwrap_or_default(),
                verdict,
                location: None,
                site: error.and_then(|e| text_of(e, "site")),
                ns: nanoseconds_of(record),
            }
        })
        .collect()
}

/// A test's title, as one quoted line.
///
/// The report is one line per `FAIL`, which is what makes it greppable, and a
/// title is whatever somebody typed between the quotes. A `"` in one would
/// close the quoting and a newline would end the line, so both are escaped —
/// the rendering is the source syntax the title was written in. So is any
/// other control character, which a terminal would act on rather than show.
fn quote_title(name: &str) -> String {
    format!("\"{}\"", escaped(name).replace('"', "\\\""))
}

/// A test's title with its backslashes and control characters escaped, so it
/// stays on one line and a terminal shows it rather than acts on it.
fn escaped(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{{{:x}}}", u32::from(c))),
            c => out.push(c),
        }
    }
    out
}

/// A failure message, indented under the `FAIL` line it belongs to.
///
/// Every line, not just the first: a message spanning lines whose second line
/// is flush left reads as the report having ended, and an abort message is free
/// to span lines.
fn indented(message: &str) -> String {
    message
        .split('\n')
        .map(|l| format!("  {l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Output names the target, the file, and the test (TESTING.md, "Running").
fn report_failure(
    session: &Session,
    target: TargetId,
    c: &Case,
    message: &str,
    diff: Option<&Diff>,
    order: Option<&str>,
    out: &mut Out,
) {
    let label = session.workspace.label(target);
    let file = c.module.trim_start_matches("//");
    let file = file
        .strip_prefix(&session.workspace.package(target.package).path)
        .unwrap_or(file);
    let file = file.trim_start_matches('/');
    // No `.buri` appended: a module path is the file, so the name is already
    // on it. Gluing one on produced `test/cents.buri.buri`, which this line
    // did and which the goldens had recorded.
    out.line(&format!("FAIL {label}  {file}  {}", quote_title(&c.name)));
    out.line(&indented(message));
    if let Some(d) = diff {
        out.line(&format!("    actual:   {}", d.actual));
        out.line(&format!("    expected: {}", d.expected));
    }
    // After the values and before the location, which is the order the three
    // answer a reader's questions: *what went wrong*, *between which two
    // values*, and *what would have to be true to see it again*. The location
    // stays last because it is the line the editor jumps to.
    //
    // Indented like the message rather than like the diff: it is a sentence
    // about this failure, not a third side of the comparison.
    if let Some(note) = order {
        out.line(&indented(note));
    }
    // Only a passing verdict is served from the cache, unlocated.
    c.location
        .iter()
        .for_each(|loc| out.line(&format!("  --> {loc}")));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A suite's bundle is copied once into the script that runs it: the
    /// script is sized for the bundle, the seed line, the clock and the
    /// driver before any of them goes in, so none of them grows it. Growing
    /// it copied the whole bundle again, on a heap where it couldn't grow in
    /// place. The whole-run half is every JavaScript suite `buri test` runs.
    #[test]
    fn a_bundle_is_copied_once_into_its_script() {
        let bundle = "x".repeat(100_000);
        let script = bundle_source(&bundle, 7, "driver();");
        let clock = crate::build::spawn::FIXED_CLOCK_JS;
        assert_eq!(script, format!("{bundle}\n$t.seed=7n;\n{clock}driver();"));
        assert_eq!(script.capacity(), script.len());
    }

    /// A recorded span read back after a comment edit: an end in a token moves
    /// with it, an end between tokens moves with it while the text there stays
    /// the same, and is a miss once that text changed.
    ///
    /// The whole-run half is `build::monorepo`'s comment edit above a failure.
    /// The text between tokens is here because which spans end there is a
    /// detail of the front end, which an end-to-end test doesn't assert.
    #[test]
    fn a_recorded_span_follows_its_tokens_and_misses_on_changed_text_between_them() {
        let dir = std::env::temp_dir().join(format!("buri-anchors-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let before = "fn f(): Int { 1 } // one\n";
        let mut map = crate::diagnostics::SourceMap::new();
        let file = map.add("a.buri", dir.join("a.buri"), before.to_string());
        // `1`, and from the `}` to inside the comment after it.
        let token = Span::new(file, 14, 15);
        let between = Span::new(file, 16, 20);
        let mut out = Vec::new();
        let mut anchors = Anchors::default();
        anchors.put(&mut out, &map, token);
        anchors.put(&mut out, &map, between);

        let read = |after: &str| {
            let _ = std::fs::write(dir.join("a.buri"), after);
            let mut map = crate::diagnostics::SourceMap::new();
            let mut r = crate::commands::lint_cache::Reader::after(b"", &out).expect("a reader");
            let mut anchors = Anchors::default();
            let token = anchors
                .read(&mut r, &mut map, &dir)
                .map(|s| (s.start, s.end));
            let between = anchors
                .read(&mut r, &mut map, &dir)
                .map(|s| (s.start, s.end));
            (token, between)
        };
        let moved = "// above\nfn f(): Int {   1 } // one\n";
        assert_eq!(read(moved), (Some((25, 26)), Some((27, 31))));
        let reworded = "// above\nfn f(): Int { 1 }   // one\n";
        assert_eq!(read(reworded), (Some((23, 24)), None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Which block a process that said nothing died in, off the `left` lines
    /// the blocks that finished wrote.
    ///
    /// The whole-process half of this is
    /// `repositories/testing/a_binary_that_dies_mid_suite`, where a real binary
    /// really is killed. Here because the *last* row is the one no program can
    /// be asked for on purpose: a binary that ran every block and died anyway
    /// has no block to blame, and what the runner does with that is report it
    /// against the suite rather than invent a fourth verdict for a suite of
    /// three tests.
    #[test]
    fn a_dead_process_is_blamed_on_the_block_that_never_finished() {
        let left = |indices: &[usize]| {
            indices
                .iter()
                .map(|i| format!("{{\"i\":{i},\"left\":1}}\n"))
                .collect::<String>()
        };
        // Nothing finished: the block it was told to start at.
        assert_eq!(died_after("", 0, 3), Some(0));
        assert_eq!(died_after("", 2, 3), Some(2));
        // The first two finished, so it died in the third.
        assert_eq!(died_after(&left(&[0, 1]), 0, 3), Some(2));
        // A resumed process, whose earlier blocks are somebody else's verdict.
        assert_eq!(died_after(&left(&[1]), 1, 3), Some(2));
        // A block that ran more than once writes a line per run.
        assert_eq!(died_after(&left(&[0, 0, 0]), 0, 3), Some(1));
        // Every block finished, and the process died outside all of them.
        assert_eq!(died_after(&left(&[0, 1, 2]), 0, 3), None);
        // A failure line is not a `left` line, and does not count as one.
        assert_eq!(
            died_after("{\"i\":0,\"message\":\"boom\"}\n", 0, 3),
            Some(0)
        );
    }

    /// A failure line is read past the `left` lines around it, and a process
    /// that wrote only `left` lines noted no failure at all.
    #[test]
    fn a_noted_failure_is_the_last_line_carrying_a_message() {
        let stdout = "{\"i\":0,\"left\":1}\n{\"i\":1,\"message\":\"boom\"}\n";
        let noted = noted_failure(stdout).expect("the failure");
        assert_eq!(noted.at, 1);
        assert_eq!(noted.message, "boom");
        assert!(noted_failure("{\"i\":0,\"left\":1}\n{\"i\":1,\"left\":1}\n").is_none());
        assert!(noted_failure("").is_none());
    }

    /// One line per `FAIL`, whatever the title holds.
    #[test]
    fn a_title_is_printed_as_the_quoted_string_it_was_written_as() {
        assert_eq!(quote_title("plain"), "\"plain\"");
        assert_eq!(quote_title("say \"hi\""), "\"say \\\"hi\\\"\"");
        assert_eq!(quote_title("two\nlines"), "\"two\\nlines\"");
        assert_eq!(quote_title("a\\b\tc"), "\"a\\\\b\\tc\"");
        assert_eq!(quote_title("ring\u{7}\u{1b}"), "\"ring\\u{7}\\u{1b}\"");
        for title in ["plain", "say \"hi\"", "two\nlines", "a\\b\tc", "ring\u{7}"] {
            assert_eq!(
                quote_title(title).lines().count(),
                1,
                "{title:?} broke the line"
            );
        }
    }

    /// A message is part of the report, so all of it is indented under the
    /// `FAIL` line — a flush-left second line reads as the report ending.
    #[test]
    fn every_line_of_a_message_is_indented() {
        assert_eq!(indented("one"), "  one");
        assert_eq!(indented("a\nb\nc"), "  a\n  b\n  c");
        assert_eq!(indented("a\n\nb"), "  a\n  \n  b");
    }

    /// A native gap names **every** key it found, not a count
    /// (buri-lang/buri#199): a run refused for a gap should be able to show the
    /// whole gap, and the message is what the `--error-format=json` output
    /// carries, so listing them here fixes both surfaces at once.
    #[test]
    fn a_backend_gap_lists_every_missing_key() {
        let keys = vec![
            "number.I64.toI32".to_string(),
            "number.U32.toChar".to_string(),
            "z.z".to_string(),
        ];
        let message = &no_body("a suite", "llvm", &keys).message;
        assert!(message.contains("number.I64.toI32"), "{message}");
        assert!(message.contains("number.U32.toChar"), "{message}");
        assert!(message.contains("z.z"), "{message}");
        // The truncation #199 is about — never a count in place of the names.
        assert!(!message.contains("more"), "{message}");
    }

    /// The seed a suite schedules with is a function of its key and of nothing
    /// else.
    ///
    /// Two calls agree, two different keys disagree, and nothing here reads a
    /// clock. A generator in this position would make `Cache::put` store a
    /// record the next run could not have produced.
    #[test]
    fn a_suites_seed_is_its_own_key_and_nothing_else() {
        let one = crate::build::cache::ActionKey::of(b"a suite");
        let two = crate::build::cache::ActionKey::of(b"another suite");
        assert_eq!(seed_of(&one), seed_of(&one));
        assert_ne!(seed_of(&one), seed_of(&two));
        // The first 32 hex digits of the digest, read as a `u128`.
        let front = one.as_str().get(..32).expect("a key is 64 hex digits");
        assert_eq!(seed_of(&one), u128::from_str_radix(front, 16).unwrap());
        // Every key is 64 hex digits by construction (`ActionKey`'s two
        // constructors both hash), so the fallbacks in `seed_of` are unreachable
        // and this is the claim that keeps them so.
        assert_eq!(two.as_str().len(), 64);
        assert!(two.as_str().chars().all(|c| c.is_ascii_hexdigit()));
    }

    /// A native record is read back by the parser that reads a JavaScript one.
    ///
    /// Written as a round trip rather than against a literal, because what has
    /// to hold is that the two producers and the one consumer agree — a record
    /// this file writes and cannot read is a verdict that silently becomes a
    /// suite of no tests.
    #[test]
    fn a_record_this_runner_writes_is_one_it_reads() {
        let diff = Diff {
            actual: String::from("\"a\\tb\""),
            expected: String::from("2"),
        };
        let note = "the tasks completed in the order 0, 2, 1 — replay it with `tasks().seed(1)`";
        let failed = |diff, order: Option<&str>| Block::Failed {
            message: String::from("assert.equal failed"),
            diff,
            order: order.map(str::to_string),
            site: None,
            ns: None,
        };
        let record = Value::Array(vec![
            record_of(
                "a title",
                "//lib/x/test/x",
                &Block::Passed { ns: Some(1_500) },
            ),
            record_of("say \"hi\"", "//lib/x/test/x", &failed(Some(diff), None)),
            record_of("scheduled", "//lib/x/test/x", &failed(None, Some(note))),
        ])
        .to_string();
        let cases = parse_results(&record);
        assert_eq!(cases.len(), 3);
        assert_eq!(cases[0].name, "a title");
        assert_eq!(cases[0].module, "//lib/x/test/x");
        assert!(matches!(cases[0].verdict, Verdict::Passed));
        // A time travels with its verdict, and a block nobody timed has none.
        assert_eq!(cases[0].ns, Some(1_500));
        assert_eq!(cases[1].ns, None);
        // The title's quotes survive the record, and so do the escapes inside
        // a rendered value: `$show` already escaped them, and the record
        // escapes what it is handed.
        assert_eq!(cases[1].name, "say \"hi\"");
        let Verdict::Failed {
            message,
            diff: Some(d),
            order,
        } = &cases[1].verdict
        else {
            panic!("the failing record did not read back as a failure");
        };
        assert_eq!(message, "assert.equal failed");
        assert_eq!(d.actual, "\"a\\tb\"");
        assert_eq!(d.expected, "2");
        // A failure that scheduled nothing carries no order, and that is a
        // *missing* key rather than an empty one: the record of a suite that
        // never says `tasks()` is the bytes it was before this slice.
        assert_eq!(*order, None);
        assert!(!record.contains("\"order\":\"\""));
        // And the two travel independently — an order with no diff is the shape
        // a faulted task produces, which has a message and no pair.
        let Verdict::Failed { diff, order, .. } = &cases[2].verdict else {
            panic!("the scheduled record did not read back as a failure");
        };
        assert!(diff.is_none());
        assert_eq!(order.as_deref(), Some(note));
    }

    /// Each unit holds until rounding would carry it into the next one.
    #[test]
    fn a_time_is_spelled_in_the_unit_its_size_calls_for() {
        assert_eq!(duration(0), "0 µs");
        assert_eq!(duration(412_345), "412 µs");
        assert_eq!(duration(999_999), "999 µs");
        assert_eq!(duration(1_000_000), "1.0 ms");
        assert_eq!(duration(12_449_999), "12.4 ms");
        assert_eq!(duration(12_450_000), "12.5 ms");
        assert_eq!(duration(999_949_999), "999.9 ms");
        assert_eq!(duration(999_950_000), "1.0 s");
        assert_eq!(duration(2_460_000_000), "2.5 s");
        assert_eq!(duration(u64::MAX), "18446744073.7 s");
    }

    /// A verdict cached before tests were timed reads back with no time, and
    /// `ms`, the field it had instead, is not taken for one.
    #[test]
    fn a_record_from_before_times_reads_back_without_them() {
        let cases = parse_results(
            "[{\"module\":\"//lib/x/test/x\",\"ms\":0,\"name\":\"old\",\"ok\":true}]",
        );
        assert_eq!(cases.len(), 1);
        assert_eq!(cases[0].ns, None);
    }

    /// The line a native test binary writes when a block aborts.
    ///
    /// The literal is the contract with `cli/runtime/testing.rs`, so it is
    /// written out here rather than produced: the two are in different crates
    /// and nothing but this test compares them.
    #[test]
    fn a_native_binary_says_which_block_aborted() {
        let noted = noted_failure(
            "{\"i\":3,\"ns\":1234,\"message\":\"assert.equal failed\",\"actual\":\"1\",\"expected\":\"2\"}\n",
        )
        .expect("a record with an index is a record");
        assert_eq!(noted.at, 3);
        assert_eq!(noted.ns, Some(1234));
        // A block that returned says how long it took on its `left` line, once
        // per run, and the last run's line covers them all.
        let times = left_times("{\"i\":0,\"left\":1,\"ns\":7}\n{\"i\":1,\"left\":1,\"ns\":8}\n{\"i\":1,\"left\":1,\"ns\":9}\n");
        assert_eq!(
            (times.get(&0), times.get(&1), times.get(&2)),
            (Some(&7), Some(&9), None)
        );
        assert_eq!(noted.message, "assert.equal failed");
        let diff = noted.diff.expect("both sides were there");
        assert_eq!((diff.actual.as_str(), diff.expected.as_str()), ("1", "2"));
        // A block that scheduled nothing says nothing about an order, which is
        // the case every block that never writes `tasks()` is in.
        assert_eq!(noted.order, None);
        // An abort that is not an assertion has a message and no pair, and a
        // run that said nothing at all has no record — which is the case the
        // caller attributes to the block it asked for.
        let plain = noted_failure("{\"i\":0,\"message\":\"division by zero\"}\n").unwrap();
        assert!(plain.diff.is_none());
        assert!(noted_failure("").is_none());
        assert!(noted_failure("assert.equal failed\n").is_none());
        // The order sentence, in the position `note_failure` writes it: after
        // the pair where there is one, and beside the message where there is
        // not. Both literals are the contract with the other crate.
        let scheduled = noted_failure(
            "{\"i\":1,\"message\":\"assert.equal failed\",\"actual\":\"1\",\"expected\":\"2\",\
             \"order\":\"the tasks completed in the order 1, 0 — replay it with `tasks().seed(1)`\"}\n",
        )
        .unwrap();
        assert_eq!(
            scheduled.order.as_deref(),
            Some("the tasks completed in the order 1, 0 — replay it with `tasks().seed(1)`")
        );
        let faulted = noted_failure(
            "{\"i\":2,\"message\":\"a task was failed by the plan: task(1): gone\",\
             \"order\":\"the tasks completed in the order 1, 0 — replay it with `tasks().seed(1)`\"}\n",
        )
        .unwrap();
        assert!(faulted.diff.is_none());
        assert!(faulted.order.is_some());
    }
}
