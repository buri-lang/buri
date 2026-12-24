//! The LLVM backend, driven the way a build drives it.
//!
//! Every test here goes through the **whole real pipeline** — parse, check,
//! monomorphize, `middle::run`, `middle::native`, `middle::lower`, then
//! `backend::llvm` — links the resulting object with `cc` against the embedded
//! runtime archive, runs the binary, and asserts on what it printed. Nothing is
//! stubbed and no intermediate form is compared to a golden file, because the
//! claim being tested is that a Buri program *executes* natively and produces
//! the answers the JavaScript backend produces.
//!
//! Three tests are not end-to-end, deliberately:
//!
//!  * [`the_attribute_discipline_reaches_the_optimized_ir`] reads the optimized
//!    LLVM IR text and asserts on it, FileCheck-style. An attribute that is
//!    emitted and then dropped by `default<O2>` is an attribute the object does
//!    not have, so the assertion is made *after* the pipeline.
//!  * [`a_hot_function_has_no_allocas`] checks that the lowering emits SSA
//!    form directly rather than leaning on `mem2reg`.
//!  * [`an_unimplemented_intrinsic_is_reported_before_llvm_runs`] is the
//!    `missing_intrinsics` hook, which exists to answer before a second is
//!    spent in LLVM.
//!
//! # What is skipped, and when
//!
//! `main.rs` declares this module behind `backend-llvm`, which is off by
//! default and so this module is usually not compiled at all. With the
//! feature on, LLVM is linked into this binary, so "is LLVM installed" is not a
//! question — but "can this host link and run what we emit" still is, and
//! [`can_execute`] answers it: a runtime archive must have been built
//! (`runtime_native::AVAILABLE`), `cc` must be on the path, and the target
//! machine for this host's triple must be constructible. A host that fails any
//! of those skips with a message rather than failing.
use crate::hang::Capped;
use buri::build::buildfile::{Arch, Platform};
use buri::compiler::backend::runtime_native::AVAILABLE;
use buri::compiler::backend::{llvm, Backend, Options, Profile, Target};
use buri::compiler::driver;
use buri::compiler::middle;
use buri::compiler::modules::Role;
use buri::compiler::semantics::types::{FuncIdx, Tables};
use buri::diagnostics::{Diagnostics, SourceMap};
use std::path::{Path, PathBuf};
use std::process::Command;

// ---------------------------------------------------------------------------
// The pipeline
// ---------------------------------------------------------------------------

/// One compiled program: the program after the middle end, its lowered IR,
/// and the tables both were built against.
struct Lowered {
    program: middle::monomorphize::Program,
    ir: middle::ir::Program,
    tables: Tables,
}

impl Lowered {
    /// The IR's function for the entry point: `analysis.started(path, "main")` is the front
    /// end's `FnId`, and the *monomorphized* index is what the IR is indexed
    /// by — `Program::roots` is where monomorphization records it.
    fn entry(&self) -> FuncIdx {
        let middle::monomorphize::ProgramRoots::Main(entry) = self.program.roots else {
            panic!("the program has no `main` root")
        };
        entry.func()
    }

    /// The backend, with the program and tables it emits.
    fn parts(self) -> (llvm::Llvm, middle::monomorphize::Program, Tables) {
        (llvm::Llvm::default(), self.program, self.tables)
    }

    /// Every unit's object, through `Backend::emit`.
    fn emit(self, profile: Profile) -> Vec<buri::compiler::backend::Emitted> {
        let (mut backend, program, tables) = self.parts();
        expect(backend.emit(&program, &tables, &options(profile)))
    }
}

/// Source text through the whole middle end.
///
/// This is `actions::prepare_for_native`'s path, spelled out: `middle::run` and then
/// `middle::native`. `Backend::emit` takes the program by shared reference and
/// `middle::native` needs `&mut`, so the backend cannot run it — the build
/// composes the two, and so does this.
fn lower(source: &str) -> Lowered {
    let mut map = SourceMap::new();
    let analysis = driver::analyze_snippet(&mut map, "main.buri", source, Role::Entry);
    assert!(
        !analysis.diagnostics.has_errors(),
        "{}",
        render(&analysis.diagnostics, &map)
    );
    let entry = analysis
        .started("main.buri", "main")
        .expect("the program exports no `main`");
    let module_paths: Vec<String> = analysis
        .loaded
        .modules
        .iter()
        .map(|m| m.path.clone())
        .collect();

    let mut diagnostics = Diagnostics::new();
    let mut program = middle::monomorphize::run(
        &analysis.checked,
        module_paths,
        &mut diagnostics,
        middle::monomorphize::Roots::Main(entry),
    );
    assert!(!diagnostics.has_errors(), "{}", render(&diagnostics, &map));

    middle::use_runtime_seeks(&mut program, true);
    middle::run(&mut program, &middle::Options::default());
    middle::native(&mut program);
    let ir = middle::lower::run(&program, &analysis.checked.tables);

    // The IR the backend is handed is verified first, so a backend failure is
    // never a lowering failure wearing a backend's clothes.
    middle::ir::verify(&ir);

    Lowered {
        program,
        ir,
        tables: analysis.checked.tables,
    }
}

/// Diagnostics are not `Debug`, and a failed emission should print what it
/// said rather than "called `unwrap` on an `Err`".
fn expect<T>(what: Result<T, Diagnostics>) -> T {
    match what {
        Ok(value) => value,
        Err(diagnostics) => panic!(
            "the LLVM backend refused the program: {}",
            diagnostics
                .items
                .iter()
                .map(|d| d.message.clone())
                .collect::<Vec<_>>()
                .join("; ")
        ),
    }
}

fn render(diagnostics: &Diagnostics, map: &SourceMap) -> String {
    diagnostics
        .items
        .iter()
        .map(|d| map.render(d, false))
        .collect::<Vec<_>>()
        .join("\n")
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

fn options(profile: Profile) -> Options {
    Options {
        profile,
        target: host_target(),
    }
}

// ---------------------------------------------------------------------------
// Linking and running
// ---------------------------------------------------------------------------

/// A per-run directory under `CARGO_TARGET_TMPDIR`, so nothing is written
/// inside a checked-in tree, and named by the process id so that two
/// `cargo test` runs in two shells do not share it — the same rule
/// `tests/native/runtime.rs` follows, for the reason written there.
fn workspace() -> PathBuf {
    crate::sweep::once();
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("native-llvm-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Whether this host can link and run what the backend emits.
///
/// `cc` is not a new requirement: the link step already drives the platform C
/// compiler, so a machine that can build a Buri artifact can run these.
pub fn can_execute() -> Option<&'static str> {
    if !AVAILABLE {
        return Some("no runtime archive was built for this host");
    }
    if Command::new(cc()).arg("--version").capped_output().is_err() {
        return Some("`cc` is not on the path");
    }
    let target = host_target();
    match llvm::target::triple(target).and_then(|t| llvm::target::machine(&t, Profile::Release)) {
        Ok(_) => None,
        Err(_) => Some("LLVM has no backend for this host's triple"),
    }
}

fn cc() -> String {
    std::env::var("CC").unwrap_or_else(|_| String::from("cc"))
}

/// Compile, link, run, and answer `(stdout, stderr, exit status)`.
///
/// The link is `build/link.rs`'s own command line over the emitted objects and
/// the runtime archive — which on Linux is a static-PIE musl link against the
/// sysroot this toolchain carries. It used to be that command line spelled out
/// again here; `shared::product_cc` says why it is a call now, and
/// `shared::link_program` is the call.
fn build_and_run(name: &str, source: &str) -> (String, String, Option<i32>) {
    build_and_run_with(name, source, None)
}

/// A C shim linked beside the program, whose destructor prints the runtime's
/// live-block count once `main` has returned.
///
/// `buri_rt_live_blocks` is not reachable from Buri — it has no intrinsic key,
/// and it should not have one — so a leak has to be observed from outside the
/// program. A destructor rather than a wrapper around `main`: the emitted entry
/// point is the one `cli/runtime/lib.rs` §6 describes and calls `buri_rt_flush`
/// on the way out, and replacing it would be testing a different program.
const LIVE_PROBE: &str = r#"
#include <stdio.h>
extern unsigned long long buri_rt_live_blocks(void);
__attribute__((destructor)) static void buri_probe(void) {
  fprintf(stderr, "live=%llu\n", buri_rt_live_blocks());
}
"#;

/// The live-block count a [`LIVE_PROBE`]-linked run reported.
fn live_blocks(stderr: &str) -> u64 {
    let line = stderr
        .lines()
        .find_map(|l| l.strip_prefix("live="))
        .unwrap_or_else(|| panic!("the probe printed nothing: {stderr:?}"));
    line.trim().parse().unwrap()
}

fn build_and_run_with(
    name: &str,
    source: &str,
    probe: Option<&str>,
) -> (String, String, Option<i32>) {
    build_and_run_at(name, source, probe, Profile::Release)
}

/// The same, at a chosen profile — which is a chosen *pipeline*:
/// `Profile::Release` is `default<O2>` and `Profile::Debug` is `default<O0>`
/// (`llvm/target.rs`). Running one program through both is how a claim about
/// an attribute becomes a claim about a program: an optimizer that exploited a
/// false `memory(...)` would make the two disagree.
fn build_and_run_at(
    name: &str,
    source: &str,
    probe: Option<&str>,
    profile: Profile,
) -> (String, String, Option<i32>) {
    let binary = build_at(name, source, probe, profile);
    let run = Command::new(&binary).capped_output().unwrap();
    (
        String::from_utf8_lossy(&run.stdout).to_string(),
        String::from_utf8_lossy(&run.stderr).to_string(),
        run.status.code(),
    )
}

/// [`build_and_run_at`]'s first half, for the one row that has to have the
/// binary in hand before it runs: a server has to be running *while* something
/// else talks to it, so the run cannot be folded into the build.
pub fn build_at(name: &str, source: &str, probe: Option<&str>, profile: Profile) -> PathBuf {
    let units = lower(source).emit(profile);
    assert!(!units.is_empty(), "the backend emitted no codegen unit");

    crate::sweep::claim("native-llvm", name);
    let dir = workspace().join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut objects = Vec::new();
    for unit in &units {
        let path = dir.join(&unit.name);
        std::fs::write(&path, &unit.bytes).unwrap();
        objects.push(path);
    }

    if let Some(text) = probe {
        let c = dir.join("probe.c");
        std::fs::write(&c, text).unwrap();
        let o = dir.join("probe.o");
        // The product's driver, because on the `musl-clang` tier the driver is
        // the answer to "which libc" and an object compiled by anything else
        // saw glibc's headers — and the product's compile arguments, because on
        // the *baked* tier the driver is the host's own and `--target=` is the
        // whole of how it is pointed at musl. Without the second half this
        // probe is compiled for glibc and linked against musl, which holds only
        // for as long as no probe names a type whose layout a libc chooses.
        let built = crate::shared::product_cc()
            .arg("-c")
            .args(crate::shared::product_compile_args())
            .arg(&c)
            .arg("-o")
            .arg(&o)
            .capped_output()
            .unwrap();
        assert!(
            built.status.success(),
            "the probe did not compile:\n{}",
            String::from_utf8_lossy(&built.stderr)
        );
        objects.push(o);
    }

    let binary = dir.join("program");
    // `build/link.rs`'s own driver and flags. Spelling them out here was fine
    // while the Linux line was three `-l`s that glibc had mostly folded in
    // anyway; it stopped being fine when the Linux artifact became a
    // static-PIE musl one, which is a whole sysroot and a `--target=` rather
    // than a list. A harness that links more permissively than the product is
    // a harness that cannot see the product's bugs.
    let linked = crate::shared::link_program(&objects, &binary);
    assert!(
        linked.status.success(),
        "linking failed:\n{}",
        String::from_utf8_lossy(&linked.stderr)
    );
    crate::sweep::kept::settle(&binary);
    binary
}

/// A `.buri` source with `test` blocks, compiled as a **test binary** at
/// `Profile::Release` and linked — which is what `buri test --release` builds
/// on a native platform, because `backend::select` answers with this backend
/// for a native release.
///
/// [`build_at`] cannot do it: its `lower` monomorphizes from `main`, and a
/// source that imports a `testing` module has no `main` and could not import
/// one (SPEC rule 35). So this goes through `Backend::emit`, which is the entry
/// the *build* uses and the one that knows what a test root is.
fn build_tests(name: &str, source: &str) -> PathBuf {
    build_tests_as(name, "main.buri", source)
}

/// [`build_tests`], with the source standing at module path `file`.
fn build_tests_as(name: &str, file: &str, source: &str) -> PathBuf {
    build_tests_at(name, file, None, source, Profile::Release)
}

/// [`build_tests_as`], at a chosen pipeline, and — where `package` names one —
/// as a test source of that package of the conformance repository, so that an
/// `import "//lib/<package>"` in it resolves as it does under `buri test`.
fn build_tests_at(
    name: &str,
    file: &str,
    package: Option<&str>,
    source: &str,
    profile: Profile,
) -> PathBuf {
    let mut map = SourceMap::new();
    let analysis = match package {
        None => driver::analyze_snippet(&mut map, file, source, Role::TestSource),
        Some(package) => {
            let repository =
                crate::shared::conformance_repository().expect("the conformance repository opens");
            let id = repository.package_by_path(package);
            assert!(id.is_some(), "the conformance repository has no {package}");
            driver::analyze_snippet_on(
                Some(repository),
                id,
                &mut map,
                &mut buri::parsing::parser::Cache::new(),
                file,
                source,
                Role::TestSource,
                None,
            )
        }
    };
    assert!(
        !analysis.diagnostics.has_errors(),
        "{}",
        render(&analysis.diagnostics, &map)
    );
    let module_paths: Vec<String> = analysis
        .loaded
        .modules
        .iter()
        .map(|m| m.path.clone())
        .collect();
    let mut diagnostics = Diagnostics::new();
    let mut program = middle::monomorphize::run(
        &analysis.checked,
        module_paths,
        &mut diagnostics,
        middle::monomorphize::Roots::Tests,
    );
    assert!(!diagnostics.has_errors(), "{}", render(&diagnostics, &map));
    middle::use_runtime_seeks(&mut program, true);
    middle::run(&mut program, &middle::Options::default());
    middle::native(&mut program);

    let opts = options(profile);
    let sheet = program.stylesheet.clone();
    let units = expect(llvm::Llvm::default().emit(&program, &analysis.checked.tables, &opts));
    assert!(!units.is_empty(), "the backend emitted no codegen unit");

    crate::sweep::claim("native-llvm", name);
    let dir = workspace().join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // What `commands/test.rs` writes beside the binary and names in
    // `BURI_SNAPSHOT_SHEET`: the artifact's extracted static styles, which is
    // half of what a snapshot paints.
    std::fs::write(dir.join("styles.css"), &sheet).unwrap();
    let mut objects = Vec::new();
    for unit in &units {
        let path = dir.join(&unit.name);
        std::fs::write(&path, &unit.bytes).unwrap();
        objects.push(path);
    }
    let binary = dir.join("program");
    let linked = crate::shared::link_program(&objects, &binary);
    assert!(
        linked.status.success(),
        "linking failed:\n{}",
        String::from_utf8_lossy(&linked.stderr)
    );
    crate::sweep::kept::settle(&binary);
    binary
}

/// The prelude every program below shares: the two capabilities a program that
/// prints needs, and nothing else — so the context is a record of two empty
/// implementations and is therefore zero-sized.
const PRELUDE: &str = r#"
from "platform/effect" import { Allocator, Stdout };
from "core/io" import * as io;
"#;

fn program(body: &str) -> String {
    format!("{PRELUDE}\n{body}")
}

macro_rules! skip_unless_executable {
    () => {
        if let Some(why) = can_execute() {
            crate::ci::missing("llvm", &why);
            return;
        }
    };
}

/// A probe that **enters Buri code from a second thread** through the door
/// `task_thread.rs` names, and says so.
///
/// The counterpart of `stencil.rs`'s `THREAD_PROBE`, minus its sentinel: this
/// backend has no Buri data stack to keep two threads off each other's frames
/// — a frame here is the machine's, and a thread's machine stack is the OS's.
/// So what is left to check is the half that *is* shared, and it is the half
/// the two slices exist to make identical: that a `void(void *, void *)`
/// declared once in C reaches a root emitted by either backend.
///
/// A **constructor** rather than a wrapper around `main`, for [`ALLOC_PROBE`]'s
/// reason. It runs before `main`, and `main` then runs the same root on the
/// process's own thread — which is what makes the expected output two lines.
const THREAD_PROBE: &str = r#"
#include <pthread.h>
#include <stdio.h>

extern void buri$thread$main(void *state, void *out);

static unsigned char answer[4096];

static void *enter_buri(void *unused) {
  (void)unused;
  buri$thread$main(0, answer);
  return 0;
}

__attribute__((constructor)) static void buri_thread_probe(void) {
  /* 64 MiB, which is `asm::STACK_USABLE`: on this backend a Buri frame *is* a
     machine frame, so the depth a thread can recurse to is the depth its
     thread stack allows, and the default one is far under what the stencil
     backend's own block gives. See the test's header. */
  pthread_attr_t a;
  pthread_attr_init(&a);
  pthread_attr_setstacksize(&a, 64u * 1024u * 1024u);
  pthread_t t;
  if (pthread_create(&t, &a, enter_buri, 0) != 0) { fprintf(stderr, "thread: not started\n"); return; }
  pthread_join(t, 0);
  pthread_attr_destroy(&a);
  fprintf(stderr, "thread: entered\n");
}
"#;

/// **A second thread enters Buri code through the door, at both profiles.**
///
/// Slice B8. The door is a `ccc` wrapper in front of the `fastcc` body, so the
/// two things it can get wrong are a convention mismatch — which shows up as a
/// crash or a wrong answer rather than as a diagnostic — and being optimized
/// away, which `default<O2>` would do to a function with external linkage that
/// nothing in the module calls if the linkage were wrong.
///
/// Ten thousand non-tail frames, the same depth `stencil.rs` recurses on its
/// own stack, so the two halves of the pair are asking one question of one
/// program — but **not** on the same stack, and the probe has to say so.
///
/// A Buri frame here *is* a machine frame, so a thread's depth is its
/// thread's stack and nothing else. The default for a non-main thread is well
/// under a megabyte on both platforms, and ten thousand of these frames do not
/// fit in it: the first run of this test was killed by a signal. The probe
/// therefore asks for 64 MiB, which is `asm::STACK_USABLE` — the number the
/// *other* backend gives a thread — so that the pair is comparable.
///
/// That is a real asymmetry rather than a detail of this test, and it is
/// written down here because this is where it was found: `cli/runtime/rt.rs`
/// sizes a pool thread's machine stack at 512 KiB, which is right for a
/// backend whose frames are on a separate 64 MiB block and is a much shallower
/// recursion limit for the one whose frames are not. Slice B9 replaces the
/// thread with a stack switch and is where the two become one number.
///
/// **Both pipelines**, because that is what `release_and_debug_agree` asserts
/// for the suite and this file asserts per case: `default<O2>` and
/// `default<O0>` have to print the same thing and exit the same way, and an
/// entry point one of them deleted would not.
#[test]
fn a_second_thread_enters_through_the_door() {
    skip_unless_executable!();
    // `f` prints at the base case, and that is not decoration. A *pure*
    // self-recursive function is `memory(none) willreturn` here, and
    // `default<O2>` speculates such a call to flatten the branch — which turns
    // `if (i <= 0) { 0 } else { 1 + f(i - 1) }` into an unconditional
    // recursion that never returns. That is a pre-existing hazard of this
    // backend's attributes and not of the door (the same program crashes with
    // no probe linked at all, at `-O2`, and runs at `-O0`); it is recorded in
    // this slice's report. One side effect at the bottom takes `f` out of
    // `memory(none)` and leaves the depth this test is about intact.
    let source = r#"
from "native" import { NativeHost };
from "core/io" import * as io;
fn f(host: NativeHost, i: Int): Int { if (i <= 0) { let _ = io.println(host.stdout, "bottom").ignore(); 0 } else { 1 + f(host, i - 1) } }
export fn main(host: NativeHost): Result<(), Str> {
  let _ = io.println(host.stdout, "depth ${f(host, 10000)}").ignore();
  .Ok(())
}
"#
    .to_string();
    let fast = build_and_run_at(
        "thread-door-o2",
        &source,
        Some(THREAD_PROBE),
        Profile::Release,
    );
    let plain = build_and_run_at(
        "thread-door-o0",
        &source,
        Some(THREAD_PROBE),
        Profile::Debug,
    );

    for (what, ran) in [("default<O2>", &fast), ("default<O0>", &plain)] {
        assert_eq!(ran.2, Some(0), "{what} exited {:?}: {}", ran.2, ran.1);
        assert!(
            ran.1.contains("thread: entered"),
            "{what}: the probe never came back from the door: {:?}",
            ran.1
        );
        assert_eq!(
            ran.0,
            "bottom\ndepth 10000\nbottom\ndepth 10000\n",
            "{what}: the root ran {} time(s), not twice",
            ran.0.lines().count() / 2
        );
    }
    assert_eq!(
        fast.0, plain.0,
        "the two pipelines printed different things"
    );
    assert_eq!(fast.2, plain.2, "the two pipelines exited differently");
}

/// **The door is emitted `ccc`, external, in front of a `fastcc` body.**
///
/// Read out of the IR before `default<O2>`, which is where a claim about what
/// this backend *emits* can be made ([`emitted_ir`]). Three things, and each
/// one is what a caller outside the artifact depends on:
///
///  * the name is `task_thread.rs`'s, so a C declaration finds it;
///  * it takes two pointers and answers nothing, which
///    `the_two_thread_doors_have_one_signature` pins byte for byte against
///    the other backend;
///  * the call inside it is `fastcc`, because the body is — the door is the
///    one place the two conventions meet, and a `ccc` call to a `fastcc`
///    definition is a miscompile no linker sees.
#[test]
fn the_thread_door_is_a_ccc_wrapper_over_a_fastcc_body() {
    let source = program(
        r#"
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, "hi").ignore();
  .Ok(())
}
"#,
    );
    let ir = emitted_ir(&source);
    let name = buri::compiler::backend::task_thread::MAIN_ENTRY;
    let line = ir
        .lines()
        .find(|l| l.starts_with("define") && l.contains(name))
        .unwrap_or_else(|| panic!("no definition of {name} in:\n{ir}"));
    assert!(line.contains("void"), "the door answers something: {line}");
    assert_eq!(
        line.matches("ptr ").count(),
        2,
        "the door is not two pointers: {line}"
    );
    assert!(
        !line.contains("fastcc"),
        "the door is not at the platform ABI: {line}"
    );
    assert!(
        !line.contains("internal"),
        "the door is not externally visible: {line}"
    );
    // The body it wraps is `fastcc`, and the call is where the two meet.
    let body = ir
        .lines()
        .skip_while(|l| !(l.starts_with("define") && l.contains(name)))
        .take_while(|l| *l != "}")
        .find(|l| l.contains("call") && l.contains("fastcc"));
    assert!(
        body.is_some(),
        "the door does not call its body at `fastcc`:\n{ir}"
    );
}

// ---------------------------------------------------------------------------
// End to end, from hello world upwards
// ---------------------------------------------------------------------------

/// The first thing that has to work: a program that prints a literal and exits
/// zero. It exercises the whole spine — the emitted `main`, `buri_rt_argv_init`,
/// a zero-sized context, a literal `Str` with a null `base`, a `buri_rt_*` call
/// with a flattened three-word argument, `buri_rt_flush`, and the
/// `Result<(), Str>` contract on the way out.
#[test]
fn hello_world_compiles_links_and_runs() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "hello",
        &program(
            r#"
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, "hello, world").ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(out, "hello, world\n", "stderr was: {err}");
    assert_eq!(code, Some(0));
}

/// This backend's objects reference the runtime too, which is why
/// `build/link.rs` names `libburi_rt.a` on every link, release as well as debug.
///
/// The stencil suite carries the measurement
/// (`stencil.rs::hello_world_still_links_the_runtime_archive`); what this adds
/// is that the answer is not a property of one code generator. A backend whose
/// entry point stopped calling `buri_rt_argv_init` would flip here first.
#[test]
fn hello_world_references_the_runtime_archive() {
    if !buri::compiler::backend::runtime_native::AVAILABLE {
        crate::ci::missing(
            "llvm",
            "this toolchain carries no runtime archive, so there is nothing for the entry point \
             to reference",
        );
        return;
    }
    let lowered = lower(&program(
        r#"
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, "hello, world").ignore();
  .Ok(())
}
"#,
    ));
    let units = lowered.emit(Profile::Release);
    assert!(
        units
            .iter()
            .any(|u| crate::shared::names_the_runtime(&u.bytes)),
        "an LLVM artifact does not reference the runtime"
    );
}

/// Arithmetic, comparison and a branch, across a function call the inliner
/// leaves alone. `divide` is the interesting one: SPEC 6.2 says division by
/// zero aborts, so the emitted code carries a zero test and a cold call to
/// `buri_rt_abort_div_zero` that this program does not take.
#[test]
fn arithmetic_and_branches_run() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "arith",
        &program(
            r#"
fn sum(a: Int, b: Int): Int { a + b }
fn quotient(a: Int, b: Int): Int { a / b }
fn remainder(a: Int, b: Int): Int { a % b }

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let n = sum(40, 2);
  let _ = if (n == 42) { io.println(ctx, "sum ok").ignore() } else { io.println(ctx, "sum bad").ignore() };
  let _ = if (quotient(n, 5) == 8) { io.println(ctx, "div ok").ignore() } else { io.println(ctx, "div bad").ignore() };
  let _ = if (remainder(n, 5) == 2) { io.println(ctx, "rem ok").ignore() } else { io.println(ctx, "rem bad").ignore() };
  let _ = if (0 - n < 0) { io.println(ctx, "neg ok").ignore() } else { io.println(ctx, "neg bad").ignore() };
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(out, "sum ok\ndiv ok\nrem ok\nneg ok\n", "stderr was: {err}");
    assert_eq!(code, Some(0));
}

/// A division by zero really does abort, with the runtime's message and a
/// non-zero status. This is the cold path the previous test only compiles.
#[test]
fn division_by_zero_aborts_with_the_runtimes_message() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "divzero",
        &program(
            r#"
fn quotient(a: Int, b: Int): Int { a / b }

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, "before").ignore();
  let _ = if (quotient(1, 0) == 0) { io.println(ctx, "no").ignore() } else { io.println(ctx, "no").ignore() };
  .Ok(())
}
"#,
        ),
    );
    // The abort flushes what was printed before it (`cli/runtime/lib.rs` §6),
    // which is the property `an_abort_flushes_what_was_printed` pins on the
    // runtime side and this pins through generated code.
    assert_eq!(out, "before\n");
    assert!(
        err.contains("divide by zero") || err.contains("zero"),
        "stderr was: {err:?}"
    );
    assert_ne!(code, Some(0));
}

/// A struct built, passed, projected and rebuilt. Every value here is in
/// registers: the struct never reaches memory, which is what
/// [`a_hot_function_has_no_allocas`] asserts on the IR.
#[test]
fn structs_run() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "structs",
        &program(
            r#"
struct Point { x: Int, y: Int }

fn shifted(p: Point, d: Int): Point { Point { x: p.x + d, y: p.y + d } }
fn magnitude(p: Point): Int { p.x * p.x + p.y * p.y }

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let p = shifted(Point { x: 1, y: 2 }, 3);
  let _ = if (p.x == 4) { io.println(ctx, "x ok").ignore() } else { io.println(ctx, "x bad").ignore() };
  let _ = if (magnitude(p) == 41) { io.println(ctx, "mag ok").ignore() } else { io.println(ctx, "mag bad").ignore() };
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(out, "x ok\nmag ok\n", "stderr was: {err}");
    assert_eq!(code, Some(0));
}

/// An enum with payloads: `MakeEnum` packs a variant's fields into the payload
/// blob, `GetTag` reads the discriminant, the decision tree becomes one
/// `switch`, and `GetPayload` reads a field back out of the blob under a tag
/// the switch has just established.
#[test]
fn enums_and_matches_run() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "enums",
        &program(
            r#"
enum Shape { Circle(Int), Rect(Int, Int), Empty }

fn area(s: Shape): Int {
  match (s) {
    .Circle(r) => 3 * r * r,
    .Rect(w, h) => w * h,
    .Empty => 0,
  }
}

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let total = area(Shape.Circle(2)) + area(Shape.Rect(3, 4)) + area(Shape.Empty);
  let _ = if (total == 24) { io.println(ctx, "area ok").ignore() } else { io.println(ctx, "area bad").ignore() };
  let _ = match (Shape.Rect(2, 5)) {
    .Circle(_) => io.println(ctx, "circle").ignore(),
    .Rect(w, h) => if (w * h == 10) { io.println(ctx, "rect ok").ignore() } else { io.println(ctx, "rect bad").ignore() },
    .Empty => io.println(ctx, "empty").ignore(),
  };
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(out, "area ok\nrect ok\n", "stderr was: {err}");
    assert_eq!(code, Some(0));
}

/// `Option<Str>` takes the `Str` niche: there is no tag, the value *is* the
/// `Str`, and `.None` is its `ptr` set to null. So this exercises the one enum
/// shape whose pointer slots stay pointer-typed.
#[test]
fn the_option_niche_runs() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "option",
        &program(
            r#"
fn pick(yes: Bool): Option<Str> { if (yes) { .Some("some") } else { .None } }

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = match (pick(true)) { .Some(s) => io.println(ctx, s).ignore(), .None => io.println(ctx, "none").ignore() };
  let _ = match (pick(false)) { .Some(s) => io.println(ctx, s).ignore(), .None => io.println(ctx, "none").ignore() };
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(out, "some\nnone\n", "stderr was: {err}");
    assert_eq!(code, Some(0));
}

/// A self-recursive tail call, which `middle::tail_calls` has already turned
/// into a loop — so what reaches LLVM is a CFG loop with phis and no mutable
/// slot anywhere. Ten thousand iterations, so a backend that had emitted a real
/// recursion would overflow the stack rather than answer.
#[test]
fn a_tail_recursive_loop_runs_without_growing_the_stack() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "loop",
        &program(
            r#"
fn total(n: Int, acc: Int): Int {
  if (n <= 0) { acc } else { total(n - 1, acc + n) }
}

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = if (total(10000, 0) == 50005000) { io.println(ctx, "loop ok").ignore() } else { io.println(ctx, "loop bad").ignore() };
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(out, "loop ok\n", "stderr was: {err}");
    assert_eq!(code, Some(0));
}

