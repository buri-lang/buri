//! Every way the JavaScript backend and a native backend could differ, as one
//! test per row.
//!
//! Each row is either **must agree** or a **documented divergence**. A row test
//! compiles one program through both pipelines and compares the bytes, so a
//! row that quietly stops being true fails here.
//!
//! When these tests first ran, four of the rows were wrong:
//!
//!  * **Wrapping multiplication was wrong on JavaScript.** `wrappingMultiply`
//!    was not exact at any width where the product leaves 2^53 — the `BigInt`
//!    in `$wrapTo` wraps a double that has *already* been rounded, so
//!    `U32.wrappingMultiply(0xffffffff, 0xffffffff)` answered 0 where the
//!    answer is 1. `$wrapOp` fixes it wherever the type's whole range is exact,
//!    which is every width up to 32 bits; above that the *operands* may already
//!    be rounded and there is nothing to recover. Pinned by
//!    [`row_03_wrapping_arithmetic_agrees`],
//!    [`row_03_wrapping_at_narrow_widths_agrees`] and
//!    [`row_03_wrapping_at_the_type_boundaries_agrees`].
//!  * **A nested `Option` was listed as a divergence it isn't.** Both backends
//!    keep `.Some(.None)` distinct from `.None`, and
//!    [`row_05_nested_option_is_distinct`] holds the agreement.
//!  * **`Checked` above 2^53 went the other way and came back.** Both native
//!    backends briefly narrowed `Checked` to `exact_int_range` so that `.None`
//!    above 2^53 was a property of the *language*; the ruling is that `Checked`
//!    is bounded by the numbers the **backend** has, so a native `checkedAdd`
//!    reports two's-complement overflow and nothing else.
//!    [`row_02_checked_above_the_exact_range`] pins both answers, and
//!    [`row_02_saturating_is_bounded_by_the_type_on_both_backends`] pins
//!    `Saturating`, which was never bounded that way.
//!  * **Two miscompiles**, both found by a row test refusing to build.
//!    `middle/lower.rs` interned `Str` and `Template` as two types, so a
//!    `match` whose arms are a literal and an interpolation did not verify;
//!    `middle/tail_calls.rs` labelled a merged group's forwarders `()`, so
//!    `even(3)` printed the empty string natively instead of `false` — and, one
//!    step on, panicked inside the debug backend of the day. Pinned by
//!    [`row_09_a_match_over_a_literal_and_an_interpolation`] and
//!    [`row_13_tail_calls_run_in_constant_stack`].
//!
//! # What a row test does
//!
//! One `.buri` source, compiled twice from one analysis:
//!
//! ```text
//! source -> analyze_snippet -> monomorphize -> prepare_for_js     -> select(Js)     -> main.mjs -> bun
//!                          \-> monomorphize -> prepare_for_native -> select(native) -> objects  -> cc -> a.out
//! ```
//!
//! `actions::prepare_for_js` and `actions::prepare_for_native` are the product's own seam,
//! "the one place a pipeline is chosen", and they decide that JavaScript does not run
//! `middle::native` — so the two halves here differ in exactly the way a real
//! build's two halves differ, and in nothing else. Then stdout is compared
//! **byte for byte**, and so are the exit status and, where a row is about one,
//! the abort message.
//!
//! Each row is its own `#[test]`, so a failure names the row rather than the
//! file.
//!
//! # Agreement is not the whole bar
//!
//! Two backends that agree on the wrong answer agree. So [`agree`] takes the
//! expected text as well and pins it: what is asserted is that JavaScript
//! prints it, that every native backend prints it, and that they are identical
//! — three claims, because the third alone would pass on a corpus that had
//! rotted on both sides at once.
//!
//! No row is a divergence any more. Integer overflow was the last one, and it
//! now aborts on every backend.
//!
//! # Which backends
//!
//! Every row runs against every native backend this binary was built with, so a
//! failure says `stencil` or `llvm`. Both come from `backend::select` — stencil
//! at `Profile::Debug`, which is the selection a native debug build makes, and
//! LLVM at `Profile::Release` — so a row that cannot be built here is a row a
//! user could not build either.
//!
//! `cargo test -p buri --features backend-llvm --test native agreement::` is the
//! second half, and it runs: LLVM 21 compiles most of the rows and refuses the
//! rest for reasons of its own — `number.minValue`/`number.maxValue` have no body —
//! so it carries a
//! [`Native::partial`] note and a row it cannot compile is skipped with the
//! reason printed. Stencil carries no such note, so a refusal from it is a
//! failure — the note came off when it reached row parity, which is what made
//! it the debug backend a build is handed.
//! Where two backends compile a row they have never disagreed.
//!
//! A backend compiled in is not yet a backend this *host* can run: a host whose
//! `cc` built no stencil library, or one no library is built for at all (macOS
//! on x86-64), is left out by [`natives`] with a printed reason rather than
//! asked and failed. The question is the backend's own —
//! `stencil_host::unavailable_reason` — so these rows lit up with no edit here the
//! day x86-64 Linux got its entry point, and would again for a fourth target.
//!
//! With `--no-default-features` there is no native backend, and `main.rs`
//! does not declare this module at all. With one but no runtime archive, no
//! `cc`, no JavaScript engine, or no backend with a seat on this host, every
//! test returns early with a printed reason: `native_ready` is the same gate
//! `buri build` uses.
//!
//! # What is not here, and why
//!
//! * **The exhaustive float corpus.** `native/float_parity.rs` sweeps 3.8
//!   million doubles through `$f64` and `buri_rt_show_f64`; row 8 here is the
//!   cheap end-to-end variant — the same rendering reached through a whole
//!   compiled program rather than through a C driver — and repeating the sweep
//!   would add twenty minutes and no coverage.
//! * **What the native surface cannot reach.** `derive ToJson` and a `[T]`
//!   inside a derived `Show` are both refused by `missing_intrinsics`, and
//!   `Allocator` accounting exists on neither backend. Each is covered twice: an
//!   `#[ignore]`d agreement test that runs the day the gap closes, and a test
//!   asserting the gap is *still there*, so the ignore cannot rot into a lie.
//!   That is `native/conformance.rs`'s pattern, for its reason.
use crate::hang::Capped;
use buri::build::actions;
use buri::build::buildfile::{Arch, Platform};
use buri::compiler::backend::{self, Backend, Options, Profile, Target};
use buri::compiler::driver;
use buri::compiler::middle::monomorphize;
use buri::compiler::modules::Role;
use buri::compiler::semantics::resolve::Checked;
use buri::diagnostics::{Diagnostics, SourceMap};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

// -------------------------------------------------------------------
// The backends under test
// -------------------------------------------------------------------

/// One native backend, named.
///
/// A profile rather than a `Box<dyn Backend>`, because `backend::select`
/// takes one and this file goes through `select` wherever `select` can
/// answer: the rows are supposed to exercise the selection a build makes,
/// not a backend a test reached for.
#[derive(Clone, Copy)]
pub(crate) struct Native {
    pub(crate) name: &'static str,
    profile: Profile,
    /// `Some(why)` for a backend whose surface is admittedly narrower than
    /// the rows, in which case a row it cannot compile is **skipped with
    /// the reason printed** rather than failed.
    ///
    /// Only ever set for a backend that is not a candidate for the native
    /// *debug* seat, which is the selection a user gets by default: a refusal
    /// from a debug backend is this file's failure, and that is what keeps the
    /// tolerance from becoming a place for rows to go and die.
    partial: Option<&'static str>,
}

/// Never empty: the module is behind `any(backend-stencil, backend-llvm)`, so
/// at least one arm below is compiled in.
const NATIVES: &[Native] = &[
    // No `partial` note: this backend compiles every executable row, so a
    // refusal here is a failure rather than a skip.
    #[cfg(feature = "backend-stencil")]
    Native {
        name: "stencil",
        profile: Profile::Debug,
        partial: None,
    },
    #[cfg(feature = "backend-llvm")]
    Native {
        name: "llvm",
        profile: Profile::Release,
        partial: Some(
            "the release backend, and its surface is narrower than the \
                 development backend's: \
                 `number.minValue`/`number.maxValue` have no body, so some rows \
                 cannot be asked of it. The `..rest` array pattern that used \
                 to be the other half of this sentence is emitted now \
                 (`Unit::array_slice`), which is what took \
                 `buri test --release` over the conformance corpus from 593 \
                 blocks to all 1111",
        ),
    },
];

impl Native {
    /// The backend, through `backend::select`.
    ///
    /// Every row here is the one `select` answers with for its profile, so a
    /// refusal is a failure and says which triple was refused. The release
    /// fallback below covers a toolchain whose `select` refuses `(native,
    /// Release)` while `backend-llvm` is compiled in.
    fn backend(self) -> Box<dyn Backend> {
        match backend::select(host_target(), self.profile) {
            Ok(b) => b,
            #[cfg(feature = "backend-llvm")]
            Err(_) if matches!(self.profile, Profile::Release) => {
                Box::new(backend::llvm::Llvm::default())
            }
            Err(message) => panic!("no `{}` backend: {message}", self.name),
        }
    }
}

/// The LLVM backend, for `conformance::Build`'s two LLVM builds; `build`
/// names the one that asked.
pub(crate) fn llvm(build: &str) -> Box<dyn Backend> {
    #[cfg(feature = "backend-llvm")]
    {
        let _ = build;
        Box::new(backend::llvm::Llvm::default())
    }
    #[cfg(not(feature = "backend-llvm"))]
    panic!("the {build} build needs `--features backend-llvm`")
}

fn host_target() -> Target {
    Target {
        platform: if cfg!(target_os = "macos") {
            Platform::Macos
        } else {
            Platform::Linux
        },
        arch: Some(if cfg!(target_arch = "aarch64") {
            Arch::Arm64
        } else {
            Arch::X86_64
        }),
    }
}

/// Why one backend cannot run a program on this host, or `None`.
///
/// The backend's own availability query rather than a `cfg!` here: stencil has
/// a library for x86-64 and no entry point to put in front of it, so it refuses
/// every row on that host, and asking it lets these rows light up with no edit
/// the day the entry point lands.
fn backend_unavailable(native: Native) -> Option<String> {
    #[cfg(feature = "backend-stencil")]
    if native.name == "stencil" {
        return crate::stencil_host::unavailable_reason();
    }
    let _ = native;
    None
}

/// The backends that can answer here, with a printed line naming each one that
/// cannot.
///
/// A backend with no host seat is left out *before* it is asked, because its
/// refusal is a fact about the host rather than about the row — and it is named
/// rather than dropped, so a column that stopped running says so.
pub(crate) fn natives(row: &str) -> Vec<Native> {
    let mut usable = Vec::new();
    for native in NATIVES {
        match backend_unavailable(*native) {
            Some(why) => {
                eprintln!(
                    "backend agreement: {row} not asked of `{}` ({why})",
                    native.name
                )
            }
            None => usable.push(*native),
        }
    }
    usable
}

/// Why this host cannot answer a row, or `None`.
///
/// `native_ready` is the build system's own three questions — a backend
/// compiled in, a runtime archive built, a linker present — asked at
/// `Debug` because what it is really asking about is the host, and the
/// release arm is exactly the one `select` still refuses.
///
/// The last question is per backend: a binary whose every native backend is
/// unavailable here would compare JavaScript against nothing, which is the
/// silent pass this file exists to not be.
pub(crate) fn skip_reason() -> Option<String> {
    if !actions::native_ready(host_target(), Profile::Debug) {
        return Some(String::from("`native_ready` is false on this host"));
    }
    let unavailable: Vec<String> = NATIVES
        .iter()
        .filter_map(|n| backend_unavailable(*n).map(|why| format!("`{}`: {why}", n.name)))
        .collect();
    if unavailable.len() == NATIVES.len() {
        return Some(unavailable.join("; "));
    }
    None
}

/// The skip guard every row test opens with.
macro_rules! rows_or_skip {
    () => {
        if let Some(why) = skip_reason() {
            crate::ci::missing("backend agreement", &why);
            return;
        }
    };
}

// -------------------------------------------------------------------
// Running one program through one pipeline
// -------------------------------------------------------------------

/// What one program printed, and how it ended.
pub(crate) struct Ran {
    pub(crate) status: i32,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

impl Ran {
    /// The first line of standard error.
    ///
    /// The abort rows compare this rather than the whole stream, and the
    /// reason is a difference that is real and is *not* a listed divergence:
    /// the JavaScript entry point catches the thrown abort and writes
    /// `e.stack` after the message (`generate.rs:302-308`), because on
    /// JavaScript there is a stack to write. Natively there is not —
    /// `cli/runtime/abort.rs` writes the message, a newline, and exits. Rows
    /// 11 and 14 are about the message and the status, and both of
    /// those are on this line.
    fn first_error_line(&self) -> &str {
        self.stderr.lines().next().unwrap_or_default()
    }
}

/// A directory this *process* owns, per program and pipeline.
///
/// The process id is in the name because two overlapping `cargo test` runs
/// otherwise share it, and the second overwrites the binary the first is
/// executing — which on macOS is a child that never returns rather than an
/// error. The counter is because one row runs one source through two
/// pipelines or more. A row's name keeps only its letters, digits and `_`,
/// since CI's artifact upload refuses a path with `*` or `:` in it.
fn workspace(name: &str) -> PathBuf {
    crate::sweep::once();
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("backend-agreement-{}", std::process::id()))
        .join(format!(
            "{}-{n}",
            name.replace(|c: char| !c.is_ascii_alphanumeric() && c != '_', "-")
        ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The front end, once. Both pipelines are handed the same analysis, which
/// is what makes a difference between them a difference between backends.
pub(crate) fn analyze(row: &str, source: &str) -> (Checked, Vec<String>) {
    let mut map = SourceMap::new();
    let analysis = driver::analyze_snippet(&mut map, "main", source, Role::Entry);
    assert!(
        !analysis.diagnostics.has_errors(),
        "{row}: the program does not compile:\n{}",
        analysis
            .diagnostics
            .items
            .iter()
            .map(|d| map.render(d, false))
            .collect::<Vec<_>>()
            .join("\n")
    );
    let paths = analysis
        .loaded
        .modules
        .iter()
        .map(|m| m.path.clone())
        .collect();
    (analysis.checked, paths)
}

/// Monomorphize, then the middle end composed for one target.
fn prepared(
    row: &str,
    checked: &Checked,
    paths: &[String],
    target: Target,
) -> monomorphize::Program {
    let entry = checked
        .entries
        .values()
        .find_map(|e| e.get("main"))
        .and_then(|f| checked.started.get(f))
        .expect("the program exports `main`");
    let mut diagnostics = Diagnostics::new();
    let mut program = monomorphize::run(
        checked,
        paths.to_vec(),
        &mut diagnostics,
        monomorphize::Roots::Main(entry),
    );
    assert!(!diagnostics.has_errors(), "{row}: monomorphization failed");
    // The product's own seam: `middle::run` for everybody, `middle::native`
    // for the platforms that are not JavaScript.
    if target.platform.is_native() {
        actions::prepare_for_native(&mut program);
    } else {
        actions::prepare_for_js(&mut program);
    }
    program
}

fn messages(diagnostics: &Diagnostics) -> String {
    diagnostics
        .items
        .iter()
        .map(|d| d.message.clone())
        .collect::<Vec<_>>()
        .join("; ")
}

/// Compile through the JavaScript backend and run the artifact.
pub(crate) fn run_js(row: &str, checked: &Checked, paths: &[String]) -> Ran {
    let artifact = emit_js(row, checked, paths);
    let engine = crate::shared::js_engine();
    // The stack `buri run` gives the engine.
    let mut command = Command::new(&engine);
    let out = buri::build::js_stack::engine(&mut command, &engine)
        .arg(&artifact)
        .capped_output()
        .unwrap();
    Ran {
        status: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).to_string(),
    }
}

/// Compile through the JavaScript backend, and answer where the artifact is.
pub(crate) fn emit_js(row: &str, checked: &Checked, paths: &[String]) -> PathBuf {
    let target = Target {
        platform: Platform::Js,
        arch: None,
    };
    let program = prepared(row, checked, paths, target);
    let opts = Options {
        profile: Profile::Debug,
        target,
    };
    let mut backend = backend::select(target, Profile::Debug).expect("the JavaScript backend");
    let units = match backend.emit(&program, &checked.tables, &opts) {
        Ok(units) => units,
        Err(d) => {
            panic!(
                "{row}: the JavaScript backend refused the program: {}",
                messages(&d)
            )
        }
    };
    let dir = workspace(&format!("{row}-js"));
    let artifact = dir.join("main.mjs");
    std::fs::write(&artifact, &units.first().expect("one unit").bytes).unwrap();
    artifact
}

/// Monomorphize and run the middle end for this host, once for every native
/// backend: `actions::prepare_for_native` reads no target, and every native
/// backend here builds for the host.
pub(crate) fn prepared_native(
    row: &str,
    checked: &Checked,
    paths: &[String],
) -> monomorphize::Program {
    prepared(row, checked, paths, host_target())
}

/// One native backend's codegen units for a prepared program, or why it
/// will not compile it.
///
/// Both halves of a refusal, because a backend refuses in two places and the
/// gap tests care about either. `missing_intrinsics` answers *before* emission
/// and is where an unimplemented `FuncKind::Intrinsic` shows up — that is the
/// hook on the trait, and a key with no runtime row is what trips it. But a
/// `deriveArray*` is an `ExprKind::Intrinsic` inside a body `middle::derives`
/// generated, which is not in the program that hook is handed, so it can only
/// be discovered by asking the backend to emit and reading the diagnostic.
pub(crate) fn emitted(
    native: Native,
    program: &monomorphize::Program,
    checked: &Checked,
) -> Result<Vec<backend::Emitted>, String> {
    let opts = Options {
        profile: native.profile,
        target: host_target(),
    };
    let mut backend = native.backend();
    let missing = backend.missing_intrinsics(program, &checked.tables);
    if !missing.is_empty() {
        return Err(missing.join("; "));
    }
    backend
        .emit(program, &checked.tables, &opts)
        .map_err(|d| messages(&d))
}

/// Compile through one native backend, link, and run the executable.
///
/// `None` where a [`Native::partial`] backend refuses the program: the
/// reason is printed and the row is not asked of it. A backend with no
/// `partial` note refusing is a failure, which is what makes the tolerance
/// specific rather than general.
fn run_native(
    row: &str,
    native: Native,
    program: &monomorphize::Program,
    checked: &Checked,
) -> Option<Ran> {
    let units = match emitted(native, program, checked) {
        Ok(units) => units,
        Err(why_not) => {
            let why = native.partial.unwrap_or_else(|| {
                panic!(
                    "{row}: the `{}` backend refused the program: {why_not} — if that is \
                     the gap the row is about, the row belongs with the gap tests rather \
                     than here",
                    native.name
                )
            });
            eprintln!(
                "backend agreement: {row} not asked of `{}` ({why_not}); it is {why}",
                native.name
            );
            return None;
        }
    };
    Some(link_and_run(row, native, &units))
}

/// Link one native backend's units and run the executable.
pub(crate) fn link_and_run(row: &str, native: Native, units: &[backend::Emitted]) -> Ran {
    assert!(
        !units.is_empty(),
        "{row}: the `{}` backend emitted no unit",
        native.name
    );

    let dir = workspace(&format!("{row}-{}", native.name));
    let mut objects = Vec::new();
    for unit in units {
        let path = dir.join(&unit.name);
        std::fs::write(&path, &unit.bytes).unwrap();
        objects.push(path);
    }
    let binary = dir.join("program");
    // `build/link.rs`'s driver and its trailing arguments, rather than a list
    // spelled out again: on Linux those are now a whole static-PIE musl link
    // (`shared::link_program`), and a harness that linked the old three `-l`s
    // would be asking the driver for a `libpthread.a` musl does not ship.
    let linked = match native.name {
        "stencil" => crate::shared::place_program(&objects, &binary),
        _ => crate::shared::link_program(&objects, &binary),
    };
    assert!(
        linked.status.success(),
        "{row}: the `{}` link failed:\n{}",
        native.name,
        String::from_utf8_lossy(&linked.stderr)
    );
    crate::sweep::kept::settle(&binary);
    // **Under the heap check.** Every row here is a whole program run to
    // completion, which is exactly the population the runtime's exit audit is
    // a question about — so agreement about what was *printed* now travels
    // with agreement about what was *freed*, and the rows pay nothing for it
    // (`shared::ran_checked`, and `cli/runtime/memory.rs`'s heap-check
    // section).
    let profile = if matches!(native.profile, Profile::Release) {
        "release"
    } else {
        "debug"
    };
    let ran = crate::shared::ran_built(&binary, &format!("{} {profile}", native.name));
    Ran {
        status: ran.status,
        stdout: ran.stdout,
        stderr: ran.stderr,
    }
}

// -------------------------------------------------------------------
// The four shapes a row can have
// -------------------------------------------------------------------

/// Both pipelines, run. JavaScript first, then one per native backend that
/// could compile the program.
fn both(row: &str, source: &str) -> (Ran, Vec<(&'static str, Ran)>) {
    let (checked, paths) = analyze(row, source);
    let js = run_js(row, &checked, &paths);
    let program = prepared_native(row, &checked, &paths);
    let natives = natives(row)
        .into_iter()
        .filter_map(|n| run_native(row, n, &program, &checked).map(|ran| (n.name, ran)))
        .collect();
    (js, natives)
}

/// One program through the JavaScript pipeline alone, for a suite that pins
/// what it prints: `(status, stdout, stderr)`, or `None` with the reason
/// reported where this host cannot run the rows.
pub(crate) fn javascript(row: &str, source: &str) -> Option<(i32, String, String)> {
    if let Some(why) = skip_reason() {
        crate::ci::missing("backend agreement", &why);
        return None;
    }
    let (checked, paths) = analyze(row, source);
    let ran = run_js(row, &checked, &paths);
    Some((ran.status, ran.stdout, ran.stderr))
}

/// A **must agree** row: every backend prints `expected`, exits zero, says
/// nothing on standard error, and gives back every block it took.
///
/// `expected` is asserted as well as agreement, because two backends that
/// agree on the wrong answer agree. The heap is asserted separately from the
/// status, so a leak is reported as a leak: the audit exits non-zero with its
/// own sentence on standard error, and "exited 134" is not a thing to read.
///
/// **There is no leaking variant of this function any more.** There was one,
/// `agree_leaking`, which pinned an exact block count for the two rows that
/// were known to leak — the projection off a generic call and the option
/// holding an array. Both were the same missing release and both are fixed, so
/// the permission went with them: a row that leaks now fails here, and a row
/// that leaks *on purpose* would have to say so in a function somebody writes
/// again and argues for.
pub(crate) fn agree(row: &str, source: &str, expected: &str) {
    let (js, natives) = both(row, source);
    assert_eq!(js.stderr, "", "{row}: JavaScript printed to standard error");
    assert_eq!(js.status, 0, "{row}: JavaScript exited {}", js.status);
    assert_eq!(
        js.stdout, expected,
        "{row}: JavaScript printed something else"
    );
    for (name, ran) in &natives {
        if let Some(n) = crate::shared::leaked_blocks(ran.status, &ran.stderr) {
            panic!(
                "{row}: `{name}` leaked {n} block(s). \
                 `BURI_RT_HEAP_CHECK=trace` prints every surviving block."
            );
        }
        assert_eq!(ran.stderr, "", "{row}: `{name}` printed to standard error");
        assert_eq!(ran.status, 0, "{row}: `{name}` exited {}", ran.status);
        assert_eq!(
            ran.stdout, js.stdout,
            "{row}: `{name}` and JavaScript disagree.\n  javascript: {:?}\n  {name}: {:?}",
            js.stdout, ran.stdout
        );
    }
}

/// The status every backend exits with when a program aborts: EX_SOFTWARE,
/// so a script can tell a bug from `main` answering `.Err` (status 1).
const ABORT_STATUS: i32 = 70;

/// An **abort** row: the same message on the same stream with the same
/// status, and the same output before it — the last thing the program
/// printed is flushed above the reason it stopped, on both backends. The
/// message follows `abort: `, which is what sets it apart from an `.Err`.
fn abort_agrees(row: &str, source: &str, stdout: &str, message: &str) {
    let (js, natives) = both(row, source);
    assert_eq!(
        js.stdout, stdout,
        "{row}: JavaScript printed something else before aborting"
    );
    assert_eq!(
        js.first_error_line(),
        format!("abort: {message}"),
        "{row}: JavaScript's abort message moved"
    );
    assert_eq!(
        js.status, ABORT_STATUS,
        "{row}: JavaScript exited {}",
        js.status
    );
    for (name, ran) in &natives {
        assert_eq!(
            ran.stdout, js.stdout,
            "{row}: `{name}` printed something else"
        );
        assert_eq!(
            ran.first_error_line(),
            js.first_error_line(),
            "{row}: `{name}` and JavaScript disagree about the abort message"
        );
        assert_eq!(
            ran.status, js.status,
            "{row}: `{name}` exited {}",
            ran.status
        );
    }
}

// -------------------------------------------------------------------
// Row 1 — `Int` overflow
// -------------------------------------------------------------------

/// A program that prints `before`, then `f(args)`, where `f` answers `body`
/// at type `ty`.
fn overflow_program(ty: &str, params: &str, body: &str, args: &str) -> String {
    let extra = if body.contains("twice") {
        "from \"core/number\" import { Add };\n\nfn twice<T: Add>(x: T): T { x + x }\n"
    } else {
        ""
    };
    format!(
        r#"
from "native" import {{ NativeHost }};
from "core/io" import * as io;
{extra}
fn f({params}): {ty} {{ {body} }}

export fn main(host: NativeHost): Result<(), Str> {{
  let zero = "".length();
  let _ = io.println(host.stdout, "before").ignore();
  let _ = io.println(host.stdout, "${{f({args})}}").ignore();
  .Ok(())
}}
"#
    )
}

/// Integer overflow aborts on every backend, at every width, for every
/// operation that can leave the type's range.
#[test]
fn row_01_integer_overflow_aborts() {
    rows_or_skip!();
    let cases: &[(&str, &str, &str, &str, &str)] = &[
        (
            "add",
            "Int",
            "a: Int, b: Int",
            "a + b",
            "9223372036854775807 + zero, 1",
        ),
        (
            "subtract",
            "Int",
            "a: Int, b: Int",
            "a - b",
            "-9223372036854775807 + zero, 2",
        ),
        (
            "multiply",
            "Int",
            "a: Int, b: Int",
            "a * b",
            "4611686018427387904 + zero, 2",
        ),
        (
            "negate",
            "Int",
            "a: Int",
            "-a",
            "-9223372036854775807 - 1 + zero",
        ),
        (
            "divide",
            "Int",
            "a: Int, b: Int",
            "a / b",
            "-9223372036854775807 - 1 + zero, -1",
        ),
        (
            "abs",
            "Int",
            "a: Int",
            "a.abs()",
            "-9223372036854775807 - 1 + zero",
        ),
        (
            "trait add",
            "Int",
            "a: Int, b: Int",
            "a.add(b)",
            "9223372036854775807 + zero, 1",
        ),
        (
            "generic add",
            "Int",
            "a: Int, b: Int",
            "twice(a) + b",
            "4611686018427387904 + zero, 0",
        ),
        (
            "discarded",
            "Int",
            "a: Int, b: Int",
            "{ let _ = a + b; 0 }",
            "9223372036854775807 + zero, 1",
        ),
        (
            "i32 add",
            "I32",
            "a: I32, b: I32",
            "a + b",
            "2147483647, 1 + zero.wrapToI32()",
        ),
        (
            "i32 divide",
            "I32",
            "a: I32, b: I32",
            "a / b",
            "-2147483647 - 1, -1 + zero.wrapToI32()",
        ),
        (
            "i16 multiply",
            "I16",
            "a: I16, b: I16",
            "a * b",
            "200, 200 + zero.wrapToI16()",
        ),
        (
            "i8 negate",
            "I8",
            "a: I8",
            "-a",
            "-127 - 1 + zero.wrapToI8()",
        ),
        (
            "u8 subtract",
            "U8",
            "a: U8, b: U8",
            "a - b",
            "0, 1 + zero.wrapToU8()",
        ),
        (
            "u32 multiply",
            "U32",
            "a: U32, b: U32",
            "a * b",
            "65536, 65536 + zero.wrapToU32()",
        ),
        (
            "u64 add",
            "U64",
            "a: U64, b: U64",
            "a + b",
            "18446744073709551615, 1 + zero.wrapToU64()",
        ),
        (
            "add past a bound it may equal",
            "I8",
            "a: I8, b: I8",
            "if (a > b) { a } else { a + 1 }",
            "127, 127 + zero.wrapToI8()",
        ),
        (
            "subtract past a bound it may equal",
            "I8",
            "a: I8, b: I8",
            "if (a < b) { a } else { a - 1 }",
            "-128, -128 + zero.wrapToI8()",
        ),
        (
            "add past the other operand's bound",
            "I8",
            "a: I8, b: I8",
            "if (a < b) { b + 1 } else { a }",
            "126, 127 + zero.wrapToI8()",
        ),
        (
            "add after a recursive call",
            "Int",
            "n: Int, a: Int",
            "if (n == 0) { 0 } else { f(n - 1, a) + a }",
            "3 + zero, 4611686018427387904",
        ),
        (
            "i128 add",
            "I128",
            "a: I128, b: I128",
            "a + b",
            "170141183460469231731687303715884105727, 1 + zero.toI128()",
        ),
        (
            "negate the I8 minimum written out",
            "I8",
            "a: I8",
            "-(-128) + a",
            "zero.wrapToI8()",
        ),
        (
            "subtract below the I8 minimum written out",
            "I8",
            "a: I8",
            "-127 - 2 + a",
            "zero.wrapToI8()",
        ),
        (
            "u128 multiply",
            "U128",
            "a: U128, b: U128",
            "a * b",
            "18446744073709551616, 18446744073709551616 + zero.wrapToU128()",
        ),
    ];
    for (name, ty, params, body, args) in cases {
        abort_agrees(
            &format!("row 1 {name}"),
            &overflow_program(ty, params, body, args),
            "before\n",
            "integer overflow",
        );
    }
}

/// Arithmetic that reaches a type's bounds without leaving them answers the
/// bound on every backend.
#[test]
fn row_01_arithmetic_at_the_bounds_does_not_abort() {
    rows_or_skip!();
    agree(
        "row 1 bounds",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

fn add(a: Int, b: Int): Int { a + b }
fn sub(a: Int, b: Int): Int { a - b }
fn mul(a: Int, b: Int): Int { a * b }
fn div(a: Int, b: Int): Int { a / b }
fn rem(a: Int, b: Int): Int { a % b }
fn neg(a: Int): Int { -a }
fn addU8(a: U8, b: U8): U8 { a + b }
fn subI8(a: I8, b: I8): I8 { a - b }
fn mulI128(a: I128, b: I128): I128 { a * b }
fn up(a: I8, b: I8): I8 { if (a >= b) { a } else { a + 1 } }
fn down(a: U8, b: U8): U8 { if (a > b) { a - 1 } else { a } }
fn left(a: I8, b: I8): I8 { if (a < b) { 1 + a } else { a } }
fn past(a: I8, b: I8): I8 { if (a < b) { 1 + b } else { a } }
fn under(a: Int, b: Int): Int { if (b < a) { a - 1 } else { a } }
fn total(n: Int, a: Int): Int { if (n == 0) { 0 } else { total(n - 1, a) + a } }

export fn main(host: NativeHost): Result<(), Str> {
  let zero = "".length();
  let max = add(9223372036854775806 + zero, 1);
  let min = sub(-9223372036854775807 + zero, 1);
  let _ = io.println(host.stdout, "${max} ${min}").ignore();
  let _ = io.println(host.stdout, "${mul(max, -1)} ${div(min, 1)} ${rem(min, -1)} ${neg(max)}").ignore();
  let _ = io.println(host.stdout, "${addU8(254, 1 + zero.wrapToU8())} ${subI8(-127, 1 + zero.wrapToI8())}").ignore();
  let _ = io.println(host.stdout, "${mulI128(-85070591730234615865843651857942052864, 2 + zero.toI128())}").ignore();
  let _ = io.println(host.stdout, "${up(126, 127 + zero.wrapToI8())} ${down(1, zero.wrapToU8())}").ignore();
  let _ = io.println(host.stdout, "${left(126, 127 + zero.wrapToI8())} ${past(1, 10 + zero.wrapToI8())} ${under(-9223372036854775807 + zero, -9223372036854775807 - 1)}").ignore();
  let _ = io.println(host.stdout, "${total(3 + zero, 3074457345618258602)} ${total(zero, 1)}").ignore();
  .Ok(())
}
"#,
        "9223372036854775807 -9223372036854775808\n\
         -9223372036854775807 -9223372036854775808 0 -9223372036854775807\n\
         255 -128\n\
         -170141183460469231731687303715884105728\n\
         127 0\n\
         127 11 -9223372036854775808\n\
         9223372036854775806 0\n",
    );
}

/// The old ceiling seen through `show` rather than through arithmetic — and
/// it is gone: a `BigInt` names every `I64` and every `U64`, so the extremes
/// print the same digits on both backends.
#[test]
fn row_01_integer_show_at_the_64_bit_extremes() {
    rows_or_skip!();
    agree(
        "row 1 show",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/number" import * as number;

export fn main(host: NativeHost): Result<(), Str> {
  let a = number.minValue<I64>();
  let b = number.maxValue<I64>();
  let c = number.maxValue<U64>();
  let _ = io.println(host.stdout, "${a} ${b} ${c}").ignore();
  .Ok(())
}
"#,
        "-9223372036854775808 9223372036854775807 18446744073709551615\n",
    );
}

// -------------------------------------------------------------------
// Row 2 — `Checked` above the exact range
// -------------------------------------------------------------------

/// SPEC §6.2.2. `Checked` is bounded by the numbers the
/// **backend** has, and both backends now have the same ones: `.Some(v)`
/// means `v` is the exact true result, over the type's own range, on either.
///
/// The row was a band — above `2^53` and inside `I64`, where JavaScript said
/// `.None` because a `number` could not say which integer the answer was.
/// A `BigInt` says it, so the band is empty and the row is an agreement row.
/// Every case that used to sit in the band is asserted here: `1 << 60` plus
/// one, and `maxValue<I64>()` unchanged. Either side of the old band is
/// asserted too — `100 + 20` is `.Some`, a division by zero and
/// `maxValue<I64>() + 1` are `.None` — so a change that moved the bound in
/// one direction cannot pass by moving the whole row.
///
/// `conformance/lib/numbers/test/integers.buri` may now assert the band
/// itself, and does: `native/conformance.rs` runs that file natively, and
/// what both backends answer is what belongs there.
#[test]
fn row_02_checked_above_the_exact_range() {
    rows_or_skip!();
    agree(
        "row 2",
        r#"
from "core/bits" import * as bits;
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

fn tell(host: NativeHost, x: Option<Int>): Str {
  match (x) { .Some(v) => str.format(host.alloc, "Some ${v}"), .None => "None" }
}

export fn main(host: NativeHost): Result<(), Str> {
  let big = bits.shiftLeft(1, 60);
  // `maxValue<I64>()` as a literal: `number.minValue`/`number.maxValue` have no LLVM
  // body yet, and a row this one is about should not be skipped there.
  let top: Int = 9223372036854775807;
  let a = tell(host, big.checkedAdd(1));
  let b = tell(host, top.checkedAdd(0));
  let small: Int = 100;
  let c = tell(host, small.checkedAdd(20));
  let d = tell(host, small.checkedDivide(0));
  let e = tell(host, top.checkedAdd(1));
  let _ = io.println(host.stdout, "${a} ${b} ${c} ${d} ${e}").ignore();
  .Ok(())
}
"#,
        "Some 1152921504606846977 Some 9223372036854775807 Some 120 None None\n",
    );
}

/// The other half of row 2: `Saturating` has **no** second bound to lose,
/// and did not move when `Checked` did.
///
/// `$sat` clamps at `int_range` and both native backends clamp at
/// `int_range`, so the family was type-bounded everywhere before the ruling
/// and is type-bounded everywhere after it. It is asserted rather than
/// stated because "unaffected" is the claim a change like that quietly
/// breaks.
///
/// Every value here is inside 2^53 for the same reason it always was, which
/// is that the row is about the bound and not about the width.
#[test]
fn row_02_saturating_is_bounded_by_the_type_on_both_backends() {
    rows_or_skip!();
    agree(
        "row 2 saturating",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

export fn main(host: NativeHost): Result<(), Str> {
  let a: I32 = 2147483000;
  let b: U8 = 250;
  let c: I8 = 100;
  let d: I32 = 46341;
  let e: I32 = 0 - 2147483647;
  let _ = io.println(host.stdout, "${a.saturatingAdd(1000)} ${b.saturatingAdd(10)} ${b.saturatingSubtract(255)}").ignore();
  let _ = io.println(host.stdout, "${c.saturatingMultiply(2)} ${c.saturatingMultiply(0 - 2)} ${d.saturatingMultiply(d)}").ignore();
  let _ = io.println(host.stdout, "${e.saturatingSubtract(1000)}").ignore();
  .Ok(())
}
"#,
        "2147483647 255 0\n127 -128 2147483647\n-2147483648\n",
    );
}

// -------------------------------------------------------------------
// Row 3 — `Wrapping`
// -------------------------------------------------------------------

/// The vector table row 3 asks for, at 64 bits.
///
/// Every operand *and* every result here is an exact double, which is what
/// makes the row askable at all: on JavaScript a `U64` above 2^53 is not
/// the value the program wrote, so a vector built on one is testing the
/// literal rather than the operation.
///
/// Even so, agreement at 64 bits is narrower than the row claims, and this
/// is the honest boundary. `(2^62 + 1024).wrappingMultiply(4)` is 4096 natively
/// and 0 on JavaScript, with both operands exact and the answer exact,
/// because the *intermediate* 2^64 + 4096 rounds before the wrap — and the
/// repair, computing in `BigInt`, is not available here: it changes
/// `maxValue<U64>().wrappingAdd(1)` from 0 to 1, which is the case
/// `conformance/lib/numbers/test/integers.buri` pins and the case where the
/// *operand* is already 2^64. So at 64 bits and above, `Wrapping` agrees
/// where the intermediate stays inside 2^53 and is row 1 where it does not,
/// and this table is the first half.
#[test]
fn row_03_wrapping_arithmetic_agrees() {
    rows_or_skip!();
    agree(
        "row 3",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/number" import * as number;

export fn main(host: NativeHost): Result<(), Str> {
  // 2^32 * 2^32 = 2^64, which wraps to zero at 64 bits.
  let p: I64 = 4294967296;
  let a = p.wrappingMultiply(p);
  let c = number.minValue<I64>().wrappingAdd(number.minValue<I64>());
  let d = number.minValue<I64>().wrappingMultiply(2);
  let e: I64 = 3;
  let f = e.wrappingMultiply(5);
  let u: U64 = 9223372036854775808;
  let g = u.wrappingMultiply(2);
  let w: U64 = 18446744073709549568;
  let i = w.wrappingAdd(2048);
  let x: I64 = 0 - 7;
  let y = x.wrappingSubtract(9);
  let _ = io.println(host.stdout, "${a} ${c} ${d} ${f} ${g} ${i} ${y}").ignore();
  .Ok(())
}
"#,
        "0 0 0 15 0 0 -16\n",
    );
}

/// The boundary cases the conformance corpus pins, run through both
/// pipelines rather than only through `buri test`.
///
/// `maxValue<U64>() + 1 == 0` is true on JavaScript because the operand is
/// already 2^64 and the double sum rounds back to it — a compensating
/// error — and true natively because it is simply true. They agree, and the
/// row is pinned on the agreement rather than on the reason.
#[test]
fn row_03_wrapping_at_the_type_boundaries_agrees() {
    rows_or_skip!();
    agree(
        "row 3 boundaries",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/number" import * as number;

export fn main(host: NativeHost): Result<(), Str> {
  let a: U64 = 18446744073709551615;
  let b = a.wrappingAdd(1);
  let c: U64 = 0;
  // Printed as a verdict rather than as a number: the value is `maxValue<U64>`,
  // which is row 1's ceiling and renders differently on the two backends.
  let d = c.wrappingSubtract(1) == a;
  let e: U128 = 340282366920938463463374607431768211455;
  let f = e.wrappingAdd(1);
  let g: I64 = 9223372036854775807;
  let h = g.wrappingAdd(1) == number.minValue<I64>();
  let _ = io.println(host.stdout, "${b} ${d} ${f} ${h}").ignore();
  .Ok(())
}
"#,
        "0 true 0 true\n",
    );
}

/// The same, at the narrow widths — where the intermediate leaves 2^53 and
/// the answer never does, so there is no precision argument to hide behind.
///
/// `4294967295 * 4294967295` is 18446744065119617025 and its low 32 bits
/// are 1. The double is even, so wrapping *it* gives 0. This is the vector
/// that found the bug.
#[test]
fn row_03_wrapping_at_narrow_widths_agrees() {
    rows_or_skip!();
    agree(
        "row 3 narrow",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/number" import * as number;

export fn main(host: NativeHost): Result<(), Str> {
  let a: U32 = 4294967295;
  let b = a.wrappingMultiply(a);
  let c: U32 = 65536;
  let d = c.wrappingMultiply(c);
  let e = number.minValue<I32>();
  let f = e.wrappingMultiply(e);
  let g: U16 = 65535;
  let h = g.wrappingMultiply(g);
  let i: U8 = 255;
  let j = i.wrappingMultiply(i);
  let k: I8 = 127;
  let l = k.wrappingAdd(1);
  let _ = io.println(host.stdout, "${b} ${d} ${f} ${h} ${j} ${l}").ignore();
  .Ok(())
}
"#,
        "1 0 0 1 1 -128\n",
    );
}

// -------------------------------------------------------------------
// Row 4 — 128-bit arithmetic
// -------------------------------------------------------------------

/// ~~A listed divergence~~ — an agreement row. JavaScript had no 128-bit
/// integer to compute in and computed in a double instead, which is how
/// `1000000007` cubed came back as `1.0000000210000002e+27`.
#[test]
fn row_04_wide_integer_arithmetic() {
    rows_or_skip!();
    agree(
        "row 4",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

export fn main(host: NativeHost): Result<(), Str> {
  let a: I128 = 1000000007;
  let b = a * a * a;
  let _ = io.println(host.stdout, "${b}").ignore();
  .Ok(())
}
"#,
        "1000000021000000147000000343\n",
    );
}

/// `show` at the 128-bit extremes, which is the same row read off a constant
/// rather than out of a multiplication.
#[test]
fn row_04_integer_show_at_the_128_bit_extremes() {
    rows_or_skip!();
    agree(
        "row 4 show",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/number" import * as number;

export fn main(host: NativeHost): Result<(), Str> {
  let a = number.minValue<I128>();
  let b = number.maxValue<I128>();
  let c = number.maxValue<U128>();
  let _ = io.println(host.stdout, "${a} ${b} ${c}").ignore();
  .Ok(())
}
"#,
        "-170141183460469231731687303715884105728 170141183460469231731687303715884105727 \
             340282366920938463463374607431768211455\n",
    );
}

/// `checkedRemainder` at 128 bits: `MIN % -1` is `.Some(0)` although
/// `MIN / -1` overflows, and a zero divisor is the only `.None`.
#[test]
fn row_04_checked_remainder_at_128_bits() {
    rows_or_skip!();
    agree(
        "row 4 checked remainder",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

fn tell(host: NativeHost, x: Option<I128>): Str {
  match (x) { .Some(v) => str.format(host.alloc, "Some ${v}"), .None => "None" }
}

export fn main(host: NativeHost): Result<(), Str> {
  let bottom: I128 = -170141183460469231731687303715884105728;
  let a = tell(host, bottom.checkedRemainder(-1));
  let b = tell(host, bottom.checkedRemainder(0));
  let c = tell(host, bottom.checkedRemainder(7));
  let _ = io.println(host.stdout, "${a} ${b} ${c}").ignore();
  .Ok(())
}
"#,
        "Some 0 None Some -2\n",
    );
}

// -------------------------------------------------------------------
// Row 5 — `Option<Option<T>>`
// -------------------------------------------------------------------

/// `.Some(.None)` and `.None` were once listed as the same value on
/// JavaScript. **They are not**, and have not been since `$some`/`$val`
/// grew the `$n` depth counter (`runtime.js`): "the generated code knows
/// its types and wraps only there".
///
/// So this is a second stale divergence, and the row is an agreement row.
/// Three levels deep, through a `match`, through a derived `Show` and
/// through a derived `Equal` — because the collision the row is about is in
/// the *representation*, and each of those three reads it differently.
#[test]
fn row_05_nested_option_is_distinct() {
    rows_or_skip!();
    agree(
        "row 5",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

export struct Box3 { v: Option<Option<Option<Int>>> }
derive Show, Equal for Box3;

fn tell(host: NativeHost, x: Option<Option<Int>>): Str {
  match (x) {
    .Some(inner) => match (inner) {
      .Some(v) => str.format(host.alloc, "some some ${v}"),
      .None => "some none",
    },
    .None => "none",
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let a: Option<Option<Int>> = .Some(.None);
  let b: Option<Option<Int>> = .None;
  let c: Option<Option<Int>> = .Some(.Some(7));
  let same = a == b;
  let d = Box3 { v: .Some(.Some(.None)) };
  let e = Box3 { v: .Some(.None) };
  let f = Box3 { v: .None };
  let _ = io.println(host.stdout, "${tell(host, a)} | ${tell(host, b)} | ${tell(host, c)} | ${same}").ignore();
  let _ = io.println(host.stdout, "${d.show(host.alloc)} | ${e.show(host.alloc)} | ${f.show(host.alloc)} | ${d == e}").ignore();
  .Ok(())
}
"#,
        "some none | none | some some 7 | false\n\
             Box3 { v: .Some(.Some(.None)) } | Box3 { v: .Some(.None) } | \
             Box3 { v: .None } | false\n",
    );
}

// -------------------------------------------------------------------
// Rows 6 and 7 — `Str`
// -------------------------------------------------------------------

/// `len` is a scalar count on both, including on astral input — where the
/// JavaScript answer is *not* `String#length` — and a combining sequence is
/// two scalars rather than one grapheme.
#[test]
fn row_06_str_len_counts_scalars() {
    rows_or_skip!();
    agree(
        "row 6",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

export fn main(host: NativeHost): Result<(), Str> {
  let a = "abc".length();
  let b = "\u{1F600}".length();
  let c = "e\u{301}".length();
  let d = "".length();
  let e = "\u{1F600}\u{1F600}ab".length();
  let _ = io.println(host.stdout, "${a} ${b} ${c} ${d} ${e}").ignore();
  .Ok(())
}
"#,
        "3 1 2 0 4\n",
    );
}

/// Row 17: text orders by Unicode scalar value on both backends.
///
/// The row that has to be measured rather than reasoned about, because the two
/// backends reach it from opposite directions and each has a *cheaper* answer
/// that is the wrong one. A JavaScript string is UTF-16, so `<` on one orders
/// by code unit and puts every astral scalar below every scalar in
/// U+E000..U+FFFF — a surrogate pair begins at 0xD800. A native `Str` is UTF-8,
/// so a `memcmp` orders by scalar value and says the opposite. The language
/// says scalar value (`core/str`'s `compare`), so `$str_compare` spells that
/// order out instead of using `<` and `buri_rt_str_compare` is the `memcmp`.
///
/// Every input here straddles the boundary the two orders disagree on. `sort`
/// and `Char` are in the same program because they are the same conformance:
/// `[Str].sort` is `Ordered`, `<` is `Ordered`, and a `Char` is a one-character string
/// on JavaScript, so all three used to come out of `<`.
#[test]
fn row_17_text_orders_by_scalar_value() {
    rows_or_skip!();
    agree(
        "row 17",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;

export fn main(host: NativeHost): Result<(), Str> {
  // U+E000 is private use and U+1F600 is an emoji: 57344 below 128512.
  // JavaScript's `<` answers the other way round.
  let a = "\u{e000}" < "\u{1f600}";
  // The pair `cli/runtime/text.rs` pins, from the other side of U+FFFF.
  let b = "\u{fffd}" < "\u{10000}";
  // A shared prefix, so the decision is made past it.
  let c = "x\u{e000}" < "x\u{1f600}";
  // A `Char` is a scalar, and orders like one.
  let d = '\u{e000}' < '\u{1f600}';
  // Sorting is the same conformance, so it moves with them.
  let e = ["\u{1f600}", "\u{e000}", "a"].sort(host.alloc) == ["a", "\u{e000}", "\u{1f600}"];
  let _ = io.println(host.stdout, "${a} ${b} ${c} ${d} ${e}").ignore();
  .Ok(())
}
"#,
        "true true true true true\n",
    );
}

/// Row 15: `character.toUpper` where the full case mapping is not one scalar.
///
/// `"ß".toUpperCase()` is `"SS"`, and a `Char` is one scalar, so both backends
/// answer the **first** scalar of the full mapping. JavaScript used to hand
/// back the whole `"SS"`, a `Char` of two scalars, which only rendering the
/// whole `Char` shows — the case this test pins. `cli/runtime/character.rs` §3
/// is the argument.
#[test]
fn row_15_char_case_of_a_multi_scalar_mapping() {
    rows_or_skip!();
    agree(
        "row 15",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

export fn main(host: NativeHost): Result<(), Str> {
  let sharp = '\u{00df}'.toUpper();
  let scalar = sharp.toU32();
  let ligature = '\u{fb00}'.toUpper();
  let ordinary = 'a'.toUpper();
  let _ = io.println(host.stdout, "${sharp} ${scalar} ${ligature} ${ordinary}").ignore();
  .Ok(())
}
"#,
        "S 83 F A\n",
    );
}

/// `slice` clamps rather than aborting, at both boundaries and when the
/// range is inverted.
#[test]
fn row_07_str_slice_clamps() {
    rows_or_skip!();
    agree(
        "row 7",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

export fn main(host: NativeHost): Result<(), Str> {
  let s = "abcdef";
  let a = s.slice(0, 100);
  let b = s.slice(4, 2);
  let c = s.slice(10, 20);
  let d = s.slice(2, 4);
  let e = s.slice(6, 6);
  let _ = io.println(host.stdout, "${a}|${b}|${c}|${d}|${e}").ignore();
  .Ok(())
}
"#,
        "abcdef|||cd|\n",
    );
}

// -------------------------------------------------------------------
// Row 8 — floats
// -------------------------------------------------------------------

/// The end-to-end half of the float promise: the four presentation cases,
/// both boundaries of each, and the three values that are not numbers.
///
/// `native/float_parity.rs` is the corpus — 3.8 million doubles through
/// `$f64` and `buri_rt_show_f64`. This one asks the smaller question that
/// corpus cannot: whether a *compiled program* prints them, which puts the
/// whole pipeline between the constant and the characters.
#[test]
fn row_08_float_rendering() {
    rows_or_skip!();
    agree(
        "row 8",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

export fn main(host: NativeHost): Result<(), Str> {
  let a = 0.1 + 0.2;
  let b = 1.0;
  let c = 1e21;
  let d = 1e20;
  let e = 0.000001;
  let f = 0.0000001;
  let g = 0.0 - 0.0;
  let h = 1.0 / 0.0;
  let i = 0.0 / 0.0;
  let j = 1.0 / 3.0;
  let k = 0.0 - 1.5;
  let _ = io.println(host.stdout, "${a} ${b} ${c} ${d} ${e} ${f} ${g} ${h} ${i} ${j} ${k}").ignore();
  .Ok(())
}
"#,
        "0.30000000000000004 1.0 1e+21 100000000000000000000.0 0.000001 1e-7 0.0 \
             inf NaN 0.3333333333333333 -1.5\n",
    );
}

// -------------------------------------------------------------------
// Row 9 — derived `Show`
// -------------------------------------------------------------------

/// A struct, an enum with all three variant shapes, a nested struct, an
/// `Option` and a `Result` — field order, separators, and the quoting of a
/// `Str` and a `Char`, all of it byte for byte.
///
/// One backend walks a descriptor at run time and the other generated the
/// function at compile time, which is what makes this the row that
/// would cost the most to lose: a `Show` that differed between backends
/// would make every golden test in every repository backend-specific.
#[test]
fn row_09_derived_show() {
    rows_or_skip!();
    agree(
        "row 9",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

export struct Inner { n: I8, flag: Bool }
export enum Shape { Dot, Line(Int, Int), Named { label: Str, at: Inner } }
export struct Outer {
  id: Int,
  tag: Char,
  inner: Inner,
  shape: Shape,
  maybe: Option<Str>,
  res: Result<Int, Str>,
}
derive Show for Inner;
derive Show for Shape;
derive Show for Outer;

export fn main(host: NativeHost): Result<(), Str> {
  let i = Inner { n: 0 - 3, flag: true };
  let o = Outer {
    id: 7,
    tag: 'q',
    inner: i,
    shape: .Named { label: "a\"b\\c\td", at: i },
    maybe: .Some("x"),
    res: .Err("bad"),
  };
  let none: Option<Str> = .None;
  let ok: Result<Int, Str> = .Ok(5);
  let p = Outer { id: 0, tag: 'z', inner: i, shape: .Dot, maybe: none, res: ok };
  let _ = io.println(host.stdout, o.show(host.alloc)).ignore();
  let _ = io.println(host.stdout, Shape.Dot.show(host.alloc)).ignore();
  let _ = io.println(host.stdout, Shape.Line(1, 0 - 2).show(host.alloc)).ignore();
  let _ = io.println(host.stdout, p.show(host.alloc)).ignore();
  .Ok(())
}
"#,
        "Outer { id: 7, tag: 'q', inner: Inner { n: -3, flag: true }, \
             shape: .Named { label: \"a\\\"b\\\\c\\td\", at: Inner { n: -3, flag: true } }, \
             maybe: .Some(\"x\"), res: .Err(\"bad\") }\n\
             .Dot\n\
             .Line(1, -2)\n\
             Outer { id: 0, tag: 'z', inner: Inner { n: -3, flag: true }, shape: .Dot, \
             maybe: .None, res: .Ok(5) }\n",
    );
}

/// Every integer width, at values a double holds exactly — which is every
/// value of every type up to 32 bits, and the exact range of the wider
/// ones. This is the part of "integer `show` at every width" that must
/// agree; [`row_01_integer_show_at_the_64_bit_extremes`] and
/// [`row_04_integer_show_at_the_128_bit_extremes`] are the part that
/// cannot.
#[test]
fn row_09_integer_show_at_every_width() {
    rows_or_skip!();
    agree(
        "row 9 integers",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/number" import * as number;

export fn main(host: NativeHost): Result<(), Str> {
  let a = number.minValue<I8>();
  let b = number.maxValue<I8>();
  let c = number.minValue<I16>();
  let d = number.maxValue<I16>();
  let e = number.minValue<I32>();
  let f = number.maxValue<I32>();
  let g = number.minValue<U8>();
  let h = number.maxValue<U8>();
  let i = number.maxValue<U16>();
  let j = number.maxValue<U32>();
  let k: I64 = 0 - 9007199254740991;
  let l: U64 = 9007199254740991;
  let m: Int = 1234567890123;
  let n: I128 = 0 - 9007199254740991;
  let o: U128 = 9007199254740991;
  let _ = io.println(host.stdout, "${a} ${b} ${c} ${d} ${e} ${f} ${g} ${h} ${i} ${j}").ignore();
  let _ = io.println(host.stdout, "${k} ${l} ${m} ${n} ${o}").ignore();
  .Ok(())
}
"#,
        "-128 127 -32768 32767 -2147483648 2147483647 0 255 65535 4294967295\n\
             -9007199254740991 9007199254740991 1234567890123 -9007199254740991 \
             9007199254740991\n",
    );
}

/// `Bool`, `Char` and `Str` under a derived `Show`, at every escape either
/// backend has an opinion about.
///
/// The two opinions are not the same opinion, and the backends agree about
/// that: a `Str` escapes `"`, `\`, tab, newline, carriage return and every
/// other control character as `\u00XX`; a `Char` is wrapped in single
/// quotes and escapes nothing at all, so `'\\'` prints as one backslash.
/// Whatever one thinks of that, it is one rendering rather than two, which
/// is what the row asks.
#[test]
fn row_09_bool_char_and_str_show() {
    rows_or_skip!();
    agree(
        "row 9 text",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

export struct T { s: Str, c: Char, b: Bool }
derive Show for T;
export struct L { cs: [Char] }
derive Show for L;

export fn main(host: NativeHost): Result<(), Str> {
  let a = T { s: "quote\" back\\ tab\t nl\n cr\r nul\u{0}", c: '"', b: true };
  let b = T { s: "\u{1F600} caf\u{e9}", c: '\u{1F600}', b: false };
  let d = T { s: "", c: '\\', b: true };
  let e = T { s: "bs\u{8} ff\u{c} esc\u{1b} del\u{7f} cash\${x} $5", c: '\'', b: true };
  let _ = io.println(host.stdout, a.show(host.alloc)).ignore();
  let _ = io.println(host.stdout, b.show(host.alloc)).ignore();
  let _ = io.println(host.stdout, d.show(host.alloc)).ignore();
  let _ = io.println(host.stdout, e.show(host.alloc)).ignore();
  let _ = io.println(host.stdout, "${a.s.length()} ${b.s.length()} ${a.b} ${b.b}").ignore();
  let l = L { cs: ['\n', '\r', '\t', '\0', '\u{1b}', '\u{7f}', '"', '$'] };
  let _ = io.println(host.stdout, l.show(host.alloc)).ignore();
  .Ok(())
}
"#,
        concat!(
            r#"T { s: "quote\" back\\ tab\t nl\n cr\r nul\0", c: '"', b: true }"#,
            "\n",
            "T { s: \"\u{1F600} caf\u{e9}\", c: '\u{1F600}', b: false }\n",
            r#"T { s: "", c: '\\', b: true }"#,
            "\n",
            r#"T { s: "bs\u{8} ff\u{c} esc\u{1b} del\u{7f} cash\${x} $5", c: '\'', b: true }"#,
            "\n30 6 true false\n",
            r#"L { cs: ['\n', '\r', '\t', '\0', '\u{1b}', '\u{7f}', '"', '$'] }"#,
            "\n",
        ),
    );
}

/// **Derived `Show` escapes every character `Char.isPrintable` refuses, as
/// `buri format` does**, not only C0 and `DEL`: a next line, a zero-width
/// space, a no-break space, a bidirectional override, a line separator and a
/// byte-order mark.
#[test]
fn derived_show_escapes_every_unprintable_character() {
    rows_or_skip!();
    agree(
        "unprintable show",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

export struct T { s: Str, cs: [Char] }
derive Show for T;

export fn main(host: NativeHost): Result<(), Str> {
  let t = T {
    s: "a\u{85}b\u{200b}c\u{a0}d\u{202e}e\u{2028}f\u{feff}g\u{e9}",
    cs: ['\u{85}', '\u{200b}', '\u{a0}', '\u{e000}', '\u{1F600}'],
  };
  let _ = io.println(host.stdout, t.show(host.alloc)).ignore();
  .Ok(())
}
"#,
        concat!(
            r#"T { s: "a\u{85}b\u{200b}c\u{a0}d\u{202e}e\u{2028}f\u{feff}g"#,
            "\u{e9}",
            r#"", cs: ['\u{85}', '\u{200b}', '\u{a0}', '\u{e000}', '"#,
            "\u{1F600}",
            "'] }\n",
        ),
    );
}

/// The miscompile a row test found by refusing to build.
///
/// `Str` widens to `Template` in argument position, and it does that by
/// *wrapping* the expression in a one-hole `Template`; lowering hands a
/// string hole's value straight back, typed `Str`. So a `match` whose type
/// is `Template` because one arm interpolates had arms producing `Str`, and
/// the native pipeline rejected its own IR — "b3 passes v8 to b1, whose
/// parameter is a different type" — on a program the JavaScript backend
/// compiles and runs. `lower.rs`'s interner now maps `Template` to `Str`,
/// which is what they are natively.
///
/// Its own row because the shape is ordinary — a `match` producing a
/// message — and because a regression here is a *refusal to compile*
/// rather than a wrong answer, which no comparison of outputs would catch.
#[test]
fn row_09_a_match_over_a_literal_and_an_interpolation() {
    rows_or_skip!();
    agree(
        "row 9 template join",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

export fn main(host: NativeHost): Result<(), Str> {
  let o: Option<Int> = .Some(5);
  let n: Option<Int> = .None;
  let a = match (o) { .Some(v) => "some ${v}", .None => "none" };
  let b = match (n) { .Some(v) => "some ${v}", .None => "none" };
  let _ = io.println(host.stdout, a).ignore();
  let _ = io.println(host.stdout, b).ignore();
  .Ok(())
}
"#,
        "some 5\nnone\n",
    );
}

/// Derived `Equal` and `Ordered`: the *verdicts*, over a struct compared
/// field-by-field and an enum compared by variant order and then payload.
#[test]
fn row_09_derived_eq_and_ord_verdicts() {
    rows_or_skip!();
    agree(
        "row 9 eq ord",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/order" import { Order };

export struct P { a: Int, b: Str }
export enum E { A, B(Int), C { x: Int } }
derive Equal, Ordered for P;
derive Equal, Ordered for E;

fn name(o: Order): Str { match (o) { .Less => "lt", .Equal => "eq", .Greater => "gt" } }

export fn main(host: NativeHost): Result<(), Str> {
  let p = P { a: 1, b: "m" };
  let q = P { a: 1, b: "n" };
  let r = P { a: 2, b: "a" };
  let x = name(p.compare(q));
  let y = name(r.compare(q));
  let z = name(p.compare(p));
  let eq = p == q;
  let ee = name(E.A.compare(E.B(1)));
  let ef = name(E.B(2).compare(E.B(1)));
  let eg = name(E.C { x: 1 }.compare(E.B(9)));
  let _ = io.println(host.stdout, "${x} ${y} ${z} ${eq} ${ee} ${ef} ${eg}").ignore();
  .Ok(())
}
"#,
        "lt gt eq false lt gt gt\n",
    );
}

/// Derived `Ordered` over `Str` fields: every verdict, a prefix, a tie the
/// next field breaks, and the order a sort and an ordered map keyed by it
/// read back. The strings are built at run time, so two equal ones are two
/// blocks.
#[test]
fn row_09_derived_ord_over_text() {
    rows_or_skip!();
    agree(
        "row 9 ord text",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/order" import { Order };
from "core/orderedmap" import * as orderedmap;
from "core/str" import * as str;

export struct Name(Str);
export struct P { name: Str, n: Int }
derive Equal, Ordered for Name;
derive Equal, Ordered for P;

fn name(o: Order): Str { match (o) { .Less => "lt", .Equal => "eq", .Greater => "gt" } }

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let users = "users.".concat(ctx, "name");
  let a = Name(users);
  let same = Name("users.".concat(ctx, "name"));
  let longer = Name("users.".concat(ctx, "names"));
  let lower = Name("users.age");
  let x = str.format(ctx, "${name(a.compare(same))} ${name(a.compare(longer))} ${name(longer.compare(a))}");
  let y = str.format(ctx, "${name(a.compare(lower))} ${name(lower.compare(a))} ${name(Name("").compare(a))}");
  let p = P { name: users, n: 2 };
  let z = str.format(ctx, "${name(p.compare(P { name: users, n: 3 }))} ${name(p.compare(P { name: users, n: 1 }))}");
  let w = str.format(ctx, "${name(p.compare(P { name: "users.namf", n: 0 }))} ${name(p.compare(P { name: "users.namd", n: 9 }))}");
  let sorted = [longer, lower, same, Name("")].sort(ctx);
  let s = sorted.map(ctx, fn(k) => k.0.length());
  let m = orderedmap.of(ctx, [(longer, 1), (lower, 2), (a, 3)]);
  let order = m.values(ctx);
  let _ = io.println(host.stdout, "${x} | ${y} | ${z} | ${w} | ${s} | ${order}").ignore();
  .Ok(())
}
"#,
        "eq lt gt | gt lt lt | lt gt | lt gt | [0, 9, 10, 11] | [2, 3, 1]\n",
    );
}

/// Derived `Equal` over an `F64` field: the float facts SPEC 6.2 and 7.2 pin, on
/// every backend.
///
/// SPEC 6.2: "`==` on floats is an equivalence relation … `-0.0` equals `0.0`
/// and `NaN` equals `NaN`." SPEC 7.2: a derived `Equal` inherits that, so it is
/// reflexive at every value. The same rule is read here at four depths — the
/// bare primitive, two separately built aggregates, one aggregate against
/// itself, and the sign of zero the comparison must ignore — and the ordering
/// operators are read beside them because they did *not* move: `NaN < NaN` is
/// still false, which is what makes the ruling a change to `==` alone.
///
/// Every value below is built by a call so that two equal values are two
/// objects; written as literals the compiler may share one, and then the
/// comparison would be answered by identity and would prove nothing. That is
/// what `built` asks and `itself` does not: `itself` is the referential case, and
/// the two now agree because `==` is reflexive rather than because one
/// backend has objects and the other does not.
#[test]
fn row_09_derived_eq_on_a_float_field() {
    rows_or_skip!();
    agree(
        "row 9 float eq",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

export struct F { x: Float }
derive Equal for F;

fn mk(x: Float): F { F { x: x } }
fn zeroF(): Float { 0.0 }
fn negZeroF(): Float { -0.0 }
fn notANumber(): Float { zeroF() / zeroF() }

export fn main(host: NativeHost): Result<(), Str> {
  let n = notANumber();
  let bare = n == n;
  let built = mk(notANumber()) == mk(notANumber());
  let f = mk(notANumber());
  let itself = f == f;
  let mixed = mk(notANumber()) == mk(zeroF());
  let pz = mk(zeroF()) == mk(negZeroF());
  let nz = mk(negZeroF()) == mk(zeroF());
  let lt = n < n;
  let le = n <= n;
  let _ = io.println(host.stdout, "${bare} ${built} ${itself} ${mixed} ${pz} ${nz} ${lt} ${le}").ignore();
  .Ok(())
}
"#,
        "true true true false true true false false\n",
    );
}

/// `contains` over every shape a derived `Equal` reads: an empty list, floats
/// with `NaN` and both zeros, text built at run time against a literal of the
/// same bytes, a record nested in a record, and an enum with payloads. A
/// hand-written `Equal` that is never true answers false even for the very
/// value the list holds.
#[test]
fn row_09_contains_over_derived_equal() {
    rows_or_skip!();
    agree(
        "row 9 contains",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

export struct Name(Str);
export struct F { x: Float }
export struct P { name: Name, at: F }
export struct Outer { p: P, n: Int }
export enum Shape { Dot, Circle(Float), Named(Str, Int) }
export struct Never(Int);
derive Equal for Name;
derive Equal for F;
derive Equal for P;
derive Equal for Outer;
derive Equal for Shape;

impl Equal for Never {
    fn equal(self, other: Never): Bool { false }
}

fn zeroF(): Float { 0.0 }
fn negZeroF(): Float { -0.0 }
fn notANumber(): Float { zeroF() / zeroF() }

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let empty: [Int] = [];
  let nothing: [Name] = [];
  let e = str.format(ctx, "${empty.contains(0)} ${nothing.contains(Name("a"))}");
  let floats = [1.5, notANumber(), zeroF()];
  let f = str.format(ctx, "${floats.contains(notANumber())} ${floats.contains(negZeroF())} ${floats.contains(2.5)}");
  let fs = [F { x: notANumber() }, F { x: negZeroF() }];
  let g = str.format(ctx, "${fs.contains(F { x: notANumber() })} ${fs.contains(F { x: zeroF() })} ${fs.contains(F { x: 1.0 })}");
  let built = "users.".concat(ctx, "name");
  let texts = ["users.age", built];
  let names = [Name("users.age"), Name(built)];
  let t = str.format(ctx, "${texts.contains("users.name")} ${texts.contains("users.nam")} ${names.contains(Name("users.".concat(ctx, "name")))} ${names.contains(Name("users.names"))}");
  let p = P { name: Name(built), at: F { x: notANumber() } };
  let outers = [Outer { p: p, n: 1 }, Outer { p: P { name: Name("b"), at: F { x: 2.0 } }, n: 2 }];
  let o = str.format(ctx, "${outers.contains(Outer { p: P { name: Name("users.name"), at: F { x: notANumber() } }, n: 1 })} ${outers.contains(Outer { p: p, n: 2 })} ${outers.contains(Outer { p: P { name: Name("b"), at: F { x: 2.0 } }, n: 2 })}");
  let shapes = [Shape.Dot, Shape.Circle(notANumber()), Shape.Named(built, 3)];
  let s = str.format(ctx, "${shapes.contains(Shape.Dot)} ${shapes.contains(Shape.Circle(notANumber()))} ${shapes.contains(Shape.Circle(1.0))} ${shapes.contains(Shape.Named("users.name", 3))} ${shapes.contains(Shape.Named("users.name", 4))} ${[Shape.Circle(1.0)].contains(Shape.Dot)}");
  let never = Never(1);
  let n = str.format(ctx, "${[never].contains(never)} ${never == never}");
  let _ = io.println(host.stdout, "${e} | ${f} | ${g} | ${t} | ${o} | ${s} | ${n}").ignore();
  .Ok(())
}
"#,
        "false false | true true false | true true false | true false true false | true false true | true true false true false false | false false\n",
    );
}

/// `==` and `compare` on `Str`s that share their bytes: slices from the same
/// first byte, of the same and of different lengths, the empty slices, and a
/// copy built apart, bare and through a derived `Equal` and `Ordered`.
#[test]
fn row_09_text_that_shares_its_bytes() {
    rows_or_skip!();
    agree(
        "row 9 shared text",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/order" import { Order };
from "core/str" import * as str;

export struct Name(Str);
derive Equal, Ordered for Name;

fn name(o: Order): Str { match (o) { .Less => "lt", .Equal => "eq", .Greater => "gt" } }

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let s = "users.".concat(ctx, "name");
  let whole = s.slice(0, 10);
  let head = s.slice(0, 5);
  let copy = "users.".concat(ctx, "name");
  let none = s.slice(0, 0);
  let tail = s.slice(6, 10);
  let e = str.format(ctx, "${s == whole} ${s == copy} ${s == head} ${head == s} ${none == ""} ${none == s.slice(4, 4)} ${tail == "name"} ${s != head}");
  let c = str.format(ctx, "${name(s.compare(whole))} ${name(head.compare(s))} ${name(s.compare(head))} ${name(none.compare(s))} ${name(s.compare(none))} ${name(s.compare(copy))} ${name(tail.compare(s))}");
  let o = str.format(ctx, "${head < s} ${s <= whole} ${s > head} ${none >= none}");
  let d = str.format(ctx, "${Name(s) == Name(whole)} ${Name(head) == Name(s)} ${name(Name(head).compare(Name(s)))} ${name(Name(s).compare(Name(whole)))} ${[Name(head), Name(none)].contains(Name(s))} ${[Name(head), Name(whole)].contains(Name(s))}");
  let _ = io.println(host.stdout, "${e} | ${c} | ${o} | ${d}").ignore();
  .Ok(())
}
"#,
        "true true false false true true true true | eq lt gt lt gt eq lt | true true true true | true false lt eq false true\n",
    );
}

/// `contains` asks each element in order and stops at the first that is
/// equal: an element after it whose `Equal` would abort is never asked, and
/// one before a list's only match is.
#[test]
fn row_11_contains_asks_in_order_and_stops_at_a_match() {
    rows_or_skip!();
    let source = |needle: i32| {
        format!(
            r#"
from "native" import {{ NativeHost }};
from "core/io" import * as io;

export struct Q(Int);

impl Equal for Q {{
    fn equal(self, other: Q): Bool {{ 12 / self.0 == 12 / other.0 }}
}}

export fn main(host: NativeHost): Result<(), Str> {{
  let zero = "".length();
  let qs = [Q(1), Q(2), Q(zero), Q(3)];
  let _ = io.println(host.stdout, "before").ignore();
  let _ = io.println(host.stdout, "${{qs.contains(Q({needle}))}}").ignore();
  .Ok(())
}}
"#
        )
    };
    agree("row 11 contains stops", &source(2), "before\ntrue\n");
    abort_agrees(
        "row 11 contains asks",
        &source(5),
        "before\n",
        "division by zero",
    );
}

/// `==` on floats in every position a comparison can be read from.
///
/// The row above reads the comparison as a **value**; this one reads the same
/// source comparison from the four places a *branch* consumes one. They are not
/// the same code path: a backend is free to fuse a comparison into the
/// terminator that tests it, and the stencil backend did — with C's `==` rather
/// than the language's equivalence. So `a == b` was true and `if (a == b)` took
/// the false edge in one program, and a `compare` written as a chain of `if`s
/// silently stopped being a total order (buri-lang/buri#40).
///
/// `lt` and `le` are here for the same reason they are in the row above: `<`
/// and friends stay IEEE-754, so a fix that reached too far would show up as
/// those two moving rather than as the five before them.
#[test]
fn row_09_float_equality_is_the_same_in_every_position() {
    rows_or_skip!();
    agree(
        "row 9 float eq positions",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

fn zeroF(): Float { 0.0 }
fn notANumber(): Float { zeroF() / zeroF() }

fn asValue(a: Float, b: Float): Bool { a == b }
fn asCondition(a: Float, b: Float): Bool { if (a == b) { true } else { false } }
fn boundThenCondition(a: Float, b: Float): Bool {
  let equal = a == b;
  if (equal) { true } else { false }
}
fn asGuard(a: Float, b: Float): Bool {
  match (a) { _ if a == b => true, _ => false }
}
fn negated(a: Float, b: Float): Bool { if (!(a == b)) { false } else { true } }
fn ltCondition(a: Float, b: Float): Bool { if (a < b) { true } else { false } }
fn leCondition(a: Float, b: Float): Bool { if (a <= b) { true } else { false } }

export fn main(host: NativeHost): Result<(), Str> {
  let n = notANumber();
  let v = asValue(n, n);
  let c = asCondition(n, n);
  let b = boundThenCondition(n, n);
  let g = asGuard(n, n);
  let x = negated(n, n);
  let lt = ltCondition(n, n);
  let le = leCondition(n, n);
  let ord = asCondition(1.5, 1.5);
  let neq = asCondition(1.5, 2.5);
  let _ = io.println(host.stdout, "${v} ${c} ${b} ${g} ${x} ${lt} ${le} ${ord} ${neq}").ignore();
  .Ok(())
}
"#,
        "true true true true true false false true false\n",
    );
}

/// Derived `Hash`: the *numbers*, not merely the verdicts.
///
/// A hash is the one derive whose output is a value a program can print, so
/// "agrees" means the same integer rather than the same partition.
/// `deriveHash` is emitted at every primitive and claims to match `$hash`
/// byte for byte; this pins that end to end, through a struct and an enum
/// rather than only at the primitives.
#[test]
fn row_09_derived_hash_values() {
    rows_or_skip!();
    agree(
        "row 9 hash",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

export struct P { a: Int, b: Str }
export enum E { A, B(Int) }
derive Hash for P;
derive Hash for E;

export fn main(host: NativeHost): Result<(), Str> {
  let p = P { a: 1, b: "m" };
  let h = p.hash();
  let i = E.A.hash();
  let j = E.B(7).hash();
  let k = (0 - 1).hash();
  let l = "".hash();
  let m = 'z'.hash();
  let n = false.hash();
  let _ = io.println(host.stdout, "${h} ${i} ${j} ${k} ${l} ${m} ${n}").ignore();
  .Ok(())
}
"#,
        "4152125875 3950255460 2709250641 4193493326 2166136261 4278997933 84696351\n",
    );
}

/// **An `Option` inside an `Option` hashes the same number on every backend,
/// and `.Some` is mixed in, so distinct small values hash apart.** In order:
/// `.None`, `.Some(.None)`, `.Some(.Some(.None))`, `.Some(.Some(1))`, and a
/// derived struct holding `.Some(.None)`; then whether `.None` and `.Some(0)`,
/// `.Some(.None)` and `.Some(.Some(1))`, and `.Some(.Some(0))` and `.Some(.None)`
/// hash alike.
#[test]
fn nested_options_hash_alike() {
    rows_or_skip!();
    agree(
        "nested option hash",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

export struct Boxed { inner: Option<Option<Int>> }
derive Hash for Boxed;

export fn main(host: NativeHost): Result<(), Str> {
  let none: Option<Option<Int>> = .None;
  let someNone: Option<Option<Int>> = .Some(.None);
  let deep: Option<Option<Option<Int>>> = .Some(.Some(.None));
  let one: Option<Option<Int>> = .Some(.Some(1));
  let boxed = Boxed { inner: .Some(.None) };
  let a = none.hash();
  let b = someNone.hash();
  let c = deep.hash();
  let d = one.hash();
  let e = boxed.hash();
  let _ = io.println(host.stdout, "${a} ${b} ${c} ${d} ${e}").ignore();
  let noneInt: Option<Int> = .None;
  let zero: Option<Int> = .Some(0);
  let someZero: Option<Option<Int>> = .Some(.Some(0));
  let x = noneInt.hash() == zero.hash();
  let y = b == d;
  let z = someZero.hash() == b;
  let _ = io.println(host.stdout, "${x} ${y} ${z}").ignore();
  .Ok(())
}
"#,
        "84696351 3950255460 835501781 818724162 835501781\nfalse false false\n",
    );
}

/// **Every bit of a wide integer reaches its hash, and every backend answers
/// the same number** (buri-lang/buri#273). Only the low 32 bits were mixed, so
/// `2^32` hashed as `0` and a `Map` of keys that differ only above bit 32 kept
/// them all in one collision list.
///
/// The first value is `0.hash()`, which a value that fits an `I32` still
/// hashes as. The rest are, in order, `Int` at `2^32`, `-2^32`, `2^31` and
/// `-2^31 - 1`; `U64` at `2^32` and its maximum; `I128` and `U128` at `2^64`;
/// a derived struct holding `2^32`, then `0`; and
/// one holding an `I128` and a `U64`.
#[test]
fn wide_integers_hash_every_bit() {
    rows_or_skip!();
    agree(
        "wide hash",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

export struct P { a: Int }
derive Hash for P;
export struct W { a: I128, b: U64 }
derive Hash for W;

export fn main(host: NativeHost): Result<(), Str> {
  let big: Int = 4294967296;
  let u: U64 = 4294967296;
  let umax: U64 = 18446744073709551615;
  let i: I128 = 18446744073709551616;
  let v: U128 = 18446744073709551616;
  let a = (0).hash();
  let b = big.hash();
  let c = (0 - big).hash();
  let d = (2147483648).hash();
  let e = (0 - 2147483649).hash();
  let _ = io.println(host.stdout, "${a} ${b} ${c} ${d} ${e}").ignore();
  let _ = io.println(host.stdout, "${u.hash()} ${umax.hash()} ${i.hash()} ${v.hash()}").ignore();
  let _ = io.println(host.stdout, "${P { a: big }.hash()} ${P { a: 0 }.hash()} ${W { a: i, b: umax }.hash()}").ignore();
  .Ok(())
}
"#,
        "84696351 276207162 3985204896 2440468429 3061387427\n\
         276207162 1670721689 1236334116 1236334116\n\
         214582783 3950255460 2005741550\n",
    );
}

/// **Every bit of a float reaches its hash, and every backend answers the same
/// number** (follows buri-lang/buri#273). A float mixed `ToUint32(trunc(x))`,
/// so `0.1` and `0.2` both hashed as `0.hash()`.
///
/// The first line is `0.1`, `0.2`, `0.5`, `-2.75`, `2^32`, `2^33 + 0.5` and
/// the infinities. The second is NaN, `-0.0`, then `3.0`, `3e9` and `-2^31`,
/// which hash as the integers they hold, then an `F32` `0.1` and `1.5`. The
/// last is a derived struct, a tuple and an `Option`.
#[test]
fn floats_hash_every_bit() {
    rows_or_skip!();
    agree(
        "float hash",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/math" import * as math;
from "core/order" import { Hash };

export struct P { a: F64 }
derive Hash for P;

fn hashOf<K: Hash>(key: K): U64 {
  key.hash()
}

export fn main(host: NativeHost): Result<(), Str> {
  let a: F64 = 0.1;
  let b: F64 = 0.2;
  let c: F64 = 0.5;
  let d: F64 = -2.75;
  let e: F64 = 4294967296.0;
  let f: F64 = 8589934592.5;
  let g: F32 = 0.1;
  let k: F32 = 1.5;
  let three: F64 = 3.0;
  let wide: F64 = 3000000000.0;
  let low: F64 = -2147483648.0;
  let _ = io.println(host.stdout, "${a.hash()} ${b.hash()} ${c.hash()} ${d.hash()} ${e.hash()} ${f.hash()} ${math.INFINITY.hash()} ${math.NEG_INFINITY.hash()}").ignore();
  let _ = io.println(host.stdout, "${math.NAN.hash()} ${(-0.0).hash()} ${three.hash()} ${wide.hash()} ${low.hash()} ${g.hash()} ${k.hash()}").ignore();
  let _ = io.println(host.stdout, "${P { a: a }.hash()} ${hashOf((a, 1))} ${hashOf(Option.Some(a))}").ignore();
  .Ok(())
}
"#,
        "51662052 2186191668 210923880 266185427 3127566562 3901354779 3429563704 1282028472\n\
         3428180608 84696351 101473970 1347956511 2232179999 3745142943 206980928\n\
         3725239745 2205798143 3725239745\n",
    );
}

/// `core/math`'s twelve transcendentals besides `power` print the same bits on
/// every backend: each is fdlibm's, written out in `cli/runtime/math.rs` and
/// again in `runtime.js`, rather than a call into the platform libm or into
/// `Math.*`.
///
/// One line per function. The inputs are ordinary values, zeros and
/// subnormals, the infinities and `NaN`, values beside multiples of pi/2,
/// arguments big enough to need the long reduction (`1e22`, `1e300`, `2^1023`),
/// `exp` beside its overflow and underflow thresholds, logarithms beside one,
/// `asin` and `acos` at ±1 and just past them, and `atan2` at every sign.
#[test]
fn transcendentals_print_the_same_bits_everywhere() {
    rows_or_skip!();
    let trig = "0.0 -0.0 5e-324 1e-300 1e-8 0.5 0.7853981633974483 1.0 1.5707963267948966 \
                2.0 3.141592653589793 -3.141592653589793 4.71238898038469 6.283185307179586 \
                10.0 10.488018476297519 14.986056979268252 100.0 1647099.3291652855 1e10 1e22 -1e22 1e300 1.0623993833761259e60 8.98846567431158e307 \
                1.7976931348623157e308 INF NEG_INF NAN";
    let logs = "0.0 -0.0 -1.0 5e-324 2.2250738585072014e-308 1e-300 0.5 0.999 0.9999999999999999 \
                1.0 1.0000000000000002 1.001 2.0 2.718281828459045 3.6341230999549845 9.55121436639741 10.0 10.905351145029538 1000.0 1024.0 1e300 \
                1.7976931348623157e308 INF NEG_INF NAN";
    let inverse = "0.0 -0.0 5e-324 1e-10 0.18182375497104442 0.25 -0.2500536935974873 0.33699135824968085 0.5 -0.5 0.7 0.975 -0.99 0.9999999999999999 \
                   1.0 -1.0 1.0000000000000002 -1.0000000000000002 2.0 INF NAN";
    let rows = [
        (
            "cubeRoot",
            "0.0 -0.0 5e-324 1e-310 2.2250738585072014e-308 0.001 0.125 0.21701519291204008 1.0 -1.0 2.0 3.0 \
             27.0 -27.0 74.05242169084086 1000.0 1e300 1.7976931348623157e308 INF NEG_INF NAN",
        ),
        (
            "exp",
            "0.0 -0.0 5e-324 1e-10 0.34657359027997264 0.5 1.0 -1.0 1.0397 4.007784147850257 10.0 19.27381354937911 100.0 700.0 \
             709.78 709.782712893384 709.79 -708.4 -745.13 -745.14 -1000.0 INF NEG_INF NAN",
        ),
        ("ln", logs),
        ("log10", logs),
        ("log2", logs),
        ("sin", trig),
        ("cos", trig),
        ("tan", trig),
        ("asin", inverse),
        ("acos", inverse),
        (
            "atan",
            "0.0 -0.0 5e-324 1e-10 0.4375 0.5 0.6875 1.0 -1.0 1.1875 2.0 -2.3661673923363624 2.4375 10.0 14.746215826735408 1e20 \
             1e300 INF NEG_INF NAN",
        ),
    ];
    let pairs = "0.0,0.0 0.0,-0.0 -0.0,0.0 -0.0,-0.0 1.0,0.0 -1.0,0.0 1.0,-0.0 0.0,1.0 \
                 0.0,-1.0 -0.0,-1.0 1.0,1.0 1.0,-1.0 -1.0,-1.0 -1.0,1.0 0.5,1.0 3.0,4.0 0.3604281021038602,3.1269058780755365 4.498257185548596,-4.871141705292001 \
                 INF,INF INF,NEG_INF NEG_INF,INF NEG_INF,NEG_INF 1.0,INF 1.0,NEG_INF \
                 -1.0,NEG_INF INF,1.0 1e300,1e-300 1e-300,-1e300 1e-300,1e300 5e-324,-1.0 \
                 NAN,1.0 1.0,NAN";
    let operand = |x: &str| match x {
        "INF" => String::from("math.INFINITY"),
        "NEG_INF" => String::from("math.NEG_INFINITY"),
        "NAN" => String::from("math.NAN"),
        x => x.to_owned(),
    };
    let mut lines: Vec<(&str, Vec<String>)> = rows
        .iter()
        .map(|(name, inputs)| {
            let calls = inputs
                .split_whitespace()
                .map(|x| format!("${{math.{name}({})}}", operand(x)))
                .collect();
            (*name, calls)
        })
        .collect();
    let atan2 = pairs
        .split_whitespace()
        .map(|pair| {
            let (y, x) = pair.split_once(',').unwrap();
            format!("${{math.atan2({}, {})}}", operand(y), operand(x))
        })
        .collect();
    lines.push(("atan2", atan2));
    let body: String = lines
        .iter()
        .map(|(name, calls)| {
            format!(
                "  let _ = io.println(host.stdout, \"{name} {}\").ignore();\n",
                calls.join(" ")
            )
        })
        .collect();
    let source = format!(
        "from \"native\" import {{ NativeHost }};\n\
         from \"core/io\" import * as io;\n\
         from \"core/math\" import * as math;\n\
         \n\
         export fn main(host: NativeHost): Result<(), Str> {{\n{body}  .Ok(())\n}}\n"
    );
    agree("transcendentals", &source, TRANSCENDENTALS);
}

const TRANSCENDENTALS: &str = "cubeRoot 0.0 -0.0 1.7031839360032603e-108 4.641588833612774e-104 2.812644285236262e-103 0.1 0.5 0.6009385246241801 1.0 -1.0 1.2599210498948732 1.4422495703074083 3.0 -3.0 4.199327588704068 10.0 1e+100 5.643803094122362e+102 inf -inf NaN\n\
    exp 1.0 1.0 1.0 1.0000000001 1.414213562373095 1.6487212707001282 2.7182818284590455 0.36787944117144233 2.8283683765492893 55.024808537419304 22026.465794806718 234698800.3475952 2.6881171418161356e+43 1.0142320547350045e+304 1.7928227943945155e+308 1.7976931348622732e+308 inf 2.217119081664265e-308 5e-324 0.0 0.0 inf 0.0 NaN\n\
    ln -inf -inf NaN -744.4400719213812 -708.3964185322641 -690.7755278982137 -0.6931471805599453 -0.0010005003335835344 -1.1102230246251565e-16 0.0 2.2204460492503128e-16 0.0009995003330834232 0.6931471805599453 1.0 1.290367843906301 2.256668305193715 2.302585092994046 2.3892535995046846 6.907755278982137 6.931471805599453 690.7755278982137 709.782712893384 inf NaN NaN\n\
    log10 -inf -inf NaN -323.3062153431158 -307.6526555685888 -300.0 -0.3010299956639812 -0.0004345117740176917 -4.821637332766436e-17 0.0 9.64327466553287e-17 0.0004340774793185929 0.3010299956639812 0.4342944819032518 0.5603996342339032 0.9800585924315939 1.0 1.0376396541323665 3.0 3.010299956639812 300.0 308.25471555991675 inf NaN NaN\n\
    log2 -inf -inf NaN -1074.0 -1022.0 -996.5784284662087 -1.0 -0.0014434168696687186 -1.6017132519074588e-16 0.0 3.203426503814917e-16 0.0014419741739063218 1.0 1.4426950408889634 1.8616072893262046 3.2556841728342745 3.321928094887362 3.446964319431514 9.965784284662087 10.0 996.5784284662087 1024.0 inf NaN NaN\n\
    sin 0.0 -0.0 5e-324 1e-300 1e-8 0.479425538604203 0.7071067811865475 0.8414709848078965 1.0 0.9092974268256817 1.2246467991473532e-16 -1.2246467991473532e-16 -1.0 -2.4492935982947064e-16 -0.5440211108893698 -0.8739350968722678 0.6608166317743674 -0.5063656411097588 -6.420676210313675e-11 -0.4875060250875107 -0.8522008497671888 0.8522008497671888 -0.8178819121159085 -0.8024735185923185 0.563127779850884 0.004961954789184062 NaN NaN NaN\n\
    cos 1.0 1.0 1.0 1.0 1.0 0.8775825618903728 0.7071067811865476 0.5403023058681398 6.123233995736766e-17 -0.4161468365471424 -1.0 -1.0 -1.8369701987210297e-16 1.0 -0.8390715290764524 -0.4860426385152439 -0.750547386359036 0.8623188722876839 1.0 0.873119622676856 0.523214785395139 0.523214785395139 -0.5753861119575491 0.5966877340435816 -0.826369834614148 -0.9999876894265599 NaN NaN NaN\n\
    tan 0.0 -0.0 5e-324 1e-300 1e-8 0.5463024898437905 0.9999999999999999 1.5574077246549023 16331239353195370.0 -2.185039863261519 -1.2246467991473532e-16 1.2246467991473532e-16 5443746451065123.0 -2.4492935982947064e-16 0.6483608274590866 1.7980626134817146 -0.8804462500096637 -0.5872139151569291 -6.420676210313675e-11 -0.5583496378112418 -1.628778225606899 1.628778225606899 1.4214488238747245 -1.344880199152387 -0.6814476476066215 -0.004962015874444895 NaN NaN NaN\n\
    asin 0.0 -0.0 5e-324 1e-10 0.182840804615687 0.25268025514207865 -0.2527357100481507 0.3437195053709651 0.5235987755982989 -0.5235987755982989 0.775397496610753 1.3467210414930773 -1.4292568534704693 1.5707963118937354 1.5707963267948966 -1.5707963267948966 NaN NaN NaN NaN NaN\n\
    acos 1.5707963267948966 1.5707963267948966 1.5707963267948966 1.5707963266948965 1.3879555221792097 1.318116071652818 1.8235320368430474 1.2270768214239316 1.0471975511965979 2.0943951023931957 0.7953988301841436 0.22407528530181936 3.000053180265366 1.4901161193847656e-8 0.0 3.141592653589793 NaN NaN NaN NaN NaN\n\
    atan 0.0 -0.0 5e-324 1e-10 0.4124104415973873 0.4636476090008061 0.6022873461349642 0.7853981633974483 -0.7853981633974483 0.870903457075653 1.1071487177940904 -1.1709395801183224 1.1814796049617557 1.4711276743037347 1.5030859857598844 1.5707963267948966 1.5707963267948966 1.5707963267948966 -1.5707963267948966 NaN\n\
    atan2 0.0 3.141592653589793 -0.0 -3.141592653589793 1.5707963267948966 -1.5707963267948966 1.5707963267948966 0.0 3.141592653589793 -3.141592653589793 0.7853981633974483 2.356194490192345 -2.356194490192345 -0.7853981633974483 0.4636476090008061 0.6435011087932844 0.1147602315147123 2.3959716244040576 0.7853981633974483 2.356194490192345 -0.7853981633974483 -2.356194490192345 0.0 3.141592653589793 -3.141592653589793 1.5707963267948966 1.5707963267948966 3.141592653589793 0.0 3.141592653589793 NaN NaN\n";

/// One `%` line per case, each answered four ways: operands in the frame
/// (parameters), in CPS registers (products), read out of a struct's fields,
/// and bound by `let`. So every line is the expected value four times.
fn float_remainder_program(
    ty: &str,
    cases: &[(&str, &str, &str)],
    by_constant: &[(&str, &str)],
) -> (String, String) {
    let mut source = format!(
        r#"
from "native" import {{ NativeHost }};
from "core/io" import * as io;

export struct P {{ a: {ty}, b: {ty} }}

// `show` of an `F32` widens it, so `toF64` prints the same text.
fn wide(x: {ty}): F64 {{ x.toF64() }}
fn zero(): {ty} {{ 0.0 }}
fn inf(): {ty} {{ 1.0 / zero() }}
fn nan(): {ty} {{ zero() / zero() }}
fn params(a: {ty}, b: {ty}): {ty} {{ a % b }}
fn regs(a: {ty}, b: {ty}, one: {ty}): {ty} {{ (a * one) % (b * one) }}
fn fields(p: P): {ty} {{ p.a % p.b }}
fn byTwo(a: {ty}): {ty} {{ a % 2.0 }}
fn byNegativeTwo(a: {ty}): {ty} {{ a % -2.0 }}
fn bySeven(a: {ty}): {ty} {{ a % 7.0 }}
fn byZero(a: {ty}): {ty} {{ a % 0.0 }}
fn ofFiveAndAHalf(b: {ty}): {ty} {{ 5.5 % b }}

export fn main(host: NativeHost): Result<(), Str> {{
"#
    );
    let mut expected = String::new();
    for (a, b, want) in cases {
        source.push_str(&format!(
            "  let x: {ty} = {a};\n  let y: {ty} = {b};\n  \
             let _ = io.println(host.stdout, \"${{wide(params({a}, {b}))}} ${{wide(regs({a}, {b}, 1.0))}} \
             ${{wide(fields(P {{ a: {a}, b: {b} }}))}} ${{wide(x % y)}}\").ignore();\n"
        ));
        expected.push_str(&format!("{want} {want} {want} {want}\n"));
    }
    for (call, want) in by_constant {
        source.push_str(&format!(
            "  let _ = io.println(host.stdout, \"${{wide({call})}}\").ignore();\n"
        ));
        expected.push_str(&format!("{want}\n"));
    }
    source.push_str("  .Ok(())\n}\n");
    (source, expected)
}

/// Float `%` is C's `fmod`: exact, with the dividend's sign. Signs, a zero
/// divisor, `±0` and infinite dividends, infinite divisors, NaN operands,
/// quotients far past 2^53, and subnormals. `show` is the shortest round trip,
/// so each line pins the bits. NaN's payload is not pinned: hosts disagree on it.
#[test]
fn float_remainder_at_f64() {
    rows_or_skip!();
    let (source, expected) = float_remainder_program(
        "F64",
        &[
            ("5.5", "2.0", "1.5"),
            ("-5.5", "2.0", "-1.5"),
            ("5.5", "-2.0", "1.5"),
            ("-5.5", "-2.0", "-1.5"),
            ("-4.0", "2.0", "-0.0"),
            ("4.0", "-2.0", "0.0"),
            ("1.0", "0.0", "NaN"),
            ("-1.0", "-0.0", "NaN"),
            ("0.0", "3.0", "0.0"),
            ("-0.0", "3.0", "-0.0"),
            ("-0.0", "-3.0", "-0.0"),
            ("inf()", "2.0", "NaN"),
            ("-inf()", "2.0", "NaN"),
            ("inf()", "inf()", "NaN"),
            ("2.5", "inf()", "2.5"),
            ("-2.5", "-inf()", "-2.5"),
            ("-0.0", "inf()", "-0.0"),
            ("nan()", "1.0", "NaN"),
            ("1.0", "nan()", "NaN"),
            ("nan()", "0.0", "NaN"),
            ("1e300", "7.0", "1.0"),
            ("-1e300", "7.0", "-1.0"),
            ("1e300", "3.0", "0.0"),
            ("1e308", "1e-300", "3.0195000970293847e-301"),
            ("1.7976931348623157e308", "0.3", "0.2830052136624779"),
            ("5.5", "0.1", "0.0999999999999997"),
            ("1e-310", "3e-320", "4.125e-321"),
            ("5e-324", "3.0", "5e-324"),
            ("1.0", "5e-324", "0.0"),
        ],
        &[
            ("byTwo(-5.5)", "-1.5"),
            ("byTwo(-4.0)", "-0.0"),
            ("byNegativeTwo(5.5)", "1.5"),
            ("bySeven(1e300)", "1.0"),
            ("bySeven(inf())", "NaN"),
            ("byZero(1.0)", "NaN"),
            ("ofFiveAndAHalf(-2.0)", "1.5"),
            ("ofFiveAndAHalf(inf())", "5.5"),
            ("ofFiveAndAHalf(0.0)", "NaN"),
            ("5.5 % 2.0", "1.5"),
            ("-4.0 % 2.0", "-0.0"),
        ],
    );
    agree("float remainder F64", &source, &expected);
}

/// [`float_remainder_at_f64`] at `F32`. `show` widens to `F64`, so it still
/// prints every bit of the single-precision answer.
#[test]
fn float_remainder_at_f32() {
    rows_or_skip!();
    let (source, expected) = float_remainder_program(
        "F32",
        &[
            ("5.5", "2.0", "1.5"),
            ("-5.5", "2.0", "-1.5"),
            ("5.5", "-2.0", "1.5"),
            ("-5.5", "-2.0", "-1.5"),
            ("-4.0", "2.0", "-0.0"),
            ("4.0", "-2.0", "0.0"),
            ("1.0", "0.0", "NaN"),
            ("-1.0", "-0.0", "NaN"),
            ("-0.0", "3.0", "-0.0"),
            ("inf()", "2.0", "NaN"),
            ("-inf()", "2.0", "NaN"),
            ("2.5", "inf()", "2.5"),
            ("-2.5", "-inf()", "-2.5"),
            ("nan()", "1.0", "NaN"),
            ("1.0", "nan()", "NaN"),
            ("1e30", "7.0", "1.0"),
            ("-1e30", "7.0", "-1.0"),
            ("3e38", "0.3", "0.1665143370628357"),
            ("5.5", "0.1", "0.09999991953372955"),
            ("1e-38", "7e-45", "4.203895392974451e-45"),
            ("1e-40", "3e-45", "0.0"),
        ],
        &[
            ("byTwo(-5.5)", "-1.5"),
            ("byTwo(-4.0)", "-0.0"),
            ("byNegativeTwo(5.5)", "1.5"),
            ("bySeven(1e30)", "1.0"),
            ("bySeven(inf())", "NaN"),
            ("byZero(1.0)", "NaN"),
            ("ofFiveAndAHalf(-2.0)", "1.5"),
            ("ofFiveAndAHalf(inf())", "5.5"),
            ("ofFiveAndAHalf(0.0)", "NaN"),
        ],
    );
    agree("float remainder F32", &source, &expected);
}

/// `F32` `%` with nothing in a register. A refused register variant hid this
/// one: the frame-only fallback did integer `%` on the bits, so `5.5 % 2.0`
/// printed `1.6163047323806453e-38` and `1.0 % 0.0` aborted.
#[test]
fn float_remainder_at_f32_in_the_frame() {
    rows_or_skip!();
    agree(
        "float remainder F32 in the frame",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

fn params(a: F32, b: F32): F32 { a % b }

export fn main(host: NativeHost): Result<(), Str> {
  let _ = io.println(host.stdout, "${params(5.5, 2.0).toF64()} ${params(-5.5, 2.0).toF64()} ${params(1e30, 7.0).toF64()} ${params(1.0, 0.0).toF64()}").ignore();
  .Ok(())
}
"#,
        "1.5 -1.5 1.0 NaN\n",
    );
}

/// `a * b + c` rounds twice. Each operand pair below is one where a fused
/// multiply-add, rounding once, prints something else: `5.551115123125783e-17`
/// for the first line instead of `0.0`.
#[test]
fn a_multiply_then_an_add_rounds_twice() {
    rows_or_skip!();
    agree(
        "multiply then add",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

fn mulAdd(a: F64, b: F64, c: F64): F64 { a * b + c }
fn mulSub(a: F64, b: F64, c: F64): F64 { c - a * b }
fn mulAdd32(a: F32, b: F32, c: F32): F32 { a * b + c }
fn mulSub32(a: F32, b: F32, c: F32): F32 { c - a * b }

export fn main(host: NativeHost): Result<(), Str> {
  let third: F64 = 1.0 / 3.0;
  let third32: F32 = 1.0 / 3.0;
  let _ = io.println(host.stdout, "${mulAdd(0.1, 10.0, -1.0)} ${mulAdd(third, 3.0, -1.0)} ${mulSub(0.1, 10.0, 1.0)} ${mulSub(third, 3.0, 1.0)}").ignore();
  let _ = io.println(host.stdout, "${mulAdd32(0.1, 10.0, -1.0).toF64()} ${mulAdd32(third32, 3.0, -1.0).toF64()} ${mulSub32(0.1, 10.0, 1.0).toF64()} ${mulSub32(third32, 3.0, 1.0).toF64()}").ignore();
  .Ok(())
}
"#,
        "0.0 0.0 0.0 0.0\n0.0 0.0 0.0 0.0\n",
    );
}

/// `show` of an `F32` is the shortest spelling that round-trips the *binary32*,
/// laid out as an `F64` would be. So `0.1` prints `0.1`. Interpolated, through
/// a derived `Show`, and at the powers of two, whose neighbour below is nearer
/// than the one above.
#[test]
fn f32_shows_its_own_shortest_digits() {
    rows_or_skip!();
    agree(
        "F32 show",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

export struct Q { x: F32 }
derive Show for Q;

fn zero(): F32 { 0.0 }
fn half(x: F32): F32 { x / 2.0 }

export fn main(host: NativeHost): Result<(), Str> {
  let tenth: F32 = 0.1;
  let eleven: F32 = 1.1;
  let largest: F32 = 3.4028235e38;
  let odd: F32 = 16777217.0;
  let tiny: F32 = 1e-45;
  let sub: F32 = 1e-40;
  let small: F32 = 1.17549435e-38;
  let negZero: F32 = -0.0;
  let one: F32 = 1.0;
  let inf = one / zero();
  let big: F32 = 1.2379401e27;
  let little: F32 = 7.888609e-31;
  let _ = io.println(host.stdout, "${big} ${little} ${big.show(host.alloc)}").ignore();
  let _ = io.println(host.stdout, "${tenth} ${eleven} ${largest} ${odd} ${half(3.0)}").ignore();
  let _ = io.println(host.stdout, "${tiny} ${sub} ${small} ${negZero} ${zero()}").ignore();
  let _ = io.println(host.stdout, "${zero() / zero()} ${inf} ${-inf} ${Q { x: tenth }} ${Q { x: negZero }}").ignore();
  .Ok(())
}
"#,
        "1.2379401e+27 7.888609e-31 1.2379401e+27\n\
         0.1 1.1 3.4028235e+38 16777216.0 1.5\n\
         1e-45 1e-40 1.1754944e-38 -0.0 0.0\n\
         NaN inf -inf Q { x: 0.1 } Q { x: -0.0 }\n",
    );
}

/// A `[T]` inside a derived `Show`, which used to be a named gap.
///
/// It was `row_09_derived_show_of_a_list_is_a_gap` beside an `#[ignore]`d
/// version of this test, and the ignore reason said to un-ignore this one and
/// delete that one together. `deriveArrayShow` landed — the element's generated
/// `show` called once per element, each appending to one string — so that is
/// what happened.
///
/// `Option` and `Result` inside one are covered by [`row_09_derived_show`]. A
/// bare `[T]`, `Option` or `Result` cannot be shown or interpolated at all —
/// the front end refuses it — so a derived `Show` over a field is the only way
/// to ask this question.
#[test]
fn row_09_derived_show_of_a_list() {
    rows_or_skip!();
    agree(
        "row 9 lists",
        SHOW_A_LIST,
        "Bag { xs: [1, 2, 3], ss: [\"a\", \"b\"], empty: [] }\n",
    );
}

/// A `[T]` inside a derived `Hash`, which used to be a named gap of its own.
///
/// The hash is `$hashInto`'s walk of an array: the length mixed in first,
/// then each element through its own hash, so both backends answer the same
/// number and an empty list still moves it.
#[test]
fn a_derived_hash_over_a_list() {
    rows_or_skip!();
    agree("derived hash over a list", HASH_A_LIST, "2704906793 same\n");
}

const HASH_A_LIST: &str = r#"
from "native" import { NativeHost };
from "core/io" import * as io;

export struct Bag { xs: [Int] }
derive Equal, Hash, Show for Bag;

export fn main(host: NativeHost): Result<(), Str> {
  let a = Bag { xs: [1, 2] };
  let b = Bag { xs: [1, 2] };
  let same = if (a.hash() == b.hash()) { "same" } else { "differ" };
  let _ = io.println(host.stdout, "${a.hash().show(host.alloc)} ${same}").ignore();
  .Ok(())
}
"#;

/// A `[T]` inside a derived `Ordered`, which used to be a named gap of its own.
///
/// `derive Ordered` on a type holding an array was a program the front end accepted
/// and the stencil backend refused by name — "cannot compile CallIntrinsic
/// deriveArrayCompare" — so a `Value` enum with a `Bytes([U8])` arm could not be
/// built for a native target at all (buri-lang/buri#27).
///
/// The order the row pins is the lexicographic one `$cmp`'s array arm gives:
/// the first `min(m, n)` elements decide it, and where they all agree the
/// lengths do. `nine` is the case that tells the two apart — `[9]` is one
/// element against `[1, 2]`'s two and still sorts *above* it — and `words`
/// carries the `Str` element, whose leaf is a runtime call rather than a
/// compare instruction, so the derived order and `Str.compare` are asserted to
/// be the same order.
#[test]
fn a_derived_ord_over_a_list() {
    rows_or_skip!();
    agree(
        "derived ord over a list",
        ORD_A_LIST,
        "lt gt eq lt gt lt gt\n",
    );
}

const ORD_A_LIST: &str = r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/order" import { Order };

export struct Bag { xs: [U8] }
derive Equal, Ordered for Bag;

export struct Leaf { a: Int, b: Str }
derive Equal, Ordered for Leaf;

export struct Deep { xs: [Leaf], ss: [Str] }
derive Equal, Ordered for Deep;

fn name(o: Order): Str { match (o) { .Less => "lt", .Equal => "eq", .Greater => "gt" } }
fn bag(xs: [U8]): Bag { Bag { xs: xs } }
fn deep(xs: [Leaf], ss: [Str]): Deep { Deep { xs: xs, ss: ss } }
fn leaf(a: Int, b: Str): Leaf { Leaf { a: a, b: b } }

export fn main(host: NativeHost): Result<(), Str> {
  let elem = name(bag([1]).compare(bag([2])));
  let nine = name(bag([9]).compare(bag([1, 2])));
  let same = name(bag([1, 2]).compare(bag([1, 2])));
  let prefix = name(bag([1]).compare(bag([1, 0])));
  let empty = name(bag([0]).compare(bag([])));
  let inner = name(deep([leaf(1, "x")], []).compare(deep([leaf(1, "y")], [])));
  let words = name(deep([], ["ab"]).compare(deep([], ["aa", "zz"])));
  let _ = io.println(host.stdout, "${elem} ${nine} ${same} ${prefix} ${empty} ${inner} ${words}").ignore();
  .Ok(())
}
"#;

/// A hand-written `impl Ordered` on a field's type, and the derived `Ordered` above it.
///
/// **The derive calls the `impl`** (#258, and buri-lang/buri#27's second
/// finding). `Wrapper`'s own `compare` says the longer octets are greater, and
/// the fold under `Pair` answers what it answers, where it used to walk past it
/// into `[U8]`'s lexicographic order on both backends alike.
#[test]
fn a_derive_over_a_hand_written_impl_calls_it_on_both_backends() {
    rows_or_skip!();
    agree(
        "derive over a hand-written impl",
        DERIVE_OVER_IMPL,
        "lt lt\n",
    );
}

const DERIVE_OVER_IMPL: &str = r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/order" import { Order };

export struct Holder { octets: [U8] }
derive Equal, Ordered for Holder;

export struct Wrapper(Holder);

impl Ordered for Wrapper {
  fn compare(self, other: Wrapper): Order {
    if ((self.0).octets.length() < (other.0).octets.length()) { .Less } else { .Greater }
  }
}

export struct Pair { wrapped: Wrapper }
derive Ordered for Pair;

fn name(o: Order): Str { match (o) { .Less => "lt", .Equal => "eq", .Greater => "gt" } }
fn wrap(octets: [U8]): Wrapper { Wrapper(Holder { octets: octets }) }
fn pair(octets: [U8]): Pair { Pair { wrapped: wrap(octets) } }

export fn main(host: NativeHost): Result<(), Str> {
  // The hand-written ordering: fewer octets is `.Less`, whatever they hold.
  let direct = name(wrap([9]).compare(wrap([1, 2])));
  // The derived one over it, which asks `Wrapper`.
  let derived = name(pair([9]).compare(pair([1, 2])));
  let _ = io.println(host.stdout, "${direct} ${derived}").ignore();
  .Ok(())
}
"#;

const SHOW_A_LIST: &str = r#"
from "native" import { NativeHost };
from "core/io" import * as io;

export struct Bag { xs: [Int], ss: [Str], empty: [Int] }
derive Show for Bag;

export fn main(host: NativeHost): Result<(), Str> {
  let b = Bag { xs: [1, 2, 3], ss: ["a", "b"], empty: [] };
  let _ = io.println(host.stdout, b.show(host.alloc)).ignore();
  .Ok(())
}
"#;

// -------------------------------------------------------------------
// Row 10 — derived `ToJson`
// -------------------------------------------------------------------

// `row_10_derived_tojson_is_a_gap` stood here and is gone, with the
// `#[ignore]` it was paired to: it pinned `derivePrimJson` having no native
// body at any primitive, and both native backends have one now
// (`stencil/emit.rs::json_prim`, `llvm/emit.rs::json_prim`). A gap test that
// outlives its gap fails — that is what it is for — so the pair was always
// going to be deleted and un-ignored in one commit, and this is it.
//
// The *other* half of the row's old sentence still stands and is why the
// program below walks the tree by hand: `json.stringify` is `list.mapCtx` and
// `str.chars` over closures, which is the surface `native/conformance.rs`
// names. A `match` over `.Object`/`.Array` needs no closure, which is what
// makes the row pinnable without the whole of `core/json`.

/// The agreement test `derivePrimJson` landing made runnable. It is a wire
/// format, so the bar is bytes.
///
/// `"a":3.0` and not `"a":3`, and the reason is the renderer rather than the
/// encoding: `a` is an `Int`, `derive ToJson` puts it in `.Num` — JSON has one
/// number type and it is a double, which is what `json.buri`'s header and
/// `$json_of`'s `Number(v)` both say — and the program below renders a `.Num`
/// with `"${x}"`, which is `Show` for a `Float` and spells a whole number with
/// its point. `json.stringify` is what would write `3`, and it is closures
/// (`native/conformance.rs`), so the row walks the tree by hand and gets
/// `Show`'s spelling. What the row is pinning is that **both** pipelines build
/// the same tree and print the same bytes off it.
#[test]
fn row_10_derived_tojson() {
    rows_or_skip!();
    agree(
        "row 10",
        TOJSON,
        "{\"a\":3,\"b\":\"hi\",\"c\":false,\"d\":1.5,\"e\":{\"flag\":true,\"note\":\"n\"}}\n",
    );
}

/// A `Json` rendered without `json.stringify`, because that is closures.
const TOJSON: &str = r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/json" import { Json, ToJson };
from "core/str" import * as str;

export struct Inner { flag: Bool, note: Str }
export struct P { a: Int, b: Str, c: Bool, d: Float, e: Inner }
derive ToJson for Inner;
derive ToJson for P;

fn render(host: NativeHost, j: Json): Str {
  match (j) {
    .Null => "null",
    .Bool(b) => str.format(host.alloc, "${b}"),
    .Num(x) => str.format(host.alloc, "${x}"),
    .Str(s) => str.format(host.alloc, "\"${s}\""),
    .Array(items) => str.format(host.alloc, "[${renderList(host, items)}]"),
    .Object(entries) => str.format(host.alloc, "{${renderEntries(host, entries)}}"),
  }
}

fn renderList(host: NativeHost, items: [Json]): Str {
  match (items) {
    [] => "",
    [h] => render(host, h),
    [h, ..t] => str.format(host.alloc, "${render(host, h)},${renderList(host, t)}"),
  }
}

fn renderEntries(host: NativeHost, entries: [(Str, Json)]): Str {
  match (entries) {
    [] => "",
    [h] => entryText(host, h),
    [h, ..t] => str.format(host.alloc, "${entryText(host, h)},${renderEntries(host, t)}"),
  }
}

fn entryText(host: NativeHost, e: (Str, Json)): Str {
  let (k, v) = e;
  str.format(host.alloc, "\"${k}\":${render(host, v)}")
}

export fn main(host: NativeHost): Result<(), Str> {
  let p = P { a: 3, b: "hi", c: false, d: 1.5, e: Inner { flag: true, note: "n" } };
  let _ = io.println(host.stdout, render(host, p.toJson(host.alloc))).ignore();
  .Ok(())
}
"#;

/// Row 10 at every primitive the leaf has an arm for, which is what
/// `row_09_integer_show_at_every_width` is to row 9.
///
/// The row above pins four of them — `Bool`, `Str`, `Int`, `Float` — and four
/// is not the claim. `derivePrimJson` is one function per backend with a
/// three-way answer in it, and the arms that can differ are the ones the four
/// do not reach: a `Char`, whose JSON is a **string** and whose native answer
/// is a runtime call rather than a copy; and the narrow integers, which sit in
/// a frame slot zero-extended, so a signed one has to be read by its own
/// signedness before its text is written. `-3` at `I8` arriving as `253` is
/// the bug this test is shaped to catch, and it is the same bug
/// `show_prim`'s `sext` comment describes at the other leaf.
///
/// An astral `Char` is here because `buri_rt_char_to_str` is the one arm that
/// encodes UTF-8 rather than moving bytes that were already encoded.
#[test]
fn row_10_derived_tojson_at_every_primitive() {
    rows_or_skip!();
    agree(
        "row 10 widths",
        TOJSON_WIDTHS,
        "{\"ch\":\"é\",\"em\":\"😀\",\"u8v\":255,\"i8v\":-3,\"u16v\":65535,\
         \"i16v\":-300,\"u32v\":4294967295,\"i32v\":-70000,\"u64v\":7,\
         \"f32v\":1.5}\n",
    );
}

const TOJSON_WIDTHS: &str = r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/json" import { Json, ToJson };
from "core/str" import * as str;

export struct W {
  ch: Char, em: Char,
  u8v: U8, i8v: I8, u16v: U16, i16v: I16, u32v: U32, i32v: I32, u64v: U64,
  f32v: F32,
}
derive ToJson for W;

fn render(host: NativeHost, j: Json): Str {
  match (j) {
    .Null => "null",
    .Bool(b) => str.format(host.alloc, "${b}"),
    .Num(x) => str.format(host.alloc, "${x}"),
    .Str(s) => str.format(host.alloc, "\"${s}\""),
    .Array(items) => str.format(host.alloc, "[${renderList(host, items)}]"),
    .Object(entries) => str.format(host.alloc, "{${renderEntries(host, entries)}}"),
  }
}

fn renderList(host: NativeHost, items: [Json]): Str {
  match (items) {
    [] => "",
    [h] => render(host, h),
    [h, ..t] => str.format(host.alloc, "${render(host, h)},${renderList(host, t)}"),
  }
}

fn renderEntries(host: NativeHost, entries: [(Str, Json)]): Str {
  match (entries) {
    [] => "",
    [h] => entryText(host, h),
    [h, ..t] => str.format(host.alloc, "${entryText(host, h)},${renderEntries(host, t)}"),
  }
}

fn entryText(host: NativeHost, e: (Str, Json)): Str {
  let (k, v) = e;
  str.format(host.alloc, "\"${k}\":${render(host, v)}")
}

export fn main(host: NativeHost): Result<(), Str> {
  let w = W {
    ch: 'é', em: '😀',
    u8v: 255, i8v: -3, u16v: 65535, i16v: -300,
    u32v: 4294967295, i32v: -70000, u64v: 7,
    f32v: 1.5,
  };
  let _ = io.println(host.stdout, render(host, w.toJson(host.alloc))).ignore();
  .Ok(())
}
"#;

// -------------------------------------------------------------------
// Rows 11 and 14 — aborts
// -------------------------------------------------------------------

/// Division and remainder by zero: the same message, the same status, and
/// the same output before it.
///
/// The divisor is `"".len()` rather than a literal zero because a division
/// by a literal is decided at compile time and there is nothing left to
/// ask; `cli/tests/crash/` reaches for `env.arguments(ctx).len()` instead, which
/// is `host.HostEnvironment.arguments` and has no native body yet.
#[test]
fn row_11_division_by_zero() {
    rows_or_skip!();
    abort_agrees(
        "row 11",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

fn ratio(a: Int, b: Int): Int { a / b }

export fn main(host: NativeHost): Result<(), Str> {
  let zero = "".length();
  let _ = io.println(host.stdout, "before").ignore();
  let _ = io.println(host.stdout, "${ratio(10, zero)}").ignore();
  .Ok(())
}
"#,
        "before\n",
        "division by zero",
    );
    abort_agrees(
        "row 11 remainder",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

fn rest(a: Int, b: Int): Int { a % b }

export fn main(host: NativeHost): Result<(), Str> {
  let zero = "".length();
  let _ = io.println(host.stdout, "${rest(10, zero)}").ignore();
  .Ok(())
}
"#,
        "",
        "division by zero",
    );
}

/// A shift at or beyond the operand's width, which is `cli/tests/crash/`'s
/// other pinned message.
#[test]
fn row_14_shift_out_of_range() {
    rows_or_skip!();
    abort_agrees(
        "row 14 shift",
        r#"
from "core/bits" import * as bits;
from "native" import { NativeHost };
from "core/io" import * as io;

fn push(x: U8, n: Int): U8 { bits.shiftLeftU8(x, n) }

export fn main(host: NativeHost): Result<(), Str> {
  let width = 8 + "".length();
  let _ = io.println(host.stdout, "${push(1, width)}").ignore();
  .Ok(())
}
"#,
        "",
        "shift out of range",
    );
    // A masked count the mask doesn't keep in range: `w & 63` reaches past
    // a `U32`'s width, and `w & 255` made an `I8` reads 200 as negative.
    abort_agrees(
        "row 14 masked count past the width",
        r#"
from "core/bits" import * as bits;
from "native" import { NativeHost };
from "core/io" import * as io;

let ONE: U32 = 1;

export fn main(host: NativeHost): Result<(), Str> {
  let w: U64 = 31 + "".length().wrapToU64();
  let _ = io.println(host.stdout, "${bits.shiftLeftU32(ONE, (w & 63).wrapToI64())}").ignore();
  let v = w + 9;
  let _ = io.println(host.stdout, "${bits.shiftLeftU32(ONE, (v & 63).wrapToI64())}").ignore();
  .Ok(())
}
"#,
        "2147483648\n",
        "shift out of range",
    );
    abort_agrees(
        "row 14 masked count made negative",
        r#"
from "core/bits" import * as bits;
from "native" import { NativeHost };
from "core/io" import * as io;

export fn main(host: NativeHost): Result<(), Str> {
  let w: U64 = 200 + "".length().wrapToU64();
  let _ = io.println(host.stdout, "${bits.shiftLeftU64(1, (w & 255).wrapToI8().toI64())}").ignore();
  .Ok(())
}
"#,
        "",
        "shift out of range",
    );
}

/// Shifts by counts read at run time that no mask bounds: a function's
/// answer, a `wrappingAdd`, a float made an `Int`, and an `&` of two words.
/// Each is in range here, and every backend prints the same words.
#[test]
fn row_14_counts_no_mask_bounds_agree() {
    rows_or_skip!();
    agree(
        "row 14 unbounded counts",
        r#"
from "core/bits" import * as bits;
from "native" import { NativeHost };
from "core/io" import * as io;

fn spread(n: Int): Int { if (n <= 0) { 0 } else { 1 + spread(n - 1) } }

export fn main(host: NativeHost): Result<(), Str> {
  let n = 3 + "".length();
  let w: U64 = 45 + "".length().wrapToU64();
  let f = 2.25 + "".length().toF64();
  let a = bits.shiftLeftU64(1, spread(n));
  let b = bits.shiftLeftU64(1, n.wrappingAdd(2));
  let c = bits.shiftLeftU64(1, f.wrapToI64());
  let d = bits.shiftLeftU64(1, (w & (w - 3)).wrapToI64());
  let _ = io.println(host.stdout, "${a} ${b} ${c} ${d}").ignore();
  .Ok(())
}
"#,
        "8 32 4 1099511627776\n",
    );
}

/// A rotate takes its count modulo the width, a negative count included, on
/// every backend: written as a literal, and computed at run time.
#[test]
fn a_rotate_takes_its_count_modulo_the_width() {
    rows_or_skip!();
    agree(
        "rotate count modulo the width",
        r#"
from "core/bits" import * as bits;
from "native" import { NativeHost };
from "core/io" import * as io;

fn turns(host: NativeHost, k: Int): () {
  let word: U32 = 305419896;
  let one: U64 = 1;
  let _ = io.println(host.stdout, "${bits.rotateLeftU32(word, 31 + k)} ${bits.rotateLeftU32(word, 32 + k)} ${bits.rotateRight(5, k - 1)}").ignore();
  let _ = io.println(host.stdout, "${bits.rotateLeftU8(1, 8 + k)} ${bits.rotateLeftU8(1, 9 + k)} ${bits.rotateLeftU8(1, k - 1)} ${bits.rotateRightU8(1, k - 1)}").ignore();
  let _ = io.println(host.stdout, "${bits.rotateLeft(1, 65 + k)} ${bits.rotateLeft(1, k - 65)} ${bits.rotateLeftU64(one, 64 + k)} ${bits.rotateRightU64(one, k - 1)}").ignore();
  io.println(host.stdout, "${bits.rotateLeftU32(1, k - 32)} ${bits.rotateRightU32(1, 33 + k)}").ignore()
}

export fn main(host: NativeHost): Result<(), Str> {
  let word: U32 = 305419896;
  let one: U64 = 1;
  let _ = io.println(host.stdout, "${bits.rotateLeftU32(word, 31)} ${bits.rotateLeftU32(word, 32)} ${bits.rotateRight(5, -1)}").ignore();
  let _ = io.println(host.stdout, "${bits.rotateLeftU8(1, 8)} ${bits.rotateLeftU8(1, 9)} ${bits.rotateLeftU8(1, -1)} ${bits.rotateRightU8(1, -1)}").ignore();
  let _ = io.println(host.stdout, "${bits.rotateLeft(1, 65)} ${bits.rotateLeft(1, -65)} ${bits.rotateLeftU64(one, 64)} ${bits.rotateRightU64(one, -1)}").ignore();
  let _ = io.println(host.stdout, "${bits.rotateLeftU32(1, -32)} ${bits.rotateRightU32(1, 33)}").ignore();
  let _ = turns(host, "".length());
  .Ok(())
}
"#,
        "152709948 305419896 10\n1 2 128 2\n2 -9223372036854775808 1 2\n1 2147483648\n\
         152709948 305419896 10\n1 2 128 2\n2 -9223372036854775808 1 2\n1 2147483648\n",
    );
}

/// A rotate or shift by a literal 63, the largest count a 64-bit word takes,
/// on a word read at run time. The count goes in as a number rather than an
/// `Int`, and both backends print the same words.
#[test]
fn row_14_a_literal_count_of_63_agrees() {
    rows_or_skip!();
    agree(
        "row 14 literal 63",
        r#"
from "core/bits" import * as bits;
from "native" import { NativeHost };
from "core/io" import * as io;

fn wide(host: NativeHost, w: U64): () {
  let _ = io.println(host.stdout, "${bits.rotateLeftU64(w, 63)} ${bits.rotateRightU64(w, 63)} ${bits.shiftRightU64(w, 63)}").ignore();
  ()
}

fn whole(host: NativeHost, w: Int): () {
  let _ = io.println(host.stdout, "${bits.rotateLeft(w, 63)} ${bits.rotateRight(w, 63)} ${bits.shiftLeft(w, 63)}").ignore();
  ()
}

export fn main(host: NativeHost): Result<(), Str> {
  let _ = wide(host, 1311768467463790320);
  let _ = whole(host, 5);
  let _ = whole(host, -3);
  .Ok(())
}
"#,
        "655884233731895160 2623536934927580640 0\n\
         -9223372036854775806 10 -9223372036854775808\n\
         -2 -5 -9223372036854775808\n",
    );
}

/// The `.Err` path, which is not an abort: `main` returning `.Err(msg)`
/// writes `msg` to standard error and exits 1, and nothing was thrown — so
/// this is the one failure whose *whole* standard error agrees, not only
/// its first line.
#[test]
fn row_14_an_error_return() {
    rows_or_skip!();
    let (js, natives) = both(
        "row 14 err",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

export fn main(host: NativeHost): Result<(), Str> {
  let _ = io.println(host.stdout, "before").ignore();
  .Err("it did not work")
}
"#,
    );
    assert_eq!(js.stdout, "before\n");
    assert_eq!(js.stderr, "it did not work\n");
    assert_eq!(js.status, 1);
    for (name, ran) in &natives {
        assert_eq!(
            ran.stdout, js.stdout,
            "row 14: `{name}` printed something else"
        );
        assert_eq!(
            ran.stderr, js.stderr,
            "row 14: `{name}`'s error text differs"
        );
        assert_eq!(
            ran.status, js.status,
            "row 14: `{name}` exited {}",
            ran.status
        );
    }
}

// -------------------------------------------------------------------
// Row 12 — `Allocator` accounting
// -------------------------------------------------------------------

// `row_12_alloc_accounting_is_a_gap` stood here and is gone with the
// `#[ignore]` beside it, for the reason row 10's did: it pinned
// `host.HostAllocator.allocate` having no native body, and the debug backend has
// one now — `runtime_table.rs`'s row reaches
// `buri_rt_host_allocator_allocate`, which is the same archive body the release
// backend has always called.

/// The allocator cost model, on both backends, at the one row that charges
/// its own argument.
///
/// `HostAllocator` is zero-sized and unbounded, so `allocate(64)` is
/// `Region(64)` and nothing accumulates *in the allocator* — the accounting a
/// program can read is `core/alloc`'s counters, which are a different four
/// keys and a different question. So the agreement this pins is the model's
/// own: the charge is a function of the argument, defined rather than
/// measured, and therefore the same number on both pipelines.
#[test]
fn row_12_alloc_accounting() {
    rows_or_skip!();
    agree("row 12", ALLOCATE, "64\n");
}

const ALLOCATE: &str = r#"
from "core/alloc" import * as alloc;
from "platform/effect" import { Allocator, Region };
from "native" import { NativeHost };
from "core/io" import * as io;

export fn main(host: NativeHost): Result<(), Str> {
  let r = alloc.allocate(host.alloc, 64);
  let n = r.0;
  let _ = io.println(host.stdout, "${n}").ignore();
  .Ok(())
}
"#;

// -------------------------------------------------------------------
// Row 13 — tail calls
// -------------------------------------------------------------------

/// A self-recursive loop and a mutually recursive pair, each a million
/// deep: constant stack on both, or the process dies rather than answering.
///
/// This is the row that found the second miscompile. `tail_calls.rs` merges
/// a mutually recursive group into one function and leaves each member as a
/// forwarder, and it labelled the forwarders with `Func::ret` — which is
/// `()` for every function with a body. `lower::returns` reads a body's
/// type instead for exactly that reason, and its `Loop` arm saved the
/// merged function while a forwarder's `Continue` had no such arm. So
/// `even(1000001)` was lowered as returning nothing: natively it printed
/// the empty string rather than `false`, and one step on — the same value
/// used as a condition — it panicked inside the debug backend's frontend. The
/// JavaScript backend is untyped and never noticed.
#[test]
fn row_13_tail_calls_run_in_constant_stack() {
    rows_or_skip!();
    agree(
        "row 13",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

fn count(n: Int, acc: Int): Int { if (n == 0) { acc } else { count(n - 1, acc + n) } }
fn even(n: Int): Bool { if (n == 0) { true } else { odd(n - 1) } }
fn odd(n: Int): Bool { if (n == 0) { false } else { even(n - 1) } }

export fn main(host: NativeHost): Result<(), Str> {
  let a = count(1000000, 0);
  let b = even(1000001);
  let c = even(1000000);
  // The forwarder's result used as a condition rather than shown, which is
  // where a signature returning nothing stopped being a wrong answer and
  // started being a crash.
  let d = if (even(4)) { "yes" } else { "no" };
  let _ = io.println(host.stdout, "${a} ${b} ${c} ${d}").ignore();
  .Ok(())
}
"#,
        "500000500000 false true yes\n",
    );
}

// -------------------------------------------------------------------
// Not a row: a miscompile the rows did not reach
// -------------------------------------------------------------------

/// An aggregate holding two counted values, read back through its own
/// projections — the shape `middle::rc` dropped the base of one
/// instruction too early.
///
/// Not a table row: nothing in the table is about *when* a count goes down,
/// because JavaScript is garbage collected and the question does not arise
/// there. That is exactly why it belongs here anyway. The reference answer
/// is the one backend that cannot get a reference count wrong, so a native
/// backend that frees a pair while a `str.concat` chain is still reading
/// words out of it does not merely print something odd — it prints
/// something JavaScript does not, and this is the comparison that says so.
///
/// Every string here is a heap one. A literal's block is immortal, so the
/// same program over literals agreed all along, which is how the shape
/// survived a suite whose functions returned one value each.
#[test]
fn an_aggregate_of_two_counted_values_agrees_through_its_projections() {
    rows_or_skip!();
    agree(
        "aggregate projections",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

struct Pair { a: Str, b: Str }

fn dupTuple(s: Str): (Str, Str) { (s, s) }
fn dupStruct(s: Str): Pair { Pair { a: s, b: s } }

fn spin(n: Int, p: (Str, Str)): Str {
  if (n == 0) { p.0 } else { spin(n - 1, (p.1, p.0)) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let heap = "ab".repeat(host.alloc, 3);
  let other = "cd".repeat(host.alloc, 2);
  let dup = dupTuple(heap);
  let rec = dupStruct(heap);
  let two = (heap, other);
  let xs = ["ef".repeat(host.alloc, 2)];
  let got = match (xs[0]) { .Some(v) => v, .None => "?" };
  let _ = io.println(host.stdout, "${dup.0}|${dup.1}").ignore();
  let _ = io.println(host.stdout, "${rec.a}|${rec.b}").ignore();
  let _ = io.println(host.stdout, "${two.0}|${two.1}").ignore();
  let _ = io.println(host.stdout, "${got}").ignore();
  let _ = io.println(host.stdout, "${spin(5, ("kl".repeat(host.alloc, 2), "mn".repeat(host.alloc, 2)))}").ignore();
  .Ok(())
}
"#,
        "ababab|ababab\nababab|ababab\nababab|cdcd\nefef\nmnmn\n",
    );
}

/// Every `core/list` loop over heap strings agrees, with no block left over.
///
/// The loops are IR that `middle::lower` builds, and a step written at the
/// call is a direct call that follows its own ownership: one that only reads
/// its element takes no count, one that keeps it takes one. The heap check is
/// what says each count went back.
#[test]
fn the_list_loops_over_counted_elements_agree() {
    rows_or_skip!();
    agree(
        "list loops over strings",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/order" import * as order;
from "core/str" import * as str;

derive Equal, Ordered, Show for Bag;
struct Bag { words: [Str] }

export fn main(host: NativeHost): Result<(), Str> {
  let a = host.alloc;
  let xs = ["c".repeat(a, 2), "a".repeat(a, 3), "b".repeat(a, 1)];
  let lens = xs.map(a, fn(s) => s.length());
  let kept = xs.map(a, fn(s) => s);
  let long = xs.filter(a, fn(s) => s.length() > 1);
  let joined = xs.foldCtx(a, fn(c, acc: Str, s) => acc.concat(c, s), "");
  let total = xs.foldResult(fn(n, s) => if (s.length() > 2) { .Err(s) } else { .Ok(n + s.length()) }, 0);
  let found = match (xs.find(fn(s) => s.length() == 1)) { .Some(s) => s, .None => "-" };
  let at = match (xs.findIndex(fn(s) => s.length() == 3)) { .Some(i) => i, .None => -1 };
  let second = match (xs.get(1)) { .Some(s) => s, .None => "-" };
  let pairs = xs.zip(a, lens);
  let flat = [xs, long].flatten(a);
  let sorted = xs.sortBy(a, fn(p, q) => order.str(p, q));
  let both = Bag { words: xs } == Bag { words: kept };
  let rank = Bag { words: long }.compare(Bag { words: xs });
  let shown = Bag { words: sorted }.show(a);
  let tags = xs.mapCtx(a, fn(c, s) => str.fromInt(c, s.length()));
  let _ = io.println(host.stdout, "${lens.length()} ${kept.length()} ${long.length()} ${joined}").ignore();
  let _ = io.println(host.stdout, "${match (total) { .Ok(n) => str.fromInt(a, n), .Err(s) => s }} ${found} ${at} ${second}").ignore();
  let _ = io.println(host.stdout, "${pairs.length()} ${flat.length()} ${both} ${rank == .Less} ${shown}").ignore();
  let _ = io.println(host.stdout, "${xs.any(fn(s) => s.length() > 2)} ${xs.all(fn(s) => s.length() > 0)} ${xs.count(fn(s) => s.length() < 3)} ${tags.length()}").ignore();
  .Ok(())
}
"#,
        "3 3 2 ccaaab\naaa b 1 aaa\n3 5 true true Bag { words: [\"aaa\", \"b\", \"cc\"] }\ntrue true 2 3\n",
    );
}

/// A `let` gives back the positions its pattern **skips**, on both natives.
///
/// `middle::rc` releases a value through a name — a local, or the node that
/// produced a temporary — and a destructuring `let` used to leave the
/// positions its pattern skipped with neither. `let (q, _) = nextToken(ctx, p)`
/// took the pair the call answered, handed element 0 to `q`, and element 1
/// went nowhere. That is the thirteen blocks `proto_schema/refusals.buri`
/// leaked, all of them one and two-byte tokens the `.proto` reader stepped
/// over, and `rc::name_discards` is the fix.
///
/// Not a table row, for [`an_aggregate_of_two_counted_values_agrees_through_its_projections`]'s
/// reason: nothing in the table is about when a count goes down, because
/// JavaScript is garbage collected and the question does not arise there. It
/// belongs here anyway, and here rather than only in the conformance corpus,
/// because the corpus is driven natively through the **stencil** backend and
/// the rule is one `middle::rc` states once for every backend. This is the
/// row that says the LLVM one obeys it: [`agree`] runs each native under the
/// heap check and reports a leak as a leak.
///
/// Every skipped position holds a heap string. A literal's block is immortal,
/// so the same program over literals leaked nothing before the fix and would
/// prove nothing after it. The last two lines are the other direction: `held`
/// is read again after being destructured, so a second release of its element
/// would be a use-after-free rather than a leak.
#[test]
fn a_let_gives_back_the_positions_its_pattern_skips() {
    rows_or_skip!();
    agree(
        "skipped let positions",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

struct Pair { kept: Int, dropped: Str }

fn step(at: Int, word: Str): (Int, Str) { (at + 1, word) }

export fn main(host: NativeHost): Result<(), Str> {
  let (at, _) = step(0, "ab".repeat(host.alloc, 2));
  let Pair { kept, dropped: _ } = Pair { kept: 2, dropped: "cd".repeat(host.alloc, 2) };
  let (n, (_, m)) = (3, ("ef".repeat(host.alloc, 2), 4));
  let held = step(5, "gh".repeat(host.alloc, 2));
  let (six, _) = held;
  let _ = io.println(host.stdout, "${at}|${kept}|${n}${m}|${six}|${held.1}").ignore();
  .Ok(())
}
"#,
        "1|2|34|6|ghgh\n",
    );
}

/// A struct holding `NaN` compared with **itself** — the case that used to
/// divide the backends, now the case that shows they no longer are divided.
///
/// This test was written with `diverge`, pinning `true` on JavaScript and
/// `false` natively, and its own doc said it "fails the day either side
/// moves — including the day the JavaScript side is corrected". The day came,
/// and the correction went the other way: SPEC 7.2 now rules `NaN == NaN`, so
/// the native side moved to JavaScript's answer rather than JavaScript to the
/// native one. Flipping `diverge` to `agree` is that mechanism firing exactly
/// as it was built to, and the expected text is the single answer both sides
/// now print.
///
/// Not a table row, and the absence is still the claim: there is nothing left
/// to list, because `==` at a float is one rule with one answer everywhere.
/// What made the old divergence possible is unchanged and worth keeping
/// written down — derived equality has **two** implementations,
/// `middle/derives.rs` natively and `js/generate.rs`'s `eq_decl` on
/// JavaScript, so "they are the same generator" is false and this test is
/// how the two are actually compared.
///
/// The referential fast path in `eq_decl` and in `runtime.js`'s `$eq` stays,
/// and is now sound rather than merely convenient: an equivalence relation is
/// reflexive, so two references to one value are equal without looking
/// inside. SPEC 7.2's rejection of referential equality was a rejection of it
/// as the *definition*; as a shortcut to an answer the walk would reach
/// anyway it decides nothing, which is why the native backends need no
/// identity notion to agree here.
#[test]
fn a_struct_holding_nan_compared_with_itself_agrees() {
    rows_or_skip!();
    agree(
        "nan self-identity",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

export struct F { x: Float }
derive Equal for F;

fn mk(x: Float): F { F { x: x } }
fn zeroF(): Float { 0.0 }
fn notANumber(): Float { zeroF() / zeroF() }

export fn main(host: NativeHost): Result<(), Str> {
  let f = mk(notANumber());
  let _ = io.println(host.stdout, "${f == f}").ignore();
  .Ok(())
}
"#,
        "true\n",
    );
}

// -------------------------------------------------------------------
// Row 16 — the NaN payload through `core/bytes`
// -------------------------------------------------------------------

/// A NaN payload does not survive `f64FromBytes`, on either backend.
///
/// It used to survive natively and not on bun, whose engine canonicalizes a
/// NaN read out of a buffer — so the same program computed different bytes on
/// different backends, on a round trip the module documents. SPEC §6.2 had
/// already ruled that every NaN equals every other "regardless of sign or
/// payload", and `f64FromBytes` is the only way to construct one, so both
/// runtimes canonicalize on ingress: `cli/runtime/bytes.rs`, and
/// `runtime.js`'s `$canonicalNan`, since V8 keeps the payload.
///
/// The last line is the other half of the claim. Signed zero was never
/// affected and is pinned here so that a future canonicalization cannot
/// quietly widen: `-0.0` still round-trips to its own eight bytes.
#[test]
fn row_16_nan_payloads_canonicalize_on_every_backend() {
    rows_or_skip!();
    agree(
        "row 16",
        r#"
from "core/bytes" import * as bytes;
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

fn ends(host: NativeHost, b: [U8]): Str {
  str.format(host.alloc, "${b[0].withDefault(0)} ${b[6].withDefault(0)} ${b[7].withDefault(0)}")
}

export fn main(host: NativeHost): Result<(), Str> {
  let one = bytes.f64FromBytes([1, 0, 0, 0, 0, 0, 248, 127], 0).withDefault(0.0);
  let two = bytes.f64FromBytes([2, 0, 0, 0, 0, 0, 248, 127], 0).withDefault(0.0);
  let signalling = bytes.f64FromBytes([1, 0, 0, 0, 0, 0, 240, 255], 0).withDefault(0.0);
  let negativeZero = bytes.f64FromBytes([0, 0, 0, 0, 0, 0, 0, 128], 0).withDefault(1.0);
  let _ = io.println(host.stdout, ends(host, bytes.f64ToBytes(host.alloc, one))).ignore();
  let _ = io.println(host.stdout, ends(host, bytes.f64ToBytes(host.alloc, two))).ignore();
  let _ = io.println(host.stdout, ends(host, bytes.f64ToBytes(host.alloc, signalling))).ignore();
  let _ = io.println(host.stdout, "${one == two} ${one == signalling}").ignore();
  let _ = io.println(host.stdout, ends(host, bytes.f64ToBytes(host.alloc, negativeZero))).ignore();
  .Ok(())
}
"#,
        "0 248 127\n0 248 127\n0 248 127\ntrue true\n0 0 128\n",
    );
}

/// `Tasks.parallel` answers the same list on all three backends, and it is the
/// same list in the same order.
///
/// This is the assertion half of `core/tasks`, and it is here rather than in
/// the conformance corpus for a reason that is a fact about the language: a
/// `test` block lives in a test source, a test source is not the module that
/// exports `main`, and `core/host` is importable only from that module. There
/// is no `Tasks` double yet either — `TestTasks` is a later slice — so the only
/// honest way to run `parallel` at all is a real program with a real granted
/// host, which is exactly what this file compiles.
///
/// **The two sides share the program and nothing else**, which is what makes
/// the comparison worth something. `$host_HostTasks_parallel` starts every task
/// before it awaits any of them and collects `Promise.all`'s array;
/// `buri_rt_host_tasks_parallel` walks the block in index order calling a
/// generated C-ABI entry thunk. Two implementations with nothing in common,
/// asked for one answer.
///
/// What each case is for:
///
///  * **the index** — the second closure parameter, which is neither in the
///    state record nor in the element and reaches the step in its own register.
///    Asserted as an *answer* rather than as a count, so a step told the wrong
///    index prints the wrong list rather than passing.
///  * **input order** — the answer is `[A]`'s order and not completion order.
///    On JavaScript the tasks are genuinely in flight together, so this is a
///    real promise being kept rather than an artefact of a sequential loop.
///  * **a counted result** at a wider stride — every element the step answers
///    is a block the new list owns.
///  * **a counted source** — the retain the entry thunk takes before entering
///    Buri code, read back afterwards, which a missing retain turns into a
///    use-after-free.
///  * **the empty list** — no task, no entry, and a `[B]` that allocates
///    nothing.
///  * **nested** — `parallel` inside `parallel`, because the entry thunk works
///    in the frame the call site reserved and a call site inside a running step
///    is where two of them would meet.
#[test]
fn the_task_scheduler_answers_in_input_order_on_every_backend() {
    rows_or_skip!();
    agree(
        "tasks.parallel",
        r#"
from "platform/effect" import { Allocator, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "core/tasks" import * as tasks;

fn show<C: Allocator>(ctx: C, xs: [Str]): Str { xs.join(ctx, ",") }

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout, Tasks: host.tasks };

  // The index is the item's own, and the answer is in the items' order.
  let ns = [10, 20, 30, 40];
  let indexed = tasks.parallel(ctx, ns, fn(c, i, n) => n + i);
  let _ = io.println(ctx, show(ctx, indexed.mapCtx(ctx, fn(c, n) => str.fromInt(c, n)))).ignore();

  // A counted answer, at a stride the source does not have.
  let named = tasks.parallel(ctx, ns, fn(c, i, n) => "n".repeat(c, i + 1));
  let _ = io.println(ctx, show(ctx, named)).ignore();

  // A counted source: the step is handed a count of its own, so the source is
  // still readable after the walk.
  let louder = tasks.parallel(ctx, named, fn(c, i, s) => str.format(c, "<${s}>"));
  let _ = io.println(ctx, show(ctx, louder)).ignore();
  let _ = io.println(ctx, show(ctx, named)).ignore();

  // An aggregate answer, through the out-pointer.
  let pairs = tasks.parallel(ctx, ns, fn(c, i, n) => (i, n));
  let _ = io.println(ctx, show(ctx, pairs.mapCtx(ctx, fn(c, p) => str.format(c, "${p.0}^${p.1}")))).ignore();

  // Nested: a task that itself runs tasks.
  let nested = tasks.parallel(ctx, ns, fn(c, i, n) =>
    tasks.parallel(c, [n, n, n], fn(d, j, m) => m + j).fold(fn(a, m) => a + m, 0));
  let _ = io.println(ctx, show(ctx, nested.mapCtx(ctx, fn(c, n) => str.fromInt(c, n)))).ignore();

  let empty: [Int] = [];
  let _ = io.println(ctx, "${tasks.parallel(ctx, empty, fn(c, i, n) => n + 1).length()}").ignore();
  .Ok(())
}
"#,
        concat!(
            "10,21,32,43\n",
            "n,nn,nnn,nnnn\n",
            "<n>,<nn>,<nnn>,<nnnn>\n",
            "n,nn,nnn,nnnn\n",
            "0^10,1^20,2^30,3^40\n",
            "33,63,93,123\n",
            "0\n",
        ),
    );
}

/// **`Tasks.parallel` over a list every step shares**, on all three backends.
///
/// G3's acceptance case, and the first program in this file whose answer
/// depends on the reference counts being right *under concurrency* rather than
/// merely right. The two tests above hand each step its own element; this one
/// hands every step the **same blocks**, three ways at once:
///
///  * **a captured list.** `shared` is one `[Str]` the closure's environment
///    owns, and every step reads the whole of it. Sixteen threads therefore
///    `incref` and `decref` one list block and its four element blocks at the
///    same time. A count that lost an update frees a block another thread is
///    still reading, and what that prints is not this file's business — it is
///    a crash, a repeated line or a line of rubbish, and any of the three
///    fails the comparison.
///  * **elements that alias.** `twice` is built out of one `Str` value placed
///    in four slots, so four steps that each look at "their own" element are
///    four threads counting **one block**. This is the case a per-element
///    argument about ownership gets wrong.
///  * **a value read back afterwards.** `shared` is printed once more in
///    `main`'s own frame, so a step that over-released it shows up here as a
///    wrong answer rather than as a leak nobody looks at.
///
/// Sixteen steps rather than four, because the window is what makes threads
/// overlap and four of them on a fast machine can finish one at a time by
/// accident. The number is a *likelihood* knob, and the assertion does not
/// depend on it: the answer is the same list either way.
///
/// **What makes this test able to fail is the marking latch.** Built against a
/// tree whose `buri_rt_values_may_cross_tasks` is a no-op — the `[G3-RED]`
/// experiment in `reports/wave8-g3.md` — the LLVM row of this case fails, and
/// the report records how. Without the fan-out it would be a sequential walk
/// and would pass for a reason that has nothing to do with counting.
#[test]
fn a_shared_list_is_counted_correctly_by_every_task() {
    rows_or_skip!();
    agree(
        "tasks.parallel shared",
        r#"
from "platform/effect" import { Allocator, Clock, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "core/tasks" import * as tasks;
from "core/time" import * as time;

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context {
    Allocator: host.alloc, Stdout: host.stdout, Tasks: host.tasks, Clock: host.clock,
  };

  // One list, read whole by every step. The closure captures it, so the
  // environment owns the only reference and each thread borrows it.
  let shared = ["al", "be", "ga", "de"].mapCtx(ctx, fn(c, s) => str.format(c, "<${s}>"));
  let ns = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
  let spin = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
  // The sleep is what makes the steps *overlap*, and the inner walk is what
  // gives them something to overlap on. Sixteen threads are dispatched in
  // microseconds and then wait together, so they reach the shared list at the
  // same instant and each of them counts it sixteen times over. Without the
  // sleep a step finishes before the next is dispatched and gets handed the
  // same thread back, which is a sequential walk with extra steps.
  let seen = tasks.parallel(ctx, ns, fn(c, i, n) => {
    let _ = time.sleep(c, time.milliseconds(20));
    let each = spin.mapCtx(c, fn(d, k) => shared.join(d, ""));
    str.format(c, "${n}:${each.length()}:${each.join(c, "|").length()}")
  });
  let _ = io.println(ctx, seen.join(ctx, " ")).ignore();

  // Read back in the caller's own frame: the list survived the walk.
  let _ = io.println(ctx, shared.join(ctx, ",")).ignore();

  // One block in four slots: four steps counting the same allocation.
  let one = "z".repeat(ctx, 3);
  let twice = [one, one, one, one];
  let sized = tasks.parallel(ctx, twice, fn(c, i, s) => str.format(c, "${i}${s}"));
  let _ = io.println(ctx, sized.join(ctx, "|")).ignore();
  let _ = io.println(ctx, twice.join(ctx, "+")).ignore();
  .Ok(())
}
"#,
        concat!(
            "0:16:271 1:16:271 2:16:271 3:16:271 4:16:271 5:16:271 ",
            "6:16:271 7:16:271 8:16:271 9:16:271 10:16:271 11:16:271 ",
            "12:16:271 13:16:271 14:16:271 15:16:271\n",
            "<al>,<be>,<ga>,<de>\n",
            "0zzz|1zzz|2zzz|3zzz\n",
            "zzz+zzz+zzz+zzz\n",
        ),
    );
}

/// **The data-race fixture**: a value every step *appends to*, which is the
/// in-place write licence rather than the count.
///
/// The count is the half `a_shared_list_is_counted_correctly_by_every_task`
/// stresses. This is the other half, and it is the one that fails
/// **deterministically** without the mark rather than probabilistically:
///
///  * `seed` is a heap `Str` the closure's environment owns, with spare
///    capacity — `buri_rt_grown_capacity`'s floor is 64 bytes and this one is
///    four.
///  * Each step evaluates `seed.concat(c, ...)`. On an *unmarked* block that
///    reads `rc == 1`, takes the in-place path, and writes the suffix into
///    the shared block's spare capacity — so all sixteen steps write **the
///    same bytes at the same offset**, and every step's answer is a view over whichever suffix landed last. The failure is not a timing
///    accident: it is sixteen answers that are all the same string, where
///    sixteen different ones were asked for.
///  * On a **marked** block `buri_rt_unique_cap` answers `None`, the concat
///    allocates, and each step gets its own bytes.
///
/// So this is the case that says what the mark *buys*, in a program, in one
/// line of output. `[G3-RED]` in `reports/wave8-g3.md` is the same fixture on
/// a tree with the latch neutered.
#[test]
fn a_shared_buffer_is_never_appended_to_in_place_by_two_tasks() {
    rows_or_skip!();
    agree(
        "tasks.parallel in-place",
        r#"
from "platform/effect" import { Allocator, Clock, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "core/tasks" import * as tasks;
from "core/time" import * as time;

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context {
    Allocator: host.alloc, Stdout: host.stdout, Tasks: host.tasks, Clock: host.clock,
  };

  // A heap Str with room to grow, owned by the closure's environment.
  let seed = "ab".repeat(ctx, 2);
  let ns = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
  // The sleep is what makes the steps *overlap*: sixteen threads are
  // dispatched in microseconds, wait together, and reach the concat at the
  // same instant. Without it a step finishes before the next is dispatched and
  // its thread is handed straight back, so a fan-out over trivial work is a
  // sequential walk with extra steps and would prove nothing about sharing.
  let grown = tasks.parallel(ctx, ns, fn(c, i, n) => {
    let _ = time.sleep(c, time.milliseconds(40));
    seed.concat(c, str.fromInt(c, n))
  });
  let _ = io.println(ctx, grown.join(ctx, " ")).ignore();
  let _ = io.println(ctx, seed).ignore();
  .Ok(())
}
"#,
        concat!(
            "abab0 abab1 abab2 abab3 abab4 abab5 abab6 abab7 abab8 abab9 ",
            "abab10 abab11 abab12 abab13 abab14 abab15\n",
            "abab\n",
        ),
    );
}

/// A task is handed the **caller's context**, and reads a value out of it, on
/// all three backends.
///
/// The test above cannot see this and never could. Every implementation in
/// `core/host` is an empty struct, so a context built entirely out of them is
/// zero words wide — and so is any one of its bindings — which makes "the step
/// was handed the context" and "the step was handed the scheduler" the same
/// bytes. The step's first parameter was the second of those for as long as
/// `parallel` spelled it `Self`, and nothing above would have noticed.
///
/// So this program binds a `Clock` **it wrote itself**, carrying an `I64`. An
/// effect is an ordinary interface and anyone may write a type satisfying it
/// (SPEC 10.9), so a program may, and now the context is a word wide and the
/// scheduler is not: a step handed the wrong one answers `0` where it should
/// answer `7`, or reads a pointer that is not one.
///
/// Four claims, and each of them fails differently if the wrong value arrives:
///
///  * **one effect out of the context** — `time.now(c)` inside a step. The
///    reduced repro: `[7, 9]` where `[12, 14]` was promised.
///  * **two effects at once** — `str.format` needs the `Allocator` and reads the
///    `Clock`, so a step handed a value satisfying only `Tasks` could satisfy
///    neither.
///  * **nested** — the inner `parallel`'s receiver is the context the outer
///    step was handed, so the value has to survive going out to a step and
///    coming back in as a receiver.
///  * **the same context afterwards** — read once more in the caller's own
///    frame, so a step that consumed or moved what it was handed shows up
///    here rather than as a leak nobody looks at.
#[test]
fn a_task_is_handed_the_callers_context_on_every_backend() {
    rows_or_skip!();
    agree(
        "tasks.parallel context",
        r#"
from "platform/effect" import { Allocator, Clock, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;
from "core/tasks" import * as tasks;
from "core/time" import * as time;

/// A `Clock` a program wrote, carrying a word — so the context that binds it is
/// a word wide and is not the same value as the scheduler beside it.
struct Ticker {
  at: I64,
}

impl Clock for Ticker {
  fn nowMilliseconds(self): I64 { self.at }
  fn sleepMilliseconds(self, milliseconds: Int): () { () }
  fn monotonicNanoseconds(self): I64 { self.at }
}

fn show<C: Allocator>(ctx: C, xs: [Str]): Str { xs.join(ctx, ",") }

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context {
    Allocator: host.alloc,
    Clock: Ticker { at: 5 },
    Stdout: host.stdout,
    Tasks: host.tasks,
  };

  // One effect, read inside the step.
  let stamped = tasks.parallel(ctx, [7, 9], fn(c, i, x) => time.now(c).0 + x);
  let _ = io.println(ctx, show(ctx, stamped.mapCtx(ctx, fn(c, n) => str.fromInt(c, n)))).ignore();

  // Two effects in one expression: `Allocator` to build the string, `Clock` to
  // fill it.
  let both = tasks.parallel(ctx, [7, 9], fn(c, i, x) => str.format(c, "${time.now(c).0}:${i}:${x}"));
  let _ = io.println(ctx, show(ctx, both)).ignore();

  // The context handed out to a step and back in as a receiver.
  let nested = tasks.parallel(ctx, [7], fn(c, i, x) =>
    tasks.parallel(c, [x, x], fn(d, j, y) => time.now(d).0 + y + j).fold(fn(a, m) => a + m, 0));
  let _ = io.println(ctx, show(ctx, nested.mapCtx(ctx, fn(c, n) => str.fromInt(c, n)))).ignore();

  // And the caller's own copy still answers.
  let _ = io.println(ctx, "${time.now(ctx).0}").ignore();
  .Ok(())
}
"#,
        concat!("12,14\n", "5:0:7,5:1:9\n", "25\n", "5\n"),
    );
}

/// **A request handler entered through a wrapper is handed the wrapper.**
///
/// This row was written for a fault, and it outlived it. Wave-8 G4 found
/// `core/alloc`'s `Scoped<C>` faulting under the stencil backend with SIGBUS
/// before a line was flushed, because `Listen.listen` then took its request
/// handler as a `Self`-spelled callback and *invoked* it: `Self` is `Scoped<C>`
/// at the wrapper and the acceptor inside it, so the wrapper had to rebuild the
/// handler, and monomorphization used to rebuild it at the wrong type. Three
/// flips narrowed it — a zero-sized implementation passes, an acceptor that
/// refuses passes, and the same wrapper without the generic callback passes.
///
/// **The effect no longer carries a handler.** `core/net/server`'s `run` owns
/// the accept loop and calls `onRequest` itself, under the caller's own
/// context, so no `Self`-spelled callback is left in the standard library and
/// the compiler rule that fixed the fault — `middle/monomorphize.rs`'s
/// `rewrite_call_args`, and `implementing_ty` beside it — is guarded by their
/// own unit tests and by `semantics/expressions.rs`'s snippets, which declare
/// an effect of their own for the purpose.
///
/// What this row pins is the *value* the handler receives with the wrapper on
/// the path: a `Wrap<C>` forwarding an effect whose results are aggregates, a
/// handler written against a bound its own `C` declares and the acceptor does
/// not, and a generic `wrapped(ctx, body)` in front of the whole thing. `Plain`
/// still carries a word for the first flip's sake: a context whose bindings are
/// all zero-sized is zero words wide, and `Wrap<ctx>` and `Wrap<OneShot>` are
/// then the same bytes, which is what hid the original fault.
///
/// **The accept loop is back.** F3 put a worker per handler inside `run`, and
/// this program then faulted with no output at all under the LLVM backend —
/// while the frame-threaded backend and JavaScript both answered correctly, and
/// while a server built on the *real* acceptor
/// (`llvm::a_server_answers_a_request_on_a_socket` and
/// `llvm::fifty_requests_are_answered_at_once`) went on passing. For one wave
/// this row drove `server.bind` instead and entered the handler by hand, which
/// kept the wrapper claims and lost the loop.
///
/// It was **not** a backend fault, which is why it survived a wave of looking
/// at one. `middle/rc.rs` planned a `let` binding's drop *before* the `incref`
/// that paid for it, so a fresh value bound and not read was freed and then
/// written through — and the frame-threaded backend was emitting the same
/// use-after-free on the same program and getting away with it, because the
/// crash lands on an allocation made later.
/// `reports/llvm-parallel-listen-fix.md` is the bisect and the fix.
///
/// So `server.serve` is back, and the program below drives the whole
/// bind-accept-read-answer-close cycle through the wrapper, on a context that
/// grants `Tasks`. **`serve` is the only thing this `main` does**, and that is
/// load-bearing rather than tidy: a version of it that also called
/// `server.bind` — before the loop or after it — *passed* on the broken
/// toolchain, because a second call moves the heap under the first. The `bind`
/// half is the row below, for exactly that reason.
///
/// `OneShot` carries an `I64`. The claim is not about the field's type — it is
/// that the context is a word wide and is not the scheduler — and `Plain` and
/// the `I64` here both keep it.
#[test]
fn a_handler_a_wrapper_rebuilt_is_entered_on_every_backend() {
    rows_or_skip!();
    agree(
        "rebuilt handler",
        r#"
from "platform/effect" import {
  Allocator, Header, IoError, Listen, Listener, Received, Region, Request, Response,
  Serve, ServeError, Stdout, Tasks,
};
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/net/server" import * as server;

/// An `Allocator` that is not zero-sized, so the context binding it is a word wide.
struct Plain {
  n: I64,
}

impl Allocator for Plain {
  fn allocate(self, bytes: Int): Region { Region(bytes + self.n) }
}

/// An acceptor that hands out one request naming the address it bound, takes
/// one answer, and closes.
struct OneShot {
  binds: I64,
}

impl Listen for OneShot {
  fn listenBind(
    self,
    address: Str,
    port: Int,
    plan: [Serve],
    requestLimit: Int,
    idleTimeoutMilliseconds: Int,
  ): Result<Listener, ServeError> {
    match (self.binds) {
      0 => .Err(ServeError { cause: .PermissionDenied, detail: "" }),
      _ => .Ok(Listener { handle: 1, port: 8080, handlers: 1 }),
    }
  }

  fn listenAccept(self, handle: Int): Result<Int, ServeError> {
    match (handle) {
      1 => .Ok(7),
      _ => .Err(ServeError { cause: .Closed, detail: "" }),
    }
  }

  fn listenRequest(self, connection: Int): Result<Request, ServeError> {
    match (connection) {
      7 => .Ok(Request {
              method: .Get,
              url: "10.0.0.1",
              headers: [],
              body: [],
              timeoutMillis: 0,
          }),
      _ => .Err(ServeError { cause: .Closed, detail: "" }),
    }
  }

  fn listenRespond(
    self,
    connection: Int,
    status: Int,
    headers: [Header],
    body: [U8],
  ): Result<(), ServeError> {
    match (status) {
      200 => .Err(ServeError { cause: .Closed, detail: "" }),
      _ => .Err(ServeError { cause: .Transport, detail: "not 200" }),
    }
  }

  fn listenClose(self, handle: Int): () { () }

  fn listenUpgrade(self, connection: Int): Result<Int, ServeError> {
    .Err(ServeError { cause: .Unsupported, detail: "not an upgrade" })
  }

  fn listenReceive(self, socket: Int): Result<Received, ServeError> {
    .Err(ServeError { cause: .Closed, detail: "" })
  }
}

/// The wrapper: unbounded in `C`, exactly like `Scoped<C>`.
struct Wrap<C>(C, I64);

impl<C> Allocator for Wrap<C> {
  fn allocate(self, bytes: Int): Region { Region(bytes) }
}

impl<C: Stdout> Stdout for Wrap<C> {
  fn print(self, text: Template): Result<(), IoError> { self.0.print(text) }
  fn println(self, text: Template): Result<(), IoError> { self.0.println(text) }
  fn writeBytes(self, b: [U8]): Result<(), IoError> { self.0.writeBytes(b) }
}

impl<C: Tasks> Tasks for Wrap<C> {
  fn parallel<D, A, B>(self, ctx: D, items: [A], f: fn(D, Int, A) => B): [B] {
    self.0.parallel(ctx, items, f)
  }
}

impl<C: Listen> Listen for Wrap<C> {
  fn listenBind(
    self,
    address: Str,
    port: Int,
    plan: [Serve],
    requestLimit: Int,
    idleTimeoutMilliseconds: Int,
  ): Result<Listener, ServeError> {
    self.0.listenBind(address, port, plan, requestLimit, idleTimeoutMilliseconds)
  }

  fn listenAccept(self, handle: Int): Result<Int, ServeError> {
    self.0.listenAccept(handle)
  }

  fn listenRequest(self, connection: Int): Result<Request, ServeError> {
    self.0.listenRequest(connection)
  }

  fn listenRespond(
    self,
    connection: Int,
    status: Int,
    headers: [Header],
    body: [U8],
  ): Result<(), ServeError> {
    self.0.listenRespond(connection, status, headers, body)
  }

  fn listenClose(self, handle: Int): () { self.0.listenClose(handle) }

  fn listenUpgrade(self, connection: Int): Result<Int, ServeError> {
    self.0.listenUpgrade(connection)
  }

  fn listenReceive(self, socket: Int): Result<Received, ServeError> {
    self.0.listenReceive(socket)
  }
}

/// A handler written against a bound, which is what a request handler is.
///
/// **`serve` and nothing else**, and that is not laziness. The fault this row
/// exists to catch is a use-after-free whose crash lands on a *later*
/// allocation, so anything run beside `serve` in this `main` moves the heap
/// under it and can hide it: a version of this program that also called
/// `server.bind` — before the loop or after it — passed on the broken
/// toolchain while this one faulted. The `bind` half is a row of its own
/// below, for exactly that reason.
fn served<C: Allocator + Listen + Stdout + Tasks>(ctx: C): Int {
  let plan = server.Server {
    port: 0,
    address: .Some("10.0.0.1"),
    // The handler *uses* what it is handed, on a bound its own `C` declares
    // and the acceptor does not. A handler that ignored its first parameter
    // would pass whatever arrived.
    onRequest: fn(c, request) => {
      let _ = io.println(c, "handler on ${request.url}").ignore();
      Response { status: 200, headers: [], body: [] }
    },
  };
  match (server.serve(ctx, plan)) { .Ok(_ok) => 1, .Err(_e) => 0 }
}

/// The generic callback `scoped` is: it builds the wrapper and hands it over.
fn wrapped<C, T>(ctx: C, body: fn(Wrap<C>) => T): T {
  body(Wrap(ctx, 7))
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context {
    Allocator: Plain { n: 0 },
    Stdout: host.stdout,
    Listen: OneShot { binds: 1 },
    Tasks: host.tasks,
  };
  let _ = io.println(host.stdout, "entering").ignore();
  let n = wrapped(ctx, fn(c) => served(c));
  let _ = io.println(host.stdout, "served ${n}").ignore();
  .Ok(())
}
"#,
        "entering\nhandler on 10.0.0.1\nserved 1\n",
    );
}

/// **A `Listener` a wrapper forwarded is read by the caller, on every backend.**
///
/// `bind` and `run` are `serve`'s two halves and are exported for one shape:
/// `port: 0`, where the operating system chooses the number and the program
/// has to publish it — write it to a file, print it, hand it to the task that
/// will connect — *between* the bind and the loop. `serve` never shows a caller
/// the `Listener` it made, so the row above cannot pin that shape, and this one
/// does: an aggregate `Result<Listener, ServeError>` out of a hand-written
/// acceptor, back through a generic wrapper's `Listen` forward, matched by the
/// caller, with two fields of the `.Ok` payload read off it.
///
/// It is a program of its own rather than three more lines in the row above,
/// and that is the lesson of `reports/llvm-parallel-listen-fix.md` written into
/// the file. The fault that row exists to catch is a use-after-free whose crash
/// lands on an allocation made *later*, so a second call in the same `main`
/// moves the heap under the first and hides it — measured, not feared: on the
/// broken toolchain the row above faulted on its own and *passed* with a
/// `server.bind` call added to the same `main`, before the loop or after it.
/// So the two claims are two programs, and this one is deliberately not a
/// paragraph in the other.
///
/// The error arm is asked for too, because an acceptor that always succeeds
/// makes `.Err`'s `Str`-carrying payload unreachable and leaves the enum's
/// second variant uncompiled.
#[test]
fn a_bound_listener_crosses_a_wrapper_on_every_backend() {
    rows_or_skip!();
    agree(
        "bound listener",
        r#"
from "platform/effect" import {
  Allocator, Header, IoError, Listen, Listener, Received, Region, Request, Response,
  Serve, ServeError, Stdout,
};
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/net/server" import * as server;
from "core/str" import * as str;

/// An acceptor that binds one address and refuses every other, and that
/// accepts nothing at all: this program never reaches the loop.
struct Gate {
  opens: I64,
}

impl Listen for Gate {
  fn listenBind(
    self,
    address: Str,
    port: Int,
    plan: [Serve],
    requestLimit: Int,
    idleTimeoutMilliseconds: Int,
  ): Result<Listener, ServeError> {
    match (self.opens) {
      0 => .Err(ServeError { cause: .AddressInUse, detail: "taken" }),
      _ => .Ok(Listener { handle: 3, port: 8080, handlers: 4 }),
    }
  }

  fn listenAccept(self, handle: Int): Result<Int, ServeError> {
    .Err(ServeError { cause: .Closed, detail: "" })
  }

  fn listenRequest(self, connection: Int): Result<Request, ServeError> {
    .Err(ServeError { cause: .Closed, detail: "" })
  }

  fn listenRespond(
    self,
    connection: Int,
    status: Int,
    headers: [Header],
    body: [U8],
  ): Result<(), ServeError> {
    .Err(ServeError { cause: .Closed, detail: "" })
  }

  fn listenClose(self, handle: Int): () { () }

  fn listenUpgrade(self, connection: Int): Result<Int, ServeError> {
    .Err(ServeError { cause: .Unsupported, detail: "not an upgrade" })
  }

  fn listenReceive(self, socket: Int): Result<Received, ServeError> {
    .Err(ServeError { cause: .Closed, detail: "" })
  }
}

/// The wrapper, unbounded in `C`, forwarding the effect whose results are
/// aggregates.
struct Wrap<C>(C, I64);

impl<C> Allocator for Wrap<C> {
  fn allocate(self, bytes: Int): Region { Region(bytes) }
}

impl<C: Stdout> Stdout for Wrap<C> {
  fn print(self, text: Template): Result<(), IoError> { self.0.print(text) }
  fn println(self, text: Template): Result<(), IoError> { self.0.println(text) }
  fn writeBytes(self, b: [U8]): Result<(), IoError> { self.0.writeBytes(b) }
}

impl<C: Listen> Listen for Wrap<C> {
  fn listenBind(
    self,
    address: Str,
    port: Int,
    plan: [Serve],
    requestLimit: Int,
    idleTimeoutMilliseconds: Int,
  ): Result<Listener, ServeError> {
    self.0.listenBind(address, port, plan, requestLimit, idleTimeoutMilliseconds)
  }

  fn listenAccept(self, handle: Int): Result<Int, ServeError> {
    self.0.listenAccept(handle)
  }

  fn listenRequest(self, connection: Int): Result<Request, ServeError> {
    self.0.listenRequest(connection)
  }

  fn listenRespond(
    self,
    connection: Int,
    status: Int,
    headers: [Header],
    body: [U8],
  ): Result<(), ServeError> {
    self.0.listenRespond(connection, status, headers, body)
  }

  fn listenClose(self, handle: Int): () { self.0.listenClose(handle) }

  fn listenUpgrade(self, connection: Int): Result<Int, ServeError> {
    self.0.listenUpgrade(connection)
  }

  fn listenReceive(self, socket: Int): Result<Received, ServeError> {
    self.0.listenReceive(socket)
  }
}

/// Binds, and answers what the acceptor said — the port it chose and the
/// number of handlers it will host, both read off the `.Ok` payload.
fn published<C: Allocator + Listen + Stdout>(ctx: C, opens: Bool): Str {
  let plan = server.Server {
    port: 0,
    address: .Some(if (opens) { "10.0.0.1" } else { "0.0.0.0" }),
    onRequest: fn(c, request) => Response { status: 200, headers: [], body: [] },
  };
  match (server.bind(ctx, plan)) {
    .Ok(listener) =>
      str.format(ctx, "port ${listener.port} on ${listener.handlers} handlers"),
    .Err(e) => str.format(ctx, "${server.errorText(e)}: ${e.detail}"),
  }
}

fn wrapped<C, T>(ctx: C, body: fn(Wrap<C>) => T): T {
  body(Wrap(ctx, 7))
}

export fn main(host: NativeHost): Result<(), Str> {
  let open = context { Allocator: host.alloc, Stdout: host.stdout, Listen: Gate { opens: 1 } };
  let shut = context { Allocator: host.alloc, Stdout: host.stdout, Listen: Gate { opens: 0 } };
  let _ = io.println(host.stdout, wrapped(open, fn(c) => published(c, true))).ignore();
  let _ = io.println(host.stdout, wrapped(shut, fn(c) => published(c, false))).ignore();
  .Ok(())
}
"#,
        "port 8080 on 4 handlers\nthe address is already in use: taken\n",
    );
}

/// **A value leaves a scope alive, on every backend.**
///
/// `core/alloc::scoped` serves the body's blocks out of its own `mmap`s and
/// unmaps them when the body returns (G5), so the answer is deep-copied onto
/// the caller's allocator on the way out. This is that claim as a program: four
/// answers built inside scopes out of blocks the *program* allocated — a nested
/// `[[Str]]`, an enum variant carrying a list, a closure's captured
/// environment — read after the scopes have ended, and the first one read again
/// after two further scopes have mapped and released pages of their own.
///
/// **Every string in it is built rather than written.** A literal is `IMMORTAL`
/// and lives in the artifact's constant pool, so a version of this program that
/// answered literals would print the right thing whatever the copy glue did.
/// `repeat` allocates, which is what makes the last line a use-after-free
/// detector rather than a spelling check.
///
/// The conformance corpus has the same shapes with thirty cases
/// (`lib/memory/test/copyout.buri`), and `native::conformance` runs that file
/// through the frame-threaded backend. This is here because it is the one place
/// the **LLVM** backend's own copy glue — a different walk, in a different
/// file — is held to the same answer.
#[test]
fn a_value_leaves_a_scope_alive_on_every_backend() {
    rows_or_skip!();
    agree(
        "copy out of a scope",
        r#"
from "core/alloc" import * as alloc;
from "platform/effect" import { Allocator, Stdout };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;

enum Answer {
  Nothing,
  Text(Str),
  Many([Str]),
}

/// A `Str` this program allocated, rather than one the compiler interned.
fn built<C: Allocator>(ctx: C, unit: Str, times: Int): Str {
  unit.repeat(ctx, times)
}

fn flatten<C: Allocator>(ctx: C, xss: [[Str]]): Str {
  xss.mapCtx(ctx, fn(c, xs) => xs.join(c, "+")).join(ctx, "|")
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };

  let nested = alloc.scoped(ctx, fn(c) => [
    [built(c, "a", 2), built(c, "b", 3)],
    [built(c, "c", 1)],
  ]);
  let _ = io.println(ctx, flatten(ctx, nested)).ignore();

  let answer = alloc.scoped(ctx, fn(c) => Answer.Many([built(c, "m", 2), built(c, "n", 3)]));
  let _ = io.println(ctx, match (answer) {
    .Nothing => "none",
    .Text(t) => t,
    .Many(xs) => xs.join(ctx, ","),
  }).ignore();

  let f = alloc.scoped(ctx, fn(c) => {
    let captured = built(c, "z", 4);
    fn() => captured
  });
  let _ = io.println(ctx, f()).ignore();

  // Two more scopes, each mapping and releasing pages of its own. An address
  // that had escaped the first arena is one these are entitled to hand out
  // again — so the last line is the first line only if the answer was copied.
  let churn = alloc.scoped(ctx, fn(c) => built(c, "q", 4096));
  let more = alloc.scoped(ctx, fn(c) => [built(c, "r", 2048)]);
  let _ = io.println(ctx, "${churn.length()} ${more.length()}").ignore();
  let _ = io.println(ctx, flatten(ctx, nested)).ignore();
  .Ok(())
}
"#,
        concat!("aa+bbb|c\n", "mm,nnn\n", "zzzz\n", "4096 1\n", "aa+bbb|c\n"),
    );
}

/// **A scope per task, each on its own thread.**
///
/// The arena a scope serves out of is a property of the **thread**
/// (`memory::arena_slot_of_thread`), not of the process — so sixteen steps of
/// one `Tasks.parallel` can each open a scope, allocate in it and answer out of
/// it at the same moment, and none of them can see another's arena or unmap
/// another's pages. That is the note's server workload — a scope per request —
/// with the server taken out of it, and it is the case that would fail if the
/// active arena were a global.
///
/// The scope is **inside** the step and not around the fan-out, which is
/// deliberate: `can_park` does not propagate through an indirect call today, so
/// a JavaScript caller of *any* generic wrapper whose callback parks does not
/// await it — reproduced with no `core/alloc` in the program at all, and
/// recorded in `reports/wave8-g5.md`. Putting the scope inside the step is the
/// shape a request handler has anyway.
#[test]
fn a_scope_per_task_answers_on_every_backend() {
    rows_or_skip!();
    agree(
        "a scope per task",
        r#"
from "core/alloc" import * as alloc;
from "platform/effect" import { Allocator, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/tasks" import * as tasks;

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout, Tasks: host.tasks };
  let ns = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
  let out = tasks.parallel(ctx, ns, fn(c, i, n) =>
    alloc.scoped(c, fn(d) => "-".repeat(d, n + 1)));
  let _ = io.println(ctx, out.join(ctx, ",")).ignore();
  let _ = io.println(ctx, "${out.length()}").ignore();
  .Ok(())
}
"#,
        concat!(
            "-,--,---,----,-----,------,-------,--------,---------,----------,",
            "-----------,------------,-------------,--------------,",
            "---------------,----------------\n16\n"
        ),
    );
}

/// A scope returns when its body and every task spawned into it have finished,
/// on every backend — and a task spawned *after* it returned still runs.
///
/// The whole of `core/tasks`'s background half in one program, and every line
/// of the answer is an order rather than a timing: one task per round, so the
/// output is the same whether the round ran on a thread of its own, inside a
/// `Promise.all`, or one after another on the calling thread. That is the
/// point — the scope's promise is what agrees across the three, and the overlap
/// is deliberately not asserted anywhere.
///
/// Three claims, in the order they are printed. `task` is after `before` and
/// before `after`, so the scope waited. `nested` is inside the same window, so
/// a task spawned by a task is waited for too. `late` is after `after`, spawned
/// through a `Scope` a lambda captured once the body had already returned —
/// which is the page's shape, written here because native is where the runtime
/// tables are, and the semantics are one rule on every platform.
#[test]
fn a_spawned_task_runs_before_its_scope_returns_on_every_backend() {
    rows_or_skip!();
    agree(
        "tasks.scope",
        r#"
from "platform/effect" import { Allocator, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/tasks" import * as tasks;

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout, Tasks: host.tasks };
  let _ = io.println(ctx, "before").ignore();
  let later = tasks.scope(ctx, fn(c, here) => {
    let _ = tasks.spawn(c, here, fn(c2) => {
      let _ = io.println(c2, "task").ignore();
      let _ = tasks.spawn(c2, here, fn(c3) => {
        let _ = io.println(c3, "nested").ignore();
        ()
      });
      ()
    });
    fn(c4) => {
      let _ = tasks.spawn(c4, here, fn(c5) => {
        let _ = io.println(c5, "late").ignore();
        ()
      });
      ()
    }
  });
  let _ = io.println(ctx, "after").ignore();
  let fire = later;
  let _ = fire(ctx);
  .Ok(())
}
"#,
        "before\ntask\nnested\nafter\nlate\n",
    );
}

/// What both map rows below build on: a map grown by the program, so it is
/// uniquely owned, and two folds that read every key back.
const MAP_PRELUDE: &str = r#"
from "platform/effect" import { Allocator, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/map" import * as map;
from "core/map" import { Map };
from "core/str" import * as str;
from "core/tasks" import * as tasks;

fn build<C: Allocator>(ctx: C, m: Map<Int, Int>, i: Int, n: Int): Map<Int, Int> {
  if (i == n) { m } else { build(ctx, m.insert(ctx, i * 7, i), i + 1, n) }
}

fn total(m: Map<Int, Int>, i: Int, n: Int, acc: Int): Int {
  if (i == n) { acc } else { total(m, i + 1, n, acc + m.get(i * 7).withDefault(0 - 1)) }
}

fn show<C: Allocator>(ctx: C, m: Map<Int, Int>): Str {
  str.format(ctx, "${m.length()} ${total(m, 0, 2000, 0)} ${m.get(70).withDefault(0 - 1)} ${m.get(3).withDefault(0 - 1)}")
}
"#;

/// **An update leaves every other name for the map as it was**, on every
/// backend and under the heap check. `core/map` updates a node in place when
/// nothing else holds it, so each shape here is one where something does: a
/// second name, a list of versions, and an update of an update.
#[test]
fn a_map_updated_through_one_name_is_unchanged_through_another() {
    rows_or_skip!();
    let source = format!(
        "{MAP_PRELUDE}{}",
        r#"
export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let m = build(ctx, map.empty(), 0, 2000);
  let a = m.insert(ctx, 70, 1000);
  let b = m.insert(ctx, 3, 5);
  let c = m.remove(ctx, 140);
  let d = a.insert(ctx, 77, 9).remove(ctx, 0);
  let versions = [m, a];
  let e = build(ctx, versions.get(1).withDefault(m), 0, 2000);
  let _ = io.println(ctx, "m ${show(ctx, m)}").ignore();
  let _ = io.println(ctx, "a ${show(ctx, a)}").ignore();
  let _ = io.println(ctx, "b ${show(ctx, b)}").ignore();
  let _ = io.println(ctx, "c ${show(ctx, c)}").ignore();
  let _ = io.println(ctx, "d ${show(ctx, d)}").ignore();
  let _ = io.println(ctx, "e ${show(ctx, e)}").ignore();
  let _ = io.println(ctx, "v ${versions.fold(fn(n, v) => n + v.get(70).withDefault(0), 0)}").ignore();
  .Ok(())
}
"#
    );
    agree(
        "core/map aliasing",
        &source,
        "m 2000 1999000 10 -1\n\
         a 2000 1999990 1000 -1\n\
         b 2001 1999000 10 5\n\
         c 1999 1998979 10 -1\n\
         d 1999 1999987 1000 -1\n\
         e 2000 1999000 10 -1\n\
         v 1010\n",
    );
}

/// **A map a task holds is unchanged by an update beside it**, and the other
/// way round: the scope's body and a task each update the one map, and each
/// sees only its own write.
#[test]
fn a_map_shared_with_a_task_is_unchanged_by_either_side_s_update() {
    rows_or_skip!();
    let source = format!(
        "{MAP_PRELUDE}{}",
        r#"
export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout, Tasks: host.tasks };
  let m = build(ctx, map.empty(), 0, 2000);
  let body = tasks.scope(ctx, fn(c, here) => {
    let _ = tasks.spawn(c, here, fn(c2) => {
      let theirs = m.insert(c2, 70, 7).remove(c2, 140);
      let _ = io.println(c2, "task ${show(c2, theirs)} | ${show(c2, m)}").ignore();
      ()
    });
    m.insert(c, 70, 700).insert(c, 3, 3)
  });
  let _ = io.println(ctx, "body ${show(ctx, body)} | ${show(ctx, m)}").ignore();
  .Ok(())
}
"#
    );
    agree(
        "core/map shared with a task",
        &source,
        "task 1999 1998976 7 -1 | 2000 1999000 10 -1\n\
         body 2001 1999690 700 3 | 2000 1999000 10 -1\n",
    );
}

/// **A map and a set iterate in the same order on every backend**, through
/// removals, a removed key coming back, growth past several doublings and a
/// replaced value. A removal moves the last key into the gap, and every
/// backend runs the same steps, so the order is the same everywhere.
#[test]
fn a_map_and_a_set_iterate_in_the_same_order_on_every_backend() {
    rows_or_skip!();
    agree(
        "core/map iteration order",
        r#"
from "platform/effect" import { Allocator, Stdout };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/map" import * as map;
from "core/map" import { Map };
from "core/set" import * as set;
from "core/set" import { Set };
from "core/str" import * as str;

fn shown<C: Allocator>(ctx: C, keys: [Int]): Str {
  keys.mapCtx(ctx, fn(c, k) => str.fromInt(c, k)).join(ctx, ",")
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let steps = list.range(ctx, 0, 60);
  let m = steps.foldCtx(ctx, fn(c, acc: Map<Int, Int>, i) => acc.insert(c, i * 37 % 101, i), map.empty());
  let s = steps.foldCtx(ctx, fn(c, acc: Set<Int>, i) => acc.insert(c, i * 37 % 101), set.empty());
  let m = steps.foldCtx(ctx, fn(c, acc: Map<Int, Int>, i) => {
    let k = i * 37 % 101;
    if (k % 3 == 0) { acc.remove(c, k) } else { acc }
  }, m);
  let s = steps.foldCtx(ctx, fn(c, acc: Set<Int>, i) => {
    let k = i * 37 % 101;
    if (k % 3 == 0) { acc.remove(c, k) } else { acc }
  }, s);
  let late = list.range(ctx, 200, 230);
  let m = late.foldCtx(ctx, fn(c, acc: Map<Int, Int>, k) => acc.insert(c, k, k), m).insert(ctx, 37, 1000).insert(ctx, 3, 3);
  let s = late.foldCtx(ctx, fn(c, acc: Set<Int>, k) => acc.insert(c, k), s).insert(ctx, 37).insert(ctx, 3);
  let total = m.values(ctx).fold(fn(n, v) => n + v, 0);
  let _ = io.println(ctx, "map ${m.length()} ${total} ${shown(ctx, m.keys(ctx))}").ignore();
  let _ = io.println(ctx, "set ${s.length()} ${shown(ctx, s.toList(ctx))}").ignore();
  .Ok(())
}
"#,
        "map 70 8607 62,37,74,10,47,25,20,89,94,52,67,29,40,77,13,50,79,23,49,97,5,70,2,43,80,16,53,32,26,76,100,59,73,22,46,83,19,56,86,200,201,202,203,204,205,206,207,208,209,210,211,212,213,214,215,216,217,218,219,220,221,222,223,224,225,226,227,228,229,3\n\
         set 70 62,37,74,10,47,25,20,89,94,52,67,29,40,77,13,50,79,23,49,97,5,70,2,43,80,16,53,32,26,76,100,59,73,22,46,83,19,56,86,200,201,202,203,204,205,206,207,208,209,210,211,212,213,214,215,216,217,218,219,220,221,222,223,224,225,226,227,228,229,3\n",
    );
}

/// **A list spliced through one name is unchanged through another** (#251).
/// `insertAt`, `replaceAt` and `removeAt` write into a list nothing else
/// holds, so each shape here is one where something does, and the indices
/// past either end are the ones the docs promise: insert at the nearer end,
/// replace and remove nothing.
#[test]
fn a_list_spliced_through_one_name_is_unchanged_through_another() {
    rows_or_skip!();
    let source = r#"
from "platform/effect" import { Allocator, Stdout };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;

fn show<C: Allocator>(ctx: C, xs: [Int]): Str {
  xs.mapCtx(ctx, fn(c, x) => str.format(c, "${x}")).join(ctx, ",")
}

// Each hands its splice straight to a tail call, where the list dies at the
// call that takes it.
fn tailReplace<C: Allocator>(ctx: C, xs: [Str], left: Int): [Str] {
  if (left == 0) { xs } else { tailReplace(ctx, xs.replaceAt(ctx, 1, str.format(ctx, "r${left}")), left - 1) }
}

fn tailInsert<C: Allocator>(ctx: C, xs: [Str], left: Int): [Str] {
  if (left == 0) { xs } else { tailInsert(ctx, xs.insertAt(ctx, 0, str.format(ctx, "i${left}")), left - 1) }
}

fn tailRemove<C: Allocator>(ctx: C, xs: [Str], left: Int): [Str] {
  if (left == 0) { xs } else { tailRemove(ctx, xs.removeAt(ctx, 0), left - 1) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let xs = list.range(ctx, 0, 5);
  let a = xs.replaceAt(ctx, 1, 10);
  let b = xs.insertAt(ctx, 2, 20);
  let c = xs.removeAt(ctx, 3);
  let d = a.insertAt(ctx, -4, 30).insertAt(ctx, 99, 31).removeAt(ctx, 0).replaceAt(ctx, 5, 32)
    .replaceAt(ctx, 9, 33).replaceAt(ctx, -1, 34).removeAt(ctx, -1).removeAt(ctx, 9);
  let versions = [xs, a];
  let e = versions.get(1).withDefault(xs).replaceAt(ctx, 0, 40);
  let strs = list.range(ctx, 0, 3).mapCtx(ctx, fn(c2, i) => str.format(c2, "s${i}"));
  let s1 = strs.replaceAt(ctx, 1, str.format(ctx, "new"));
  let s2 = strs.insertAt(ctx, 1, str.format(ctx, "ins")).removeAt(ctx, 3);
  let s3 = strs.removeAt(ctx, 0).replaceAt(ctx, 0, "lit");
  let _ = io.println(ctx, "xs ${show(ctx, xs)}").ignore();
  let _ = io.println(ctx, "a ${show(ctx, a)}").ignore();
  let _ = io.println(ctx, "b ${show(ctx, b)}").ignore();
  let _ = io.println(ctx, "c ${show(ctx, c)}").ignore();
  let _ = io.println(ctx, "d ${show(ctx, d)}").ignore();
  let _ = io.println(ctx, "e ${show(ctx, e)}").ignore();
  let _ = io.println(ctx, "v ${versions.fold(fn(n, v) => n + v.length(), 0)}").ignore();
  let _ = io.println(ctx, "s ${strs.join(ctx, ",")} ${s1.join(ctx, ",")} ${s2.join(ctx, ",")} ${s3.join(ctx, ",")}").ignore();
  let t1 = tailReplace(ctx, strs, 3);
  let t2 = tailInsert(ctx, strs, 2);
  let t3 = tailRemove(ctx, strs, 2);
  let _ = io.println(ctx, "t ${t1.join(ctx, ",")} ${t2.join(ctx, ",")} ${t3.join(ctx, ",")} ${strs.join(ctx, ",")}").ignore();
  .Ok(())
}
"#;
    agree(
        "core/list splices",
        source,
        "xs 0,1,2,3,4\n\
         a 0,10,2,3,4\n\
         b 0,1,20,2,3,4\n\
         c 0,1,2,4\n\
         d 0,10,2,3,4,32\n\
         e 40,10,2,3,4\n\
         v 10\n\
         s s0,s1,s2 s0,new,s2 s0,ins,s1 lit,s2\n\
         t s0,r1,s2 i1,i2,s0,s1,s2 s2 s0,s1,s2\n",
    );
}

/// **A task spawned inside an arena runs after that arena is gone.**
///
/// `core/tasks` says `copyAcross` deep-copies the task out of every arena
/// before it is queued, "because the runtime holds it past this call". This is
/// the program that reaches that: the scope is opened outside the arena, so the
/// body of `alloc.scoped` is not the drain and the task it spawns runs once the
/// arena has been released — and the closure's captured string was built in
/// pages the arena is about to unmap. A `--release` build may start the task
/// before the release instead, beside the body, and the copy is what makes
/// either order safe. So the body prints nothing: what it built is printed
/// after the scope, and the output is the same whichever order ran.
///
/// `churn` is `cli/tests/conformance/lib/actor/test/scoped.buri`'s, and for the
/// reason its header gives: a released arena block of exactly one standard
/// block goes back to a pool rather than to the kernel, so the value that
/// crosses is 70 000 bytes and the eight small scopes are what hand the pooled
/// pages out again. Without both halves a dangling read is a gamble rather than
/// a fault.
///
/// On JavaScript there is no arena and no page to take away, and the row still
/// says what the answer is.
#[test]
fn a_task_spawned_inside_an_arena_keeps_what_it_captured_on_every_backend() {
    rows_or_skip!();
    agree(
        "tasks.spawn inside an arena",
        r#"
from "core/alloc" import * as alloc;
from "platform/effect" import { Allocator, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/tasks" import * as tasks;

/// Bigger than one standard arena block, so its mapping is unmapped rather than
/// pooled.
let LOOSE: Int = 70000;

/// Scopes that map and release pages of their own, so an arena the spawn left
/// behind is one this allocator is entitled to hand out again.
fn churn<C: Allocator>(ctx: C): Int {
  let small = [1, 2, 3, 4, 5, 6, 7, 8].mapCtx(ctx, fn(k, n) => {
    alloc.scoped(k, fn(c) => "z".repeat(c, 40 + n).length())
  });
  let large = alloc.scoped(ctx, fn(c) => "y".repeat(c, LOOSE).length());
  small.length() + large
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context {
    Allocator: host.alloc,
    Stdout: host.stdout,
    Tasks: host.tasks,
  };
  let built = tasks.scope(ctx, fn(c, here) => {
    // The scope's body is the drain, so this spawn queues rather than running
    // on the spawner.
    let built = alloc.scoped(c, fn(d) => {
      let big = "s".repeat(d, LOOSE);
      let _ = tasks.spawn(d, here, fn(e) => {
        let _ = io.println(e, "the task read ${big.length()}").ignore();
        ()
      });
      big.length()
    });
    let _ = churn(c);
    built
  });
  let _ = io.println(ctx, "the arena built ${built}").ignore();
  .Ok(())
}
"#,
        "the task read 70000\nthe arena built 70000\n",
    );
}

/// **The edges of a scope, on every backend**: a body that gives up, a scope
/// inside a scope, and an actor whose step spawns.
///
/// The row above says a scope waits for what was spawned into it. These are the
/// three shapes around that claim which a program actually writes, and none of
/// them is a timing:
///
///  * a body that answers `.Err` is still a body, so the scope waits for its
///    tasks and then hands the error back;
///  * an inner scope closes before the outer one, so its task has finished
///    before the outer body's next line;
///  * a `Scope` fits in a message, so an actor's step can start background work
///    — and the spawn lands in the scope the *sender* is inside, which waits
///    for both jobs.
///
/// A body prints only what no spawned task can race: a `--release` build runs
/// a task beside the body that spawned it.
///
/// `cli/tests/conformance/lib/tasks/test/background.buri` is the same claims as
/// a corpus, and its native run is the stencil backend alone.
#[test]
fn the_edges_of_a_scope_agree_on_every_backend() {
    rows_or_skip!();
    agree(
        "tasks.scope edges",
        r#"
from "core/actor" import * as actor;
from "core/actor" import { Actor, Stepped };
from "platform/effect" import { Allocator, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/tasks" import * as tasks;
from "core/tasks" import { Scope };

enum Job {
  Run(Scope),
}

enum Ran {
  Started(Int),
}

/// An actor that spawns rather than working. A `Scope` holds no context, so it
/// fits in a message the way an address fits in a state.
fn foreman<C: Allocator + Stdout + Tasks>(): Actor<C, Int, Job, Ran> {
  Actor {
    state: 0,
    step: fn(c, started, message) => {
      match (message) {
        .Run(here) => {
          let _ = tasks.spawn(c, here, fn(c2) => {
            let _ = io.println(c2, "the job ran").ignore();
            ()
          });
          Stepped { state: started + 1, answer: .Started(started + 1) }
        },
      }
    },
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context {
    Allocator: host.alloc,
    Stdout: host.stdout,
    Tasks: host.tasks,
  };

  // A body that gives up. The scope has no opinion about that and is still what
  // waits, so the task spawned before the error runs anyway.
  let refused: Result<Int, Str> = tasks.scope(ctx, fn(c, here) => {
    let _ = tasks.spawn(c, here, fn(c2) => {
      let _ = io.println(c2, "the task still ran").ignore();
      ()
    });
    .Err("the body gave up")
  });
  let said = match (refused) {
    .Ok(_n) => "ran",
    .Err(why) => why,
  };
  let _ = io.println(ctx, "body ${said}").ignore();

  // A scope inside a scope waits for its own tasks and for nobody else's.
  let _ = tasks.scope(ctx, fn(c, outer) => {
    let _ = tasks.scope(c, fn(d, inner) => {
      let _ = tasks.spawn(d, inner, fn(d2) => {
        let _ = io.println(d2, "inner task").ignore();
        ()
      });
      ()
    });
    let _ = io.println(c, "outer body").ignore();
    tasks.spawn(c, outer, fn(c2) => {
      let _ = io.println(c2, "outer task").ignore();
      ()
    })
  });

  // A step that spawns, into the scope the sender is inside. That scope waits
  // for both jobs.
  let boss = actor.start(ctx, foreman());
  let started = tasks.scope(ctx, fn(c, here) => {
    let first = match (boss.sendMessage(c, .Run(here))) {
      .Ok(.Started(n)) => n,
      _gone => -1,
    };
    let second = match (boss.sendMessage(c, .Run(here))) {
      .Ok(.Started(n)) => n,
      _gone => -1,
    };
    first + second
  });
  let _ = io.println(ctx, "started ${started}").ignore();
  let _ = boss.stop(ctx).ignore();
  .Ok(())
}
"#,
        "the task still ran\nbody the body gave up\ninner task\nouter body\nouter task\n\
         the job ran\nthe job ran\nstarted 3\n",
    );
}

/// **A timer is a task that sleeps**, and the sleep is a wait on every backend.
///
/// The row above proves the order; this one proves the waiting. `core/tasks`
/// ships no `Timer` and no `setTimeout` — the whole claim is that
/// `clock.sleepMilliseconds` inside a spawned task is one — so a backend where the
/// sleep answered without waiting would pass every ordering assertion in this
/// file and still have no timers in it.
///
/// The clock is read on the calling task, before and after the scope, and what
/// is printed is a comparison rather than a duration: a program that says
/// `waited: true` says the same thing on a machine of any speed, and a sleep
/// that did nothing prints `waited: false` on all of them. Fifty milliseconds
/// three times over is the whole cost of the row.
#[test]
fn a_spawned_timer_waits_on_the_clock_on_every_backend() {
    rows_or_skip!();
    agree(
        "tasks.scope timer",
        r#"
from "platform/effect" import { Allocator, Clock, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/tasks" import * as tasks;
from "core/time" import * as time;

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context {
    Allocator: host.alloc, Clock: host.clock, Stdout: host.stdout, Tasks: host.tasks,
  };
  let started = time.now(ctx).0;
  let _ = tasks.scope(ctx, fn(c, here) => {
    let _ = tasks.spawn(c, here, fn(c2) => {
      let _ = time.sleep(c2, time.milliseconds(50));
      let _ = io.println(c2, "the timer fired").ignore();
      ()
    });
    ()
  });
  let waited = match (time.now(ctx).0 - started >= 50) {
    true => "true",
    false => "false",
  };
  let _ = io.println(ctx, "waited: ${waited}").ignore();
  .Ok(())
}
"#,
        "the timer fired\nwaited: true\n",
    );
}

/// **A timer is handed a context that owns a count**, on every backend, and
/// every count on it is given back (buri-lang/buri#305's step, for a timer).
///
/// The context binds an allocator holding a heap `Str`. One timer is
/// cancelled, one fires and allocates through the context it was handed, and
/// that one schedules a second with it.
#[test]
fn a_timer_is_handed_a_counted_context_on_every_backend() {
    rows_or_skip!();
    agree(
        "tasks.after counted context",
        r#"
from "platform/effect" import { Allocator, Region, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;
from "core/tasks" import * as tasks;
from "core/time" import * as time;

struct Named {
  name: Str,
}

impl Allocator for Named {
  fn allocate(self, bytes: Int): Region {
    Region(bytes)
  }
}

fn tick<C: Allocator + Stdout + Tasks>(ctx: C, n: Int): () {
  let _ = io.println(ctx, str.format(ctx, "tick ${n}")).ignore();
  if (n < 2) {
    let _ = tasks.after(ctx, time.milliseconds(1), fn(c) => tick(c, n + 1));
    ()
  } else {
    ()
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context {
    Allocator: Named { name: str.format(host.alloc, "pool ${7}") },
    Stdout: host.stdout,
    Tasks: host.tasks,
  };
  let doomed = tasks.after(ctx, time.milliseconds(1), fn(c) => {
    io.println(c, "a cancelled timer fired").ignore()
  });
  let _ = tasks.cancel(ctx, doomed);
  let _ = tasks.after(ctx, time.milliseconds(1), fn(c) => tick(c, 1));
  let _ = io.println(ctx, "main returned").ignore();
  .Ok(())
}
"#,
        "main returned\ntick 1\ntick 2\n",
    );
}

/// **The monotonic clock only goes forward**, on every backend, and that is the
/// whole of what `Monotonic` promises.
///
/// `Clock.monotonicNanoseconds` is a different reading on every platform —
/// `performance.now()` under JavaScript, a baseline `std::time::Instant` under
/// a native binary — so this is a claim about three separate pieces of code
/// that no conformance file can reach: the test double moves only when a test
/// moves it, and a double that never goes backwards says nothing about the one
/// a program actually runs on.
///
/// What is printed is four verdicts rather than any number, because a number
/// off a real clock is a different number on every run and on every machine. A
/// reading with no time between it and the last may repeat — a coarse
/// `performance.now()` does exactly that — so the run is checked for
/// *non-decreasing* rather than strictly increasing, and the sleep beside it is
/// what says the clock is not simply frozen.
#[test]
fn the_monotonic_clock_never_goes_backwards_on_every_backend() {
    rows_or_skip!();
    agree(
        "time.monotonic",
        r#"
from "platform/effect" import { Allocator, Clock, Stdout };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/time" import * as time;

fn verdict(ok: Bool): Str {
  match (ok) {
    true => "true",
    false => "false",
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context {
    Allocator: host.alloc, Clock: host.clock, Stdout: host.stdout,
  };

  // Two hundred readings back to back, with nothing between them but the call.
  let readings = list.range(ctx, 0, 200).mapCtx(ctx, fn(c, _i) => time.monotonic(c).0);
  let ordered = list.range(ctx, 1, 200).all(fn(i) => {
    readings.get(i).withDefault(0) >= readings.get(i - 1).withDefault(0)
  });
  let _ = io.println(ctx, "ordered: ${verdict(ordered)}").ignore();

  // A reading is no time after itself, and that needs no clock at all.
  let here = time.monotonic(ctx);
  let _ = io.println(ctx, "still: ${verdict(here.duration(here).isZero())}").ignore();

  // And it is not frozen: fifty milliseconds of sleep is at least fifty
  // milliseconds of elapsed time, measured off this clock rather than the wall
  // one.
  let before = time.monotonic(ctx);
  let _ = time.sleep(ctx, time.milliseconds(50));
  let waited = time.elapsed(ctx, before);
  let _ = io.println(ctx, "moved: ${verdict(waited.milliseconds() >= 50)}").ignore();
  let _ = io.println(ctx, "forward: ${verdict(!waited.isNegative())}").ignore();
  .Ok(())
}
"#,
        "ordered: true\nstill: true\nmoved: true\nforward: true\n",
    );
}

/// **Stopping is cooperative**, and this is what that looks like on every
/// backend: a spawned loop asks an actor whether to carry on, and ends when it
/// is told not to.
///
/// `core/tasks` has no `cancel` and deliberately nothing to add one to, so the
/// module's answer to "how do I stop a background task" is this program. It is
/// also the one shape that puts the two concurrency modules inside each other —
/// a `sendMessage` on a task the scope's drain is running — and the pair have
/// to agree about it wherever they both exist.
#[test]
fn a_spawned_loop_stops_when_its_actor_says_so_on_every_backend() {
    rows_or_skip!();
    agree(
        "tasks.scope with an actor",
        r#"
from "core/actor" import * as actor;
from "core/actor" import { Actor, Address, Stepped };
from "platform/effect" import { Allocator, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/tasks" import * as tasks;

enum Ask {
  MayI,
}

enum Turn {
  Carry,
  Stop,
}

fn gate<C: Allocator + Tasks>(turns: Int): Actor<C, Int, Ask, Turn> {
  Actor {
    state: turns,
    step: fn(c, left, message) => {
      match (left > 0) {
        true => Stepped { state: left - 1, answer: .Carry },
        false => Stepped { state: left, answer: .Stop },
      }
    },
  }
}

fn frames<C: Allocator + Stdout + Tasks>(
  ctx: C,
  keeper: Address<C, Int, Ask, Turn>,
  n: Int,
): () {
  match (keeper.sendMessage(ctx, .MayI)) {
    .Ok(.Carry) => {
      let _ = io.println(ctx, "frame ${n}").ignore();
      frames(ctx, keeper, n + 1)
    },
    _stopped => {
      let _ = io.println(ctx, "the loop stopped").ignore();
      ()
    },
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout, Tasks: host.tasks };
  let keeper = actor.start(ctx, gate(3));
  let _ = tasks.scope(ctx, fn(c, here) => {
    let _ = tasks.spawn(c, here, fn(c2) => frames(c2, keeper, 0));
    ()
  });
  let _ = keeper.stop(ctx).ignore();
  .Ok(())
}
"#,
        "frame 0\nframe 1\nframe 2\nthe loop stopped\n",
    );
}

/// **Parallel steps share one actor**, on every backend: each step builds a
/// list and sends it, so the actor's state and messages change threads on the
/// natives. Order varies, so the program prints only counts and sums.
#[test]
fn parallel_steps_send_lists_to_one_actor_on_every_backend() {
    rows_or_skip!();
    agree(
        "tasks.parallel into an actor",
        r#"
from "core/actor" import * as actor;
from "core/actor" import { Actor, Stepped };
from "platform/effect" import { Allocator, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/tasks" import * as tasks;

enum Note {
  Add([Int]),
  Get,
}

fn keeper<C: Allocator + Tasks>(): Actor<C, [[Int]], Note, [[Int]]> {
  Actor {
    state: [],
    step: fn(c, held, note) => {
      match (note) {
        .Add(xs) => Stepped { state: held.push(c, xs), answer: [] },
        .Get => Stepped { state: held, answer: held },
      }
    },
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout, Tasks: host.tasks };
  let kept = actor.start(ctx, keeper());
  let sent = tasks.parallel(ctx, list.range(ctx, 0, 64), fn(c, i, x) => {
    match (kept.sendMessage(c, .Add(list.range(c, 0, x + 1)))) {
      .Ok(_answer) => 1,
      .Err(_gone) => 0,
    }
  });
  let all = match (kept.sendMessage(ctx, .Get)) {
    .Ok(held) => held,
    .Err(_gone) => [],
  };
  let _ = kept.stop(ctx).ignore();
  let sum = all.fold(fn(a, xs) => a + xs.fold(fn(b, y) => b + y, 0), 0);
  let _ = io.println(
    ctx,
    "sent ${sent.fold(fn(a, n) => a + n, 0)} kept ${all.length()} sum ${sum}",
  ).ignore();
  .Ok(())
}
"#,
        "sent 64 kept 64 sum 43680\n",
    );
}

/// **A `*Ctx` combinator waits for a step that waits**, on every backend, and
/// answers the same list either way.
///
/// `core/list`'s four context-carrying combinators hand the step the caller's
/// whole context, so the step may do anything the caller may. On the natives
/// that is a call and a return; on JavaScript a step that waits is an `async`
/// function, and a combinator that ran it without awaiting answered a list of
/// **promises** — `[object Promise]` where a number belonged, with the work
/// itself still queued when `main` returned. That is exactly the kind of
/// backend-shaped wrong answer this file exists to catch, and it is invisible
/// to a suite that runs one backend: the natives were right all along.
///
/// An actor is the instrument, for `an_actor_counts_the_same_on_every_backend`'s
/// reason and one more: `sendMessage` waits on the program rather than on the
/// world (`middle::rc::suspends`), so the row costs no wall-clock time, and the
/// recorder's state is a *value* — folded as `seen * 10 + n` — so each line
/// says both that the combinator's answer is complete and that every step
/// really ran, in order.
#[test]
fn a_waiting_step_runs_under_every_ctx_combinator_on_every_backend() {
    rows_or_skip!();
    agree(
        "list *Ctx with a waiting step",
        r#"
from "core/actor" import * as actor;
from "core/actor" import { Actor, Address, SendError, Stepped };
from "platform/effect" import { Allocator, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

enum Note {
  Saw(Int),
  Read,
}

enum Heard {
  Noted(Int),
  Log(Int),
}

fn recorder<C: Allocator + Tasks>(): Actor<C, Int, Note, Heard> {
  Actor {
    state: 0,
    step: fn(c, seen, note) => {
      match (note) {
        .Saw(n) => Stepped { state: seen * 10 + n, answer: .Noted(n * 2) },
        .Read => Stepped { state: seen, answer: .Log(seen) },
      }
    },
  }
}

fn noted(r: Result<Heard, SendError>): Int {
  match (r) {
    .Ok(.Noted(n)) => n,
    _otherwise => -1,
  }
}

fn heardSoFar(r: Result<Heard, SendError>): Int {
  match (r) {
    .Ok(.Log(n)) => n,
    _otherwise => -1,
  }
}

fn shown<C: Allocator>(ctx: C, xs: [Int]): Str {
  xs.mapCtx(ctx, fn(c, v) => str.fromInt(c, v)).join(ctx, ",")
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout, Tasks: host.tasks };

  let mapping = actor.start(ctx, recorder());
  let mapped = [1, 2, 3].mapCtx(ctx, fn(c, x) => noted(mapping.sendMessage(c, .Saw(x))));
  let _ = io.println(
    ctx,
    "mapped ${shown(ctx, mapped)} heard ${heardSoFar(mapping.sendMessage(ctx, .Read))}",
  ).ignore();
  let _ = mapping.stop(ctx).ignore();

  let filtering = actor.start(ctx, recorder());
  let kept = [1, 2, 3, 4].filterCtx(
    ctx,
    fn(c, x) => noted(filtering.sendMessage(c, .Saw(x))) % 4 == 0,
  );
  let _ = io.println(
    ctx,
    "kept ${shown(ctx, kept)} heard ${heardSoFar(filtering.sendMessage(ctx, .Read))}",
  ).ignore();
  let _ = filtering.stop(ctx).ignore();

  let folding = actor.start(ctx, recorder());
  let folded = [1, 2, 3].foldCtx(
    ctx,
    fn(c, acc: Int, x) => acc + noted(folding.sendMessage(c, .Saw(x))),
    0,
  );
  let _ = io.println(
    ctx,
    "folded ${folded} heard ${heardSoFar(folding.sendMessage(ctx, .Read))}",
  ).ignore();
  let _ = folding.stop(ctx).ignore();

  let tallying = actor.start(ctx, recorder());
  let tallied: Result<Int, Str> = [1, 2, 3].foldResultCtx(
    ctx,
    fn(c, acc: Int, x) => .Ok(acc + noted(tallying.sendMessage(c, .Saw(x)))),
    0,
  );
  let _ = io.println(
    ctx,
    "tallied ${tallied.withDefault(-1)} heard ${heardSoFar(tallying.sendMessage(ctx, .Read))}",
  ).ignore();
  let _ = tallying.stop(ctx).ignore();

  // The other half of the rule, on the same combinator: a step that never
  // waits leaves its combinator synchronous, and answers the same here.
  let _ = io.println(ctx, "plain ${shown(ctx, [1, 2, 3].mapCtx(ctx, fn(c, x) => x * 2))}").ignore();
  .Ok(())
}
"#,
        "mapped 2,4,6 heard 123\n\
         kept 2,4 heard 1234\n\
         folded 12 heard 123\n\
         tallied 12 heard 123\n\
         plain 2,4,6\n",
    );
}

/// A task that aborts stops the program, with the same message and the same
/// status on every backend — and with what was printed before it flushed.
///
/// An abort is a write to standard error and an exit, never an unwind (SPEC
/// 6.9), so there is nothing for the trampoline to do about one and that is
/// precisely the claim: the entry thunk is a frame in the middle, and a frame
/// in the middle that had *anything* to do with an abort would be a frame that
/// could get it wrong. Natively the abort happens inside a call the runtime
/// made, several frames below Buri code, and `cli/runtime/abort.rs` exits from
/// there; on JavaScript it is a throw out of a promise inside a `Promise.all`,
/// which the entry epilogue catches.
///
/// The task that aborts is **not the first**, which is what makes the flushed
/// output above the message meaningful: the earlier line was printed by a task
/// that had already finished.
#[test]
fn an_abort_inside_a_task_stops_the_program_the_same_way() {
    rows_or_skip!();
    abort_agrees(
        "tasks.parallel abort",
        r#"
from "platform/effect" import { Allocator, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/tasks" import * as tasks;

fn ratio(a: Int, b: Int): Int { a / b }

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout, Tasks: host.tasks };
  let _ = io.println(ctx, "before").ignore();
  let answers = tasks.parallel(ctx, [4, 2, 0], fn(c, i, n) => ratio(8, n));
  let _ = io.println(ctx, "${answers.length()}").ignore();
  .Ok(())
}
"#,
        "before\n",
        "division by zero",
    );
}

/// A task somebody **spawned** ends the program the same way, on every backend.
///
/// The row above aborts inside `parallel`'s step. This one aborts inside a task
/// that crossed into the runtime as a value and came back out through
/// `scopeTaskAt`, which `core/tasks::running` enters — a second frame in the
/// middle, and the same claim about it: an abort is a write to standard error
/// and an exit, so there is nothing for a scope's drain to do about one.
/// `core/tasks` says stopping is cooperative and that an abort is "not
/// something a second task can survive", and this is the sentence as a program.
///
/// The body's line is above the message, so what the abort interrupted was a
/// program that was already running. The body prints before it spawns, because
/// a `--release` build starts the task at once on a thread of its own.
/// `cli/tests/crash/spawned_task_aborts.buri` is the same program wherever the
/// JavaScript corpus runs.
#[test]
fn an_abort_inside_a_spawned_task_stops_the_program_the_same_way() {
    rows_or_skip!();
    abort_agrees(
        "tasks.spawn abort",
        r#"
from "platform/effect" import { Allocator, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/tasks" import * as tasks;

fn ratio(a: Int, b: Int): Int { a / b }

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout, Tasks: host.tasks };
  let _ = tasks.scope(ctx, fn(c, here) => {
    let _ = io.println(c, "before").ignore();
    let _ = tasks.spawn(c, here, fn(c2) => {
      let _ = io.println(c2, "${ratio(8, 0)}").ignore();
      ()
    });
    ()
  });
  let _ = io.println(ctx, "after").ignore();
  .Ok(())
}
"#,
        "before\n",
        "division by zero",
    );
}

/// What every backend says when a program runs out of stack.
const STACK_EXHAUSTED: &str = "stack exhausted";

/// A recursion with no end that is not a tail call, so it runs out of stack
/// on every backend (SPEC 8.3).
const RUNAWAY: &str = r#"
fn deep(n: Int): Int {
  if (n == 0) { 0 } else { deep(n + 1) * 2 + n }
}
"#;

/// **Running out of stack aborts (SPEC 6.9)**, after flushing what was printed.
#[test]
fn a_recursion_that_exhausts_the_stack_aborts_the_same_way() {
    rows_or_skip!();
    abort_agrees(
        "stack exhaustion",
        &format!(
            r#"{RUNAWAY}
from "native" import {{ NativeHost }};
from "core/io" import * as io;

export fn main(host: NativeHost): Result<(), Str> {{
  let _ = io.println(host.stdout, "before").ignore();
  let _ = io.println(host.stdout, "${{deep(1)}}").ignore();
  .Ok(())
}}
"#
        ),
        "before\n",
        STACK_EXHAUSTED,
    );
}

/// The same inside a spawned task, which runs on a stack of its own.
#[test]
fn a_spawned_task_that_exhausts_its_stack_aborts_the_same_way() {
    rows_or_skip!();
    abort_agrees(
        "stack exhaustion in tasks.spawn",
        &format!(
            r#"{RUNAWAY}
from "platform/effect" import {{ Allocator, Stdout, Tasks }};
from "native" import {{ NativeHost }};
from "core/io" import * as io;
from "core/tasks" import * as tasks;

export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout, Tasks: host.tasks }};
  let _ = tasks.scope(ctx, fn(c, here) => {{
    let _ = io.println(c, "before").ignore();
    let _ = tasks.spawn(c, here, fn(c2) => {{
      let _ = io.println(c2, "${{deep(1)}}").ignore();
      ()
    }});
    ()
  }});
  let _ = io.println(ctx, "after").ignore();
  .Ok(())
}}
"#
        ),
        "before\n",
        STACK_EXHAUSTED,
    );
}

/// The same when several `parallel` steps run out at once, on worker threads.
#[test]
fn parallel_steps_that_exhaust_their_stacks_abort_the_same_way() {
    rows_or_skip!();
    abort_agrees(
        "stack exhaustion in tasks.parallel",
        &format!(
            r#"{RUNAWAY}
from "platform/effect" import {{ Allocator, Stdout, Tasks }};
from "native" import {{ NativeHost }};
from "core/io" import * as io;
from "core/tasks" import * as tasks;

export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout, Tasks: host.tasks }};
  let _ = io.println(ctx, "before").ignore();
  let answers = tasks.parallel(ctx, [1, 2, 3, 4], fn(c, i, n) => deep(n));
  let _ = io.println(ctx, "${{answers.length()}}").ignore();
  .Ok(())
}}
"#
        ),
        "before\n",
        STACK_EXHAUSTED,
    );
}

/// What a program that runs out of stack in a task or a step imports.
const RUNAWAY_IMPORTS: &str = r#"
from "platform/effect" import { Allocator, Stdout, Tasks };
from "native" import { NativeHost };
from "core/actor" import * as actor;
from "core/actor" import { Actor, Stepped };
from "core/io" import * as io;
from "core/tasks" import * as tasks;
from "core/time" import * as time;
"#;

/// The same in a scope's body, which runs as a step beside the tasks it spawns.
#[test]
fn a_scope_body_beside_its_tasks_that_exhausts_its_stack_aborts_the_same_way() {
    rows_or_skip!();
    abort_agrees(
        "stack exhaustion in a scope's body",
        &format!(
            r#"{RUNAWAY}{RUNAWAY_IMPORTS}
export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout, Tasks: host.tasks }};
  let _ = io.println(ctx, "before").ignore();
  let _ = tasks.scope(ctx, fn(c, here) => {{
    let _ = tasks.spawn(c, here, fn(c2) => ());
    let _ = io.println(c, "${{deep(1)}}").ignore();
    ()
  }});
  .Ok(())
}}
"#
        ),
        "before\n",
        STACK_EXHAUSTED,
    );
}

/// The same in a `parallel` step a task started, a fan-out from a pool thread.
#[test]
fn a_step_a_task_started_that_exhausts_its_stack_aborts_the_same_way() {
    rows_or_skip!();
    abort_agrees(
        "stack exhaustion in a task's parallel",
        &format!(
            r#"{RUNAWAY}{RUNAWAY_IMPORTS}
export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout, Tasks: host.tasks }};
  let _ = io.println(ctx, "before").ignore();
  let _ = tasks.scope(ctx, fn(c, here) => {{
    tasks.spawn(c, here, fn(c2) => {{
      let answers = tasks.parallel(c2, [1, 2], fn(c3, i, n) => deep(n));
      let _ = io.println(c2, "${{answers.length()}}").ignore();
      ()
    }})
  }});
  .Ok(())
}}
"#
        ),
        "before\n",
        STACK_EXHAUSTED,
    );
}

/// An actor whose step, and whose last hook, recurse without end.
const RUNAWAY_ACTOR: &str = r#"
fn runaway<C: Allocator + Tasks>(): Actor<C, Int, Int, Int> {
  Actor {
    state: 0,
    step: fn(c, s, m) => Stepped { state: s, answer: deep(m) },
    onStop: .Some(fn(c, s) => {
      let _ = deep(s + 1);
      ()
    }),
  }
}
"#;

/// The same in an actor's step, driven by `main`.
#[test]
fn an_actor_step_that_exhausts_its_stack_aborts_the_same_way() {
    rows_or_skip!();
    abort_agrees(
        "stack exhaustion in an actor's step",
        &format!(
            r#"{RUNAWAY}{RUNAWAY_IMPORTS}{RUNAWAY_ACTOR}
export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout, Tasks: host.tasks }};
  let looping = actor.start(ctx, runaway());
  let _ = io.println(ctx, "before").ignore();
  let _ = looping.sendMessage(ctx, 1).ignore();
  .Ok(())
}}
"#
        ),
        "before\n",
        STACK_EXHAUSTED,
    );
}

/// The same in an actor's step, driven by `parallel` steps on pool threads.
#[test]
fn an_actor_step_driven_by_parallel_steps_that_exhausts_its_stack_aborts_the_same_way() {
    rows_or_skip!();
    abort_agrees(
        "stack exhaustion in an actor's step in tasks.parallel",
        &format!(
            r#"{RUNAWAY}{RUNAWAY_IMPORTS}{RUNAWAY_ACTOR}
export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout, Tasks: host.tasks }};
  let looping = actor.start(ctx, runaway());
  let _ = io.println(ctx, "before").ignore();
  let answers = tasks.parallel(ctx, [1, 2], fn(c, i, n) => {{
    match (looping.sendMessage(c, n)) {{
      .Ok(answer) => answer,
      .Err(_why) => 0,
    }}
  }});
  let _ = io.println(ctx, "${{answers.length()}}").ignore();
  .Ok(())
}}
"#
        ),
        "before\n",
        STACK_EXHAUSTED,
    );
}

/// The same in an actor's `onStop` hook.
#[test]
fn an_actor_stop_hook_that_exhausts_its_stack_aborts_the_same_way() {
    rows_or_skip!();
    abort_agrees(
        "stack exhaustion in an actor's onStop",
        &format!(
            r#"{RUNAWAY}{RUNAWAY_IMPORTS}{RUNAWAY_ACTOR}
export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout, Tasks: host.tasks }};
  let looping = actor.start(ctx, runaway());
  let _ = io.println(ctx, "before").ignore();
  let _ = looping.stop(ctx).ignore();
  .Ok(())
}}
"#
        ),
        "before\n",
        STACK_EXHAUSTED,
    );
}

/// The same in a timer's body, which fires once `main` has returned.
#[test]
fn a_timer_that_exhausts_its_stack_aborts_the_same_way() {
    rows_or_skip!();
    abort_agrees(
        "stack exhaustion in tasks.after",
        &format!(
            r#"{RUNAWAY}{RUNAWAY_IMPORTS}
export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout, Tasks: host.tasks }};
  let _ = tasks.after(ctx, time.milliseconds(1), fn(c) => {{
    let _ = io.println(c, "${{deep(1)}}").ignore();
    ()
  }});
  let _ = io.println(ctx, "before").ignore();
  .Ok(())
}}
"#
        ),
        "before\n",
        STACK_EXHAUSTED,
    );
}

/// **The note's counter, on every backend** — `core/actor`'s acceptance case.
///
/// It is here rather than only in the conformance corpus because the corpus's
/// native run is the stencil backend alone, and the claim this row makes is
/// about the *boundary*: nine runtime entries that move a Buri block by its two
/// words and hand it back, with `middle::rc`'s `crosses_tasks` marking every
/// one of those blocks. Each backend decides for itself where a `[T]` sits in a
/// struct and how a niche `Option<[T]>` is spelled, so one green pipeline says
/// nothing about the other.
///
/// Five claims in eight lines of output: a send sees the state the sends before
/// it left; three sends arrive in the order they were sent, read out of an
/// answer that is a different number for a different order; sixty-five sends all
/// arrive and leave nothing for `stop` to discard, because every one of them ran
/// the mailbox down before it answered; `onStop` runs once with the final state,
/// and the three actors' hooks answer their own numbers; and every operation
/// after `stop` — a send and a second `stop` — is `.Err`.
#[test]
fn an_actor_counts_the_same_on_every_backend() {
    rows_or_skip!();
    agree(
        "actor counter",
        r#"
from "core/actor" import * as actor;
from "core/actor" import { Actor, Address, SendError, Stepped, Stopped };
from "platform/effect" import { Allocator, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;

enum CounterMessage {
  Add(Int),
  Push(Int),
  Get,
}

enum CounterAnswer {
  Done,
  Count(Int),
}

fn counter<C: Allocator + Stdout + Tasks>(): Actor<C, Int, CounterMessage, CounterAnswer> {
  Actor {
    state: 0,
    step: fn(c, count, message) => {
      match (message) {
        .Add(n) => Stepped { state: count + n, answer: .Done },
        .Push(n) => Stepped { state: count * 10 + n, answer: .Done },
        .Get => Stepped { state: count, answer: .Count(count) },
      }
    },
    onStop: .Some(fn(c, last) => io.println(c, "stopped at ${last}").ignore()),
  }
}

fn pump<C: Allocator + Stdout + Tasks>(
  ctx: C,
  address: Address<C, Int, CounterMessage, CounterAnswer>,
  left: Int,
): () {
  match (left <= 0) {
    true => (),
    false => {
      let _ = address.sendMessage(ctx, .Add(1)).ignore();
      pump(ctx, address, left - 1)
    },
  }
}

fn total(r: Result<CounterAnswer, SendError>): Int {
  match (r) {
    .Ok(.Count(n)) => n,
    .Ok(_other) => -1,
    .Err(_e) => -1,
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context {
    Allocator: host.alloc,
    Stdout: host.stdout,
    Tasks: host.tasks,
  };

  // Two sends and a third that reads: each one runs the mailbox down, so the
  // answer is the state the sends before it left.
  let counted = actor.start(ctx, counter());
  let _ = counted.sendMessage(ctx, .Add(1)).ignore();
  let _ = counted.sendMessage(ctx, .Add(2)).ignore();
  let _ = io.println(ctx, "total ${total(counted.sendMessage(ctx, .Get))}").ignore();

  // Three sends, and the answer is the order they were written in. `Push`
  // multiplies before it adds, so 123 and 321 are different numbers and the
  // order is what the answer reads out.
  let queued = actor.start(ctx, counter());
  let _ = queued.sendMessage(ctx, .Push(1)).ignore();
  let _ = queued.sendMessage(ctx, .Push(2)).ignore();
  let _ = queued.sendMessage(ctx, .Push(3)).ignore();
  let _ = io.println(ctx, "batched ${total(queued.sendMessage(ctx, .Get))}").ignore();

  // Sixty-five sends, past the mailbox's sixty-four: every one of them ran the
  // box down before it answered, so the stop finds nothing to discard.
  let filled = actor.start(ctx, counter());
  let _ = pump(ctx, filled, 65);
  let _ = filled.stop(ctx).ignore();

  let _ = counted.stop(ctx).ignore();
  let _ = queued.stop(ctx).ignore();

  // Everything after the stop is `.Err(.Stopped)`, including a second stop.
  let _ = io.println(ctx, "after ${gone2(counted.sendMessage(ctx, .Add(1)))}").ignore();
  let _ = io.println(ctx, "asked ${gone2(counted.sendMessage(ctx, .Get))}").ignore();
  let _ = io.println(ctx, "again ${gone(counted.stop(ctx))}").ignore();
  .Ok(())
}

fn gone(r: Result<(), Stopped>): Str {
  match (r) {
    .Ok(_ok) => "ran",
    .Err(_e) => "stopped",
  }
}

fn gone2(r: Result<CounterAnswer, SendError>): Str {
  match (r) {
    .Ok(_ok) => "ran",
    .Err(_e) => "stopped",
  }
}
"#,
        "total 3\nbatched 123\nstopped at 65\nstopped at 3\nstopped at 123\n\
         after stopped\nasked stopped\nagain stopped\n",
    );
}

/// **A stop racing sends lets go of every message it finds waiting.**
///
/// The sends and the stop are items of one `parallel`. A send whose message
/// was posted before the stop and whose drive came after it is answered
/// `.Err(.Stopped)`, and its message is still in the mailbox when the stop
/// takes the rest. JavaScript reaches that order every time: `parallel` starts
/// each item, and every item runs to its first wait before any resumes. The
/// native backends reach it when the threads interleave that way.
///
/// What's printed is the same in every order: each send is answered or
/// stopped, the stop runs once, and so does the hook. The heap check is the
/// rest of the claim, because each message holds a `Str` of its own.
#[test]
fn a_stop_racing_sends_lets_go_of_what_it_finds_waiting() {
    rows_or_skip!();
    agree(
        "actor stop racing sends",
        r#"
from "core/actor" import * as actor;
from "core/actor" import { Actor, SendError, Stepped, Stopped };
from "core/tasks" import * as tasks;
from "platform/effect" import { Allocator, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;

enum Note {
  Note(Str),
}

enum Item {
  Send(Int),
  Stop,
}

fn noted<C: Allocator + Stdout + Tasks>(): Actor<C, Int, Note, Int> {
  Actor {
    state: 0,
    step: fn(c, total, message) => {
      match (message) {
        .Note(text) => Stepped { state: total + text.length(), answer: text.length() },
      }
    },
    onStop: .Some(fn(c, last) => io.println(c, "hook ran").ignore()),
  }
}

fn sent(r: Result<Int, SendError>): Str {
  match (r) {
    .Ok(_n) => "answered or stopped",
    .Err(.Stopped) => "answered or stopped",
    .Err(_other) => "lost",
  }
}

fn stopped(r: Result<(), Stopped>): Str {
  match (r) {
    .Ok(()) => "stopped",
    .Err(_e) => "stopped twice",
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context {
    Allocator: host.alloc,
    Stdout: host.stdout,
    Tasks: host.tasks,
  };
  let noting = actor.start(ctx, noted());
  let items = [Item.Send(1), Item.Send(22), Item.Stop, Item.Send(333), Item.Send(4444)];
  let said = tasks.parallel(ctx, items, fn(c, i, item) => {
    match (item) {
      .Send(n) => sent(noting.sendMessage(c, .Note("note".repeat(c, n)))),
      .Stop => stopped(noting.stop(c)),
    }
  });
  let _ = io.println(ctx, said.join(ctx, "\n")).ignore();
  .Ok(())
}
"#,
        "hook ran\nanswered or stopped\nanswered or stopped\nstopped\n\
         answered or stopped\nanswered or stopped\n",
    );
}

/// One program whose `parallel` items are `sends` sends with a `stop` among
/// them, at index `stop_at`, each message holding a list and a map. Every send
/// is answered or stopped, the stop and the hook run once, and a send after
/// the `parallel` is stopped.
fn stop_among_sends(sends: usize, stop_at: usize) -> String {
    let mut items: Vec<String> = (1..=sends).map(|n| format!("Item.Send({n})")).collect();
    items.insert(stop_at, String::from("Item.Stop"));
    format!(
        r#"
from "core/actor" import * as actor;
from "core/actor" import {{ Actor, SendError, Stepped, Stopped }};
from "core/map" import * as map;
from "core/map" import {{ Map }};
from "core/tasks" import * as tasks;
from "platform/effect" import {{ Allocator, Stdout, Tasks }};
from "native" import {{ NativeHost }};
from "core/io" import * as io;

enum Note {{
  Note([Str], Map<Int, [Str]>),
}}

enum Item {{
  Send(Int),
  Stop,
}}

fn noted<C: Allocator + Stdout + Tasks>(): Actor<C, Int, Note, Int> {{
  Actor {{
    state: 0,
    step: fn(c, total, message) => {{
      match (message) {{
        .Note(words, held) => Stepped {{
          state: total + words.length() + held.length(),
          answer: words.length(),
        }},
      }}
    }},
    onStop: .Some(fn(c, last) => io.println(c, "hook ran").ignore()),
  }}
}}

fn note<C: Allocator>(ctx: C, n: Int): Note {{
  let words = ["w".repeat(ctx, n), "v".repeat(ctx, n + 1)];
  .Note(words, map.empty().insert(ctx, n, words).insert(ctx, n + 1, ["u".repeat(ctx, n)]))
}}

fn sent(r: Result<Int, SendError>): Str {{
  match (r) {{
    .Ok(2) => "answered or stopped",
    .Ok(_n) => "answered wrongly",
    .Err(.Stopped) => "answered or stopped",
    .Err(.TimedOut) => "timed out",
    .Err(.WouldDeadlock) => "would deadlock",
  }}
}}

fn stopped(r: Result<(), Stopped>): Str {{
  match (r) {{
    .Ok(()) => "stopped",
    .Err(_e) => "stopped twice",
  }}
}}

export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = context {{
    Allocator: host.alloc,
    Stdout: host.stdout,
    Tasks: host.tasks,
  }};
  let noting = actor.start(ctx, noted());
  let items: [Item] = [{items}];
  let said = tasks.parallel(ctx, items, fn(c, i, item) => {{
    match (item) {{
      .Send(n) => sent(noting.sendMessage(c, note(c, n))),
      .Stop => stopped(noting.stop(c)),
    }}
  }});
  let _ = io.println(ctx, said.join(ctx, "\n")).ignore();
  let late = match (noting.sendMessage(ctx, note(ctx, 9))) {{
    .Err(.Stopped) => "late send stopped",
    _ => "late send not stopped",
  }};
  let _ = io.println(ctx, late).ignore();
  let again = stopped(noting.stop(ctx));
  let _ = io.println(ctx, again).ignore();
  .Ok(())
}}
"#,
        items = items.join(", ")
    )
}

/// What [`stop_among_sends`] prints, whatever order the items ran in.
fn stop_among_sends_prints(sends: usize, stop_at: usize) -> String {
    let mut lines = vec!["hook ran"];
    for i in 0..=sends {
        lines.push(if i == stop_at {
            "stopped"
        } else {
            "answered or stopped"
        });
    }
    lines.extend(["late send stopped", "stopped twice", ""]);
    lines.join("\n")
}

/// **A stop with nothing waiting**: it is the only item.
#[test]
fn a_stop_with_nothing_waiting_lets_go_of_nothing() {
    rows_or_skip!();
    agree(
        "actor stop with nothing waiting",
        &stop_among_sends(0, 0),
        &stop_among_sends_prints(0, 0),
    );
}

/// **A stop racing one send**, whose message holds a list and a map. On
/// JavaScript the message is always still waiting when the stop takes the
/// rest.
#[test]
fn a_stop_racing_one_send_lets_go_of_its_list_and_map() {
    rows_or_skip!();
    agree(
        "actor stop racing one send",
        &stop_among_sends(1, 1),
        &stop_among_sends_prints(1, 1),
    );
}

/// **A stop racing many sends**, before and after it, each holding a list
/// and a map.
#[test]
fn a_stop_racing_many_sends_lets_go_of_each_list_and_map() {
    rows_or_skip!();
    agree(
        "actor stop racing many sends",
        &stop_among_sends(12, 6),
        &stop_among_sends_prints(12, 6),
    );
}

/// **A stop racing more sends than a mailbox holds.** Some senders wait for
/// room, and the stop answers each of them once rather than leaving any
/// waiting.
#[test]
fn a_stop_racing_a_full_mailbox_answers_every_waiting_sender_once() {
    rows_or_skip!();
    agree(
        "actor stop racing a full mailbox",
        &stop_among_sends(80, 80),
        &stop_among_sends_prints(80, 80),
    );
}

/// **A step that sends to the actor running it, on every backend.**
///
/// Taking the state is non-blocking, so a send made from inside a step finds
/// the state already out and answers `.Err(.Stopped)` rather than waiting for
/// itself. The message is posted all the same, and the loop that was already
/// running steps it — once — before it puts the state back.
///
/// That is the one arm of `sendMessage` a single-driver program reaches where
/// the post succeeds and the drive does not, and it is the arm that hands a
/// reply slot back unanswered: the sender takes the slot it opened, finds
/// nothing in it, and the runtime bumps that slot's generation so the answer
/// the step writes afterwards lands nowhere rather than in whoever holds the
/// index by then. Both runtimes reuse slots behind a generation and the two
/// halves are separate code, so this row is what says they agree.
///
/// It is also the only way a program fills the mailbox: nothing drains while a
/// step holds the state, so sixty-four posts from inside one is the bound, and
/// all sixty-four are stepped when the step returns.
///
/// The message carries the function rather than the address because a step
/// cannot name its own address — a state or a message that held one would be a
/// type defined in terms of itself — and `fn(C) => Int` names no actor.
#[test]
fn a_step_that_sends_to_its_own_actor_is_refused_on_every_backend() {
    rows_or_skip!();
    agree(
        "actor reentrancy",
        r#"
from "core/actor" import * as actor;
from "core/actor" import { Actor, Address, SendError, Stepped };
from "platform/effect" import { Allocator, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;

enum Reentrant<C> {
  Reenter(fn(C) => Int),
  Tick,
  Say(Str),
  Get,
}

enum Reentered {
  Ticked,
  Said(Str),
  Reentered(Int),
  Count(Int),
}

fn reentrant<C: Allocator + Tasks>(): Actor<C, Int, Reentrant<C>, Reentered> {
  Actor {
    state: 0,
    step: fn(c, count, message) => {
      match (message) {
        .Reenter(f) => {
          let call = f;
          Stepped { state: count, answer: .Reentered(call(c)) }
        },
        .Tick => Stepped { state: count + 1, answer: .Ticked },
        .Say(word) => Stepped { state: count + 1, answer: .Said(word.concat(c, "!")) },
        .Get => Stepped { state: count, answer: .Count(count) },
      }
    },
  }
}

fn ticks<C: Allocator + Tasks>(
  ctx: C,
  address: Address<C, Int, Reentrant<C>, Reentered>,
  left: Int,
): Int {
  match (left <= 0) {
    true => 0,
    false => {
      let stepped = match (address.sendMessage(ctx, .Tick)) {
        .Ok(_answered) => 1,
        .Err(_gone) => 0,
      };
      stepped + ticks(ctx, address, left - 1)
    },
  }
}

/// Posts `left` messages that answer with a **block** rather than a number, and
/// counts how many were answered on the spot, which is none of them.
fn says<C: Allocator + Tasks>(
  ctx: C,
  address: Address<C, Int, Reentrant<C>, Reentered>,
  left: Int,
): Int {
  match (left <= 0) {
    true => 0,
    false => {
      let stepped = match (address.sendMessage(ctx, .Say("late"))) {
        .Ok(_answered) => 1,
        .Err(_gone) => 0,
      };
      stepped + says(ctx, address, left - 1)
    },
  }
}

fn number(answered: Result<Reentered, SendError>): Int {
  match (answered) {
    .Ok(.Reentered(n)) => n,
    .Ok(.Count(n)) => n,
    .Ok(.Ticked) => -2,
    .Ok(.Said(_word)) => -3,
    .Err(_gone) => -1,
  }
}

fn said(answered: Result<Reentered, SendError>): Str {
  match (answered) {
    .Ok(.Said(word)) => word,
    _otherwise => "?",
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context {
    Allocator: host.alloc,
    Stdout: host.stdout,
    Tasks: host.tasks,
  };

  // One send from inside a step: refused, and stepped anyway.
  let counted = actor.start(ctx, reentrant());
  let refused = counted.sendMessage(ctx, .Reenter(fn(c) => ticks(c, counted, 1)));
  let _ = io.println(ctx, "reentered ${number(refused)}").ignore();
  let _ = io.println(ctx, "counted ${number(counted.sendMessage(ctx, .Get))}").ignore();
  let _ = counted.stop(ctx).ignore();

  // Sixty-four of them: the mailbox at its bound, and every one of them is
  // stepped when the step that posted them returns.
  let filled = actor.start(ctx, reentrant());
  let fanned = filled.sendMessage(ctx, .Reenter(fn(c) => ticks(c, filled, 64)));
  let _ = io.println(ctx, "fanned ${number(fanned)}").ignore();
  let _ = io.println(ctx, "filled ${number(filled.sendMessage(ctx, .Get))}").ignore();
  let _ = filled.stop(ctx).ignore();

  // The same refusal, with an answer that is a **block**. Each of the eight
  // sends opens a reply slot and takes it back with nothing in it, and the loop
  // that runs afterwards writes a string this program built into a slot nobody
  // is holding. A slot that stayed open would keep that string for the life of
  // the process, which the exit audit reads as a leak; a slot given back
  // without its generation moving would hand the string to whoever holds the
  // index next, which the ordinary send below is what asks about — it opens an
  // index one of the eight was named by, and has to come back with its own
  // answer.
  let saying = actor.start(ctx, reentrant());
  let gaveUp = saying.sendMessage(ctx, .Reenter(fn(c) => says(c, saying, 8)));
  let _ = io.println(ctx, "gave up ${number(gaveUp)}").ignore();
  let _ = io.println(ctx, "heard ${number(saying.sendMessage(ctx, .Get))}").ignore();
  let _ = io.println(ctx, "mine ${said(saying.sendMessage(ctx, .Say("mine")))}").ignore();
  let _ = saying.stop(ctx).ignore();
  .Ok(())
}
"#,
        "reentered 0\ncounted 1\nfanned 0\nfilled 64\n\
         gave up 0\nheard 8\nmine mine!\n",
    );
}

/// **A step that stops the actor running it, on every backend.**
///
/// The stop can't wait for the state, because its caller holds it, so it
/// doesn't wait: it answers `.Ok(())` at once and closes the mailbox, and the
/// loop running the step calls `onStop` with the state that step leaves
/// behind, once the step is done. The same goes for a task that step started.
/// Every send and stop after that answers `.Err(.Stopped)`.
#[test]
fn a_step_that_stops_its_own_actor_stops_it_at_once_on_every_backend() {
    rows_or_skip!();
    agree(
        "actor stops itself",
        r#"
from "core/actor" import * as actor;
from "core/actor" import { Actor, SendError, Stepped, Stopped };
from "core/tasks" import * as tasks;
from "platform/effect" import { Allocator, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;

enum Order<C> {
  Run(fn(C) => ()),
  Tick,
}

fn ending<C: Allocator + Stdout + Tasks>(): Actor<C, Int, Order<C>, Int> {
  Actor {
    state: 0,
    step: fn(c, count, message) => {
      match (message) {
        .Run(f) => {
          let call = f;
          let _ = call(c);
          let _ = io.println(c, "step done").ignore();
          Stepped { state: count + 10, answer: count + 10 }
        },
        .Tick => Stepped { state: count + 1, answer: count + 1 },
      }
    },
    onStop: .Some(fn(c, last) => io.println(c, "hook ran with ${last}").ignore()),
  }
}

fn stopped(r: Result<(), Stopped>): Str {
  match (r) {
    .Ok(()) => "stopped",
    .Err(.Stopped) => "already stopped",
  }
}

/// The answer, or which `SendError` it was as a negative number.
fn sent(r: Result<Int, SendError>): Int {
  match (r) {
    .Ok(n) => n,
    .Err(.Stopped) => -1,
    .Err(.TimedOut) => -2,
    .Err(.WouldDeadlock) => -3,
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context {
    Allocator: host.alloc,
    Stdout: host.stdout,
    Tasks: host.tasks,
  };

  let direct = actor.start(ctx, ending());
  let _ = io.println(ctx, "tick: ${sent(direct.sendMessage(ctx, .Tick))}").ignore();
  let ran = direct.sendMessage(ctx, .Run(fn(c) => {
    let _ = io.println(c, "first stop: ${stopped(direct.stop(c))}").ignore();
    let _ = io.println(c, "second stop: ${stopped(direct.stop(c))}").ignore();
    let _ = io.println(c, "send inside: ${sent(direct.sendMessage(c, .Tick))}").ignore();
    ()
  }));
  let _ = io.println(ctx, "run: ${sent(ran)}").ignore();
  let _ = io.println(ctx, "late: ${sent(direct.sendMessage(ctx, .Tick))}").ignore();
  let _ = io.println(ctx, "stop after: ${stopped(direct.stop(ctx))}").ignore();

  let fanned = actor.start(ctx, ending());
  let started = fanned.sendMessage(ctx, .Run(fn(c) => {
    let said = tasks.parallel(c, [0], fn(c2, i, n) => stopped(fanned.stop(c2)));
    let _ = io.println(c, "fanned stop: ${said.join(c, ",")}").ignore();
    ()
  }));
  let _ = io.println(ctx, "run: ${sent(started)}").ignore();
  let _ = io.println(ctx, "late: ${sent(fanned.sendMessage(ctx, .Tick))}").ignore();
  .Ok(())
}
"#,
        "tick: 1\n\
         first stop: stopped\n\
         second stop: already stopped\n\
         send inside: -1\n\
         step done\n\
         hook ran with 11\n\
         run: 11\n\
         late: -1\n\
         stop after: already stopped\n\
         fanned stop: stopped\n\
         step done\n\
         hook ran with 10\n\
         run: 10\n\
         late: -1\n",
    );
}

/// **What a message, a state and an answer may carry, on every backend.**
///
/// The rows above drive the protocol with `Int` states and `Int` answers, which
/// is the one shape where nothing about the crossing is interesting. This one
/// carries the shapes that are: a block whose element occupies **no** bytes, a
/// list, text outside the basic plane, a struct two deep, and one actor's
/// address as another actor's state.
///
/// Each backend generates the release and the copy walk for the concrete `T`
/// itself, and the nine runtime entries are type-erased — the type argument
/// written at the call is the only thing that says what the block holds — so a
/// wrong walk on one pipeline is a wrong answer here rather than a difference
/// nobody sees. `agree` fails a row that leaks, which is the other half: four
/// blocks cross per send and every one of them is the runtime's between two
/// calls.
///
/// `cli/tests/conformance/lib/actor/test/payloads.buri` is the same claims as a
/// corpus, and its native run is the stencil backend alone.
#[test]
fn what_an_actors_messages_carry_agrees_on_every_backend() {
    rows_or_skip!();
    agree(
        "actor payloads",
        r#"
from "core/actor" import * as actor;
from "core/actor" import { Actor, Address, SendError, Stepped };
from "platform/effect" import { Allocator, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

// --- nothing at all ---------------------------------------------------------

enum Ping {
  Ping,
}

fn silent<C: Allocator + Stdout + Tasks>(): Actor<C, (), Ping, ()> {
  Actor {
    state: (),
    step: fn(c, held, message) => Stepped { state: (), answer: () },
    onStop: .Some(fn(c, last) => io.println(c, "quiet").ignore()),
  }
}

fn answered(r: Result<(), SendError>): Str {
  match (r) {
    .Ok(_ok) => "yes",
    .Err(_e) => "no",
  }
}

// --- a list, and text nobody can spell in ASCII ------------------------------

enum Bag {
  Fill([Int]),
  Push(Int),
  Drain,
}

enum Bagged {
  Kept(Int),
  Held([Int]),
}

fn bag<C: Allocator + Tasks>(): Actor<C, [Int], Bag, Bagged> {
  Actor {
    state: [],
    step: fn(c, held, message) => {
      match (message) {
        .Fill(next) => Stepped { state: next, answer: .Kept(next.length()) },
        .Push(n) => {
          let grown = held.push(c, n);
          Stepped { state: grown, answer: .Kept(grown.length()) }
        },
        .Drain => Stepped { state: [], answer: .Held(held) },
      }
    },
  }
}

fn drained(r: Result<Bagged, SendError>): Int {
  match (r) {
    .Ok(.Held(xs)) => xs.length(),
    .Ok(.Kept(n)) => n,
    .Err(_e) => -1,
  }
}

enum Say {
  Say(Str),
  Read,
}

enum Said {
  Scalars(Int),
  Text(Str),
}

fn scribe<C: Allocator + Tasks>(initial: Str): Actor<C, Str, Say, Said> {
  Actor {
    state: initial,
    step: fn(c, held, message) => {
      match (message) {
        .Say(next) => Stepped { state: next, answer: .Scalars(next.length()) },
        .Read => Stepped { state: held, answer: .Text(held) },
      }
    },
  }
}

fn told(r: Result<Said, SendError>): Str {
  match (r) {
    .Ok(.Text(s)) => s,
    .Ok(.Scalars(n)) => "read back a count",
    .Err(_e) => "gone",
  }
}

fn counted(r: Result<Said, SendError>): Int {
  match (r) {
    .Ok(.Scalars(n)) => n,
    .Ok(.Text(s)) => s.length(),
    .Err(_e) => -1,
  }
}

// --- a struct inside a struct ------------------------------------------------

struct Label {
  name: Str,
  tags: [Str],
}

struct Record {
  label: Label,
  counts: [Int],
  note: Option<Str>,
}

enum Filing {
  File(Record),
  Look,
}

enum Filed {
  Was(Record),
}

fn cabinet<C: Allocator + Tasks>(initial: Record): Actor<C, Record, Filing, Filed> {
  Actor {
    state: initial,
    step: fn(c, held, message) => {
      match (message) {
        .File(next) => Stepped { state: next, answer: .Was(held) },
        .Look => Stepped { state: held, answer: .Was(held) },
      }
    },
  }
}

fn record(name: Str, note: Option<Str>): Record {
  Record {
    label: Label { name: name, tags: ["one", "two"] },
    counts: [7, 8, 9],
    note: note,
  }
}

fn shown<C: Allocator>(ctx: C, r: Result<Filed, SendError>): Str {
  match (r) {
    .Ok(.Was(rec)) => {
      let note = match (rec.note) {
        .None => "-",
        .Some(text) => text,
      };
      str.format(
        ctx,
        "${rec.label.name}/${rec.label.tags.length()}/${rec.counts.length()}/${note}",
      )
    },
    .Err(_e) => "gone",
  }
}

// --- one actor's address as another actor's state ----------------------------

enum Tally {
  Increment,
  Get,
}

enum Tallied {
  Done,
  Count(Int),
}

fn tally<C: Allocator + Tasks>(): Actor<C, Int, Tally, Tallied> {
  Actor {
    state: 0,
    step: fn(c, count, message) => {
      match (message) {
        .Increment => Stepped { state: count + 1, answer: .Done },
        .Get => Stepped { state: count, answer: .Count(count) },
      }
    },
  }
}

enum Desk {
  Bump,
  Total,
}

enum Desked {
  Noted,
  Total(Int),
  Gone,
}

fn desk<C: Allocator + Tasks>(
  behind: Address<C, Int, Tally, Tallied>,
): Actor<C, Address<C, Int, Tally, Tallied>, Desk, Desked> {
  Actor {
    state: behind,
    step: fn(c, back, message) => {
      match (message) {
        .Bump => {
          match (back.sendMessage(c, .Increment)) {
            .Ok(_done) => Stepped { state: back, answer: .Noted },
            .Err(_gone) => Stepped { state: back, answer: .Gone },
          }
        },
        .Total => {
          match (back.sendMessage(c, .Get)) {
            .Ok(.Count(n)) => Stepped { state: back, answer: .Total(n) },
            .Ok(_other) => Stepped { state: back, answer: .Gone },
            .Err(_gone) => Stepped { state: back, answer: .Gone },
          }
        },
      }
    },
  }
}

fn front(r: Result<Desked, SendError>): Str {
  match (r) {
    .Ok(.Total(_n)) => "a total",
    .Ok(.Noted) => "noted",
    .Ok(.Gone) => "gone",
    .Err(_e) => "stopped",
  }
}

fn totalled(r: Result<Desked, SendError>): Int {
  match (r) {
    .Ok(.Total(n)) => n,
    .Ok(_other) => -1,
    .Err(_e) => -1,
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context {
    Allocator: host.alloc,
    Stdout: host.stdout,
    Tasks: host.tasks,
  };

  // A state and an answer that occupy no bytes at all, which is the only way a
  // program reaches `Carried`'s pad.
  let quiet = actor.start(ctx, silent());
  let _ = io.println(ctx, "unit ${answered(quiet.sendMessage(ctx, .Ping))}").ignore();
  let _ = quiet.stop(ctx).ignore();

  // A list in the message, in the state, and in the answer.
  let held = actor.start(ctx, bag());
  let _ = held.sendMessage(ctx, .Fill([1, 2, 3])).ignore();
  let _ = held.sendMessage(ctx, .Push(4)).ignore();
  let _ = io.println(ctx, "list ${drained(held.sendMessage(ctx, .Drain))}").ignore();
  let _ = io.println(ctx, "empty ${drained(held.sendMessage(ctx, .Drain))}").ignore();
  let _ = held.stop(ctx).ignore();

  // Text in four scripts, one of them outside the basic plane, and the empty
  // string at the other end of the range.
  let text = actor.start(ctx, scribe("mix日😀éd"));
  let _ = io.println(ctx, "text ${told(text.sendMessage(ctx, .Read))}").ignore();
  let wider = text.sendMessage(ctx, .Say("héllo wörld 🌍"));
  let _ = io.println(ctx, "wide ${counted(wider)}").ignore();
  let _ = io.println(ctx, "back ${told(text.sendMessage(ctx, .Read))}").ignore();
  let _ = io.println(ctx, "none ${counted(text.sendMessage(ctx, .Say("")))}").ignore();
  let _ = text.stop(ctx).ignore();

  // A struct two deep, with a list at each level and an `Option` beside them.
  let filed = actor.start(ctx, cabinet(record("first", .None)));
  let put = filed.sendMessage(ctx, .File(record("second", .Some("kept"))));
  let _ = io.println(ctx, "was ${shown(ctx, put)}").ignore();
  let _ = io.println(ctx, "now ${shown(ctx, filed.sendMessage(ctx, .Look))}").ignore();
  let _ = filed.stop(ctx).ignore();

  // An address is inert, so it is another actor's whole state. The last send
  // is made from inside a step, to an actor that has stopped.
  let counted = actor.start(ctx, tally());
  let clerk = actor.start(ctx, desk(counted));
  let _ = clerk.sendMessage(ctx, .Bump).ignore();
  let _ = clerk.sendMessage(ctx, .Bump).ignore();
  let _ = io.println(ctx, "desk ${totalled(clerk.sendMessage(ctx, .Total))}").ignore();
  let _ = counted.stop(ctx).ignore();
  let _ = io.println(ctx, "behind ${front(clerk.sendMessage(ctx, .Bump))}").ignore();
  let _ = clerk.stop(ctx).ignore();
  .Ok(())
}
"#,
        "unit yes\nquiet\nlist 4\nempty 0\ntext mix日😀éd\nwide 13\nback héllo wörld 🌍\n\
         none 0\nwas first/2/3/-\nnow second/2/3/kept\ndesk 2\nbehind gone\n",
    );
}

/// **An actor driven from inside a scope, on every backend** — the four values
/// `core/actor` hands the runtime are copies made outside every arena.
///
/// `cli/tests/conformance/lib/actor/test/scoped.buri` is this claim as a corpus
/// and is the fuller statement of it, but the corpus's native run is the stencil
/// backend alone. The claim is about *pages*: `core/alloc`'s `copyAcross` leaves
/// the thread's arena before it copies, and each backend generates the copy walk
/// for the concrete `T` itself (`stencil/glue.rs`'s `Helper::Walk`,
/// `llvm/emit.rs`'s `Job::Glue`), so one green pipeline says nothing about the
/// other. Before the copy existed this program read memory `munmap` had taken
/// back, and the native halves died on a signal while JavaScript — which has no
/// arena — printed the right answer.
///
/// The string that crosses is 70 000 bytes for a reason the corpus file's header
/// gives in full: a released arena block of exactly one standard block goes back
/// to a **pool** rather than to the kernel, so only a bigger one is unmapped
/// outright. The eight small scopes are the other half — they are what hands the
/// pooled pages out again.
#[test]
fn an_actor_driven_inside_a_scope_keeps_its_values_on_every_backend() {
    rows_or_skip!();
    agree(
        "actor in a scope",
        r#"
from "core/actor" import * as actor;
from "core/actor" import { Actor, Address, SendError, Stepped, Stopped };
from "core/alloc" import * as alloc;
from "core/alloc" import { Scoped };
from "platform/effect" import { Allocator, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;

enum Keep {
  Put(Str),
  Get,
}

enum Kept {
  Stored,
  Held(Str),
}

fn keeper<C: Allocator + Tasks>(initial: Str): Actor<C, Str, Keep, Kept> {
  Actor {
    state: initial,
    step: fn(c, held, message) => {
      match (message) {
        .Put(next) => Stepped { state: next, answer: .Stored },
        .Get => Stepped { state: held, answer: .Held(held) },
      }
    },
  }
}

/// A scope's own context and an address minted inside it, carried out together.
/// A lambda may not capture a context, so this pair is the only way a program
/// reaches an actor that was started inside a scope.
struct Escaped<C> {
  scope: Scoped<C>,
  address: Address<Scoped<C>, Str, Keep, Kept>,
}

/// Bigger than one arena block, so its mapping is unmapped rather than pooled.
fn big<C: Allocator>(ctx: C, unit: Str): Str {
  unit.repeat(ctx, 70000)
}

fn same(got: Result<Kept, SendError>, want: Str): Str {
  match (got) {
    .Err(_e) => "stopped",
    .Ok(.Stored) => "different",
    .Ok(.Held(s)) => {
      match (s == want) {
        true => "same",
        false => "different",
      }
    },
  }
}

fn ended(r: Result<(), Stopped>): Str {
  match (r) {
    .Ok(_ok) => "ok",
    .Err(_e) => "stopped",
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context {
    Allocator: host.alloc,
    Stdout: host.stdout,
    Tasks: host.tasks,
  };

  // Three crossings inside one scope: the state `start` moves in, the message
  // `sendMessage` posts, and the state `drive` puts back after the step ran.
  let out = alloc.scoped(ctx, fn(c) => {
    let address = actor.start(c, keeper(big(c, "s")));
    let _ = address.sendMessage(c, .Put(big(c, "m"))).ignore();
    let _ = address.sendMessage(c, .Get).ignore();
    Escaped { scope: c, address: address }
  });

  // Scopes that map and release pages of their own. Small ones first: those
  // are the ones that draw a pooled block.
  let churned = [1, 2, 3, 4, 5, 6, 7, 8].mapCtx(ctx, fn(k, n) => {
    alloc.scoped(k, fn(s) => "z".repeat(s, 40 + n).length())
  });
  let large = alloc.scoped(ctx, fn(s) => "y".repeat(s, 70000).length());
  let _ = io.println(ctx, "churned ${churned.length()} ${large}").ignore();

  let answered = out.address.sendMessage(out.scope, .Get);
  let want = big(ctx, "m");
  let _ = io.println(ctx, "state ${same(answered, want)}").ignore();
  let _ = io.println(ctx, "stop ${ended(out.address.stop(out.scope))}").ignore();
  .Ok(())
}
"#,
        "churned 8 70000\nstate same\nstop ok\n",
    );
}

/// **A large state survives many messages, on every backend** (buri-lang/buri#210).
///
/// With no scope live, `core/actor` hands the runtime the state a step leaves
/// behind without copying it, so the runtime and the answers share blocks with
/// it. This row holds that sharing to value semantics: a snapshot answered
/// before a hundred edits still reads the old values, and the exit audit
/// catches a block the sharing leaked or freed twice.
#[test]
fn a_large_state_survives_many_messages_on_every_backend() {
    rows_or_skip!();
    agree(
        "actor large state",
        r#"
from "core/actor" import * as actor;
from "core/actor" import { Actor, Address, SendError, Stepped };
from "platform/effect" import { Allocator, Stdout, Tasks };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/orderedmap" import * as orderedmap;
from "core/orderedmap" import { OrderedMap };
from "core/str" import * as str;

enum Poke {
  Keep,
  Touch(Int),
  Snapshot,
}

enum Poked {
  Kept,
  Touched,
  Whole(OrderedMap<Int, Str>),
}

fn holding<C: Allocator + Tasks>(initial: OrderedMap<Int, Str>): Actor<C, OrderedMap<Int, Str>, Poke, Poked> {
  Actor {
    state: initial,
    step: fn(c, state, message) => {
      match (message) {
        .Keep => Stepped { state, answer: .Kept },
        .Touch(k) => Stepped { state: state.insert(c, k, str.format(c, "t${k}")), answer: .Touched },
        .Snapshot => Stepped { state, answer: .Whole(state) },
      }
    },
  }
}

fn original<C: Allocator>(ctx: C, k: Int): Str {
  str.format(ctx, "${k}:${"x".repeat(ctx, 200)}")
}

fn filled<C: Allocator>(ctx: C, n: Int, at: Int, map: OrderedMap<Int, Str>): OrderedMap<Int, Str> {
  match (at >= n) {
    true => map,
    false => filled(ctx, n, at + 1, map.insert(ctx, at, original(ctx, at))),
  }
}

/// Sends `.Keep` `left` times, then `.Touch` for keys `0` up to `touches`.
fn sending<C: Allocator + Tasks>(
  ctx: C,
  a: Address<C, OrderedMap<Int, Str>, Poke, Poked>,
  left: Int,
  touches: Int,
  answered: Int,
): Int {
  match (left <= 0 && touches <= 0) {
    true => answered,
    false => {
      let message = match (left > 0) {
        true => Poke.Keep,
        false => Poke.Touch(touches - 1),
      };
      let got = match (a.sendMessage(ctx, message)) {
        .Ok(.Kept) => 1,
        .Ok(.Touched) => 1,
        _otherwise => 0,
      };
      sending(ctx, a, left - 1, match (left > 0) { true => touches, false => touches - 1 }, answered + got)
    },
  }
}

fn whole(got: Result<Poked, SendError>): OrderedMap<Int, Str> {
  match (got) {
    .Ok(.Whole(map)) => map,
    _otherwise => orderedmap.empty(),
  }
}

fn reads<C: Allocator>(ctx: C, map: OrderedMap<Int, Str>, k: Int): Str {
  match (map.get(k)) {
    .None => "missing",
    .Some(v) => match (v == original(ctx, k)) {
      true => "original",
      false => v,
    },
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context {
    Allocator: host.alloc,
    Stdout: host.stdout,
    Tasks: host.tasks,
  };
  let a = actor.start(ctx, holding(filled(ctx, 2000, 0, orderedmap.empty())));
  let kept = sending(ctx, a, 500, 0, 0);
  let before = whole(a.sendMessage(ctx, .Snapshot));
  let touched = sending(ctx, a, 0, 100, 0);
  let after = whole(a.sendMessage(ctx, .Snapshot));
  let _ = io.println(ctx, "answered ${kept} ${touched}").ignore();
  let _ = io.println(ctx, "before ${before.length()} ${reads(ctx, before, 5)} ${reads(ctx, before, 1500)}").ignore();
  let _ = io.println(ctx, "after ${after.length()} ${reads(ctx, after, 5)} ${reads(ctx, after, 1500)}").ignore();
  let _ = io.println(ctx, "stopped ${a.stop(ctx).isOk()}").ignore();
  .Ok(())
}
"#,
        "answered 500 100\nbefore 2000 original original\n\
         after 2000 t5 original\nstopped true\n",
    );
}

// -------------------------------------------------------------------
// Not rows: the memory-corruption family, one test per report
// -------------------------------------------------------------------
//
// Five reports against the stencil backend, every one of them a program that
// runs on JavaScript and aborts or answers wrongly natively, and every one of
// them about a value that holds or reaches heap contents. None is a table row:
// the table is about what the *language* says at a type, and nothing in it is
// about when a reference count goes down or which frame word a loop keeps its
// destination in. They are here for the reason the aggregate-projection test
// above is — the reference answer is the backend that cannot get a count
// wrong, so "the two disagree" is the sharpest statement of each defect.

/// A field projected off a **generic call's** result, let-bound, where the
/// field holds a list of an enum type. Issue #33.
///
/// `middle::inline` replaces `identity(outer())` with the callee's body, and a
/// body is a `Block` whose tail is the block's own binding. `middle::rc`
/// scanned a projection's base as a **borrow** whatever shape it was, so the
/// block released that binding on its way out — between the call and the field
/// read, with the field read then copying words out of a freed block.
/// `Scan::children` had promoted a compound child to `Mode::Own` for exactly
/// this reason since the shape was first met; a projection was the one
/// construct with a child that had not.
///
/// Three spellings, because the report's own bisection is that the `let` is
/// what decides: the inline projection was fine, an `[Int]` was fine, and the
/// let-bound `[Leaf]` aborted.
///
/// **The promotion is only half of an owned value, and the other half took a
/// second pass.** Owning the base means the projection increfs the field it
/// hands on and releases the base there, so what comes out is an owned
/// reference with **no name** — a temporary, and somebody has to drop it.
/// `rc::fresh` is the function that says which values those are, and it did
/// not count this one: it read a projection as a temporary only when the
/// *base* was a construction or a call, and a base the inliner turned into a
/// `Block` is neither. So `identity(outer()).inner` was increfed and never
/// released, and this row leaked exactly one block — the `[Leaf]` the middle
/// field of the chain holds — from the day the heap check was switched on
/// until `fresh` learned that a tail-shaped base makes a temporary too.
#[test]
fn a_projection_off_a_generic_calls_result_agrees() {
    rows_or_skip!();
    agree(
        "projection off a generic call",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

enum Leaf { One(Int), Two(Int) }
struct Inner { items: [Leaf] }
struct Plain { items: [Int] }
struct Outer { inner: Inner, plain: Plain }

fn outer(host: NativeHost): Outer {
  Outer {
    inner: Inner { items: [1, 2].map(host.alloc, fn(n) => Leaf.One(n)) },
    plain: Plain { items: [1, 2].map(host.alloc, fn(n) => n + 1) },
  }
}

fn identity<T>(value: T): T { value }

export fn main(host: NativeHost): Result<(), Str> {
  let a = identity(outer(host)).inner.items.length();
  let plain = identity(outer(host)).plain;
  let inner = identity(outer(host)).inner;
  let _ = io.println(host.stdout, "${a} ${plain.items.length()} ${inner.items.length()}").ignore();
  .Ok(())
}
"#,
        "2 2 2\n",
    );
}

/// A `match` arm's payload bindings, where the arm also reads a **sibling
/// field of the scrutinee's base**. Issue #39.
///
/// `match (s.outcome)` binds words copied out of `s`'s block, with no count of
/// their own; the arm then reads `s.manager`, which is `s`'s last use, so the
/// drop landed there — freeing the block the arm's `flush` still pointed into
/// and handing it straight back to the next allocation in the same expression.
/// It was a wrong answer rather than a crash: `flush` came back holding `id`'s
/// payload.
///
/// The fix is `Scan::children`'s deferral one construct over — the scrutinee's
/// root is held live across the arms and dropped after them — and the second
/// spelling here is the workaround the report found, which has to go on
/// answering the same thing.
#[test]
fn a_match_arms_bindings_survive_a_sibling_field_read() {
    rows_or_skip!();
    agree(
        "match arm bindings",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

struct Msg { body: Str }
enum Outcome {
  Attached { id: Str, status: Int, reply: Msg, flush: [Msg] },
  Refused { reply: Msg },
}
struct Manager { held: Int }
struct Step { manager: Manager, outcome: Outcome }

fn step(host: NativeHost): Step {
  Step {
    manager: Manager { held: 1 },
    outcome: .Attached {
      id: "se".repeat(host.alloc, 2),
      status: 0,
      reply: Msg { body: "re".repeat(host.alloc, 2) },
      flush: [Msg { body: "fl".repeat(host.alloc, 2) }],
    },
  }
}

fn sent(host: NativeHost, manager: Manager, messages: [Msg]): Str {
  let bodies = messages.map(host.alloc, fn(message) => message.body).join(host.alloc, ",");
  str.format(host.alloc, "${bodies}/${manager.held}")
}

fn insideArm(host: NativeHost): Str {
  let s = step(host);
  match (s.outcome) {
    .Attached { id, reply, flush, .. } => {
      sent(host, s.manager, [Msg { body: id }].concat(host.alloc, [reply].concat(host.alloc, flush)))
    },
    .Refused { reply } => sent(host, s.manager, [reply]),
  }
}

fn beforeMatch(host: NativeHost): Str {
  let s = step(host);
  let manager = s.manager;
  match (s.outcome) {
    .Attached { id, reply, flush, .. } => {
      sent(host, manager, [Msg { body: id }].concat(host.alloc, [reply].concat(host.alloc, flush)))
    },
    .Refused { reply } => sent(host, manager, [reply]),
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let _ = io.println(host.stdout, insideArm(host)).ignore();
  let _ = io.println(host.stdout, beforeMatch(host)).ignore();
  .Ok(())
}
"#,
        "sese,rere,flfl/1\nsese,rere,flfl/1\n",
    );
}

/// A mutually tail-recursive group whose members' parameters **do not agree
/// position by position**. Issue #29.
///
/// `tail_calls::merge_group` gave the merged function one slot per parameter
/// *position*, typed by the first member that had one there, on the reasoning
/// that "nothing reads a slot at another member's type". Two members that
/// disagree are what makes that false: `walkFrom(octets, Int, Walk)` and
/// `walkOne(octets, Int, U8, Walk)` put a `Walk` and a `U8` in one slot, so the
/// merged function compared a pointer against 255 and released it as two
/// different types. `shared_slots` allocates by type instead, and every
/// member's arguments are passed in slot order.
///
/// The second half of the same report is the `Loop`: a merged group's entries
/// own **disjoint prefixes** of the parameter list, so an entry must not
/// release a slot beyond its own arity — `lower::pad` hands it `undef`.
#[test]
fn mutual_tail_recursion_with_unlike_parameters_agrees() {
    rows_or_skip!();
    agree(
        "mutual tail recursion",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;

enum Fault { Incomplete, Corrupt }
struct Walk { seen: [Int], total: Int }

fn walk(host: NativeHost, octets: [U8], at: Int): Result<Int, Fault> {
  let walked = walkFrom(host, octets, at, Walk { seen: list.empty<Int>(), total: 0 })?;
  .Ok(walked.total + walked.seen.length())
}

fn walkFrom(host: NativeHost, octets: [U8], at: Int, state: Walk): Result<Walk, Fault> {
  match (octets[at]) {
    .None => .Ok(state),
    .Some(octet) => walkOne(host, octets, at, octet, state),
  }
}

fn walkOne(host: NativeHost, octets: [U8], at: Int, octet: U8, state: Walk): Result<Walk, Fault> {
  if (octet == 255) {
    .Err(.Corrupt)
  } else {
    walkFrom(host, octets, at + 1, Walk {
      seen: state.seen.push(host.alloc, octet.toI64()),
      total: state.total + octet.toI64(),
    })
  }
}

fn shown(host: NativeHost, answer: Result<Int, Fault>): Str {
  match (answer) {
    .Ok(n) => str.format(host.alloc, "${n}"),
    .Err(.Corrupt) => "corrupt",
    .Err(.Incomplete) => "incomplete",
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let _ = io.println(host.stdout, shown(host, walk(host, [1, 2, 3], 0))).ignore();
  let _ = io.println(host.stdout, shown(host, walk(host, [1, 255, 3], 0))).ignore();
  let _ = io.println(host.stdout, shown(host, walk(host, list.empty<U8>(), 0))).ignore();
  .Ok(())
}
"#,
        "9\ncorrupt\n0\n",
    );
}

/// An `Option` whose payload **holds an array**, read out through
/// `withDefault` and through a `match`. Issue #28.
///
/// The report was written against `??`, which the language has since dropped;
/// `x.withDefault(y)` is what replaced it and is what the shape is pinned at
/// here, beside the `match` the operator was defined as. The payload *holding*
/// an array rather than being one is the other half of the report — an
/// `Option<Wrapper>` where `Wrapper` holds a `[U8]` — because that is the case
/// where the count belongs to something the option does not name.
///
/// **This one passes on the compiler that had the defect**, and is here
/// anyway. The construct that aborted no longer exists to be tested, so what
/// is left of the report is the claim underneath it — an option's payload is
/// read out at every payload type, on every backend — and a shape nothing
/// pins is a shape the next rewrite of `withDefault` is free to break.
///
/// Keeping it is what caught a second defect. `wrapped` leaked one block per
/// `.Some` and it was never `withDefault`'s fault:
/// `held.withDefault(w).octets` is a projection off a call the inliner pasted
/// in, which is [`a_projection_off_a_generic_calls_result_agrees`] above, at a
/// different type and reached through the standard library rather than a
/// `let`. One change to `rc::fresh` moved both rows, and the `.None` line —
/// the same missing release, costing no block because an empty list is not
/// one — is still here to say the two backends agree about that too.
#[test]
fn an_option_whose_payload_holds_an_array_agrees() {
    rows_or_skip!();
    agree(
        "option holding an array",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;

struct Wrapper { octets: [U8] }

fn defaulted(held: Option<[U8]>): Int { held.withDefault(list.empty<U8>()).length() }

fn matched(held: Option<[U8]>): Int {
  match (held) { .None => 0, .Some(raw) => raw.length() }
}

fn wrapped(held: Option<Wrapper>): Int {
  held.withDefault(Wrapper { octets: list.empty<U8>() }).octets.length()
}

fn wrappedMatch(held: Option<Wrapper>): Int {
  match (held) { .None => 0, .Some(w) => w.octets.length() }
}

fn built(host: NativeHost): [U8] { [1, 2, 3].map(host.alloc, fn(n) => n.wrapToU8()) }

export fn main(host: NativeHost): Result<(), Str> {
  let a = defaulted(.Some(built(host)));
  let b = matched(.Some(built(host)));
  let c = wrapped(.Some(Wrapper { octets: built(host) }));
  let d = wrappedMatch(.Some(Wrapper { octets: built(host) }));
  let e = defaulted(.None);
  let f = wrapped(.None);
  let _ = io.println(host.stdout, "${a} ${b} ${c} ${d} ${e} ${f}").ignore();
  .Ok(())
}
"#,
        "3 3 3 3 0 0\n",
    );
}

/// `list.sortBy` over a list whose **element type holds an enum**. Issue #41.
///
/// The stencil backend open-codes the merge sort at the call site and keeps
/// its indices — including the destination block's pointer — in the frame's
/// scratch words. `lists.rs::LOOP_SCRATCH` said where those begin, as a
/// number, and the number was two words inside the run `rtcall.rs` reserves
/// for the emitter itself. The word that collided is the one
/// `emit::walk_field` writes an address into when a value's reference walk goes
/// **out of line**, which is what retaining an element whose type holds an
/// enum does — so the sort lost its destination between reading an element and
/// storing it, and answered the block `elemalloc` had just handed it: zeros.
///
/// That is why the reported symptoms were a scan answering empty strings and
/// then `no arm of this match applied`: a zeroed block read at an enum type
/// has a tag nothing wrote. `LOOP_SCRATCH` is derived from
/// `rtcall::RESERVED_WORDS` now, so the two cannot drift apart again.
///
/// Sorted at three lengths, because the merge's passes alternate between the
/// result block and a scratch one: one element takes no pass at all, three
/// take an odd number of them and four an even.
#[test]
fn sorting_a_list_whose_element_holds_an_enum_agrees() {
    rows_or_skip!();
    agree(
        "sortBy over a counted element",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;

struct Body { text: Str }
enum Held { Text(Body), Number(Int) }
struct Cell { held: Held }
struct Row { name: Str, cell: Cell, rank: Int }

fn rows(host: NativeHost, count: Int): [Row] {
  list.range(host.alloc, 0, count).map(host.alloc, fn(n) => Row {
    name: "r".repeat(host.alloc, n + 1),
    cell: Cell { held: Held.Text(Body { text: "v".repeat(host.alloc, n + 1) }) },
    rank: count - n,
  })
}

fn label(host: NativeHost, row: Row): Str {
  let inner = match (row.cell.held) {
    .Text(body) => body.text,
    .Number(n) => str.format(host.alloc, "${n}"),
  };
  str.format(host.alloc, "${row.name}=${inner}:${row.rank}")
}

fn shown(host: NativeHost, xs: [Row]): Str { xs.map(host.alloc, fn(row) => label(host, row)).join(host.alloc, " ") }

fn byRank(host: NativeHost, xs: [Row]): [Row] { xs.sortBy(host.alloc, fn(a, b) => a.rank.compare(b.rank)) }

export fn main(host: NativeHost): Result<(), Str> {
  let _ = io.println(host.stdout, shown(host, byRank(host, rows(host, 1)))).ignore();
  let _ = io.println(host.stdout, shown(host, byRank(host, rows(host, 3)))).ignore();
  let _ = io.println(host.stdout, shown(host, byRank(host, rows(host, 4)))).ignore();
  let _ = io.println(host.stdout, shown(host, rows(host, 3))).ignore();
  .Ok(())
}
"#,
        "r=v:1\nrrr=vvv:1 rr=vv:2 r=v:3\nrrrr=vvvv:1 rrr=vvv:2 rr=vv:3 r=v:4\nr=v:3 rr=vv:2 rrr=vvv:1\n",
    );
}

/// The key of element `i` of `n` in each input shape [`sorting_agrees_on_every_input_shape`]
/// sorts: ascending, descending, all equal, both directions with ties, a
/// sawtooth, an organ pipe, scattered ties, a sorted list with one more element
/// on the end, and two ascending runs.
fn sort_key(shape: i64, n: i64, i: i64) -> i64 {
    match shape {
        0 => i,
        1 => n - i,
        2 => 0,
        3 => (n - i) / 3,
        4 => i / 3,
        5 => i % 5,
        6 => {
            if i < n / 2 {
                i
            } else {
                n - i
            }
        }
        7 => (i * 7919) % 13,
        8 => {
            if i == n - 1 {
                0
            } else {
                i
            }
        }
        _ => i % (n / 2 + 1),
    }
}

/// **`sortBy` is stable on every input shape, and every backend gives back
/// what it sorted.** Each shape is sorted up and down by an `Int` key, the
/// second through a function value, and its `Str` tags and `Int` keys are
/// sorted on their own. Each line prints a positional digest of each answer,
/// which Rust's stable sort works out here. Lengths straddle the short runs
/// a sort may treat on their own, and every element holds a `Str`, so the heap
/// check sees a lost or doubled count.
#[test]
fn sorting_agrees_on_every_input_shape() {
    rows_or_skip!();
    let lens: [i64; 19] = [
        0, 1, 2, 3, 5, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 100, 257,
    ];
    let digest = |xs: &mut dyn Iterator<Item = i64>| {
        xs.fold(0i64, |acc, x| (acc * 1_000_003 + x + 1) % 1_000_000_007)
    };
    let mut expected = String::new();
    for shape in 0..10 {
        for n in lens {
            let items: Vec<(i64, i64)> = (0..n).map(|i| (sort_key(shape, n, i), i)).collect();
            let width = |at: i64| at.to_string().len() as i64;
            let mut up = items.clone();
            up.sort_by_key(|&(k, _)| k);
            let mut down = items.clone();
            down.sort_by_key(|&(k, _)| std::cmp::Reverse(k));
            let mut tags: Vec<String> = (0..n).map(|i| i.to_string()).collect();
            tags.sort();
            let mut keys: Vec<i64> = items.iter().map(|&(k, _)| k).collect();
            keys.sort();
            expected += &format!(
                "s{shape} n{n}: {} {} {} {}\n",
                digest(&mut up.iter().map(|&(_, at)| at + width(at))),
                digest(&mut down.iter().map(|&(_, at)| at + width(at))),
                digest(&mut tags.iter().map(|t| t.parse::<i64>().unwrap())),
                digest(&mut keys.into_iter()),
            );
        }
    }
    let lens = lens.map(|n| n.to_string()).join(", ");
    agree(
        "sortBy on every input shape",
        &r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "platform/effect" import { Allocator };

struct Item { key: Int, at: Int, tag: Str }

fn keyOf(shape: Int, n: Int, i: Int): Int {
  match (shape) {
    0 => i,
    1 => n - i,
    2 => 0,
    3 => (n - i) / 3,
    4 => i / 3,
    5 => i % 5,
    6 => if (i < n / 2) { i } else { n - i },
    7 => (i * 7919) % 13,
    8 => if (i == n - 1) { 0 } else { i },
    _ => i % (n / 2 + 1),
  }
}

fn mix(acc: Int, x: Int): Int { (acc * 1000003 + x + 1) % 1000000007 }

fn items(xs: [Item]): Int { xs.fold(fn(acc, it) => mix(acc, it.at + it.tag.length()), 0) }

fn strs(xs: [Str]): Int { xs.fold(fn(acc, s) => mix(acc, s.toInt().withDefault(-1)), 0) }

fn ints(xs: [Int]): Int { xs.fold(fn(acc, k) => mix(acc, k), 0) }

fn through<C: Allocator>(ctx: C, xs: [Item], order: fn(Item, Item) => Order): [Item] { xs.sortBy(ctx, order) }

fn line(host: NativeHost, shape: Int, n: Int): Str {
  let a = host.alloc;
  let xs = list.range(a, 0, n).mapCtx(a, fn(c, i) => Item { key: keyOf(shape, n, i), at: i, tag: str.fromInt(c, i) });
  let up = xs.sortBy(a, fn(p, q) => p.key.compare(q.key));
  let down = through(a, xs, fn(p, q) => q.key.compare(p.key));
  let tags = xs.map(a, fn(it) => it.tag).sort(a);
  let keys = xs.map(a, fn(it) => it.key).sort(a);
  str.format(a, "s${shape} n${n}: ${items(up)} ${items(down)} ${strs(tags)} ${ints(keys)}")
}

fn run(host: NativeHost, k: Int, lens: [Int]): Int {
  let count = lens.length();
  if (k < 10 * count) {
    let _ = io.println(host.stdout, line(host, k / count, lens.get(k % count).withDefault(0))).ignore();
    run(host, k + 1, lens)
  } else {
    k
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let _ = run(host, 0, [LENS]);
  .Ok(())
}
"#
        .replace("LENS", &lens),
        &expected,
    );
}

/// **A WebSocket client refuses a scheme it cannot speak, the same way on every
/// backend.**
///
/// The claim is about a `ServeError` **crossing**, and it is a different
/// crossing on each side. Natively the struct comes back through an
/// out-pointer of its own (`cli/runtime/lib.rs` §2.1's second shape) and each
/// backend decides where the `Str` sits inside it; on JavaScript it is an array
/// the runtime built. So one green pipeline says nothing at all about the
/// other, which is what this file is for.
///
/// A refusal rather than a socket, because a row here compiles and runs one
/// program under three pipelines with no network anywhere near it. A URL whose
/// scheme is not `ws://` or `wss://` is the one answer every implementation of
/// this effect can give without dialling anything, and it is the answer
/// `core/net/websocket` documents.
///
/// **The cause and the sentence, and deliberately not `detail`.** `errorText`
/// is a constant per variant, so it is the same string everywhere; `detail` is
/// the platform's own words about what it was handed, and the native client and
/// the browser's `WebSocket` are not obliged to phrase that alike. Asserting it
/// would be asserting that two platforms wrote the same sentence.
///
/// The two silent lines are half the row: neither hook prints, because a socket
/// that never opened runs none of them.
#[test]
fn a_websocket_client_refuses_a_scheme_it_cannot_speak_on_every_backend() {
    rows_or_skip!();
    agree(
        "websocket client refusal",
        r#"
from "platform/effect" import {
  Allocator, ServeError, ServeFailure, Sockets, Stdout, WebSocketClient,
};
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/net/server" import { CloseReason };
from "core/net/websocket" import * as websocket;
from "core/net/websocket" import { Client };

/// Hooks that would announce themselves if they ran. None of them does.
fn dialling<C: Sockets + Stdout + WebSocketClient>(url: Str): Client<C, Int> {
  Client {
    url: url,
    onOpen: fn(c, _socket, _response) => {
      let _said = io.println(c, "opened").ignore();
      0
    },
    onMessage: fn(_c, _socket, seen, _message) => seen + 1,
    onClose: fn(c, _socket, seen, _reason) => {
      let _said = io.println(c, "closed").ignore();
      seen
    },
  }
}

fn sentence(r: Result<(CloseReason, Int), ServeError>): Str {
  match (r) {
    .Ok(_ended) => "a socket opened",
    .Err(e) => websocket.errorText(e),
  }
}

fn cause(r: Result<(CloseReason, Int), ServeError>): ServeFailure {
  match (r) {
    .Ok(_ended) => .Closed,
    .Err(e) => e.cause,
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context {
    Allocator: host.alloc,
    Sockets: host.sockets,
    Stdout: host.stdout,
    WebSocketClient: host.websocketClient,
  };
  let dialled = websocket.connect(ctx, dialling("http://example.test/socket"));
  let _ = io.println(ctx, "cause ${cause(dialled)}").ignore();
  let _ = io.println(ctx, "text ${sentence(dialled)}").ignore();
  .Ok(())
}
"#,
        "cause .Unsupported\ntext the protocol is not supported by this toolchain\n",
    );
}

/// **A closure does not spend what it captures, and four ordinary reads are
/// not second references — on every backend.**
///
/// Both halves of `middle::rc::sharing`, in one program, and the row is written
/// as a differential because the backend that had the bugs is the reference
/// one. A capture read as a last use let `xs.slice(c, 0, i)` truncate the
/// captured list **in place** on the first call, so a mapping that answers
/// `0, 1, 2` answered `0, 0, 0`; the natives never had it, because
/// `middle::closures` lifts a body into a function that reads a capture out of
/// an environment. The four reads below are the same shape the other way up —
/// each one used to be counted as a second reference, each one now is not, and
/// a rule that reaches one step too far writes through a list somebody still
/// holds. That is a wrong answer rather than a slow program, and it is a wrong
/// answer on JavaScript only.
///
/// `conformance/lib/memory/test/captures.buri` and `data/test/lists.buri`'s
/// "what is not a second reference" section are the same claims as a corpus,
/// and the corpus's native run is the stencil backend alone. This is where the
/// optimizing one answers.
///
/// Every list is grown by the program: a literal lives in the artifact's
/// constant pool and can never be the unique owner an in-place write is
/// looking for.
#[test]
fn a_closure_does_not_spend_what_it_captures_on_every_backend() {
    rows_or_skip!();
    agree(
        "sharing rules",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;

struct Out { pieces: [Int], at: Int }
struct Swapped { at: Int, pieces: [Int] }
struct Held<C> { run: fn(C, Int) => Int }

fn grown(host: NativeHost, n: Int): [Int] {
  list.range(host.alloc, 0, n).foldCtx(host.alloc, fn(c, acc: [Int], i) => acc.push(c, i), list.empty())
}

/// One piece written: a push into a list beside a read of an `Int` out of the
/// same record.
fn wrote(host: NativeHost, out: Out, x: Int): Out {
  Out { ..out, pieces: out.pieces.push(host.alloc, x), at: out.at + 1 }
}

/// The same two fields, declared the other way round. Moving them past each
/// other used to decide whether the push copied.
fn wroteSwapped(host: NativeHost, out: Swapped, x: Int): Swapped {
  Swapped { ..out, at: out.at + 1, pieces: out.pieces.push(host.alloc, x) }
}

/// A walk whose **tail is a projection of a counted value**: the accumulator is
/// a `(Out, Bool)` and what comes back is its first element.
fn writing(host: NativeHost, i: Int, n: Int, acc: (Out, Bool)): Out {
  if (i >= n) { acc.0 } else { writing(host, i + 1, n, (wrote(host, acc.0, i), true)) }
}

fn shown(host: NativeHost, xs: [Int]): Str { str.format(host.alloc, "${xs.length()}:${xs.sum()}") }

export fn main(host: NativeHost): Result<(), Str> {
  // One closure, called four times, over a list the program grew.
  let xs = grown(host, 3);
  let sliced = list.range(host.alloc, 0, 4).mapCtx(host.alloc, fn(c, i) => xs.slice(c, 0, i).length());
  let kept = Held { run: fn(c, i) => xs.drop(c, i).length() };
  let call = kept.run;
  let _ = io.println(host.stdout, "captured ${shown(host, sliced)} ${call(host.alloc, 1)} ${shown(host, xs)}").ignore();

  // A push beside an uncounted field of the same record, both ways round.
  let base = wrote(host, Out { pieces: list.empty<Int>(), at: 0 }, 1);
  let one = wrote(host, base, 2);
  let two = wrote(host, base, 3);
  let other = wroteSwapped(host, Swapped { at: 0, pieces: list.empty<Int>() }, 1);
  let after = wroteSwapped(host, other, 2);
  let _ = io.println(
    host.stdout,
    "beside ${shown(host, one.pieces)} ${shown(host, two.pieces)} ${shown(host, base.pieces)} ${shown(host, after.pieces)} ${shown(host, other.pieces)}",
  ).ignore();

  // A counted tail projection, a projection out of a nameless temporary, and a
  // fold seed two folds are handed.
  let walked = writing(host, 0, 4, (Out { pieces: list.empty<Int>(), at: 0 }, false));
  let nameless = list
    .range(host.alloc, 0, 3)
    .foldCtx(host.alloc, fn(c, acc: (Out, Bool), i) => (wrote(host, acc.0, i), true), (Out { pieces: list.empty<Int>(), at: 0 }, false))
    .0;
  let seed = grown(host, 1);
  let left = list.range(host.alloc, 0, 2).foldCtx(host.alloc, fn(c, acc: [Int], i) => acc.push(c, i), seed);
  let right = list.range(host.alloc, 0, 3).foldCtx(host.alloc, fn(c, acc: [Int], i) => acc.push(c, i), seed);
  let _ = io.println(
    host.stdout,
    "tails ${shown(host, walked.pieces)} ${walked.at} ${shown(host, nameless.pieces)} ${shown(host, left)} ${shown(host, right)} ${shown(host, seed)}",
  ).ignore();
  .Ok(())
}
"#,
        "captured 4:6 2 3:3\nbeside 2:3 2:4 1:1 2:3 1:1\ntails 4:6 4 3:3 3:1 4:3 1:0\n",
    );
}

/// **A `let` gives back every position its pattern skips, on every backend.**
///
/// `middle::rc` releases a value through a *name*, and a destructuring `let`
/// used to leave the positions its pattern skipped with neither: `let (q, _) =
/// nextToken(ctx, p)` gave element 0 to `q` and element 1 to nobody. Thirteen
/// blocks of `proto_schema/refusals.buri` leaked for it.
///
/// Nothing about the *answers* moves either way, which is why this row is worth
/// having beyond `conformance/lib/memory/test/discards.buri`: what it adds is
/// the exit audit under a second native backend. Every row here runs under
/// `BURI_RT_HEAP_CHECK` (`agree`), so a skipped position nobody freed fails
/// here as a leak and an over-release fails as a use-after-free — and this is
/// the only place the optimizing backend is asked.
///
/// The four shapes are the whole surface: a `_` at depth, a field a `..` stands
/// for, a name nobody reads, and a `match` arm's payload — which goes back with
/// its scrutinee instead, and must not be named twice for it.
#[test]
fn a_let_gives_back_every_position_its_pattern_skips_on_every_backend() {
    rows_or_skip!();
    agree(
        "skipped pattern positions",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;

struct Nest { tag: Int, both: (Str, [Int]) }
enum Deep { Only(Nest) }
struct Pair { kept: Int, dropped: Str }

/// Grown rather than interned: a constant is in no block anybody gives back.
fn grown(host: NativeHost, word: Str): Str { word.concat(host.alloc, "!") }

fn deep(host: NativeHost, word: Str): Deep {
  .Only(Nest { tag: 1, both: (grown(host, word), list.range(host.alloc, 0, 2)) })
}

/// One round of every shape that skips a counted position.
fn skipping(host: NativeHost, i: Int, n: Int, acc: Int): Int {
  if (i >= n) {
    acc
  } else {
    // Three levels down, under two positions that do bind.
    let .Only(Nest { tag, both: (_, _) }) = deep(host, "token");
    // A struct field written as `_`.
    let Pair { kept, dropped: _ } = Pair { kept: 2, dropped: grown(host, "word") };
    // A struct field the pattern never wrote down at all.
    let Nest { tag: shallow, .. } = Nest { tag: 4, both: (grown(host, "rest"), list.range(host.alloc, 0, 3)) };
    // A name nobody reads, which is the other half of the rule.
    let (at, _unread) = (8, grown(host, "named"));
    skipping(host, i + 1, n, acc + tag + kept + shallow + at)
  }
}

/// A `match` arm's unbound payload, which goes back with the scrutinee.
fn arm(host: NativeHost, word: Str): Int {
  match (deep(host, word)) {
    .Only(Nest { tag, both: (_, _) }) => tag,
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let _ = io.println(host.stdout, "skipped ${skipping(host, 0, 8, 0)}").ignore();
  let _ = io.println(host.stdout, "arm ${arm(host, "held")}").ignore();
  // And not twice: the destructuring is not the last read of `whole`.
  let whole = deep(host, "kept");
  let .Only(Nest { tag, both: (_, rest) }) = whole;
  let again = match (whole) {
    .Only(nest) => nest.tag,
  };
  let _ = io.println(host.stdout, "twice ${tag} ${rest.length()} ${again}").ignore();
  .Ok(())
}
"#,
        "skipped 120\narm 1\ntwice 1 2 1\n",
    );
}

/// **A recursive type round-trips on every backend** — a boxed field and a
/// boxed variant payload, built, read back and released.
///
/// `middle::layout` puts a *pointer* where a field that would make its owner
/// recursive would be, so the field's slots are one pointer and the value
/// stored into it has its own. The optimizing backend
/// used to assemble a two-slot register out of that one pointer, which its own
/// IR verifier caught the first time a program built one —
/// `native::llvm::a_boxed_field_round_trips` is the smallest case, and this is
/// the same shape with the two things that make it a *memory* claim rather than
/// a layout one: counted leaves inside the box, and enough of them to be worth
/// counting.
///
/// Four shapes, because a box is reached four ways: a variant payload that is a
/// struct with a boxed field, a struct with **two** boxed fields, an `Option` of
/// a recursive type — the niche and the box in one value — and a tuple carrying
/// one that is read twice. Every one carries a `Str` or a `[Int]` under the
/// box, so a box the backend built and never released fails here as a leak
/// rather than in whatever program happens to build one next.
#[test]
fn a_recursive_type_round_trips_on_every_backend() {
    rows_or_skip!();
    agree(
        "boxed fields and payloads",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;

enum Chain { End, Link(Cell) }
struct Cell { next: Chain, value: Int, label: Str }

enum Tree { Tip, Branch(Fork) }
struct Fork { left: Tree, right: Tree, mark: [Int] }

fn total(c: Chain): Int {
  match (c) {
    .End => 0,
    .Link(cell) => cell.value + total(cell.next),
  }
}

fn labels(host: NativeHost, c: Chain, acc: Str): Str {
  match (c) {
    .End => acc,
    .Link(cell) => labels(host, cell.next, acc.concat(host.alloc, cell.label)),
  }
}

fn built(host: NativeHost, i: Int, n: Int, acc: Chain): Chain {
  if (i >= n) {
    acc
  } else {
    built(host, i + 1, n, .Link(Cell { next: acc, value: i, label: str.fromInt(host.alloc, i) }))
  }
}

fn size(t: Tree): Int {
  match (t) {
    .Tip => 0,
    .Branch(f) => 1 + size(f.left) + size(f.right) + f.mark.length(),
  }
}

fn tree(host: NativeHost, depth: Int): Tree {
  if (depth <= 0) {
    .Tip
  } else {
    .Branch(Fork { left: tree(host, depth - 1), right: tree(host, depth - 1), mark: list.range(host.alloc, 0, depth) })
  }
}

fn held(o: Option<Chain>): Int {
  match (o) {
    .Some(c) => total(c),
    .None => -1,
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let chain = built(host, 0, 8, .End);
  let written = labels(host, chain, "");
  let _ = io.println(host.stdout, "chain ${total(chain)} ${written}").ignore();
  let _ = io.println(host.stdout, "tree ${size(tree(host, 3))}").ignore();
  let _ = io.println(host.stdout, "held ${held(.Some(built(host, 0, 4, .End)))} ${held(.None)}").ignore();
  let pair = (built(host, 0, 3, .End), 5);
  let _ = io.println(host.stdout, "pair ${total(pair.0)} ${total(pair.0)} ${pair.1}").ignore();
  .Ok(())
}
"#,
        "chain 28 76543210\ntree 18\nheld 6 -1\npair 3 3 5\n",
    );
}

/// **Zigzag is the 64-bit encoding on every backend, at every magnitude** (#257).
///
/// `core/bytes` used to compute it with `*` and `/`, so past 2^62 native wrapped
/// where JavaScript's `BigInt` grew, and `unzigzag` halved a negative pattern
/// arithmetically. The extremes are where a `sint64` decoder reads wrong.
#[test]
fn zigzag_is_the_64_bit_encoding_on_every_backend() {
    rows_or_skip!();
    agree(
        "zigzag at 64 bits",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/bytes" import * as bytes;

fn line(host: NativeHost, n: Int): () {
  let z = bytes.zigzag(n);
  io.println(host.stdout, "${n} ${z} ${bytes.unzigzag(z)}").ignore()
}

export fn main(host: NativeHost): Result<(), Str> {
  let min = -9223372036854775807 - 1;
  let _ = line(host, 0);
  let _ = line(host, 1);
  let _ = line(host, -1);
  let _ = line(host, 4611686018427387903);
  let _ = line(host, -4611686018427387903);
  let _ = line(host, 4611686018427387904);
  let _ = line(host, -4611686018427387904);
  let _ = line(host, 9223372036854775807);
  let _ = line(host, min);
  let _ = io.println(host.stdout, "${bytes.unzigzag(min)} ${bytes.unzigzag(-1)}").ignore();
  .Ok(())
}
"#,
        "0 0 0\n\
         1 2 1\n\
         -1 1 -1\n\
         4611686018427387903 9223372036854775806 4611686018427387903\n\
         -4611686018427387903 9223372036854775805 -4611686018427387903\n\
         4611686018427387904 -9223372036854775808 4611686018427387904\n\
         -4611686018427387904 9223372036854775807 -4611686018427387904\n\
         9223372036854775807 -2 9223372036854775807\n\
         -9223372036854775808 -1 -9223372036854775808\n\
         4611686018427387904 -9223372036854775808\n",
    );
}

/// **A derived `Show` calls a field type's hand-written `Show`** (#258).
///
/// It used to print the field structurally, so a type that hides its value
/// printed it in full the moment it sat inside a derived one. The field is
/// reached every way a derive reaches one: a struct field, a tuple, a variant
/// payload, an `Option`, a list and a recursive type.
#[test]
fn a_derived_show_calls_a_hand_written_one_on_every_backend() {
    rows_or_skip!();
    agree(
        "derived show over a hand-written one",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "platform/effect" import { Allocator };

struct Secret { value: Str }
impl Show for Secret {
  fn show<C: Allocator>(self, ctx: C): Str { "***" }
}

struct Login { user: Str, secret: Secret, pair: (Int, Secret) }
derive Show for Login;

enum Held { Nothing, One(Secret), Many { all: [Secret], spare: Option<Secret> } }
derive Show for Held;

enum Chain { End, Link(Secret, Chain) }
derive Show for Chain;

export fn main(host: NativeHost): Result<(), Str> {
  let s = Secret { value: "hunter2".concat(host.alloc, "!") };
  let login = Login { user: "ann", secret: s, pair: (1, s) };
  let _ = io.println(host.stdout, login.show(host.alloc)).ignore();
  let _ = io.println(host.stdout, Held.Nothing.show(host.alloc)).ignore();
  let _ = io.println(host.stdout, Held.One(s).show(host.alloc)).ignore();
  let many = Held.Many { all: [s, Secret { value: "b" }], spare: .Some(s) };
  let _ = io.println(host.stdout, many.show(host.alloc)).ignore();
  let none: Option<Secret> = .None;
  let _ = io.println(host.stdout, Held.Many { all: [], spare: none }.show(host.alloc)).ignore();
  let _ = io.println(host.stdout, Chain.Link(s, .Link(s, .End)).show(host.alloc)).ignore();
  .Ok(())
}
"#,
        "Login { user: \"ann\", secret: ***, pair: (1, ***) }\n\
         .Nothing\n\
         .One(***)\n\
         .Many { all: [***, ***], spare: .Some(***) }\n\
         .Many { all: [], spare: .None }\n\
         .Link(***, .Link(***, .End))\n",
    );
}

/// **A derived `Equal`, `Ordered` and `Hash` call a field type's hand-written
/// ones** (#258), so a field that compares by part of its value keeps doing so
/// inside a derived type.
///
/// `Tag` compares, orders and hashes by `label` alone, and orders it backwards.
#[test]
fn derived_equal_ordered_and_hash_call_hand_written_ones_on_every_backend() {
    rows_or_skip!();
    agree(
        "derived comparisons over hand-written ones",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

struct Tag { label: Str, noise: Int }
impl Equal for Tag {
  fn equal(self, other: Tag): Bool { self.label == other.label }
}
impl Ordered for Tag {
  fn compare(self, other: Tag): Order { other.label.compare(self.label) }
}
impl Hash for Tag {
  fn hash(self): U64 { self.label.hash() }
}

struct Item { tag: Tag, count: Int }
derive Equal, Ordered, Hash for Item;

enum Slot { Empty, Full(Tag) }
derive Equal, Ordered, Hash for Slot;

struct Bag { tags: [Tag] }
derive Equal, Ordered, Hash for Bag;

export fn main(host: NativeHost): Result<(), Str> {
  let a1 = Tag { label: "a", noise: 1 };
  let a9 = Tag { label: "a", noise: 9 };
  let b = Tag { label: "b", noise: 1 };
  let x = Item { tag: a1, count: 2 };
  let y = Item { tag: a9, count: 2 };
  let z = Item { tag: b, count: 2 };
  let _ = io.println(host.stdout, "equal ${x == y} ${x == z} ${x == Item { tag: a1, count: 3 }}").ignore();
  let _ = io.println(host.stdout, "order ${x < z} ${z < x} ${x < Item { tag: a9, count: 3 }}").ignore();
  let _ = io.println(host.stdout, "hash ${x.hash() == y.hash()}").ignore();
  let _ = io.println(host.stdout, "slot ${Slot.Full(a1) == Slot.Full(a9)} ${Slot.Full(a1) == Slot.Full(b)}").ignore();
  let _ = io.println(host.stdout, "slot order ${Slot.Empty < Slot.Full(a1)} ${Slot.Full(a1) < Slot.Full(b)} ${Slot.Full(b) < Slot.Full(a1)}").ignore();
  let _ = io.println(host.stdout, "slot hash ${Slot.Full(a1).hash() == Slot.Full(a9).hash()}").ignore();
  let _ = io.println(host.stdout, "list ${Bag { tags: [a1, b] } == Bag { tags: [a9, b] }} ${Bag { tags: [b] } < Bag { tags: [a1] }} ${Bag { tags: [a1, b] }.hash() == Bag { tags: [a9, b] }.hash()}").ignore();
  .Ok(())
}
"#,
        "equal true false false\n\
         order false true true\n\
         hash true\n\
         slot true false\n\
         slot order true false true\n\
         slot hash true\n\
         list true true true\n",
    );
}

/// **A struct of 64 `Str`s is shared, copied and dropped the same way on
/// every backend, and gives every block back** (buri-lang/buri#255).
///
/// It is 1536 bytes, so the debug backend's retain, release and copy glue
/// read its fields through its address rather than out of a copy. The shapes
/// around it reach that glue every way a field can be found: a list of them,
/// a struct holding one, enum arms carrying both, an `Option` of one, and a
/// copy of each.
#[test]
fn a_wide_struct_is_shared_and_dropped_on_every_backend() {
    rows_or_skip!();
    let fields: String = (0..64).map(|i| format!("    f{i}: Str,\n")).collect();
    let inits: Vec<String> = (0..64).map(|i| format!("f{i}: s")).collect();
    let source = format!(
        r#"
from "core/alloc" import * as alloc;
from "native" import {{ NativeHost }};
from "core/io" import * as io;

struct Wide {{
{fields}}}

struct Outer {{
    inner: Wide,
    name: Str,
}}

enum Slot {{ Empty, Full(Wide), Pair(Str, Outer) }}

fn make(s: Str): Wide {{ Wide {{ {inits} }} }}

fn share(v: Wide, i: Int, n: Int, acc: Int): Int {{
    if (i >= n) {{ acc }} else {{
        let xs = [v];
        share(v, i + 1, n, acc + xs.length())
    }}
}}

fn shareOuter(o: Outer, i: Int, n: Int, acc: Int): Int {{
    if (i >= n) {{ acc }} else {{
        let xs = [o, o];
        shareOuter(o, i + 1, n, acc + xs.length())
    }}
}}

fn weight(s: Slot): Int {{
    match (s) {{
        .Empty => 0,
        .Full(w) => w.f0.length(),
        .Pair(t, o) => t.length() + o.inner.f63.length() + o.name.length(),
    }}
}}

fn held(o: Option<Wide>): Int {{
    match (o) {{
        .Some(w) => w.f31.length(),
        .None => 0 - 1,
    }}
}}

export fn main(host: NativeHost): Result<(), Str> {{
    let v = make("ab".repeat(host.alloc, 2));
    let o = Outer {{ inner: v, name: "n".repeat(host.alloc, 3) }};
    let _ = io.println(host.stdout, "shared ${{share(v, 0, 100, 0)}} ${{shareOuter(o, 0, 100, 0)}}").ignore();
    let xs: [Wide] = [v, v, v];
    let grown = xs.push(host.alloc, make("c".repeat(host.alloc, 5)));
    let copies = alloc.copyOut(grown);
    let total = copies.fold(fn(acc, w) => acc + w.f63.length(), 0);
    let _ = io.println(host.stdout, "lists ${{grown.length()}} ${{total}}").ignore();
    let kept = alloc.copyOut(o);
    let _ = io.println(host.stdout, "copied ${{kept.inner.f63.length()}} ${{kept.name.length()}}").ignore();
    let slots: [Slot] = [.Empty, .Full(v), .Pair("t".repeat(host.alloc, 2), o)];
    let again = alloc.copyOut(slots);
    let sum = again.fold(fn(acc, s) => acc + weight(s), 0);
    let _ = io.println(host.stdout, "slots ${{sum}}").ignore();
    let _ = io.println(host.stdout, "held ${{held(.Some(v))}} ${{held(.None)}}").ignore();
    .Ok(())
}}
"#,
        inits = inits.join(", "),
    );
    agree(
        "a wide struct shared and dropped",
        &source,
        "shared 100 200\nlists 4 17\ncopied 4 3\nslots 13\nheld 4 -1\n",
    );
}

/// **Values with padding in them are stored, shared, copied and dropped in a
/// list on every backend** (buri-lang/buri#289, #291, #293–#295).
///
/// Each shape leaves bytes no field covers: after a `Bool` or an `F32`, after
/// a tag, at a struct's end, and between fields of a struct too wide for
/// registers. A list's walks test each element for all-zero bytes, padding
/// included, so `.Dot` and `Flagged { on: false, xs: [] }` are the elements
/// that test reads. Memcheck runs this row: before the fix it reported the
/// padding as uninitialised there.
#[test]
fn values_with_padding_are_shared_and_dropped_on_every_backend() {
    rows_or_skip!();
    let fields: String = (0..11).map(|i| format!("    f{i}: Str,\n")).collect();
    let inits: Vec<String> = (0..11).map(|i| format!("f{i}: s")).collect();
    let source = format!(
        r#"
from "core/alloc" import * as alloc;
from "core/map" import * as map;
from "native" import {{ NativeHost }};
from "core/io" import * as io;

struct Flagged {{ on: Bool, xs: [Int] }}
struct Tail {{ xs: [Int], on: Bool }}
struct Scaled {{ by: F32, name: Str }}
struct Odd {{ a: Bool, b: Bool, xs: [Int] }}
enum Shape {{ Dot, Line(Str), Box(Int, Bool) }}

struct Big {{
    on: Bool,
{fields}}}

enum Held {{ Nothing, Wide(Big) }}

fn big(s: Str, on: Bool): Big {{ Big {{ on: on, {inits} }} }}

fn shape(s: Shape): Int {{
    match (s) {{
        .Dot => 0,
        .Line(t) => t.length(),
        .Box(n, b) => if (b) {{ n }} else {{ 0 - n }},
    }}
}}

fn held(h: Held): Int {{
    match (h) {{
        .Nothing => 0,
        .Wide(b) => if (b.on) {{ b.f10.length() }} else {{ 1 }},
    }}
}}

export fn main(host: NativeHost): Result<(), Str> {{
    let mem = host.alloc;
    let t = "ab".repeat(mem, 2);
    let flags = [Flagged {{ on: false, xs: [] }}, Flagged {{ on: true, xs: [1, 2] }}];
    let flags2 = flags.push(mem, Flagged {{ on: false, xs: [] }}).insertAt(mem, 0, Flagged {{ on: true, xs: [3] }});
    let tails = [Tail {{ xs: [], on: false }}, Tail {{ xs: [4], on: true }}].removeAt(mem, 1);
    let scaled = [Scaled {{ by: 0.5, name: t }}].push(mem, Scaled {{ by: 2.0, name: "x" }});
    let odds = [Odd {{ a: false, b: false, xs: [] }}, Odd {{ a: true, b: false, xs: [5] }}];
    let shapes = [Shape.Dot, .Line(t), .Box(3, true)].push(mem, .Dot).removeAt(mem, 0);
    let copied = alloc.copyOut(shapes);
    let bigs: [Held] = [.Nothing, .Wide(big(t, true)), .Wide(big("c", false))];
    let more = bigs.push(mem, .Nothing);
    let m = map.empty().insert(mem, 1, Shape.Dot).insert(mem, 2, .Line(t)).insert(mem, 3, .Box(1, false)).remove(mem, 2);
    let _ = io.println(host.stdout, "flags ${{flags2.length()}} ${{flags2.fold(fn(a, f) => a + f.xs.length(), 0)}}").ignore();
    let _ = io.println(host.stdout, "tails ${{tails.length()}} odds ${{odds.fold(fn(a, o) => a + o.xs.length(), 0)}}").ignore();
    let _ = io.println(host.stdout, "scaled ${{scaled.fold(fn(a, s) => a + s.name.length(), 0)}}").ignore();
    let _ = io.println(host.stdout, "shapes ${{copied.fold(fn(a, s) => a + shape(s), 0)}}").ignore();
    let _ = io.println(host.stdout, "held ${{more.fold(fn(a, h) => a + held(h), 0)}}").ignore();
    let _ = io.println(host.stdout, "map ${{m.length()}} ${{m.has(2)}}").ignore();
    .Ok(())
}}
"#,
        inits = inits.join(", "),
    );
    agree(
        "values with padding",
        &source,
        "flags 4 3\ntails 1 odds 1\nscaled 5\nshapes 7\nheld 5\nmap 2 false\n",
    );
}

/// Functions the inliner pastes at their last call, where the body moves
/// rather than being copied, and the cases where something else still names
/// one.
///
/// `scale` is called once, from `wrap`, and `wrap` is small enough to paste
/// wherever it is called, but is also passed as a value, so its body stays.
/// `main` pastes `wrap` before `wrap` is visited, so by the time `wrap` inlines
/// `scale`, `main` calls `scale` too, and `scale`'s body has to stay where it
/// is. `once` has one call and nothing else names it, so its body moves.
/// `bump` has one call and is also passed as a value, which keeps its body.
#[test]
fn a_function_inlined_at_its_last_call_agrees() {
    rows_or_skip!();
    agree(
        "inlined at its last call",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;

fn scale(n: Int): Int {
  let doubled = n * 2;
  let tripled = n * 3;
  doubled + tripled + 1
}

fn wrap(n: Int): Int { scale(n) }

fn once(n: Int): Int {
  let a = n + 10;
  let b = a * a;
  b - n
}

fn bump(n: Int): Int {
  let m = n + 1;
  let k = m * 2;
  k - n
}

export fn main(host: NativeHost): Result<(), Str> {
  let a = wrap(1);
  let b = wrap(2);
  let c = once(3);
  let d = bump(4);
  let e = [1, 2].map(host.alloc, bump).fold(fn(x, y) => x + y, 0);
  let f = [1, 2].map(host.alloc, wrap).fold(fn(x, y) => x + y, 0);
  let _ = io.println(host.stdout, "${a} ${b} ${c} ${d} ${e} ${f}").ignore();
  .Ok(())
}
"#,
        "6 11 166 6 7 17\n",
    );
}

/// Generic functions instantiated at several types, each instance built from
/// the one checked body: a comparison that is IEEE's at a float and an
/// integer's at an `Int`, a map read and written back under one key, a
/// module-level constant read inside the body, and a `match` on an option.
/// Every instance agrees, and the body each was built from is unchanged for
/// the next.
#[test]
fn a_generic_function_instantiated_at_several_types_agrees() {
    rows_or_skip!();
    agree(
        "generic instances",
        r#"
from "native" import { NativeHost };
from "platform/effect" import { Allocator };
from "core/io" import * as io;
from "core/map" import * as map;
from "core/map" import { Map };

let step: Int = 3;

fn below<T: Ordered>(a: T, b: T): Bool { a < b }

fn yes(b: Bool): Str { if (b) { "y" } else { "n" } }

fn tally<K: Hash + Equal, C: Allocator>(ctx: C, m: Map<K, Int>, k: K): Map<K, Int> {
  let n = m.get(k).withDefault(0);
  m.insert(ctx, k, n + step)
}

fn pick<T>(xs: [T], at: Int, fallback: T): T {
  match (xs.get(at)) {
    .Some(x) => x,
    .None => fallback,
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let negativeZero = 0.0 * (0.0 - 1.0);
  let ints = tally(ctx, tally(ctx, tally(ctx, map.empty(), 1), 2), 1);
  let strs = tally(ctx, tally(ctx, map.empty(), "a"), "a");
  let _ = io.println(host.stdout, "${yes(below(1, 2))}${yes(below(2.5, 1.5))}${yes(below(negativeZero, 0.0))}${yes(below(1.5, 2.5))} ${ints.get(1).withDefault(0)} ${ints.get(2).withDefault(0)} ${strs.get("a").withDefault(0)} ${pick([10, 20], 1, 0)} ${pick(["x"], 5, "none")} ${pick([1.5], 0, 0.0)}").ignore();
  .Ok(())
}
"#,
        "ynny 6 3 6 20 none 1.5\n",
    );
}

/// String literals, template text and string patterns, in a generic function
/// instantiated at several types, in a small function a caller takes in, and
/// in derived `Show` bodies of a generic type. Each copy of a body keeps its
/// own text, and an empty string, an escape and a non-ASCII letter survive
/// every copy.
#[test]
fn strings_copied_into_each_instance_agree() {
    rows_or_skip!();
    agree(
        "strings in instances",
        r#"
from "native" import { NativeHost };
from "platform/effect" import { Allocator };
from "core/io" import * as io;
from "core/str" import * as str;

struct Pair<T>(T, Str);

derive Show for Pair;

fn label<T: Show, C: Allocator>(ctx: C, x: T, tag: Str): Str {
  let kind = match (tag) {
    "" => "empty",
    "caf\u{e9}" => "accent",
    "a\"b" => "quote",
    _ => "other",
  };
  str.format(ctx, "<${kind}:${x.show(ctx)}|${tag}>")
}

fn short(s: Str): Str { if (s == "") { "-" } else { "+" } }

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = host.alloc;
  let a = label(ctx, 1, "");
  let b = label(ctx, "x", "caf\u{e9}");
  let c = label(ctx, Pair(2.5, "t\tab"), "a\"b");
  let d = label(ctx, Pair(true, ""), "zz");
  let _ = io.println(host.stdout, "${a} ${b} ${c} ${d} ${short("")}${short("y")}").ignore();
  .Ok(())
}
"#,
        "<empty:1|> <accent:x|caf\u{e9}> <quote:Pair(2.5, \"t\\tab\")|a\"b> <other:Pair(true, \"\")|zz> -+\n",
    );
}

#[test]
fn a_pointer_niche_enum_rebuilds_copies_and_shares_on_every_backend() {
    rows_or_skip!();
    agree(
        "pointer niche rebuild, copy, and share",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/alloc" import * as alloc;
from "core/str" import * as str;

enum RList { Cons(Int, RList, ()), Nil }
enum BinTree { Leaf, Node(Bool, BinTree, Int, Str, BinTree) }

fn rbuild(n: Int, acc: RList): RList {
  if (n <= 0) { acc } else { rbuild(n - 1, .Cons(n, acc, ())) }
}

fn rrebuild(xs: RList): RList {
  match (xs) {
    .Nil => .Nil,
    .Cons(h, t, u) => .Cons(h + 1, rrebuild(t), u),
  }
}

fn rsum(xs: RList): Int {
  match (xs) {
    .Nil => 0,
    .Cons(h, t, _) => h + rsum(t),
  }
}

fn rdropFirst(xs: RList): RList {
  match (xs) {
    .Nil => .Nil,
    .Cons(_, t, _) => t,
  }
}

fn bmake(host: NativeHost, d: Int, v: Int): BinTree {
  if (d <= 0) {
    .Leaf
  } else {
    let label = str.format(host.alloc, "n${v}");
    .Node(d % 2 == 0, bmake(host, d - 1, v * 2), v, label, bmake(host, d - 1, v * 2 + 1))
  }
}

fn binc(t: BinTree, delta: Int): BinTree {
  match (t) {
    .Leaf => .Leaf,
    .Node(f, l, k, s, r) => if (delta == 0) { t } else { .Node(!f, binc(l, delta), k + delta, s, binc(r, delta)) },
  }
}

fn bdupLeft(t: BinTree): BinTree {
  match (t) {
    .Leaf => .Leaf,
    .Node(f, l, k, s, _) => .Node(f, l, k, s, l),
  }
}

fn bsum(t: BinTree): Int {
  match (t) {
    .Leaf => 0,
    .Node(_, l, k, s, r) => k + s.length() + bsum(l) + bsum(r),
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let rl = rrebuild(rbuild(6, .Nil));
  let rs1 = rsum(rl);
  let rl2 = rdropFirst(rl);
  let rs2 = rsum(rl2);

  let shared = bmake(host, 3, 1);
  let updated_shared = binc(shared, 10);
  let updated_unique = binc(bmake(host, 3, 1), 10);
  let kept = binc(bmake(host, 2, 5), 0);
  let duped = bdupLeft(bmake(host, 2, 3));

  let copied = alloc.copyOut(bmake(host, 3, 2));

  let _ = io.println(
    host.stdout,
    "${rs1} ${rs2} ${bsum(shared)} ${bsum(updated_shared)} ${bsum(updated_unique)} ${bsum(kept)} ${bsum(duped)} ${bsum(copied)}",
  ).ignore();
  .Ok(())
}
"#,
        "27 25 42 112 112 34 21 65\n",
    );
}

#[test]
fn a_three_variant_recursive_enum_unboxes_and_leaps_on_every_backend() {
    rows_or_skip!();
    agree(
        "three-variant recursive enum unbox and leap",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

enum BoxedTree {
  Leaf,
  Wrap(BoxedTree),
  Branch { left: BoxedTree, key: Int, name: Str, pri: Int, right: BoxedTree },
}

fn split(t: BoxedTree, key: Int): (BoxedTree, BoxedTree) {
  match (t) {
    .Leaf => (.Leaf, .Leaf),
    .Wrap(inner) => split(inner, key),
    .Branch { left, key: k, name, pri, right } => {
      if (k < key) {
        let (lo, hi) = split(right, key);
        (.Branch { left, key: k, name, pri, right: lo }, hi)
      } else {
        let (lo, hi) = split(left, key);
        (lo, .Branch { left: hi, key: k, name, pri, right })
      }
    },
  }
}

fn insert(t: BoxedTree, key: Int, name: Str, pri: Int): BoxedTree {
  match (t) {
    .Leaf => .Branch { left: .Leaf, key, name, pri, right: .Leaf },
    .Wrap(inner) => .Wrap(insert(inner, key, name, pri)),
    .Branch { left, key: k, name: n, pri: p, right } => {
      if (pri > p) {
        let (lo, hi) = split(t, key);
        .Branch { left: lo, key, name, pri, right: hi }
      } else if (key < k) {
        .Branch { left: insert(left, key, name, pri), key: k, name: n, pri: p, right }
      } else {
        .Branch { left, key: k, name: n, pri: p, right: insert(right, key, name, pri) }
      }
    },
  }
}

fn leapRebuild(t: BoxedTree, flag: Bool): BoxedTree {
  match (t) {
    .Leaf => .Leaf,
    .Wrap(inner) => .Wrap(inner),
    .Branch { left, key, name, pri, right } => {
      let bump = if (flag) { 10 } else { 20 };
      if (key > 2) {
        .Branch { left, key: key + bump, name, pri, right: leapRebuild(right, !flag) }
      } else {
        .Branch { left: leapRebuild(left, !flag), key: key + bump, name, pri, right }
      }
    },
  }
}

fn total(t: BoxedTree): Int {
  match (t) {
    .Leaf => 0,
    .Wrap(inner) => 100 + total(inner),
    .Branch { left, key, name, pri, right } => key + pri + name.length() + total(left) + total(right),
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let t0: BoxedTree = .Leaf;
  let t1 = insert(t0, 3, str.format(host.alloc, "a3"), 5);
  let t2 = insert(t1, 1, str.format(host.alloc, "b1"), 2);
  let t3 = insert(t2, 5, str.format(host.alloc, "c5"), 8);
  let t4 = insert(t3, 2, str.format(host.alloc, "d2"), 1);
  let t5 = insert(t4, 4, str.format(host.alloc, "e4"), 4);
  let shared = t5;
  let t6 = leapRebuild(t5, true);
  let t7 = leapRebuild(.Wrap(insert(shared, 6, str.format(host.alloc, "f6"), 9)), false);
  let _ = io.println(host.stdout, "${total(shared)} ${total(t6)} ${total(t7)}").ignore();
  .Ok(())
}
"#,
        "45 55 162\n",
    );
}
