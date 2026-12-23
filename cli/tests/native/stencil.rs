//! The copy-and-patch backend, through the whole native pipeline, linked, and
//! **run**.
//!
//! The bar every backend suite here is held to: a Buri program goes
//! front end -> `middle::run` -> `middle::native` -> `middle::lower` ->
//! `backend::stencil` -> object -> `cc` -> executable, and the executable prints
//! what the language says it prints. Nothing short of that is evidence about a
//! backend whose whole output is bytes.
//!
//! This file is deliberately *narrower* than `llvm.rs`: it holds the
//! programs that exercise the pieces this backend has that no other does — the
//! frame-threaded convention, the hand-written `main`, the `crt` marshalling,
//! the constant pool as its own relocated section, the functions a unit
//! generates for itself — plus the two questions no `test` block inside the
//! language can ask: what is still live at exit, and whether two emissions are
//! the same bytes. The whole-language question is `agreement.rs`'s and the
//! conformance corpus's, where stencil is a column beside the other backend
//! rather than a suite of its own.
//!
//! Every test here starts with the same guard: a host with no stencil library
//! (no C compiler, or macOS on x86-64, which none is built for) and one with no
//! entry point to put in front of it (no machine today, now that `asm.rs`
//! writes a SysV `main`) have no backend to ask, and skip rather than fail —
//! printing which of the two it was, one line per test. That is the "degrades
//! rather than breaks" clause of the dependency bar applied to the suite,
//! without the silence that would make a skipped suite look like a passing one.
use crate::hang::Capped;
use crate::stencil_host::unavailable_reason as stencil_unavailable_reason;
use buri::build::buildfile::{Arch, Platform};
use buri::build::link::{self, Row};
use buri::build::workspace::Workspace;
use buri::compiler::backend::runtime_native::{ARCHIVE, ARCHIVE_NAME, AVAILABLE};
use buri::compiler::backend::stencil::{self as stencil, abi as stencil_abi, Stencil};
use buri::compiler::backend::LinkOptions;
use buri::compiler::backend::{Backend, Emitted, Native, Options, Profile, Target, Units};
use buri::compiler::driver;
use buri::compiler::middle::{self, monomorphize};
use buri::compiler::modules::Role;
use buri::diagnostics::{Diagnostics, SourceMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

/// Why this host cannot build and run a stencil artifact, or `None`.
///
/// Two conditions, and each is a real one: no runtime archive means nothing to
/// link against, and `stencil_host::unavailable_reason` is "this host has a stencil
/// library *and* an entry point to put in front of it" answered as a sentence.
/// Both of this repository's machines are covered today — x86-64 Linux runs
/// since `asm.rs` gained its SysV shim — so what is left is a host whose `cc`
/// could not build the library, and macOS on x86-64, which no library is built
/// for at all.
///
/// It used to be four conditions, with `cfg!(target_os = "macos")` and
/// `cfg!(target_arch = "aarch64")` spelled out here. They are gone deliberately:
/// with three libraries the host question belongs to the backend, and a
/// suite that answered it for itself would have to be edited again the first
/// time this backend runs on a Linux runner. Everything below then runs
/// unchanged wherever the backend does.
fn skip_reason() -> Option<String> {
    if !AVAILABLE {
        return Some(String::from(
            "this toolchain carries no native runtime archive",
        ));
    }
    stencil_unavailable_reason()
}

/// Whether this host can build and run a stencil artifact. Where it cannot,
/// the test fails with the reason (`harness/ci.rs`).
pub fn supported() -> bool {
    match skip_reason() {
        Some(why) => !crate::ci::missing("stencil", &why),
        None => true,
    }
}

fn host_platform() -> Platform {
    if cfg!(target_os = "macos") {
        Platform::Macos
    } else {
        Platform::Linux
    }
}

/// A directory this *process* owns.
///
/// The process id is in the name because two overlapping `cargo test` runs
/// otherwise share `native-stencil/<name>`, and the second overwrites the
/// binary the first is executing — which on macOS is a child that never
/// returns rather than an error, and a full-suite run that never completes.
fn workspace(name: &str) -> PathBuf {
    crate::sweep::once();
    crate::sweep::claim("native-stencil", name);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("native-stencil-{}", std::process::id()))
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A C shim linked beside the program, whose destructor reports the
/// runtime's allocation counters once `main` has returned.
///
use crate::shard;
use crate::shared::{self, probed, Ran, ALLOC_PROBE};

/// The whole pipeline, for one snippet, with an optional C probe linked
/// beside it.
fn lowered(
    source: &str,
) -> (
    monomorphize::Program,
    buri::compiler::semantics::types::Tables,
) {
    let mut map = SourceMap::new();
    let analysis = driver::analyze_snippet(&mut map, "main", source, Role::Entry);
    assert!(
        !analysis.diagnostics.has_errors(),
        "the snippet did not compile: {:?}",
        analysis
            .diagnostics
            .items
            .iter()
            .map(|d| d.message.clone())
            .collect::<Vec<_>>()
    );
    let entry = analysis
        .started("main", "main")
        .expect("the snippet exports `main`");
    let paths: Vec<String> = analysis
        .loaded
        .modules
        .iter()
        .map(|m| m.path.clone())
        .collect();
    let mut diagnostics = Diagnostics::new();
    let mut program = monomorphize::run(
        &analysis.checked,
        paths,
        &mut diagnostics,
        monomorphize::Roots::Main(entry),
    );
    assert!(!diagnostics.has_errors(), "monomorphization failed");
    middle::use_runtime_seeks(&mut program, false);
    middle::run(&mut program, &middle::Options::default());
    // The native branch: derives, closure conversion, reference counting.
    // A real build calls this from `build/actions.rs`; here the test does, and
    // the backend is handed exactly what it is handed there.
    middle::native(&mut program);
    (program, analysis.checked.tables)
}

/// The whole pipeline, for one snippet, with an optional C probe linked
/// beside it.
pub fn build_with(name: &str, source: &str, probe: Option<&str>) -> PathBuf {
    // A probe is C, which only a link takes.
    let link = if probe.is_some() {
        shared::link_program
    } else {
        shared::place_program
    };
    build_linked_by(name, source, probe, link)
}

/// [`build_with`], linked by `link`: [`shared::driver_link`] for a test about
/// what the link does.
fn build_linked_by(
    name: &str,
    source: &str,
    probe: Option<&str>,
    link: fn(&[PathBuf], &Path) -> std::process::Output,
) -> PathBuf {
    let (program, tables) = lowered(source);
    let target = Target {
        platform: host_platform(),
        arch: None,
    };
    let opts = Options {
        profile: Profile::Debug,
        target,
    };
    let mut backend = Stencil::default();
    let units = match backend.emit(&program, &tables, &opts) {
        Ok(units) => units,
        Err(d) => panic!(
            "the backend refused the program: {:?}",
            d.items
                .iter()
                .map(|i| i.message.clone())
                .collect::<Vec<_>>()
        ),
    };
    assert!(!units.is_empty(), "no codegen units were emitted");

    let dir = workspace(name);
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
        // The product's driver for the compile too, not just for the link:
        // where the `musl-clang` tier is the answer to "which libc", it is the
        // program that puts musl's headers in front of glibc's, and an object
        // compiled by anything else is an object compiled against the wrong
        // ones. On the baked tier the driver is the host's own and the target
        // is a flag instead, which is what `product_compile_args` carries:
        // a probe compiled for glibc and linked against musl agrees only by
        // luck.
        let built = shared::product_cc()
            .arg("-c")
            .args(shared::product_compile_args())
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

    // **The product's link flags, not a bare one.** `build/link.rs` passes
    // `-dead_strip` on every macOS link, and `object.rs` sets
    // `MH_SUBSECTIONS_VIA_SYMBOLS` — which together mean a function nothing
    // *relocates to* is moved and then deleted. Linking these programs without
    // it measured a backend the build system does not produce: every program
    // here passed while `buri test` failed 977 of 997 conformance tests on the
    // same emitter. A harness that links more permissively than the product is
    // a harness that cannot see the product's bugs.
    //
    // `--gc-sections` is that same flag's Linux counterpart, and it was missing
    // here until the thread-door test asked what the link had stripped and got
    // an answer from a link that had stripped nothing
    // (`the_thread_door_is_emitted_and_is_stripped_as_far_as_the_container_allows`).
    // The Linux half now carries the whole "which libc" answer as well, and
    // that is why this is a call rather than a list: the flags are
    // `build/link.rs`'s own, and the driver is too, because the `musl-clang`
    // tier answers the libc question with the program.
    let out = link(&objects, &binary);
    assert!(
        out.status.success(),
        "the link failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    crate::sweep::kept::settle(&binary);
    binary
}

/// The pipeline up to the objects, for the questions that are about bytes
/// rather than about behaviour.
fn emitted(name: &str, source: &str) -> Vec<(String, Vec<u8>)> {
    let _ = name;
    let (program, tables) = lowered(source);
    let target = Target {
        platform: host_platform(),
        arch: None,
    };
    let opts = Options {
        profile: Profile::Debug,
        target,
    };
    let units = Stencil::default()
        .emit(&program, &tables, &opts)
        .unwrap_or_else(|d| panic!("refused: {:?}", messages(&d)));
    units.into_iter().map(|u| (u.name, u.bytes)).collect()
}

/// A program with enough of every shape the emitter's hot paths handle to be
/// worth comparing bytes over: a recursive enum (so `middle::layout` boxes a
/// field and `walk_rc` has a box to release), a struct of counted fields,
/// lists of them, strings built at run time, and the closure surface over all
/// of it.
///
/// Every claim about *how* this backend emits — that it reuses a lowering the
/// build already computed, that it compiles its units on a thread each, that a
/// folded twin is found by index rather than by name — is a claim that the
/// bytes did not move. This is the program those claims are made about, and it
/// is deliberately the shape the profile found: reference operations over
/// compound types, which is what `walk_rc` is, and enum payloads, which is
/// what carries a `Layout`'s per-variant offsets.
const EMITTER_SHAPES: &str = r#"
from "core/alloc" import * as alloc;
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;

enum Tree {
    Leaf,
    Node(Tree, Int, Tree),
}

struct Row {
    key: Str,
    values: [Int],
}

fn total(t: Tree): Int {
    match (t) {
        .Leaf => 0,
        .Node(l, k, r) => total(l) + k + total(r),
    }
}

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: alloc.generalPurpose() };
    let tree: Tree = .Node(.Node(.Leaf, 1, .Leaf), 2, .Node(.Leaf, 4, .Leaf));
    let rows = list.range(ctx, 0, 4).mapCtx(ctx, fn(c, i) => Row {
        key: str.format(c, "k${i}"),
        values: list.range(c, 0, 3).map(c, fn(j) => i * j),
    });
    let sum = rows.fold(fn(acc, r) => acc + r.values.sum(), 0);
    let kept = rows.filter(ctx, fn(r) => r.values.length() == 3);
    let keys = kept.map(ctx, fn(r) => r.key).join(ctx, ",");
    let walked = total(tree);
    let _ = io.println(host.stdout, str.format(ctx, "${walked} ${sum} ${keys}")).ignore();
    .Ok(())
}
"#;

fn messages(d: &Diagnostics) -> Vec<String> {
    d.items.iter().map(|i| i.message.clone()).collect()
}

fn run(name: &str, source: &str) -> Ran {
    run_with(name, source, None)
}

/// **Under the heap check**, like every other program this domain runs: the
/// rows here are whole programs run to completion, which is the population the
/// runtime's exit audit is a question about. A row that leaks now says so with
/// the runtime's own line and the status `shared::HEAP_CHECK_STATUS`, and the
/// rows that already assert a live-block count through a linked probe go on
/// asserting it — the two are the same claim reached from inside and from
/// outside, and neither is a substitute for the other.
fn run_with(name: &str, source: &str, probe: Option<&str>) -> Ran {
    crate::shared::ran_checked(&build_with(name, source, probe))
}

// -----------------------------------------------------------------------
// How the emission is arranged, and the bytes that must not move for it
// -----------------------------------------------------------------------

/// `Native::emit_units` is handed the `ir::Program` the build lowered for the
/// unit keys, and the object bytes are the ones `Backend::emit` produces from a
/// lowering of its own.
///
/// This is the property lowering once rests on. `middle::lower` is a pure
/// function of the program, so the two lowerings agree by construction and
/// recomputing one was pure waste — one second of an eight-second
/// `buri test //...` on a real repository, two whole-program `middle::rc`
/// analyses and two `middle::lower::run_with`s. What is asserted here is the
/// "by construction" half, over a program with a recursive enum, boxed
/// payloads, counted struct fields and a closure surface in it.
#[test]
fn the_builds_lowering_emits_the_bytes_the_backend_would_have_lowered_itself() {
    if !supported() {
        return;
    }
    let (program, tables) = lowered(EMITTER_SHAPES);
    let target = Target {
        platform: host_platform(),
        arch: None,
    };
    let opts = Options {
        profile: Profile::Debug,
        target,
    };

    let alone = Stencil::default()
        .emit(&program, &tables, &opts)
        .unwrap_or_else(|d| panic!("refused: {:?}", messages(&d)));

    let lowering = buri::compiler::middle::lower::run(&program, &tables);
    let mut handed = Stencil::default();
    let routes = handed
        .resolve(&lowering)
        .unwrap_or_else(|keys| panic!("no route for {keys:?}"));
    let adopted = handed
        .emit_units(&program, &tables, &opts, &lowering, &routes, Units::All)
        .unwrap_or_else(|d| panic!("refused: {:?}", messages(&d)));

    assert_eq!(alone.len(), adopted.len(), "the unit count moved");
    assert!(!alone.is_empty(), "the program emitted no units");
    for (a, b) in alone.iter().zip(&adopted) {
        assert_eq!(a.name, b.name, "the unit order moved");
        assert_eq!(a.bytes, b.bytes, "the bytes of {} moved", a.name);
    }
}

/// A backend value keeps nothing of one emission for the next: the same value
/// emits two different programs and answers each one's own bytes.
#[test]
fn a_backend_that_emitted_a_program_lowers_the_next_program_for_itself() {
    if !supported() {
        return;
    }
    let target = Target {
        platform: host_platform(),
        arch: None,
    };
    let opts = Options {
        profile: Profile::Debug,
        target,
    };
    let (first, first_tables) = lowered(EMITTER_SHAPES);
    let (second, second_tables) = lowered(
        r#"
from "core/alloc" import * as alloc;
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context { Allocator: alloc.generalPurpose() };
    let n = list.range(ctx, 0, 5).fold(fn(a, v) => a + v, 0);
    let _ = io.println(host.stdout, str.format(ctx, "${n}")).ignore();
    .Ok(())
}
"#,
    );

    let expected = Stencil::default()
        .emit(&second, &second_tables, &opts)
        .unwrap_or_else(|d| panic!("refused: {:?}", messages(&d)));

    let mut backend = Stencil::default();
    let _ = backend
        .emit(&first, &first_tables, &opts)
        .unwrap_or_else(|d| panic!("refused: {:?}", messages(&d)));
    let after = backend
        .emit(&second, &second_tables, &opts)
        .unwrap_or_else(|d| panic!("refused: {:?}", messages(&d)));

    assert_eq!(after.len(), expected.len());
    for (a, b) in after.iter().zip(&expected) {
        assert_eq!(a.name, b.name);
        assert_eq!(a.bytes, b.bytes, "the bytes of {} moved", a.name);
    }
}

/// The units are compiled on a thread each, and a build's output is compared
/// byte for byte, so two emissions of one program must be the same objects in
/// the same order.
///
/// `parallel::map` returns its results in input order and `compile_unit` is a
/// pure function of the whole-program tables — a `Jit`, a `Region` and a
/// `Layouts` memo of its own per unit. This is that promise asserted rather
/// than argued: it is what would break if a future unit read something another
/// unit wrote.
#[test]
fn emitting_one_program_twice_gives_the_same_objects_in_the_same_order() {
    if !supported() {
        return;
    }
    let (program, tables) = lowered(EMITTER_SHAPES);
    let target = Target {
        platform: host_platform(),
        arch: None,
    };
    let opts = Options {
        profile: Profile::Debug,
        target,
    };
    let once = Stencil::default()
        .emit(&program, &tables, &opts)
        .unwrap_or_else(|d| panic!("refused: {:?}", messages(&d)));
    let twice = Stencil::default()
        .emit(&program, &tables, &opts)
        .unwrap_or_else(|d| panic!("refused: {:?}", messages(&d)));
    let names: Vec<&str> = once.iter().map(|u| u.name.as_str()).collect();
    assert!(
        names.len() > 1,
        "one unit cannot show an ordering: {names:?}"
    );
    assert_eq!(
        names,
        twice.iter().map(|u| u.name.as_str()).collect::<Vec<_>>()
    );
    for (a, b) in once.iter().zip(&twice) {
        assert_eq!(
            a.bytes, b.bytes,
            "the bytes of {} moved between emissions",
            a.name
        );
    }
}

/// A module of `n` functions, each of which allocates, calls a closure and
/// drops a list — so the unit it becomes needs glue as well as bodies.
///
/// Built rather than written out because the point of it is its *size*: one
/// module is one codegen unit, and a unit is cut into parts of
/// `stencil::PART_MEMBERS` members. Every function here also lifts a lambda, so
/// `n` source functions are more than `n` members and the count below is what
/// the tests assert on rather than this number.
fn many_functions(n: usize) -> String {
    let mut s = String::from(
        "from \"platform/effect\" import { Allocator, Stdout };\n\
         from \"native\" import { NativeHost };\n\
         from \"core/io\" import * as io;\n\n",
    );
    for i in 0..n {
        s.push_str(&format!(
            "fn f{i}<C: Allocator>(ctx: C, x: Int): Int {{\n    \
             let xs = [\"a{i}\", \"b\"];\n    \
             xs.map(ctx, fn (t: Str) => t.length()).length() + x + {i}\n}}\n"
        ));
    }
    s.push_str(
        "export fn main(host: NativeHost): Result<(), Str> {\n    \
         let ctx = context {\n        \
         Allocator: host.alloc,\n        \
         Stdout: host.stdout,\n    \
         };\n    let total = 0;\n",
    );
    for i in 0..n {
        s.push_str(&format!("    let total = f{i}(ctx, total);\n"));
    }
    s.push_str("    let _ = io.println(ctx, \"${total}\").ignore();\n    .Ok(())\n}\n");
    s
}

/// What [`many_functions`]'s program prints: each `f{i}` adds the two-element
/// list's length and its own index to the running total.
fn many_functions_answer(n: usize) -> u64 {
    let mut total = 0u64;
    for i in 0..n {
        total = total + 2 + i as u64;
    }
    total
}

/// How many functions the biggest codegen unit of `source` has, once lowered.
fn biggest_unit(source: &str) -> usize {
    let (program, tables) = lowered(source);
    let ir = buri::compiler::middle::lower::run(&program, &tables);
    ir.units.iter().map(|u| u.funcs.len()).max().unwrap_or(0)
}

/// A unit larger than one part is emitted in pieces, on a thread each, and
/// concatenated — and the concatenation is the same bytes every time.
///
/// This is the determinism test above at the *other* grain. That one divides
/// the work between units and would still pass if a unit's own division were
/// scheduling-dependent; this one builds a single unit big enough to be cut
/// into several parts (`stencil::PART_MEMBERS`) and asks the same question of
/// it. What would break it is a part reading the region's base, a helper
/// symbol minted from something other than its part's index, or a pool offset
/// rebased against the wrong section.
#[test]
fn a_unit_of_several_parts_emits_the_same_bytes_twice() {
    if !supported() {
        return;
    }
    // Enough source functions that the unit is several parts however the
    // lowering counts them, and small enough that the test is a second.
    let source = many_functions(stencil::PART_MEMBERS * 3 / 2);
    let biggest = biggest_unit(&source);
    assert!(
        biggest > stencil::PART_MEMBERS * 2,
        "the point of this test is a unit of at least three parts, and the \
         biggest is {biggest} members against a part of {}",
        stencil::PART_MEMBERS
    );
    let (program, tables) = lowered(&source);
    let target = Target {
        platform: host_platform(),
        arch: None,
    };
    let opts = Options {
        profile: Profile::Debug,
        target,
    };
    let once = Stencil::default()
        .emit(&program, &tables, &opts)
        .unwrap_or_else(|d| panic!("refused: {:?}", messages(&d)));
    let twice = Stencil::default()
        .emit(&program, &tables, &opts)
        .unwrap_or_else(|d| panic!("refused: {:?}", messages(&d)));
    assert_eq!(
        once.iter().map(|u| u.name.as_str()).collect::<Vec<_>>(),
        twice.iter().map(|u| u.name.as_str()).collect::<Vec<_>>()
    );
    for (a, b) in once.iter().zip(&twice) {
        assert_eq!(
            a.bytes, b.bytes,
            "the bytes of {} moved between emissions",
            a.name
        );
    }
}

/// And the program that unit belongs to links and prints the right number.
///
/// Two emissions agreeing cannot tell a pair of identically wrong answers
/// apart, and the ways a part boundary goes wrong are all *linking* ways: a
/// call from one part to a function in another, a helper two parts both wanted,
/// a constant-pool reference whose addend was rebased against the code. So the
/// object goes through `cc` and the result is executed.
#[test]
fn a_unit_of_several_parts_links_and_runs() {
    if !supported() {
        return;
    }
    let n = stencil::PART_MEMBERS * 3 / 2;
    let ran = run("many-parts", &many_functions(n));
    assert_eq!(ran.status, 0, "{}", ran.stderr);
    assert_eq!(
        ran.stdout,
        format!("{}\n", many_functions_answer(n)),
        "{}",
        ran.stderr
    );
}

/// And the program those bytes are of runs, and prints what it computes.
///
/// The three tests above compare one emission against another, which cannot
/// tell a pair of identically wrong answers from a pair of right ones. This is
/// the one that says the answer is right: the tree walk releases a boxed
/// payload, the closure surface folds and filters over a struct holding a
/// `Str` and a `[Int]`, and every block allocated is freed at exit.
#[test]
fn the_emitter_shapes_program_runs_and_frees_everything() {
    if !supported() {
        return;
    }
    let ran = run_with("emitter-shapes", EMITTER_SHAPES, Some(ALLOC_PROBE));
    assert_eq!(ran.status, 0, "{}", ran.stderr);
    assert_eq!(ran.stdout, "7 18 k0,k1,k2,k3\n", "{}", ran.stderr);
    let (total, live) = probed(&ran.stderr);
    assert!(total > 0, "the program allocated nothing");
    assert_eq!(
        live, 0,
        "{total} blocks allocated and {live} still live at exit"
    );
}

/// The first program: a hand-written `main` sets up the Buri stack, calls a
/// frame-threaded body, and the runtime prints. Every other claim in this file
/// rests on this one working.
#[test]
fn hello_world_prints_and_exits_zero() {
    if !supported() {
        return;
    }
    let ran = run(
        "hello",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
export fn main(host: NativeHost): Result<(), Str> {
  let _ = io.println(host.stdout, "hello, world").ignore();
  .Ok(())
}
"#,
    );
    assert_eq!(ran.stdout, "hello, world\n");
    assert_eq!(ran.status, 0, "{}", ran.stderr);
}

/// The exit convention of `cli/runtime/lib.rs` §6, which the hand-written
/// `main` implements rather than the emitter: `.Err(msg)` writes `msg` to
/// standard error and exits 1.
#[test]
fn an_error_return_prints_and_exits_one() {
    if !supported() {
        return;
    }
    let ran = run(
        "err",
        r#"
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> { .Err("nope") }
"#,
    );
    assert_eq!(ran.stderr, "nope\n");
    assert_eq!(ran.status, 1);
}

/// SPEC 6.2's abort fires for a divisor that is a **literal** zero, which is
/// the case the immediate stencil had lost.
///
/// The guard lives in the stencil's C source, so in the `fi` variant it read
/// `(uintptr_t)_JIT_K` — the address of an `extern char[]` — and clang deleted
/// it as provably non-null. `jit.rs::zero_divisor` keeps a literal zero out of
/// a frame slot's way instead. A literal zero divisor is a compile error, but
/// a module-level `let` holding zero reaches the backend as the same immediate.
#[test]
fn a_constant_zero_divisor_still_aborts() {
    if !supported() {
        return;
    }
    for (name, expr) in [("divz", "n / NOTHING"), ("remz", "n % NOTHING")] {
        let ran = run(
            name,
            &format!(
                r#"
from "native" import {{ NativeHost }};
from "core/io" import * as io;
let NOTHING: Int = 0;
fn one(): Int {{ 1 }}
export fn main(host: NativeHost): Result<(), Str> {{
  let n = one();
  let _ = io.println(host.stdout, "${{{expr}}}").ignore();
  .Ok(())
}}
"#
            ),
        );
        assert!(
            ran.stderr.contains("division by zero"),
            "{name}: {:?} / {:?}",
            ran.stdout,
            ran.stderr
        );
        assert_ne!(ran.status, 0, "{name} exited zero");
    }
}

/// The fold the test above turns off is still on where it is sound: a non-zero
/// literal divisor is an immediate, and the guard it loses is one that could
/// not have fired.
#[test]
fn a_non_zero_literal_divisor_still_divides() {
    if !supported() {
        return;
    }
    let ran = run(
        "divk",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
fn seven(): Int { 7 }
export fn main(host: NativeHost): Result<(), Str> {
  let n = seven();
  let _ = io.println(host.stdout, "${n / 2} ${n % 2}").ignore();
  .Ok(())
}
"#,
    );
    assert_eq!(ran.stdout, "3 1\n");
    assert_eq!(ran.status, 0, "{}", ran.stderr);
}