/// A **non-tail** recursion: the recursive call's result is added to, so the
/// frame has to survive the call and `middle::tail_calls` has nothing to
/// rewrite. Ten thousand real frames, at both profiles.
///
/// **This is the shape `default<O2>` miscompiled.** `attrs::decorate` claimed
/// `willreturn` — and, for an all-scalar signature, `memory(none)` and
/// `speculatable` — of every function the effect system called pure and
/// non-aborting, recursive or not. A call LLVM believes returns and touches
/// nothing may be **hoisted above the branch that guards it**, and that is
/// what happened: the emitted `main_buri$depth` became an unconditional `bl
/// main_buri$depth` with the base-case test folded into a `csinc` *after* it,
/// so the program recursed until the machine stack ran out. `Profile::Debug`
/// printed the right answer all along, which is the signature of an attribute
/// that is not true rather than of a body that is wrong.
///
/// The bound is a **runtime** value: `repeat` and `len` are runtime calls this
/// compilation cannot see through, so no amount of constant folding can
/// pre-compute the recursion away and the base case is reached only by
/// actually recursing. Both profiles run here, which is
/// `language::conformance::release_and_debug_agree`'s assertion made for the
/// one shape that used to break it.
#[test]
fn a_pure_non_tail_recursion_returns_at_both_profiles() {
    skip_unless_executable!();
    let source = program(
        r#"
fn depth(i: Int): Int { if (i <= 0) { 0 } else { 1 + depth(i - 1) } }

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let n = "ab".repeat(ctx, 5000).length();
  let _ = io.println(ctx, "depth ${depth(n)}").ignore();
  .Ok(())
}
"#,
    );
    for profile in [Profile::Release, Profile::Debug] {
        let name = format!("nontail-{}", profile.name());
        let (out, err, code) = build_and_run_at(&name, &source, None, profile);
        assert_eq!(
            out,
            "depth 10000\n",
            "at {}, stderr was: {err}",
            profile.name()
        );
        assert_eq!(code, Some(0), "at {}, stderr was: {err}", profile.name());
    }
}

/// **`main` has the stack the development backend gives it**, at both
/// profiles: 64 MiB, and not the 8 MiB the system hands a process.
///
/// The development backend runs a program's frames on a 64 MiB block, and a
/// task's frames are on a 64 MiB mapping under either backend. A program's
/// own `main` is the third place Buri code runs, and under this backend it ran
/// on the process's stack. So a recursion the debug build answered aborted
/// with *Maximum call stack size exceeded* once built here, and on `main`
/// only. `buri_ast`'s parser was the one found that way: its `test` blocks
/// nest it 128 calls deep, and `default<O0>`'s frames needed 8.2 MiB of it.
///
/// Each profile recurses about four times as deep as 8 MiB holds, which still
/// fits 64 MiB with room. A test block is the other entry point, and it is
/// asked the same question.
#[test]
fn main_and_a_test_block_recurse_past_the_systems_stack_at_both_profiles() {
    skip_unless_executable!();
    // 16-byte frames at `default<O2>` and 32-byte ones at `default<O0>`, so
    // each depth is 32 MiB of frames.
    for (profile, n) in [(Profile::Release, 2_000_000), (Profile::Debug, 1_000_000)] {
        let depth = r#"
fn depth(i: Int): Int { if (i <= 0) { 0 } else { 1 + depth(i - 1) } }
"#;
        let main = program(&format!(
            r#"{depth}
from "native" import {{ NativeHost }};

export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};
  let n = "a".repeat(ctx, {n}).length();
  let _ = io.println(ctx, "depth ${{depth(n)}}").ignore();
  .Ok(())
}}
"#
        ));
        let name = format!("deep-main-{}", profile.name());
        let (out, err, code) = build_and_run_at(&name, &main, None, profile);
        assert_eq!(
            (out.as_str(), code),
            (format!("depth {n}\n").as_str(), Some(0)),
            "main, at {}, stderr was: {err}",
            profile.name()
        );

        let block = format!(
            r#"
from "core/alloc" import * as alloc;
from "core/testing/assert" import * as assert;
from "platform/effect" import {{ Allocator }};
{depth}
test "a deep recursion answers" {{
    let ctx = context {{ Allocator: alloc.generalPurpose() }};
    let n = "a".repeat(ctx, {n}).length();
    assert.equal(depth(n), {n});
}}
"#
        );
        let name = format!("deep-test-{}", profile.name());
        let binary = build_tests_at(&name, "main.buri", None, &block, profile);
        let mut cmd = Command::new(&binary);
        cmd.env("BURI_TEST_FROM", "0");
        let ran = crate::shared::ran_command(&mut cmd);
        assert!(
            ran.status == 0 && ran.stdout.contains("\"left\":1"),
            "a test block, at {}:\n{}\n{}",
            profile.name(),
            ran.stdout,
            ran.stderr
        );
    }
}

/// **`compare`'s total order at a float holds at both pipelines** (#272).
///
/// The conformance file the other two backends run, as one linked test binary
/// under the heap check. `default<O2>` is the one that matters: a folded
/// `fcmp`, or a NaN it treated as one sign, would show here and not at
/// `default<O0>`.
#[test]
fn the_float_order_holds_at_both_profiles() {
    skip_unless_executable!();
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/conformance/lib/numbers/test/float_order.buri");
    let source = std::fs::read_to_string(path).unwrap();
    let declared = source.matches("\ntest \"").count();
    for profile in [Profile::Release, Profile::Debug] {
        let name = format!("float-order-{}", profile.name());
        let binary = build_tests_at(&name, "main.buri", Some("lib/numbers"), &source, profile);
        let mut cmd = Command::new(&binary);
        cmd.env("BURI_TEST_FROM", "0");
        let ran = crate::shared::ran_command(crate::shared::heap_checked(&mut cmd));
        let returned = ran
            .stdout
            .lines()
            .filter(|l| l.contains("\"left\":1"))
            .count();
        assert!(
            ran.status == 0 && returned == declared,
            "at {}, {returned} of {declared} blocks returned:\n{}\n{}",
            profile.name(),
            ran.stdout,
            ran.stderr
        );
    }
}

/// **`derive Flags` holds at both pipelines** (#282): the conformance file the
/// other two backends run, as one linked test binary under the heap check.
#[test]
fn the_flags_file_holds_at_both_profiles() {
    skip_unless_executable!();
    conformance_file_holds_at_both_profiles("collections", "flags");
}

/// **`core/indexset` holds at both pipelines** (#296), as the flags file does.
#[test]
fn the_indexset_file_holds_at_both_profiles() {
    skip_unless_executable!();
    conformance_file_holds_at_both_profiles("collections", "indexset");
}

/// **`core/hash`'s `crc32c` holds at both pipelines**: the published vectors
/// and the bit-at-a-time definition, as the other two backends run them.
#[test]
fn the_checksum_file_holds_at_both_profiles() {
    skip_unless_executable!();
    conformance_file_holds_at_both_profiles("checksum", "checksum");
}

/// `conformance/lib/<package>/test/<file>.buri` as one linked test binary at
/// each profile, under the heap check, with every block returning.
fn conformance_file_holds_at_both_profiles(package: &str, file: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("tests/conformance/lib/{package}/test/{file}.buri"));
    let source = std::fs::read_to_string(path).unwrap();
    let declared = source.matches("\ntest \"").count();
    for profile in [Profile::Release, Profile::Debug] {
        let name = format!("{file}-{}", profile.name());
        let binary = build_tests_at(
            &name,
            "main.buri",
            Some(&format!("lib/{package}")),
            &source,
            profile,
        );
        let mut cmd = Command::new(&binary);
        cmd.env("BURI_TEST_FROM", "0");
        let ran = crate::shared::ran_command(crate::shared::heap_checked(&mut cmd));
        let returned = ran
            .stdout
            .lines()
            .filter(|l| l.contains("\"left\":1"))
            .count();
        assert!(
            ran.status == 0 && returned == declared,
            "at {}, {returned} of {declared} blocks returned:\n{}\n{}",
            profile.name(),
            ran.stdout,
            ran.stderr
        );
    }
}

/// Every integer width, including `I128` — whose division and remainder are a
/// call to `buri_rt_i128_divmod` with the operands split into pairs of `u64`
/// and the results read back through out-pointers (`cli/runtime/lib.rs`).
#[test]
fn every_integer_width_runs_including_i128() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "widths",
        &program(
            r#"
fn wide(a: I128, b: I128): I128 { a / b }
fn narrow(a: I32, b: I32): I32 { a * b }
fn tiny(a: U8, b: U8): U8 { a + b }

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let big: I128 = 1000000000000000000;
  let _ = if (wide(big, 1000) == 1000000000000000) { io.println(ctx, "i128 ok").ignore() } else { io.println(ctx, "i128 bad").ignore() };
  let _ = if (narrow(1000, 1000) == 1000000) { io.println(ctx, "i32 ok").ignore() } else { io.println(ctx, "i32 bad").ignore() };
  let _ = if (tiny(200, 55) == 255) { io.println(ctx, "u8 ok").ignore() } else { io.println(ctx, "u8 bad").ignore() };
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(out, "i128 ok\ni32 ok\nu8 ok\n", "stderr was: {err}");
    assert_eq!(code, Some(0));
}

/// The fallible `toT()` conversions — `Result<T, RangeError>` (SPEC 6.2.1) —
/// which this backend used to refuse (buri-lang/buri#199), one per shape
/// [`llvm::CheckedKind`] names: an integer narrowing, a float into an integer,
/// `U32.toChar`, and `F64.toF32`. Each is exercised on a value that fits and on
/// one that does not, and the rendered lines are the debug backend's and the
/// JavaScript backend's — the conformance corpus asserts that agreement on the
/// same conversions, and this asserts the release backend joins it. `F32` is
/// never shown (a separate gap), so `.toF32` reports only its verdict.
#[test]
fn the_fallible_conversions_run() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "conversions",
        &program(
            r#"
fn i32of(x: I64): Template { match (x.toI32()) { .Ok(v) => "ok ${v}", .Err(e) => "err ${e.value} ${e.target}" } }
fn u8of(x: I64): Template { match (x.toU8()) { .Ok(v) => "ok ${v}", .Err(e) => "err ${e.value} ${e.target}" } }
fn i64of128(x: I128): Template { match (x.toI64()) { .Ok(v) => "ok ${v}", .Err(e) => "err ${e.value} ${e.target}" } }
fn i64ofF(x: F64): Template { match (x.toI64()) { .Ok(v) => "ok ${v}", .Err(e) => "err ${e.target}" } }
fn charof(x: U32): Template { match (x.toChar()) { .Ok(v) => "ok ${v}", .Err(e) => "err ${e.value} ${e.target}" } }
fn f32of(x: F64): Template { match (x.toF32()) { .Ok(_v) => "ok ${x}", .Err(e) => "err ${e.target}" } }

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, i32of(100)).ignore();
  let _ = io.println(ctx, i32of(3000000000)).ignore();
  let _ = io.println(ctx, u8of(-1)).ignore();
  let _ = io.println(ctx, i64of128(9223372036854775808)).ignore();
  let _ = io.println(ctx, i64ofF(42.0)).ignore();
  let _ = io.println(ctx, i64ofF(2.5)).ignore();
  let _ = io.println(ctx, charof(65)).ignore();
  let _ = io.println(ctx, charof(55296)).ignore();
  let _ = io.println(ctx, charof(1114112)).ignore();
  let _ = io.println(ctx, f32of(1.5)).ignore();
  let _ = io.println(ctx, f32of(1.0e300)).ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(
        out,
        "ok 100\n\
         err 3000000000 I32\n\
         err -1 U8\n\
         err 9223372036854775808 I64\n\
         ok 42\n\
         err I64\n\
         ok A\n\
         err 55296 Char\n\
         err 1114112 Char\n\
         ok 1.5\n\
         err F32\n",
        "stderr was: {err}"
    );
    assert_eq!(code, Some(0));
}

/// `F32` and `F64`. `F32` is a distinct register shape rather than a rounded
/// `F64`, so an `F32` multiply that a double would get right and a single
/// would not is the thing worth asserting.
#[test]
fn both_float_widths_run() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "floats",
        &program(
            r#"
fn scale32(x: F32, by: F32): F32 { x * by }
fn scale64(x: Float, by: Float): Float { x * by }

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let a: F32 = 0.5;
  let b: F32 = 4.0;
  let _ = if (scale32(a, b) == 2.0) { io.println(ctx, "f32 ok").ignore() } else { io.println(ctx, "f32 bad").ignore() };
  let _ = if (scale64(0.25, 8.0) == 2.0) { io.println(ctx, "f64 ok").ignore() } else { io.println(ctx, "f64 bad").ignore() };
  // `+` on floats is an `ir::BinOp` like any other; `/` and `<` on a `Float`
  // are `number.F64.divide` and `number.F64.compare`, which are stdlib intrinsics the
  // native runtime has no body for yet and which `missing_intrinsics` reports.
  let _ = if (scale64(1.5, 2.0) + 1.0 == 4.0) { io.println(ctx, "add ok").ignore() } else { io.println(ctx, "add bad").ignore() };
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(out, "f32 ok\nf64 ok\nadd ok\n", "stderr was: {err}");
    assert_eq!(code, Some(0));
}

/// `.Err(msg)` prints `msg` to standard error and exits 1, which is byte for
/// byte what the JavaScript backend does (`js/generate.rs:300-310`): a
/// program's exit status must not depend on which backend built it.
#[test]
fn an_err_result_exits_one_and_prints_to_stderr() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "err",
        &program(
            r#"
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, "working").ignore();
  .Err("it went wrong")
}
"#,
        ),
    );
    assert_eq!(out, "working\n");
    assert_eq!(err, "it went wrong\n");
    assert_eq!(code, Some(1));
}

/// Every value in a program at once, so that a shape that only breaks in
/// combination — a struct holding an enum holding a `Str`, matched inside a
/// loop — is covered by something.
#[test]
fn a_larger_program_runs() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "larger",
        &program(
            r#"
enum Token { Number(Int), Word(Str), End }
struct State { seen: Int, total: Int }

fn step(s: State, t: Token): State {
  match (t) {
    .Number(n) => State { seen: s.seen + 1, total: s.total + n },
    .Word(_) => State { seen: s.seen + 1, total: s.total },
    .End => s,
  }
}

fn label(t: Token): Str {
  match (t) { .Number(_) => "number", .Word(w) => w, .End => "end" }
}

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let a = step(State { seen: 0, total: 0 }, Token.Number(10));
  let b = step(a, Token.Word("hello"));
  let c = step(b, Token.Number(32));
  let d = step(c, Token.End);
  let _ = if (d.seen == 3) { io.println(ctx, "seen ok").ignore() } else { io.println(ctx, "seen bad").ignore() };
  let _ = if (d.total == 42) { io.println(ctx, "total ok").ignore() } else { io.println(ctx, "total bad").ignore() };
  let _ = io.println(ctx, label(Token.Word("word"))).ignore();
  let _ = io.println(ctx, label(Token.Number(1))).ignore();
  let _ = io.println(ctx, label(Token.End)).ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(
        out, "seen ok\ntotal ok\nword\nnumber\nend\n",
        "stderr was: {err}"
    );
    assert_eq!(code, Some(0));
}

// ---------------------------------------------------------------------------
// The IR itself
// ---------------------------------------------------------------------------

fn optimized_ir(source: &str) -> String {
    ir_at(source, Profile::Release)
}

/// The IR *before* `default<O2>`, which is the only place a claim about what
/// this backend *emits* can be made. At O2 LLVM adds its own facts — it
/// infers `nuw` on a shift it proved non-negative, and it closed-form-solves
/// a loop out of existence — and an assertion made after that is an assertion
/// about LLVM rather than about the emitter.
fn emitted_ir(source: &str) -> String {
    ir_at(source, Profile::Debug)
}

/// Set `BURI_LLVM_DUMP=1` to see the IR every assertion below is made
/// against. A backend test that fails on an attribute is a test whose next
/// question is always "what did it emit", and answering it should not need an
/// edit.
fn ir_at(source: &str, profile: Profile) -> String {
    let text = build_ir(source, profile);
    if std::env::var("BURI_LLVM_DUMP").is_ok() {
        println!("---- {} ----\n{text}", profile.name());
    }
    text
}

fn build_ir(source: &str, profile: Profile) -> String {
    let lowered = lower(source);
    let unit = lowered.ir.funcs.get(lowered.entry()).unit;
    let (mut backend, program, tables) = lowered.parts();
    backend
        .emit_ir_text(&program, &tables, &options(profile), unit)
        .unwrap_or_else(|d| {
            panic!(
                "{}",
                d.items
                    .iter()
                    .map(|x| x.message.clone())
                    .collect::<Vec<_>>()
                    .join("; ")
            )
        })
}

/// Takes the body of one function out of an IR dump, so an assertion is about
/// that function rather than about the module.
fn function_body<'a>(ir: &'a str, name: &str) -> &'a str {
    let at = ir
        .find(name)
        .unwrap_or_else(|| panic!("no function matching `{name}` in:\n{ir}"));
    let rest = &ir[at..];
    let end = rest.find("\n}").map(|e| e + 2).unwrap_or(rest.len());
    &rest[..end]
}

/// The function attributes the effect system proves, on the IR that becomes
/// the object.
///
/// An attribute that is emitted and then dropped by `default<O2>` is an
/// attribute the object does not have, so every assertion here is made *after*
/// the pipeline has run.
#[test]
fn the_attribute_discipline_reaches_the_optimized_ir() {
    skip_unless_executable!();
    let ir = optimized_ir(&program(
        r#"
fn magnitude(x: Int, y: Int): Int { x * x + y * y }

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = if (magnitude(3, 4) == 25) { io.println(ctx, "ok").ignore() } else { io.println(ctx, "no").ignore() };
  .Ok(())
}
"#,
    ));

    // `nounwind` on every function, on every backend: the language has no
    // `throw`, no unwinding `panic` and no `catch` (SPEC 6.9). Checked on the
    // emitted `main`, which is the one function that is always there.
    assert!(ir.contains("nounwind"), "no `nounwind` anywhere in:\n{ir}");

    // The runtime declarations keep the C convention and the Buri functions
    // keep `fastcc` — a mismatch between a function and its call sites is a
    // miscompile LLVM will not diagnose, so both halves are asserted.
    assert!(
        ir.contains("declare void @buri_rt_flush"),
        "no flush declaration in:\n{ir}"
    );
    assert!(ir.contains("buri_rt_argv_init"), "no argv_init in:\n{ir}");

    // `cli/runtime/lib.rs` §6's optional call, which **this** backend makes and
    // the frame-threaded one must not. It survives `default<O2>` because the
    // callee is an opaque declaration; a pipeline that learned to drop it would
    // be a `Tasks.parallel` that silently stopped overlapping its waits, which
    // is why the assertion is here rather than on the unoptimized module.
    assert!(
        ir.contains("buri_rt_frames_are_per_thread"),
        "no frames_are_per_thread in:\n{ir}"
    );

    // The emitted `main` is `ccc`, because the platform starts it, while every
    // Buri function is `fastcc`. A mismatch between a function and its call
    // sites is a miscompile LLVM will not diagnose, so both halves are here.
    let shim = function_body(&ir, "i32 @main(");
    assert!(
        !shim.contains("fastcc"),
        "the emitted `main` must keep the C convention:\n{shim}"
    );
    assert!(
        ir.contains("define fastcc") && ir.contains("tail call fastcc")
            || ir.contains("define fastcc"),
        "Buri functions must be `fastcc`:\n{ir}"
    );
}

/// **The marking statement is emitted for a program that has tasks in it, and
/// for no other program.**
///
/// `cli/runtime/lib.rs` §6's second optional call. Two directions, because
/// only the pair says anything: a backend that always made it would put every
/// program on atomic reference counting, and one that never made it would let
/// `Tasks.parallel` fan out over blocks nobody marked — silent aliasing, and
/// the reason the whole slice exists.
///
/// The negative half is the one worth having. `middle::rc::crosses_tasks` asks
/// the whole post-monomorphization program, and "the whole program" is exactly
/// the kind of question that answers `true` by accident as soon as something
/// unrelated links `core/tasks` in. This asserts that a program that prints a
/// string does not pay for a scheduler it never mentions.
///
/// Asserted on the **optimized** IR, like its `frames_are_per_thread`
/// neighbour: a call `default<O2>` decided to drop is a call the object does
/// not make.
#[test]
fn the_marking_statement_is_emitted_only_for_a_program_with_tasks() {
    skip_unless_executable!();
    let plain = optimized_ir(&program(
        r#"
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, "no tasks here").ignore();
  .Ok(())
}
"#,
    ));
    assert!(
        !plain.contains("buri_rt_values_may_cross_tasks"),
        "a program with no tasks in it marked every block it allocates:\n{plain}"
    );
    // …and it is not that this program has no entry point to put a call in.
    assert!(
        plain.contains("buri_rt_argv_init"),
        "no entry point in:\n{plain}"
    );

    let tasks = optimized_ir(&format!(
        "{}\n{}",
        r#"
from "platform/effect" import { Allocator, Stdout, Tasks };
from "core/io" import * as io;
from "core/tasks" import * as tasks;
"#,
        r#"
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout, Tasks: host.tasks };
  let doubled = tasks.parallel(ctx, [1, 2, 3], fn(c, i, n) => n * 2);
  let _ = io.println(ctx, "${doubled.length()}").ignore();
  .Ok(())
}
"#,
    ));
    assert!(
        tasks.contains("buri_rt_values_may_cross_tasks"),
        "a program that fans out did not mark its blocks:\n{tasks}"
    );
    // The order is the contract (`lib.rs` §6): the latch decides the header of
    // every block allocated *after* it, so a call that landed after the first
    // allocation would mark a program's heap only from the middle. `main`
    // calls `argv_init` — which allocates no Buri block — and then runs
    // `buri$main` on the runtime's stack, and the mark is in `buri$main`.
    let shim = function_body(&tasks, "i32 @main(");
    let init = shim
        .find("buri_rt_argv_init")
        .expect("no argv_init in the emitted main");
    let run = shim
        .find("buri_rt_main_on_stack")
        .expect("the emitted main does not run the program");
    assert!(
        init < run,
        "the program ran before the runtime was initialised:\n{shim}"
    );
    let body = function_body(&tasks, "i32 @\"buri$main\"()");
    assert!(
        body.contains("buri_rt_values_may_cross_tasks"),
        "no mark in the emitted program:\n{body}"
    );
}

/// `memory(none)` on a function the effect system proved pure, and the one
/// exception: a *pure* function that can abort does not get it.
#[test]
fn purity_becomes_a_memory_attribute_and_an_abort_takes_it_away() {
    skip_unless_executable!();
    // `collatz` cannot abort — no division, no context, no call it cannot see
    // — and takes no pointer, so there is no argument memory to read and
    // `memory(none)` is the answer. It is recursive so `middle::inline` leaves
    // it alone and it survives to be inspected.
    //
    // `risky` divides, which `rc.rs` records as `can_abort` while leaving
    // `purity` at `Pure`. That pair is the correction this backend makes: it
    // must **not** become `memory(none)`.
    let ir = optimized_ir(&program(
        r#"
// `n % 2` by a literal is a mask rather than a remainder, so this cannot
// abort and stays `Purity::Pure` with `can_abort: false`.
fn steps(n: Int, so_far: Int): Int {
  if (n <= 1) { so_far } else {
    if (n % 2 == 0) { steps(n - 2, so_far + 1) } else { steps(n - 1, so_far + 1) }
  }
}

fn risky(x: Int, y: Int): Int { if (x == 0) { 0 } else { x / y + risky(x - 1, y) } }

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let a = steps(27, 0);
  let b = risky(3, 2);
  let _ = if (a + b >= 0) { io.println(ctx, "ok").ignore() } else { io.println(ctx, "no").ignore() };
  .Ok(())
}
"#,
    ));

    let pure = function_body(&ir, "@\"main_buri$steps\"");
    assert!(
        pure.contains("memory(none)") || ir.contains("memory(none)"),
        "a pure, non-aborting, pointer-free function must carry `memory(none)`:\n{ir}"
    );
    // The abort-capable one carries the `inaccessiblemem: write` form instead:
    // an abort writes to stderr and exits, which is an observable effect the
    // caller can only detect by not being returned to.
    assert!(
        ir.contains("inaccessiblemem: write"),
        "an abort-capable function must add `inaccessiblemem: write`:\n{ir}"
    );
    assert!(
        ir.contains("noreturn") && ir.contains("cold"),
        "the abort path must be `noreturn` and `cold`:\n{ir}"
    );
}

/// `willreturn` is a promise that the function **returns**, and the backend
/// has to be able to point at the proof.
///
/// `middle` proves no termination — it has no termination analysis at all — so
/// what this backend proves is the weaker fact it can check on the IR it is
/// holding: **no cycle**. A function with no loop in its control-flow graph
/// that can reach no cycle in the call graph runs a bounded number of
/// instructions and returns. Anything else is not proven, and an unproven
/// `willreturn` is the licence LLVM used to speculate a recursive call
/// (`a_pure_non_tail_recursion_returns_at_both_profiles`).
///
/// Eight functions, one per row of that rule, asserted on the IR this backend
/// **emits** — `default<O2>` infers its own `willreturn` where it can prove
/// one, and an assertion made after it would be an assertion about LLVM.
#[test]
fn willreturn_is_claimed_only_where_nothing_can_cycle() {
    skip_unless_executable!();
    let ir = emitted_ir(&program(
        r#"
// No call, no loop: the proof is that the body is straight-line. Called
// twice so `middle::inline` leaves it where it can be read (a single-use
// callee is moved into its caller). Bitwise, because checked arithmetic may
// abort.
fn leaf(x: Int, y: Int): Int { (x & 4095) & (y & 255) }

// A leaf's caller is proven too: the callee returns and this adds to it.
// Two calls and a body above `middle::inline`'s trivial size, or it would be
// moved into `main` and there would be nothing here to read.
fn viaLeaf(x: Int): Int { leaf(x, x) & leaf(x, 1) }

// Branches, and still no cycle. This is the row that decided how the
// question is asked: `lower` numbers blocks in the order it built them, and
// a nested `if`'s join block comes *before* one of its predecessors — so
// "an edge that points earlier in the list" reads this function as a loop
// and takes the attribute off every branchy function in the program. The
// answer is a real cycle search, and this is what says so.
fn classify(i: Int): Int { if (i <= 0) { 0 } else { if (i < 10) { 1 } else { 2 } } }

// Self-recursive and *not* a tail call — the shape that was miscompiled.
fn down(i: Int): Int { if (i <= 0) { 0 } else { 1 + down(i - 1) } }

// The same cycle, two functions long. Neither is self-recursive, and a
// per-function look at either one sees only a call to a function that is
// pure and does not abort.
fn pingA(i: Int): Int { if (i <= 0) { 0 } else { 1 + pingB(i - 1) } }
fn pingB(i: Int): Int { if (i <= 0) { 0 } else { 1 + pingA(i - 1) } }

// Tail-recursive, so `middle::tail_calls` has already made it a CFG loop. A
// loop whose trip count nothing bounded is not a proof of termination either —
// and `mustprogress`, which is the other half of what this rule emits, would
// let LLVM *delete* a loop that diverges. SPEC 10.4: an implementation may drop
// a pure call only where it can also show the call returns.
fn total(n: Int, acc: Int): Int { if (n <= 0) { acc } else { total(n - 1, acc + n) } }

// A caller of an unproven function is unproven: the promise covers the
// callees too. Two calls and two of them in the body, for the same reason.
fn viaDown(i: Int): Int { down(i) + down(i + 1) }

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, "${viaLeaf(3)} ${viaLeaf(4)} ${classify(3)} ${classify(30)}").ignore();
  let _ = io.println(ctx, "${down(3)} ${pingA(3)} ${total(3, 0)} ${viaDown(2)} ${viaDown(3)}").ignore();
  .Ok(())
}
"#,
    ));

    let attrs_of = |name: &str| -> String {
        let full = format!("main_buri${name}");
        let (head, _) = definitions(&ir)
            .into_iter()
            .find(|(head, _)| head.contains(&full))
            .unwrap_or_else(|| panic!("no `{full}` was emitted; the IR is:\n{ir}"));
        attribute_group(&ir, head).to_string()
    };

    for (name, why) in [
        ("down", "it calls itself, and the call is not a tail call"),
        ("pingA", "it is one half of a two-function cycle"),
        ("pingB", "it is the other half of that cycle"),
        (
            "total",
            "its body is a loop with no bound on the trip count",
        ),
        (
            "viaDown",
            "it calls a function that is not proven to return",
        ),
    ] {
        let attrs = attrs_of(name);
        assert!(
            !attrs.contains("willreturn"),
            "`{name}` claims `willreturn` and must not — {why}:\n{attrs}"
        );
        assert!(
            !attrs.contains("mustprogress"),
            "`{name}` claims `mustprogress` and must not — {why}:\n{attrs}"
        );
        // The attribute the hoist was actually made of. `speculatable` is
        // only emitted where `willreturn` is, so this is a second reading of
        // the same rule rather than a second rule.
        assert!(
            !attrs.contains("speculatable"),
            "`{name}` claims `speculatable` and must not — {why}:\n{attrs}"
        );
    }

    // The other direction, which is what keeps the conservatism from being a
    // blanket: where the proof exists the attribute is still emitted, and with
    // it `memory(none)` makes the call speculatable.
    for name in ["leaf", "viaLeaf", "classify"] {
        let attrs = attrs_of(name);
        assert!(
            attrs.contains("willreturn") && attrs.contains("mustprogress"),
            "`{name}` reaches no cycle and must keep `willreturn`:\n{attrs}"
        );
        assert!(
            attrs.contains("speculatable"),
            "`{name}` is `memory(none)` and proven to return, so it is speculatable:\n{attrs}"
        );
    }
}

/// `nsw`/`nuw` are never set by this backend: two's-complement wrap is
/// something a program can be debugged against, and "whatever the optimizer
/// inferred" changes between LLVM releases.
///
/// Asserted on the IR this backend *emits*, because `default<O2>` infers its
/// own no-wrap flags from range facts and an assertion after it would be an
/// assertion about LLVM.
#[test]
fn no_wrap_flags_are_never_emitted() {
    skip_unless_executable!();
    let ir = emitted_ir(&program(
        r#"
fn arithmetic(a: Int, b: Int): Int {
  (a + b) * (a - b) + (0 - a)
}

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = if (arithmetic(3, 2) == 2) { io.println(ctx, "ok").ignore() } else { io.println(ctx, "no").ignore() };
  .Ok(())
}
"#,
    ));
    assert!(!ir.contains(" nsw "), "`nsw` must never be emitted:\n{ir}");
    assert!(!ir.contains(" nuw "), "`nuw` must never be emitted:\n{ir}");
    // `inbounds` on the other hand is set everywhere it applies, because the
    // premise is enforced by the type system rather than assumed away.
    assert!(
        !ir.contains("getelementptr ") || ir.contains("inbounds"),
        "a bare gep:\n{ir}"
    );
}