/// A call, a branch and arithmetic: the frame-threaded convention end to end,
/// with a callee's frame at `fp + frame_size` and no machine stack use at all.
#[test]
fn calls_and_branches_thread_one_frame() {
    if !supported() {
        return;
    }
    let ran = run(
        "frames",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
fn fib(n: Int): Int { if (n < 2) { n } else { fib(n - 1) + fib(n - 2) } }
export fn main(host: NativeHost): Result<(), Str> {
  let _ = io.println(host.stdout, "${fib(20)}").ignore();
  .Ok(())
}
"#,
    );
    assert_eq!(ran.stdout, "6765\n");
    assert_eq!(ran.status, 0, "{}", ran.stderr);
}

/// Each hole of a copied stencil takes the value its call site gave that hole,
/// whatever order the call site gave them in: a call of thirteen arguments, ints
/// and floats mixed, literals that fit a `movz` and ones that need the pool,
/// and offsets small enough to fold into a load's `imm12`.
#[test]
fn every_hole_takes_its_own_value() {
    if !supported() {
        return;
    }
    let ran = run(
        "holes",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
fn mix(host: NativeHost, a: Int, b: Int, c: Int, d: Int, e: Int, f: Int, g: Int, h: Int, i: Int, j: Int, x: Float, y: Float): () {
  let n = a * 1 + b * 2 + c * 3 + d * 4 + e * 5 + f * 6 + g * 7 + h * 8 + i * 9 + j * 10;
  io.println(host.stdout, "${n} ${x * 0.5 - y}").ignore()
}
export fn main(host: NativeHost): Result<(), Str> {
  let () = mix(host, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 3.0, 0.25);
  let () = mix(host, 70000, 1, 0, 0, 0, 0, 0, 0, 0, 5000000000, 0.0, 1.0);
  .Ok(())
}
"#,
    );
    assert_eq!(ran.stdout, "385 1.25\n50000070002 -1.0\n");
    assert_eq!(ran.status, 0, "{}", ran.stderr);
}

/// A narrow **signed** integer crossing to the runtime.
///
/// A frame slot holds every integer zero-extended (`sources.rs::write`), so an
/// `I8` of `-3` is `0xfd` in its slot and a renderer handed that word prints
/// `253`. `rtcall::show_prim` widens it; this is what says so.
#[test]
fn a_narrow_signed_integer_renders_signed() {
    if !supported() {
        return;
    }
    let ran = run(
        "narrow",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
export struct S { a: I8, b: I16, c: I32 }
export fn main(host: NativeHost): Result<(), Str> {
  let s = S { a: -3, b: -300, c: -70000 };
  let _ = io.println(host.stdout, "${s.a} ${s.b} ${s.c}").ignore();
  .Ok(())
}
"#,
    );
    assert_eq!(ran.stdout, "-3 -300 -70000\n");
    assert_eq!(ran.status, 0, "{}", ran.stderr);
}

/// A string literal is a pointer into the **constant pool**, which is its own
/// relocated section: `ld` refuses an absolute address inside `__text`, and
/// this is the program that says the pool is not there.
#[test]
fn string_literals_come_out_of_the_constant_pool() {
    if !supported() {
        return;
    }
    let ran = run(
        "literals",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
export fn main(host: NativeHost): Result<(), Str> {
  let a = "one";
  let b = "two";
  let _ = io.println(host.stdout, "${a}-${b}").ignore();
  .Ok(())
}
"#,
    );
    assert_eq!(ran.stdout, "one-two\n");
    assert_eq!(ran.status, 0, "{}", ran.stderr);
}

/// `str.concat` is generated rather than called: one allocation and two
/// copies, with the ASCII flag the `and` of both operands'.
#[test]
fn concatenation_keeps_the_ascii_flag() {
    if !supported() {
        return;
    }
    let ran = run(
        "concat",
        r#"
from "core/alloc" import * as alloc;
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;
export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: alloc.generalPurpose() };
  let a = "ab";
  let b = "cd";
  let c = "é";
  let ascii = str.format(ctx, "${a}${b}");
  let wide = str.format(ctx, "${a}${c}");
  let _ = io.println(host.stdout, "${ascii} ${wide} ${ascii.length()} ${wide.length()}").ignore();
  .Ok(())
}
"#,
    );
    assert_eq!(ran.stdout, "abcd abé 4 3\n");
    assert_eq!(ran.status, 0, "{}", ran.stderr);
}

/// Two runtime entries whose shapes are the two that are not a plain scalar: a
/// `Ret::Out` writing three words through a trailing out-pointer, and a
/// `Ret::Opt` whose discriminant the emitter turns into whichever tag
/// `middle::layout` chose.
#[test]
fn runtime_entries_answer_through_an_out_pointer() {
    if !supported() {
        return;
    }
    let ran = run(
        "rtshapes",
        r#"
from "core/alloc" import * as alloc;
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;
export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: alloc.generalPurpose() };
  let s = "  Hello  ";
  let t = s.trim();
  let n = "41".toInt();
  let bad = "x".toInt();
  let shown = match (n) { .Some(v) => str.format(ctx, "${v}"), .None => "none" };
  let missing = match (bad) { .Some(v) => str.format(ctx, "${v}"), .None => "none" };
  let _ = io.println(host.stdout, "[${t}] ${shown} ${missing}").ignore();
  .Ok(())
}
"#,
    );
    assert_eq!(ran.stdout, "[Hello] 41 none\n");
    assert_eq!(ran.status, 0, "{}", ran.stderr);
}

/// Two emissions of one program are byte-identical.
///
/// `--check-reproducible` compares linked artifacts byte for byte and the
/// object cache is keyed on the unit's IR, so a backend whose output moved
/// between runs would serve a stale object and produce a different artifact
/// from the same source. Nothing in this emitter may iterate a hash map into
/// its output, and this is what says so.
#[test]
fn emission_is_deterministic() {
    if !supported() {
        return;
    }
    let source = r#"
from "native" import { NativeHost };
from "core/io" import * as io;
export fn main(host: NativeHost): Result<(), Str> {
  let a = "a";
  let _ = io.println(host.stdout, "${a}b ${1 + 2}").ignore();
  .Ok(())
}
"#;
    let first = emitted("determinism-1", source);
    let second = emitted("determinism-2", source);
    assert_eq!(first.len(), second.len(), "a different number of units");
    for (a, b) in first.iter().zip(&second) {
        assert_eq!(a.0, b.0, "unit names differ");
        assert_eq!(
            a.1, b.1,
            "unit `{}` is not byte-identical between two emissions",
            a.0
        );
    }

    // And **across processes**, which is the property `--check-reproducible`
    // actually needs and the one an in-process comparison can miss: a
    // `HashMap`'s iteration order is stable within a run and not between two.
    // Re-running this same binary is the cheapest way to get a second process
    // with a different hash seed.
    let mine: Vec<u64> = first.iter().map(|(_, bytes)| fnv(bytes)).collect();
    if std::env::var(DIGEST).is_ok() {
        // The child: print the digests and say nothing else.
        for h in &mine {
            println!("{DIGEST}={h}");
        }
        return;
    }
    let out = Command::new(std::env::current_exe().unwrap())
        .arg("stencil::emission_is_deterministic")
        .args(["--exact", "--nocapture"])
        .env(DIGEST, "1")
        .capped_output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    // The marker is looked for *anywhere* in the line rather than at its
    // start. libtest has two output modes and picks between them on how many
    // threads it has: with more than one it prints `test <name> ... ok` whole,
    // after the fact, and with one it prints `test <name> ... ` first and the
    // verdict later — which glues the child's own first line to it. A machine
    // with one core, or a container with a fraction of one, gets the second
    // mode, and a parser anchored at the start of the line silently loses a
    // digest there and fails a determinism test for a formatting reason.
    let theirs: Vec<u64> = text
        .lines()
        .filter_map(|l| l.rsplit_once(DIGEST).and_then(|(_, r)| r.strip_prefix('=')))
        .filter_map(|n| n.parse().ok())
        .collect();
    assert!(
        !theirs.is_empty(),
        "the second process printed no digest:\n{text}"
    );
    assert_eq!(
        mine, theirs,
        "the objects differ between two processes:\n{text}"
    );
}

/// The environment variable that turns this test into its own child.
const DIGEST: &str = "BURI_STENCIL_DIGEST";

/// FNV-1a over the object's bytes. Any function of all of them would do; this
/// one is four lines and needs nothing from the toolchain.
fn fnv(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h = (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// The identity carries the stencil library, because the library is most of
/// what the emitted bytes *are*.
#[test]
fn the_identity_moves_with_the_library() {
    let id = Stencil::default().identity();
    assert!(id.starts_with("stencil "), "{id}");
}

/// `str.compare`, and the derived `Ordered` that reaches it.
///
/// Two strings compared is a **call**, and every stencil that calls uses the
/// zero-register prototype — so nothing may be live in the CPS register file
/// across one. `jit::is_barrier` is what says so, and this is the program that
/// finds out when it stops being true.
#[test]
fn string_ordering_is_a_call_and_a_register_barrier() {
    if !supported() {
        return;
    }
    let ran = run(
        "strord",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/order" import { Order };
export struct P { a: Int, b: Str }
derive Equal, Ordered for P;
fn name(o: Order): Str { match (o) { .Less => "lt", .Equal => "eq", .Greater => "gt" } }
export fn main(host: NativeHost): Result<(), Str> {
  let p = P { a: 1, b: "m" };
  let q = P { a: 1, b: "n" };
  let _ = io.println(host.stdout, "${name(p.compare(q))} ${name(q.compare(p))} ${name(p.compare(p))} ${p == q}").ignore();
  .Ok(())
}
"#,
    );
    assert_eq!(ran.stdout, "lt gt eq false\n", "{}", ran.stderr);
    assert_eq!(ran.status, 0, "{}", ran.stderr);
}

/// Every allocation a program makes is freed before it exits.
///
/// This is the bar `cli/tests/native/runtime.rs` holds the toolchain to, asked
/// of the backend that consumes `middle::rc`'s plan: a missing release is a
/// leak, and a leak that compiles is a wrong program that passes its own
/// tests. `emit::Jit::walk_rc` refuses every shape it cannot release rather
/// than emitting one, so what this asserts is that the shapes it *does* emit
/// balance — a `Str` in a struct, a `Str` in an enum payload, a `Str` built by
/// concatenation, and a `Str` **an intrinsic put in an enum payload**.
///
/// The last one is `derivePrimJson.Str`, and it is here because it is the one
/// place a backend takes a count on its own initiative. `middle::rc`'s
/// contract is that a runtime intrinsic borrows its arguments (`rc.rs`'s
/// header), so the plan this backend is handed releases `d`'s argument at its
/// last use — and the `Json` that argument went into outlives it. Without the
/// retain in `emit::json_prim` that is a double free of a block the program
/// still reads; with a retain and no matching release it is a leak, and this
/// test is the half that sees the second. Both halves need a **counted** `Str`
/// rather than a literal, whose `base` is null and whose count is nobody's.
#[test]
fn nothing_is_leaked() {
    if !supported() {
        return;
    }
    let ran = run_with(
        "leaks",
        r#"
from "core/alloc" import * as alloc;
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/json" import { Json, ToJson };
from "core/str" import * as str;

export struct Boxed { label: Str, n: Int }
export enum Held { Empty, Full(Str) }
export struct Note { text: Str }
derive ToJson for Note;

fn hold(s: Str): Held { .Full(s) }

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
  let ctx = context { Allocator: alloc.generalPurpose() };
  let a = str.format(ctx, "one ${1}");
  let b = Boxed { label: str.format(ctx, "two ${2}"), n: 2 };
  let c = hold(str.format(ctx, "three ${3}"));
  let shown = match (c) { .Full(s) => s, .Empty => "none" };
  let d = Note { text: str.format(ctx, "four ${4}") }.toJson(ctx);
  let _ = io.println(host.stdout, "${a} ${b.label} ${shown} ${noteText(d)}").ignore();
  .Ok(())
}
"#,
        Some(ALLOC_PROBE),
    );
    assert_eq!(ran.status, 0, "{}", ran.stderr);
    let (total, live) = probed(&ran.stderr);
    assert!(
        total > 0,
        "the program allocated nothing, so this asserts nothing"
    );
    assert_eq!(
        live, 0,
        "{total} blocks allocated and {live} still live at exit"
    );
}

/// **A memo and a watcher run natively**, which is the runtime calling back
/// into Buri code long after the call that handed the body over.
///
/// The whole of `Extra::Compute` is in this program: a memo that runs on the
/// first read and not before, a watcher that runs once when it is registered
/// and again on every write, and the dependency edges both learn by running.
#[test]
fn a_memo_and_a_watcher_run_under_the_native_backend() {
    if !supported() {
        return;
    }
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
        "the graph did not answer natively:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// **A one-byte value the runtime writes into a frame slot defines the whole
/// slot**, which is what a `Bool` signal read inside a memo depends on.
///
/// A frame slot is eight bytes and a `Bool` is one. The runtime writes a
/// result through an out-pointer at the width of the *value*, so for as long
/// as it wrote one byte the seven above it kept whatever the last computation
/// to use that offset had left there — and `br/f`, which is how every
/// condition in this backend is read, reads the whole word. A `Bool` written
/// `false` then answered `true`.
///
/// It needed two things at once and that is why the program below has two
/// blocks. The **first** leaves a non-zero word at the offset: a memo that
/// reads another memo runs a body on a Buri stack the second block's memo will
/// be handed again. The **second** is the one that reads a `Bool` out of a
/// signal inside a memo body and turns it into two different answers. Either
/// block alone passes, on the broken backend as much as on this one.
///
/// A `Str` result rather than an `Int` so the answer is a value a stale
/// upper word could not have produced by accident.
#[test]
fn a_one_byte_signal_read_inside_a_memo_answers_what_was_written() {
    if !supported() {
        return;
    }
    let source = r#"
from "core/alloc" import * as alloc;
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator, Scope, Ui, Watch };
from "platform/effect/testing" import { headless, observer, Recorder, recorder };
from "ui/prop" import { memo, Prop };
from "ui/signal" import { signal, watch };

fn ignore(value: Int): () {
    let _ = value;
    ()
}

fn yesNo(flag: Bool): Str {
    if (flag) { "yes" } else { "no" }
}

fn noteStr(log: Recorder, text: Str): () {
    let _ = log.record(text);
    ()
}

test "a memo reading a memo, which is what leaves the word behind" {
    let ctx = context {
        Allocator: alloc.generalPurpose(),
        Ui: headless(),
        Watch: observer(),
    };
    let log = recorder();
    let n = signal(ctx, 1);
    let inner = memo(ctx, fn(s) => n.get(s) + 10);
    let outer = memo(ctx, fn(s) => log.note(inner.read(s) + 1));
    let _ = watch(ctx, fn(s) => ignore(outer.read(s)));
    assert.equal(log.noted(), [12]);
}

test "a Bool signal read inside a memo" {
    let ctx = context {
        Allocator: alloc.generalPurpose(),
        Ui: headless(),
        Watch: observer(),
    };
    let log = recorder();
    let flag = signal(ctx, true);
    let label = memo(ctx, fn(s) => yesNo(flag.get(s)));
    let _ = watch(ctx, fn(s) => noteStr(log, label.read(s)));
    assert.equal(log.recorded(), ["yes"]);
    let _ = flag.set(ctx, false);
    assert.equal(log.recorded(), ["yes", "no"]);
}
"#;
    let binary = build_tests("narrow-cell", source);
    let out = Command::new(&binary)
        .env("BURI_TEST_FROM", "0")
        .capped_output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "a one-byte cell did not read back what it was written:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// **Writing a reactive cell over and over leaks nothing**, which is the half
/// of the graph's ABI that a value assertion cannot see.
///
/// A cell keeps the bytes it was written until the next write replaces them,
/// so the runtime takes a reference on what it stores — and for as long as
/// that was all it did, every write after the first left a block nothing could
/// free. Nothing failed: the values were right, the tests passed, and the
/// binary grew a `Str` per write.
///
/// `runtime_table.rs`'s `Extra::Owned` is the answer — a per-value **release**
/// beside the retain, which the backend generates and the write calls on the
/// bytes it just replaced — and this is the assertion that it is connected.
/// **Two scales rather than one**, exactly as
/// `interpolating_in_a_loop_leaks_nothing` uses two: a constant number of live
/// blocks is a program that holds what it means to hold, and a count that
/// grows with the number of writes is a leak per write. A single run could not
/// tell the two apart, because a signal that is still alive at exit is
/// *supposed* to hold one value.
///
/// A `test` block rather than a `main`, because `platform/effect/testing` is test-only
/// (SPEC rule 35), and the probe is linked beside the test binary the same way
/// it is linked beside a program.
#[test]
fn writing_a_reactive_cell_leaks_nothing() {
    if !supported() {
        return;
    }
    let source = |writes: usize| {
        let mut body = String::new();
        for i in 0..writes {
            body.push_str(&format!(
                "    let _ = s.set(ctx, str.format(ctx, \"value ${{{i}}}\"));\n"
            ));
        }
        format!(
            r#"
from "core/alloc" import * as alloc;
from "core/str" import * as str;
from "core/testing/assert" import * as assert;
from "platform/effect" import {{ Allocator, Ui, Watch }};
from "platform/effect/testing" import {{ headless, observer }};
from "ui/signal" import {{ signal }};

test "a cell written many times" {{
    let ctx = context {{
        Allocator: alloc.generalPurpose(),
        Ui: headless(),
        Watch: observer(),
    }};
    let s = signal(ctx, str.format(ctx, "value ${{0}}"));
{body}    assert.equal(s.get(ctx), str.format(ctx, "value ${{{last}}}"));
}}
"#,
            body = body,
            last = writes.saturating_sub(1)
        )
    };

    let run = |name: &str, writes: usize| {
        let binary = build_tests_with(name, &source(writes), Some(ALLOC_PROBE));
        let out = Command::new(&binary)
            .env("BURI_TEST_FROM", "0")
            .capped_output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(0),
            "the block did not pass:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        probed(&String::from_utf8_lossy(&out.stderr))
    };

    let (total_few, live_few) = run("cell-writes-few", 20);
    let (_, live_many) = run("cell-writes-many", 200);
    assert!(
        total_few > 20,
        "{total_few} blocks: the program allocated nothing to leak"
    );
    assert_eq!(
        live_few, live_many,
        "twenty writes left {live_few} blocks live and two hundred left {live_many}: the cell \
         keeps a reference per write"
    );
}

/// **A program full of scopes leaks nothing**, which is the leak half of G5.
///
/// A scope's blocks are served out of its own `mmap`s and their `free` is a
/// no-op — the pages go back in one `munmap` — so the accounting has to be done
/// on the way past or every scope in a process would read as a leak. And the
/// answer that *leaves* a scope is a deep copy the caller owns, so the copy has
/// to be released like anything else or every scope would leak its result.
/// Both are one number here: **zero live blocks at exit**, over a program whose
/// scopes answer a nested `[[Str]]`, an enum with a payload and a closure whose
/// environment was built inside.
///
/// No `test` block can make this assertion from inside the language —
/// `buri_rt_heap_stats` is not reachable from Buri and should not be — which is
/// why the conformance corpus's thirty copy-out cases next door assert values
/// and this asserts blocks.
#[test]
fn a_scope_leaks_nothing() {
    if !supported() {
        return;
    }
    let ran = run_with(
        "scopeleaks",
        r#"
from "core/alloc" import * as alloc;
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;

export enum Answer { Nothing, Text(Str), Many([Str]) }

fn built<C: Allocator>(ctx: C, unit: Str, times: Int): Str { unit.repeat(ctx, times) }

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: alloc.generalPurpose() };

  let nested = alloc.scoped(ctx, fn(c) => [
    [built(c, "a", 2), built(c, "b", 3)],
    [built(c, "c", 1)],
  ]);
  let answer = alloc.scoped(ctx, fn(c) => Answer.Many([built(c, "m", 2)]));
  let f = alloc.scoped(ctx, fn(c) => {
    let captured = built(c, "z", 4);
    fn() => captured
  });
  // A scope whose body allocates a great deal and answers almost nothing: the
  // blocks it made die with the arena and none of them is the answer.
  let n = alloc.scoped(ctx, fn(c) => {
    let churn = [1, 2, 3, 4, 5, 6, 7, 8].mapCtx(c, fn(d, i) => built(d, "q", i * 64));
    churn.length()
  });

  let shown = match (answer) {
    .Many(xs) => xs.join(ctx, ","),
    .Text(t) => t,
    .Nothing => "none",
  };
  let flat = nested.mapCtx(ctx, fn(c, xs) => xs.join(c, "+")).join(ctx, "|");
  let _ = io.println(host.stdout, "${flat} ${shown} ${f()} ${n}").ignore();
  .Ok(())
}
"#,
        Some(ALLOC_PROBE),
    );
    assert_eq!(ran.status, 0, "{}", ran.stderr);
    assert_eq!(ran.stdout, "aa+bbb|c mm zzzz 8\n", "{}", ran.stderr);
    let (total, live) = probed(&ran.stderr);
    assert!(
        total > 20,
        "the program allocated {total} blocks, so this asserts little"
    );
    assert_eq!(
        live, 0,
        "{total} blocks allocated and {live} still live at exit"
    );
}

/// The five shapes `glue.rs` added, each of which is a **pair** that has to
/// balance.
///
/// The conformance corpus is the coverage — twenty-nine files and 1,330 blocks
/// — and this is the *leak* half of it, which no `test` block can make an
/// assertion about from inside the language: `buri_rt_heap_stats` is not
/// reachable from Buri and should not be. One program, so that a count of
/// **zero** live blocks covers all five at once:
///
///  * a **closure environment**, which is a heap block carrying its own release
///    function in its first word (`glue.rs::build_env`);
///  * a `[Str]`, whose elements are released by the block's own glue and not by
///    the walk at the drop site (`glue.rs::elems_glue`);
///  * a `[T]` **element retain** across a runtime entry — `push` copies bytes
///    and `cli/runtime/list.rs` calls the glue once per element;
///  * a **derived `show` over a `[Str]`**, where every rendered `Str` arrives
///    owned and the join copies rather than referring;
///  * a **boxed field**, where the field is a block of its own and what is
///    inside it is that block's glue's business.
#[test]
fn the_glue_balances() {
    if !supported() {
        return;
    }
    let ran = run_with(
        "glue",
        r#"
from "core/alloc" import * as alloc;
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

export struct Row { names: [Str] }
derive Show for Row;

export enum Tree { Leaf, Node(Tree, Str) }

fn depth(t: Tree): Int {
  match (t) { .Leaf => 0, .Node(inner, _) => 1 + depth(inner) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: alloc.generalPurpose() };
  let tag = str.format(ctx, "t${1}");
  let names = ["a", "b", "c"].mapCtx(ctx, fn(c, s) => tag.concat(c, s));
  let more = names.push(ctx, str.format(ctx, "d${4}"));
  let row = Row { names: more };
  let t = Tree.Node(Tree.Node(Tree.Leaf, str.format(ctx, "x${1}")), "y");
  let _ = io.println(host.stdout, "${row.show(ctx)} ${depth(t)} ${row.names.length()}").ignore();
  .Ok(())
}
"#,
        Some(ALLOC_PROBE),
    );
    assert_eq!(ran.status, 0, "{}", ran.stderr);
    assert_eq!(
        ran.stdout, "Row { names: [\"t1a\", \"t1b\", \"t1c\", \"d4\"] } 2 4\n",
        "{}",
        ran.stderr
    );
    let (total, live) = probed(&ran.stderr);
    assert!(
        total > 5,
        "the program allocated {total} blocks, so this asserts little"
    );
    assert_eq!(
        live, 0,
        "{total} blocks allocated and {live} still live at exit"
    );
}

/// `Checked`, `Saturating` and `Wrapping` answer the **type's own range**, at
/// every width including 128.
///
/// SPEC 6.2.2: `Checked` is bounded by the numbers the *platform* has, not by
/// the ones a double can name, so `.Some(v)` here promises `v` is the true
/// result. The 128-bit column is the one with no wider type to do the
/// arithmetic in, which is why it is in the same test as the eight-bit one
/// rather than left to the corpus. `.withDefault(7)` stands for `.None`, which
/// none of these operations can otherwise produce.
#[test]
fn the_numeric_surface_answers_at_its_own_width() {
    if !supported() {
        return;
    }
    let ran = run(
        "numeric",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/number" import * as number;
export fn main(host: NativeHost): Result<(), Str> {
  let a: U8 = 200;
  let b: I8 = -128;
  let c: I64 = number.maxValue<I64>();
  let d: I128 = number.maxValue<I128>();
  let e: U128 = 340282366920938463463374607431768211455;
  let f: I64 = -5;
  let _ = io.println(host.stdout, "${a.checkedAdd(100).withDefault(7)} ${a.saturatingAdd(100)} ${a.wrappingAdd(100)}").ignore();
  let _ = io.println(host.stdout, "${b.checkedSubtract(1).withDefault(7)} ${b.saturatingSubtract(1)} ${b.wrappingSubtract(1)}").ignore();
  let _ = io.println(host.stdout, "${c.checkedMultiply(2).withDefault(7)} ${c.saturatingMultiply(2)} ${c.wrappingMultiply(2)}").ignore();
  let _ = io.println(host.stdout, "${d.checkedAdd(1).withDefault(7)} ${d.saturatingAdd(1)} ${d.wrappingAdd(1)}").ignore();
  let _ = io.println(host.stdout, "${e} ${e.checkedAdd(1).withDefault(7)} ${f.abs()} ${f.signum()}").ignore();
  let _ = io.println(host.stdout, "${c.checkedDivide(0).withDefault(7)} ${number.minValue<I8>().checkedDivide(-1).withDefault(7)}").ignore();
  .Ok(())
}
"#,
    );
    assert_eq!(ran.status, 0, "{}", ran.stderr);
    assert_eq!(
        ran.stdout,
        "7 255 44\n\
         7 -128 127\n\
         7 9223372036854775807 -2\n\
         7 170141183460469231731687303715884105727 -170141183460469231731687303715884105728\n\
         340282366920938463463374607431768211455 7 5 -1\n\
         7 7\n",
        "{}",
        ran.stderr
    );
}