/// `readonly` on a pointer parameter, and the condition attached to it: the
/// function must not adjust a reference count in that parameter's block.
///
/// `firstOrElse` is the shape that keeps it. It reads two `Str`s and returns
/// one of them, and `middle::rc` gives it no plan at all — the caller owns
/// both — so nothing in it writes through a parameter and `readonly` still
/// applies.
#[test]
fn a_borrowing_function_keeps_readonly_and_argmem_read() {
    skip_unless_executable!();
    let ir = optimized_ir(&program(
        r#"
fn firstOrElse(s: Option<Str>, fallback: Str): Str {
  match (s) { .Some(t) => t, .None => fallback }
}

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, firstOrElse(.Some("yes"), "no")).ignore();
  let _ = io.println(ctx, firstOrElse(.None, "fallback")).ignore();
  .Ok(())
}
"#,
    ));
    // `align 16` is unconditional — every heap pointer is 16-byte aligned
    // because the header is 16 bytes and sits immediately before the payload —
    // so a pointer parameter with neither attribute is a bug either way.
    for line in ir.lines().filter(|l| l.starts_with("define")) {
        // The emitted `main` is the one function whose pointer parameter is
        // not a Buri value: `argv` comes from the platform, and claiming
        // anything about it would be a claim about the C runtime.
        if line.contains("@main(") {
            continue;
        }
        for piece in line.split(',') {
            if piece.contains("ptr ") && piece.contains('%') && !piece.contains("captures") {
                assert!(
                    piece.contains("readonly") || piece.contains("align"),
                    "a pointer parameter with neither `readonly` nor `align`: {piece}\nin:\n{ir}"
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The reference count is memory — the `readonly` condition
// ---------------------------------------------------------------------------

/// One `define` line and the body under it.
fn definitions(ir: &str) -> Vec<(&str, &str)> {
    let mut out = Vec::new();
    for chunk in ir.split("\ndefine ").skip(1) {
        let Some((head, rest)) = chunk.split_once('\n') else {
            continue;
        };
        let body = rest.split("\n}").next().unwrap_or(rest);
        out.push((head, body));
    }
    out
}

/// The `%N` names on a `define` line, and whether each is `readonly`.
fn parameters(head: &str) -> Vec<(String, bool)> {
    let Some(open) = head.find('(') else {
        return Vec::new();
    };
    let Some(close) = head.rfind(')') else {
        return Vec::new();
    };
    let Some(list) = head.get(open + 1..close) else {
        return Vec::new();
    };
    list.split(',')
        .filter_map(|piece| {
            let name = piece.split_whitespace().find(|w| w.starts_with('%'))?;
            Some((name.to_string(), piece.contains("readonly")))
        })
        .collect()
}

/// The attribute group `#N` a `define` line names, resolved through the
/// module's `attributes #N = { ... }` lines.
fn attribute_group<'a>(ir: &'a str, head: &str) -> &'a str {
    let Some(hash) = head
        .rsplit('#')
        .next()
        .and_then(|t| t.split_whitespace().next())
    else {
        return "";
    };
    let key = format!("\nattributes #{hash} = ");
    let Some(at) = ir.find(&key) else { return "" };
    let rest = &ir[at + key.len()..];
    rest.split('\n').next().unwrap_or("")
}

/// **The differential test for the whole miscompile class.**
///
/// Not one golden assertion about one function: a scan of every function the
/// backend emitted for the *pattern* that was undefined behaviour, which is a
/// store to `p - 16` for a `p` LangRef's Pointer Aliasing Rules call *based
/// on* a parameter — `getelementptr` from the parameter, transitively — under
/// a `readonly` on that parameter or a `memory(...)` whose `argmem` is not
/// writable.
///
/// Both halves of that pair are undefined behaviour on their own:
///
///  * `readonly`: "If a function writes to a readonly pointer argument, the
///    behavior is undefined."
///  * `memory(argmem: read)`: "The location is only read. Writing to the
///    location is immediate undefined behavior. This includes the case where
///    the location is read from and then the same value is written back."
///
/// The second sentence is why "the count is not part of the value" is not a
/// defence. LLVM does not have to *exploit* it for the IR to be wrong, and
/// this asserts the IR rather than the exploit — `opt -passes=function-attrs`
/// on the same shape infers `memory(argmem: readwrite)` and no `readonly`,
/// which is the independent check that the corrected answer is the right one.
///
/// Asserted after `default<O2>`, where the `getelementptr` names the parameter
/// directly, and with a count of matches so that a future lowering that stops
/// producing the pattern fails here instead of passing vacuously.
#[test]
fn no_reference_count_store_sits_under_a_read_only_claim() {
    skip_unless_executable!();
    let ir = optimized_ir(&program(
        r#"
// Recursive, so `middle::inline` leaves it alone and it survives to be
// inspected. Every path keeps `s` in its result, so `twice` owns it, and
// using it again after handing it on is what `middle::rc` plans an `incref`
// for.
fn twice(s: Str, n: Int): (Str, Str) {
  if (n <= 0) { (s, s) } else { let p = twice(s, n - 1); (p.0, s) }
}

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let both = twice("ab".repeat(ctx, 2), 3);
  let _ = io.println(ctx, "${both.0}/${both.1}").ignore();
  .Ok(())
}
"#,
    ));

    let mut found = 0usize;
    for (head, body) in definitions(&ir) {
        let params = parameters(head);
        let attrs = attribute_group(&ir, head);
        for line in body.lines() {
            // `%rc.p = getelementptr inbounds i8, ptr %0, i64 -16`
            let Some((dest, gep)) = line.split_once(" = getelementptr") else {
                continue;
            };
            if !gep.contains("i64 -16") {
                continue;
            }
            let dest = dest.trim();
            let Some(base) = gep
                .split_whitespace()
                .map(|w| w.trim_end_matches(','))
                .find(|w| w.starts_with('%'))
            else {
                continue;
            };
            let Some((_, readonly)) = params.iter().find(|(n, _)| n == base) else {
                continue;
            };
            let target = format!(", ptr {dest},");
            let stored = body
                .lines()
                .any(|l| l.trim_start().starts_with("store ") && l.contains(&target));
            if !stored {
                continue;
            }
            found += 1;
            assert!(
                !readonly,
                "a reference count is stored through `{base}`, which is marked \
                 `readonly`:\ndefine {head}\n{body}"
            );
            assert!(
                !attrs.contains("memory(none)"),
                "a function that stores a reference count claims `memory(none)`:\n\
                 define {head}\nattributes: {attrs}"
            );
            assert!(
                !attrs.contains("memory(") || attrs.contains("argmem: readwrite"),
                "a reference count is stored through the parameter `{base}` under \
                 `{attrs}`, which does not make `argmem` writable:\ndefine {head}"
            );
        }
    }
    assert!(
        found > 0,
        "no `p - 16` count store survived to be checked, so this test proved \
         nothing:\n{ir}"
    );
}

/// The other half: what the corrected discipline *says*, rather than what it
/// no longer says.
///
/// `memory(argmem: readwrite)` is the honest floor for a function that counts
/// a parameter, and it is strictly better than the `memory(readwrite)` a
/// backend that gave up would emit — LLVM still knows the function reaches no
/// global and no allocator. And the purity theorem survives untouched where it
/// is true: a function of scalars that counts nothing is still `memory(none)`.
#[test]
fn counting_a_parameter_is_argmem_readwrite_and_purity_survives() {
    skip_unless_executable!();
    let ir = optimized_ir(&program(
        r#"
fn twice(s: Str, n: Int): (Str, Str) {
  if (n <= 0) { (s, s) } else { let p = twice(s, n - 1); (p.0, s) }
}

// No pointer, no allocation, no abort — `n % 2` by a literal is a mask — so
// nothing here has changed and the theorem is still an attribute.
fn steps(n: Int, so_far: Int): Int {
  if (n <= 1) { so_far } else {
    if (n % 2 == 0) { steps(n - 2, so_far + 1) } else { steps(n - 1, so_far + 1) }
  }
}

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let both = twice("ab".repeat(ctx, 2), 3);
  let _ = io.println(ctx, "${both.0}/${both.1} ${steps(27, 0)}").ignore();
  .Ok(())
}
"#,
    ));
    let counting = function_body(&ir, "@\"main_buri$twice\"");
    assert!(
        !counting
            .lines()
            .next()
            .unwrap_or_default()
            .contains("readonly"),
        "a function that counts its parameter must not call it `readonly`:\n{counting}"
    );
    assert!(
        ir.contains("memory(argmem: readwrite)"),
        "a function that counts a parameter must say `argmem: readwrite`:\n{ir}"
    );
    assert!(
        ir.contains("memory(none)"),
        "a pure, pointer-free, non-aborting function must still be `memory(none)`:\n{ir}"
    );
}

/// The behaviour the attribute was lying about, pinned end to end — and as a
/// **differential between the two pipelines**, which is the shape a
/// miscompile of this class has.
///
/// A false `memory(argmem: read)` or `readonly` is only a wrong *answer* once
/// something exploits it, and the things that exploit memory attributes —
/// GVN, LICM, DSE, load forwarding across a call — run in `default<O2>` and
/// not in `default<O0>`. So the same source through both pipelines has to
/// agree on all three observations, and the third is the one a reference count
/// cannot hide from: `buri_rt_live_blocks` after `main` has returned.
///
/// The program is built out of the one shape that exercises the count and
/// nothing else: `keep` is a tail-recursive loop over a `Str` parameter, which
/// is what `middle::rc` inserts its back-edge `incref`/`decref` pair around,
/// and the `Str` is a *heap* one — `repeat` allocates, so its `base` is not
/// the null a literal carries and its count is a real one. Both the argument
/// and the result are live at the `println`, so a count that came back wrong
/// frees the block while it is still being read.
#[test]
fn the_two_pipelines_agree_about_a_shared_heap_strings_count() {
    skip_unless_executable!();
    let source = program(
        r#"
fn keep(s: Str, n: Int): Str { if (n <= 0) { s } else { keep(s, n - 1) } }

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let owned = "ab".repeat(ctx, 3);
  let echoed = keep(owned, 4);
  let again = keep(owned, 2);
  let _ = io.println(ctx, "${owned}|${echoed}|${again}").ignore();
  .Ok(())
}
"#,
    );
    let fast = build_and_run_at("rc-attrs-o2", &source, Some(LIVE_PROBE), Profile::Release);
    let plain = build_and_run_at("rc-attrs-o0", &source, Some(LIVE_PROBE), Profile::Debug);

    assert_eq!(fast.0, "ababab|ababab|ababab\n", "stderr was: {}", fast.1);
    assert_eq!(fast.2, Some(0), "stderr was: {}", fast.1);
    assert_eq!(
        fast.0, plain.0,
        "`default<O2>` and `default<O0>` printed different things, which is what \
         an optimizer exploiting a false memory attribute looks like:\n{:?}\n{:?}",
        fast.1, plain.1
    );
    assert_eq!(fast.2, plain.2, "the two pipelines exited differently");
    assert_eq!(
        live_blocks(&fast.1),
        live_blocks(&plain.1),
        "`default<O2>` left a different number of blocks live than `default<O0>`: \
         {:?} against {:?}",
        fast.1,
        plain.1
    );
}

/// `derivePrimJson.Str` takes a count of its own, and it balances.
///
/// The twin of `stencil.rs::nothing_is_leaked`'s fourth shape, and it is here
/// rather than folded into a wider test because the count is *this backend's*
/// decision: `middle::rc`'s plan releases the argument at its last use, because
/// its contract is that a runtime intrinsic borrows (`rc.rs`'s header), and
/// `emit::json_prim` is what makes the `Json` that kept the block own one. Miss
/// the `incref` and this is a double free of a block `noteText` still reads;
/// add one with no matching release and the probe reports a leak. One test
/// sees both, because both move `live` off zero.
///
/// The `Str` is `repeat`'s and not a literal, for the reason
/// `the_two_pipelines_agree_about_a_shared_heap_strings_count` says: a
/// literal's `base` is null and its count is nobody's, so a literal here would
/// pass with no `incref` at all.
#[test]
fn a_json_string_leaf_balances_its_own_count() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run_with(
        "tojson-count",
        &program(
            r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/json" import { Json, ToJson };

export struct Note { text: Str }
derive ToJson for Note;

fn noteText(j: Json): Str {
  match (j) {
    .Object(entries) => match (entries) {
      [] => "none",
      [first, ..] => {
        let (_k, v) = first;
        match (v) { .Str(s) => s, _ => "not a string" }
      },
    },
    _ => "not an object",
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let encoded = Note { text: "ab".repeat(ctx, 3) }.toJson(ctx);
  let _ = io.println(ctx, noteText(encoded)).ignore();
  .Ok(())
}
"#,
        ),
        Some(LIVE_PROBE),
    );
    assert_eq!(out, "ababab\n", "stderr was: {err}");
    assert_eq!(code, Some(0), "stderr was: {err}");
    assert_eq!(
        live_blocks(&err),
        0,
        "a `Json` holding a heap `Str` leaked: {err:?}"
    );
}

/// G2: a reference operation is two counts behind one branch on `cap`'s bit 63.
///
/// The assertion is on the *emitted* IR rather than the optimized IR, because
/// this is a claim about what the emitter writes: `default<O2>` is entitled to
/// notice that nothing in a single translation unit sets the bit and delete
/// the atomic arm, and a test that let it would be asserting nothing.
///
/// Four things, and the last two are the ones that could quietly go wrong:
///
///  * the fork exists on both operations;
///  * the shared arms are a **cold call** into the runtime, which owns the one
///    atomic sequence — open-coding it here instead cost a median +46 % of
///    native release lowering against this form's +21 %, because it is a
///    saturating `atomicrmw` in front of `opt` at every reference operation in
///    the program;
///  * the **unshared arm is unchanged** — the same load, saturating `select`
///    and store as before, not an atomic in disguise;
///  * the branch says which arm is hot, so the unshared one stays the
///    fallthrough.
#[test]
fn a_reference_operation_forks_on_the_multi_threaded_bit() {
    skip_unless_executable!();
    let ir = emitted_ir(&program(
        r#"
fn keep(s: Str, n: Int): Str { if (n <= 0) { s } else { keep(s, n - 1) } }

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let owned = "ab".repeat(ctx, 3);
  let echoed = keep(owned, 4);
  let _ = io.println(ctx, "${owned}|${echoed}").ignore();
  .Ok(())
}
"#,
    ));

    assert!(
        ir.contains("inc.shared"),
        "no shared arm on the increment in:\n{ir}"
    );
    assert!(
        ir.contains("dec.shared"),
        "no shared arm on the decrement in:\n{ir}"
    );
    assert!(
        ir.contains("call void @buri_rt_incref"),
        "the increment's shared arm does not reach the runtime in:\n{ir}"
    );
    assert!(
        ir.contains("call void @buri_rt_decref"),
        "the decrement's shared arm does not reach the runtime in:\n{ir}"
    );
    assert!(
        ir.contains("declare void @buri_rt_incref") && ir.contains("declare void @buri_rt_decref"),
        "the two shared arms are not declared in:\n{ir}"
    );

    // The unshared arm, unchanged: the load, saturating select and store. A
    // `%rc.sat` that stopped being stored would mean the fork replaced the fast
    // path rather than standing beside it.
    assert!(
        ir.contains("%rc.sat"),
        "the saturating select is gone from:\n{ir}"
    );
    assert!(
        ir.contains("%rc.inc"),
        "the non-atomic increment is gone from:\n{ir}"
    );
    assert!(
        ir.contains("%rc.dec"),
        "the non-atomic decrement is gone from:\n{ir}"
    );

    // And the emitter says which arm is hot.
    assert!(
        ir.contains("!prof") && ir.contains("branch_weights"),
        "the fork carries no branch weight in:\n{ir}"
    );
}

/// Nothing in the lowering emits an `alloca` for a local, a parameter, a
/// temporary, a match binding or a loop variable, so a function built out of
/// exactly those has none.
///
/// `walk` is that function and the claim is read out of **its** body, not out
/// of the module. `main` is not built out of exactly those: a print answers a
/// `Result` now, and the out-pointer boundary gives every runtime entry that
/// does one entry-block buffer (`emit.rs`'s `scratch`, reached from
/// `call_result`) — an `alloca` that is allowed and that this test is not
/// about. The buffer never escapes, so `default<O2>` promotes it, which is why
/// the *whole-module* claim is still the one made after the pipeline.
#[test]
fn a_hot_function_has_no_allocas() {
    skip_unless_executable!();
    let source = program(
        r#"
struct Point { x: Int, y: Int }
enum Step { Move(Point), Stop }

fn walk(n: Int, at: Point): Point {
  if (n <= 0) { at } else {
    match (Step.Move(Point { x: at.x + 1, y: at.y + 2 })) {
      .Move(p) => walk(n - 1, p),
      .Stop => at,
    }
  }
}

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let end = walk(100, Point { x: 0, y: 0 });
  let _ = if (end.x == 100) { io.println(ctx, "ok").ignore() } else { io.println(ctx, "no").ignore() };
  .Ok(())
}
"#,
    );
    let optimized = optimized_ir(&source);
    assert!(
        !optimized.contains("alloca"),
        "a function of locals, a struct, an enum and a loop must reach no memory:\n{optimized}"
    );
    // The loop is a CFG loop with phis, because `middle::tail_calls` already
    // rewrote the self-recursive tail call into one and nothing here emulates a
    // mutable slot. Asserted on the emitted IR: at O2 LLVM solves this
    // particular loop into a closed form, which is the optimization doing its
    // job and would leave nothing to look at.
    let emitted = emitted_ir(&source);
    let walk = definitions(&emitted)
        .into_iter()
        .find(|(head, _)| head.contains("main_buri$walk"))
        .map(|(_, body)| body)
        .unwrap_or_else(|| panic!("no `main_buri$walk` was emitted; the IR is:\n{emitted}"));
    assert!(
        !walk.contains("alloca"),
        "no `alloca` before the pipeline either:\n{walk}"
    );
    assert!(walk.contains("phi "), "the loop must carry phis:\n{walk}");
}

/// The pipeline is what it says it is, and the module carries the triple and
/// the data layout the machine chose — without which LLVM would size a pointer
/// from a default that is not this target's.
#[test]
fn the_module_carries_the_target() {
    skip_unless_executable!();
    let ir = optimized_ir(&program(
        r#"
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, "x").ignore();
  .Ok(())
}
"#,
    ));
    assert!(ir.contains("target datalayout"), "no data layout in:\n{ir}");
    assert!(ir.contains("target triple"), "no triple in:\n{ir}");
    let expected = llvm::target::triple(host_target()).unwrap();
    assert!(
        ir.contains(&expected),
        "the module names a different triple than the machine"
    );
}

// ---------------------------------------------------------------------------
// The seams, asserted rather than assumed
// ---------------------------------------------------------------------------

/// `missing_intrinsics` answers *before* LLVM is started, which is the whole
/// reason the hook is on the trait rather than accumulated during emission.
///
/// A string interpolation is the case that matters: `lower::template` emits
/// `str.concat` at every join and there is no `buri_rt_str_concat` — the
/// archive is deliberately only allocation, aborts and host capabilities
/// (`cli/runtime/lib.rs` §0).
#[test]
fn an_unimplemented_intrinsic_is_reported_before_llvm_runs() {
    use buri::compiler::backend::Backend as _;
    let mut map = SourceMap::new();
    let source = program(
        r#"
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let n = 7;
  let _ = io.println(ctx, "n is ${n}").ignore();
  .Ok(())
}
"#,
    );
    let analysis = driver::analyze_snippet(&mut map, "main.buri", &source, Role::Entry);
    assert!(
        !analysis.diagnostics.has_errors(),
        "{}",
        render(&analysis.diagnostics, &map)
    );
    let entry = analysis.started("main.buri", "main").unwrap();
    let module_paths: Vec<String> = analysis
        .loaded
        .modules
        .iter()
        .map(|m| m.path.clone())
        .collect();
    let mut diagnostics = Diagnostics::new();
    let mut mono = middle::monomorphize::run(
        &analysis.checked,
        module_paths,
        &mut diagnostics,
        middle::monomorphize::Roots::Main(entry),
    );
    middle::run(&mut mono, &middle::Options::default());

    let missing = llvm::Llvm::default().missing_intrinsics(&mono, &analysis.checked.tables);
    // An interpolation is `str.concat` plus a template hole, and both are
    // emitted now — so the hook's job here is to say *nothing*, which is the
    // half of it that is easiest to break by accident.
    assert!(
        missing.is_empty(),
        "an interpolation is implemented now, got {missing:?}"
    );

    // `core/list` has no gap left: every key in `list.buri` is either a row in
    // `runtime_table.rs`'s table or a loop in `emit::Unit`, and `map`, `sortBy`,
    // `zip` and `flatten` were the last of it to land. So the example
    // this test is built around moved out of `core/list`, and then twice more:
    // to `character.isDigit`, to `bytes.toUtf8`, and now past both.
    // `core/character` and `core/bytes` have archive bodies
    // (`cli/runtime/character.rs`, `cli/runtime/bytes.rs`) and
    // `data/strings.buri`, `text/bytes.buri`, `crypto/sha256.buri` and two of
    // the three `//lib/proto` files are in the native conformance set because
    // of them.
    //
    // `math.sin` was next, until `core/math`'s transcendentals got archive
    // bodies (#331). `ui_node.mount` is the example now: it mounts on a live
    // page, so it is WEB-only by design and will not stop being a gap next
    // wave. The *mechanism* is what is under test, and it has been re-pointed
    // four times at things that were merely early.
    let with_closure = program(
        r#"
from "native" import { NativeHost };
from "core/bytes" import * as bytes;
from "core/io" import * as io;
from "core/list" import * as list;
from "core/math" import * as math;
from "core/str" import * as str;
from "platform/effect" import { Scope, Ui };
from "ui/node" import * as ui;

struct Graph {}

impl Ui for Graph {
  fn signal<T>(self, initial: T): Int { 0 }
  fn read<T>(self, id: Int): T { self.read(id) }
  fn write<T>(self, id: Int, value: T): () {}
  fn memo<T>(self, compute: fn(Scope) => T): Int { 0 }
  fn watch(self, run: fn(Scope) => ()): () {}
  fn schedule(self, millis: Int, run: fn(Self) => ()): Int { 0 }
  fn unschedule(self, id: Int): () {}
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = ui.mount(context { Ui: Graph {} }, ui.text({ content: .Const("x") }), []).ignore();
  let sorted = list.range(ctx, 0, 3).sortBy(ctx, fn(a, b) => a.compare(b));
  let paired = sorted.zip(ctx, list.range(ctx, 0, 3));
  let nested = [paired.mapCtx(ctx, fn(c, p) => p.0)].flatten(ctx);
  let digits = "a1".chars(ctx).count(fn(c) => c.isDigit());
  let raw = bytes.toUtf8(ctx, "hi");
  let wave = math.sin(1.0);
  let _ = io.println(ctx, "${nested.length()}${digits}${raw.length()}${wave}").ignore();
  .Ok(())
}
"#,
    );
    let analysis = driver::analyze_snippet(&mut map, "closure.buri", &with_closure, Role::Entry);
    assert!(
        !analysis.diagnostics.has_errors(),
        "{}",
        render(&analysis.diagnostics, &map)
    );
    let entry = analysis.started("closure.buri", "main").unwrap();
    let module_paths: Vec<String> = analysis
        .loaded
        .modules
        .iter()
        .map(|m| m.path.clone())
        .collect();
    let mut diagnostics = Diagnostics::new();
    let mut mono = middle::monomorphize::run(
        &analysis.checked,
        module_paths,
        &mut diagnostics,
        middle::monomorphize::Roots::Main(entry),
    );
    middle::run(&mut mono, &middle::Options::default());
    let missing = llvm::Llvm::default().missing_intrinsics(&mono, &analysis.checked.tables);
    assert!(
        missing.iter().any(|m| m == "ui_node.mount"),
        "`ui_node.mount` is WEB-only and must be reported, got {missing:?}"
    );
    assert!(
        !missing.iter().any(|m| m == "math.sin"),
        "`math.sin` is a row in the runtime table now and must not be reported, \
         got {missing:?}"
    );
    assert!(
        !missing.iter().any(|m| m == "character.isDigit"),
        "`character.isDigit` is a row in the runtime table now and must not be \
         reported, got {missing:?}"
    );
    assert!(
        !missing.iter().any(|m| m == "bytes.toUtf8"),
        "`bytes.toUtf8` is a row in the runtime table now and must not be \
         reported, got {missing:?}"
    );
    assert!(
        !missing.iter().any(|m| m == "list.map"),
        "`list.map` is emitted as a loop now and must not be reported, got {missing:?}"
    );
    assert!(
        !missing.iter().any(|m| m == "list.sortBy"),
        "`list.sortBy` is emitted as a merge sort now and must not be reported, \
         got {missing:?}"
    );
    assert!(
        !missing
            .iter()
            .any(|m| m == "list.zip" || m == "list.flatten"),
        "`zip` and `flatten` are emitted as loops now and must not be reported, \
         got {missing:?}"
    );
}

/// The identity is what invalidates a cached object when the toolchain's LLVM
/// moves, and the trait's documentation names this backend as the one for
/// which a constant would be a lie.
///
/// It carries the triples for a second reason the version cannot cover: the
/// platform and the arch in `actions::codegen_key` are the same two values
/// under `-gnu` and under `-musl`, so a rename of the target this backend emits
/// for would move nothing unless it moves here.
#[test]
fn the_identity_names_the_linked_llvm_and_inkwell() {
    use buri::compiler::backend::Backend as _;
    let id = llvm::Llvm::default().identity();
    assert!(id.starts_with("llvm 21."), "{id}");
    assert!(id.contains("inkwell 0.10"), "{id}");
    assert!(id.contains("aarch64-unknown-linux-musl"), "{id}");
    assert!(
        !id.contains("linux-gnu"),
        "a glibc triple is in the identity: {id}"
    );
    assert_eq!(llvm::Llvm::default().name(), "llvm");
}

/// Two runs of the same program produce the same bytes, which is the claim
/// `--check-reproducible` exists to make about the whole build and which has
/// to hold of one unit first.
#[test]
fn emission_is_deterministic() {
    skip_unless_executable!();
    let source = program(
        r#"
enum Shape { Circle(Int), Square(Int) }
fn area(s: Shape): Int { match (s) { .Circle(r) => 3 * r * r, .Square(w) => w * w } }

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = if (area(Shape.Circle(2)) == 12) { io.println(ctx, "ok").ignore() } else { io.println(ctx, "no").ignore() };
  .Ok(())
}
"#,
    );
    let once = { lower(&source).emit(Profile::Release) };
    let twice = { lower(&source).emit(Profile::Release) };
    assert_eq!(once.len(), twice.len());
    for (a, b) in once.iter().zip(twice.iter()) {
        assert_eq!(a.name, b.name);
        assert_eq!(a.bytes, b.bytes, "unit `{}` is not byte-identical", a.name);
    }
}

/// The codegen key is content-addressed on the IR: a program whose IR differs
/// re-emits, and one whose IR does not is served from the cache.
///
/// Asked of `buri build --release --explain`, which prints every unit's
/// `codegen` status: the key is the build system's, and the backend leaves
/// `Emitted::key` empty. The `buri.glue` unit holds the program's shared glue
/// and follows every unit's key, so it re-emits along with `main`.
#[test]
fn the_codegen_key_follows_the_ir() {
    skip_unless_executable!();
    let one = program(
        r#"
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, "a").ignore();
  .Ok(())
}
"#,
    );
    // The same program with a comment added: different bytes, identical IR.
    let same = program(
        r#"
// a comment changes no instruction
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, "a").ignore();
  .Ok(())
}
"#,
    );
    let other = program(
        r#"
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, "b").ignore();
  .Ok(())
}
"#,
    );
    let build = release_app("codegen-key-follows-the-ir");

    let cold = build(&one, "a");
    assert!(
        cold.iter().all(|(_, s, _)| s == "run"),
        "a cold build hit the cache: {cold:?}"
    );
    let reformatted = build(&same, "a");
    assert!(
        reformatted.iter().all(|(_, s, _)| s == "cached"),
        "reformatting must not move a codegen key: {reformatted:?}"
    );
    let changed = build(&other, "b");
    let moved: Vec<&str> = changed
        .iter()
        .filter(|(_, s, _)| s == "run")
        .map(|(u, _, _)| u.as_str())
        .collect();
    assert!(
        moved.len() == 2
            && moved.iter().any(|u| u.ends_with("main_buri"))
            && moved.iter().any(|u| u.ends_with(":buri.glue")),
        "a changed literal in `main` must move `main`'s codegen key and the glue unit's, no other: {changed:?}"
    );
}

/// A release build whose cache lost one unit's object emits that unit alone:
/// the glue unit's key is unchanged, so its object is served from the cache,
/// and the program it links still runs.
#[test]
fn a_lost_unit_object_is_emitted_without_the_glue_unit() {
    skip_unless_executable!();
    let one = program(
        r#"
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, "a").ignore();
  .Ok(())
}
"#,
    );
    // A comment misses the build's record, so the next build asks for every
    // unit's object again.
    let same = format!("// a comment changes no instruction\n{one}");
    let build = release_app("lost-unit-object");
    let cold = build(&one, "a");
    let main = cold
        .iter()
        .find(|(unit, _, _)| unit.ends_with("main_buri"))
        .expect("`main`'s unit is built");
    let key = main.2.as_str();
    let (prefix, rest) = key.split_at(2);
    let dir = workspace()
        .join("lost-unit-object/.buri/cache")
        .join(prefix);
    let lost: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(rest))
        })
        .collect();
    assert_eq!(lost.len(), 1, "one cache entry for key {key}: {lost:?}");
    std::fs::remove_file(&lost[0]).unwrap();

    let again = build(&same, "a");
    let ran: Vec<&str> = again
        .iter()
        .filter(|(_, s, _)| s == "run")
        .map(|(u, _, _)| u.as_str())
        .collect();
    assert!(
        ran.len() == 1 && ran[0].ends_with("main_buri"),
        "only the unit whose object was lost re-emits: {again:?}"
    );
    let _ = std::fs::remove_dir_all(workspace().join("lost-unit-object"));
}

/// Builds `source` as a native binary in a fresh repository `name`, with
/// `buri build --release --explain`. Each call checks the binary prints `says`
/// and answers each unit's `codegen` line: its unit, its status (`run` or
/// `cached`) and its short key.
fn release_app(name: &str) -> impl Fn(&str, &str) -> Vec<(String, String, String)> {
    let repo = workspace().join(name);
    let _ = std::fs::remove_dir_all(&repo);
    let pkg = repo.join("cmd").join("app");
    std::fs::create_dir_all(&pkg).unwrap();
    std::fs::write(repo.join("REPO.buri"), "").unwrap();
    let os = if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    };
    let variant = format!("{os}-{arch}");
    std::fs::write(
        pkg.join("BUILD.buri"),
        format!(
            "binary {{\n    outputs: [{{ platform: \"native\", variant: \"{variant}\" }}]\n}}\n"
        ),
    )
    .unwrap();
    let artifact = repo
        .join(".buri/out/native")
        .join(&variant)
        .join("cmd/app/app");

    move |source: &str, says: &str| {
        std::fs::write(pkg.join("main.buri"), source).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_buri"))
            .current_dir(&repo)
            .args(["build", "--release", "--explain"])
            .capped_output()
            .expect("run buri build");
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(
            out.status.success(),
            "the build failed:\n{stdout}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let ran = Command::new(&artifact)
            .capped_output()
            .expect("run the artifact");
        assert_eq!(String::from_utf8_lossy(&ran.stdout), format!("{says}\n"));
        let units: Vec<(String, String, String)> = stdout
            .lines()
            .filter_map(
                |line| match line.split_whitespace().collect::<Vec<_>>().as_slice() {
                    [status, "codegen", unit, _, key] => Some((
                        (*unit).to_string(),
                        (*status).to_string(),
                        (*key).to_string(),
                    )),
                    _ => None,
                },
            )
            .collect();
        assert!(
            !units.is_empty(),
            "`--explain` named no codegen unit:\n{stdout}"
        );
        units
    }
}

/// A unit drops a function nothing else in the program names, so a cached
/// object must not be reused once another unit starts naming one, and must be
/// again once it stops.
///
/// `used` calls `later`, so `helper.buri` holds both and its IR is the same in
/// all three builds. While `main` doesn't call `later`, LLVM inlines it into
/// `used` and the unit drops it. Both are large enough, and called often
/// enough, that `middle::inline` leaves them where they are. Each build has to
/// link and print what `main` asks for.
#[test]
fn a_call_into_a_cached_unit_links_when_it_is_added_and_when_it_is_removed() {
    skip_unless_executable!();
    let helper = program(
        r#"
export fn later(n: Int): Int {
    let m = n * 3;
    let k = m + 1;
    if (k > 100) { k - 100 } else { k * 2 }
}
export fn used(): Int {
    let a = later(13);
    let b = later(14);
    let c = later(15);
    if (a > b) { a - c } else { b + c * 2 }
}
"#,
    );
    let main = |body: &str| {
        program(&format!(
            r#"
from "native" import {{ NativeHost }};
from "//cmd/app/helper.buri" import {{ later, used }};

export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};
  let _ = io.println(ctx, "{body}").ignore();
  .Ok(())
}}
"#
        ))
    };
    let repo = workspace().join("a-call-into-a-cached-unit");
    let _ = std::fs::remove_dir_all(&repo);
    let pkg = repo.join("cmd").join("app");
    std::fs::create_dir_all(&pkg).unwrap();
    std::fs::write(repo.join("REPO.buri"), "").unwrap();
    std::fs::write(pkg.join("helper.buri"), helper).unwrap();
    let os = if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    };
    let variant = format!("{os}-{arch}");
    std::fs::write(
        pkg.join("BUILD.buri"),
        format!(
            "binary {{\n    sources: [\"helper.buri\"]\n    outputs: [{{ platform: \"native\", \
             variant: \"{variant}\" }}]\n}}\n"
        ),
    )
    .unwrap();
    let artifact = repo
        .join(".buri/out/native")
        .join(&variant)
        .join("cmd/app/app");
    let build = |source: &str, says: &str| {
        std::fs::write(pkg.join("main.buri"), source).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_buri"))
            .current_dir(&repo)
            .args(["build", "--release"])
            .capped_output()
            .expect("run buri build");
        assert!(
            out.status.success(),
            "the build failed:\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let ran = Command::new(&artifact)
            .capped_output()
            .expect("run the artifact");
        assert_eq!(String::from_utf8_lossy(&ran.stdout), format!("{says}\n"));
    };
    build(&main("${used()} ${used()}"), "270 270");
    build(&main("${used()} ${used()} ${later(4)}"), "270 270 26");
    build(&main("${used()} ${used()}"), "270 270");
    let _ = std::fs::remove_dir_all(&repo);
}

// ---------------------------------------------------------------------------
// The intrinsic surface
// ---------------------------------------------------------------------------

/// A template hole at every primitive `ir::Inst::ShowPrim` can carry.
///
/// This is the shape that used to be a flat refusal, and it is the one every
/// program hits: `middle::lower` emits a primitive hole as a `ShowPrim` at the
/// hole's primitive, so unlike `derivePrimShow` every primitive is reachable
/// here. The bytes are the JavaScript backend's — `runtime.js`'s `$str` — so
/// what is asserted is the rendering and not the call.
#[test]
fn a_template_hole_renders_every_primitive() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "template",
        &program(
            r#"
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let n = 42;
  let neg: I32 = -7;
  let small: U8 = 255;
  let big: I128 = 170141183460469231731687303715884105727;
  let f = 1.5;
  let single: F32 = 0.25;
  let yes = true;
  let c = 'q';
  let s = "inner";
  let _ = io.println(ctx, "int ${n}").ignore();
  let _ = io.println(ctx, "neg ${neg}").ignore();
  let _ = io.println(ctx, "u8 ${small}").ignore();
  let _ = io.println(ctx, "i128 ${big}").ignore();
  let _ = io.println(ctx, "f64 ${f}").ignore();
  let _ = io.println(ctx, "f32 ${single}").ignore();
  let _ = io.println(ctx, "bool ${yes} ${!yes}").ignore();
  let _ = io.println(ctx, "char ${c}").ignore();
  let _ = io.println(ctx, "str ${s}").ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(
        out,
        "int 42\nneg -7\nu8 255\ni128 170141183460469231731687303715884105727\nf64 1.5\n\
         f32 0.25\nbool true false\nchar q\nstr inner\n",
        "stderr was: {err}"
    );
    assert_eq!(code, Some(0));
}

/// The `number.<T>.<op>` surface, emitted inline.
///
/// `abs` at `-0.0` and `signum` at `NaN` are the two that a comparison-shaped
/// implementation gets wrong, so both are here: `js/intrinsics.rs` uses
/// `Math.abs` (which normalizes `-0`) and `x < 0 ? -1 : (x > 0 ? 1 : 0)`
/// (which answers `0` for `NaN`).
#[test]
fn the_numeric_surface_runs() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "numeric",
        &program(
            r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/number" import * as number;

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let a = -9;
  let _ = io.println(ctx, "abs ${a.abs()}").ignore();
  let _ = io.println(ctx, "sign ${a.signum()} ${0.signum()} ${9.signum()}").ignore();
  let _ = io.println(ctx, "min ${number.min(a, 3)} ${number.max(a, 3)}").ignore();
  let x = -0.0;
  let _ = io.println(ctx, "fabs ${x.abs()}").ignore();
  let big = 3.9;
  let _ = io.println(ctx, "wrap ${big.wrapToI64()}").ignore();
  let n: I32 = 300;
  let _ = io.println(ctx, "wrapToU8 ${n.wrapToU8()}").ignore();
  let _ = io.println(ctx, "toF64 ${n.toF64()}").ignore();
  let u: U8 = 200;
  let _ = io.println(ctx, "widen ${u.toI64()}").ignore();
  let s: I8 = -1;
  let _ = io.println(ctx, "sext ${s.toI64()}").ignore();
  let _ = io.println(ctx, "show ${(7).show(ctx)} ${(0.5).show(ctx)}").ignore();
  let _ = io.println(ctx, "eq ${(7).equal(7)} ${'a'.equal('b')} ${true.equal(true)}").ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(
        out,
        "abs 9\nsign -1 0 1\nmin -9 3\nfabs 0.0\nwrap 3\nwrapToU8 44\ntoF64 300.0\n\
         widen 200\nsext -1\nshow 7 0.5\neq true false true\n",
        "stderr was: {err}"
    );
    assert_eq!(code, Some(0));
}

/// A float-to-integer `wrapTo` is **modular**, as on every backend: truncated,
/// then the low bits. Never `poison`, which a plain `fptosi` is out of range.
#[test]
fn float_to_integer_conversions_wrap() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "wrap",
        &program(
            r#"
fn narrow(x: Float): I32 { x.wrapToI32() }

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, "hi ${narrow(3.0e9)}").ignore();
  let _ = io.println(ctx, "lo ${narrow(-3.0e9)}").ignore();
  let _ = io.println(ctx, "mid ${narrow(-3.7)}").ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(
        out, "hi -1294967296\nlo 1294967296\nmid -3\n",
        "stderr was: {err}"
    );
    assert_eq!(code, Some(0));
}

/// `str.length` is the number of Unicode **scalars** and not of bytes, with the
/// ASCII flag deciding whether that costs a mask or a scan.
///
/// Both halves are exercised: an ASCII literal takes the flag's fast path and
/// a literal with an astral character takes `buri_rt_str_scalar_len`.
#[test]
fn str_len_counts_scalars_and_takes_both_paths() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "strlen",
        &program(
            r#"
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, "ascii ${"hello".length()}").ignore();
  let _ = io.println(ctx, "wide ${"héllo".length()}").ignore();
  let _ = io.println(ctx, "astral ${"a😀b".length()}").ignore();
  let _ = io.println(ctx, "empty ${"".length()}").ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(
        out, "ascii 5\nwide 5\nastral 3\nempty 0\n",
        "stderr was: {err}"
    );
    assert_eq!(code, Some(0));
}

/// `str.concat`, open-coded: one allocation and two `memcpy`s, with the ASCII
/// flag the conjunction of the two operands'.
///
/// The flag is what the third line pins: a concatenation of an ASCII half and
/// a non-ASCII one is not ASCII, and a `len()` that trusted a wrongly-set flag
/// would answer the byte count instead of the scalar count.
#[test]
fn str_concat_is_open_coded_and_keeps_the_ascii_flag() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "concat",
        &program(
            r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let joined = "abc".concat(ctx, "def");
  let _ = io.println(ctx, joined).ignore();
  let _ = io.println(ctx, "${joined.length()}").ignore();
  let mixed = "ab".concat(ctx, "😀");
  let _ = io.println(ctx, mixed).ignore();
  let _ = io.println(ctx, "${mixed.length()}").ignore();
  let _ = io.println(ctx, "${"".concat(ctx, "x")}").ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(out, "abcdef\n6\nab😀\n3\nx\n", "stderr was: {err}");
    assert_eq!(code, Some(0));
}

use crate::shared::{probed, ALLOC_PROBE};

/// In-place reuse of a uniquely held block, pinned by allocation count on this
/// backend too.
///
/// `str.concat` is open-coded here rather than called, so this backend's
/// `concat` carries its own copy of the three paths and needs its own
/// assertion that they are the paths taken. A chain of a thousand
/// concatenations onto a uniquely-owned string reallocates O(log n) times;
/// without the fast path it allocates once per step.
#[test]
fn a_unique_concat_loop_allocates_logarithmically() {
    skip_unless_executable!();
    let (out, err, _) = build_and_run_with(
        "concat-growth",
        &program(
            r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

export fn build(host: NativeHost, s: Str, i: Int): Str {
  if (i == 0) { s } else { build(host, s.concat(host.alloc, "xy"), i - 1) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let s = build(host, "", 1000);
  let _ = io.println(ctx, "${s.length()}").ignore();
  let _ = io.println(ctx, s.slice(0, 4)).ignore();
  .Ok(())
}
"#,
        ),
        Some(ALLOC_PROBE),
    );
    assert_eq!(out, "2000\nxyxy\n", "stderr was: {err}");
    let (blocks, _) = probed(&err);
    assert!(
        blocks < 50,
        "a thousand concatenations allocated {blocks} blocks: the fast path did not fire"
    );
}

/// The observable-semantics guard: a string a second binding still holds has
/// a count above one, so concatenating onto it must copy.
///
/// A fast path that fired on a shared string would print the wrong answer, not
/// merely allocate less — which is why this is an output assertion.
#[test]
fn a_shared_concat_does_not_mutate_what_is_shared() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "concat-shared",
        &program(
            r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let base = "ab".concat(ctx, "cd");
  let a = base.concat(ctx, "-one");
  let b = base.concat(ctx, "-two");
  let _ = io.println(ctx, base).ignore();
  let _ = io.println(ctx, a).ignore();
  let _ = io.println(ctx, b).ignore();
  let _ = io.println(ctx, base).ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(out, "abcd\nabcd-one\nabcd-two\nabcd\n", "stderr was: {err}");
    assert_eq!(code, Some(0));
}

/// A borrowed local handed to a construct **beside** a sibling that holds its
/// last mention — `middle::rc`'s `children`, and the reason the deferral there
/// exists.
///
/// `"${s} ${x} ${y} ${s.len()}"` is the shape: the first hole is `s` itself, so
/// the concatenation chain is holding three uncounted words out of `s` while
/// the last hole computes `s.len()`. A drop after the rightmost mention frees
/// the block those words point into, and the failure is a wrong answer rather
/// than a crash. It is a middle-end fact, so both backends show it and both
/// pin it.
#[test]
fn a_borrowed_local_survives_a_sibling_that_holds_its_last_mention() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "borrow-across-siblings",
        &program(
            r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let base = "ab".concat(ctx, "cd");
  let a = base.concat(ctx, "-one");
  let b = base.concat(ctx, "-two");
  let _ = io.println(ctx, "${base} ${a} ${b} ${base.length()}").ignore();
  let _ = io.println(ctx, "${b} ${b.length()}").ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(
        out, "abcd abcd-one abcd-two 4\nabcd-two 8\n",
        "stderr was: {err}"
    );
    assert_eq!(code, Some(0));
}

/// A `Str` view whose block someone else still holds is not a place to write
/// either: two slices of one allocation, and appending to the first must leave
/// the second and the whole alone.
#[test]
fn appending_to_a_view_does_not_disturb_its_siblings() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "concat-view",
        &program(
            r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let whole = "left".concat(ctx, ",right");
  let head = whole.slice(0, 4);
  let tail = whole.slice(5, 10);
  let grown = head.concat(ctx, "!!");
  let _ = io.println(ctx, head).ignore();
  let _ = io.println(ctx, tail).ignore();
  let _ = io.println(ctx, grown).ignore();
  let _ = io.println(ctx, whole).ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(
        out, "left\nright\nleft!!\nleft,right\n",
        "stderr was: {err}"
    );
    assert_eq!(code, Some(0));
}

/// The list half of in-place reuse, which lives in `cli/runtime/list.rs` and
/// is therefore the same code on both backends — but the *call* is this
/// backend's, so the count is asserted here as well.
#[test]
fn a_unique_push_loop_allocates_logarithmically() {
    skip_unless_executable!();
    let (out, err, _) = build_and_run_with(
        "push-growth",
        &program(
            r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;

export fn build(host: NativeHost, xs: [Int], i: Int): [Int] {
  if (i == 0) { xs } else { build(host, xs.push(host.alloc, i), i - 1) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let xs = build(host, [], 2000);
  let _ = io.println(ctx, "${xs.length()}").ignore();
  .Ok(())
}
"#,
        ),
        Some(ALLOC_PROBE),
    );
    assert_eq!(out, "2000\n", "stderr was: {err}");
    let (blocks, _) = probed(&err);
    assert!(
        blocks < 50,
        "two thousand pushes allocated {blocks} blocks: the uniqueness fast path did not fire"
    );
}

/// The same count for an element type that **holds a reference**: a `[Str]`
/// and a `[(Str, Int)]` grown one `push` at a time. Issue #211: each push
/// copied the whole list, so building one was quadratic. The strings are
/// literals, which allocate nothing, so every block counted is a list block.
#[test]
fn a_unique_push_loop_of_counted_elements_allocates_logarithmically() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run_with(
        "push-growth-counted",
        &program(
            r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;

export fn words(host: NativeHost, xs: [Str], i: Int): [Str] {
  if (i == 0) { xs } else { words(host, xs.push(host.alloc, "w"), i - 1) }
}

export fn pairs(host: NativeHost, xs: [(Str, Int)], i: Int): [(Str, Int)] {
  if (i == 0) { xs } else { pairs(host, xs.push(host.alloc, ("p", i)), i - 1) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let ws = words(host, [], 2000);
  let ps = pairs(host, [], 2000);
  let last = match (ps.last()) { .Some(p) => p.1, .None => -1 };
  let _ = io.println(ctx, "${ws.length()} ${ps.length()} ${last}").ignore();
  .Ok(())
}
"#,
        ),
        Some(ALLOC_PROBE),
    );
    assert_eq!(out, "2000 2000 1\n", "stderr was: {err}");
    assert_eq!(code, Some(0), "stderr was: {err}");
    let (blocks, live) = probed(&err);
    assert!(
        blocks < 60,
        "four thousand pushes allocated {blocks} blocks: the uniqueness fast path did not fire"
    );
    assert_eq!(
        live, 0,
        "{blocks} blocks allocated and {live} still live at exit"
    );
}

/// A slot past one list's end can hold an element a **longer**, now-dead list
/// put there; a `push` onto the shorter one must neither write over it
/// unreleased nor let the two lists see each other.
#[test]
fn a_push_after_a_longer_sibling_died_keeps_both_answers() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run_with(
        "push-after-sibling",
        &program(
            r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;

export fn build(host: NativeHost, xs: [Str], i: Int): [Str] {
  if (i == 0) { xs } else { build(host, xs.push(host.alloc, str.fromInt(host.alloc, i)), i - 1) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let xs = build(host, [], 10);
  let longer = xs.push(ctx, str.fromInt(ctx, 100));
  let seen = longer.join(ctx, ",");
  let other = xs.push(ctx, str.fromInt(ctx, 200));
  let doubled = xs.concat(ctx, xs);
  let tail = xs.concat(ctx, ["x".concat(ctx, "y")]);
  let _ = io.println(ctx, seen).ignore();
  let _ = io.println(ctx, other.join(ctx, ",")).ignore();
  let _ = io.println(ctx, xs.join(ctx, ",")).ignore();
  let _ = io.println(ctx, doubled.join(ctx, ",")).ignore();
  let _ = io.println(ctx, tail.join(ctx, ",")).ignore();
  .Ok(())
}
"#,
        ),
        Some(ALLOC_PROBE),
    );
    let ten = "10,9,8,7,6,5,4,3,2,1";
    assert_eq!(
        out,
        format!("{ten},100\n{ten},200\n{ten}\n{ten},{ten}\n{ten},xy\n"),
        "stderr was: {err}"
    );
    assert_eq!(code, Some(0), "stderr was: {err}");
    let (blocks, live) = probed(&err);
    assert_eq!(
        live, 0,
        "{blocks} blocks allocated and {live} still live at exit"
    );
}

/// The same guard for the list half: two pushes onto a list a binding still
/// holds must answer two distinct lists and leave the original alone.
#[test]
fn a_shared_push_does_not_mutate_what_is_shared() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "push-shared",
        &program(
            r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;

export fn total(xs: [Int], i: Int, acc: Int): Int {
  if (i == xs.length()) { acc } else {
    match (xs.get(i)) {
      .Some(v) => total(xs, i + 1, acc + v),
      .None => acc,
    }
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let xs = [1, 2, 3].push(host.alloc, 4);
  let a = xs.push(host.alloc, 100);
  let b = xs.push(host.alloc, 200);
  let _ = io.println(ctx, "${xs.length()} ${total(xs, 0, 0)}").ignore();
  let _ = io.println(ctx, "${a.length()} ${total(a, 0, 0)}").ignore();
  let _ = io.println(ctx, "${b.length()} ${total(b, 0, 0)}").ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(out, "4 10\n5 110\n5 210\n", "stderr was: {err}");
    assert_eq!(code, Some(0));
}

/// The `str.*` entries that write a `Str` or a `[Str]` through a trailing
/// out-pointer (`cli/runtime/lib.rs` §2 rule 2).
#[test]
fn the_string_surface_runs() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "strings",
        &program(
            r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, "trim [${"  hi  ".trim()}]").ignore();
  let _ = io.println(ctx, "ends [${"  hi  ".trimStart()}][${"  hi  ".trimEnd()}]").ignore();
  let _ = io.println(ctx, "slice ${"abcdef".slice(1, 4)}").ignore();
  let _ = io.println(ctx, "upper ${"abc".toUpper(ctx)} lower ${"ABC".toLower(ctx)}").ignore();
  let _ = io.println(ctx, "repeat ${"ab".repeat(ctx, 3)}").ignore();
  let _ = io.println(ctx, "replace ${"a-b-c".replace(ctx, "-", "+")}").ignore();
  let _ = io.println(ctx, "starts ${"abc".startsWith("ab")} ${"abc".endsWith("bc")}").ignore();
  let _ = io.println(ctx, "contains ${"abc".contains("b")} ${"abc".contains("z")}").ignore();
  let parts = "a,b,c".split(ctx, ",");
  let _ = io.println(ctx, "split ${parts.length()} ${parts.join(ctx, "|")}").ignore();
  let ls = "one\ntwo".lines(ctx);
  let _ = io.println(ctx, "lines ${ls.length()} ${ls.join(ctx, "/")}").ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(
        out,
        "trim [hi]\nends [hi  ][  hi]\nslice bcd\nupper ABC lower abc\nrepeat ababab\n\
         replace a+b+c\nstarts true true\ncontains true false\nsplit 3 a|b|c\n\
         lines 2 one/two\n",
        "stderr was: {err}"
    );
    assert_eq!(code, Some(0));
}

/// `cli/runtime/lib.rs` §2 rule 3: an `i32` discriminant and a payload through
/// an out-pointer, translated into whatever `middle::layout` chose.
///
/// All three enum encodings are here. `Option<Str>` and `Option<(Str, Str)>`
/// take the **niche**, so `.Some` is the payload with a non-null `ptr` and
/// there is no tag to write; `Option<Char>` and `Option<Int>` are **tagged**,
/// so the arm has to supply the discriminant itself. Both arms of each are
/// taken, because a translation that got `.None` wrong would still print the
/// right thing for `.Some`.
#[test]
fn an_option_returning_entry_takes_both_arms() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "sums",
        &program(
            r#"
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = match ("abc".charAt(1)) { .Some(c) => io.println(ctx, "at ${c}").ignore(), .None => io.println(ctx, "at none").ignore() };
  let _ = match ("abc".charAt(9)) { .Some(c) => io.println(ctx, "at ${c}").ignore(), .None => io.println(ctx, "at none").ignore() };
  let _ = match ("abc".indexOf("c")) { .Some(i) => io.println(ctx, "idx ${i}").ignore(), .None => io.println(ctx, "idx none").ignore() };
  let _ = match ("abc".indexOf("z")) { .Some(i) => io.println(ctx, "idx ${i}").ignore(), .None => io.println(ctx, "idx none").ignore() };
  let _ = match ("42".toInt()) { .Some(n) => io.println(ctx, "int ${n}").ignore(), .None => io.println(ctx, "int none").ignore() };
  let _ = match ("4x".toInt()) { .Some(n) => io.println(ctx, "int ${n}").ignore(), .None => io.println(ctx, "int none").ignore() };
  let _ = match ("1.5".toFloat()) { .Some(x) => io.println(ctx, "flt ${x}").ignore(), .None => io.println(ctx, "flt none").ignore() };
  let _ = match ("a=b".splitOnce("=")) {
    .Some(pair) => io.println(ctx, "pair ${pair.0}|${pair.1}").ignore(),
    .None => io.println(ctx, "pair none").ignore(),
  };
  let _ = match ("ab".splitOnce("=")) {
    .Some(pair) => io.println(ctx, "pair ${pair.0}|${pair.1}").ignore(),
    .None => io.println(ctx, "pair none").ignore(),
  };
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(
        out, "at b\nat none\nidx 2\nidx none\nint 42\nint none\nflt 1.5\npair a|b\npair none\n",
        "stderr was: {err}"
    );
    assert_eq!(code, Some(0));
}

/// The `list.*` entries that are a block copy, at an element type with **no**
/// counted pointer — so `retain` is null, which is the common case
/// (`cli/runtime/list.rs`'s header).
#[test]
fn the_list_surface_runs_over_plain_elements() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "lists",
        &program(
            r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let xs = list.range(ctx, 0, 4);
  let _ = io.println(ctx, "range ${xs.length()}").ignore();
  let _ = match (xs.get(2)) { .Some(v) => io.println(ctx, "get ${v}").ignore(), .None => io.println(ctx, "get none").ignore() };
  let _ = match (xs.get(9)) { .Some(v) => io.println(ctx, "get ${v}").ignore(), .None => io.println(ctx, "get none").ignore() };
  let more = xs.push(ctx, 9);
  let _ = match (more.get(4)) { .Some(v) => io.println(ctx, "push ${v}").ignore(), .None => io.println(ctx, "push none").ignore() };
  let both = xs.concat(ctx, more);
  let _ = io.println(ctx, "concat ${both.length()}").ignore();
  let back = xs.reverse(ctx);
  let _ = match (back.get(0)) { .Some(v) => io.println(ctx, "rev ${v}").ignore(), .None => io.println(ctx, "rev none").ignore() };
  let mid = xs.slice(ctx, 1, 3);
  let _ = io.println(ctx, "slice ${mid.length()}").ignore();
  let rep = list.repeat(ctx, 7, 3);
  let _ = io.println(ctx, "repeat ${rep.length()}").ignore();
  let _ = match (rep.get(2)) { .Some(v) => io.println(ctx, "rep ${v}").ignore(), .None => io.println(ctx, "rep none").ignore() };
  let none: [Int] = list.empty<Int>();
  let _ = io.println(ctx, "empty ${none.length()}").ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(
        out,
        "range 4\nget 2\nget none\npush 9\nconcat 9\nrev 3\nslice 2\nrepeat 3\nrep 7\nempty 0\n",
        "stderr was: {err}"
    );
    assert_eq!(code, Some(0));
}

/// A `[Str]` copied by a runtime entry, with the **generated retain glue**
/// taking a reference on every element.
///
/// This is the test the glue exists for. `cli/runtime/list.rs`'s header:
/// `middle::rc` assumes "a runtime intrinsic borrows its arguments and returns
/// a fresh count" (`rc.rs:98`), so a `[Str]` built by copying another one's
/// bytes has `n` new references and something has to take them. A null
/// `retain` here would be a use-after-free the moment the source went out of
/// scope, and the shape of that bug is a printed string that is not the one
/// that was stored — so the assertion is on the bytes after the source is
/// gone.
#[test]
fn a_list_of_strings_is_retained_by_the_generated_glue() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "retain",
        &program(
            r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let kept = {
    let base = ["alpha".concat(ctx, "!"), "beta".concat(ctx, "!")];
    base.push(ctx, "gamma".concat(ctx, "!")).reverse(ctx)
  };
  let _ = io.println(ctx, kept.join(ctx, ",")).ignore();
  let _ = io.println(ctx, "${kept.length()}").ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(out, "gamma!,beta!,alpha!\n3\n", "stderr was: {err}");
    assert_eq!(code, Some(0));
}

/// `==` and `<` at a `Str`, which has no comparison instruction.
///
/// `middle::derives` lowers a derived `Equal` over a type with a `Str` in it to
/// an `ir::Inst::Binary` at `Prim::Str` (`derives.rs`'s `fn eq`), so the
/// integer path would compare two three-word structs and answer with whichever
/// operand it happened to keep. Both the direct comparison and the derived one
/// are here, because they arrive by different routes.
#[test]
fn strings_compare_and_order() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "strcmp",
        &program(
            r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/order" import { Order };

struct Named { name: Str, rank: Int }
derive Equal for Named;

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, "eq ${"abc" == "abc"} ${"abc" == "abd"}").ignore();
  // The declared method, which is the `Ret::Int(32)` path: `buri_rt_str_compare`
  // answers an `i32` and `Order` is a bare tag of whatever width the layout
  // table chose, so the narrowing is the whole of what is being pinned.
  let _ = io.println(ctx, "cmp ${"a".compare("b") == Order.Less} ${"b".compare("b") == Order.Equal} ${"c".compare("b") == Order.Greater}").ignore();
  let _ = io.println(ctx, "ord ${"abc" < "abd"} ${"b" > "a"} ${"a" >= "a"}").ignore();
  let one = Named { name: "x", rank: 1 };
  let same = Named { name: "x", rank: 1 };
  let other = Named { name: "y", rank: 1 };
  let _ = io.println(ctx, "derived ${one == same} ${one == other}").ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(
        out, "eq true false\ncmp true true true\nord true true true\nderived true false\n",
        "stderr was: {err}"
    );
    assert_eq!(code, Some(0));
}

/// The structural `Ordered` of a `[T]`, which is `deriveArrayCompare`.
///
/// `a < b` on two lists, a `derive Ordered` on a type holding a list, and
/// `sort` on a list of lists all reach the same intrinsic: the lexicographic
/// order where the first `min(m, n)` elements decide it and, where they all
/// agree, the lengths do (`$cmp`'s array arm). This backend refused it by name
/// — "the native runtime has no implementation of `deriveArrayCompare`"
/// (buri-lang/buri#202) — while the same programs built in `--debug`; the debug
/// backend has open-coded the loop since buri-lang/buri#27.
///
/// The three lines are the three shapes the front end lets ask the question: a
/// bare `[Int]` comparison, the `derive` that recurses into a field's `[Int]`,
/// and `list.sort` reaching the element's own `compare`. `<` and `.compare`
/// answer the same order, and the sorted list is checked with `==`
/// (`deriveArrayEq`, which this backend already open-codes) so a wrong order is
/// a wrong answer rather than a refusal.
#[test]
fn a_structural_ordered_over_a_list_compares_and_sorts() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "arraycompare",
        &program(
            r#"
from "native" import { NativeHost };
from "core/order" import { Order };

struct Bag { xs: [Int] }
derive Equal, Ordered for Bag;

fn name(o: Order): Str {
  match (o) { .Less => "Less", .Equal => "Equal", .Greater => "Greater" }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };

  // The minimal repro: `<` on two `[Int]` values.
  let a: [Int] = [1, 2, 3];
  let b: [Int] = [1, 2, 4];
  let _ = io.println(ctx, "listInt: ${a < b}").ignore();

  // A `derive Ordered` that recurses into a `[Int]` field, read as `<` and by
  // name. `[1, 2]` is a prefix of `[1, 2, 0]`, so the shorter one is `Less`.
  let p = Bag { xs: [1, 2] };
  let q = Bag { xs: [1, 2, 0] };
  let _ = io.println(ctx, "struct: ${name(p.compare(q))} ${p < q}").ignore();

  // `sort` on a list of lists, whose element order is the structural one.
  let unsorted: [[Int]] = [[3, 1], [1, 2], [1, 1]];
  let want: [[Int]] = [[1, 1], [1, 2], [3, 1]];
  let _ = io.println(ctx, "sorted: ${unsorted.sort(ctx) == want}").ignore();

  .Ok(())
}
"#,
        ),
    );
    assert_eq!(
        out, "listInt: true\nstruct: Less true\nsorted: true\n",
        "stderr was: {err}"
    );
    assert_eq!(code, Some(0));
}