/// A narrowing conversion answers `Result<T, RangeError>`, at 128 bits and
/// below.
///
/// The gap buri-lang/buri#4 named: `number.I128.toI64` had no native body, so a
/// suite touching it was rerouted onto JavaScript. The range tested is the
/// **target's** — SPEC 6.2.1's `.Err` is "does not fit `T`" — and the `.Err`
/// carries the value as the source renders it, which at 128 bits is the one
/// rendering a double could never have produced.
#[test]
fn a_narrowing_conversion_answers_a_result() {
    if !supported() {
        return;
    }
    let ran = run(
        "convert",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/number" import * as number;
export fn main(host: NativeHost): Result<(), Str> {
  let a: I128 = 1700000000123456789;
  let b: I128 = number.maxValue<I128>();
  let c: I128 = number.minValue<I128>();
  let d: U64 = 18446744073709551615;
  let e: I64 = -1;
  let f: I64 = 3000000000;
  let _ = io.println(host.stdout, "${a.toI64().withDefault(7)} ${b.toI64().withDefault(7)} ${c.toI64().withDefault(7)}").ignore();
  let _ = io.println(host.stdout, "${d.toI64().withDefault(7)} ${e.toU64().withDefault(7)} ${f.toI32().withDefault(7)}").ignore();
  let shown = match (b.toI64()) { .Ok(_) => "ok", .Err(r) => r.value };
  let named = match (b.toI64()) { .Ok(_) => "ok", .Err(r) => r.target };
  let _ = io.println(host.stdout, "${shown} ${named}").ignore();
  .Ok(())
}
"#,
    );
    assert_eq!(ran.status, 0, "{}", ran.stderr);
    assert_eq!(
        ran.stdout,
        concat!(
            "1700000000123456789 7 7\n",
            "7 7 7\n",
            "170141183460469231731687303715884105727 I64\n",
        ),
        "{}",
        ran.stderr
    );
}

/// `sortBy` is **stable**, and `find`, `zip` and `flatten` answer what
/// `runtime.js` answers.
///
/// Stability is the property a merge has and a quicksort does not, and it is
/// observable: two records that compare equal come back in the order they went
/// in. `lists.rs::list_sort` takes the left run whenever the comparator does
/// not say `Greater`, and this is the program that says so.
#[test]
fn the_list_surface_is_the_one_the_language_specifies() {
    if !supported() {
        return;
    }
    let ran = run(
        "lists",
        r#"
from "core/alloc" import * as alloc;
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

export struct Row { key: Int, tag: Str }

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: alloc.generalPurpose() };
  let rows = [
    Row { key: 1, tag: "a" }, Row { key: 0, tag: "b" }, Row { key: 1, tag: "c" },
    Row { key: 0, tag: "d" }, Row { key: 1, tag: "e" },
  ];
  let sorted = rows.sortBy(ctx, fn(x, y) => x.key.compare(y.key));
  let tags = sorted.map(ctx, fn(r) => r.tag).join(ctx, "");
  let found = rows.find(fn(r) => r.key == 1).map(fn(r) => r.tag).withDefault("?");
  let at = rows.findIndex(fn(r) => r.tag == "d").withDefault(-1);
  let pairs = [1, 2, 3].zip(ctx, ["x", "y"]);
  let flat = [["p", "q"], [], ["r"]].flatten(ctx).join(ctx, "");
  let sum = [1, 2, 3].foldResult(fn(acc, x) => .Ok(acc + x), 0).withDefault(-1);
  let stop = [1, 9, 3].foldResult(fn(acc, x) => if (x == 9) { .Err(-2) } else { .Ok(acc + x) }, 0).withDefault(-1);
  let _ = io.println(host.stdout, "${tags} ${found} ${at} ${pairs.length()} ${flat} ${sum} ${stop}").ignore();
  .Ok(())
}
"#,
    );
    assert_eq!(ran.status, 0, "{}", ran.stderr);
    assert_eq!(ran.stdout, "bdace a 3 2 pqr 6 -1\n", "{}", ran.stderr);
}

/// A `.None` whose payload area was never written is not walked.
///
/// The niche writes **one** word — null at the pointer the discriminant is —
/// and leaves the rest of the payload whatever the frame last held, so a
/// reference-count walk that descended unguarded decremented a count at an
/// address that was never a pointer. It is a crash rather than a wrong answer,
/// and it is exactly the shape `counts::Site::Guarded` exists for; this is
/// a `.None` produced in a loop whose frame is still holding the
/// previous iteration's live `Str`.
#[test]
fn a_none_with_a_niche_is_not_walked() {
    if !supported() {
        return;
    }
    let ran = run_with(
        "niche",
        r#"
from "core/alloc" import * as alloc;
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;

fn pick(xs: [Str], i: Int): Option<Str> {
  if (i == 2) { .None } else { xs.get(i) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: alloc.generalPurpose() };
  let xs = [str.format(ctx, "a${1}"), str.format(ctx, "b${2}"), str.format(ctx, "c${3}")];
  let seen = list.range(ctx, 0, 4).map(ctx, fn(i) => pick(xs, i).withDefault("-")).join(ctx, "");
  let _ = io.println(host.stdout, seen).ignore();
  .Ok(())
}
"#,
        Some(ALLOC_PROBE),
    );
    assert_eq!(ran.status, 0, "{}", ran.stderr);
    assert_eq!(ran.stdout, "a1b2--\n", "{}", ran.stderr);
    let (total, live) = probed(&ran.stderr);
    assert_eq!(
        live, 0,
        "{total} blocks allocated and {live} still live at exit"
    );
}

/// A `Str` ten structs deep is still released. The backend once gave up
/// asking whether a type holds a count past eight levels and answered no, so
/// the outer value was dropped without releasing the string.
#[test]
fn a_count_nested_ten_structs_deep_is_released() {
    if !supported() {
        return;
    }
    let ran = run_with(
        "deep",
        r#"
from "core/alloc" import * as alloc;
from "platform/effect" import { Allocator };
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

export struct L9 { s: Str }
export struct L8 { a: L9 }
export struct L7 { a: L8 }
export struct L6 { a: L7 }
export struct L5 { a: L6 }
export struct L4 { a: L5 }
export struct L3 { a: L4 }
export struct L2 { a: L3 }
export struct L1 { a: L2 }
export struct L0 { a: L1 }

fn wrap(s: Str): L0 {
  L0 { a: L1 { a: L2 { a: L3 { a: L4 { a: L5 { a: L6 { a: L7 { a: L8 { a: L9 { s: s } } } } } } } } } }
}

fn inner(x: L0): Str { x.a.a.a.a.a.a.a.a.a.s }

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: alloc.generalPurpose() };
  let x = wrap(str.format(ctx, "deep ${10}"));
  let _ = io.println(host.stdout, inner(x)).ignore();
  .Ok(())
}
"#,
        Some(ALLOC_PROBE),
    );
    assert_eq!(ran.status, 0, "{}", ran.stderr);
    assert_eq!(ran.stdout, "deep 10\n", "{}", ran.stderr);
    let (total, live) = probed(&ran.stderr);
    assert!(
        total > 0,
        "the program allocated nothing, so this asserts nothing"
    );
    assert_eq!(
        live, 0,
        "{total} blocks allocated and {live} still live at exit"
    );
}

// -----------------------------------------------------------------------
// Uniqueness, in-place growth, and what must not move
// -----------------------------------------------------------------------

/// In-place reuse of a uniquely held block, pinned by allocation count rather
/// than by reading the emitted code.
///
/// This backend reaches the three paths through
/// `cli/runtime/text.rs`'s `buri_rt_str_concat` rather than open-coding them
/// (`rtcall.rs`'s `str_concat` says why), so what this asserts is that the
/// call is emitted where the other backends emit instructions — the answer
/// is the same either way, and the *count* is what used to differ.
#[test]
fn a_unique_concat_loop_allocates_logarithmically() {
    if !supported() {
        return;
    }
    let r = run_with(
        "concat-loop",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

export fn build(host: NativeHost, s: Str, i: Int): Str {
  if (i == 0) { s } else { build(host, s.concat(host.alloc, "xy"), i - 1) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let s = build(host, "", 1000);
  let _ = io.println(host.stdout, "${s.length()} ${s.slice(0, 4)}").ignore();
  .Ok(())
}
"#,
        Some(ALLOC_PROBE),
    );
    assert_eq!(r.stdout, "2000 xyxy\n", "stderr: {}", r.stderr);
    let (blocks, _) = probed(&r.stderr);
    assert!(
        blocks < 50,
        "a thousand concatenations allocated {blocks} blocks: the fast path did not fire"
    );
}

/// The observable-semantics guard: a string a second binding still holds
/// has a count above one, so concatenating onto it must copy.
///
/// A fast path that fired on a shared string would print the wrong answer,
/// not merely allocate less — which is why this is an output assertion.
#[test]
fn a_shared_concat_does_not_mutate_what_is_shared() {
    if !supported() {
        return;
    }
    let r = run(
        "concat-shared",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

export fn main(host: NativeHost): Result<(), Str> {
  let base = "ab".concat(host.alloc, "cd");
  let a = base.concat(host.alloc, "-one");
  let b = base.concat(host.alloc, "-two");
  let _ = io.println(host.stdout, base).ignore();
  let _ = io.println(host.stdout, a).ignore();
  let _ = io.println(host.stdout, b).ignore();
  let _ = io.println(host.stdout, base).ignore();
  .Ok(())
}
"#,
    );
    assert_eq!(
        r.stdout, "abcd\nabcd-one\nabcd-two\nabcd\n",
        "stderr: {}",
        r.stderr
    );
    assert_eq!(r.status, 0);
}

/// A `Str` view whose block someone else still holds is not a place to
/// write either: two slices of one allocation, and appending to the first
/// must leave the second and the whole alone.
#[test]
fn appending_to_a_view_does_not_disturb_its_siblings() {
    if !supported() {
        return;
    }
    let r = run(
        "concat-view",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

export fn main(host: NativeHost): Result<(), Str> {
  let whole = "left".concat(host.alloc, ",right");
  let head = whole.slice(0, 4);
  let tail = whole.slice(5, 10);
  let grown = head.concat(host.alloc, "!!");
  let _ = io.println(host.stdout, head).ignore();
  let _ = io.println(host.stdout, tail).ignore();
  let _ = io.println(host.stdout, grown).ignore();
  let _ = io.println(host.stdout, whole).ignore();
  .Ok(())
}
"#,
    );
    assert_eq!(
        r.stdout, "left\nright\nleft!!\nleft,right\n",
        "stderr: {}",
        r.stderr
    );
    assert_eq!(r.status, 0);
}

/// In-place list growth for an element type that **holds a reference**: a
/// `[Str]` and a `[(Str, Int)]` grown one `push` at a time allocate O(log n)
/// blocks, exactly as an `[Int]` does. Issue #211: they allocated once per
/// push, copying the whole list each time, so building one was quadratic.
///
/// The strings pushed are literals, which allocate nothing, so every block
/// counted is a list block.
#[test]
fn a_unique_push_loop_of_counted_elements_allocates_logarithmically() {
    if !supported() {
        return;
    }
    let r = run_with(
        "push-loop-counted",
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
  let ws = words(host, [], 2000);
  let ps = pairs(host, [], 2000);
  let last = match (ps.last()) { .Some(p) => p.1, .None => -1 };
  let _ = io.println(host.stdout, "${ws.length()} ${ps.length()} ${last}").ignore();
  .Ok(())
}
"#,
        Some(ALLOC_PROBE),
    );
    assert_eq!(r.stdout, "2000 2000 1\n", "stderr: {}", r.stderr);
    let (blocks, live) = probed(&r.stderr);
    assert!(
        blocks < 60,
        "four thousand pushes allocated {blocks} blocks: the uniqueness fast path did not fire"
    );
    assert_eq!(
        live, 0,
        "{blocks} blocks allocated and {live} still live at exit"
    );
}

/// The guard beside it: a slot past one list's end can hold an element a
/// **longer** list put there. Once that longer list is gone the shorter one is
/// unique again, and a `push` onto it must neither overwrite the old element
/// without releasing it nor let the two lists see each other.
///
/// Under the heap check, so an element dropped without its release fails the
/// status; the output catches one written over.
#[test]
fn a_push_after_a_longer_sibling_died_keeps_both_answers() {
    if !supported() {
        return;
    }
    let r = run(
        "push-after-sibling",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/list" import * as list;
from "core/str" import * as str;

export fn build(host: NativeHost, xs: [Str], i: Int): [Str] {
  if (i == 0) { xs } else { build(host, xs.push(host.alloc, str.fromInt(host.alloc, i)), i - 1) }
}

export fn main(host: NativeHost): Result<(), Str> {
  let xs = build(host, [], 10);
  let longer = xs.push(host.alloc, str.fromInt(host.alloc, 100));
  let seen = longer.join(host.alloc, ",");
  let other = xs.push(host.alloc, str.fromInt(host.alloc, 200));
  let doubled = xs.concat(host.alloc, xs);
  let tail = xs.concat(host.alloc, ["x".concat(host.alloc, "y")]);
  let _ = io.println(host.stdout, seen).ignore();
  let _ = io.println(host.stdout, other.join(host.alloc, ",")).ignore();
  let _ = io.println(host.stdout, xs.join(host.alloc, ",")).ignore();
  let _ = io.println(host.stdout, doubled.join(host.alloc, ",")).ignore();
  let _ = io.println(host.stdout, tail.join(host.alloc, ",")).ignore();
  .Ok(())
}
"#,
    );
    let ten = "10,9,8,7,6,5,4,3,2,1";
    assert_eq!(
        r.stdout,
        format!("{ten},100\n{ten},200\n{ten}\n{ten},{ten}\n{ten},xy\n"),
        "stderr: {}",
        r.stderr
    );
    assert_eq!(r.status, 0, "stderr: {}", r.stderr);
}

/// A borrowed local handed to a construct **beside** a sibling that holds
/// its last mention — `middle::rc`'s `children`, and a middle-end fact both
/// backends show.
///
/// It is here rather than left to the conformance corpus because the failure it
/// guards against is a *wrong answer* rather than a leak: the concatenation chain
/// holds three uncounted words out of `base` while the last hole computes
/// `base.len()`, and an in-place append into a freed block prints rubbish.
#[test]
fn a_borrowed_local_survives_a_sibling_that_holds_its_last_mention() {
    if !supported() {
        return;
    }
    let r = run(
        "borrow-across-siblings",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
from "core/str" import * as str;

export fn main(host: NativeHost): Result<(), Str> {
  let base = "ab".concat(host.alloc, "cd");
  let a = base.concat(host.alloc, "-one");
  let b = base.concat(host.alloc, "-two");
  let _ = io.println(host.stdout, "${base} ${a} ${b} ${base.length()}").ignore();
  let _ = io.println(host.stdout, "${b} ${b.length()}").ignore();
  .Ok(())
}
"#,
    );
    assert_eq!(
        r.stdout, "abcd abcd-one abcd-two 4\nabcd-two 8\n",
        "stderr: {}",
        r.stderr
    );
    assert_eq!(r.status, 0);
}

// -----------------------------------------------------------------------
// The conformance corpus, as a census
// -----------------------------------------------------------------------

/// The corpus `language/conformance.rs` and `native/conformance.rs` both run.
fn corpus() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/conformance/lib")
}

/// The corpus as the repository it is, opened once per process. Eleven files
/// import `//lib/<package>`, so a harness that compiled each as a bare snippet
/// would be refused by the *front end* and would say nothing about a backend.
fn repository() -> Option<&'static Workspace> {
    crate::shared::conformance_repository()
}

/// Every `<package>/<file>.buri` in the corpus, in a stable order.
fn corpus_files() -> Vec<String> {
    let mut out = Vec::new();
    let mut packages: Vec<_> = std::fs::read_dir(corpus())
        .unwrap()
        .filter_map(Result::ok)
        .collect();
    packages.sort_by_key(std::fs::DirEntry::file_name);
    for package in packages {
        let tests = package.path().join("test");
        if !tests.is_dir() {
            continue;
        }
        let mut files: Vec<_> = std::fs::read_dir(&tests)
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        files.sort_by_key(std::fs::DirEntry::file_name);
        for file in files {
            out.push(format!(
                "{}/{}",
                package.file_name().to_string_lossy(),
                file.file_name().to_string_lossy()
            ));
        }
    }
    out
}

/// What this backend made of one corpus file.
///
/// It answers with the **objects** rather than with a yes or a no, because the
/// census asks two questions of every file — does it compile, and does the
/// program it compiles to pass — and answering them apart was this same
/// pipeline run twice over the same source.
enum Compiled {
    /// The **front end** refused it, which is the corpus mid-change and not
    /// this file's business.
    Front(String),
    /// This backend refused it, with the reason.
    Refused(String),
    /// The objects it emitted, and the stylesheet the compiler extracted — the
    /// string `platform/effect/testing`'s `stylesheet()` reads, written beside the binary.
    Units(Vec<Emitted>, String),
}

/// One corpus file, compiled as the test source of its own package.
fn compile_corpus(path: &str) -> Compiled {
    let (package, file) = path.split_once('/').unwrap_or((path, ""));
    let full = corpus().join(package).join("test").join(file);
    let source = match std::fs::read_to_string(&full) {
        Ok(source) => source,
        Err(e) => return Compiled::Front(e.to_string()),
    };
    let mut map = SourceMap::new();
    let repository = repository();
    let package = repository.and_then(|w| w.package_by_path(&format!("lib/{package}")));
    let mut cache = buri::parsing::parser::Cache::new();
    let analysis = driver::analyze_snippet_on(
        repository,
        package,
        &mut map,
        &mut cache,
        "main",
        &source,
        Role::TestSource,
        None,
    );
    if analysis.diagnostics.has_errors() {
        return Compiled::Front(String::from("the front end refused it"));
    }
    let paths: Vec<String> = analysis
        .loaded
        .modules
        .iter()
        .map(|m| m.path.clone())
        .collect();
    let mut diagnostics = Diagnostics::new();
    let mut program = monomorphize::run(
        &analysis.checked,
        paths,
        &mut diagnostics,
        monomorphize::Roots::Tests,
    );
    if diagnostics.has_errors() {
        return Compiled::Front(String::from("monomorphization failed"));
    }
    // The extracted sheet, while it is still a value on the program, as
    // `conformance.rs`'s `linked` takes it: it is written beside the binary,
    // where `stylesheet()` looks for it when no runner named a file.
    let sheet = program.stylesheet.clone();
    middle::use_runtime_seeks(&mut program, false);
    middle::run(&mut program, &middle::Options::default());
    middle::native(&mut program);
    let missing = Stencil::default().missing_intrinsics(&program, &analysis.checked.tables);
    if !missing.is_empty() {
        return Compiled::Refused(format!("missing {}", missing.join(", ")));
    }
    let target = Target {
        platform: host_platform(),
        arch: None,
    };
    let opts = Options {
        profile: Profile::Debug,
        target,
    };
    match Stencil::default().emit(&program, &analysis.checked.tables, &opts) {
        Ok(units) => Compiled::Units(units, sheet),
        Err(d) => Compiled::Refused(messages(&d).join("; ")),
    }
}

/// The conformance files this backend compiles.
///
/// A **ratchet**, in both directions. A file that stops compiling fails here,
/// and so does one that starts: the second is the case that matters, because a
/// list nobody updates is a list nobody believes.
/// `cargo test -p buri --test native stencil::the_corpus -- --nocapture` prints
/// the refusal for every file that is not here.
///
/// It is **`native/conformance.rs`'s `PACKAGES`**, entry for entry: the files
/// that file's native set holds. The ones that are not here are the ones it
/// excludes, each with its reason written beside it there.
const CORPUS_COMPILES: &[&str] = &[
    "actor/counter.buri",
    "actor/payloads.buri",
    "actor/scoped.buri",
    "buri_ast/anchors.buri",
    "buri_ast/edges.buri",
    "buri_ast/expressions.buri",
    "buri_ast/items.buri",
    "buri_ast/lexing.buri",
    "buri_ast/module.buri",
    "buri_ast/parsing.buri",
    "buri_ast/reading.buri",
    "buri_ast/tokens.buri",
    "bignum/bigint.buri",
    "bignum/decimal.buri",
    "bignum/hashing.buri",
    "calendar/date.buri",
    "calendar/duration.buri",
    "calendar/fractions.buri",
    "calendar/timestamps.buri",
    "canary/canary.buri",
    "cli/arguments.buri",
    "checksum/checksum.buri",
    "codegen/bitwise.buri",
    "codegen/equality.buri",
    "codegen/ordering.buri",
    "codegen/strings.buri",
    "codegen/tail_calls.buri",
    "collections/flags.buri",
    "collections/indexset.buri",
    "collections/heap.buri",
    "collections/map.buri",
    "collections/orderedmap.buri",
    "collections/queue.buri",
    "collections/sets.buri",
    "compression/deflate.buri",
    "crypto/entropy.buri",
    "csv/csv.buri",
    "crypto/rs256_wycheproof.buri",
    "crypto/seal.buri",
    "crypto/sha256.buri",
    "crypto/sha512.buri",
    "crypto/signatures.buri",
    "data/assertions.buri",
    "data/characters.buri",
    "data/lists.buri",
    "data/optionresult.buri",
    "data/ordering.buri",
    "data/patterns.buri",
    "data/properties.buri",
    "data/statemachine.buri",
    "data/steps.buri",
    "data/strings.buri",
    "data/unicode.buri",
    "generators/failure.buri",
    "generators/wire.buri",
    "http/messages.buri",
    "json/decoding.buri",
    "json/encoding.buri",
    "json/parsing.buri",
    "environment/env.buri",
    "filesystem/fs.buri",
    "filesystem/parents.buri",
    "filesystem/rename.buri",
    "lazy/load.buri",
    "memory/allocators.buri",
    "memory/boxes.buri",
    "memory/captures.buri",
    "memory/copyout.buri",
    "memory/discards.buri",
    "memory/guards.buri",
    "memory/scoped.buri",
    "memory/short_circuit.buri",
    "memory/updates.buri",
    "mutual_imports/mutual.buri",
    "numbers/bits.buri",
    "numbers/conversions.buri",
    "numbers/float_order.buri",
    "numbers/floats.buri",
    "numbers/integers.buri",
    "numbers/special_floats.buri",
    "numbers/transcendentals.buri",
    "process/process.buri",
    "proto/binary.buri",
    "proto/edges.buri",
    "proto/failures.buri",
    "proto/json.buri",
    "proto/json_numbers.buri",
    "proto/known_types.buri",
    "proto/maps.buri",
    "proto/wellknown.buri",
    "proto/wire.buri",
    "proto_presence/explicit.buri",
    "proto_schema/reading.buri",
    "proto_schema/edges.buri",
    "proto_schema/malformed.buri",
    "proto_schema/refusals.buri",
    "proto_gen/codecs.buri",
    "proto_gen/entry.buri",
    "proto_gen/failures.buri",
    "proto_gen/mapping.buri",
    "proto_gen/origins.buri",
    "proto_gen/scalars.buri",
    "proto_gen/wellknown.buri",
    "random/draws.buri",
    "random/gaussian.buri",
    "random/gen.buri",
    "secret/secret.buri",
    "semantics/anonymous.buri",
    "semantics/conditions.buri",
    "semantics/effects.buri",
    "semantics/elision.buri",
    "semantics/evaluation.buri",
    "semantics/generics.buri",
    "semantics/host_testing.buri",
    "semantics/http.buri",
    "semantics/lambdas.buri",
    "semantics/namespaces.buri",
    "semantics/reachability.buri",
    "semantics/template_joins.buri",
    "semantics/traits.buri",
    "semantics/values.buri",
    "semantics/handed_on.buri",
    "semantics/variance.buri",
    "tasks/background.buri",
    "streams/io.buri",
    "tasks/scope.buri",
    "tcp/stream.buri",
    "text/bytes.buri",
    "text/hex.buri",
    "text/json.buri",
    "text/path.buri",
    "ui/caret.buri",
    "ui/constraints.buri",
    "ui/dialogs.buri",
    "ui/disabled.buri",
    "ui/drawings.buri",
    "ui/handlers.buri",
    "ui/keys.buri",
    "ui/names.buri",
    "ui/reactive.buri",
    "ui/reactivity.buri",
    "ui/render.buri",
    "ui/style_values.buri",
    "ui/styling.buri",
    "ui/theme.buri",
    "ui/timers.buri",
    "ui/tree.buri",
    "url/url.buri",
    "uuid/hashing.buri",
    "uuid/uuid.buri",
    "variants/stdlib.buri",
    "variants/variants.buri",
    "vectors/convert.buri",
    "vectors/simd.buri",
    "web/clipboard.buri",
    "web/follow.buri",
    "web/routing.buri",
    "web/timezone.buri",
];