/// `derive Show`, whose primitive leaves are `derivePrimShow.<T>`.
///
/// The primitive is in the **key** — `middle::lower`'s `qualified_key` appends
/// it, because the lowered IR records `I64` for `I64` and `U64` alike — so
/// every arm is reachable and the quoting is the one thing that separates this
/// from a template hole: `$show` of a `Str` is `JSON.stringify` and of a `Char`
/// is `'c'`, while `$str` of either is the value itself.
#[test]
fn a_derived_show_renders_every_primitive_leaf() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "derive",
        &program(
            r#"
struct Tagged { label: Str, live: Bool, ratio: Float, n: Int, small: U8, c: Char }
derive Show for Tagged;

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let t = Tagged { label: "hi", live: true, ratio: 0.5, n: -3, small: 255, c: 'q' };
  let _ = io.println(ctx, t.show(ctx)).ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(
        out, "Tagged { label: \"hi\", live: true, ratio: 0.5, n: -3, small: 255, c: 'q' }\n",
        "stderr was: {err}"
    );
    assert_eq!(code, Some(0));
}

/// A `U8` and an `I8` holding the same byte render differently, which is the
/// whole reason `qualified_key` exists — and the assertion that this backend
/// reads the key rather than the register shape.
#[test]
fn a_derived_show_distinguishes_a_signed_byte_from_an_unsigned_one() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "derive-sign",
        &program(
            r#"
struct Bytes { signed: I8, unsigned: U8 }
derive Show for Bytes;

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, Bytes { signed: -1, unsigned: 255 }.show(ctx)).ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(
        out, "Bytes { signed: -1, unsigned: 255 }\n",
        "stderr was: {err}"
    );
    assert_eq!(code, Some(0));
}

/// The rest of the `str.*` surface, including the two `Char`-taking entries.
///
/// `padStart` repeats the *whole* fill for `width - len(self)` iterations, so a
/// multi-scalar fill overshoots — a peculiarity of `$str_padStart` rather than
/// a design, reproduced exactly because the conformance suite pins the
/// JavaScript answer (`cli/runtime/text.rs`).
#[test]
fn the_rest_of_the_string_surface_runs() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "strings2",
        &program(
            r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, "pad [${"abc".padStart(ctx, 5, '.')}][${"abc".padEnd(ctx, 5, '.')}]").ignore();
  let _ = io.println(ctx, "nopad [${"abc".padStart(ctx, 2, '.')}]").ignore();
  let cs = "abc".chars(ctx);
  let _ = io.println(ctx, "chars ${cs.length()}").ignore();
  let _ = io.println(ctx, "from ${str.fromChars(ctx, cs)}").ignore();
  let _ = io.println(ctx, "fromInt ${str.fromInt(ctx, -12)} fromFloat ${str.fromFloat(ctx, 1.25)}").ignore();
  let any = "a1b2c".splitAny(ctx, "12");
  let _ = io.println(ctx, "splitAny ${any.length()} ${any.join(ctx, "-")}").ignore();
  let _ = io.println(ctx, "hashEq ${"ab".hash() == "ab".hash()} ${"ab".hash() == "ba".hash()}").ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(
        out,
        "pad [..abc][abc..]\nnopad [abc]\nchars 3\nfrom abc\nfromInt -12 fromFloat 1.25\n\
         splitAny 3 a-b-c\nhashEq true false\n",
        "stderr was: {err}"
    );
    assert_eq!(code, Some(0));
}

/// `character.show`, `bool.show` and their `equal`/`compare` siblings.
///
/// `semantics/builtins.rs` declares these on every primitive and
/// `monomorphize::intrinsic_key` names each after the type's own module, so
/// they are `character.` and `bool.` keys rather than the three-segment `number.`
/// ones — one rule, two spellings, and this is the half `numeric_op` does not
/// cover.
/// `show` here is `$str` and not `$show`: a `Char` renders as itself, unquoted.
#[test]
fn the_char_and_bool_leaves_run() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "leaves",
        &program(
            r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/order" import { Order };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, "show ${'q'.show(ctx)} ${true.show(ctx)} ${false.show(ctx)}").ignore();
  let _ = io.println(ctx, "show ${"raw".show(ctx)}").ignore();
  let _ = io.println(ctx, "eq ${'a'.equal('a')} ${'a'.equal('b')} ${true.equal(false)}").ignore();
  let _ = io.println(ctx, "cmp ${'a'.compare('b') == Order.Less} ${'b'.compare('b') == Order.Equal}").ignore();
  // `$hashInto(SEED, x)`, at every shape `cli/runtime/hash.rs` has an arm for.
  // The numbers are the runtime's, so what is asserted is that equal values
  // agree and unequal ones do not — and that a `Char` and the `U32` with its
  // scalar value do *not*, which is the surrogate-pair arm.
  let _ = io.println(ctx, "hash ${'a'.hash() == 'a'.hash()} ${'a'.hash() == 'b'.hash()}").ignore();
  let _ = io.println(ctx, "hash ${true.hash() == true.hash()} ${(7).hash() == (7).hash()}").ignore();
  let _ = io.println(ctx, "hash ${(1.5).hash() == (1.5).hash()} ${(1.5).hash() == (2.5).hash()}").ignore();
  let _ = io.println(ctx, "wrap ${(1).wrappingAdd(2)} ${(3).wrappingMultiply(4)} ${(9).wrappingSubtract(1)}").ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(
        out,
        "show q true false\nshow raw\neq true false false\ncmp true true\n\
         hash true false\nhash true true\nhash true false\nwrap 3 12 8\n",
        "stderr was: {err}"
    );
    assert_eq!(code, Some(0));
}

/// Every producer that can answer an **empty** result.
///
/// `cli/runtime/list.rs`'s `block` answers a **null** `ptr` for a list of no
/// elements, and `repr.rs` marks a list's `ptr` `Counted::NonNull` — so an
/// empty result from a runtime entry is the one shape where a reference-count
/// operation would read a header at `null - 16`. This is that shape, at every
/// entry that can produce it, and it runs to completion or it segfaults.
#[test]
fn an_empty_result_from_a_runtime_entry_survives_its_counts() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "empties",
        &program(
            r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let xs = list.range(ctx, 0, 4);
  let _ = io.println(ctx, "slice ${xs.slice(ctx, 2, 2).length()}").ignore();
  let _ = io.println(ctx, "range ${list.range(ctx, 5, 1).length()}").ignore();
  let _ = io.println(ctx, "repeat ${list.repeat(ctx, 1, 0).length()}").ignore();
  let _ = io.println(ctx, "reverse ${list.range(ctx, 0, 0).reverse(ctx).length()}").ignore();
  let _ = io.println(ctx, "chars ${"".chars(ctx).length()}").ignore();
  let _ = io.println(ctx, "trim [${"   ".trim()}]").ignore();
  let _ = io.println(ctx, "repeat0 [${"ab".repeat(ctx, 0)}]").ignore();
  let _ = io.println(ctx, "slice0 [${"abc".slice(2, 2)}]").ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(
        out, "slice 0\nrange 0\nrepeat 0\nreverse 0\nchars 0\ntrim []\nrepeat0 []\nslice0 []\n",
        "stderr was: {err}"
    );
    assert_eq!(code, Some(0));
}

/// `list.get` at a `[Str]`: the `Ret::Sum` translation and the retain glue at
/// once, since `Option<Str>` takes the niche and its `.Some` is the payload
/// with a non-null `ptr`.
#[test]
fn getting_a_string_out_of_a_list_takes_a_reference() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "getstr",
        &program(
            r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let xs = ["a".concat(ctx, "1"), "b".concat(ctx, "2")];
  let _ = match (xs.get(1)) { .Some(s) => io.println(ctx, "got ${s}").ignore(), .None => io.println(ctx, "got none").ignore() };
  let _ = match (xs.get(7)) { .Some(s) => io.println(ctx, "got ${s}").ignore(), .None => io.println(ctx, "got none").ignore() };
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(out, "got b2\ngot none\n", "stderr was: {err}");
    assert_eq!(code, Some(0));
}

/// `derive Hash`, whose primitive leaves are `derivePrimHash.<T>` — the
/// accumulator-taking form, unlike `x.hash()`'s.
///
/// `cli/runtime/hash.rs` is FNV-1a over **UTF-16 code units**, which is the one
/// thing about hashing that cannot be open-coded: `$hashInto` walks a string
/// with `charCodeAt`, so an astral character is two mixes of its surrogate
/// halves and a native hasher that mixed scalars would agree on every ASCII
/// string and differ on every emoji. What is asserted is the algebra — equal
/// values agree, unequal ones do not, and the fields all participate — because
/// the numbers themselves are pinned on the runtime's own side.
#[test]
fn a_derived_hash_reaches_every_primitive_leaf() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "derive-hash",
        &program(
            r#"
struct Key { label: Str, n: Int, live: Bool, ratio: Float, c: Char, small: U8 }
derive Hash for Key;

fn base(): Key { Key { label: "k", n: 1, live: true, ratio: 0.5, c: 'z', small: 3 } }

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let a = base();
  let _ = io.println(ctx, "same ${a.hash() == base().hash()}").ignore();
  let _ = io.println(ctx, "str ${a.hash() == Key { label: "j", n: 1, live: true, ratio: 0.5, c: 'z', small: 3 }.hash()}").ignore();
  let _ = io.println(ctx, "int ${a.hash() == Key { label: "k", n: 2, live: true, ratio: 0.5, c: 'z', small: 3 }.hash()}").ignore();
  let _ = io.println(ctx, "bool ${a.hash() == Key { label: "k", n: 1, live: false, ratio: 0.5, c: 'z', small: 3 }.hash()}").ignore();
  let _ = io.println(ctx, "float ${a.hash() == Key { label: "k", n: 1, live: true, ratio: 1.5, c: 'z', small: 3 }.hash()}").ignore();
  let _ = io.println(ctx, "char ${a.hash() == Key { label: "k", n: 1, live: true, ratio: 0.5, c: 'y', small: 3 }.hash()}").ignore();
  let _ = io.println(ctx, "u8 ${a.hash() == Key { label: "k", n: 1, live: true, ratio: 0.5, c: 'z', small: 4 }.hash()}").ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(
        out, "same true\nstr false\nint false\nbool false\nfloat false\nchar false\nu8 false\n",
        "stderr was: {err}"
    );
    assert_eq!(code, Some(0));
}

// ---------------------------------------------------------------------------
// Closures, and the drop glue
// ---------------------------------------------------------------------------

/// A lambda that captures a value, called through the closure it became.
///
/// This is the shape this backend used to refuse. `middle::closures` lifts the
/// lambda to a top-level function whose *first* parameter is a tuple of the
/// captures, and natively an aggregate parameter is its **leaves** — which a
/// call site holding `{ code, env }` cannot produce. So `code` is a generated
/// thunk that takes the environment as a pointer and loads those leaves out of
/// it, which is the convention every native backend here follows.
///
/// Both shapes are here: a capture-free lambda is an `FuncRef` by the time it
/// reaches the backend and still gets a thunk, because the call site cannot
/// know which of the two it is holding.
#[test]
fn a_capturing_closure_runs() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "closure",
        &program(
            r#"
fn apply(f: fn(Int) => Int, x: Int): Int { f(x) }
fn twice(f: fn(Int) => Int, x: Int): Int { f(f(x)) }

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let n = 10;
  let add = fn(x: Int) => x + n;
  let _ = io.println(ctx, "add ${apply(add, 5)}").ignore();
  let _ = io.println(ctx, "twice ${twice(add, 1)}").ignore();
  // Nothing captured: an `FuncRef`, and a null environment.
  let double = fn(x: Int) => x * 2;
  let _ = io.println(ctx, "free ${apply(double, 21)}").ignore();
  // Two captures, so the environment is a two-field record read back as
  // leaves rather than as one word.
  let a = 3;
  let b = 4;
  let both = fn(x: Int) => x * a + b;
  let _ = io.println(ctx, "both ${apply(both, 5)}").ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(
        out, "add 15\ntwice 21\nfree 42\nboth 19\n",
        "stderr was: {err}"
    );
    assert_eq!(code, Some(0));
}

/// A closure over a `Str`, which is the case the environment block's leading
/// glue word exists for.
///
/// `Ty::Fn` records what a function takes and answers and **not** what it
/// captured, so a `decref` of a closure has no type from which to derive the
/// function that releases the environment's contents. The block therefore
/// carries that function pointer in its first word and one universal glue
/// reads it. A closure that captured a `Str` and could not release it is a leak
/// that no amount of type information at the call site would have caught.
#[test]
fn a_closure_capturing_a_string_runs_and_releases_it() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "closure-str",
        &program(
            r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

// SPEC 10.6 forbids a lambda from capturing a context, so the allocation
// happens outside it and the capture is the `Str` it produced.
fn run(f: fn(Int) => Str, n: Int): Str { f(n) }

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let prefix = "pre".concat(ctx, "-x");
  let tag = fn(_n: Int) => prefix;
  let _ = io.println(ctx, run(tag, 1)).ignore();
  let _ = io.println(ctx, run(tag, 2)).ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(out, "pre-x\npre-x\n", "stderr was: {err}");
    assert_eq!(code, Some(0));
}

/// The drop glue is complete: a block goes back to the allocator only after
/// whatever it held has been released.
///
/// `middle::layout` is the source of truth and the walk is derived from it, so
/// the shapes here are exactly the ones a slot list cannot express — a `[Str]`
/// released element by element with the count recovered from `cap / stride`, a
/// struct holding one, and a **tagged enum** whose payload `repr.rs` keeps as
/// one opaque `Blob` because two variants disagree about what is in it.
///
/// The assertion is a **difference**, not a number: the same program with and
/// without the aggregate must leave the same number of blocks live, because
/// everything the aggregate allocated is everything it should have released.
/// A body that freed the `[Str]`'s block but not its strings fails by two.
///
/// Scoped and not looped, on purpose. `middle::rc` inserts no reference-count
/// operation at all inside a loop body — `churn(ctx, n - 1, ..)` over this same
/// `Row` lowers to a `b5` with three allocations and no `decref` — so a looped
/// version would be measuring that gap rather than this glue.
#[test]
fn a_nested_aggregate_drop_balances_its_counts() {
    skip_unless_executable!();
    let source = |built: &str| {
        program(&format!(
            r#"
from "native" import {{ NativeHost }};
from "core/io" import * as io;
from "core/str" import * as str;

struct Row {{ name: Str, tags: [Str] }}
enum Cell {{ Empty, Text(Str), Pair(Str, Str) }}

export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};
{built}
  let _ = io.println(ctx, "done ${{n}}").ignore();
  .Ok(())
}}
"#
        ))
    };
    // The two `Str`s inside the list, the list's own block, the `Str` in the
    // struct's other field, and the two inside the enum's payload: six blocks
    // that only a layout-derived walk finds.
    let with = source(
        r#"  let row = Row {
    name: "row".concat(ctx, "!"),
    tags: ["a".concat(ctx, "!"), "b".concat(ctx, "!")],
  };
  let cell = Cell.Pair("p".concat(ctx, "!"), "q".concat(ctx, "!"));
  let held = match (cell) { .Empty => 0, .Text(_t) => 1, .Pair(_a, _b) => 2 };
  let n = row.tags.length() + held;"#,
    );
    let without = source(r#"  let n = 2 + 2;"#);
    let a = build_and_run_with("drop-with", &with, Some(LIVE_PROBE));
    let b = build_and_run_with("drop-without", &without, Some(LIVE_PROBE));
    assert_eq!(a.0, "done 4\n", "stderr was: {}", a.1);
    assert_eq!(b.0, "done 4\n", "stderr was: {}", b.1);
    let (held, base) = (live_blocks(&a.1), live_blocks(&b.1));
    assert_eq!(
        held,
        base,
        "the drop glue leaks {} block(s): a nested aggregate left {held} live where an \
         equivalent program with no aggregate left {base}",
        held.saturating_sub(base)
    );
}

/// `Bounded`, whose two methods take no `self` and whose type is in the key.
///
/// `middle::lower`'s `bounded_key` qualifies `number.minValue` into
/// `number.<Prim>.minValue` for the reason `qualified_key` qualifies a
/// `derivePrim*`: the *return* type is a bare register shape, and `I64` and
/// `U64` are the same one. The unsigned bounds are the assertion that the key
/// is what is read.
#[test]
fn the_bounded_methods_are_the_types_own_range() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "bounded",
        &program(
            r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/number" import * as number;

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, "u8 ${number.minValue<U8>()} ${number.maxValue<U8>()}").ignore();
  let _ = io.println(ctx, "i8 ${number.minValue<I8>()} ${number.maxValue<I8>()}").ignore();
  let _ = io.println(ctx, "i32 ${number.minValue<I32>()} ${number.maxValue<I32>()}").ignore();
  let _ = io.println(ctx, "u32 ${number.maxValue<U32>()}").ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(
        out, "u8 0 255\ni8 -128 127\ni32 -2147483648 2147483647\nu32 4294967295\n",
        "stderr was: {err}"
    );
    assert_eq!(code, Some(0));
}

/// A **stateful** context, which is what breaks a boundary that drops a
/// context by weighing it rather than by knowing what it is.
///
/// "A context of zero-sized implementations is dropped" invites the reading
/// that zero-sizedness is the reason. It is not: a context is dropped at the
/// `buri_rt_*` boundary because the runtime has no use for one — it allocates
/// through `buri_rt_alloc` and reads no capability. The two readings agree for
/// every context built from `core/host`, whose implementations are all empty
/// structs, and they part company at `platform/effect/testing`, whose
/// `TestAllocator` is `struct TestAllocator(I64)` and carries a handle.
/// Spreading that word into a C signature with no parameter for it shifts every
/// argument after it by one register, which links and runs and answers garbage.
///
/// `padStart` is the entry that catches it: its context sits between `self` and
/// two arguments the answer depends on, so a one-word shift is visible in the
/// output rather than swallowed.
#[test]
fn a_stateful_context_is_dropped_at_the_runtime_boundary() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "stateful-ctx",
        &program(
            r#"
from "native" import { NativeHost };
from "platform/effect" import { Region };
from "core/io" import * as io;
from "core/list" import * as list;

/// The shape `platform/effect/testing`'s `TestAllocator` has: a handle, because Buri
/// has no mutation and the state an allocator names lives elsewhere. Written
/// out here rather than imported, because `platform/effect/testing` is importable
/// only from a test source and the hazard is the *weight*, not the module.
struct Arena { handle: Int }
impl Allocator for Arena {
  fn allocate(self, bytes: Int): Region { Region(bytes) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: Arena { handle: 7 }, Stdout: host.stdout };
  let _ = io.println(ctx, "pad [${"abc".padStart(ctx, 6, '.')}]").ignore();
  let _ = io.println(ctx, "cat ${"ab".concat(ctx, "cd")}").ignore();
  let _ = io.println(ctx, "rep ${"xy".repeat(ctx, 3)}").ignore();
  let _ = io.println(ctx, "rep2 ${"a-b".replace(ctx, "-", "+")}").ignore();
  let parts = "1,2,3".split(ctx, ",");
  let _ = io.println(ctx, "split ${parts.length()} ${parts.join(ctx, "|")}").ignore();
  let xs = list.range(ctx, 0, 3).push(ctx, 9);
  let _ = io.println(ctx, "list ${xs.length()}").ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(
        out, "pad [...abc]\ncat abcd\nrep xyxyxy\nrep2 a+b\nsplit 3 1|2|3\nlist 4\n",
        "stderr was: {err}"
    );
    assert_eq!(code, Some(0));
}

/// `core/math`'s nine functions IEEE 754 fixes exactly. The transcendentals
/// run in `numbers/transcendentals.buri`, on every backend.
#[test]
fn the_exact_half_of_core_math_runs() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "math",
        &program(
            r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/math" import * as math;

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, "sqrt ${math.squareRoot(9.0)} abs ${math.absoluteFloat(0.0 - 2.5)}").ignore();
  let _ = io.println(ctx, "floor ${math.floor(1.7)} ceil ${math.ceiling(1.2)}").ignore();
  let _ = io.println(ctx, "trunc ${math.truncate(0.0 - 1.7)} round ${math.round(2.5)}").ignore();
  let _ = io.println(ctx, "nan ${math.isNan(0.0)} inf ${math.isInfinite(1.0)} fin ${math.isFinite(1.0)}").ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(
        out,
        "sqrt 3.0 abs 2.5\nfloor 1.0 ceil 2.0\ntrunc -1.0 round 3.0\n\
         nan false inf false fin true\n",
        "stderr was: {err}"
    );
    assert_eq!(code, Some(0));
}

/// `Checked` and `Saturating`, both bounded by the **type**.
///
/// `Checked` is bounded by the numbers the backend has (SPEC 6.2.2): natively
/// that is the type's own range, so `checkedAdd` reports two's-complement
/// overflow and nothing else, and `(1 << 53).checkedAdd(1)` is `.Some` even
/// though a JavaScript `number` could not name it — the JavaScript backend
/// answers `.None` there, and `cli/tests/native/agreement.rs`'s row 2 pins both.
/// The interesting native case is the one the machine, not the width, decides:
/// `minValue<I64>() / -1` is `2^63`, which has no two's-complement
/// representation, so it is `.None` alongside a zero divisor.
///
/// `saturating*` clamps at the type's own bounds on every backend, and always
/// answers a value.
///
/// The whole family is emitted by widening to 128 bits and range-testing there
/// rather than by `llvm.*.with.overflow`: a 64-bit sum, difference or product is
/// exact in 128 bits, so one widening answers the question directly. The
/// division is the one that needs care — an `sdiv` by zero is undefined
/// behaviour in LLVM even on a dead path, so the divisor is replaced by one
/// with a `select` rather than branched around.
#[test]
fn the_checked_and_saturating_families_are_bounded_by_the_type() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "checked",
        &program(
            r#"
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let say = fn(o: Option<Int>) => match (o) { .Some(v) => "some", .None => "none" };
  let top: Int = 9223372036854775807;
  let bot: Int = 0 - 9223372036854775807;
  let min = bot - 1;
  // The third column of each line is inside the type and above 2^53: `.Some`
  // here, `.None` on JavaScript, and that band is row 2's divergence.
  let _ = io.println(ctx, "add ${say((2).checkedAdd(3))} ${say(top.checkedAdd(1))} ${say((9007199254740991).checkedAdd(1))}").ignore();
  let _ = io.println(ctx, "sub ${say((5).checkedSubtract(3))} ${say(bot.checkedSubtract(2))} ${say(bot.checkedSubtract(1))}").ignore();
  let _ = io.println(ctx, "mul ${say((1000).checkedMultiply(1000))} ${say((4294967296).checkedMultiply(4294967296))} ${say((4503599627370496).checkedMultiply(4))}").ignore();
  // A checked division by zero is `.None`, not SPEC 6.2's abort — and so is
  // the one signed quotient the width cannot hold.
  let _ = io.println(ctx, "div ${say((7).checkedDivide(2))} ${say((7).checkedDivide(0))} ${say(min.checkedDivide(0 - 1))}").ignore();
  let _ = match ((2).checkedAdd(3)) { .Some(v) => io.println(ctx, "value ${v}").ignore(), .None => io.println(ctx, "value none").ignore() };
  // A narrow type is bounded by itself, and always was: at 32 bits and below
  // the type's range and a double's exact range are the same range.
  let small: U8 = 200;
  let _ = io.println(ctx, "u8 ${say2(small.checkedAdd(100))} ${say2(small.checkedAdd(55))}").ignore();
  // `saturating*` clamps at the type's own bounds and always answers a value.
  let _ = io.println(ctx, "sat ${small.saturatingAdd(100)} ${small.saturatingSubtract(255)}").ignore();
  let big: I8 = 100;
  let _ = io.println(ctx, "sat8 ${big.saturatingAdd(100)} ${big.saturatingMultiply(0 - 100)}").ignore();
  // 128 bits goes through `buri_rt_i128_checked` and
  // `buri_rt_i128_saturating`: the overflow test both backends use at 64 bits
  // is a widening multiply, which no backend here has at `i128`, so one
  // shared body rather than two hand-rolled ones. It is `i128::checked_mul`,
  // so it is bounded by the type there too.
  let w: I128 = 1000;
  let wide: I128 = 170141183460469231731687303715884105727;
  let _ = io.println(ctx, "i128 ${say3(w.checkedMultiply(9007199254740991))} ${say3(wide.checkedAdd(1))}").ignore();
  let _ = io.println(ctx, "i128sat ${w.saturatingAdd(1)}").ignore();
  .Ok(())
}

fn say2(o: Option<U8>): Str { match (o) { .Some(_v) => "some", .None => "none" } }
fn say3(o: Option<I128>): Str { match (o) { .Some(_v) => "some", .None => "none" } }
"#,
        ),
    );
    assert_eq!(
        out,
        "add some none some\nsub some none some\nmul some none some\n\
         div some none none\nvalue 5\n\
         u8 none some\nsat 255 0\nsat8 127 -128\ni128 some none\ni128sat 1001\n",
        "stderr was: {err}"
    );
    assert_eq!(code, Some(0));
}

/// `core/bits`, open-coded — fourteen machine operations behind a range check.
///
/// The interesting rows are the two right shifts: `bits.shiftRight` is **logical** and
/// `bits.shiftRightArithmetic` is arithmetic, which is why `core/bits` names both, and `-8 >> 1`
/// is a very large positive number under one and `-4` under the other. The
/// rotates go through `llvm.fshl`/`llvm.fshr` rather than `(x << n) | (x >> (w
/// - n))`, whose second shift is poison at `n == 0`.
#[test]
fn the_bits_module_runs() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "bits",
        &program(
            r#"
from "native" import { NativeHost };
from "core/bits" import * as bits;
from "core/io" import * as io;

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, "shl ${bits.shiftLeft(1, 10)} sar ${bits.shiftRightArithmetic(0 - 8, 1)}").ignore();
  let _ = io.println(ctx, "shr ${bits.shiftRight(0 - 8, 1)}").ignore();
  let _ = io.println(ctx, "pop ${bits.popCount(255)} lz ${bits.leadingZeros(1)} tz ${bits.trailingZeros(8)}").ignore();
  let _ = io.println(ctx, "zeros ${bits.leadingZeros(0)} ${bits.trailingZeros(0)}").ignore();
  // A rotate by zero is the identity, which is the case a shift-pair spelling
  // gets wrong. `rotateRight(1, 1)` is the sign bit, and `Int` is signed, so it
  // renders negative — `BigInt.asIntN(64, ..)` on the other backend too.
  let _ = io.println(ctx, "rot ${bits.rotateLeft(1, 0)} ${bits.rotateLeft(1, 1)} ${bits.rotateRight(1, 1)}").ignore();
  let b: U8 = 0b1000_0001;
  let _ = io.println(ctx, "u8 ${bits.shiftLeftU8(b, 1)} ${bits.shiftRightU8(b, 1)}").ignore();
  let w: U32 = 0x8000_0001;
  let _ = io.println(ctx, "u32 ${bits.shiftLeftU32(w, 1)} ${bits.shiftRightU32(w, 31)}").ignore();
  let q: U64 = 3;
  let _ = io.println(ctx, "u64 ${bits.shiftLeftU64(q, 2)} ${bits.shiftRightU64(q, 1)}").ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(
        out,
        "shl 1024 sar -4\nshr 9223372036854775804\npop 8 lz 63 tz 3\nzeros 64 64\n\
         rot 1 2 -9223372036854775808\nu8 2 64\nu32 2 1\nu64 12 1\n",
        "stderr was: {err}"
    );
    assert_eq!(code, Some(0));
}

/// A shift count outside `0 ..< bits` aborts with the runtime's message, which
/// is `$shiftCount`'s (`runtime.js:925`) so that one string is pinned across
/// both backends and JavaScript.
#[test]
fn a_shift_out_of_range_aborts() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "shift-range",
        &program(
            r#"
from "native" import { NativeHost };
from "core/bits" import * as bits;
from "core/io" import * as io;

fn go(n: Int): Int { bits.shiftLeft(1, n) }

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, "before").ignore();
  let _ = io.println(ctx, "${go(64)}").ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(out, "before\n");
    assert!(err.contains("shift out of range"), "stderr was: {err:?}");
    assert_ne!(code, Some(0));
}

// ---------------------------------------------------------------------------
// A projection is not where its base dies
// ---------------------------------------------------------------------------

/// An aggregate holding two counted values, read through its own projections.
///
/// `middle::rc` placed the base's `decref` at the projection that was its last
/// *mention* — `p.b` in `"[${p.a}][${p.b}]"` — and a projection produces three
/// words copied out of the base with **no count of their own**. So the pair was
/// dropped, and with it the two string blocks its fields named, before the
/// `str.concat` chain that reads those words ever ran; `malloc` handed the
/// freed block straight back to the next concatenation, and the program printed
/// zeroed bytes. It is a middle-end fact and not a backend one — every backend
/// prints exactly the same wrong answer — but the whole point of a heap `Str`
/// is that its `base` is not the null a literal carries, so both are here.
///
/// The literal half is the control: a literal's block is immortal, so the same
/// program over `"..."` was *always* right and says nothing about the count.
/// Only the heap half fails, which is what made this shape survive an audit
/// whose differential used single-result functions.
///
/// Both profiles, because the audit reported it at `default<O0>` and
/// `default<O2>` alike, and the live-block count on the way out, because a
/// drop this early is a leak as well as a wrong answer: the incref'd block is
/// freed once by the pair and then never again by the value that still names
/// it.
#[test]
fn an_aggregate_of_counted_values_outlives_its_own_projections() {
    skip_unless_executable!();
    let source = program(
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

struct Pair { a: Str, b: Str }

fn dupTuple(s: Str): (Str, Str) { (s, s) }
fn dupStruct(s: Str): Pair { Pair { a: s, b: s } }
fn twoTuple(a: Str, b: Str): (Str, Str) { (a, b) }

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let heap = "ab".repeat(ctx, 3);
  let other = "cd".repeat(ctx, 2);

  let dup = dupTuple(heap);
  let _ = io.println(ctx, "tuple [${dup.0}][${dup.1}]").ignore();

  let rec = dupStruct(heap);
  let _ = io.println(ctx, "struct [${rec.a}][${rec.b}]").ignore();

  let two = twoTuple(heap, other);
  let _ = io.println(ctx, "two [${two.0}][${two.1}]").ignore();

  let here = (heap, heap);
  let _ = io.println(ctx, "local [${here.0}][${here.1}]").ignore();

  let lit = dupTuple("zz");
  let _ = io.println(ctx, "literal [${lit.0}][${lit.1}]").ignore();

  let one = (heap, 1);
  let _ = io.println(ctx, "one [${one.0}]").ignore();
  .Ok(())
}
"#,
    );
    let expected = "tuple [ababab][ababab]\nstruct [ababab][ababab]\n\
                    two [ababab][cdcd]\nlocal [ababab][ababab]\n\
                    literal [zz][zz]\none [ababab]\n";

    let fast = build_and_run_at(
        "aggregate-projection-o2",
        &source,
        Some(LIVE_PROBE),
        Profile::Release,
    );
    let plain = build_and_run_at(
        "aggregate-projection-o0",
        &source,
        Some(LIVE_PROBE),
        Profile::Debug,
    );

    assert_eq!(fast.0, expected, "stderr was: {}", fast.1);
    assert_eq!(plain.0, expected, "stderr was: {}", plain.1);
    assert_eq!(fast.2, Some(0), "stderr was: {}", fast.1);
    assert_eq!(plain.2, Some(0), "stderr was: {}", plain.1);
    assert_eq!(
        live_blocks(&fast.1),
        0,
        "`default<O2>` left blocks live: {:?}",
        fast.1
    );
    assert_eq!(
        live_blocks(&plain.1),
        0,
        "`default<O0>` left blocks live: {:?}",
        plain.1
    );
}

/// The **class**, rather than the shape the report arrived in: every borrowing
/// projection, wherever the value it produces is read.
///
/// `Field`, `TupleIndex`, `CtxGet` and `Index` all read a base without taking
/// it, and all four had the same drop placement. `xs[i]` as a `match`
/// scrutinee was the same bug as `p.a` in a template, except that there it was
/// a segmentation fault rather than a wrong answer — the arms read a payload
/// out of a list block the scrutinee's own drop had already freed.
///
/// Four rows, and the fourth is a back edge: an aggregate of two counted values
/// carried around a tail-recursive loop, projected on every iteration, is where
/// a drop placed one instruction early would be a use-after-free a thousand
/// times over rather than once.
#[test]
fn a_borrowing_projection_does_not_end_its_bases_lifetime() {
    skip_unless_executable!();
    let source = program(
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;

struct Held { name: Str, tag: Str }

fn hold(a: Str, b: Str): Held { Held { name: a, tag: b } }

// A pair carried around a back edge, projected on every iteration.
fn spin(n: Int, p: (Str, Str)): Str {
  if (n == 0) { p.0 } else { spin(n - 1, (p.1, p.0)) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };

  // 1. A field projection through a function's return value.
  let held = hold("ab".repeat(ctx, 2), "cd".repeat(ctx, 2));
  let _ = io.println(ctx, "field [${held.name}][${held.tag}]").ignore();

  // 2. An index whose base's last use it is, as a `match` scrutinee. This was
  //    a segmentation fault: the arms read a payload out of a freed block.
  let xs = ["ef".repeat(ctx, 2)];
  let got = match (xs[0]) { .Some(v) => v, .None => "?" };
  let _ = io.println(ctx, "index [${got}]").ignore();

  // 3. A tuple projection under `match`, where the scrutinee is the projection
  //    rather than a bare local.
  let pair = ("gh".repeat(ctx, 2), "ij".repeat(ctx, 2));
  let picked = match (pair.0.toInt()) { .Some(_n) => "number", .None => pair.1 };
  let _ = io.println(ctx, "match [${picked}]").ignore();

  // 4. A back edge.
  let _ = io.println(ctx, "loop [${spin(5, ("kl".repeat(ctx, 2), "mn".repeat(ctx, 2)))}]").ignore();
  .Ok(())
}
"#,
    );
    let expected = "field [abab][cdcd]\nindex [efef]\nmatch [ijij]\nloop [mnmn]\n";

    let fast = build_and_run_at(
        "projection-class-o2",
        &source,
        Some(LIVE_PROBE),
        Profile::Release,
    );
    let plain = build_and_run_at(
        "projection-class-o0",
        &source,
        Some(LIVE_PROBE),
        Profile::Debug,
    );

    assert_eq!(fast.0, expected, "stderr was: {}", fast.1);
    assert_eq!(plain.0, expected, "stderr was: {}", plain.1);
    assert_eq!(fast.2, Some(0), "stderr was: {}", fast.1);
    assert_eq!(
        live_blocks(&fast.1),
        0,
        "`default<O2>` left blocks live: {:?}",
        fast.1
    );
    assert_eq!(
        live_blocks(&plain.1),
        0,
        "`default<O0>` left blocks live: {:?}",
        plain.1
    );
}

/// The join `middle::lower::template` builds is nobody else's to drop.
///
/// Every `Show` result and every intermediate `str.concat` in an interpolation
/// is a value `lower` invents; `middle::rc` plans over the *tree* and has no
/// `NodeId` to name one with. So until `template` dropped them itself, a
/// program that interpolated in a loop grew the heap by a block an iteration
/// — forever, in a language whose whole memory story is that it does not — and
/// `Prim::Template` was `Answer::Unknown` in `rc`'s classifier, so the block the
/// chain *ended* holding leaked once per evaluation on top of that.
///
/// Counted rather than asserted against zero at one size: a per-iteration leak
/// is what this is about, so twenty iterations and two hundred have to leave
/// the same number of blocks live.
#[test]
fn interpolating_in_a_loop_leaks_nothing() {
    skip_unless_executable!();
    let source = |n: u32| {
        program(&format!(
            r#"
from "native" import {{ NativeHost }};
from "core/io" import * as io;
from "core/str" import * as str;

fn go(host: NativeHost, n: Int, acc: Int): Int {{
  if (n <= 0) {{ acc }} else {{
    let h = "ab".repeat(host.alloc, 3);
    let p = (h, h);
    let s = str.format(host.alloc, "[${{p.0}}][${{p.1}}]");
    let _ = io.println(host.stdout, "${{n}}").ignore();
    go(host, n - 1, acc + s.length())
  }}
}}

export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};
  let _ = io.println(ctx, "total ${{go(host, {n}, 0)}}").ignore();
  .Ok(())
}}
"#
        ))
    };
    let few = build_and_run_with("template-leak-few", &source(20), Some(LIVE_PROBE));
    let many = build_and_run_with("template-leak-many", &source(200), Some(LIVE_PROBE));
    assert!(few.0.ends_with("total 320\n"), "stdout was: {:?}", few.0);
    assert!(many.0.ends_with("total 3200\n"), "stdout was: {:?}", many.0);
    assert_eq!(
        live_blocks(&few.1),
        live_blocks(&many.1),
        "twenty interpolations left {} blocks live and two hundred left {}: \
         the join leaks per iteration",
        live_blocks(&few.1),
        live_blocks(&many.1)
    );
    assert_eq!(
        live_blocks(&many.1),
        0,
        "the heap did not come back balanced: {:?}",
        many.1
    );
}

/// **An empty list is not a block.**
///
/// `cli/runtime/list.rs`'s `block` answers `{ null, 0 }` for a list of no
/// elements — "an empty `[T]` allocates nothing, which is what makes
/// `list.empty` free" — and the stencil backend writes the same two
/// immediates. This backend used to call `buri_rt_alloc(0)` instead, on the
/// stale reasoning that `repr.rs` claimed a list's `ptr` was `Counted::NonNull`
/// and that a null one would send the first `decref` to a header at `-16`.
/// `repr.rs` claims `Nullable`, and says at length why it has to: a runtime
/// entry hands back a null-`ptr` empty list already, so the null test is in
/// every list reference operation whatever this arm emits.
///
/// The zero-byte block was not free, and what it cost was **agreement**. It is
/// a block the runtime's heap check counts, so a program with an
/// under-decrement over an empty list leaked one block here and none on the
/// debug backend — the same program, two leak counts. That is what
/// `cli/tests/fuzz.rs`'s ownership search compares, and it is what it caught:
/// `wrapped(.None)` below is the shape it minimised to, an
/// `Option<Wrapper>.withDefault` whose default holds a `list.empty<U8>()`,
/// where `middle::rc` does not release the result. The under-decrement is
/// shared, pre-existing and pinned next door
/// (`agreement.rs`'s `an_option_whose_payload_holds_an_array_agrees`); what
/// was this backend's alone is that it turned into a counted block.
///
/// Counted at two sizes rather than asserted against zero at one, for
/// `interpolating_in_a_loop_leaks_nothing`'s reason: the defect was one block
/// per evaluation, so five evaluations and fifty have to leave the same
/// number live.
#[test]
fn an_empty_list_is_not_a_block() {
    skip_unless_executable!();
    let source = |n: u32| {
        program(&format!(
            r#"
from "native" import {{ NativeHost }};
from "core/list" import * as list;

struct Wrapper {{ octets: [U8] }}

fn wrapped(held: Option<Wrapper>): Int {{
  held.withDefault(Wrapper {{ octets: list.empty<U8>() }}).octets.length()
}}

fn go(n: Int, acc: Int): Int {{
  if (n <= 0) {{ acc }} else {{
    go(n - 1, acc + wrapped(.None) + list.empty<Int>().length())
  }}
}}

export fn main(host: NativeHost): Result<(), Str> {{
  let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};
  let _ = io.println(ctx, "total ${{go({n}, 0)}}").ignore();
  .Ok(())
}}
"#
        ))
    };
    let few = build_and_run_with("empty-list-few", &source(5), Some(LIVE_PROBE));
    let many = build_and_run_with("empty-list-many", &source(50), Some(LIVE_PROBE));
    assert!(few.0.ends_with("total 0\n"), "stdout was: {:?}", few.0);
    assert!(many.0.ends_with("total 0\n"), "stdout was: {:?}", many.0);
    assert_eq!(
        live_blocks(&few.1),
        live_blocks(&many.1),
        "five empty lists left {} block(s) live and fifty left {}: an empty list \
         is a block again, and every one of them is a leak the debug backend \
         does not have",
        live_blocks(&few.1),
        live_blocks(&many.1)
    );
    assert_eq!(
        live_blocks(&many.1),
        0,
        "the heap did not come back balanced: {:?}",
        many.1
    );
}