// -----------------------------------------------------------------------
// The census, as one child
// -----------------------------------------------------------------------

/// The environment variable that turns this binary into the census child, and
/// carries how deep to go and which corpus files to go there for.
///
/// # Why a child at all
///
/// This is the one test in the file that hands the **whole corpus** to the
/// backend, and the corpus is where a backend meets a shape nobody wrote a
/// test for. Run in process, a file that aborts the compiler — a stack
/// overflow in a pass, a fault in the emitter — takes the whole `native`
/// binary down with it and leaves no name behind: the other hundred and thirty
/// tests report nothing and the log's last word is a signal. Behind a child,
/// the census outlives its own corpus, and a file that killed the child is
/// asked again **alone**, so that the crash lands on a path.
///
/// # Why one child rather than one per file
///
/// A child per file would buy the same attribution and cost forty-nine process
/// starts, forty-nine loads of the conformance repository and forty-nine
/// copies of a six-megabyte runtime archive. One child is one of each, and the
/// attribution is recovered by the protocol instead: the child prints a line
/// per fact **as it learns it**, so the files it finished are known even when
/// it does not return, and only the ones it did not are asked again on their
/// own. That is the whole of the batching — one child, per-file lines, and a
/// re-ask for the remainder.
///
/// # Why a depth
///
/// The value is `<depth>:<file>,<file>,...`, and the depth is there because
/// the two tests below want two different amounts of the same work. CI's
/// liveness step runs the ratchet **alone**, ahead of everything, to find out
/// whether this host has a backend at all — and a ratchet that linked and ran
/// thirty-eight programs to answer that would put the whole corpus through the
/// gate twice, once there and once in the step after it. So the ratchet asks
/// for [`Depth::Compile`] and the run test's shards ask for [`Depth::Run`];
/// under `cargo test` the children overlap.
const CENSUS: &str = "BURI_STENCIL_CENSUS";

/// How far into a corpus file a census goes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Depth {
    /// To the objects: what the ratchet counts.
    Compile,
    /// Through the link and the program: what the run test asserts.
    Run,
}

impl Depth {
    fn name(self) -> &'static str {
        match self {
            Depth::Compile => "compile",
            Depth::Run => "run",
        }
    }

    /// Anything that is not [`Depth::Run`] is the shallower one, because a
    /// child that misread its own depth must do less than it was asked rather
    /// than more: the missing lines are then re-asked for, and a re-ask is a
    /// slower answer where a silent extra pass would be an invisible one.
    fn parse(text: &str) -> Depth {
        if text == "run" {
            Depth::Run
        } else {
            Depth::Compile
        }
    }
}

/// A fault the census child puts into one named file on purpose, so that the
/// parent's attribution can be *asserted* rather than waited for.
///
/// `<path>=crash` aborts the child the moment it reaches that file, and
/// `<path>=fail` reports the file's program as having exited [`FAULT_STATUS`]
/// without compiling it. Nothing sets it but the two tests below, and nothing
/// else may: a corpus file that really crashed this backend would be a bug to
/// fix rather than a fixture to keep, and what is under test here is the
/// *parent's* arithmetic — that a file the child did not finish is named, and
/// that a file whose program failed is named with what it printed.
const FAULT: &str = "BURI_STENCIL_CENSUS_FAULT";

/// The exit status a `fail` fault reports.
const FAULT_STATUS: i32 = 9;

/// What a `fail` fault reports the program said.
///
/// The newline is deliberate: it is the character the protocol below has to
/// escape, so a test that finds this string whole on the far side has also
/// found that a real failing program's output survives the trip.
const FAULT_SAID: &str = "a fault the census put here\nand a second line of it";

/// The prefix of every line of the child's report.
///
/// Found anywhere in a line rather than anchored to its start, for
/// `cli/tests/ci.rs::the_stencil_libraries_are_real`'s reason: libtest writes
/// `test <name> ... ` **without** a newline, so the child's first line arrives
/// with that in front of it.
const LINE: &str = "CENSUS\t";

/// What the census learned about one corpus file.
enum Verdict {
    /// The front end refused it. The corpus is shared with
    /// `language/conformance.rs` and may be mid-change, which is not this
    /// file's business to fail over.
    Front(String),
    /// This backend refused it, with the reason.
    Refused(String),
    /// This backend emitted objects for it.
    Compiles,
    /// None of the three: no child came back with an answer about it, not even
    /// the one that was given it alone.
    Unfinished(String),
}

impl Verdict {
    /// The verdict as the half of a sentence that follows a file's name.
    fn say(&self) -> String {
        match self {
            Verdict::Front(why) => format!("the front end refused it ({why})"),
            Verdict::Refused(why) => format!("the backend refused it ({why})"),
            Verdict::Compiles => String::from("it compiles"),
            Verdict::Unfinished(how) => format!("the census child {how}"),
        }
    }
}

/// One reading of the corpus.
struct Census {
    /// Every file it was asked about, in the order it was asked.
    verdict: Vec<(String, Verdict)>,
    /// Every file whose objects it linked and ran.
    ran: Vec<(String, Ran)>,
    /// Every file no child finished, as a sentence that names it.
    unfinished: Vec<String>,
}

/// What one child said, and how it ended.
struct Report {
    verdict: Vec<(String, Verdict)>,
    ran: Vec<(String, Ran)>,
    /// How the child ended and what it said on the way out — the sentence a
    /// crash is reported with.
    ended: String,
}

/// The whole corpus at [`Depth::Compile`], read once for this process.
///
/// The whole corpus, because the count the ratchet prints is a count of the
/// corpus and its second half is about files that are *not* on the list. The
/// run test asks only for the files whose programs it asserts, a shard at a
/// time: the ones the backend refuses have nothing to run.
fn census() -> &'static Census {
    static COMPILED: OnceLock<Census> = OnceLock::new();
    COMPILED.get_or_init(|| collect(&corpus_files(), Depth::Compile, ""))
}

/// `files`, through one child, with whatever that child did not finish asked
/// again one file at a time.
///
/// The second round is what makes a crash attributable and is why the batch is
/// a batch rather than a fan-out: it costs one extra process **per unfinished
/// file** and there are none on a green run.
fn collect(files: &[String], depth: Depth, fault: &str) -> Census {
    let mut batch = ask(files, depth, fault);
    let mut verdict: Vec<(String, Verdict)> = Vec::new();
    let mut ran: Vec<(String, Ran)> = Vec::new();
    let mut unfinished: Vec<String> = Vec::new();
    for path in files {
        let mut seen = take(&mut batch, path);
        if !finished(path, depth, &seen) {
            // The batch did not get to the end of this file. Give it to a child
            // with nothing else to lose, so that whatever happens to that child
            // happened to this file.
            let mut alone = ask(std::slice::from_ref(path), depth, fault);
            let second = take(&mut alone, path);
            if second.0.is_some() {
                seen.0 = second.0;
            }
            if second.1.is_some() {
                seen.1 = second.1;
            }
            if !finished(path, depth, &seen) {
                unfinished.push(format!(
                    "`{path}` did not finish the census. Given to a child on its own, that \
                     child {}",
                    alone.ended
                ));
                seen.0 = Some(Verdict::Unfinished(alone.ended));
            }
        }
        let answer = seen
            .0
            .unwrap_or_else(|| Verdict::Unfinished(batch.ended.clone()));
        verdict.push((path.clone(), answer));
        if let Some(out) = seen.1 {
            ran.push((path.clone(), out));
        }
    }
    Census {
        verdict,
        ran,
        unfinished,
    }
}

/// What a report holds about one file, removed from it.
fn take(report: &mut Report, path: &str) -> (Option<Verdict>, Option<Ran>) {
    let verdict = report
        .verdict
        .iter()
        .position(|(p, _)| p == path)
        .map(|i| report.verdict.remove(i).1);
    let ran = report
        .ran
        .iter()
        .position(|(p, _)| p == path)
        .map(|i| report.ran.remove(i).1);
    (verdict, ran)
}

/// Whether a child got to the end of what it owed about one file.
///
/// A verdict alone is the whole of it at [`Depth::Compile`], and for a file the
/// backend refuses at either depth. For one it compiles **and**
/// [`CORPUS_COMPILES`] names, at [`Depth::Run`], the program has to have run as
/// well: a child that emitted the objects and then died linking them has not
/// finished, and a census that took that for an answer would turn a crash into
/// a pass.
fn finished(path: &str, depth: Depth, seen: &(Option<Verdict>, Option<Ran>)) -> bool {
    match &seen.0 {
        None => false,
        Some(Verdict::Compiles) if depth == Depth::Run && CORPUS_COMPILES.contains(&path) => {
            seen.1.is_some()
        }
        Some(_) => true,
    }
}

/// One child, one list of files.
fn ask(files: &[String], depth: Depth, fault: &str) -> Report {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .arg("stencil::the_corpus_census_is_a_ratchet")
        .args(["--exact", "--nocapture", "--test-threads=1"])
        .env(CENSUS, format!("{}:{}", depth.name(), files.join(",")));
    if fault.is_empty() {
        command.env_remove(FAULT);
    } else {
        command.env(FAULT, fault);
    }
    let out = command.capped_output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let mut verdict = Vec::new();
    let mut ran = Vec::new();
    for line in text.lines() {
        let Some(at) = line.find(LINE) else { continue };
        let mut fields = line[at + LINE.len()..].split('\t');
        let (Some(path), Some(kind)) = (fields.next(), fields.next()) else {
            continue;
        };
        let mut next = || unescape(fields.next().unwrap_or_default());
        match kind {
            "front" => verdict.push((path.to_string(), Verdict::Front(next()))),
            "refused" => verdict.push((path.to_string(), Verdict::Refused(next()))),
            "compiles" => verdict.push((path.to_string(), Verdict::Compiles)),
            "ran" => {
                let status = next().parse().unwrap_or(-1);
                let stdout = next();
                let stderr = next();
                ran.push((
                    path.to_string(),
                    Ran {
                        status,
                        stdout,
                        stderr,
                    },
                ));
            }
            // A line this parser does not know is a child that has learned to
            // say something this one has not. Silence rather than a failure:
            // the file it named still has no verdict, so it is asked again.
            _ => {}
        }
    }
    let mut ended = format!("ended with {}", out.status);
    let said = String::from_utf8_lossy(&out.stderr);
    let said = said.trim();
    if !said.is_empty() {
        ended.push_str(" and said:\n");
        ended.push_str(said);
    }
    Report {
        verdict,
        ran,
        ended,
    }
}

/// This process, as the census child.
///
/// One line per fact, printed **as it is learned** rather than collected and
/// printed at the end: a child that does not return has still told the parent
/// what it finished, and that is the difference between asking one file again
/// and asking the corpus again.
fn report_census(spec: &str) {
    let (depth, list) = spec.split_once(':').unwrap_or(("compile", spec));
    let depth = Depth::parse(depth);
    let files: Vec<&str> = list.split(',').filter(|s| !s.is_empty()).collect();
    let fault = std::env::var(FAULT).unwrap_or_default();
    let (faulted, kind) = fault.split_once('=').unwrap_or(("", ""));
    each(files.len(), |i| {
        let path = files[i];
        if path == faulted && kind == "crash" {
            // Before anything, so that the file this names is the file the
            // parent cannot get an answer about.
            std::process::abort();
        }
        if path == faulted && kind == "fail" {
            say(path, "compiles", &[]);
            say(
                path,
                "ran",
                &[&FAULT_STATUS.to_string(), "", &escape(FAULT_SAID)],
            );
            return;
        }
        match compile_corpus(path) {
            Compiled::Front(why) => say(path, "front", &[&escape(&why)]),
            Compiled::Refused(why) => say(path, "refused", &[&escape(&why)]),
            Compiled::Units(units, sheet) => {
                say(path, "compiles", &[]);
                // The files the ratchet lists are the ones whose programs are
                // also asserted to pass, and they are run here so that the
                // objects are linked where they were emitted rather than
                // emitted twice.
                if depth == Depth::Run && CORPUS_COMPILES.contains(&path) {
                    let out = link_and_run(path, &units, &sheet);
                    say(
                        path,
                        "ran",
                        &[
                            &out.status.to_string(),
                            &escape(&out.stdout),
                            &escape(&out.stderr),
                        ],
                    );
                }
            }
        }
    });
}

/// One line of the report, written whole.
///
/// `println!` takes the lock for the whole of one call, so two workers cannot
/// interleave halves of one line — which is the only synchronisation this
/// protocol needs and the reason it is a line protocol.
fn say(path: &str, kind: &str, rest: &[&str]) {
    let mut line = format!("{LINE}{path}\t{kind}");
    for field in rest {
        line.push('\t');
        line.push_str(field);
    }
    println!("{line}");
}

/// A field, with the characters the protocol reserves put beyond use.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(c),
        }
    }
    out
}

/// [`escape`] undone.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('\\') => out.push('\\'),
            // A backslash this did not write. It is a corpus file's own
            // output, and it is given back unchanged.
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// `f` over every index, on a few threads, **once each**.
///
/// `buri::parallel::map` is next door and is deliberately not used: its
/// contract is a *pure* function of the item, and it recomputes an item whose
/// worker did not return — which for a closure that prints would print one
/// file twice and, after a panic, print a line for work that did not happen.
/// What this wants is the opposite property: every index is attempted at most
/// once, so that a file with no line against it is exactly a file the child
/// did not finish.
///
/// The workers take [`buri::parallel::STACK`] for that module's reason — every
/// pass after parsing walks a tree by recursion, and a worker running one of
/// them needs the room the parser's depth bound was chosen against.
///
/// # A quarter of the machine, not all of it
///
/// A corpus file is about forty milliseconds of compiling **in this process**
/// and a quarter of a second of waiting for a `cc` and then for the program in
/// two others, so nearly all of the walk this replaces was a thread doing
/// nothing. Two workers is enough to put one file's compiling underneath
/// another's waiting, and that is where the whole of the saving is: measured
/// on a ten-core machine, the two census tests are **15.0 s at one worker and
/// 7.8 s at two**, and 7.5 s at ten.
///
/// The reason it stops there rather than taking the machine is the harness
/// that started it. This child runs inside a `#[test]`, and libtest is already
/// running ten of those at once, several of which spawn a compiler and a
/// program of their own. Cores taken here come out of those: the same
/// measurement puts `--test native` at **37.3 s before, 37.6 s at two workers
/// and 42.9 s at four** — a faster test inside a slower binary, which is not a
/// faster suite. A quarter is what leaves the harness its own machine, and it
/// is a quarter of the *host's* cores rather than a constant so that a
/// four-core runner does not start four.
fn each<F: Fn(usize) + Sync>(len: usize, f: F) {
    let cores = std::thread::available_parallelism().map_or(4, std::num::NonZero::get);
    let width = (cores / 4).max(2).min(len.max(1));
    let next = AtomicUsize::new(0);
    let f = &f;
    let cursor = &next;
    if width > 1 {
        std::thread::scope(|scope| {
            for _ in 0..width {
                // A thread that could not be started leaves its items in the
                // cursor, and the drain below is what takes them.
                let _ = std::thread::Builder::new()
                    .name("stencil-census".into())
                    .stack_size(buri::parallel::STACK)
                    .spawn_scoped(scope, move || loop {
                        let i = cursor.fetch_add(1, Ordering::Relaxed);
                        if i >= len {
                            return;
                        }
                        f(i);
                    });
            }
        });
    }
    // Whatever no worker took — because none could be started, or because
    // `width` was one. An item a worker took and then died on is *not* here,
    // and must not be: that is the file the parent has to ask about again.
    loop {
        let i = cursor.fetch_add(1, Ordering::Relaxed);
        if i >= len {
            return;
        }
        f(i);
    }
}

/// One corpus file's objects, linked and run. The entry point is
/// `asm::test_entry`, which calls every `test` block in order behind
/// `buri_rt_test_enter`.
fn link_and_run(path: &str, units: &[Emitted], sheet: &str) -> Ran {
    let dir = workspace(&path.replace('/', "-"));
    let mut objects = Vec::new();
    for unit in units {
        let at = dir.join(&unit.name);
        std::fs::write(&at, &unit.bytes).unwrap();
        objects.push(at);
    }
    let binary = dir.join("program");
    // The extracted sheet beside the binary as `<binary>.css`, where the
    // runtime's `stylesheet()` looks when no runner named one — the convention
    // `conformance.rs`'s `linked` writes by. A program with no static styles
    // wrote none, which reads back as the empty sheet a test asserts on.
    if !sheet.is_empty() {
        std::fs::write(binary.with_extension("css"), sheet).unwrap();
    }
    // `build/link.rs::platform_flags`, for `build_with`'s reason: a harness
    // that links more permissively than the product cannot see the product's
    // bugs, and one that links *less* completely than it invents failures the
    // product does not have.
    let out = shared::place_program(&objects, &binary);
    assert!(
        out.status.success(),
        "`{path}`: the link failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    crate::sweep::kept::settle(&binary);
    let out = Command::new(&binary).capped_output().unwrap();
    Ran {
        status: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).to_string(),
    }
}

#[test]
fn the_corpus_census_is_a_ratchet() {
    if !supported() {
        return;
    }
    // A child enters here, because [`ask`] selects this test by name. One entry
    // point rather than a test of its own, so that there is no arrangement in
    // which a child can be talked into running the census a second time.
    if let Ok(spec) = std::env::var(CENSUS) {
        report_census(&spec);
        return;
    }
    let census = census();
    assert!(
        census.unfinished.is_empty(),
        "{} corpus files did not finish the census:\n{}",
        census.unfinished.len(),
        census.unfinished.join("\n")
    );
    let mut compiles: Vec<&str> = Vec::new();
    let mut refused = 0usize;
    let mut front = 0usize;
    for (path, verdict) in &census.verdict {
        match verdict {
            Verdict::Front(_) => front += 1,
            Verdict::Compiles => compiles.push(path),
            Verdict::Refused(why) => {
                refused += 1;
                println!("stencil refuses {path}: {why}");
            }
            // Unreachable behind the assertion above, and counted into neither
            // column on purpose: the line below is the one the CI liveness gate
            // reads, and it has to be a count of what was actually asked.
            Verdict::Unfinished(_) => {}
        }
    }
    println!(
        "stencil compiles {} of {} conformance files ({refused} refused, {front} not asked)",
        compiles.len(),
        census.verdict.len()
    );
    for path in CORPUS_COMPILES {
        assert!(
            compiles.iter().any(|c| c == path),
            "`{path}` used to compile under stencil and no longer does"
        );
    }
    let unlisted: Vec<&str> = compiles
        .iter()
        .copied()
        .filter(|p| !CORPUS_COMPILES.contains(p))
        .collect();
    assert!(
        unlisted.is_empty(),
        "{unlisted:?} compile under stencil now — add them to `CORPUS_COMPILES`, which is \
         the list the seat this backend is meant to take is gated on"
    );
}

/// Every conformance file this backend compiles also **runs**, and every
/// `test` block in it passes.
///
/// Compiling is not the bar: a backend that emitted an object for a file and
/// got the answers wrong would pass the census next door. A failed assertion
/// ends the process (SPEC 6.9), so the exit status is the result.
///
/// `native/conformance.rs::the_native_set_passes` now runs the same thirty-eight
/// files through the same backend and reports the block count with them, so
/// this is the narrower of two readings of one corpus. It stays because CI's
/// Linux/arm64 job selects `stencil::` by name and this is the test in that
/// selection that runs a program per corpus file.
///
/// Each file is compiled, linked and run in a census child at
/// [`Depth::Run`], the same child the ratchet uses at [`Depth::Compile`].
///
/// The files are four tests, `the_corpus_files_it_compiles_pass::shard_0` to
/// `shard_3`, each with a child of its own (`harness/shard.rs`). One child ran
/// the forty programs one after another and was a minute or more of the run.
fn corpus_files_shard(at: usize, count: usize) {
    if !supported() {
        return;
    }
    // A child is selected by name and never reaches this. The guard is for the
    // other arrangement: a `BURI_STENCIL_CENSUS` left in an environment must
    // not make this test open a census of its own inside one.
    if std::env::var_os(CENSUS).is_some() {
        return;
    }
    let mine: Vec<&str> = shard::of(CORPUS_COMPILES, at, count)
        .into_iter()
        .copied()
        .collect();
    assert!(
        !mine.is_empty(),
        "shard {at} of {count} holds no corpus file"
    );
    let files: Vec<String> = mine.iter().map(|p| (*p).to_string()).collect();
    let census = collect(&files, Depth::Run, "");
    assert!(
        census.unfinished.is_empty(),
        "{} corpus files did not finish the census:\n{}",
        census.unfinished.len(),
        census.unfinished.join("\n")
    );
    for path in &mine {
        let (package, file) = path.split_once('/').unwrap_or((path, ""));
        let full = corpus().join(package).join("test").join(file);
        let source = std::fs::read_to_string(&full).unwrap();
        let blocks = source.matches("\ntest \"").count();
        assert!(
            blocks > 0,
            "`{path}` has no test blocks, so running it proves nothing"
        );
    }
    let failures = failures_in(&census, &mine);
    // Every failing file, not the first: two platforms failing on two
    // different files is one report here and two runs otherwise.
    assert!(
        failures.is_empty(),
        "{} corpus files failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

shards! {
    the_corpus_files_it_compiles_pass(corpus_files_shard, corpus_files_count) =
        shard_0 shard_1 shard_2 shard_3;
}

fn corpus_files_count() -> usize {
    CORPUS_COMPILES.len()
}

/// Every file in `wanted` the census did not run, or ran to a non-zero exit, as
/// a sentence that names it.
///
/// A function rather than a loop inside the test above because it is the
/// census's **attribution**, and an attribution nothing exercises is one
/// nothing holds: [`a_failing_corpus_file_is_named`] asks it about a census
/// with a failure put into it on purpose.
fn failures_in(census: &Census, wanted: &[&str]) -> Vec<String> {
    let mut failures = Vec::new();
    for path in wanted {
        let Some((_, out)) = census.ran.iter().find(|(p, _)| p == path) else {
            let why = census.verdict.iter().find(|(p, _)| p == path).map_or_else(
                || String::from("the census never asked about it"),
                |(_, v)| v.say(),
            );
            failures.push(format!("`{path}` never ran: {why}"));
            continue;
        };
        if out.status != 0 {
            failures.push(format!(
                "`{path}` exited {}:\nstdout:\n{}\nstderr:\n{}",
                out.status, out.stdout, out.stderr
            ));
        }
    }
    failures
}

/// **A corpus file that kills the census child is attributed to that file.**
///
/// The property the child exists for, and the one the arrangement it replaced
/// could not have: in process, a file that aborted the compiler took the whole
/// `native` binary with it and the log's last word was a signal. Here the
/// parent outlives it, sees a file with no line against it, gives that file to
/// a child of its own, and reports the path.
///
/// Two files, because an attribution that lost the rest of the corpus would be
/// a report nobody could act on: the second is asserted to still have a
/// verdict, which is the batch's re-ask working rather than the batch simply
/// having got to it first.
#[test]
fn a_crashing_corpus_file_is_attributed_to_it() {
    if !supported() {
        return;
    }
    if std::env::var_os(CENSUS).is_some() {
        return;
    }
    let crashes = "text/json.buri";
    let beside = "codegen/bitwise.buri";
    let files = vec![String::from(crashes), String::from(beside)];
    let census = collect(&files, Depth::Run, &format!("{crashes}=crash"));
    assert_eq!(
        census.unfinished.len(),
        1,
        "exactly one file did not finish, and it is `{crashes}`: {:?}",
        census.unfinished
    );
    assert!(
        census.unfinished[0].contains(crashes),
        "the report has to name the file that crashed: {}",
        census.unfinished[0]
    );
    let (_, verdict) = census
        .verdict
        .iter()
        .find(|(p, _)| p == beside)
        .unwrap_or_else(|| panic!("`{beside}` is not in the census at all"));
    assert!(
        matches!(verdict, Verdict::Compiles),
        "`{beside}` lost its verdict to `{crashes}`'s crash: {}",
        verdict.say()
    );
    // And the whole of that verdict: `beside` is a file `CORPUS_COMPILES`
    // names, so a census that stopped at the objects has not finished it.
    assert!(
        census
            .ran
            .iter()
            .any(|(p, out)| p == beside && out.status == 0),
        "`{beside}`'s program was never run beside the crash"
    );
}

/// **A corpus file whose program fails is named, with its exit and its output.**
///
/// The claim [`the_corpus_files_it_compiles_pass`] makes, asserted about the
/// machinery that now carries it: the run happens in a child and comes back
/// over a text protocol, and a protocol that dropped a status or swallowed a
/// newline would turn a failing corpus file into a passing suite.
#[test]
fn a_failing_corpus_file_is_named() {
    if !supported() {
        return;
    }
    if std::env::var_os(CENSUS).is_some() {
        return;
    }
    let path = CORPUS_COMPILES[0];
    let census = collect(&[String::from(path)], Depth::Run, &format!("{path}=fail"));
    assert!(
        census.unfinished.is_empty(),
        "nothing crashed: {:?}",
        census.unfinished
    );
    let failures = failures_in(&census, &[path]);
    assert_eq!(failures.len(), 1, "one file failed: {failures:?}");
    assert!(
        failures[0].contains(path),
        "the failure has to name the file: {}",
        failures[0]
    );
    assert!(
        failures[0].contains(&format!("exited {FAULT_STATUS}")),
        "the failure has to carry the exit status: {}",
        failures[0]
    );
    assert!(
        failures[0].contains(FAULT_SAID),
        "the failure has to carry what the program said, newline and all: {}",
        failures[0]
    );
}

/// The test-binary protocol, which is what makes a native failure report
/// attributable.
///
/// `commands/test.rs::run_native` runs the binary from block zero and, on an
/// abort, runs it again from the block after the one that aborted — so a suite
/// with *n* failures is *n+1* processes and every block gets a verdict
/// (`cli/runtime/testing.rs`'s "the runner's side"). The whole of what a
/// backend owes that is: call `buri_rt_test_enter(i)` before block *i*, in
/// order, and run the block only when it answers non-zero. `asm::test_entry`
/// is that, and this is the program that says so — three blocks, the second
/// failing, run twice.
///
/// `select` sends `buri test` here on every target this backend has a stencil
/// library for, and the protocol is asserted directly rather than only through
/// the command.
#[test]
fn the_test_binary_resumes_where_the_runner_asks() {
    if !supported() {
        return;
    }
    let source = r#"
from "core/testing/assert" import * as assert;
test "first" { assert.equal(1, 1); }
test "second" { assert.equal(1, 2); }
test "third" { assert.equal(3, 3); }
"#;
    let binary = build_tests("resume", source);

    // From the top: the second block aborts, and the third never runs.
    let whole = Command::new(&binary)
        .env("BURI_TEST_FROM", "0")
        .capped_output()
        .unwrap();
    assert_ne!(
        whole.status.code(),
        Some(0),
        "a failing block must end the process"
    );
    let report = String::from_utf8_lossy(&whole.stderr).to_string();
    assert!(
        report.contains("assert.equal failed"),
        "the abort is the assertion's: {report}"
    );

    // Started *after* the failure but before the last block: the runner's
    // resume, and the proof that `buri_rt_test_enter` is consulted per block
    // rather than once.
    let after = Command::new(&binary)
        .env("BURI_TEST_FROM", "2")
        .capped_output()
        .unwrap();
    assert_eq!(
        after.status.code(),
        Some(0),
        "resuming past the failure must run the rest cleanly:\n{}",
        String::from_utf8_lossy(&after.stderr)
    );
    // And one *before* it still fails, which is what says the blocks before
    // the resume point were skipped rather than the whole suite.
    let middle = Command::new(&binary)
        .env("BURI_TEST_FROM", "1")
        .capped_output()
        .unwrap();
    assert_ne!(middle.status.code(), Some(0));
}

// ---------------------------------------------------------------------------
// The product's own link
// ---------------------------------------------------------------------------

/// A stencil program linked by **`build/link.rs`**, not by a hand-written `cc`
/// line, and run.
///
/// This exists because the difference between the two was once a silent
/// miscompile. `build/link.rs` passes `-Wl,-dead_strip` on every macOS link and
/// `object.rs` sets `MH_SUBSECTIONS_VIA_SYMBOLS`, which tells `ld64` that every
/// symbol begins an independently movable atom; a call emitted as a **baked
/// displacement** rather than as a relocation is therefore not a reference, so
/// the callee's atom was moved and then deleted and the branch landed on
/// whatever followed. Every program in this file passed under a bare
/// `cc -o out *.o libburi_rt.a` while `buri test` failed 977 of 997 native
/// conformance tests on the same emitter.
///
/// The program is chosen to be the minimal shape that reproduced it: a
/// self-recursive function in the unit that owns `main`, reached only through
/// calls the emitter resolves itself. `link::run` is the same entry
/// `build/actions.rs` calls, so the flags, the archive, the manifest and the
/// staging are the product's and cannot drift from it.
#[test]
fn the_products_own_link_produces_a_program_that_runs() {
    if !supported() {
        return;
    }
    let Some(platform) = link::host_platform() else {
        crate::ci::missing("stencil", "no linkable host platform");
        return;
    };
    let target = Target {
        platform,
        arch: link::host_arch(),
    };
    let source = r#"
from "native" import { NativeHost };
from "core/io" import * as io;
fn sumTo(n: Int, acc: Int): Int { if (n <= 0) { acc } else { sumTo(n - 1, acc + n) } }
export fn main(host: NativeHost): Result<(), Str> {
  let _ = io.println(host.stdout, "${sumTo(1000, 0)}").ignore();
  .Ok(())
}
"#;
    let (program, tables) = lowered(source);
    let opts = Options {
        profile: Profile::Debug,
        target,
    };
    let units = Stencil::default()
        .emit(&program, &tables, &opts)
        .unwrap_or_else(|d| panic!("the backend refused the program: {:?}", messages(&d)));
    assert!(!units.is_empty(), "no codegen units were emitted");

    let dir = workspace("product-link");
    // A refusal fails the test with `link::select`'s own words, which tell no
    // `cc` at all apart from a Linux toolchain that cannot link hermetically.
    let linker = match link::select(target, Profile::Debug) {
        Ok(linker) => linker,
        Err(refusal) => {
            crate::ci::missing("stencil", &refusal.text());
            return;
        }
    };
    let linker = linker.in_dir(dir.join("link"));
    let rows: Vec<Row> = units
        .iter()
        .map(|u| Row {
            unit: u.name.trim_end_matches(".o").to_string(),
            key: u
                .key
                .as_ref()
                .map(|k| k.as_str().to_string())
                .unwrap_or_default(),
            cached: false,
        })
        .collect();
    let out = dir.join("app");
    let options = LinkOptions {
        profile: Profile::Debug,
        target,
    };
    if let Err(d) = link::run(&units, &rows, &linker, &out, &options) {
        panic!("the product's link failed: {:?}", messages(&d));
    }

    let ran = shared::run_artifact(&out);
    assert_eq!(
        ran.status.code(),
        Some(0),
        "the artifact `buri build` would produce exited {:?}:\n{}",
        ran.status.code(),
        String::from_utf8_lossy(&ran.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&ran.stdout), "500500\n");
    println!("linked with {} ({})", linker.name(), linker.version());
}

/// **hello world still links the runtime archive, and the answer is honest.**
///
/// The size golden for linking the runtime archive into every artifact. There is no
/// shrink and there was never going to be one: both native entry points call
/// `buri_rt_argv_init` and `buri_rt_flush` on every path (`stencil/asm.rs`,
/// `llvm/emit.rs::entry_point`), so the emptiest program the language can
/// express — `export fn main(host: NativeHost): Result<(), Str> { .Ok(()) }` — already names
/// three runtime symbols, and hello world names six. What decides the
/// artifact's size is still `-dead_strip` on macOS and `--gc-sections` on
/// Linux, and this slice does not improve on it.
///
/// **The linked file's size is not the measurement, and the first version of
/// this test believed it was.** It asserted one machine's ratio — artifact
/// times four under the archive, 6.2% measured on `aarch64-apple-darwin` — and
/// x86-64 Linux answered 25.1% and turned CI red. The 25% is not a link that
/// stopped stripping. It is debug information, and the two platforms disagree
/// about where debug information lives rather than about how much of the
/// runtime survives:
///
/// ```text
///                            aarch64-apple-darwin   x86_64-unknown-linux-gnu
/// libburi_rt.a                        6 052 488                  8 727 562
/// bare, as linked                       370 288                  2 173 168
/// hello, as linked                      374 640                  2 190 488
/// bare, debug stripped                  353 136                    383 368
/// hello, debug stripped                 356 464                    400 688
/// ```
///
/// The macOS column is this tree on the machine that wrote this. The Linux
/// column is not runnable here and is not guessed: the first two rows are the
/// lines this test printed in CI run 33322552387, job `test (x86_64,
/// ubuntu-24.04)`, and the rest was measured on that job's own uploaded
/// artifacts — `scratch-linux-x86_64` carries the archive, the objects and both
/// linked programs. Both columns are a *glibc* Linux and a smaller runtime than
/// this tree has; they are kept because the point they make — that the platforms
/// disagree about where debug information lives, not about how much runtime
/// survives — is still the point, and the numbers this tree actually produces
/// are below.
///
/// Read across the bottom two rows and the platforms agree to within 13%. Of
/// the 2 190 488-byte Linux artifact, 1 801 007 bytes are `.debug_*` sections
/// and 236 713 are `.text`: an ELF link copies the archive members' DWARF into
/// the executable, and `ld64` leaves it in the members and records an `N_OSO`
/// stab pointing at them. Neither linker drops the debug information for code
/// it dead-strips, so on ELF the *file* is mostly a constant that stripping
/// cannot move — which is exactly why a ratio measured on Mach-O said nothing
/// true about it. A Linux link now passes `--strip-debug`, so the linked and
/// stripped sizes there are close to equal; the stripped size stays the
/// measure because it holds on a linker that ignores the flag.
///
/// So what is asserted is the stripped size, which is the same quantity on both
/// platforms, and it is asserted against numbers that were measured on both:
///
/// * **The debug-stripped artifact is under its target's ceiling** — 512 KiB on
///   macOS against 376 KiB measured, 768 KiB on Linux against 532 KiB. What
///   that catches is the regression this test exists for, and the size of the
///   catch was measured rather than assumed: relinking the x86-64 Linux job's
///   own objects and archive with `rust-lld -nostdlib`, once with
///   `--gc-sections` and once without, gives 373 936 and 673 440 bytes
///   stripped. A link that stopped stripping pays about 300 KB, and every
///   ceiling above sits below where that lands.
/// * **The linked artifact is under a coarser per-target ceiling** — 1 MiB on
///   macOS, 4 MiB on Linux, 4 MiB anywhere else. This is the one that still
///   runs on a host with no `strip`, and the one that catches the gross
///   failure — the archive linked whole rather than trimmed — on a target no
///   row above covers.
/// * **hello costs bare plus a rounding error**: 4 352 bytes on macOS, 17 320
///   on x86-64 Linux, and the assertion is 256 KiB. Printing a line is allowed
///   to cost kilobytes; it is not allowed to drag a megabyte of runtime in
///   behind it.
///
/// **Both Linux ceilings moved when the Linux link became static-musl, and the
/// bytes they moved by are musl's `libc.a`.** A glibc link left the C library
/// *outside* the artifact — a `NEEDED libc.so.6` and a loader to find it — and
/// a hermetic one puts the part it uses inside (`build/link.rs`, "Which libc,
/// on Linux"). Measured on arm64 Linux, `podman` on Debian trixie, clang 19,
/// against a 13 938 046-byte archive:
///
/// ```text
///                            glibc, dynamic          musl, static-pie
/// bare, as linked                 2 855 272                 3 149 128
/// hello, as linked                2 875 128                 3 170 440
/// bare, debug stripped              433 296                   544 432
/// hello, debug stripped             453 016                   565 592
/// ```
///
/// About 294 KB linked and 111 KB stripped, which is what a `printf`, a
/// `malloc` and a thread implementation cost when they are in the file rather
/// than on the machine. It is the *price of the feature* and not a stripping
/// regression, which is why the ceilings moved rather than the test failing:
/// the deltas that the ceilings are really watching — hello over bare, and a
/// link with `--gc-sections` over one without — are unchanged.
///
/// The x86-64 Linux row is the one no measurement here covers: that job is
/// green, so its linked artifact is under a quarter of its archive, and its
/// stripped size is *estimated* under the Linux ceiling rather than measured
/// under it. If it is the row that fails, the sizes this test prints are the
/// measurement, and this table is where they go.
///
/// The 8.7 MB Linux archive against 6.05 MB for the same runtime is per-target
/// section layout, and it needs no action: the x86-64 LTO member carries 2 731
/// sections — a section per function, each with its own header, relocation
/// section and symbols, which is what makes `--gc-sections` able to drop a
/// function at all — where the arm64 Mach-O member carries 25 and lets `ld64`
/// divide one `__text` into atoms. That metadata is the archive's, never the
/// artifact's.
///
/// The 353 KB the empty program pays stripped is the runtime's floor rather
/// than the language's. `link.rs` measures that floor directly, on a C program
/// with *one* reference to `buri_rt_flush`: 33 520 bytes when the program names
/// no runtime symbol against 351 856 with it.
///
/// **When the reference check fails**, an entry point has stopped needing the
/// runtime. Links then name an archive nothing uses, so measure what that costs
/// before deciding whether a link should skip it.
/// **A machine without a C compiler fails the link tests rather than passing
/// them.** Runs one again in this binary with an empty `PATH` and no `CC`.
#[test]
fn the_link_tests_fail_when_there_is_no_c_compiler() {
    let empty = std::env::temp_dir().join(format!("buri-no-cc-{}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    let out = Command::new(std::env::current_exe().unwrap())
        .args([
            "stencil::hello_world_still_links_the_runtime_archive",
            "--exact",
            "--nocapture",
        ])
        .env("PATH", &empty)
        .env_remove("CC")
        .capped_output()
        .unwrap();
    let _ = std::fs::remove_dir(&empty);
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !out.status.success()
            && said.contains("no C compiler on PATH")
            && said.contains("1 failed"),
        "with no C compiler the link test did not fail:\n{said}"
    );
}

#[test]
fn hello_world_still_links_the_runtime_archive() {
    if !supported() {
        return;
    }
    let Some(platform) = link::host_platform() else {
        crate::ci::missing("stencil", "no linkable host platform");
        return;
    };
    let target = Target {
        platform,
        arch: link::host_arch(),
    };
    if let Err(refusal) = link::select(target, Profile::Debug) {
        crate::ci::missing("stencil", &refusal.text());
        return;
    }

    let programs = [
        (
            "bare",
            r#"
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> { .Ok(()) }
"#,
        ),
        (
            "hello",
            r#"
from "native" import { NativeHost };
from "core/io" import * as io;
export fn main(host: NativeHost): Result<(), Str> {
  let _ = io.println(host.stdout, "hello, world").ignore();
  .Ok(())
}
"#,
        ),
    ];

    let mut linked: Vec<(&str, u64)> = Vec::new();
    for (name, source) in programs {
        let (program, tables) = lowered(source);
        let opts = Options {
            profile: Profile::Debug,
            target,
        };
        let units = Stencil::default()
            .emit(&program, &tables, &opts)
            .unwrap_or_else(|d| panic!("the backend refused {name}: {:?}", messages(&d)));

        assert!(
            units
                .iter()
                .any(|u| crate::shared::names_the_runtime(&u.bytes)),
            "`{name}` does not reference the runtime, but every native entry point \
             calls buri_rt_argv_init and buri_rt_flush — read this test's doc comment"
        );

        let dir = workspace(&format!("archive-size-{name}"));
        let linker = link::select(target, Profile::Debug)
            .unwrap()
            .in_dir(dir.join("link"));
        let rows: Vec<Row> = units
            .iter()
            .map(|u| Row {
                unit: u.name.trim_end_matches(".o").to_string(),
                key: u
                    .key
                    .as_ref()
                    .map(|k| k.as_str().to_string())
                    .unwrap_or_default(),
                cached: false,
            })
            .collect();
        let out = dir.join("app");
        let options = LinkOptions {
            profile: Profile::Debug,
            target,
        };
        if let Err(d) = link::run(&units, &rows, &linker, &out, &options) {
            panic!("the product's link failed for {name}: {:?}", messages(&d));
        }

        // The decision reached the command line, both halves of it, when a
        // linker links. A link `buri` writes itself reads the archive in place.
        let a_linker_links = !buri::build::direct::wanted(target, Profile::Debug);
        assert_eq!(
            dir.join("link").join(ARCHIVE_NAME).exists(),
            a_linker_links,
            "`{name}` staged the archive for a linker that did not run, or a linker ran \
             without it"
        );
        let size = std::fs::metadata(&out).unwrap().len();
        let archive = ARCHIVE.len() as u64;
        let stripped = debug_stripped_size(&out, &dir.join("app-stripped"));
        let (linked_ceiling, stripped_ceiling) = size_ceilings(target);
        println!(
            "{name}: {size} bytes linked ({:.1}% of the {archive}-byte archive), {stripped} \
             bytes stripped",
            (size as f64 / archive as f64) * 100.0,
        );
        assert!(
            size < linked_ceiling,
            "`{name}` came out at {size} bytes against a {linked_ceiling}-byte ceiling for this \
             target: the runtime archive is being linked rather than trimmed — read this test's \
             doc comment for the sizes the ceiling is drawn from"
        );
        assert!(
            stripped < stripped_ceiling,
            "`{name}` is {stripped} bytes with its debug information removed, against a \
             {stripped_ceiling}-byte ceiling for this target: the artifact is no longer being \
             dead-stripped down to the part of the runtime it uses — a link that stopped \
             stripping measured about 300 KB more than one that did"
        );
        // A thread-local that starts all zeros costs the file nothing. One
        // non-zero word stores the whole initialiser in every program: the
        // block cache's was 16 552 bytes, 56 once it started zeroed.
        {
            let bytes = thread_local_initialiser_size(&out)
                .unwrap_or_else(|| panic!("`{name}`: no thread-local section size could be read"));
            assert!(
                bytes < 1024,
                "`{name}` carries {bytes} bytes of thread-local initialiser: a runtime \
                 thread-local no longer starts all zeros, so every program stores it"
            );
        }
        linked.push((name, size));
        // And it is a program, not an empty file the linker was talked into.
        let ran = shared::run_artifact(&out);
        assert_eq!(
            ran.status.code(),
            Some(0),
            "{name} exited: {}",
            String::from_utf8_lossy(&ran.stderr)
        );
    }

    // And printing a line costs a rounding error on top of the program that
    // prints nothing, rather than a second copy of the runtime: 4 352 bytes
    // measured on macOS, 17 320 on x86-64 Linux. This is the half of the
    // measurement that a stripped-size ceiling cannot make — both programs
    // would grow together — and it is the one that catches `stdout` starting
    // to pull the archive in behind it.
    let [(_, bare), (_, hello)] = linked[..] else {
        panic!("the loop above links exactly the two programs it was given")
    };
    let grew = hello.saturating_sub(bare);
    assert!(
        grew < 256 * 1024,
        "hello world is {hello} bytes against {bare} for a program that prints nothing, \
         {grew} bytes more: printing a line is costing what the runtime costs"
    );
}

/// The size of `artifact` with its debug information removed, written to `to`.
///
/// The one measurement that means the same thing on both platforms. An ELF link
/// copies its inputs' DWARF into the executable and `ld64` leaves it in the
/// object files, so the *linked* sizes of the same program on the two platforms
/// differ by six times and the stripped sizes differ by 13% — and it is the
/// stripped size that moves when a link stops dead-stripping.
///
/// `-S` is the one spelling both accept: `--strip-debug` to GNU `strip`, "remove
/// debugging symbols" to the macOS one. A host with neither fails the test.
fn debug_stripped_size(artifact: &Path, to: &Path) -> u64 {
    // `artifact` is the file the caller is about to *execute*, so this function
    // opens it for reading and never for writing: the measurement is taken on a
    // copy and `strip` is pointed at the copy. `execve` refuses a file that any
    // process on the machine holds open for writing (`ETXTBSY`), so a
    // measurement that stripped the artifact in place would be handing the
    // caller that refusal.
    //
    // The copy's handle is scoped rather than left to the end of the function:
    // it is written, flushed, and *closed* where the block ends, before `strip`
    // is spawned. A `fork` inherits every descriptor that is open at the instant
    // it runs, so a write handle still open across a spawn outlives the scope
    // that opened it — which is why the lifetime is spelled out here rather than
    // left inside `fs::copy`.
    let bytes = std::fs::read(artifact).unwrap();
    {
        let mut file = std::fs::File::create(to).unwrap();
        file.write_all(&bytes).unwrap();
        file.sync_all().unwrap();
    }
    // `output` runs the child to completion and reaps it, so `strip` has exited
    // and let go of `to` before its size is read — let alone before the caller
    // executes anything.
    let Ok(ran) = Command::new("strip").arg("-S").arg(to).capped_output() else {
        crate::ci::missing("stencil", "`strip` is not on PATH");
        return 0;
    };
    assert!(
        ran.status.success(),
        "`strip -S` refused {}: {}",
        to.display(),
        String::from_utf8_lossy(&ran.stderr)
    );
    std::fs::metadata(to).unwrap().len()
}

/// The bytes of initialised thread-local data `artifact` stores: Mach-O's
/// `__thread_data`, ELF's `.tdata`. `None` where this host has no `otool` or
/// `readelf` to ask.
fn thread_local_initialiser_size(artifact: &Path) -> Option<u64> {
    let (tool, args, section): (&str, &[&str], &str) = if cfg!(target_os = "macos") {
        ("otool", &["-l"], "__thread_data")
    } else {
        ("readelf", &["-SW"], ".tdata")
    };
    let Ok(ran) = Command::new(tool).args(args).arg(artifact).capped_output() else {
        crate::ci::missing("stencil", &format!("`{tool}` is not on PATH"));
        return None;
    };
    assert!(
        ran.status.success(),
        "`{tool}` refused {}",
        artifact.display()
    );
    let listing = String::from_utf8_lossy(&ran.stdout).into_owned();
    let hex = |s: &str| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok();
    if cfg!(target_os = "macos") {
        // `sectname __thread_data`, then `segname`, `addr` and `size 0x…`.
        let mut lines = listing
            .lines()
            .skip_while(|l| l.split_whitespace().ne(["sectname", section]));
        let Some(_) = lines.next() else {
            return Some(0);
        };
        lines.find_map(|l| l.trim().strip_prefix("size ").and_then(hex))
    } else {
        // `[17] .tdata  PROGBITS  <addr> <offset> <size> …`.
        let Some(line) = listing
            .lines()
            .find(|l| l.split_whitespace().any(|w| w == section))
        else {
            return Some(0);
        };
        let after = line.split_once(section)?.1;
        after.split_whitespace().nth(3).and_then(hex)
    }
}

/// What an artifact for `target` may weigh, linked and debug-stripped, in
/// bytes.
///
/// Both numbers are per target because both floors are: the measured sizes and
/// the arithmetic behind every ceiling here are in this test's doc comment. The
/// fallback row is for a target this repository has never measured — it holds
/// only the gross failure, which is the most an unmeasured target can honestly
/// be asked to hold.
fn size_ceilings(target: Target) -> (u64, u64) {
    match target.platform {
        Platform::Macos => (1024 * 1024, 512 * 1024),
        Platform::Linux => (4 * 1024 * 1024, 768 * 1024),
        _ => (4 * 1024 * 1024, 1024 * 1024),
    }
}

/// One non-tail recursion, at a depth the caller chooses.
///
/// Non-tail on purpose: SPEC §8.3 requires a *tail* call to run in constant
/// stack space, so a tail-recursive probe would say nothing about a stack at
/// all. The `1 +` after the call is what makes each level a frame.
fn recursion(depth: u64) -> String {
    format!(
        r#"
fn f(i: Int): Int {{ if (i <= 0) {{ 0 }} else {{ 1 + f(i - 1) }} }}
from "native" import {{ NativeHost }};

export fn main(host: NativeHost): Result<(), Str> {{
  if (f({depth}) == {depth}) {{ .Ok(()) }} else {{ .Err("wrong") }}
}}
"#
    )
}

/// **A runaway recursion faults rather than writing past the stack.**
///
/// The Buri stack is a `__bss` block and nothing about `__bss` stops a program
/// walking off the end of it: before `asm::install_guard` the same program ran
/// thirteen kilobytes past the block before it happened to reach an unmapped
/// page, and *what it wrote into on the way is whatever the linker placed
/// there*. The guard makes the first byte past the usable stack unmapped, so
/// the fault is at the boundary and there is no "on the way".
///
/// What is asserted is the abort SPEC 6.9 asks for: the fault at the guard
/// ends the program with bun's message and exit status 1, as JavaScript does.
#[test]
fn a_runaway_recursion_faults_at_the_guard() {
    if !supported() {
        return;
    }
    let binary = build_with("guard-runaway", &recursion(5_000_000), None);
    let out = Command::new(&binary).capped_output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(70),
        "a five-million-deep recursion ended {:?}: {stderr}",
        out.status
    );
    assert_eq!(stderr, "abort: stack exhausted\n");
}

/// The guard is **above** the stack a program may use, not carved out of it.
///
/// The counterpart to the test above, and the one that would catch the guard
/// being put at the wrong end or being made out of the program's own room: a
/// recursion that fits has to be unaffected. Twenty thousand levels is about a
/// quarter of what the block holds for this function, which leaves margin for a
/// frame that grows without leaving the test asserting nothing.
#[test]
fn a_deep_recursion_inside_the_stack_still_answers() {
    if !supported() {
        return;
    }
    let ran = run("guard-fits", &recursion(20_000));
    assert_eq!(ran.status, 0, "{}", ran.stderr);
}

// ---------------------------------------------------------------------------
// The thread door, and the second stack behind it
// ---------------------------------------------------------------------------

/// A probe that **enters Buri code from a second thread** and reports what
/// the first thread's stack looked like afterwards.
///
/// Three questions in one C file, and each is a thing the door can get wrong:
///
///  1. does `buri$thread$main` run the root at all, on a thread that is not
///     the process's own;
///  2. did it use a **different** Buri stack — the sentinel is written over
///     the low megabytes of `buri$stencil$stack`, which is exactly where a
///     door that had kept `program_entry`'s `adrp` would have put its frames;
///  3. is the block it used outside the static one, by address.
///
/// A **constructor** rather than a wrapper around `main`, for [`ALLOC_PROBE`]'s
/// reason: the emitted entry point is the one `cli/runtime/lib.rs` §6
/// describes, and replacing it would be measuring a different program. It runs
/// before `main`, so the sentinel is intact when it is written and the static
/// stack is untouched when it is read — and `main` runs the same root
/// afterwards on the static block, which is what makes the expected output two
/// lines rather than one.
///
/// `base_seen` is taken **after** the door returns: the block goes back on this
/// thread's free list, so the next acquire on this thread is the very block
/// the door just ran on (`memory.rs`'s
/// `a_thread_stack_is_writable_up_to_its_guard_and_comes_back`).
const THREAD_PROBE: &str = r#"
#include <pthread.h>
#include <stdio.h>
#include <stdint.h>
#include <string.h>

extern void buri$thread$main(void *state, void *out);
extern unsigned char buri$stencil$stack[];
extern void *buri_rt_stack_acquire(void);
extern void buri_rt_stack_release(void *base);

#define SENTINEL 0x5a
#define WATCHED (8u * 1024u * 1024u)

static unsigned char answer[4096];
static void *base_seen;

static void *enter_buri(void *unused) {
  (void)unused;
  buri$thread$main(0, answer);
  base_seen = buri_rt_stack_acquire();
  buri_rt_stack_release(base_seen);
  return 0;
}

__attribute__((constructor)) static void buri_thread_probe(void) {
  memset(buri$stencil$stack, SENTINEL, WATCHED);
  pthread_t t;
  /* EIGHT MEGABYTES, SPELLED OUT, because the default is not a constant of
     "a thread" — it is a constant of the libc. glibc takes RLIMIT_STACK, which
     is 8 MiB nearly everywhere; musl's default is 128 KiB, and the artifact is
     now linked against musl. This probe's thread runs the door's prologue and
     the runtime's first-entry work before anything switches onto a Buri stack,
     and 128 KiB is not enough for it: the program took SIGSEGV in the
     constructor, before its own first `fprintf`, which reads as a door that
     faulted rather than as a thread with no room to stand on. The number is
     glibc's default written down, so this thread has the stack it always had
     and the assertions below are measuring what they were written to measure. */
  pthread_attr_t attr;
  pthread_attr_init(&attr);
  pthread_attr_setstacksize(&attr, 8u * 1024u * 1024u);
  if (pthread_create(&t, &attr, enter_buri, 0) != 0) { fprintf(stderr, "thread: not started\n"); return; }
  pthread_attr_destroy(&attr);
  pthread_join(t, 0);
  unsigned long clobbered = 0;
  for (unsigned i = 0; i < WATCHED; i++) if (buri$stencil$stack[i] != SENTINEL) clobbered++;
  unsigned char *lo = buri$stencil$stack;
  unsigned char *hi = lo + 65u * 1024u * 1024u;
  int inside = ((unsigned char *)base_seen >= lo && (unsigned char *)base_seen < hi);
  fprintf(stderr, "thread: clobbered=%lu inside=%d\n", clobbered, inside);
}
"#;

/// `(bytes of the static stack the thread clobbered, whether its block was
/// inside the static one)` from a [`THREAD_PROBE`]-linked run.
fn thread_probed(stderr: &str) -> (u64, bool) {
    let line = stderr
        .lines()
        .find_map(|l| l.strip_prefix("thread: "))
        .unwrap_or_else(|| panic!("the thread probe printed nothing: {stderr:?}"));
    let (clobbered, rest) = line
        .strip_prefix("clobbered=")
        .and_then(|l| l.split_once(" inside="))
        .unwrap_or_else(|| panic!("the thread probe said {line:?}"));
    (clobbered.trim().parse().unwrap(), rest.trim() == "1")
}

/// **A second thread enters Buri code on its own stack, and recurses ten
/// thousand frames inside it.**
///
/// This is the whole of slice B7 in one assertion. Before it there was one
/// Buri stack — a `__bss` block `main` guards once — and a second thread
/// entering Buri code would have written its frames *into the first thread's*,
/// past nothing, with the guard belonging to somebody else's recursion.
///
/// Ten thousand non-tail frames, for `recursion`'s reason: a tail call runs in
/// constant stack space (SPEC §8.3) and would say nothing about a stack at all.
/// They are deep enough to reach megabytes into a block and shallow enough to
/// fit one, so a door that had kept the static block would clobber the
/// sentinel by a wide margin rather than by a byte.
///
/// Two lines of output, not one: the constructor's thread runs the root and
/// then `main` runs it again on the static block. A door that never entered
/// prints one line; a door that entered and faulted prints none.
#[test]
fn a_second_thread_recurses_ten_thousand_frames_on_its_own_stack() {
    if !supported() {
        return;
    }
    let source = r#"
from "native" import { NativeHost };
from "core/io" import * as io;
fn f(i: Int): Int { if (i <= 0) { 0 } else { 1 + f(i - 1) } }
export fn main(host: NativeHost): Result<(), Str> {
  let _ = io.println(host.stdout, "depth ${f(10000)}").ignore();
  .Ok(())
}
"#;
    let ran = run_with("thread-entry", source, Some(THREAD_PROBE));
    assert_eq!(ran.status, 0, "{}", ran.stderr);
    assert_eq!(
        ran.stdout,
        "depth 10000\ndepth 10000\n",
        "the root ran {} time(s), not twice: {:?}",
        ran.stdout.lines().count(),
        ran.stdout
    );
    let (clobbered, inside) = thread_probed(&ran.stderr);
    assert_eq!(
        clobbered, 0,
        "the thread wrote {clobbered} bytes into the process's own Buri stack: it \
         is running on the static block, not on one of its own"
    );
    assert!(
        !inside,
        "the block the thread acquired is inside `buri$stencil$stack`"
    );
}

/// **A runaway recursion on a thread faults at the thread's own guard.**
///
/// The counterpart to `a_runaway_recursion_faults_at_the_guard`, on the stack
/// that slice B7 added. Its whole content is that the fault happens *at all*:
/// a per-thread block with no guard would run five million frames past 64 MiB
/// and into whatever `mmap` had placed after it, and a block that was really
/// the static one would fault at the old guard — which the test above rules
/// out on the same door, on the same machine, in the same file.
///
/// The process is killed rather than aborting with a message: the probe's
/// thread runs from a constructor, before `main` installs the fault handler.
/// Which signal is the kernel's business.
#[test]
fn a_runaway_recursion_on_a_thread_faults_at_its_own_guard() {
    if !supported() {
        return;
    }
    use std::os::unix::process::ExitStatusExt;
    let source = r#"
from "native" import { NativeHost };
from "core/io" import * as io;
fn f(i: Int): Int { if (i <= 0) { 0 } else { 1 + f(i - 1) } }
export fn main(host: NativeHost): Result<(), Str> {
  let _ = io.println(host.stdout, "depth ${f(5000000)}").ignore();
  .Ok(())
}
"#;
    let binary = build_with("thread-runaway", source, Some(THREAD_PROBE));
    let out = Command::new(&binary).capped_output().unwrap();
    assert!(
        out.status.signal().is_some(),
        "a five-million-deep recursion on a thread exited {:?} instead of faulting: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// **The door is in every unit that has a root, and each container strips it
/// as far as it can.**
///
/// Two halves. The first is the same on every target: the symbol is *defined*
/// in the object next to `main`, so a thread outside the artifact can find it.
/// The second is what the link then does with a door nobody references, and it
/// is **not the same on every target** — which is what this test used to get
/// wrong.
///
/// # What each container can strip, and why they differ
///
/// * **Mach-O.** `build/link.rs` passes `-dead_strip` and `object.rs` sets
///   `MH_SUBSECTIONS_VIA_SYMBOLS`, so `ld64` divides one `__text` into atoms at
///   symbol boundaries and deletes the atoms nothing relocates to. The
///   unreferenced door is one of those atoms, and it goes. A single-threaded
///   artifact carries no door, no `mmap` and no bytes.
/// * **ELF.** `--gc-sections` collects whole *sections*, and a stencil unit
///   emits exactly one `.text` (`elf.rs`'s header, and `jit.rs::resolve` bakes
///   intra-unit branches on the strength of it). The door is appended to that
///   `.text` beside `main`, `main` is the program's root, so the section is
///   live and the door rides with it. **No link flag moves this**: it would
///   take a section per shim in the emitter, which is a change to what the
///   backend writes and not to how it is linked.
///
/// The first version of this test asserted absence on both, from the machine
/// that wrote it — `aarch64-apple-darwin`, where it is true. All five Linux
/// jobs of CI run 33339023888 answered with the door still in the image, and
/// the numbers below are theirs (`nm`, on a harness that did not yet pass
/// `--gc-sections`) beside this host's:
///
/// ```text
///                                the door in the linked image        span
/// aarch64-apple-darwin           absent — dead-stripped                 —
/// aarch64-unknown-linux-gnu      000000000000c768 T buri$thread$main   84
/// x86_64-unknown-linux-gnu       000000000000d68c T buri$thread$main  132
/// ```
///
/// The span is the distance to whatever the linker placed next, which is an
/// upper bound on the door's own bytes: 84 and 132, against a `main` shim of
/// 144 and 80 in the same two images. That is the honest statement of the
/// cost — an ELF artifact that never opens a thread pays a couple of dozen
/// instructions for the door, not a runtime.
///
/// The harness was also missing `--gc-sections`, which `build/link.rs` passes
/// on every Linux link; it passes it now. That the missing flag was not the
/// cause is measured rather than argued: the cross-link tests below link the
/// same emitter's ELF objects with `ld.lld --gc-sections` *from this Mach-O
/// host*, and the door survives there too — 84 bytes on aarch64 and 128 on
/// x86-64, the same door with a different neighbour after it.
///
/// # What is asserted now
///
/// Per target, and neither half is weaker than the old one:
///
/// * on Mach-O, the door is **gone** — the claim the old test made, kept where
///   it is true, and the one that catches a lost `MH_SUBSECTIONS_VIA_SYMBOLS`
///   or a dropped `-dead_strip`;
/// * on ELF, the door is **there and small** — under [`DOOR_SPAN_CEILING`],
///   which catches the door growing from a shim into a subsystem, and catches
///   the symbol being renamed or lost in the link exactly as the absence
///   assertion would have.
///
/// `linux_*_objects_link_and_every_relocation_resolves` makes the ELF half of
/// this claim from *any* host, under a real `ld.lld --gc-sections`, which is
/// how this file stopped having to write ELF behaviour from a Mach-O machine.
///
/// **When the ELF half fails because the door vanished**, that is good news
/// rather than a regression: the emitter will have gained a section per shim,
/// and this test should then assert absence on both containers.
#[test]
fn the_thread_door_is_emitted_and_is_stripped_as_far_as_the_container_allows() {
    if !supported() {
        return;
    }
    let source = "from \"native\" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> { .Ok(()) }";
    let units = emitted("thread-door", source);
    let (_, bytes) = units.first().expect("no unit was emitted");
    let door = buri::compiler::backend::task_thread::MAIN_ENTRY;
    let needle = door.as_bytes();
    assert!(
        bytes.windows(needle.len()).any(|w| w == needle),
        "no unit names {door}"
    );

    // And what the link does with it, which is the half that is per-target.
    // With the symbols a release link leaves out, since `nm` reads them.
    let binary = build_linked_by(
        "thread-door-link",
        source,
        None,
        shared::driver_link_keeping_symbols,
    );
    let nm = Command::new("nm").arg(&binary).capped_output().unwrap();
    assert!(
        nm.status.success(),
        "`nm` refused the linked program:\n{}",
        String::from_utf8_lossy(&nm.stderr)
    );
    let listed = String::from_utf8_lossy(&nm.stdout);
    if cfg!(target_os = "macos") {
        assert!(
            !listed.contains(door),
            "an unreferenced thread door survived a `-dead_strip` link:\n{}",
            rows_naming(&listed, door)
        );
    } else {
        let span = symbol_span(&listed, door).unwrap_or_else(|| {
            panic!(
                "the linked image defines no {door}, though the object names it: the link \
                 dropped it or the emitter renamed it"
            )
        });
        eprintln!("the thread door rides with `main` in one .text: {span} bytes of it");
        assert!(
            span <= DOOR_SPAN_CEILING,
            "the thread door spans {span} bytes, over the {DOOR_SPAN_CEILING} a shim is \
             allowed: it has stopped being a wrapper over the root"
        );
    }
}

/// The most an unreferenced thread door is allowed to span in a linked image.
///
/// Measured, in the images the doc comment above tabulates: 84 bytes on
/// aarch64 and 132 on x86-64, and 84 and 128 for the same two under
/// `ld.lld --gc-sections`. The ceiling is four times the largest, because what
/// it bounds is a distance to the next symbol and therefore carries whatever
/// alignment padding the linker left — a bound a padded shim trips is a bound
/// that reports the linker rather than the emitter.
const DOOR_SPAN_CEILING: u64 = 512;

/// The distance from `symbol` to whatever the linker placed after it, or `None`
/// where the listing defines no such symbol.
///
/// `nm` sorts by name and this sorts by address, which is what turns the
/// difference between two consecutive entries into a length. It is an *upper*
/// bound on the symbol's own bytes: alignment padding to the next thing is
/// counted with it, and `elf.rs` writes `st_size` as zero rather than a guess,
/// so there is no exact size in the file to read instead.
fn symbol_span(listing: &str, symbol: &str) -> Option<u64> {
    let mut rows: Vec<(u64, bool)> = Vec::new();
    for line in listing.lines() {
        let mut fields = line.split_whitespace();
        let (Some(addr), Some(_kind), Some(name)) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        // An undefined symbol has no address column, so its first field is the
        // kind letter, and parsing it as hex is what rejects the row.
        let Ok(at) = u64::from_str_radix(addr, 16) else {
            continue;
        };
        rows.push((at, name == symbol));
    }
    rows.sort_unstable();
    let at = rows.iter().find(|(_, is_it)| *is_it).map(|(at, _)| *at)?;
    rows.iter()
        .find(|(a, _)| *a > at)
        .map(|(next, _)| next.saturating_sub(at))
}

/// The rows of an `nm` listing that name `symbol`, for a failure message.
///
/// A linked artifact's listing is fifteen hundred lines of runtime and `std`,
/// and printing all of it is what made the old failure of the test above three
/// screens of `GCC_except_table` in front of the one line that mattered.
fn rows_naming(listing: &str, symbol: &str) -> String {
    let rows: Vec<&str> = listing.lines().filter(|l| l.contains(symbol)).collect();
    if rows.is_empty() {
        String::from("(no row names it)")
    } else {
        rows.join("\n")
    }
}

/// A `.buri` snippet with `test` blocks, compiled as a test binary and linked.
fn build_tests(name: &str, source: &str) -> PathBuf {
    build_tests_with(name, source, None)
}

/// [`build_tests`], with a C probe linked beside it — [`build_with`]'s second
/// argument, for the suites that are written as `test` blocks because what
/// they drive is test-only.
fn build_tests_with(name: &str, source: &str, probe: Option<&str>) -> PathBuf {
    let mut map = SourceMap::new();
    let analysis = driver::analyze_snippet(&mut map, "main", source, Role::TestSource);
    assert!(
        !analysis.diagnostics.has_errors(),
        "the snippet did not compile: {:?}",
        analysis
            .diagnostics
            .items
            .iter()
            .map(|d| d.message.clone())
            .collect::<Vec<_>>()
    );
    let paths: Vec<String> = analysis
        .loaded
        .modules
        .iter()
        .map(|m| m.path.clone())
        .collect();
    let mut diagnostics = Diagnostics::new();
    let mut program = monomorphize::run(
        &analysis.checked,
        paths,
        &mut diagnostics,
        monomorphize::Roots::Tests,
    );
    assert!(!diagnostics.has_errors(), "monomorphization failed");
    middle::use_runtime_seeks(&mut program, false);
    middle::run(&mut program, &middle::Options::default());
    middle::native(&mut program);

    let target = Target {
        platform: host_platform(),
        arch: None,
    };
    let opts = Options {
        profile: Profile::Debug,
        target,
    };
    let units = Stencil::default()
        .emit(&program, &analysis.checked.tables, &opts)
        .unwrap_or_else(|d| panic!("refused: {:?}", messages(&d)));
    let dir = workspace(name);
    let mut objects = Vec::new();
    for unit in &units {
        let at = dir.join(&unit.name);
        std::fs::write(&at, &unit.bytes).unwrap();
        objects.push(at);
    }
    if let Some(text) = probe {
        let c = dir.join("probe.c");
        std::fs::write(&c, text).unwrap();
        let o = dir.join("probe.o");
        let built = shared::product_cc()
            .arg("-c")
            .args(shared::product_compile_args())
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
    // `build/link.rs`'s platform flags and its driver, for `build_with`'s
    // reason, where a probe is linked in.
    let out = if probe.is_some() {
        shared::link_program(&objects, &binary)
    } else {
        shared::place_program(&objects, &binary)
    };
    assert!(
        out.status.success(),
        "the link failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    crate::sweep::kept::settle(&binary);
    binary
}

// ---------------------------------------------------------------------------
// The cross targets
// ---------------------------------------------------------------------------
//
// **Nothing below runs a Buri program, and nothing below can.** This host is
// macOS/arm64; `link::can_link` refuses a Linux target on it and
// `runtime_native::ARCHIVE` is the host's alone, so the product's own path
// stops at object bytes for `linux-arm64` exactly as `cli/benches/compiler.rs`'s
// `lower+linux-*` rows stop there.
//
// What is available is everything up to execution, and it is worth having:
// these tests emit real objects for a cross target, hand them to the real
// linker the product would use, and read the result back. The four questions
// they answer are the four a container port can get wrong —
//
//  1. does a system linker *accept* what `elf.rs` writes;
//  2. does every relocation **resolve**, with nothing left over in the image;
//  3. is the resolved code still disassemblable arm64, or did a relocation
//     land in the middle of an instruction;
//  4. are two emissions the same bytes.
//
// — and none of them is answered by the macOS suite above, because none of them
// is about the emitter. What is left unanswered is whether the *program* is
// right, and no test on this machine can say so; a Linux CI run must confirm
// it.

/// Whether a cross emission can be attempted at all.
///
/// The stencils have to exist — a toolchain built where `cc` could not
/// cross-compile has empty ones — and the tools this file drives have to be on
/// `PATH`. A missing tool fails the test.
fn cross_tools() {
    for t in ["ld.lld", "llvm-nm", "llvm-objdump", "llvm-readelf"] {
        let present = Command::new(t)
            .arg("--version")
            .capped_output()
            .is_ok_and(|o| o.status.success());
        if !present {
            crate::ci::missing("stencil", &format!("`{t}` is not on PATH"));
        }
    }
}

/// One cross target's unit objects for a snippet.
fn cross_units(source: &str, arch: Arch) -> Vec<buri::compiler::backend::Emitted> {
    let stencil_target = match arch {
        Arch::Arm64 => stencil_abi::StencilTarget::LinuxArm64,
        Arch::X86_64 => stencil_abi::StencilTarget::LinuxX86_64,
    };
    if !buri::compiler::backend::stencil::available_for(stencil_target) {
        crate::ci::missing(
            "stencil",
            &format!("this toolchain has no {} stencils", stencil_target.slug()),
        );
    }
    let (program, tables) = lowered(source);
    let target = Target {
        platform: Platform::Linux,
        arch: Some(arch),
    };
    let opts = Options {
        profile: Profile::Debug,
        target,
    };
    Stencil::default()
        .emit(&program, &tables, &opts)
        .unwrap_or_else(|d| panic!("{} refused: {:?}", stencil_target.slug(), messages(&d)))
}

/// A program with enough shapes in it to reach every relocation kind
/// `elf.rs` can write: a call between units' functions (`Branch26`), a string
/// literal in the pool (`Abs64` and the `Page21`/`LoadLo12` pair), the Buri
/// stack the shim names (a `Page21`/`AddLo12` against a `__bss` symbol), and
/// a runtime call.
const CROSS_PROGRAM: &str = r#"
from "native" import { NativeHost };
from "core/io" import * as io;
fn sumTo(n: Int, acc: Int): Int { if (n <= 0) { acc } else { sumTo(n - 1, acc + n) } }
export fn main(host: NativeHost): Result<(), Str> {
  let _ = io.println(host.stdout, "sum=${sumTo(1000, 0)}").ignore();
  .Ok(())
}
"#;

/// **`linux-arm64` objects link, and every relocation in them resolves.**
///
/// The link is a real `ld.lld` static link, not a `-r` merge: a merge would
/// accept a relocation that no symbol satisfies, and the whole question here is
/// whether the emitter named things the linker can find. The runtime is a
/// generated stub rather than `libburi_rt.a`, because there is no Linux
/// `libburi_rt.a` on this host — `cli/build.rs` builds the archive for the host
/// triple and one triple only. That is the honest boundary of this test: it
/// proves the *shape* of every reference and nothing about what the referent
/// does.
#[test]
fn linux_arm64_objects_link_and_every_relocation_resolves() {
    objects_link_and_every_relocation_resolves(
        Arch::Arm64,
        "AArch64",
        "aarch64-unknown-linux-musl",
        "aarch64linux",
    );
}

/// **`linux-x86_64` objects link, and every relocation in them resolves.**
///
/// The twin of the test above, on the target whose whole emission — `main`,
/// the patcher, and the two relocation kinds — is a different instruction set.
/// Everything it checks is checked for the same reason, and the disassembly
/// proves more here than it does there: a `rel32` or a rip-relative `disp32`
/// written at the wrong offset lands inside a *variable-length* instruction, so
/// the listing does not merely decode wrongly, it desynchronises.
#[test]
fn linux_x86_64_objects_link_and_every_relocation_resolves() {
    objects_link_and_every_relocation_resolves(
        Arch::X86_64,
        "X86-64",
        "x86_64-unknown-linux-musl",
        "elf_x86_64",
    );
}

/// Two units that both drop a `[[Str]]`, so both need the same drop glue.
const SHARED_GLUE_PROGRAM: &str = r#"
from "native" import { NativeHost };
from "core/io" import * as io;
fn words(host: NativeHost, n: Int): [[Str]] {
  [["a", "b"], ["c"]].map(host.alloc, fn(row) => row.push(host.alloc, "x".repeat(host.alloc, n)))
}
export fn main(host: NativeHost): Result<(), Str> {
  let rows = words(host, 3);
  let _ = io.println(host.stdout, "rows=${rows.length()}").ignore();
  .Ok(())
}
"#;

/// **Drop glue is one COMDAT group per function, and the link keeps one copy.**
///
/// Every unit that needs a type's glue emits it under one name, each copy in a
/// section of its own in a group of that name. The linker keeps the first group
/// and discards the rest, so the image defines each glue function once.
#[test]
fn shared_glue_is_kept_once_per_program_on_elf() {
    cross_tools();
    let units = cross_units(SHARED_GLUE_PROGRAM, Arch::X86_64);
    let dir = workspace("cross-shared-glue");
    let objects = write_objects(&dir, &units);

    let mut grouped: Vec<String> = Vec::new();
    for o in &objects {
        let groups = tool("llvm-readelf", &["-g", &o.display().to_string()]);
        grouped.extend(
            groups
                .lines()
                .filter(|l| l.contains("COMDAT group"))
                .filter_map(|l| l.split('[').nth(2)?.split(']').next().map(String::from)),
        );
    }
    let mut repeated = grouped.clone();
    repeated.sort();
    repeated.dedup();
    assert!(
        repeated.len() < grouped.len(),
        "no glue function was emitted by two units, so this program tests nothing: {grouped:?}"
    );

    let exe = dir.join("app");
    link_with_stub(
        &dir,
        &objects,
        &exe,
        "x86_64-unknown-linux-musl",
        "elf_x86_64",
    );
    let listed = tool("llvm-nm", &["--defined-only", &exe.display().to_string()]);
    for name in &repeated {
        let copies = listed
            .lines()
            .filter(|l| l.split_whitespace().last() == Some(name))
            .count();
        assert_eq!(
            copies, 1,
            "{name} is defined {copies} times in the linked image"
        );
    }
}

fn objects_link_and_every_relocation_resolves(
    arch: Arch,
    machine: &str,
    triple: &str,
    emulation: &str,
) {
    cross_tools();
    let units = cross_units(CROSS_PROGRAM, arch);
    assert!(!units.is_empty(), "no codegen units were emitted");
    let dir = workspace(&format!(
        "cross-{}",
        triple.split('-').next().unwrap_or(triple)
    ));
    let objects = write_objects(&dir, &units);

    // Every object is an ELF for the right machine, with the sections a unit
    // has. `llvm-readelf` rather than this crate's own reader, deliberately:
    // a reader written beside a writer agrees with it by construction.
    for o in &objects {
        let h = tool("llvm-readelf", &["-h", &o.display().to_string()]);
        assert!(
            h.contains(machine),
            "{}: not a {machine} ELF:\n{h}",
            o.display()
        );
        assert!(
            h.contains("REL (Relocatable file)"),
            "{}: not relocatable",
            o.display()
        );
    }

    let exe = dir.join("app");
    link_with_stub(&dir, &objects, &exe, triple, emulation);

    // (2) Nothing is left over. A fully static link resolves every relocation;
    // one that survived would mean the linker had deferred a reference it could
    // not compute, which for a program that loads nothing is a reference to
    // something that will never exist.
    let rel = tool("llvm-readelf", &["-r", &exe.display().to_string()]);
    assert!(
        rel.trim().is_empty() || rel.contains("There are no relocations"),
        "the linked image still has relocations:\n{rel}"
    );

    // (3) The resolved code is still this machine's. `llvm-objdump` prints
    // `<unknown>` for what it cannot decode, and a relocation applied to the
    // wrong offset — the failure a container port makes — turns the instruction
    // it landed in into exactly that.
    let dis = tool("llvm-objdump", &["-d", &exe.display().to_string()]);
    assert!(
        !dis.contains("<unknown>"),
        "the linked image does not disassemble cleanly"
    );
    assert!(
        dis.contains("<main>"),
        "the linked image has no main:\n{}",
        &dis[..dis.len().min(400)]
    );

    // (4) The thread door nothing references is *still there*, and small. This
    // is the ELF half of
    // `the_thread_door_is_emitted_and_is_stripped_as_far_as_the_container_allows`,
    // made here because `--gc-sections` is on the command line above and this
    // test runs on the Mach-O host too: the section granularity ELF collects at
    // is a fact about the container, and a suite that could only observe it on
    // a Linux runner is how the assertion came to be written from `ld64`'s
    // behaviour in the first place.
    let door = buri::compiler::backend::task_thread::MAIN_ENTRY;
    let listed = tool("llvm-nm", &["--defined-only", &exe.display().to_string()]);
    let span = symbol_span(&listed, door).unwrap_or_else(|| {
        panic!("{triple}: --gc-sections collected {door}, which one .text per unit cannot do")
    });
    eprintln!("{triple}: the unreferenced door survives --gc-sections, {span} bytes of it");
    assert!(
        span <= DOOR_SPAN_CEILING,
        "{triple}: the thread door spans {span} bytes, over the {DOOR_SPAN_CEILING} a shim is \
         allowed"
    );
}

/// **Two emissions of one program are the same bytes, for every target.**
///
/// `--check-reproducible` compares linked artifacts byte for byte, and it can
/// only do that if the objects underneath are stable. `elf.rs` builds two
/// string tables and sorts a symbol table, which are exactly the places a
/// `HashMap` iteration would leak in.
#[test]
fn a_cross_emission_is_reproducible() {
    for arch in [Arch::Arm64, Arch::X86_64] {
        let (a, b) = (
            cross_units(CROSS_PROGRAM, arch),
            cross_units(CROSS_PROGRAM, arch),
        );
        assert_eq!(a.len(), b.len());
        for (x, y) in a.iter().zip(&b) {
            assert_eq!(x.name, y.name);
            assert_eq!(
                x.bytes, y.bytes,
                "{} is not reproducible for {arch:?}",
                x.name
            );
        }
    }
}

/// **The thread door is emitted for every `StencilTarget`, and names the two
/// runtime entries on each.**
///
/// A cross-emission test rather than a run, for this section's reason: this
/// host is macOS/arm64 and the two Linux artifacts cannot be executed here.
/// What *is* checkable is the part a container port gets wrong — that the door
/// exists at all on the target whose whole emission is a different instruction
/// set, and that it reaches the runtime by name rather than by an address only
/// the host's linker could resolve.
///
/// The three references are the three the door has, in the order it makes
/// them: acquire, the root, release. The pair of relocation tests above then
/// answer whether a real linker can satisfy them.
#[test]
fn the_thread_door_is_emitted_for_every_target() {
    let source = "from \"native\" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> { .Ok(()) }";
    let (program, tables) = lowered(source);
    let mut seen = 0;
    for (stencil_target, target) in [
        (
            stencil_abi::StencilTarget::MacosArm64,
            Target {
                platform: Platform::Macos,
                arch: Some(Arch::Arm64),
            },
        ),
        (
            stencil_abi::StencilTarget::LinuxArm64,
            Target {
                platform: Platform::Linux,
                arch: Some(Arch::Arm64),
            },
        ),
        (
            stencil_abi::StencilTarget::LinuxX86_64,
            Target {
                platform: Platform::Linux,
                arch: Some(Arch::X86_64),
            },
        ),
    ] {
        if !buri::compiler::backend::stencil::available_for(stencil_target) {
            // Only a macOS host builds the macOS library (`cli/build.rs`).
            if target.platform == Platform::Macos && !cfg!(target_os = "macos") {
                continue;
            }
            crate::ci::missing(
                "stencil",
                &format!("this toolchain has no {} stencils", stencil_target.slug()),
            );
        }
        let opts = Options {
            profile: Profile::Debug,
            target,
        };
        let units = Stencil::default()
            .emit(&program, &tables, &opts)
            .unwrap_or_else(|d| panic!("{} refused: {:?}", stencil_target.slug(), messages(&d)));
        let bytes = units.first().map(|u| u.bytes.clone()).unwrap_or_default();
        let names = |needle: &str| {
            let n = needle.as_bytes();
            bytes.windows(n.len()).any(|w| w == n)
        };
        use buri::compiler::backend::task_thread;
        assert!(
            names(task_thread::MAIN_ENTRY),
            "{}: no door",
            stencil_target.slug()
        );
        assert!(
            names(task_thread::STACK_ACQUIRE),
            "{}: the door takes no stack",
            stencil_target.slug()
        );
        assert!(
            names(task_thread::STACK_RELEASE),
            "{}: the door keeps its stack",
            stencil_target.slug()
        );
        seen += 1;
    }
    assert!(
        seen > 0,
        "no target's stencils were available: nothing was checked"
    );
    eprintln!("the thread door was checked on {seen} of the three targets");
}

/// **A target this toolchain cannot emit for says which one and why.**
///
/// One combination is left, and it is a combination rather than a gap in this
/// backend: **macOS on x86-64**, which no stencil library is built for because
/// nothing this repository runs on or ships to is that. The sentence has to
/// name it rather than failing later in a link.
///
/// The other refusal this test used to make — `linux-x86_64` having stencils
/// and no `main` — is gone, because `asm.rs` now writes one.
#[test]
fn an_unsupported_cross_target_is_refused_with_a_reason() {
    let (program, tables) = lowered(
        "from \"native\" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> { .Ok(()) }",
    );
    // x86-64 Linux is emitted for, not refused: everything it needs exists.
    if buri::compiler::backend::stencil::available_for(stencil_abi::StencilTarget::LinuxX86_64) {
        let opts = Options {
            profile: Profile::Debug,
            target: Target {
                platform: Platform::Linux,
                arch: Some(Arch::X86_64),
            },
        };
        let out = Stencil::default().emit(&program, &tables, &opts);
        assert!(
            out.is_ok(),
            "linux-x86_64 was refused: {:?}",
            out.err().map(|d| messages(&d)).unwrap_or_default()
        );
    }
    // And macOS x86-64 is a combination no library is built for at all.
    let mac = Options {
        profile: Profile::Debug,
        target: Target {
            platform: Platform::Macos,
            arch: Some(Arch::X86_64),
        },
    };
    let msgs = Stencil::default()
        .emit(&program, &tables, &mac)
        .err()
        .map(|d| messages(&d))
        .unwrap_or_default();
    assert!(
        msgs.iter().any(|m| m.contains("macos-x86_64")),
        "macos-x86_64 was not refused by name: {msgs:?}"
    );
}

/// Writes a unit list into a directory and answers the paths, in order.
fn write_objects(dir: &Path, units: &[buri::compiler::backend::Emitted]) -> Vec<PathBuf> {
    units
        .iter()
        .map(|u| {
            let p = dir.join(&u.name);
            std::fs::write(&p, &u.bytes).unwrap();
            p
        })
        .collect()
}

/// Runs a tool that must succeed, and answers its standard output.
fn tool(name: &str, args: &[&str]) -> String {
    let out = Command::new(name).args(args).capped_output().unwrap();
    assert!(
        out.status.success(),
        "{name} {args:?} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Links a set of cross objects with a **generated stub** standing in for
/// `libburi_rt.a`.
///
/// The stub is derived from the objects themselves: every symbol they leave
/// undefined gets an empty definition. That is what makes this a test of the
/// emitter's *references* rather than of a hand-maintained list — a new runtime
/// entry added to `runtime.rs` cannot make this test stale, and a reference the
/// emitter invents cannot be silently satisfied by something that was already
/// in the list.
fn link_with_stub(dir: &Path, objects: &[PathBuf], out: &Path, triple: &str, emulation: &str) {
    let mut undefined: Vec<String> = Vec::new();
    for o in objects {
        for line in tool("llvm-nm", &["--undefined-only", &o.display().to_string()]).lines() {
            if let Some(name) = line.split_whitespace().last() {
                if !undefined.contains(&name.to_string()) {
                    undefined.push(name.to_string());
                }
            }
        }
    }
    // A call from one unit into another is undefined in the caller only.
    let mut defined: Vec<String> = Vec::new();
    for o in objects {
        for line in tool("llvm-nm", &["--defined-only", &o.display().to_string()]).lines() {
            defined.extend(line.split_whitespace().last().map(String::from));
        }
    }
    undefined.retain(|name| !defined.contains(name));
    undefined.sort();
    assert!(
        !undefined.is_empty(),
        "a program with no external references is not this one"
    );
    let mut c = String::from("// generated: the shape of every symbol these objects need\n");
    for name in &undefined {
        // Everything a stencil unit imports is a function: the runtime archive's
        // entries and `memcpy`. A data symbol would need a size this stub
        // cannot know, and its appearance here should be noticed.
        c.push_str(&format!("void {name}(void) {{}}\n"));
    }
    let stub_c = dir.join("stub.c");
    let stub_o = dir.join("stub.o");
    std::fs::write(&stub_c, &c).unwrap();
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".to_string());
    let res = Command::new(&cc)
        .arg(format!("--target={triple}"))
        .args([
            "-c",
            "-O0",
            "-ffreestanding",
            "-fno-asynchronous-unwind-tables",
        ])
        .arg(&stub_c)
        .arg("-o")
        .arg(&stub_o)
        .capped_output()
        .unwrap();
    assert!(
        res.status.success(),
        "the stub did not cross-compile:\n{}",
        String::from_utf8_lossy(&res.stderr)
    );

    let mut ld = Command::new("ld.lld");
    ld.args([
        "-m",
        emulation,
        "-static",
        "--entry=main",
        "--gc-sections",
        "-o",
    ]);
    ld.arg(out);
    for o in objects {
        ld.arg(o);
    }
    ld.arg(&stub_o);
    let res = ld.capped_output().unwrap();
    assert!(
        res.status.success(),
        "ld.lld refused the cross objects:\n{}",
        String::from_utf8_lossy(&res.stderr)
    );
}

/// **Emission throughput, cross-triple.**
///
/// The one measurement a machine that cannot *run* a Linux artifact can still
/// make honestly, and the one the benchmark's `lower+linux-*` rows already
/// make: what it costs to turn a lowered program into object bytes for a
/// target that is not this one. Nothing is linked and nothing is run.
///
/// **What is asserted is a pair of sizes, counted in instructions.** One
/// program, emitted beside a program a quarter its size that is emitted four
/// times, so both halves turn the same number of lines into bytes. Emission
/// linear in the program scores 1; emission that has gone quadratic — a
/// rescan per function, a linear lookup, a cache that stopped hitting — costs
/// more per line on the big half, and [`EMIT_BOUND`] sits between the two.
///
/// The count is [`buri::profile::counted`]'s: this thread and every worker
/// [`buri::parallel::map_with`] spreads emission over, the fewest of three
/// emissions. It used to be a wall clock, read in pairs with a median taken,
/// and a busy machine still moved it. CI's virtual machines count nothing, so
/// there this only checks that each target emits; the cachegrind gate's
/// `build/programs` workload counts the same emitter for its own host.
#[test]
fn cross_emission_throughput() {
    if !buri::compiler::backend::stencil::available_for(stencil_abi::StencilTarget::LinuxArm64) {
        crate::ci::missing("stencil", "this toolchain has no linux-arm64 stencils");
    }
    let small = straight_line_program(EMIT_LARGE_FUNCTIONS / EMIT_SIZE_RATIO);
    let large = straight_line_program(EMIT_LARGE_FUNCTIONS);
    // Each half emits these many lines, which is what makes the ratio of
    // their counts a ratio of costs per line.
    let small_lines = (small.lines().count() * EMIT_SIZE_RATIO) as f64;
    let large_lines = large.lines().count() as f64;
    let small = lowered(&small);
    let large = lowered(&large);

    println!("target          score   instructions a line   units");
    for (name, target) in [
        (
            "macos-arm64",
            Target {
                platform: Platform::Macos,
                arch: Some(Arch::Arm64),
            },
        ),
        (
            "linux-arm64",
            Target {
                platform: Platform::Linux,
                arch: Some(Arch::Arm64),
            },
        ),
    ] {
        let opts = Options {
            profile: Profile::Debug,
            target,
        };
        // One uncounted emission of each size, so neither the stencil
        // library's decode nor a first touch of a fresh allocation is counted.
        let units = match (
            Stencil::default().emit(&large.0, &large.1, &opts),
            Stencil::default().emit(&small.0, &small.1, &opts),
        ) {
            (Ok(units), Ok(_)) => units.len(),
            // Only a macOS host builds the macOS library (`cli/build.rs`).
            (Err(_), _) | (_, Err(_))
                if target.platform == Platform::Macos && !cfg!(target_os = "macos") =>
            {
                continue;
            }
            (Err(d), _) | (_, Err(d)) => {
                panic!("{name}: stencil refused: {:?}", messages(&d));
            }
        };
        let cost = |(program, tables): &(monomorphize::Program, _), reps| {
            (0..3)
                .map(|_| {
                    buri::profile::counted(|| {
                        for _ in 0..reps {
                            let emitted = Stencil::default().emit(program, tables, &opts);
                            assert!(
                                emitted.is_ok(),
                                "{name}: an emission that worked a moment ago refused"
                            );
                        }
                    })
                    .1
                })
                .min()
                .unwrap_or(0)
        };
        let (small_cost, large_cost) = (cost(&small, EMIT_SIZE_RATIO), cost(&large, 1));
        if small_cost == 0 {
            println!("{name:<15}     -                     -   {units}");
            continue;
        }
        let score = (large_cost as f64 / large_lines) / (small_cost as f64 / small_lines);
        println!(
            "{name:<15} {score:>5.2}   {:>19.0}   {units}",
            large_cost as f64 / large_lines
        );
        assert!(
            score < EMIT_BOUND,
            "{name}: emitting {large_lines} lines in one program costs {score:.2} times as many \
             instructions a line as emitting them {EMIT_SIZE_RATIO} programs at a time; \
             copy-and-patch emission is no longer linear in the size of what it is given"
        );
    }
}

/// The big half of a pair, in functions.
const EMIT_LARGE_FUNCTIONS: usize = 600;

/// How much bigger that half is than the other, and how many times the small
/// one is emitted to make up the difference.
///
/// Four, because that is what a quadratic emitter's score becomes — far enough
/// from the 1 a linear one scores to put a bound between them.
const EMIT_SIZE_RATIO: usize = 4;

/// What a pair may score: between what linear emission scores and what
/// quadratic emission does.
///
/// Counted, emission today scores **0.76 and 0.80**: the small half pays a
/// fixed cost per emission four times. Against an emitter made deliberately
/// quadratic — a scan of a part's members once per member, two and a half
/// times the emission's own work at the large size — it scores **1.37**.
const EMIT_BOUND: f64 = 1.15;

/// A program of `functions` two-line functions, each called once from `main`,
/// so that its cost to emit is a straight function of the number.
fn straight_line_program(functions: usize) -> String {
    let mut src =
        String::from("from \"core/io\" import * as io;\nfrom \"native\" import { NativeHost };\n");
    for i in 0..functions {
        src.push_str(&format!(
            "fn f{i}(n: Int, m: Int): Int {{ let a = n * {i} + m; \
             if (a > 100) {{ a - m }} else {{ a + n }} }}\n"
        ));
    }
    src.push_str("export fn main(host: NativeHost): Result<(), Str> {\n  let t0 = 0;\n");
    for i in 0..functions {
        src.push_str(&format!("  let t{} = t{i} + f{i}(t{i}, {i});\n", i + 1));
    }
    src.push_str(&format!(
        "  let _ = io.println(host.stdout, \"${{t{functions}}}\").ignore();\n  .Ok(())\n}}\n"
    ));
    src
}

/// **Interpolation in a loop leaks nothing**, at two scales.
///
/// `str.format` joins into a fresh block per iteration, and the temporaries it
/// built have to come back. Twenty iterations and two hundred have to leave the
/// *same* number of blocks live — otherwise the join leaks per iteration — and
/// that number has to be zero.
///
/// Two scales rather than one, because a constant leak and a per-iteration leak
/// look identical at one. The suite for the backend this one replaced held the
/// same shape; it is here because CI's leak-parity step is the one place
/// `buri_rt_heap_stats` is read on a Linux runner.
#[test]
fn interpolating_in_a_loop_leaks_nothing() {
    if !supported() {
        return;
    }
    let source = |n: u32| {
        format!(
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
  let _ = io.println(host.stdout, "total ${{go(host, {n}, 0)}}").ignore();
  .Ok(())
}}
"#
        )
    };
    let few = run_with("template-leak-few", &source(20), Some(ALLOC_PROBE));
    let many = run_with("template-leak-many", &source(200), Some(ALLOC_PROBE));
    assert!(
        few.stdout.ends_with("total 320\n"),
        "stdout was: {:?}",
        few.stdout
    );
    assert!(
        many.stdout.ends_with("total 3200\n"),
        "stdout was: {:?}",
        many.stdout
    );
    let (_, live_few) = probed(&few.stderr);
    let (_, live_many) = probed(&many.stderr);
    assert_eq!(
        live_few, live_many,
        "twenty interpolations left {live_few} blocks live and two hundred left \
         {live_many}: the join leaks per iteration"
    );
    assert_eq!(
        live_many, 0,
        "the heap did not come back balanced: {}",
        many.stderr
    );
}

/// The same question for a hole whose type's `Show` is derived (SPEC 3.6).
///
/// It is a different path and it is the one that allocates most: the hole is a
/// `structuralShow` call, so the `Str` it renders is a fresh block per
/// iteration on top of the join's own temporaries, and there is a second block
/// under it for the `Str` field. A primitive hole leaks none of that, which is
/// why the row above would not have caught it.
#[test]
fn interpolating_a_derived_value_in_a_loop_leaks_nothing() {
    if !supported() {
        return;
    }
    let source = |n: u32| {
        format!(
            r#"
from "native" import {{ NativeHost }};
from "core/io" import * as io;
from "core/str" import * as str;

derive Equal, Show for Tag;
struct Tag {{
  id: Int,
  name: Str,
}}

fn go(host: NativeHost, n: Int, acc: Int): Int {{
  if (n <= 0) {{ acc }} else {{
    let t = Tag {{ id: n, name: "ab".repeat(host.alloc, 3) }};
    let s = str.format(host.alloc, "[${{t}}]");
    go(host, n - 1, acc + s.length())
  }}
}}

export fn main(host: NativeHost): Result<(), Str> {{
  let _ = io.println(host.stdout, "total ${{go(host, {n}, 0)}}").ignore();
  .Ok(())
}}
"#
        )
    };
    let few = run_with("derived-hole-leak-few", &source(20), Some(ALLOC_PROBE));
    let many = run_with("derived-hole-leak-many", &source(200), Some(ALLOC_PROBE));
    let (_, live_few) = probed(&few.stderr);
    let (_, live_many) = probed(&many.stderr);
    assert_eq!(
        live_few, live_many,
        "twenty derived-hole interpolations left {live_few} blocks live and two hundred \
         left {live_many}: rendering the hole leaks per iteration"
    );
    assert_eq!(
        live_many, 0,
        "the heap did not come back balanced: {}",
        many.stderr
    );
}

/// **A Buri server answers a real request, on a real socket.**
///
/// The whole of `core/net/server` and `effect Listen` end to end: `bind` opens
/// a port the operating system chose, `run`'s accept loop hands one request to
/// a handler written in Buri, `http.text` builds the answer, the acceptor
/// writes it, and `serve` returns `.Ok(())` because the request limit is spent
/// — so `main` falls off its end rather than being killed.
///
/// It is the one test in this file that is not about codegen, and it is here
/// because this is where a linked native binary can be produced and then *run
/// concurrently with something else*. What it pins that no unit test can is the
/// C ABI in both directions at once: the runtime writing a `Request` at a
/// layout `middle/layout.rs` decided, and reading a `Response` back out of one.
/// `cli/runtime/net.rs`'s `the_transcribed_shapes_match_the_value_model` states
/// those numbers on the runtime's side; this is the side that would fault if
/// they were wrong.
///
/// Every wait is bounded and the client is joined —
/// `shared::request_when_ready` is where that is argued.
#[test]
fn a_server_answers_a_request_on_a_socket() {
    if !supported() {
        return;
    }
    let binary = build_with("server", &crate::shared::one_shot_server(), None);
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
    // The query is not the path, which is `Request.path()`'s own claim read
    // through a socket rather than through a unit test.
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
#[test]
fn a_signalled_server_answers_the_request_in_flight_and_stops() {
    if !supported() {
        return;
    }
    let source = crate::shared::draining_server(1_500);
    let binary = build_with("server-drain", &source, None);
    let (out, reply) = crate::shared::signalled(&binary, crate::shared::SIGTERM);
    crate::shared::drained_gracefully(&out, &reply);
}

/// **`SIGINT` is the same door as `SIGTERM`**, which is worth its own row
/// because the two are installed by one loop and a loop that installed one of
/// them twice would look exactly like this test not existing.
///
/// It runs on this backend alone rather than on both: what differs between the
/// two signals is a number, and a number does not have a per-backend layout.
/// The row above is the one that is written twice, because a `Server` crossing
/// the C ABI does.
#[test]
fn an_interrupted_server_drains_the_same_way() {
    if !supported() {
        return;
    }
    let source = crate::shared::draining_server(1_500);
    let binary = build_with("server-interrupt", &source, None);
    let (out, reply) = crate::shared::signalled(&binary, crate::shared::SIGINT);
    crate::shared::drained_gracefully(&out, &reply);
}

/// **A `Server`'s `tls` field reaches the acceptor, at this backend's layout.**
///
/// The one thing F4 added to the C ABI is a *payload-carrying enum in a list*:
/// `listenBind`'s plan is a `[Serve]`, and `Serve` is `Speak(Protocol)`,
/// `Certificate(Str)` and `PrivateKey(Str)`. `cli/runtime/net.rs` states the
/// size and both offsets on the runtime's side; this is the side that would
/// hand it the wrong bytes if this backend laid the enum out differently, and
/// the failure would be silent rather than loud — a certificate read from a
/// pointer taken out of a tag.
///
/// So all three claims are about what came *back*. A refusal naming the path is
/// a `Str` payload that survived; a refusal about ALPN is a `.Speak` that did;
/// and a port above zero is both files read and `rustls` having accepted the
/// pair. `shared::tls_server` is where each is argued.
///
/// The handshake itself is not here and cannot be: a TLS client needs `rustls`,
/// and the only one in this repository is inside the runtime archive, so ALPN
/// and HTTP/2's multiplexing are asserted in `cli/runtime/net.rs`'s own cases.
#[test]
fn a_secured_server_opens_its_port_and_says_why_when_it_cannot() {
    if !supported() {
        return;
    }
    let (certificate, key, absent) = crate::shared::tls_identity("stencil");
    let source = crate::shared::tls_server(&certificate, &key, &absent);
    let binary = build_with("server-tls", &source, None);
    let out = crate::shared::ran(&binary);
    assert_eq!(
        out.status, 0,
        "stdout:\n{}\nstderr:\n{}",
        out.stdout, out.stderr
    );
    crate::shared::tls_bind_answers(&out.stdout, &absent);
}

/// **Eight requests at once, answered one at a time — and all eight answered.**
///
/// The frame-threaded backend's half of F3. `run` fans its accept loop out with
/// `Tasks.parallel`, eight clients connect at once, the backlog holds them, and
/// every one of them gets its own answer back: `each_answered_its_own` is the
/// same assertion the LLVM row makes. No clock is asserted; the sleep is zero.
#[test]
fn eight_requests_at_once_are_each_answered_on_their_own_connection() {
    if !supported() {
        return;
    }
    const REQUESTS: usize = 8;
    let source = crate::shared::concurrent_server(REQUESTS, None);
    let binary = build_with("server-concurrent", &source, None);
    let (out, replies) = crate::shared::served_many(&binary, REQUESTS);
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

/// **A broadcast actor reaches a socket it didn't publish on**: two sockets
/// open at once, on two workers running side by side (buri-lang/buri#280).
/// `llvm.rs` has the same row.
#[test]
fn a_broadcast_actor_reaches_a_socket_it_did_not_publish_on() {
    if !supported() {
        return;
    }
    let binary = build_with(
        "socket-broadcast",
        &crate::shared::broadcasting_socket_server(2),
        None,
    );
    crate::shared::broadcast_reaches_the_other_socket(&binary);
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
    if !supported() {
        return;
    }
    let source = crate::shared::counting_socket_server();
    let binary = build_with("socket-counter", &source, None);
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

// -----------------------------------------------------------------------
// Large shapes: what the middle end hands both native backends grows
// linearly in the shape's size
// -----------------------------------------------------------------------

/// Blocks plus instructions in the lowered IR of every function whose symbol
/// `pick` accepts. Both native backends emit from this IR, so a bound here
/// holds for both.
fn lowered_size(source: &str, pick: impl Fn(&str) -> bool) -> usize {
    let (program, tables) = lowered(source);
    let ir = buri::compiler::middle::lower::run(&program, &tables);
    ir.funcs
        .iter()
        .filter(|f| pick(&f.symbol))
        .filter_map(|f| f.code())
        .map(|code| {
            code.blocks()
                .iter()
                .map(|b| 1 + b.insts.len())
                .sum::<usize>()
        })
        .sum()
}

/// Asserts that `size(2n)` is at most 2.3 times `size(n)`: linear growth with
/// a fixed part, and nothing quadratic.
fn grows_linearly(what: &str, size: impl Fn(usize) -> usize, n: usize) {
    let (small, large) = (size(n), size(2 * n));
    assert!(small > 0, "{what}: nothing was measured at {n}");
    assert!(
        large * 10 <= small * 23,
        "{what}: {small} at {n} and {large} at {}, {:.2} times as much for twice the size",
        2 * n,
        large as f64 / small as f64
    );
}

/// **A list of a type twice as deep in a chain of types builds to a binary
/// not much larger.** Each type in the chain holds the one before and an
/// optional one before that, so a value's size doubles every type or two.
/// Testing an element for zero was a load and a branch per word, and so was
/// storing an element of a list literal, so the code doubled with the value:
/// 24 types were megabytes. The binary is the one `buri build` writes, since
/// a test host's image is the same size whatever it holds.
#[test]
fn a_list_of_a_type_twice_as_deep_builds_to_a_binary_not_much_larger() {
    if !supported() {
        return;
    }
    grows_linearly(
        "the binary of a list of a deeply nested type",
        |n| {
            let (source, _) = crate::e2e::shapes::nested_lists(n);
            let (_dir, binary) =
                shared::buri_built("nested-lists-size", &n.to_string(), &source, &[]);
            std::fs::metadata(binary).unwrap().len() as usize
        },
        12,
    );
}

/// An enum of `n` variants whose payloads cycle through a number, a string,
/// both, a record holding an option, and nothing, with every derive.
fn many_variants(n: usize) -> String {
    let mut variants = String::new();
    for i in 0..n {
        variants.push_str(&match i % 5 {
            0 => format!("    V{i}(Int),\n"),
            1 => format!("    V{i}(Str),\n"),
            2 => format!("    V{i}(Int, Str),\n"),
            3 => format!("    V{i} {{ a: Int, b: Option<Str> }},\n"),
            _ => format!("    V{i},\n"),
        });
    }
    format!(
        r#"
from "platform/effect" import {{ Allocator, Stdout }};
from "native" import {{ NativeHost }};
from "core/io" import * as io;

enum E {{
{variants}}}

derive Equal, Hash, Show, Ordered for E;

export fn main(host: NativeHost): Result<(), Str> {{
    let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};
    let a: E = .V0(1);
    let b: E = .V1("b");
    let _ = io.println(ctx, "${{a == b}} ${{a < b}} ${{a.hash() == b.hash()}} ${{a}}").ignore();
    .Ok(())
}}
"#
    )
}

/// **The derived functions of an enum are linear in its variants.** A derived
/// `compare` matched the right-hand value against every variant inside each
/// arm for the left-hand one, so an enum of `n` variants compiled `n²` arms:
/// 300 variants were 90,000 arms, a stencil function too large to branch
/// across and minutes of `--release`.
#[test]
fn a_many_variant_enums_derived_functions_are_linear_in_its_variants() {
    if !supported() {
        return;
    }
    grows_linearly(
        "the derived functions of an enum",
        |n| lowered_size(&many_variants(n), |s| s.contains("derive$")),
        64,
    );
}

/// [`many_variants`]' enum with no derives, matched in full by one function
/// whose arms each read the payload, so each arm releases a counted value.
fn many_arms(n: usize) -> String {
    let mut variants = String::new();
    let mut arms = String::new();
    for i in 0..n {
        let (variant, arm) = match i % 4 {
            0 => (format!("V{i}(Int)"), format!(".V{i}(x) => x + {i}")),
            1 => (format!("V{i}(Str)"), format!(".V{i}(t) => t.length() + {i}")),
            2 => (format!("V{i}(Int, Str)"), format!(".V{i}(x, t) => x + t.length()")),
            _ => (
                format!("V{i} {{ a: Int, b: Option<Str> }}"),
                format!(".V{i} {{ a, b: .Some(t) }} => a + t.length(),\n        .V{i} {{ a, b: .None }} => a"),
            ),
        };
        variants.push_str(&format!("    {variant},\n"));
        arms.push_str(&format!("        {arm},\n"));
    }
    format!(
        r#"
from "platform/effect" import {{ Allocator, Stdout }};
from "native" import {{ NativeHost }};
from "core/io" import * as io;
from "core/list" import * as list;

enum E {{
{variants}}}

fn code(e: E): Int {{
    match (e) {{
{arms}    }}
}}

export fn main(host: NativeHost): Result<(), Str> {{
    let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};
    let es: [E] = list.range(ctx, 0, 3).map(ctx, fn(i) => .V1("s"));
    let _ = io.println(ctx, "${{es.fold(fn(acc, e) => acc + code(e), 0)}}").ignore();
    .Ok(())
}}
"#
    )
}

/// The bytes the backend emits for the program's own unit.
fn main_unit_bytes(source: &str) -> usize {
    emitted("large-shape", source)
        .into_iter()
        .filter(|(name, _)| name.starts_with("main"))
        .map(|(_, bytes)| bytes.len())
        .sum()
}

/// **A match over an enum of many counted variants is code linear in its
/// arms.** Every arm releases the value it matched, and a release was the
/// enum's whole walk written out in place, a test per variant, so `n` arms
/// were `n²` tests. At a hundred variants one function passed the ±1 MB a
/// conditional branch reaches, and the build panicked.
#[test]
fn a_match_over_many_counted_variants_is_linear_in_its_arms() {
    if !supported() {
        return;
    }
    grows_linearly(
        "a match over an enum's variants",
        |n| main_unit_bytes(&many_arms(n)),
        64,
    );
}

/// A struct of `n` `Str` fields and an optional one, shared into a list,
/// copied out and dropped, so its retain, release and copy glue and the
/// list's element glue all run. The optional field is tested before it is
/// counted, so the retain and the release walk the struct in a frame, as
/// a struct of only `Str`s no longer needs.
fn shared_wide_struct(n: usize) -> String {
    let fields: String = (0..n).map(|i| format!("    f{i}: Str,\n")).collect();
    let fields = format!("{fields}    maybe: Option<Str>,\n");
    let inits: Vec<String> = (0..n)
        .map(|i| format!("f{i}: s"))
        .chain([String::from("maybe: .Some(s)")])
        .collect();
    format!(
        r#"
from "core/alloc" import * as alloc;
from "core/io" import * as io;
from "native" import {{ NativeHost }};
from "platform/effect" import {{ Allocator, Stdout }};

struct Wide {{
{fields}}}

fn make(s: Str): Wide {{ Wide {{ {inits} }} }}

export fn main(host: NativeHost): Result<(), Str> {{
    let ctx = context {{ Allocator: host.alloc, Stdout: host.stdout }};
    let v = make("x".repeat(ctx, 3));
    let xs = [v, v];
    let kept = alloc.copyOut(v);
    let _ = io.println(ctx, "${{xs.length()}} ${{kept.f{last}.length()}}").ignore();
    .Ok(())
}}
"#,
        inits = inits.join(", "),
        last = n - 1,
    )
}

/// Every glue stub's machine frame in `bytes`.
///
/// A stub is the fixed sequence `glue.rs::glue_stub` writes in front of every
/// glue body: on arm64 `str x30, [sp, #-16]!`, `sub sp, sp, #frame`,
/// `str x0, [sp]`, `mov x0, sp`; on x86-64 `push rbp`, `sub rsp, frame`, and a
/// `call` nine bytes ahead.
fn glue_frames(bytes: &[u8]) -> Vec<u32> {
    let word = |at: usize| {
        bytes
            .get(at..at + 4)
            .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
    };
    let mut frames = Vec::new();
    for at in 0..bytes.len() {
        if cfg!(target_arch = "aarch64") {
            let (Some(a), Some(b), Some(c), Some(d)) =
                (word(at), word(at + 4), word(at + 8), word(at + 12))
            else {
                break;
            };
            if a == 0xf81f_0ffe
                && b & 0xffc0_03ff == 0xd100_03ff
                && c == 0xf900_03e0
                && d == 0x9100_03e0
            {
                frames.push((b >> 10) & 0xfff);
            }
        } else if bytes[at..].starts_with(&[0x55, 0x48, 0x81, 0xec]) {
            let tail = &bytes[(at + 8).min(bytes.len())..bytes.len().min(at + 24)];
            if tail.windows(5).any(|w| w == [0xe8, 9, 0, 0, 0]) {
                frames.extend(word(at + 4));
            }
        }
    }
    frames
}

/// **No glue copies a wide struct into its frame before walking it**
/// (buri-lang/buri#255). A struct of 64 `Str`s is 1536 bytes, and its glue
/// used to `memcpy` all of it into a frame that size before touching 64 words.
#[test]
fn glue_for_a_wide_struct_frames_less_than_the_struct() {
    if !supported() {
        return;
    }
    let width = 64 * 24;
    let frames: Vec<u32> = emitted("wide-struct-glue", &shared_wide_struct(64))
        .iter()
        .flat_map(|(_, bytes)| glue_frames(bytes))
        .collect();
    assert!(
        frames.len() >= 3,
        "found {} glue stubs, so this test checks nothing",
        frames.len()
    );
    let widest = frames.iter().copied().max().unwrap_or(0);
    assert!(
        widest < width,
        "a glue frame of {widest} bytes holds the whole {width}-byte struct: {frames:?}"
    );
}

/// Programs for [`a_loaded_program_runs_as_its_linked_executable`]: a name,
/// the source and the arguments it's started with.
const LOADED_PROGRAMS: [(&str, &str, &[&str]); 3] = [
    (
        "loaded-arguments",
        r#"
from "core/env" import * as env;
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Environment, Stdout };
export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Environment: host.env, Stdout: host.stdout };
  let args = env.arguments(ctx);
  io.println(ctx, "${args.length()} ${args.first().withDefault("none")}").mapErr(fn(_e) => "stdout")
}
"#,
        &["first", "second"],
    ),
    (
        "loaded-refusal",
        r#"
from "native" import { NativeHost };
export fn main(host: NativeHost): Result<(), Str> {
  .Err("refused")
}
"#,
        &[],
    ),
    (
        "loaded-overflow",
        r#"
from "native" import { NativeHost };
from "core/io" import * as io;
fn f(i: Int): Int { if (i <= 0) { 0 } else { 1 + f(i - 1) } }
export fn main(host: NativeHost): Result<(), Str> {
  let _ = io.println(host.stdout, "depth ${f(5000000)}").ignore();
  .Ok(())
}
"#,
        &[],
    ),
];

/// **A program loaded into the test host runs as the executable it would link
/// to**: the same output, exit status and signal, under the heap check, for one
/// that prints its arguments, one that returns an error, and one that overflows
/// its stack. Each is built at the same path both ways, so a message that names
/// the program reads the same.
#[test]
fn a_loaded_program_runs_as_its_linked_executable() {
    use std::os::unix::process::ExitStatusExt as _;
    if !supported() {
        return;
    }
    let run = |binary: &Path, args: &[&str]| {
        let out = shared::heap_checked(Command::new(binary).args(args))
            .capped_output()
            .unwrap();
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        (
            out.status.code(),
            out.status.signal(),
            text(&out.stdout),
            text(&out.stderr),
        )
    };
    for (name, source, args) in LOADED_PROGRAMS {
        let loaded = run(
            &build_linked_by(name, source, None, shared::place_program),
            args,
        );
        let linked = run(
            &build_linked_by(name, source, None, shared::link_program),
            args,
        );
        assert_eq!(loaded, linked, "{name}: loaded, then linked");
    }
}

/// **A debug program and a debug suite start no new executable** where they
/// load into the test host, so macOS checks no file per program. Elsewhere each
/// is a link of its own.
#[test]
fn a_debug_program_and_suite_are_no_new_executables() {
    if !supported() {
        return;
    }
    let before = shared::new_executables();
    let (_, source, args) = LOADED_PROGRAMS[0];
    let program = build_with("unlinked-program", source, None);
    let ran = shared::ran_command(shared::heap_checked(Command::new(&program).args(args)));
    assert_eq!(
        (ran.status, ran.stdout.as_str()),
        (0, "2 first\n"),
        "{}",
        ran.stderr
    );
    let suite = build_tests(
        "unlinked-suite",
        "from \"core/testing/assert\" import * as assert;\ntest \"one\" { assert.equal(1, 1); }\n",
    );
    let out = Command::new(&suite)
        .env("BURI_TEST_FROM", "0")
        .capped_output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let want = if shared::LOADED { 0 } else { 2 };
    assert_eq!(
        shared::new_executables() - before,
        want,
        "executables linked for a program and a suite"
    );
}

/// **Hardware `math.squareRoot` & `math.absoluteFloat`, power-of-2 `Div`/`Rem`,
/// float zero branches, dense switch jump tables, register-aware `F64`/narrow
/// element accesses, and call-free loop intrinsics** all produce exact results
/// under heap checking and link cleanly on both ARM64 and x86-64.
#[test]
fn dev_speed_stencils_and_jump_tables_preserve_semantics() {
    if !supported() {
        return;
    }
    let source = r#"
from "core/io" import * as io;
from "core/list" import * as list;
from "core/math" import * as math;
from "core/str" import * as str;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout };

enum Op {
  A,
  B,
  C,
  D,
  E,
  F,
}

enum SparseOp {
  S0,
  S1,
  S2,
  S3,
  S4,
  S5,
  S6,
  S7,
  S8,
  S9,
  S10,
  S11,
}

fn evalOp(op: Op, x: Int): Int {
  match (op) {
    .A => x + 1,
    .B => x + 2,
    .C => x + 3,
    .D => x + 4,
    .E => x + 5,
    .F => x + 6,
  }
}

fn evalOpDefault(op: Op, x: Int): Int {
  match (op) {
    .A => x + 10,
    .B => x + 20,
    .C => x + 30,
    .D => x + 40,
    .E => x + 50,
    _ => x + 99,
  }
}

fn evalSparse(op: SparseOp, x: Int): Int {
  match (op) {
    .S0 => x + 1,
    .S1 => x + 2,
    .S2 => x + 3,
    .S3 => x + 4,
    .S11 => x + 12,
    _ => x,
  }
}

fn evalOffset(op: SparseOp, x: Int): Int {
  match (op) {
    .S5 => x + 5,
    .S6 => x + 6,
    .S7 => x + 7,
    .S9 => x + 9,
    .S10 => x + 10,
    _ => x,
  }
}

fn intSwitch(k: Int): Int {
  match (k) {
    10 => 1,
    11 => 2,
    13 => 3,
    14 => 4,
    15 => 5,
    _ => -1,
  }
}

fn floatZeroFlags(x: Float): Int {
  let a = if (x == 0.0) { 1 } else { 0 };
  let b = if (x != 0.0) { 2 } else { 0 };
  let c = if (x < 0.0) { 4 } else { 0 };
  let d = if (x <= 0.0) { 8 } else { 0 };
  let e = if (x > 0.0) { 16 } else { 0 };
  let f = if (x >= 0.0) { 32 } else { 0 };
  a + b + c + d + e + f
}

fn f32ZeroFlags(x: F32): Int {
  let z: F32 = 0.0;
  let a = if (x == z) { 1 } else { 0 };
  let b = if (x != z) { 2 } else { 0 };
  let c = if (x < z) { 4 } else { 0 };
  let d = if (x <= z) { 8 } else { 0 };
  let e = if (x > z) { 16 } else { 0 };
  let f = if (x >= z) { 32 } else { 0 };
  a + b + c + d + e + f
}

fn mathLoop(i: Int, n: Int, acc: Float): Float {
  if (i >= n) {
    acc
  } else {
    let x = i.toF64() - 3.5;
    let v = math.squareRoot(math.absoluteFloat(x) + 1.0);
    let next = if (x < 0.0) { acc - v } else { acc + v };
    mathLoop(i + 1, n, next)
  }
}

fn applyF(f: fn(Float) => Float, x: Float): Float {
  f(x)
}

fn pow2Signed(x: Int): Int {
  let q1 = x / 1;
  let q2 = x / 2;
  let r2 = x % 2;
  let q4 = x / 4;
  let r4 = x % 4;
  let qbig = x / 8589934592;
  let rbig = x % 8589934592;
  let qmax = x / 4611686018427387904;
  let rmax = x % 4611686018427387904;
  let even = if (x % 2 == 0) { 1 } else { 0 };
  let qmin = x / -9223372036854775808;
  q1.wrappingAdd(q2)
    .wrappingAdd(r2)
    .wrappingAdd(q4)
    .wrappingAdd(r4)
    .wrappingAdd(qbig)
    .wrappingAdd(rbig)
    .wrappingAdd(qmax)
    .wrappingAdd(rmax)
    .wrappingAdd(even)
    .wrappingAdd(qmin)
}

fn pow2Narrow(
  i8v: I8,
  i8min: I8,
  i16v: I16,
  i32v: I32,
  u8v: U8,
  u16v: U16,
  u32v: U32,
  u64v: U64,
): Int {
  (i8v / 2).toI64()
    + (i8v % 2).toI64()
    + (i8v / 4).toI64()
    + (i8v % 4).toI64()
    + (i8min / 64).toI64()
    + (i8min % 64).toI64()
    + (i16v / 2).toI64()
    + (i16v % 4).toI64()
    + (i32v / 2).toI64()
    + (i32v % 4).toI64()
    + (u8v / 1).toI64()
    + (u8v / 4).toI64()
    + (u8v % 4).toI64()
    + (u16v / 8).toI64()
    + (u16v % 8).toI64()
    + (u32v / 8).toI64()
    + (u32v % 8).toI64()
    + (u32v / 16).toI64()
    + (u32v % 16).toI64()
    + (u64v / 8).wrapToI64()
    + (u64v % 8).wrapToI64()
    + (u64v / 32).wrapToI64()
    + (u64v % 32).wrapToI64()
}

fn sumF64(xs: [Float], i: Int, acc: Float): Float {
  if (i >= xs.length()) {
    acc
  } else {
    sumF64(xs, i + 1, acc + math.absoluteFloat(xs.get(i).withDefault(0.0)))
  }
}

fn sumU8(xs: [U8], i: Int, acc: Int): Int {
  if (i >= xs.length()) {
    acc
  } else {
    let b: U8 = xs.get(i).withDefault(0);
    sumU8(xs, i + 1, acc + b.toI64())
  }
}

fn countTrue(xs: [Bool], i: Int, acc: Int): Int {
  if (i >= xs.length()) {
    acc
  } else {
    let acc2 = if (xs.get(i).withDefault(false)) { acc + 1 } else { acc };
    countTrue(xs, i + 1, acc2)
  }
}

fn sumF32(xs: [F32], i: Int, acc: Float): Float {
  if (i >= xs.length()) {
    acc
  } else {
    let z: F32 = 0.0;
    sumF32(xs, i + 1, acc + xs.get(i).withDefault(z).toF64())
  }
}

export fn main(host: NativeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let nan = 0.0 / 0.0;
  let nan32: F32 = (0.0).wrapToF32() / (0.0).wrapToF32();
  let ops = [Op.A, Op.B, Op.C, Op.D, Op.E, Op.F];
  let sops = [SparseOp.S0, SparseOp.S4, SparseOp.S5, SparseOp.S8, SparseOp.S10, SparseOp.S11];
  let sw1 = ops.fold(fn(acc, o) => acc + evalOp(o, 10) + evalOpDefault(o, 1), 0)
    + sops.fold(fn(acc, o) => acc + evalSparse(o, 2) + evalOffset(o, 3), 0);
  let sw2 = intSwitch(9) + intSwitch(10) + intSwitch(12) + intSwitch(14) + intSwitch(16);
  let zf = floatZeroFlags(-1.0)
    + floatZeroFlags(-0.0) * 100
    + floatZeroFlags(0.0) * 10000
    + floatZeroFlags(1.0) * 1000000
    + floatZeroFlags(nan) * 100000000;
  let zf32 = f32ZeroFlags((-1.0).wrapToF32())
    + f32ZeroFlags((0.0).wrapToF32()) * 100
    + f32ZeroFlags((1.0).wrapToF32()) * 10000
    + f32ZeroFlags(nan32) * 1000000;
  let fnVals = applyF(math.squareRoot, 9.0)
    + applyF(math.absoluteFloat, -4.5)
    + math.absoluteFloat(-0.0);
  let ml = mathLoop(0, 8, 0.0);
  let p2 = pow2Signed(-1)
    + pow2Signed(-3)
    + pow2Signed(-5)
    + pow2Signed(5)
    + pow2Signed(-9223372036854775808)
    + pow2Narrow(-5, -128, -5, -5, 203, 5003, 100003, 1000003);
  let fs: [Float] = [-1.5, 2.5, -3.5, 4.5];
  let fs2 = fs.mapCtx(ctx, fn(_c, x) => math.absoluteFloat(x) + 1.0);
  let bs: [U8] = [1, 2, 250, 255];
  let bs2 = bs.mapCtx(ctx, fn(_c, x) => x.wrappingAdd(1));
  let flags = [true, false, true, true, false];
  let f32s: [F32] = [(1.5).wrapToF32(), (2.5).wrapToF32()];
  let emptyLen = list.empty<Int>().length();
  let line = str.format(
    ctx,
    "${sw1} ${sw2} ${zf} ${zf32} ${fnVals} ${ml} ${p2} ${sumF64(fs2, 0, 0.0)} ${sumU8(bs2, 0, 0)} ${countTrue(flags, 0, 0)} ${sumF32(f32s, 0, 0.0)} ${emptyLen}"
  );
  io.println(ctx, line).mapErr(fn(_e) => "stdout")
}
"#;
    let (_dir, binary) = shared::buri_built("dev-speed-stencils", "program", source, &[]);
    let ran = shared::ran_built(&binary, "stencil debug");
    assert_eq!(ran.status, 0, "{}", ran.stderr);
    // Verify agreement with LLVM when available, or exact values on stencil.
    let parts: Vec<&str> = ran.stdout.trim().split(' ').collect();
    assert_eq!(parts.len(), 12, "unexpected output: {:?}", ran.stdout);
    // sw1: 336 + evalSparse([S0,S4,S5,S8,S10,S11], 2) + evalOffset([S0,S4,S5,S8,S10,S11], 3)
    //    = 336 + (3+2+2+2+2+14) + (3+3+8+3+13+3) = 336 + 25 + 33 = 394
    assert_eq!(parts[0], "394");
    // sw2: -1 + 1 + -1 + 4 + -1 = 2
    assert_eq!(parts[1], "2");
    // zf: -1.0 -> 2+4+8=14; -0.0 -> 1+8+32=41; +0.0 -> 41; +1.0 -> 2+16+32=50; NaN -> 2
    assert_eq!(parts[2], "250414114");
    // zf32: -1.0 -> 14; 0.0 -> 41; 1.0 -> 50; NaN -> 2
    assert_eq!(parts[3], "2504114");
    // fnVals: 3.0 + 4.5 + 0.0 = 7.5
    assert_eq!(parts[4], "7.5");
    // sumF64(fs2): 2.5 + 3.5 + 4.5 + 5.5 = 16.0
    assert_eq!(parts[7], "16.0");
    // sumU8(bs2): 2 + 3 + 251 + 0 = 256
    assert_eq!(parts[8], "256");
    // countTrue: 3
    assert_eq!(parts[9], "3");
    // sumF32: 4.0
    assert_eq!(parts[10], "4.0");
    // emptyLen: 0
    assert_eq!(parts[11], "0");
    // Verify pow2Signed + pow2Narrow exact value via Rust i64/i8/u64 arithmetic.
    let rust_pow2_signed = |x: i64| -> i64 {
        x.wrapping_add(x / 2)
            .wrapping_add(x % 2)
            .wrapping_add(x / 4)
            .wrapping_add(x % 4)
            .wrapping_add(x / (1i64 << 33))
            .wrapping_add(x % (1i64 << 33))
            .wrapping_add(x / (1i64 << 62))
            .wrapping_add(x % (1i64 << 62))
            .wrapping_add(i64::from(x % 2 == 0))
            .wrapping_add(x / i64::MIN)
    };
    let rust_pow2_narrow: i64 = (-5i8 / 2) as i64
        + (-5i8 % 2) as i64
        + (-5i8 / 4) as i64
        + (-5i8 % 4) as i64
        + (i8::MIN / 64) as i64
        + (i8::MIN % 64) as i64
        + (-5i16 / 2) as i64
        + (-5i16 % 4) as i64
        + (-5i32 / 2) as i64
        + (-5i32 % 4) as i64
        + 203u8 as i64
        + (203u8 / 4) as i64
        + (203u8 % 4) as i64
        + (5003u16 / 8) as i64
        + (5003u16 % 8) as i64
        + (100003u32 / 8) as i64
        + (100003u32 % 8) as i64
        + (100003u32 / 16) as i64
        + (100003u32 % 16) as i64
        + (1000003u64 / 8) as i64
        + (1000003u64 % 8) as i64
        + (1000003u64 / 32) as i64
        + (1000003u64 % 32) as i64;
    let want_p2 = rust_pow2_signed(-1)
        + rust_pow2_signed(-3)
        + rust_pow2_signed(-5)
        + rust_pow2_signed(5)
        + rust_pow2_signed(i64::MIN)
        + rust_pow2_narrow;
    assert_eq!(parts[6], want_p2.to_string());
    // Verify emitted object has no runtime math calls for squareRoot / absoluteFloat.
    let objs = emitted("dev-speed-stencils-obj", source);
    let combined: Vec<u8> = objs.into_iter().flat_map(|(_, b)| b).collect();
    assert!(
        !combined
            .windows(b"buri_rt_math_square_root".len())
            .any(|w| w == b"buri_rt_math_square_root"),
        "math.squareRoot should lower to hardware stencil without runtime call"
    );
    assert!(
        !combined
            .windows(b"buri_rt_math_absolute_float".len())
            .any(|w| w == b"buri_rt_math_absolute_float"),
        "math.absoluteFloat should lower to hardware stencil without runtime call"
    );
}