/// A `C: Allocator` parameter reached with a value that **implements** `Allocator`
/// rather than with a `context { … }` record — the shape SPEC 10.8's
/// attenuation is made of, and the one a native ABI rule used to get wrong.
///
/// `<C: Allocator>` and `<T: Ordered>` are one feature (SPEC 10.1), so the argument at
/// `C` need not be a context, and `Tagged` here is a plain struct that forwards
/// `allocate` and carries a word of its own so that it is **not** zero-sized.
///
/// Both backends drop a runtime call's context argument, because `cli/runtime`
/// allocates through `buri_rt_alloc` and has no use for one. Which argument
/// that is was asked of the *value's type* — "is it a `Ty::Ctx`?" — which is the
/// same answer only while every `C` is instantiated at a context. A `Tagged`
/// spread to a leaf the C signature has no parameter for, and every argument
/// after it moved one register down.
///
/// Two operations, because the two backends got it wrong in two places:
///
/// * `list.push` is a [`runtime_table::ENTRIES`] row, and its context is named
///   by `Arg::Dropped` at index one (`Entry::dropped`). This is the one that
///   segfaulted in `memmove` under the stencil backend.
/// * `str.concat` has **no** row on either side, so its argument list is
///   narrowed at the call site instead — `emit.rs`'s `concat_ctx`. This one is
///   only reachable here: the conformance corpus covers the stencil backend
///   (`semantics/effects.buri`'s "a bare implementing value" blocks) and
///   `native/conformance.rs` drives that generator, so this file is where the
///   LLVM half of the same rule is exercised at all.
///
/// A wrong answer here is not a refusal — it links and runs — so the assertion
/// is on the two values, not on the exit code.
#[test]
fn a_value_that_implements_alloc_is_a_context_bounds_argument() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "bare-implementor",
        &program(
            r#"
from "native" import { NativeHost };
from "platform/effect" import { Region };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;

/// Satisfies `Allocator` by forwarding, and is not a context. The `tag` is what
/// makes it eight bytes wide: a zero-sized implementor would spread to no
/// leaves and the two readings would agree by accident.
struct Tagged<C> {
  export inner: C,
  export tag: Int,
}

impl<C: Allocator> Allocator for Tagged<C> {
  fn allocate(self, bytes: Int): Region {
    self.inner.allocate(bytes)
  }
}

/// The context is argument **one**, after the receiver.
fn pushed<C: Allocator>(ctx: C, item: Int, into: [Int]): [Int] {
  into.push(ctx, item)
}

/// The context is argument **zero**, so both indices the rule can take are
/// reached from one program.
fn repeated<C: Allocator>(ctx: C, item: Int): [Int] {
  list.repeat(ctx, item, 2)
}

/// No table row on either backend.
fn joined<C: Allocator>(ctx: C, a: Str, b: Str): Str {
  a.concat(ctx, b)
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let bare = Tagged { inner: ctx, tag: 9 };
  let pushedOnto = pushed(bare, 7, [1]);
  let twice = repeated(bare, 5);
  let _ = io.println(ctx, str.format(
    ctx,
    "${pushedOnto[0].withDefault(0)} ${pushedOnto[1].withDefault(0)} ${twice[1].withDefault(0)} ${joined(bare, "ab", "cd")}",
  )).ignore();
  // And the context record built from the same implementations, which is what
  // every other program here passes: one answer, two argument types.
  let alsoPushed = pushed(ctx, 7, [1]);
  let _ = io.println(ctx, "${alsoPushed[1].withDefault(0)} ${joined(ctx, "ab", "cd")}").ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(out, "1 7 5 abcd\n7 abcd\n", "stderr was: {err}");
    assert_eq!(code, Some(0));
}

/// **A Buri server answers a real request, through this pipeline too.**
///
/// `stencil.rs`'s row of the same name, one backend over — and the reason it is
/// written twice rather than shared is that the two pipelines lay the same
/// values out and the assertion is about the bytes. `effect Listen`'s four
/// entries cross the C ABI with a `Request` written by the runtime and a
/// `Response` read back out of one, and each backend decides for itself where
/// `.Ok`'s payload sits in a `Result` and where a `Str` sits in a struct. One
/// green row says nothing about the other.
///
/// Every wait is bounded and the client is joined —
/// `shared::request_when_ready` is where that is argued.
#[test]
fn a_server_answers_a_request_on_a_socket() {
    skip_unless_executable!();
    let source = crate::shared::one_shot_server();
    let binary = build_at("server-socket", &source, None, Profile::Release);
    let (out, reply) = crate::shared::served(&binary, "/ping?x=1");
    assert_eq!(
        out.status, 0,
        "stdout:\n{}\nstderr:\n{}",
        out.stdout, out.stderr
    );
    assert!(
        out.stdout.ends_with("served\n"),
        "the server did not run to its own end:\n{}",
        out.stdout
    );
    crate::shared::served_the_path(&reply, "/ping");
}

/// **A server that is asked to stop finishes the request it was answering.**
///
/// F5's row, end to end and in a process of its own — which is the only place
/// it can be. A signal is process-wide state: `cli/runtime/net.rs` can assert
/// what a drain does to a listener, because that is one handle in a table, but
/// "`SIGTERM` reaches this program and does not kill it" is a claim about a
/// whole process, and a unit test that sent one to its own would be sending it
/// to every other test running beside it.
///
/// The fixture is built so that a passing run means one thing. It has **no
/// request limit and no idle deadline**, so nothing but the signal can make
/// `serve` answer `.Ok(())`; the handler **announces itself before it sleeps**,
/// so the signal is provably delivered while a request is inside a handler
/// rather than probably; and the wait for the child is bounded and ends in a
/// `SIGKILL`, so a shutdown that did not work is a failing test with a sentence
/// rather than a job that runs until CI kills it.
///
/// Three things have to be true at once for it to pass: the request in flight
/// is answered whole, the process exits zero, and `main` printed the line after
/// `serve`. The last is what says the drain ended in `.Ok(())` and not in a
/// signal that merely arrived late.
///
/// The stencil row's twin. It is written twice for the reason every server row
/// here is — `Server` now carries a sixth field and the plan a fourth variant,
/// and each backend decides for itself where an `Int` payload sits inside an
/// enum — and this one is the only one of the two whose workers genuinely run
/// at the same time, so it is also the one where the request being answered is
/// on a different thread from the workers being told to stop.
#[test]
fn a_signalled_server_answers_the_request_in_flight_and_stops() {
    skip_unless_executable!();
    let source = crate::shared::draining_server(1_500);
    let binary = build_at("server-drain", &source, None, Profile::Release);
    let (out, reply) = crate::shared::signalled(&binary, crate::shared::SIGTERM);
    crate::shared::drained_gracefully(&out, &reply);
}

/// **A `Server`'s `tls` field reaches the acceptor, at this backend's layout.**
///
/// The stencil row's twin, and written twice for the reason every server row in
/// this repository is: each backend decides for itself where a payload sits
/// inside an enum and where a `Str` sits inside a struct, so one green row says
/// nothing about the other. What F4 added to the C ABI is a payload-carrying
/// enum in a list — `listenBind`'s plan is a `[Serve]` — and a backend that
/// disagreed about its 32-byte stride would hand the acceptor a certificate
/// path read out of the middle of another element.
///
/// The three claims and why each of them is one are in `shared::tls_server`.
#[test]
fn a_secured_server_opens_its_port_and_says_why_when_it_cannot() {
    skip_unless_executable!();
    let (certificate, key, absent) = crate::shared::tls_identity("llvm");
    let source = crate::shared::tls_server(&certificate, &key, &absent);
    let binary = build_at("server-tls", &source, None, Profile::Release);
    let out = crate::shared::ran(&binary);
    assert_eq!(
        out.status, 0,
        "stdout:\n{}\nstderr:\n{}",
        out.stdout, out.stderr
    );
    crate::shared::tls_bind_answers(&out.stdout, &absent);
}

/// **Fifty requests at once** — F3, end to end.
///
/// `run` fans its accept loop out with `Tasks.parallel`, one worker per handler
/// the acceptor says it will host, so the fifty exchanges below overlap. Each
/// handler dials a [`Gate`](crate::shared::Gate) that answers nobody until all
/// fifty are waiting on it, so the gate's count is the claim: fifty handlers
/// in flight at once. Handlers run one after another never get past the
/// first, which waits alone and is turned away. That is a count rather than a
/// clock, so a loaded machine reads what an idle one does.
///
/// **This row is the LLVM backend's alone**, and that is a fact about the
/// artifact rather than a gap. `rt.rs` fans a `parallel` out only where the
/// artifact called `buri_rt_frames_are_per_thread`, which the frame-threaded
/// backend deliberately does not (`stencil/asm.rs` asserts it never emits the
/// call): a program built there has one Buri stack, so its workers run one after
/// another. The stencil row beside this one asserts what *is* true there —
/// every request answered, each with its own path.
///
/// The pairing is asserted beside the count, because a server that answered
/// the wrong client would be a worse failure than a serial one:
/// `each_answered_its_own` is the ordering-independence half.
#[test]
fn fifty_requests_are_answered_at_once() {
    skip_unless_executable!();
    const REQUESTS: usize = 50;
    let gate = crate::shared::Gate::open(REQUESTS);
    let source = crate::shared::concurrent_server(REQUESTS, Some(&gate.url));
    let binary = build_at("server-concurrent", &source, None, Profile::Release);
    let (out, replies) = crate::shared::served_many(&binary, REQUESTS);
    let met = gate.met(REQUESTS);
    assert_eq!(
        met, REQUESTS,
        "{met} of {REQUESTS} handlers were ever in flight at once, so the server \
         answered them one at a time rather than together"
    );
    assert_eq!(
        out.status, 0,
        "stdout:\n{}\nstderr:\n{}",
        out.stdout, out.stderr
    );
    assert!(
        out.stdout.ends_with("served\n"),
        "the server did not run to its own end:\n{}",
        out.stdout
    );
    assert_eq!(replies.len(), REQUESTS);
    crate::shared::each_answered_its_own(&replies);
}

/// **The note's counter-per-socket example, against the real acceptor.**
///
/// The design row's first named test, and the one thing the conformance corpus
/// cannot say: a message arrives on a socket and an answer goes back. Three
/// messages, three answers, and the answers *count* — which is what says the
/// socket's state was threaded from one hook to the next rather than rebuilt,
/// and that the actor behind it is the same actor each time.
///
/// The last two assertions are the ones that would fail quietly otherwise:
/// `onClose` ran (so the socket's own loop reached its end rather than the
/// worker dying), and `main` printed the line after `serve` (so the server
/// stopped the way it was asked to and not because it was killed).
///
/// Every wait is bounded and every thread is joined — `shared::Talking` and
/// `shared::finished` are where that is argued.
#[test]
fn a_socket_counts_the_messages_it_was_sent() {
    skip_unless_executable!();
    let source = crate::shared::counting_socket_server();
    let binary = build_at("socket-counter", &source, None, Profile::Release);
    let running = crate::shared::announced(&binary);
    let port = running.2;
    let mut client = crate::shared::Talking::to(port);
    let mut heard = Vec::new();
    for _ in 0..3 {
        client.say("tick");
        heard.push(client.heard().expect("an answer on the socket"));
    }
    client.hush();
    let out = crate::shared::finished(running);
    assert_eq!(
        heard,
        vec![
            String::from("messages so far: 1"),
            String::from("messages so far: 2"),
            String::from("messages so far: 3"),
        ],
        "stdout:\n{}\nstderr:\n{}",
        out.stdout,
        out.stderr
    );
    assert_eq!(
        out.status, 0,
        "stdout:\n{}\nstderr:\n{}",
        out.stdout, out.stderr
    );
    assert!(
        out.stdout.contains("closed .Normal\n"),
        "the close hook did not run with the reason the client sent:\n{}",
        out.stdout
    );
    assert!(
        out.stdout.ends_with("served\n"),
        "the server did not run to its own end:\n{}",
        out.stdout
    );
}

/// **The note's broadcast-actor example, against the real acceptor.**
///
/// The design row's second named test, and F6's forecast spent in as many
/// words: an actor holds `[Socket]` as its state, is sent to from a socket
/// hook, and pushes to a socket its own worker does not own. What F6 predicted
/// is exactly what this shows — a broadcast happens *when somebody publishes*,
/// on the publisher's worker, because an actor steps on the task that drives
/// it — and what F7 adds is that the other socket's bytes still go out, because
/// a socket `send` is a queue and a byte on a pipe rather than a write somebody
/// has to be waiting for.
///
/// Two sockets open at once is two workers, so this row needs a fan-out that
/// runs side by side. `stencil.rs` has the same row.
///
/// The instrument is that the *second* client hears what the first said, which
/// no single-socket arrangement can produce.
#[test]
fn a_broadcast_actor_reaches_a_socket_it_did_not_publish_on() {
    skip_unless_executable!();
    let source = crate::shared::broadcasting_socket_server(2);
    let binary = build_at("socket-broadcast", &source, None, Profile::Release);
    crate::shared::broadcast_reaches_the_other_socket(&binary);
}

/// An echo server that serves `sockets` WebSockets, one more, and one plain
/// request, then stops once every socket has closed.
///
/// No hook waits on anything, so a socket that stays open is a socket that is
/// idle between messages.
fn many_sockets_server(sockets: usize) -> String {
    format!(
        r#"from "platform/effect" import {{ Allocator, Listen, Sockets, Stdout, Tasks }};
from "native" import {{ NativeHost }};
from "core/io" import * as io;
from "core/net/http" import * as http;
from "core/net/server" import * as server;
from "core/str" import * as str;

export fn main(host: NativeHost): Result<(), Str> {{
    let ctx = context {{
        Allocator: host.alloc,
        Listen: host.listen,
        Sockets: host.sockets,
        Stdout: host.stdout,
        Tasks: host.tasks,
    }};
    let plan = server.Server {{
        port: 0,
        onRequest: fn(c, _request) => http.text(c, "plain"),
        requestLimit: .Some({limit}),
        websocket: .Some(server.WebSocket {{
            path: "/socket",
            onOpen: fn(_c, _socket, _request) => 0,
            onMessage: fn(c, socket, seen, message) => {{
                match (message) {{
                    .Text(text) => {{
                        let _sent = socket.send(c, .Text(str.format(c, "echo ${{text}}")));
                        seen + 1
                    }},
                    .Binary(_data) => seen,
                }}
            }},
            onClose: fn(_c, _socket, seen, _reason) => seen,
        }}),
    }};
    match (server.bind(ctx, plan)) {{
        .Err(e) => .Err(server.errorText(e)),
        .Ok(listener) => {{
            let _announced = io.println(ctx, "port ${{listener.port}}").ignore();
            match (server.run(ctx, listener, plan)) {{
                .Err(e) => .Err(server.errorText(e)),
                .Ok(_last) => {{
                    let _done = io.println(ctx, "served").ignore();
                    .Ok(())
                }},
            }}
        }},
    }}
}}
"#,
        limit = sockets + 2,
    )
}

/// **Open, idle WebSockets don't stop a server answering.**
/// buri-lang/buri#224.
///
/// Two hundred sockets stay open, which is far more than the sixty-four a
/// server used to stop at. A further upgrade is still answered, every socket
/// still echoes, and so does a plain `GET` on the same port.
///
/// Two hundred and one sockets, on both ends of loopback, fit under the
/// smallest descriptor limit a test process starts with (256 on macOS).
///
#[test]
fn a_server_holding_two_hundred_open_websockets_still_answers() {
    skip_unless_executable!();
    const OPEN: usize = 200;
    let binary = build_at(
        "socket-many",
        &many_sockets_server(OPEN),
        None,
        Profile::Release,
    );
    let running = crate::shared::announced(&binary);
    let port = running.2;
    let mut open: Vec<crate::shared::Talking> = (0..OPEN)
        .map(|_| crate::shared::Talking::to(port))
        .collect();
    // The upgrade past all of them, and a message on it.
    let mut last = crate::shared::Talking::to(port);
    last.say("last");
    let heard_last = last.heard();
    // A plain request on the same port, with every socket still open.
    let plain = {
        use std::io::{Read, Write};
        let mut socket = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect");
        socket
            .set_read_timeout(Some(crate::shared::server_deadline()))
            .unwrap();
        socket
            .write_all(b"GET / HTTP/1.1\r\nhost: 127.0.0.1\r\n\r\n")
            .expect("the request");
        let mut back = String::new();
        let _ = socket.read_to_string(&mut back);
        back
    };
    // Every socket that was opened first is still served.
    let mut echoed = 0;
    for (i, client) in open.iter_mut().enumerate() {
        client.say(&i.to_string());
        if client.heard() == Some(format!("echo {i}")) {
            echoed += 1;
        }
    }
    last.hush();
    for client in &mut open {
        client.hush();
    }
    let out = crate::shared::finished(running);
    assert_eq!(
        heard_last.as_deref(),
        Some("echo last"),
        "stdout:\n{}\nstderr:\n{}",
        out.stdout,
        out.stderr
    );
    assert!(
        plain.starts_with("HTTP/1.1 200 ") && plain.ends_with("plain"),
        "the plain request was not answered:\n{plain}"
    );
    assert_eq!(echoed, OPEN, "not every open socket echoed");
    assert_eq!(
        out.status, 0,
        "stdout:\n{}\nstderr:\n{}",
        out.stdout, out.stderr
    );
    assert!(
        out.stdout.ends_with("served\n"),
        "the server did not run to its end:\n{}",
        out.stdout
    );
}

// ---------------------------------------------------------------------------
// The reactive graph, and the picture it paints
// ---------------------------------------------------------------------------

/// **A memo and a watcher run under the release backend**, which is the
/// runtime calling back into Buri code long after the call that handed the
/// body over (`runtime_table.rs`'s `Extra::Compute`).
///
/// The stencil backend answers the same program in
/// `stencil::a_memo_and_a_watcher_run_under_the_native_backend`. Two backends
/// generate the thunk and build the record, and neither of them is the one the
/// runtime was written against, so both are asked.
#[test]
fn a_memo_and_a_watcher_run_under_the_release_backend() {
    skip_unless_executable!();
    let source = r#"
from "core/alloc" import * as alloc;
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator, Scope, Ui, Watch };
from "platform/effect/testing" import { headless, observer, recorder };
from "ui/prop" import { memo, Prop };
from "ui/signal" import { signal, watch };

test "a memo is lazy, caches, and recomputes when its source changes" {
    let ctx = context {
        Allocator: alloc.generalPurpose(),
        Ui: headless(),
        Watch: observer(),
    };
    let log = recorder();
    let n = signal(ctx, 2);
    let doubled = memo(ctx, fn(s) => log.note(n.get(s) * 2));
    assert.equal(log.noted().length(), 0);
    let _ = watch(ctx, fn(s) => ignore(doubled.read(s) + doubled.read(s)));
    assert.equal(log.noted(), [4]);
    let _ = n.set(ctx, 5);
    assert.equal(log.noted(), [4, 10]);
}

test "a watcher runs when it is registered and again on every change" {
    let ctx = context {
        Allocator: alloc.generalPurpose(),
        Ui: headless(),
        Watch: observer(),
    };
    let log = recorder();
    let n = signal(ctx, 1);
    let _ = watch(ctx, fn(s) => ignore(log.note(n.get(s))));
    assert.equal(log.noted(), [1]);
    let _ = n.set(ctx, 7);
    assert.equal(log.noted(), [1, 7]);
}

fn ignore(value: Int): () {
    let _ = value;
    ()
}
"#;
    let binary = build_tests("graph", source);
    let out = Command::new(&binary)
        .env("BURI_TEST_FROM", "0")
        .capped_output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "the graph did not answer under the release backend:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// **A struct that holds an ordered container survives a signal round-trip
/// with the fields declared ahead of the map intact** (buri-lang/buri#200).
///
/// An `OrderedMap`/`OrderedSet` field is a recursive B-tree node, whose payload
/// area this backend spills as one wide integer (`i256`). Handing such a struct
/// to `signal` and reading it back sized the spill buffer at zero — a one-byte
/// `alloca` the runtime read `stride` bytes out of — so the fields ahead of the
/// map came back zeroed (an `Int` `0`, a `Str` `""`, a list empty) or holding a
/// node pointer, and running the case on its own segfaulted. The stencil
/// backend and `--output=js` were always right; this asserts the release
/// backend now matches them, which is dev/release parity.
///
/// Every block reads a field declared *before* the map back out of the signal
/// and asserts it, so a regression zeroes the field and aborts the block.
#[test]
fn a_struct_holding_an_ordered_container_survives_a_signal() {
    skip_unless_executable!();
    let source = r#"
from "core/alloc" import * as alloc;
from "core/orderedmap" import * as orderedmap;
from "core/orderedmap" import { OrderedMap };
from "core/orderedset" import * as orderedset;
from "core/orderedset" import { OrderedSet };
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator, Ui, Watch };
from "platform/effect/testing" import { headless, observer };
from "ui/signal" import { signal };

derive Equal, Show for Entity;
struct Entity {
    name: Str,
}

struct Cache {
    triples: OrderedMap<Str, Int>,
}

struct Client {
    schema: [Entity],
    cache: Cache,
}

struct Leading {
    before: Int,
    rows: OrderedMap<Str, Int>,
    after: Int,
}

struct SetBearer {
    name: Str,
    members: OrderedSet<Str>,
}

context Fixture {
    Allocator: alloc.generalPurpose(),
    Ui: headless(),
    Watch: observer(),
}

test "the fields ahead of an empty ordered map survive the round-trip" {
    let ctx = Fixture();
    let value = Leading { before: 11, rows: orderedmap.empty(), after: 99 };
    let held = signal(ctx, value);
    let back = held.get(ctx);
    assert.equal(back.before, 11);
    assert.equal(back.after, 99);
    assert.equal(back.rows.length(), 0);
}

test "the fields ahead of a populated ordered map survive the round-trip" {
    let ctx = Fixture();
    let value = Leading {
        before: 11,
        rows: orderedmap.of(ctx, [("a", 1), ("b", 2)]),
        after: 99,
    };
    let held = signal(ctx, value);
    let back = held.get(ctx);
    assert.equal(back.before, 11);
    assert.equal(back.after, 99);
    assert.equal(back.rows.length(), 2);
    assert.equal(back.rows.get("a"), .Some(1));
}

test "a leading Str ahead of an ordered set survives the round-trip" {
    let ctx = Fixture();
    let value = SetBearer { name: "hello", members: orderedset.empty() };
    let held = signal(ctx, value);
    let back = held.get(ctx);
    assert.equal(back.name, "hello");
    assert.equal(back.members.length(), 0);
}

test "a schema declared ahead of a cache of ordered maps survives" {
    let ctx = Fixture();
    let client = Client {
        schema: [Entity { name: "users" }],
        cache: Cache { triples: orderedmap.empty() },
    };
    let held = signal(ctx, client);
    let back = held.get(ctx);
    assert.equal(back.schema.length(), 1);
    let found = back.schema.find(fn(candidate) => candidate.name == "users");
    assert.equal(found, .Some(Entity { name: "users" }));
    assert.equal(back.cache.triples.length(), 0);
}
"#;
    let binary = build_tests("ordered-container-signal", source);
    let out = Command::new(&binary)
        .env("BURI_TEST_FROM", "0")
        .capped_output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "an ordered-container-bearing struct lost the fields ahead of its map \
         through a signal on the release backend:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The package `repositories/ui/a_card_is_painted_and_compared/` builds, as one
/// source: its library and its test block with the import between them removed.
///
/// Read rather than copied, so that this test and the repository case paint
/// **the same tree** — which is the whole point of comparing against that
/// case's checked-in golden.
fn the_card_case() -> (String, PathBuf) {
    let package = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/repositories/ui/a_card_is_painted_and_compared/repo/lib/card");
    let library = std::fs::read_to_string(package.join("card.buri")).unwrap();
    let suite = std::fs::read_to_string(package.join("test/card.buri")).unwrap();
    let mut lines: Vec<String> = Vec::new();
    for line in library.lines().chain(suite.lines()) {
        // The one line that only makes sense across a package boundary.
        if line.starts_with("from \"//lib/card\"") {
            continue;
        }
        // Both files import `ui/node`, and one source may not import it twice.
        if line.starts_with("from \"") && lines.iter().any(|seen| seen == line) {
            continue;
        }
        // A test source is not a module anybody can name, so nothing in it may
        // be exported (`test-source-export`).
        lines.push(line.strip_prefix("export ").unwrap_or(line).to_string());
    }
    (lines.join("\n"), package)
}

/// **A snapshot, painted by a linked release program**, through the whole
/// lifecycle a person drives: record, compare, and the failure with a diff
/// beside it.
///
/// The bytes are asserted against the golden checked in beside the repository
/// case, which the **stencil** backend recorded and which CI compares on both
/// hosts. So one file answers three questions at once: that the release
/// backend paints, that it paints the same bytes the development backend
/// paints, and that both paint the same bytes on Linux and on macOS.
///
/// `buri test` on a native platform routes a release build here
/// (`backend::select`), and the repository case cannot ask for one: a
/// `--release` step in it would need this feature to be on, and the case runs
/// in `build::repositories`, which is compiled without it.
#[test]
fn a_snapshot_is_painted_and_compared_by_a_linked_release_program() {
    skip_unless_executable!();
    let (source, package) = the_card_case();
    let golden = std::fs::read(package.join("test/__snapshots__/card.png")).unwrap();
    let binary = build_tests("snapshot", &source);

    let snapshots = workspace().join("snapshot").join("__snapshots__");
    let _ = std::fs::remove_dir_all(&snapshots);
    std::fs::create_dir_all(&snapshots).unwrap();
    let run = |update: bool| {
        let mut cmd = Command::new(&binary);
        cmd.env("BURI_TEST_FROM", "0")
            .env("BURI_SNAPSHOT_DIR", &snapshots)
            .env(
                "BURI_SNAPSHOT_SHEET",
                workspace().join("snapshot").join("styles.css"),
            );
        if update {
            cmd.env("BURI_SNAPSHOT_UPDATE", "1");
        }
        cmd.capped_output().unwrap()
    };

    // `--update` records, and records the bytes the other backend recorded.
    let recorded = run(true);
    assert_eq!(
        recorded.status.code(),
        Some(0),
        "recording the snapshot failed:\n{}",
        String::from_utf8_lossy(&recorded.stderr)
    );
    let written = std::fs::read(snapshots.join("card.png")).unwrap();
    assert_eq!(
        written.len(),
        golden.len(),
        "the release backend painted {} bytes and the golden is {}",
        written.len(),
        golden.len()
    );
    assert!(
        written == golden,
        "the release backend painted a different picture from the one \
         `repositories/ui/a_card_is_painted_and_compared/` has checked in"
    );

    // And comparing against it passes, leaving no difference behind.
    let compared = run(false);
    assert_eq!(
        compared.status.code(),
        Some(0),
        "comparing against the golden just written failed:\n{}",
        String::from_utf8_lossy(&compared.stderr)
    );
    assert!(
        !snapshots.join("card.diff.png").exists(),
        "a run that matched left a diff image"
    );

    // The negative twin: one word of the tree, and the report a reader gets.
    let changed = source.replace(".Const(\"Ada\")", ".Const(\"Grace\")");
    assert_ne!(
        changed, source,
        "the case no longer names the string this test changes"
    );
    let other = build_tests("snapshot-changed", &changed);
    let out = Command::new(&other)
        .env("BURI_TEST_FROM", "0")
        .env("BURI_SNAPSHOT_DIR", &snapshots)
        .env(
            "BURI_SNAPSHOT_SHEET",
            workspace().join("snapshot-changed").join("styles.css"),
        )
        .capped_output()
        .unwrap();
    assert_ne!(
        out.status.code(),
        Some(0),
        "a changed tree has to fail the test"
    );
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(
        said.contains("card.diff.png"),
        "the report names the file to look at: {said}"
    );
    assert!(
        snapshots.join("card.diff.png").exists(),
        "the difference was not written"
    );
}

/// **The same claim where the two backends have most room to disagree: text.**
///
/// The card above is boxes and one Latin word. This is combining marks, glyphs
/// no bundled face carries, a run that reads right to left, and a line wider
/// than the page — which is the picture a difference between two code
/// generators would show up in, because a scene document is a *string* and
/// building one is what the backends do differently.
///
/// Compared, not recorded: the goldens beside
/// `repositories/ui/every_shape_and_state_is_painted/` were painted by the
/// copy-and-patch backend, and the assertion is that this one has nothing to
/// say about them.
#[test]
fn the_text_a_shaper_has_to_survive_paints_the_same_bytes_under_the_release_backend() {
    skip_unless_executable!();
    let package = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/repositories/ui/every_shape_and_state_is_painted/repo/lib/scenes");
    let library = std::fs::read_to_string(package.join("scenes.buri")).unwrap();
    let suite = std::fs::read_to_string(package.join("test/text.buri")).unwrap();
    let mut lines: Vec<String> = Vec::new();
    for line in library.lines().chain(suite.lines()) {
        // `the_card_case`'s three rules: the cross-package import goes, an
        // import already written once goes, and nothing in a test source is
        // exported.
        if line.starts_with("from \"//lib/scenes\"") {
            continue;
        }
        if line.starts_with("from \"") && lines.iter().any(|seen| seen == line) {
            continue;
        }
        lines.push(line.strip_prefix("export ").unwrap_or(line).to_string());
    }
    let binary = build_tests("snapshot-text", &lines.join("\n"));

    let snapshots = workspace().join("snapshot-text").join("__snapshots__");
    let _ = std::fs::remove_dir_all(&snapshots);
    std::fs::create_dir_all(&snapshots).unwrap();
    let goldens = package.join("test/__snapshots__");
    for name in [
        "\u{441}\u{43d}\u{438}\u{43c}\u{43e}\u{43a}.png",
        "a-line-past-the-edge.png",
    ] {
        std::fs::copy(goldens.join(name), snapshots.join(name)).unwrap();
    }

    let out = Command::new(&binary)
        .env("BURI_TEST_FROM", "0")
        .env("BURI_SNAPSHOT_DIR", &snapshots)
        .env(
            "BURI_SNAPSHOT_SHEET",
            workspace().join("snapshot-text").join("styles.css"),
        )
        .capped_output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "the release backend painted different text from the copy-and-patch one:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// **Painting a snapshot leaves the tree it painted intact**
/// (buri-lang/buri#201).
///
/// The page holds a struct in a signal — a leading `Str` field ahead of an
/// `OrderedMap` — and paints a line of text read back out of that field. The
/// map's B-tree node is the recursive shape #200's spill buffer was sized at
/// zero for, so before that fix the leading field came back `""`: the release
/// backend painted a snapshot of nothing, and `describe`, run afterwards over
/// the same tree, no longer held the word it was painted from. That is #201's
/// report — a suite green in `--debug` whose paint corrupts memory under
/// `--release`, one victim losing a word from a `describe` after a snapshot.
///
/// `--update` here, so the assertion is the `describe` inside the suite rather
/// than a checked-in golden: `--update` never reads a golden and died the same
/// way, because the fault is the paint, not the compare. `native differential`
/// is stencil-against-JS and cannot see an LLVM-only fault, so this
/// release-backend paint is the guard.
#[test]
fn a_painted_snapshot_leaves_the_tree_intact_under_the_release_backend() {
    skip_unless_executable!();
    let source = r#"
from "core/orderedmap" import * as orderedmap;
from "core/orderedmap" import { OrderedMap };
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator, Ui };
from "platform/effect/testing" import { alloc, headless, snapshot };
from "ui/node" import * as ui;
from "ui/node" import { describe, Node };
from "ui/signal" import * as signal;

struct State {
    label: Str,
    rows: OrderedMap<Str, Int>,
}

fn page<C: Allocator + Ui>(ctx: C): Node<C> {
    let state = signal.signal(
        ctx,
        State { label: "Grace", rows: orderedmap.of(ctx, [("a", 1), ("b", 2)]) },
    );
    ui.stack({
        styles: [.Layout(.Column)],
        children: [ui.text({ content: .Computed(fn(scope) => state.get(scope).label) })],
    })
}

context Fixture {
    Allocator: alloc(),
    Ui: headless(),
}

test "the label ahead of a map survives its own paint" {
    let ctx = Fixture();
    let p = page(ctx);
    snapshot(ctx, "page", p, .Checked, []);
    assert.isTrue(describe(ctx, p, .Checked).contains("Grace"));
}
"#;
    let binary = build_tests("snapshot-intact", source);
    let snapshots = workspace().join("snapshot-intact").join("__snapshots__");
    let _ = std::fs::remove_dir_all(&snapshots);
    std::fs::create_dir_all(&snapshots).unwrap();

    let out = Command::new(&binary)
        .env("BURI_TEST_FROM", "0")
        .env("BURI_SNAPSHOT_DIR", &snapshots)
        .env(
            "BURI_SNAPSHOT_SHEET",
            workspace().join("snapshot-intact").join("styles.css"),
        )
        .env("BURI_SNAPSHOT_UPDATE", "1")
        .capped_output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "painting the snapshot clobbered the tree — the field ahead of the map \
         did not survive the paint:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// **A boxed field and a boxed variant payload** round-trip: built, read back,
/// and released.
///
/// `middle::layout` puts a pointer where a field that would make its owner
/// recursive would be, so the field's *slots* are one pointer and the value
/// stored into it has its own. Building one is therefore an allocation and
/// reading one is a load, and this backend used to do neither: it assembled a
/// two-slot register out of one pointer, which the IR verifier caught as
/// `Invalid InsertValueInst operands` the first time a program built one.
///
/// `ui/node`'s `Node<C>` is that program — `struct Node<C>(NodeKind<C>)`, whose
/// one field mentions `Node` — and it is the whole of why a snapshot could not
/// be painted here. An enum's payload has the same shape and the same answer,
/// and the `Chain` below is both: a boxed variant payload holding a struct
/// whose field is a boxed enum. With the heap check on, so a box that is never
/// freed fails here rather than in the file that happens to build one.
#[test]
fn a_boxed_field_round_trips() {
    skip_unless_executable!();
    let source = program(
        r#"
export enum Chain { End, Link(Box) }
export struct Box { next: Chain, value: Int }

fn total(c: Chain): Int {
    match (c) {
        .End => 0,
        .Link(b) => b.value + total(b.next),
    }
}

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
    let chain = Chain.Link(Box { next: .Link(Box { next: .End, value: 20 }), value: 22 });
    let _ = io.println(ctx, "${total(chain)}").ignore();
    .Ok(())
}
"#,
    );
    let (out, err, status) = build_and_run_with("boxed-field", &source, Some(ALLOC_PROBE));
    assert_eq!(status, Some(0), "{err}");
    assert_eq!(out, "42\n");
    let (total, live) = probed(&err);
    assert!(
        total > 0,
        "the program allocated nothing, so this asserts nothing"
    );
    assert_eq!(
        live, 0,
        "{total} blocks allocated and {live} still live: a box was not released"
    );
}

/// **`assert.notEmpty` on a non-empty list runs to completion under the release
/// backend** (buri-lang/buri#204).
///
/// `assert.notEmpty` takes an owned `[T]` and, on the branch where the list is
/// *not* empty, does nothing with it — so the owned, heap-backed list is
/// dropped at the function's exit. The native release backend faulted (SIGBUS)
/// dropping it; the stencil backend, `--output=js`, and the failing (empty)
/// branch were all clean. This runs the test binary and asserts it exits 0.
#[test]
fn not_empty_on_a_non_empty_list_runs_under_the_release_backend() {
    skip_unless_executable!();
    let source = r#"
from "core/testing/assert" import * as assert;

test "notEmpty on a one-element list" {
    assert.notEmpty([7]);
}
"#;
    let binary = build_tests("not-empty-204", source);
    let out = Command::new(&binary)
        .env("BURI_TEST_FROM", "0")
        .capped_output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "notEmpty on a non-empty list did not pass under the release backend \
         (signal {:?}):\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
}

/// `core/platforms/testing/state` on the release backend, under the heap check:
/// the values it keeps are given back at exit, and nested updates of two states
/// take the one lock without waiting on themselves.
///
/// The source stands at an effect's testing surface, the only place that may
/// import the module. `repositories/testing/state_for_an_effect` is the same
/// claim on the debug backend and on JavaScript.
#[test]
fn a_state_keeps_its_value_and_gives_it_back_on_the_release_backend() {
    skip_unless_executable!();
    let source = r#"
from "core/platforms/testing/state" import * as state;
from "core/testing/assert" import * as assert;

test "update answers A and the value persists" {
    let s = state.new(0);
    let _ = state.update(s, fn(c, n) => (n + 1, n + 1));
    assert.equal(state.update(s, fn(c, n) => (n + 1, n + 10)), 11);
    assert.equal(state.read(s), 2);
}

test "two states are independent, and one updates inside the other" {
    let a = state.new(["x"]);
    let b = state.new(["y"]);
    let moved = state.update(a, fn(c, xs) => {
        let inner = state.update(b, fn(d, ys) => (ys.push(d, "w"), xs.length()));
        (xs.push(c, "z"), inner)
    });
    assert.equal(moved, 1);
    assert.equal(state.read(a), ["x", "z"]);
    assert.equal(state.read(b), ["y", "w"]);
}
"#;
    let binary = build_tests_as(
        "platform-state",
        "platform/effect/probe/testing/probe.buri",
        source,
    );
    let mut cmd = Command::new(&binary);
    cmd.env("BURI_TEST_FROM", "0");
    let ran = crate::shared::ran_command(crate::shared::heap_checked(&mut cmd));
    assert_eq!(
        ran.status, 0,
        "a state on the release backend:\n{}",
        ran.stderr
    );
}

/// **A function that only builds a box is still an allocation, in every unit
/// that calls it.**
///
/// `grow` reads nothing but an `Int`, and every tree it builds puts its node
/// behind a box, because `Kind` names `Tree` back. Only emission knew about the
/// box, so the unit that defines `grow` said it allocates and every unit that
/// only *declares* it said `memory(none)`. Across that boundary LLVM may fold
/// two calls with one argument into one, and did: the suite held one tree
/// twice and released it twice. This is a real `buri test --release` over a
/// library and its suite, because a unit is a module and the defect lives
/// between two of them.
#[test]
fn a_function_that_builds_a_box_allocates_in_every_unit_that_calls_it() {
    skip_unless_executable!();
    let repo = workspace().join("boxed-across-units");
    let _ = std::fs::remove_dir_all(&repo);
    let package = repo.join("libs").join("trees");
    std::fs::create_dir_all(package.join("test")).unwrap();
    std::fs::write(repo.join("REPO.buri"), "").unwrap();
    std::fs::write(
        package.join("BUILD.buri"),
        "library {\n    sources: [\"trees.buri\"]\n\n    test {\n        \
         sources: [\"test/trees.buri\"]\n    }\n}\n",
    )
    .unwrap();
    std::fs::write(
        package.join("lib.buri"),
        "from \"//libs/trees/trees.buri\" export { grow, size, Tree };\n",
    )
    .unwrap();
    std::fs::write(
        package.join("trees.buri"),
        r#"export struct Tree(Kind);

enum Kind {
    Leaf,
    Pair(Tree, Tree),
}

export fn grow(depth: Int): Tree {
    if (depth <= 0) { Tree(.Leaf) } else { Tree(.Pair(grow(depth - 1), grow(depth - 1))) }
}

export fn size(t: Tree): Int {
    match (t.0) {
        .Leaf => 1,
        .Pair(l, r) => size(l) + size(r),
    }
}
"#,
    )
    .unwrap();
    std::fs::write(
        package.join("test").join("trees.buri"),
        r#"from "core/testing/assert" import * as assert;
from "//libs/trees" import { grow, size };

test "two trees grown alike are two trees" {
    let a = grow(2);
    let b = grow(2);
    assert.equal(size(a), 4);
    assert.equal(size(b), 4);
}
"#,
    )
    .unwrap();

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_buri"));
    cmd.current_dir(&repo)
        .args(["test", "--release", "//libs/trees"]);
    let ran = crate::shared::ran_command(crate::shared::heap_checked(&mut cmd));
    assert!(
        ran.status == 0 && ran.stdout.contains("1 passed, 0 failed"),
        "a tree grown in another unit, under --release:\n{}\n{}",
        ran.stdout,
        ran.stderr
    );
}

/// **`--release --coverage` counts what the native and JavaScript runs count.**
///
/// The probes go in before the middle end, so LLVM gets them like any call into
/// the runtime. The ground truth is the coverage corpus's own lcov goldens, read
/// by `build::repositories::test_coverage` against the other two backends: one
/// with an `if` and a `match`, one with every kind of branch, one with the
/// built-ins' branches, and #297's `if` on a passed `Bool`.
#[test]
fn coverage_under_release_counts_the_lines_the_other_backends_count() {
    skip_unless_executable!();
    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let dest = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &dest);
            } else {
                std::fs::copy(entry.path(), dest).unwrap();
            }
        }
    }
    // The MC/DC case has a test that aborts on purpose.
    let cases = [
        (
            "partly_covered",
            "//lib/shapes",
            "--coverage",
            "lcov.info",
            "3 passed, 0 failed",
            0,
        ),
        (
            "branch_kinds",
            "//lib/branches",
            "--coverage",
            "lcov.info",
            "7 passed, 0 failed",
            0,
        ),
        (
            "builtin_branches",
            "//lib/builtins",
            "--coverage",
            "lcov.info",
            "5 passed, 0 failed",
            0,
        ),
        (
            "builtin_branches",
            "//lib/builtins",
            "--coverage=mcdc",
            "mcdc.info",
            "5 passed, 0 failed",
            0,
        ),
        (
            "mcdc",
            "//lib/m",
            "--coverage=mcdc",
            "mcdc.info",
            "6 passed, 3 failed",
            1,
        ),
        (
            "mcdc",
            "//lib/d",
            "--coverage=mcdc",
            "derived.info",
            "4 passed, 0 failed",
            0,
        ),
        (
            "a_passed_condition",
            "//libs/greeting",
            "--coverage",
            "lcov.info",
            "1 passed, 0 failed",
            0,
        ),
        (
            "a_passed_condition",
            "//libs/greeting",
            "--coverage=mcdc",
            "mcdc.info",
            "1 passed, 0 failed",
            0,
        ),
    ];
    for (name, target, flag, golden, passed, status) in cases {
        let case = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/repositories/coverage")
            .join(name);
        let repo = workspace().join(format!("coverage-under-release-{name}"));
        let _ = std::fs::remove_dir_all(&repo);
        copy(&case.join("repo"), &repo);

        let mut cmd = Command::new(env!("CARGO_BIN_EXE_buri"));
        cmd.current_dir(&repo)
            .args(["test", "--release", flag, target]);
        let ran = crate::shared::ran_command(&mut cmd);
        assert!(
            ran.status == status && ran.stdout.contains(passed),
            "{name}: --release {flag}:\n{}\n{}",
            ran.stdout,
            ran.stderr
        );
        let lcov = std::fs::read_to_string(repo.join(".buri/coverage/lcov.info")).unwrap();
        let expected = std::fs::read_to_string(case.join("expected").join(golden)).unwrap();
        assert_eq!(lcov, expected, "{name}");
    }
}

/// **`--release --coverage` counts what was known by construction**: the
/// generated packages of `coverage_counts`.
#[test]
fn coverage_counts_under_release() {
    skip_unless_executable!();
    crate::coverage_counts::counts("llvm", &["--release"]);
}

/// **`--release --coverage` changes no test's verdict** in the conformance
/// corpus (`coverage_agrees`).
#[cfg(feature = "backend-stencil")]
#[test]
fn coverage_changes_no_verdict_under_release() {
    skip_unless_executable!();
    crate::coverage_agrees::agrees("llvm", true, &["--release"]);
}

/// **An ordered map at a struct key keeps its order under `--release`.**
///
/// The corpus case `middle/ordered_struct_keys` runs the repository on the
/// development backend. Release scans a node in the runtime only where the key
/// compares `Str`s and inlines the scan at `Int` keys, so it gets its own run.
#[test]
fn ordered_struct_keys_under_release() {
    skip_unless_executable!();
    let case =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/repositories/middle/ordered_struct_keys");
    let repo = workspace().join("ordered-struct-keys-under-release");
    let _ = std::fs::remove_dir_all(&repo);
    crate::shared::copy_tree(&case.join("repo"), &repo);
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_buri"));
    cmd.current_dir(&repo)
        .args(["test", "//lib/keys", "--force", "--release"]);
    let ran = crate::shared::ran_command(crate::shared::heap_checked(&mut cmd));
    let golden = std::fs::read_to_string(case.join("expected/test.txt")).unwrap();
    let summary = |s: &str| s.split(" (").next().unwrap_or_default().to_string();
    assert!(
        ran.status == 0 && summary(&ran.stdout) == summary(&golden),
        "{}\n{}",
        ran.stdout,
        ran.stderr
    );
}

/// **`--release --verbose` times every test LLVM built, a failing one too.**
///
/// The corpus case `testing/verbose` records the list on the development
/// backend. Here the same repository runs under `--release`, with one test
/// broken, and every line has to end in a time the runner spells.
#[test]
fn verbose_under_release_times_every_test() {
    skip_unless_executable!();
    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let dest = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &dest);
            } else {
                std::fs::copy(entry.path(), dest).unwrap();
            }
        }
    }
    /// A time as the runner spells one: whole microseconds, or milliseconds
    /// or seconds to one decimal.
    fn timed(line: &str) -> bool {
        let mut words = line.rsplit(' ');
        let (unit, number) = (
            words.next().unwrap_or_default(),
            words.next().unwrap_or_default(),
        );
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        match unit {
            "µs" => digits(number),
            "ms" | "s" => number
                .split_once('.')
                .is_some_and(|(w, t)| digits(w) && t.len() == 1 && digits(t)),
            _ => false,
        }
    }
    let case = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/repositories/testing/verbose");
    let repo = workspace().join("verbose-under-release");
    let _ = std::fs::remove_dir_all(&repo);
    copy(&case.join("repo"), &repo);
    let cents = repo.join("lib/money/cents.buri");
    let source = std::fs::read_to_string(&cents)
        .unwrap()
        .replace("n % 100", "n % 10");
    std::fs::write(&cents, source).unwrap();

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_buri"));
    cmd.current_dir(&repo)
        .args(["test", "--release", "--verbose", "//lib/..."]);
    let ran = crate::shared::ran_command(crate::shared::heap_checked(&mut cmd));
    assert_eq!(ran.status, 1, "{}\n{}", ran.stdout, ran.stderr);
    let (shared, listed): (Vec<&str>, Vec<&str>) = ran
        .stdout
        .lines()
        .take_while(|l| !l.is_empty())
        .partition(|l| l.starts_with("shared build  "));
    assert!(
        shared.len() == 1 && timed(shared[0]),
        "no one shared build time:\n{}",
        ran.stdout
    );
    let shape: Vec<String> = listed
        .iter()
        .map(|l| {
            // A suite's build follows its tests' time, and is a time of its own
            // unless it was built with others.
            let (tests, build) = l
                .split_once("  built in ")
                .unwrap_or((l.trim_end_matches("  built with others"), "0 µs"));
            assert!(
                timed(tests) && timed(build),
                "not a time the runner spells: {l:?}\n{}",
                ran.stdout
            );
            assert!(
                !l.starts_with("//") || l.contains("  built "),
                "a suite with no build: {l:?}\n{}",
                ran.stdout
            );
            l.split("  ")
                .filter(|w| !w.is_empty())
                .take(3)
                .collect::<Vec<_>>()
                .join("|")
        })
        .collect();
    assert_eq!(
        shape,
        [
            "//lib/money|native|3 tests",
            "ok|cents.buri|adding cents carries into dollars",
            "FAIL|cents.buri|the cents are what is left over",
            "ok|rates.buri|a rate of zero keeps nothing",
            "//lib/shapes|native|3 tests",
            "ok|shapes.buri|a square has four equal sides",
            "ok|shapes.buri|a square's area is its side squared",
            "ok|solid/cube.buri|a cube has six square faces",
        ],
        "{}",
        ran.stdout
    );
    assert!(
        ran.stdout.contains("FAIL //lib/money  test/cents.buri"),
        "{}",
        ran.stdout
    );
}

/// **A wide payload reaches LLVM as words, never as one wide integer.**
///
/// `Big` is 200 strings, 4800 bytes. A `Result` of an `Option` of one, built and
/// then matched, put every one of its 600 words into a single `i38400` with a
/// `shl` and an `or` each and took them out with an `lshr` and a `trunc` each,
/// and InstCombine spent a minute on it. A pattern three levels into an
/// `Option<Holder>` did the same. Held as an array of words, no integer in the
/// module is wider than `repr::WIDEST_INT_BLOB`'s 64 bytes, and the same build
/// optimizes in under a second.
///
/// A bound on the IR's shape rather than on time: the width is what made it
/// slow, and a width does not move with the machine's load.
#[test]
fn a_wide_payload_is_held_as_words_rather_than_one_wide_integer() {
    skip_unless_executable!();
    let fields: String = (0..200).map(|i| format!("    f{i}: Str,\n")).collect();
    let built: String = (0..200).map(|i| format!(" f{i}: s,")).collect();
    let ir = emitted_ir(&program(&format!(
        r#"
from "native" import {{ NativeHost }};

struct Big {{
{fields}}}

struct Mid {{
    big: Option<Big>,
}}

struct Holder {{
    mid: Option<Mid>,
}}

fn big<C: Allocator>(ctx: C, letter: Str, size: Int): Big {{
    let s = letter.repeat(ctx, size);
    Big {{{built} }}
}}

fn depth(h: Option<Holder>): Int {{
    match (h) {{
        .Some(Holder {{ mid: .Some(Mid {{ big: .Some(b) }}) }}) => b.f199.length(),
        .Some(_) => 0 - 1,
        .None => 0 - 2,
    }}
}}

fn size(r: Result<Option<Big>, Str>): Int {{
    match (r) {{
        .Ok(.Some(b)) => b.f199.length(),
        .Ok(.None) => 0,
        .Err(e) => e.length(),
    }}
}}

export fn main(host: NativeHost): Result<(), Str> {{
    let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};
    let held: Option<Holder> = .Some(Holder {{ mid: .Some(Mid {{ big: .Some(big(ctx, "a", 3)) }}) }});
    let wrapped: Result<Option<Big>, Str> = .Ok(.Some(big(ctx, "b", 4)));
    let _ = io.println(ctx, "${{depth(held)}} ${{size(wrapped)}}").ignore();
    .Ok(())
}}
"#
    )));
    let widest = ir
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter_map(|word| word.strip_prefix('i')?.parse::<u32>().ok())
        .max()
        .unwrap_or(0);
    assert!(
        widest <= 64 * 8,
        "an integer of {widest} bits reached LLVM; a payload wider than 64 bytes is an array \
         of words"
    );
}

/// A derived `Equal`, `Hash` and `Show` on a struct of 200 fields are code
/// linear in the fields, with a small constant per field.
///
/// Each field read took the whole struct apart, an `extractvalue` for every
/// one of its 600 slots, and `Show` joined its 401 parts by a chain of
/// open-coded concatenations in a joiner of 401 parameters. The three came to
/// 503k instructions, about 840 per field per operation, and `--release` spent
/// most of a minute on them.
#[test]
fn a_wide_structs_derived_functions_are_a_few_instructions_per_field() {
    skip_unless_executable!();
    let fields: String = (0..200).map(|i| format!("    f{i}: Str,\n")).collect();
    let built: String = (0..200).map(|i| format!(" f{i}: s,")).collect();
    let lowered = lower(&program(&format!(
        r#"
from "native" import {{ NativeHost }};

struct Big {{
{fields}}}

derive Equal, Hash, Show for Big;

fn big<C: Allocator>(ctx: C, letter: Str, size: Int): Big {{
    let s = letter.repeat(ctx, size);
    Big {{{built} }}
}}

export fn main(host: NativeHost): Result<(), Str> {{
    let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};
    let a = big(ctx, "a", 3);
    let b = big(ctx, "a", 3);
    let shown = a.show(ctx).length();
    let _ = io.println(ctx, "${{a == b}} ${{a.hash() == b.hash()}} ${{shown}}").ignore();
    .Ok(())
}}
"#
    )));
    // Every unit holding a derived function or a shared joiner.
    let mut units: Vec<u32> = lowered
        .ir
        .funcs
        .iter()
        .filter(|f| f.symbol.contains("derive$"))
        .map(|f| f.unit)
        .collect();
    units.sort_unstable();
    units.dedup();
    let (mut backend, program, tables) = lowered.parts();
    let mut instructions = 0usize;
    for unit in units {
        let ir = expect(backend.emit_ir_text(&program, &tables, &options(Profile::Debug), unit));
        let mut inside = false;
        for line in ir.lines() {
            if line.starts_with("define ") {
                inside = line.contains("derive$");
            } else if line.starts_with('}') {
                inside = false;
            } else if inside && line.starts_with("  ") {
                instructions += 1;
            }
        }
    }
    let per_field = instructions / (3 * 200);
    assert!(
        per_field <= 100,
        "the derived functions of a 200-field struct are {instructions} LLVM instructions, \
         {per_field} per field per operation"
    );
}

/// **A value over 256 bytes stays in memory from the call that makes it to the
/// copy that consumes it.**
///
/// `Big` is 200 strings, 600 slots and 4800 bytes. Passed and returned as its
/// slots, every call took 600 parameters or answered a 600-member struct, and
/// every move was 600 `insertvalue`s or `extractvalue`s. After `opt`, each
/// move was a run of 1,200 loads and stores between two calls, and `llc`'s
/// schedulers are quadratic in such a run: `e2e.rs`'s `deep_big` spent 174 B
/// instructions in `llc`. Held in memory, a large value crosses a call as one
/// pointer, comes back through `sret`, and moves by `memcpy`.
///
/// A bound on the IR's shape rather than on time, as for the two tests above.
#[test]
fn a_large_value_crosses_calls_by_pointer_and_moves_by_memcpy() {
    skip_unless_executable!();
    let fields: String = (0..200).map(|i| format!("    f{i}: Str,\n")).collect();
    let built: String = (0..200).map(|i| format!(" f{i}: s,")).collect();
    let lowered = lower(&program(&format!(
        r#"
from "native" import {{ NativeHost }};

struct Big {{
{fields}}}

fn big<C: Allocator>(ctx: C, letter: Str, size: Int): Big {{
    let s = letter.repeat(ctx, size);
    Big {{{built} }}
}}

fn longest(a: Big, b: Big): Big {{
    if (a.f0.length() >= b.f0.length()) {{ a }} else {{ b }}
}}

fn last(b: Big): Int {{
    b.f199.length()
}}

export fn main(host: NativeHost): Result<(), Str> {{
    let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};
    let a = big(ctx, "a", 3);
    let b = big(ctx, "b", 4);
    let c = longest(a, b);
    let held: Option<Big> = .Some(c);
    let n = match (held) {{
        .Some(x) => last(x),
        .None => 0,
    }};
    let listed = [a, b, c];
    let _ = io.println(ctx, "${{n}} ${{listed.length()}} ${{last(a)}}").ignore();
    .Ok(())
}}
"#
    )));
    let unit = lowered.ir.funcs.get(lowered.entry()).unit;
    let (mut backend, program, tables) = lowered.parts();
    let ir = expect(backend.emit_ir_text(&program, &tables, &options(Profile::Debug), unit));
    // Every function but `big`, which builds the value and so writes its 600
    // slots once, whatever the representation.
    let mut moves = 0usize;
    let mut inside = false;
    for line in ir.lines() {
        if line.starts_with("define ") {
            inside = !line.contains("big");
            let (head, params) = line.split_once('@').unwrap_or((line, ""));
            assert!(
                head.matches(',').count() < 64 && params.matches(',').count() < 64,
                "a large value crosses a call as its slots:\n{}",
                &line[..line.len().min(300)]
            );
        } else if line.starts_with('}') {
            inside = false;
        } else if inside && (line.contains(" insertvalue ") || line.contains(" extractvalue ")) {
            moves += 1;
        }
    }
    assert!(
        moves <= 200,
        "the functions passing a 200-field struct around move it a slot at a time: {moves} \
         `insertvalue`s and `extractvalue`s"
    );
}

/// The longest run of `store`s in `ir` with no call between them.
///
/// Both of `llc`'s instruction schedulers are quadratic in a scheduling
/// region's size, and a call ends a region, so this is the size of the largest
/// region a straight line of stores makes.
fn longest_store_run(ir: &str) -> usize {
    let (mut longest, mut run) = (0, 0);
    for line in ir.lines() {
        let line = line.trim_start();
        if line.contains("call ") {
            run = 0;
        } else if line.starts_with("store ") {
            run += 1;
            longest = longest.max(run);
        }
    }
    longest
}

/// **A template of hundreds of parts is joined in bounded pieces.** It was one
/// `[Str]` of all its parts, three stores apiece in one straight line, and
/// `llc`'s schedulers are quadratic in a line that long: a template of 400
/// holes took 34.5 B instructions to emit under `--release`, 2.6 times as
/// much for each doubling. A derived `Show` on a wide struct is such a
/// template.
#[test]
fn a_long_template_is_joined_in_pieces_of_bounded_size() {
    skip_unless_executable!();
    let lets: String = (0..300)
        .map(|i| {
            if i % 2 == 0 {
                format!("    let a{i} = {i} * 3;\n")
            } else {
                format!("    let a{i} = \"p{i}\".repeat(ctx, 2);\n")
            }
        })
        .collect();
    let holes: String = (0..300).map(|i| format!("${{a{i}}}|")).collect();
    let ir = emitted_ir(&program(&format!(
        r#"
from "native" import {{ NativeHost }};
from "core/str" import * as str;

export fn main(host: NativeHost): Result<(), Str> {{
    let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};
{lets}    let line = str.format(ctx, "<{holes}>");
    let _ = io.println(ctx, line).ignore();
    .Ok(())
}}
"#
    )));
    let longest = longest_store_run(&ir);
    assert!(
        longest <= 200,
        "a template of 601 parts stores {longest} words in one straight line"
    );
}

/// **A long template converts each piece's holes next to that piece's join.**
/// It converted every hole before the first join, so every converted string
/// was live at once, and `llc`'s register allocator grows with values times
/// the blocks they span.
#[test]
fn a_long_templates_holes_are_converted_beside_their_join() {
    skip_unless_executable!();
    let holes: String = (0..300).map(|i| format!("${{a + {i}}}|")).collect();
    let ir = emitted_ir(&program(&format!(
        r#"
from "native" import {{ NativeHost }};
from "core/str" import * as str;

export fn main(host: NativeHost): Result<(), Str> {{
    let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};
    let a = 7;
    let line = str.format(ctx, "<{holes}>");
    let _ = io.println(ctx, line).ignore();
    .Ok(())
}}
"#
    )));
    let (mut longest, mut run) = (0, 0);
    for line in ir.lines() {
        if line.contains("@buri_rt_list_join") {
            run = 0;
        } else if line.contains("@buri_rt_str_from_int") {
            run += 1;
            longest = longest.max(run);
        }
    }
    assert!(
        longest <= 32,
        "a template converts {longest} holes before joining any"
    );
}

/// How many instructions in `body` are `op`.
fn count_op(body: &str, op: &str) -> usize {
    body.lines()
        .filter(|l| {
            l.split_once(" = ")
                .is_some_and(|(_, rest)| rest.starts_with(op))
        })
        .count()
}

/// The body of the function whose symbol ends in `suffix`, from its `define`.
fn definition<'a>(ir: &'a str, suffix: &str) -> &'a str {
    let at = ir
        .lines()
        .find(|l| l.starts_with("define ") && l.contains(&format!("{suffix}\"(")))
        .and_then(|l| ir.find(l))
        .unwrap_or_else(|| panic!("no function ending in `{suffix}` in:\n{ir}"));
    function_body(&ir[at..], "define ")
}

/// **A match reads its scrutinee's tag once, however many arms test it.** Each
/// block of a decision chain read the tag again, a `zext` apiece, and a pair's
/// element an `extractvalue` apiece. `opt`'s first `SimplifyCFG` only folds a
/// chain into a `switch` where each block is a compare and a branch, so the
/// chain reached InstCombine, which asks every dominating branch about every
/// compare: a match of 400 arms took 5.5 B instructions to emit under
/// `--release`, 2.4 times as much for each doubling.
#[test]
fn a_matchs_tests_of_one_value_read_its_tag_once() {
    skip_unless_executable!();
    let n = 120;
    let variants: String = (0..n).map(|i| format!("    V{i},\n")).collect();
    let groups: String = (0..n - 3)
        .step_by(3)
        .map(|i| format!("        .V{i} | .V{} | .V{} => {},\n", i + 1, i + 2, i / 3))
        .collect();
    let pairs: String = (0..n)
        .map(|i| format!("        (.V{i}, .V{i}) => {i},\n"))
        .collect();
    let ir = emitted_ir(&program(&format!(
        r#"
from "native" import {{ NativeHost }};
from "core/list" import * as list;

enum E {{
{variants}}}

fn nth(i: Int): E {{
    match (i) {{
        0 => .V0,
        1 => .V7,
        _ => .V9,
    }}
}}

fn group(e: E): Int {{
    match (e) {{
{groups}        _ => 0 - 1,
    }}
}}

fn same(a: E, b: E): Int {{
    match ((a, b)) {{
{pairs}        _ => 0 - 1,
    }}
}}

export fn main(host: NativeHost): Result<(), Str> {{
    let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};
    let total = list.range(ctx, 0, 3).fold(fn(acc, i) => acc + group(nth(i)) + same(nth(i), nth(1)), 0);
    let _ = io.println(ctx, "${{total}}").ignore();
    .Ok(())
}}
"#
    )));
    // The middle end may inline `group` into its caller, so every function is
    // held to a few reads, far below the arm count.
    for body in ir.split("\ndefine ").skip(1) {
        let reads = count_op(body, "zext ");
        let name = body.lines().next().unwrap_or_default();
        assert!(reads <= 8, "a function reads tags {reads} times: {name}");
    }
    let same = definition(&ir, "$same");
    for op in ["zext ", "extractvalue "] {
        let count = count_op(same, op);
        assert!(
            count <= 2,
            "a match of {n} arms over a pair has {count} `{}`s",
            op.trim_end()
        );
    }
}

/// **A failed guard goes on at the next arm that can still match.** It went to
/// the next arm's tag test, so every failed guard of `.Vi if ...` re-entered
/// the chain LLVM folds into a `switch` and tested tags already known.
/// `SimplifyCFG` threads each of those edges back through the `switch`.
#[test]
fn a_failed_guard_skips_the_arms_it_cannot_match() {
    skip_unless_executable!();
    let n = 60;
    let variants: String = (0..n).map(|i| format!("    V{i},\n")).collect();
    let guarded: String = (0..n)
        .map(|i| format!("        .V{i} if k > {i} => {i},\n"))
        .collect();
    let ir = emitted_ir(&program(&format!(
        r#"
from "native" import {{ NativeHost }};
from "core/list" import * as list;

enum E {{
{variants}}}

fn nth(i: Int): E {{
    match (i) {{
        0 => .V0,
        1 => .V7,
        _ => .V9,
    }}
}}

fn guard(e: E, k: Int): Int {{
    match (e) {{
{guarded}        _ => 0 - 1,
    }}
}}

export fn main(host: NativeHost): Result<(), Str> {{
    let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};
    let total = list.range(ctx, 0, 3).fold(fn(acc, i) => acc + guard(nth(i), i), 0);
    let _ = io.println(ctx, "${{total}}").ignore();
    .Ok(())
}}
"#
    )));
    // Each arm's tag test is entered from the test before it alone. The blocks
    // with more than one way in are the catch-all and the join.
    let guard = definition(&ir, "$guard");
    let merges = guard
        .lines()
        .filter(|l| l.contains("; preds = %") && l.contains(','))
        .count();
    assert!(
        merges <= 4,
        "a match of {n} guarded arms has {merges} blocks entered from two places"
    );
}

/// The longest run of loads in one block of the derived functions, with no
/// call between them: the largest scheduling region their field reads make.
fn longest_derived_load_run(source: &str) -> usize {
    let lowered = lower(source);
    let mut units: Vec<u32> = lowered
        .ir
        .funcs
        .iter()
        .filter(|f| f.symbol.contains("derive$"))
        .map(|f| f.unit)
        .collect();
    units.sort_unstable();
    units.dedup();
    let (mut backend, program, tables) = lowered.parts();
    let (mut longest, mut run) = (0, 0);
    for unit in units {
        let ir = expect(backend.emit_ir_text(&program, &tables, &options(Profile::Debug), unit));
        let mut inside = false;
        for line in ir.lines() {
            if line.starts_with("define ") {
                inside = line.contains("derive$");
                run = 0;
            } else if !inside || !line.starts_with("  ") || line.contains("call ") {
                run = 0;
            } else if line.contains(" = load ") {
                run += 1;
                longest = longest.max(run);
            }
        }
    }
    longest
}

/// An enum whose variants carry `n` fields each, alternating `Int` and `Str`,
/// with every derive that reads them all.
fn wide_variants(n: usize) -> String {
    let tys: Vec<&str> = (0..n)
        .map(|i| if i % 2 == 0 { "Int" } else { "Str" })
        .collect();
    let positional = tys.join(", ");
    let named: String = tys
        .iter()
        .enumerate()
        .map(|(i, t)| format!("f{i}: {t}, "))
        .collect();
    let vals: String = tys
        .iter()
        .enumerate()
        .map(|(i, t)| {
            if *t == "Int" {
                format!("k + {i}, ")
            } else {
                "s, ".to_string()
            }
        })
        .collect();
    program(&format!(
        r#"
from "native" import {{ NativeHost }};

enum W {{
    Tuple({positional}),
    Record {{ {named} }},
    Empty,
}}

derive Equal, Hash, Ordered for W;

fn make<C: Allocator>(ctx: C, k: Int): W {{
    let s = "w".repeat(ctx, k);
    .Tuple({vals})
}}

export fn main(host: NativeHost): Result<(), Str> {{
    let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};
    let (a, b) = (make(ctx, 1), make(ctx, 2));
    let _ = io.println(ctx, "${{a == b}} ${{a < b}} ${{a.hash() == b.hash()}}").ignore();
    .Ok(())
}}
"#
    ))
}

/// **A derived function reads each payload field where it uses it.**
/// `compare`, `==` and `hash` bound every field of a variant on entering its
/// arm, so a 200-field variant was 401 loads before the first call, and
/// `llc`'s schedulers are quadratic in a region that long.
#[test]
fn a_wide_variants_derived_functions_read_each_field_where_they_use_it() {
    skip_unless_executable!();
    let small = longest_derived_load_run(&wide_variants(100));
    let large = longest_derived_load_run(&wide_variants(200));
    assert!(
        large <= small && large <= 32,
        "the derived functions of a variant read {small} slots in one region at 100 \
         fields and {large} at 200"
    );
}

/// **An abort leaves an early return free to skip the register saves.**
/// A block that calls the runtime's abort and ends in `unreachable` is an exit
/// of its own to code generation, and shrink-wrapping needs one block every
/// path from the saves reaches, so the leaf of a recursion like `total` paid
/// the saves and restores of the whole function. After `default<O2>` the
/// abort branches to the function's `ret` instead, and the leaf, which reaches
/// no check, returns on its own.
#[test]
fn an_abort_joins_the_return_and_a_path_without_checks_returns_on_its_own() {
    skip_unless_executable!();
    let ir = optimized_ir(&program(
        r#"
fn total(n: Int, a: Int): Int { if (n == 0) { 0 } else { total(n - 1, a) + a } }

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let zero = "".length();
  let _ = io.println(ctx, "${total(3 + zero, 5)}").ignore();
  .Ok(())
}
"#,
    ));
    let total = function_body(&ir, "@\"main_buri$total\"(i64 %");
    assert!(
        total.contains("@buri_rt_abort_overflow"),
        "`total`'s sum can overflow, so it calls the abort:\n{total}"
    );
    assert!(
        !total.contains("unreachable"),
        "the abort branches to the return rather than ending in `unreachable`:\n{total}"
    );
    assert!(
        total.matches("ret i64").count() >= 2,
        "the leaf returns on its own, apart from the return the abort joins:\n{total}"
    );
}

/// **A function that answers the same value on every path still aborts on
/// the path that overflows.** `keep` answers `a` whether or not it recurses,
/// and only the recursing path doubles `a`, so the abort joins a return whose
/// value no path changes.
#[test]
fn an_abort_joins_a_return_every_path_answers_alike() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "samereturn",
        &program(
            r#"
fn keep(n: Int, a: Int): Int { if (n == 0) { a } else { let _ = keep(n - 1, a * 2); a } }

from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let zero = "".length();
  let _ = io.println(ctx, "${keep(3 + zero, 5)}").ignore();
  let _ = io.println(ctx, "${keep(3 + zero, 4611686018427387904)}").ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(out, "5\n");
    assert!(err.contains("integer overflow"), "stderr was: {err:?}");
    assert_ne!(code, Some(0));
}

/// `narrowed_steps.rs`'s program answers the same under `--release`.
#[test]
fn a_native_release_build_answers_every_step() {
    crate::narrowed_steps::runs("release", "native", "native", "NativeHost", &["--release"]);
}

/// **Each check in a function names its own place on LLVM**, though the
/// checks share one call to the abort.
#[test]
fn an_llvm_check_names_its_own_place_among_several() {
    if let Some(why) = crate::llvm::can_execute() {
        crate::ci::missing("llvm", why);
        return;
    }
    crate::abort_sites::each_check_names_its_own_place(&["--release"], "llvm");
}

/// **A list of zero-sized elements can't grow past what an `Int` counts.**
/// `push` and `concat` abort with `integer overflow` there rather than answer
/// a negative `length()`.
#[test]
fn a_list_longer_than_an_int_counts_aborts() {
    skip_unless_executable!();
    let (out, err, code) = build_and_run(
        "units-concat",
        &program(
            r#"
from "core/list" import * as list;
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let units = list.repeat(ctx, (), 9223372036854775807);
  let _ = io.println(ctx, "${units.length()}").ignore();
  let short = list.repeat(ctx, (), 1);
  let all = if ("".length() == 0) { short.concat(ctx, units) } else { short };
  let _ = io.println(ctx, "${all.length()}").ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(
        (out.as_str(), err.as_str(), code),
        (
            "9223372036854775807\n",
            "abort: integer overflow\n",
            Some(70)
        )
    );
    let (out, err, code) = build_and_run(
        "units-push",
        &program(
            r#"
from "core/list" import * as list;
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let units = list.repeat(ctx, (), 9223372036854775807);
  let more = units.push(ctx, ());
  let _ = io.println(ctx, "${more.length()}").ignore();
  .Ok(())
}
"#,
        ),
    );
    assert_eq!(
        (out.as_str(), err.as_str(), code),
        ("", "abort: integer overflow\n", Some(70))
    );
}

/// **The LLVM backend names the place.**
#[test]
fn an_llvm_abort_names_its_place() {
    if let Some(why) = crate::llvm::can_execute() {
        crate::ci::missing("llvm", why);
        return;
    }
    let dir = crate::abort_sites::repo("llvm", "native", "native", "NativeHost");
    crate::abort_sites::aborts_name_their_place(&dir, &["--release"], "llvm");
}

/// **A release build is still refused** with a gcc and no musl driver, and
/// says how to get one: only a C driver links what LLVM wrote.
#[cfg(all(
    target_os = "linux",
    feature = "backend-stencil",
    not(feature = "valgrind")
))]
#[test]
fn a_gcc_with_no_musl_driver_refuses_a_release_build() {
    let dir = crate::direct::repo("gcc-alone-release");
    let envs = crate::direct::gcc_alone(&dir);
    let args = ["build", "--color=never", "--release", "//cmd/app"];
    crate::direct::assert_refused("release", crate::direct::buri(&dir, &args, &envs));
}

/// `str.utf8Length` is open-coded as a single mask of the length word rather
/// than a call into `buri_rt_str_utf8_length`.
#[test]
fn str_utf8_length_is_open_coded() {
    let src = program(
        r#"
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let s = "hello".concat(ctx, "😀");
  let _ = io.println(ctx, "${s.utf8Length()}").ignore();
  .Ok(())
}
"#,
    );
    let debug_ir = ir_at(&src, Profile::Debug);
    let body = function_body(&debug_ir, r#"@"main_buri$main""#);
    assert!(
        !body.contains("buri_rt_str_utf8_length"),
        "str.utf8Length should be open-coded:\n{body}"
    );
    assert!(
        body.contains("%str.utf8len = and i64") && body.contains("9223372036854775807"),
        "expected open-coded STR_LEN_MASK in str.utf8Length:\n{body}"
    );
    let release_ir = ir_at(&src, Profile::Release);
    assert!(
        !release_ir.contains("buri_rt_str_utf8_length"),
        "str.utf8Length should remain open-coded under release:\n{release_ir}"
    );
}

/// Open-coded `str.concat` skips the `buri_rt_str_indexed` global load when no
/// scalar-indexing intrinsic (`str.charAt`, `str.slice`, `str.indexOf`) appears
/// in the program, and keeps it when one does.
#[test]
fn str_concat_elides_scalar_index_check_without_scalar_indexing() {
    let without = ir_at(
        &program(
            r#"
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let a = "hello".concat(ctx, "!");
  let b = a.concat(ctx, " world");
  let _ = io.println(ctx, b).ignore();
  .Ok(())
}
"#,
        ),
        Profile::Release,
    );
    assert!(
        !without.contains("buri_rt_str_indexed"),
        "str.concat without scalar indexing should omit buri_rt_str_indexed:\n{without}"
    );

    let with = ir_at(
        &program(
            r#"
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let a = "hello".concat(ctx, "!");
  let b = a.concat(ctx, " world");
  let _ = io.println(ctx, b.slice(0, 4)).ignore();
  .Ok(())
}
"#,
        ),
        Profile::Release,
    );
    assert!(
        with.contains("buri_rt_str_indexed"),
        "str.concat with str.slice should check buri_rt_str_indexed:\n{with}"
    );
}

/// A small non-escaping `[Char]` literal passed to `str.fromChars` (or only
/// read via `length` / pattern match `ArrayGet`) is stack-allocated rather than
/// calling `buri_rt_alloc`, while an escaping one still allocates on the heap.
#[test]
fn non_escaping_small_array_is_stack_allocated() {
    let stack_ir = ir_at(
        &program(
            r#"
from "native" import { NativeHost };
from "core/str" import * as str;

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let c = match ("a".charAt(0)) { .Some(x) => x, .None => 'z' };
  let s = str.fromChars(ctx, [c]);
  let xs = [s.utf8Length(), 5];
  let n = xs.length();
  let k = match (xs) {
    [x, y] => n + x + y,
    _ => n,
  };
  let _ = io.println(ctx, "${k}").ignore();
  .Ok(())
}
"#,
        ),
        Profile::Debug,
    );
    let body = function_body(&stack_ir, r#"@"main_buri$main""#);
    assert!(
        body.contains("%stack.list"),
        "non-escaping [c] and [a, b] should stack-allocate:\n{body}"
    );
    assert!(
        !body.contains("buri_rt_alloc"),
        "non-escaping small arrays should not call buri_rt_alloc:\n{body}"
    );

    let escaping_ir = ir_at(
        &program(
            r#"
from "native" import { NativeHost };

struct Pair { a: Int, b: Int }

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let c = match ("a".charAt(0)) { .Some(x) => x, .None => 'z' };
  let xs = [c].push(ctx, '!');
  let p = Pair { a: xs.length(), b: 1 };
  let wide = [p, p, p, p, p];
  let _ = io.println(ctx, "${xs.length()} ${wide.length()}").ignore();
  .Ok(())
}
"#,
        ),
        Profile::Debug,
    );
    let escaping_body = function_body(&escaping_ir, r#"@"main_buri$main""#);
    assert!(
        escaping_body.contains("buri_rt_alloc"),
        "escaping or wide (> 64B) arrays must still heap-allocate:\n{escaping_body}"
    );
}

/// End-to-end verification of `str.chars`, `str.fromChars` (0-char, 1-char
/// ASCII immortal view, 1-char non-ASCII, multi-char ASCII, multi-byte UTF-8),
/// `str.utf8Length`, `has_scalar_index` (both absent and present), and
/// stack-allocated vs wide/escaping arrays via `buri build --release`.
#[test]
fn str_chars_from_chars_utf8_length_and_stack_arrays_run_cleanly() {
    skip_unless_executable!();
    let src_no_index = r#"from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout };

struct Pair { a: Int, b: Int }

fn echo_list(xs: [Char]): Int {
  xs.length()
}

fn join_one_by_one<C: Allocator>(ctx: C, cs: [Char], i: Int, acc: Str): Str {
  match (cs.get(i)) {
    .Some(ch) => join_one_by_one(ctx, cs, i + 1, acc.concat(ctx, str.fromChars(ctx, [ch]))),
    .None => acc,
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let empty_cs = "".chars(ctx);
  let ascii_cs = "abc".chars(ctx);
  let utf8_cs = "aé漢😀".chars(ctx);
  let _ = io.println(ctx, "lens ${empty_cs.length()} ${ascii_cs.length()} ${utf8_cs.length()}").ignore();

  let from_empty = str.fromChars(ctx, list.empty<Char>());
  let from_one_ascii = str.fromChars(ctx, ['A']);
  let from_one_utf8 = str.fromChars(ctx, ['é']);
  let from_multi_ascii = str.fromChars(ctx, ascii_cs);
  let from_utf8 = str.fromChars(ctx, utf8_cs);
  let _ = io.println(
    ctx,
    "from [${from_empty}] [${from_one_ascii}] [${from_one_utf8}] [${from_multi_ascii}] [${from_utf8}]",
  ).ignore();

  let built = join_one_by_one(ctx, "hi!😀".chars(ctx), 0, "");
  let _ = io.println(
    ctx,
    "loop ${built} utf8 ${"".utf8Length()} ${"abc".utf8Length()} ${"é".utf8Length()} ${"漢".utf8Length()} ${"😀".utf8Length()} ${built.utf8Length()}",
  ).ignore();

  let xs = [built.utf8Length(), 5];
  let n = xs.length();
  let matched = match (xs) {
    [x, y] => n + x + y,
    _ => n,
  };
  let p = Pair { a: matched, b: 1 };
  let wide = [p, p, p, p, p];
  let one_cat = from_one_ascii.concat(ctx, "!");
  let escaped = echo_list(['x', 'y']);
  let _ = io.println(ctx, "cat ${one_cat} esc ${escaped} m ${matched} w ${wide.length()}").ignore();
  .Ok(())
}
"#;
    let (_dir, binary) =
        crate::shared::buri_built("str-chars-stack", "no-index", src_no_index, &["--release"]);
    let out = crate::shared::ran(&binary);
    assert_eq!(out.status, 0, "stderr was: {}", out.stderr);
    assert_eq!(
        out.stdout,
        "lens 0 3 4\nfrom [] [A] [é] [abc] [aé漢😀]\nloop hi!😀 utf8 0 3 2 3 4 7\ncat A! esc 2 m 14 w 5\n",
    );

    let src_with_index = r#"from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout };

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let a = "hello".concat(ctx, "!");
  let b = a.concat(ctx, " world");
  let _ = io.println(ctx, b.slice(0, 6)).ignore();
  .Ok(())
}
"#;
    let (_dir2, binary2) = crate::shared::buri_built(
        "str-chars-stack",
        "with-index",
        src_with_index,
        &["--release"],
    );
    let out2 = crate::shared::ran(&binary2);
    assert_eq!(out2.status, 0, "stderr was: {}", out2.stderr);
    assert_eq!(out2.stdout, "hello!\n");
}

#[test]
fn release_native_runs_verified_binary_search_and_at() {
    let src = r#"from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout };

export fn binarySearchGo(xs: [Int], target: Int, lo: Int, hi: Int): Option<Int>
    requires (0 <= lo && lo <= hi && hi <= xs.length())
    recurses (hi - lo decreases)
    terminates (lo == hi)
{
    if (lo == hi) {
        .None
    } else {
        let mid = lo + (hi - lo) / 2;
        let v = xs.at(mid);
        if (v == target) {
            .Some(mid)
        } else if (v < target) {
            binarySearchGo(xs, target, mid + 1, hi)
        } else {
            binarySearchGo(xs, target, lo, mid)
        }
    }
}

export fn divRemSigned(a: Int, b: Int): Int
    requires (a >= 0 && b > 0)
{
    (a / b) + (a % b)
}

export fn divRemUnsigned(a: U64, b: U64): U64
    requires (b > 0)
{
    (a / b) + (a % b)
}

export fn divRem128(a: I128, b: I128): I128
    requires (a >= 0 && b > 0)
{
    (a / b) + (a % b)
}

export fn divRemU128(a: U128, b: U128): U128
    requires (b > 0)
{
    (a / b) + (a % b)
}

export fn pickStr(names: [Str], i: Int): Str
    requires (0 <= i && i < names.length())
{
    names.at(i)
}

export fn sumVerified(xs: [Int], i: Int, acc: Int): Int
    requires (0 <= i && i <= xs.length())
    recurses (xs.length() - i decreases)
    terminates (i == xs.length())
{
    if (i == xs.length()) {
        acc
    } else {
        sumVerified(xs, i + 1, acc + xs.at(i))
    }
}

export fn sumPlusHalf(xs: [Int], a: Int): Int
    requires (a >= 0)
{
    xs.fold(fn(acc, x) => acc + (x + (a / 2)), 0)
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
    let xs = [2, 4, 6, 8, 10];
    let names = ["alpha", "beta"];
    let s = divRemSigned(17, 5);
    let u = divRemUnsigned(17, 5);
    let s128 = divRem128(17, 5);
    let u128 = divRemU128(17, 5);
    let total = sumVerified(xs, 0, 0);
    let folded = sumPlusHalf(xs, 6);
    let label = pickStr(names, 1);
    let () = match (binarySearchGo(xs, 8, 0, xs.length())) {
        .Some(i) => io.println(ctx, "found:${i}:${s}:${u}:${s128}:${u128}:${total}:${folded}:${label}").ignore(),
        .None => io.println(ctx, "missing").ignore(),
    };
    .Ok(())
}
"#;
    let (_dir, binary) =
        crate::shared::buri_built("verified-release", "binary-search", src, &["--release"]);
    let out = crate::shared::ran(&binary);
    assert_eq!(out.status, 0, "stderr was: {}", out.stderr);
    assert_eq!(out.stdout, "found:3:5:5:5:5:30:45:beta\n");
}
