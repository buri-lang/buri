//! The copy-and-patch backend.
//!
//! The native **development** backend, behind `backend-stencil`, which is **on
//! by default** and off on a host with no C compiler. Every native debug build
//! comes through here: [`select`](super::select) answers `stencil` for a target
//! [`supported`] has a library for, and refuses by name for the one it does
//! not.
//!
//! It compiles, links, runs and passes the **same 997 native conformance tests
//! through `buri test`** the backend it replaced did, refuses the same six
//! packages for the same three reasons, and leaves the same blocks live at exit
//! on every one.
//!
//! What the benchmark says, so that nothing here reads as a claim it does not
//! make. Against the removed backend at `opt_level=none` on macOS/arm64:
//!
//!  * **the compile side is this backend's** — emission of a 121k-line program
//!    in 367 units is about 0.43× the incumbent's, re-taken at 0.47×, and a
//!    cold `buri build` about 0.65×;
//!  * **the run side is still the incumbent's, and by much less than it was** —
//!    the four kernels were 1.38×, from 1.86× before the slots-only `crt`
//!    family, and a fresh six-kernel series after the removal reads 1.26×.
//!    What is left is one kernel — `core/list`'s closure surface — rather than
//!    the runtime boundary;
//!  * **it is three targets and the one it replaced was four** — `macos-arm64`,
//!    `linux-arm64` and `linux-x86_64` all emit, link and run; the fourth,
//!    `macos-x86_64`, is a combination this repository builds no library for
//!    and does not intend to.
//!
//! The technique is Xu and Kjolstad's *Copy-and-Patch Compilation* (OOPSLA
//! 2021).
//!
//! ```text
//! stencil/
//!   mod.rs      this file: the backend, and one object per codegen unit
//!   abi.rs      the two facts the library builder and the emitter must share
//!   asm.rs      the hand-written shims: `main`, for a program and for tests,
//!               and the thread door in front of each root (`task_thread.rs`)
//!   emit.rs     middle::ir into stencil keys
//!   glue.rs     the functions a unit generates for itself: thunks, drop glue
//!   jit.rs      copy, patch, and the three analyses a stencil key needs
//!   lists.rs    a `[T]`'s elements in place, and an enum's payload and tag
//!   elf.rs      an ELF64 relocatable writer, for the two Linux targets
//!   object.rs   a Mach-O relocatable writer
//!   region.rs   the buffer a unit is copied into, and what leaves it
//!   rtcall.rs   one call into `libburi_rt.a`
//!   runtime.rs  which intrinsic keys have a `buri_rt_*` symbol, and its shape
//!   sites.rs    the places a unit's aborts name, as a section of their own
//!   library.rs  a stencil, a hole, and the library's serialized form
//!
//!   sources.rs  the stencil generators — compiled by `cli/build.rs` only
//!   extract.rs  clang's object into stencils, and the four folds — likewise
//!   machobj.rs  a Mach-O reader, for `extract` — likewise
//!   names.rs    the names a compiler invents, which `extract` refuses — likewise
//!   elfobj.rs   an ELF reader, for `extract` — likewise, and by `elf.rs`
//!               under `cfg(test)`, which is what checks the writer
//!   x86.rs      the x86-64 half of `extract` — likewise
//! ```
//!
//! # What copy-and-patch is, in one paragraph
//!
//! A stencil is the machine code of one C function compiled ahead of time, with
//! its literals, frame offsets and jump targets left as **undefined symbols**.
//! Code generation is then a `memcpy` of the stencil's bytes followed by a
//! store into each hole — no instruction selection, no register allocation, no
//! scheduling. `cli/build.rs` generates the C, compiles it once when the
//! toolchain is built, and embeds the extracted library; `jit.rs::emit` is the
//! copy and the patch, and it is the whole of the code generator.
//!
//! # Three targets, one generator
//!
//! `macos-arm64`, `linux-arm64` and `linux-x86_64` — [`abi::StencilTarget`]. A
//! stencil is the bytes clang emitted for a C function, so it belongs to an
//! instruction set *and* a container, and a toolchain bakes one library per
//! pair. The two Linux libraries are cross-compiled by the same `cc`, which
//! works because the generated C includes `<stdint.h>` and nothing else.
//!
//! The split of labour is the ISA on one axis and the container on the other,
//! and every file below is on exactly one of them: `extract.rs` and `x86.rs`
//! read instructions, `machobj.rs`/`elfobj.rs` and `object.rs`/`elf.rs` read and
//! write containers, and neither pair knows about the other's axis.
//!
//! # The frame-threaded convention, and what it costs
//!
//! A stencil is a C function, so it can only take what C can pass. Every one
//! here takes the **frame pointer** in `x0` — `rdi` on x86-64 — and three CPS
//! registers, and a call is `fp + frame_size`: the caller writes the callee's
//! arguments where the callee will look for them and branches. There is no
//! machine stack use in generated code at all, and the Buri stack is
//! [`asm::STACK_SYMBOL`].
//!
//! That is not the C convention, so two things have to bridge it, and both are
//! hand-written rather than emitted from stencils:
//!
//!  * **`main`** — [`asm::program_entry`] and [`asm::test_entry`], the two
//!    shims the removed backend emitted, hand-written here;
//!  * **a runtime call** — `rtcall.rs`, whose `crt` stencil loads the flattened
//!    arguments into `x0`–`x7`, each from its own frame-offset hole.
//!
//! Generated code touches the machine stack nowhere, so the Buri stack is a
//! `__bss` block with a `PROT_NONE` guard `main` installs above it
//! ([`asm::install_guard`]): a runaway recursion faults at the boundary rather
//! than writing past it.
//!
//! # What is not here, named rather than left to be discovered
//!
//! What is **this backend's**:
//!
//!  * **macOS on x86-64.** No stencil library is built for it and none is
//!    intended: those stencils would be x86-64 instructions in a Mach-O, and
//!    nothing this repository runs on or ships to is that. [`supported`]
//!    refuses it by name.
//!  * **Linux execution, from a macOS host.** Both Linux targets emit objects a
//!    real linker accepts and fully resolves, and nothing on a macOS machine
//!    can run one: `link::can_link` refuses a cross target and
//!    `runtime_native::ARCHIVE` is the host's alone. The Linux CI legs run
//!    them.
//!  * **Debug information.** Neither DWARF nor `.buri_symbols`, which is the
//!    same gap `llvm/mod.rs` records for itself.
//!
//! What is refused by **every** backend — a conversion out of a float or into
//! a `Char`, `json.*`, and `core/math`'s thirteen transcendentals — is refused
//! here for the reasons `native/conformance.rs`'s `PACKAGES` gives.

/// A stencil key from its pieces, into a [`jit::Key`]: the emitter spells a
/// key or two per instruction it emits, so this neither allocates nor goes
/// through `fmt`. Each piece is a [`jit::KeyPart`]: a string, or a number in
/// decimal.
macro_rules! key {
    ($($part:expr),+ $(,)?) => {{
        let mut k = $crate::compiler::backend::stencil::jit::Key::default();
        $( $crate::compiler::backend::stencil::jit::KeyPart::spell($part, &mut k); )+
        k
    }};
}

pub mod abi;
pub mod asm;
pub mod elf;
pub mod emit;
pub mod glue;
mod homes;
pub mod jit;
pub mod library;
pub mod lists;
#[cfg(test)]
mod names;
pub mod object;
pub mod region;
pub mod route;
pub mod rtcall;
pub mod runtime;
mod sites;

use crate::build::buildfile::{Arch, Platform};
use crate::compiler::backend::task_thread;
use crate::compiler::backend::{
    no_implementation, Backend, Emitted, Native, Options, Target, Units,
};
use crate::compiler::middle::layout::{EnumRepr, Layouts};
use crate::compiler::middle::monomorphize::Program;
use crate::compiler::middle::{ir, lower};
use crate::compiler::semantics::layered::Dense;
use crate::compiler::semantics::types::{FieldId, FuncIdx, Tables, VariantId};
use crate::diagnostics::{Diagnostic, Diagnostics, Span};
use std::sync::OnceLock;

/// The stencil libraries, built by `cli/build.rs` — one per
/// [`abi::StencilTarget`].
///
/// **Empty** where the toolchain's `cc` could not produce that target's
/// objects: the host's own on a machine with no C compiler, and the two cross
/// ones on a machine whose clang cannot be pointed at another triple. The
/// emptiness *is* the signal, exactly as it is for `runtime_native::ARCHIVE`:
/// there is no conditional compilation for a `check-cfg` list to know about,
/// and [`available_for`] is the question to ask.
///
/// Three constants rather than an array built from
/// [`abi::StencilTarget::ALL`], because `include_bytes!` takes a literal path
/// and there is no way to spell the loop.
/// [`blob`] is the one place the three are matched to their targets.
const MACOS_ARM64_BYTES: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/stencils-macos-arm64.bin"));
const LINUX_ARM64_BYTES: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/stencils-linux-arm64.bin"));
const LINUX_X86_64_BYTES: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/stencils-linux-x86_64.bin"));

/// Each library's SHA-256, **computed when the toolchain was built** and
/// written beside its blob by `cli/build.rs`.
///
/// The same sixty-four hex digits `build::cache::hash_bytes` would produce from
/// the bytes, because the script and that function are the same source file
/// (`crates/hash/src/build/sha256.rs`, which the script `#[path]`-includes). One
/// implementation is the only way to be sure the two agree, and they must:
/// [`Stencil::identity`] is a **cache key**, so a digest that differed from the
/// one an earlier toolchain computed would invalidate every cached object
/// without anything having changed.
///
/// Each exists on every host, including one with no `cc` and three empty
/// libraries — the script writes a digest on every path — so this compiles
/// where the backend is unavailable.
const MACOS_ARM64_SHA256: &str =
    include_str!(concat!(env!("OUT_DIR"), "/stencils-macos-arm64.bin.sha256"));
const LINUX_ARM64_SHA256: &str =
    include_str!(concat!(env!("OUT_DIR"), "/stencils-linux-arm64.bin.sha256"));
const LINUX_X86_64_SHA256: &str = include_str!(concat!(
    env!("OUT_DIR"),
    "/stencils-linux-x86_64.bin.sha256"
));

/// One target's blob and its baked digest.
fn blob(t: abi::StencilTarget) -> (&'static [u8], &'static str) {
    match t {
        abi::StencilTarget::MacosArm64 => (MACOS_ARM64_BYTES, MACOS_ARM64_SHA256),
        abi::StencilTarget::LinuxArm64 => (LINUX_ARM64_BYTES, LINUX_ARM64_SHA256),
        abi::StencilTarget::LinuxX86_64 => (LINUX_X86_64_BYTES, LINUX_X86_64_SHA256),
    }
}

/// Whether this toolchain has stencils for one target.
pub fn available_for(t: abi::StencilTarget) -> bool {
    !blob(t).0.is_empty()
}

/// Whether this toolchain can build a **runnable** stencil program on the machine
/// it is running on.
///
/// The question every caller outside this module was asking when there was one
/// library, and the one the tests still ask; a *cross* target is
/// [`available_for`]'s business and this is deliberately not it.
///
/// The host's stencil library has to be non-empty. Answering that here is what
/// lets `tests/native/stencil.rs` ask one question instead of spelling out which
/// hosts are which, and it is why that suite's guard is not a `cfg!(target_os =
/// "macos")`. `cli/tests/harness/stencil_host.rs` asks the same question with
/// the reason attached, which is what a skipping suite prints.
pub const AVAILABLE: bool = !MACOS_ARM64_BYTES.is_empty()
    && cfg!(all(target_os = "macos", target_arch = "aarch64"))
    || !LINUX_ARM64_BYTES.is_empty() && cfg!(all(target_os = "linux", target_arch = "aarch64"))
    || !LINUX_X86_64_BYTES.is_empty() && cfg!(all(target_os = "linux", target_arch = "x86_64"));

/// The stencil target this host *is*, or `None` where no library is built for
/// one — x86-64 macOS is the only such host.
pub fn host_stencil_target() -> Option<abi::StencilTarget> {
    match (cfg!(target_os = "macos"), cfg!(target_arch = "aarch64")) {
        (true, true) => Some(abi::StencilTarget::MacosArm64),
        (true, false) => None,
        (false, true) => Some(abi::StencilTarget::LinuxArm64),
        (false, false) => Some(abi::StencilTarget::LinuxX86_64),
    }
}

/// The decoded library for one target, once per process.
///
/// Paid once for a build rather than once per codegen unit — a `buri build` at
/// a hundred thousand lines emits several hundred units in one process — and
/// **per target reached**, and a build reaches one, so a three-target
/// toolchain decodes no more than a one-target toolchain did. The decode reads
/// the keys and leaves each stencil until it is asked for (`library::Decoded`).
fn load(t: abi::StencilTarget) -> Result<&'static library::Library, String> {
    static LIBS: [OnceLock<Result<library::Library, String>>; abi::StencilTarget::ALL.len()] =
        [OnceLock::new(), OnceLock::new(), OnceLock::new()];
    // `StencilTarget::ALL` is the order, and `blob` is matched to it by the
    // assertion in `the_libraries_are_indexed_by_their_own_order`.
    let i = abi::StencilTarget::ALL
        .iter()
        .position(|x| *x == t)
        .unwrap_or(0);
    let slot = LIBS
        .get(i)
        .ok_or("stencil: a target with no library slot")?;
    match slot.get_or_init(|| library::Library::decode(blob(t).0)) {
        Ok(l) => Ok(l),
        Err(e) => Err(e.clone()),
    }
}

/// The copy-and-patch backend.
#[derive(Default)]
pub struct Stencil;

impl Backend for Stencil {
    fn name(&self) -> &'static str {
        "stencil"
    }

    /// The stencil library's own hash.
    ///
    /// Not a version string, because there is no version to name: the library
    /// is generated by this repository and compiled by whatever `cc` was on the
    /// host when the toolchain was built, and *both* halves change the bytes
    /// this backend emits. Hashing the library covers the generators, the
    /// folds, the register width and the C compiler in one number, and a
    /// toolchain built against a different `cc` therefore shares no cached
    /// object with one built against this — which is the property
    /// `Backend::identity` exists for.
    ///
    /// **Not computed here.** Hashing four megabytes at run time cost about
    /// 22 ms of *every* `buri` invocation that reached this backend, and
    /// memoising it removed only the repeats — a `buri` invocation is a
    /// process, so the first one is not a repeat. `cli/build.rs` now writes the
    /// digest beside the blob when the toolchain is built and
    /// the baked digests are those strings, which are the same strings this
    /// used to compute (the script and `build::cache::hash_bytes` are one
    /// source file) and therefore invalidate no cache.
    ///
    /// That 22 ms was the whole of the remaining compile-side gap against the
    /// backend this one replaced: it is 22 ms of a 25 ms no-op build, so it
    /// decided the no-op, the incremental and the live-edit cells on its own.
    ///
    /// **All three digests, not the one this build will use.** `identity` is
    /// not told the target — `Backend::identity(&self)` takes none — so the
    /// only honest answer is the whole toolchain's stencil identity. It costs
    /// a conservative invalidation: adding or rebuilding *any* target's library
    /// invalidates every cached object rather than that target's. That is the
    /// right way round. The alternative, naming only the host's, would let a
    /// toolchain whose `linux-arm64` stencils had changed serve a cached
    /// `linux-arm64` object built from the old ones, which is a wrong artifact
    /// rather than a slow build.
    /// In a program that can fan out, every count's fork reads the mask
    /// (`emit.rs`'s `count_stencil`).
    fn forks_read_shared_mask(&self) -> bool {
        true
    }

    /// Each unit's glue is its own.
    fn shared_unit(&self) -> Option<&'static str> {
        None
    }

    /// Every function keeps its symbol, named or not.
    fn reads_linkage(&self) -> bool {
        false
    }

    /// A call is emitted from the callee's signature alone.
    fn declared(&self, _: &ir::Program, _: &Tables) -> Option<Dense<FuncIdx, String>> {
        None
    }

    fn identity(&self) -> String {
        let mut id = String::from("stencil");
        for t in abi::StencilTarget::ALL {
            id.push(' ');
            id.push_str(blob(t).1);
        }
        id
    }

    /// Which intrinsics this backend has no body for, asked of the program up
    /// front so that a program using one is told before a second is spent on
    /// it.
    ///
    /// This backend's own surface. The keys *no* backend can answer on a
    /// toolchain whose runtime archive was built without a feature are folded
    /// in by `buri`'s `backend::WithRuntime`, because the archive is `buri`'s.
    fn missing_intrinsics(&self, program: &Program, _tables: &Tables) -> Vec<String> {
        let mut missing: Vec<String> = program
            .funcs
            .iter()
            .filter_map(|f| f.intrinsic_key())
            .filter(|k| !emit::implemented(k))
            .map(String::from)
            .collect();
        missing.sort();
        missing.dedup();
        missing
    }

    fn emit(
        &mut self,
        program: &Program,
        tables: &Tables,
        opts: &Options,
    ) -> Result<Vec<Emitted>, Diagnostics> {
        let lowered = lower::run(program, tables);
        let routes = self.resolve(&lowered).map_err(|keys| {
            let mut diags = Diagnostics::new();
            diags.push(no_implementation(self.name(), &keys));
            diags
        })?;
        self.emit_units(program, tables, opts, &lowered, &routes, Units::All)
    }
}

impl Native for Stencil {
    type Routes<'p> = route::Routes<'p>;

    fn resolve<'p>(&self, lowered: &'p ir::Program) -> Result<route::Routes<'p>, Vec<String>> {
        route::Routes::of(lowered)
    }

    /// One object per codegen unit, which is the granularity
    /// `build::actions::codegen_units` caches at.
    ///
    /// Everything above the loop is whole-program and stays so — the lowering
    /// reads the program, and a unit's object depends on the program it was
    /// lowered from rather than on the other units' objects — which is the same
    /// shape `llvm/mod.rs::emit_units` has.
    fn emit_units(
        &mut self,
        _: &Program,
        tables: &Tables,
        opts: &Options,
        lowered: &ir::Program,
        routes: &route::Routes<'_>,
        units: Units<'_>,
    ) -> Result<Vec<Emitted>, Diagnostics> {
        let target = match supported(opts.target) {
            Ok(t) => t,
            Err(e) => return Err(one(e)),
        };
        let lib = match load(target) {
            Ok(l) => l,
            Err(e) => return Err(one(e)),
        };
        if cfg!(debug_assertions) {
            ir::verify(lowered);
        }
        let root = &lowered.roots;
        let members: Vec<&[FuncIdx]> = lowered.units.iter().map(|u| u.funcs.as_slice()).collect();

        // Whole-program, and therefore computed here rather than inside the
        // loop. A frame-threaded call site needs its *callee's* frame layout,
        // and a callee is as often in another unit as in this one, so the table
        // is the program's and not a unit's; computing it per unit made the
        // emitter O(units × program) — 2,378 ms of a 3,184 ms emission at 104k
        // lines and 367 units. This is the same place `lower::run` above is,
        // for the same reason.
        let cycles = std::sync::Arc::new(crate::compiler::middle::layout::Cycles::new(tables));
        let frames = jit::frame_sigs(lowered, tables, std::sync::Arc::clone(&cycles));
        let whole = Whole {
            lib,
            program: lowered,
            routes,
            tables,
            frames: &frames,
            root,
            target,
            shares: runtime::shares_counts(lowered),
        };
        let wanted: Vec<usize> = (0..lowered.units.len())
            .filter(|i| units.wants(*i))
            .collect();

        // **The functions are the grain, and not the units.** Emission used to
        // be one unit per core, and that put the whole of it behind the largest
        // single unit: on a real repository `core/orderedmap` instantiated at one
        // program's key types is 11,267 functions and was 1.10s of a 1.10s
        // ten-thread emission. Splitting the unit is not available — a unit is
        // a cache key and an object file — so what is divided is the *inside*
        // of one: the members are cut into contiguous parts of
        // [`PART_MEMBERS`], each part is emitted into a region of its own, and
        // the regions are concatenated in part order
        // ([`region::Emitted::append`]).
        //
        // The parts of every unit are **one flat work list** rather than a pool
        // per unit, for the reason `parallel::map_with` deals its items one at
        // a time: a pool inside a pool would start `cores × cores` threads, and
        // it would still leave the big unit's parts queued behind that unit's
        // own turn rather than beside every other unit's work.
        //
        // **The cut is a function of the member count alone**, never of how
        // many cores the machine has. A part boundary is visible in the bytes —
        // it is where a constant pool stops being shared and where a helper's
        // symbol changes namespace — so a cut that moved with
        // `available_parallelism` would make one repository's object files a
        // property of the machine that emitted them.
        let plan = part_plan(&wanted, &members);
        let parts = crate::parallel::map_with(
            plan.jobs.len(),
            || None,
            |scratch: &mut Option<jit::Scratch<'_>>, k| {
                let job = plan.jobs.get(k).copied().unwrap_or_default();
                let mine = members
                    .get(job.unit)
                    .and_then(|m| m.get(job.lo..job.hi))
                    .unwrap_or_default();
                let held = scratch
                    .take()
                    .unwrap_or_else(|| jit::Scratch::new(tables, std::sync::Arc::clone(&cycles)));
                let (out, held) = emit_part(&whole, held, job.part, mine);
                *scratch = Some(held);
                out
            },
        );
        // Each unit's parts, in part order, ready to be handed to that unit's
        // assembly. A `Mutex` because the assembly is itself over the cores and
        // a part's bytes are megabytes: they are handed over rather than
        // copied, and `parts_of` is what a hand-over that already happened
        // falls back to.
        let mut held: Vec<std::sync::Mutex<Option<Vec<Part>>>> = Vec::with_capacity(wanted.len());
        let mut rest = parts;
        for span in plan.spans.iter().rev() {
            let mine = rest.split_off(span.0.min(rest.len()));
            held.push(std::sync::Mutex::new(Some(mine)));
        }
        held.reverse();

        // One unit per core, as it was: everything from here is the unit's own
        // object — its symbol table and its relocations — and
        // none of it is another unit's. `parallel::map` returns results in
        // input order, so the objects a build hands the linker are the same
        // bytes in the same order however many cores the machine has.
        let compiled = crate::parallel::map(wanted.len(), |k| {
            let index = wanted.get(k).copied().unwrap_or(0);
            let name = lowered.units.get(index).map_or("", |u| u.name.as_str());
            let mine = members.get(index).copied().unwrap_or_default();
            let parts = held
                .get(k)
                .and_then(|m| m.lock().ok().and_then(|mut g| g.take()))
                .unwrap_or_else(|| parts_of(&whole, &cycles, mine));
            assemble_unit(&whole, name, mine, parts)
        });
        let mut out = Vec::new();
        let mut errors: Vec<String> = Vec::new();
        for result in compiled {
            match result {
                Ok(emitted) => out.push(emitted),
                Err(mut e) => errors.append(&mut e),
            }
        }
        if !errors.is_empty() {
            errors.sort();
            errors.dedup();
            let mut diags = Diagnostics::new();
            for e in errors {
                diags.push(Diagnostic::error(Span::NONE, e).with_fix(
                    "report it: a program the front end accepted is one this backend should compile",
                ));
            }
            return Err(diags);
        }
        Ok(out)
    }
}

fn one(message: String) -> Diagnostics {
    let mut diags = Diagnostics::new();
    diags.push(Diagnostic::error(Span::NONE, message));
    diags
}

/// The stencil library a [`Target`] resolves to, or the sentence saying why
/// there is none.
///
/// Three things can be missing and each gets its own sentence, because a user
/// who asked for a Linux artifact on a machine whose clang cannot cross-compile
/// is in a different position from one who asked for a target this backend has
/// not finished.
///
/// Public because `backend::select` asks it before answering: this is the one
/// place the per-target answer is derived from `available_for`, so a target
/// that lights up here lights up in
/// selection with no second list to edit.
pub fn supported(target: Target) -> Result<abi::StencilTarget, String> {
    let arch = target.arch.unwrap_or(if cfg!(target_arch = "aarch64") {
        Arch::Arm64
    } else {
        Arch::X86_64
    });
    let stencils = match (target.platform, arch) {
        (Platform::Macos, Arch::Arm64) => abi::StencilTarget::MacosArm64,
        (Platform::Linux, Arch::Arm64) => abi::StencilTarget::LinuxArm64,
        (Platform::Linux, Arch::X86_64) => abi::StencilTarget::LinuxX86_64,
        // x86-64 macOS is the one combination no library is built for: the
        // stencils would be x86-64 in a Mach-O, and nothing this repository
        // runs on or ships to is that.
        (p, a) => {
            return Err(format!(
                "the stencil backend has no stencil library for {}-{}",
                p.machine(),
                a.slug()
            ))
        }
    };
    if !available_for(stencils) {
        return Err(format!(
            "this toolchain was built without {} stencils, so the stencil backend cannot \
             emit for that target (it needs a C compiler that can produce {} objects)",
            stencils.slug(),
            stencils.triple()
        ));
    }
    Ok(stencils)
}

/// The symbol a C runtime starts a program at, and the one the two `asm.rs`
/// shims are emitted under.
///
/// Named here rather than spelled at the one use because a *second* named shim
/// arrived in the same list ([`task_thread::MAIN_ENTRY`]) and a list with one
/// literal and one constant in it reads as though the two were different
/// kinds of thing.
const ENTRY_SYMBOL: &str = "main";

/// The C door into one root.
///
/// `task_thread.rs`'s `state` is passed and not read: a root takes nothing
/// ([`ir::Root`]), so there is no record of arguments to read.
fn thread_door(
    target: abi::StencilTarget,
    frames: &Dense<FuncIdx, jit::FrameSig>,
    root: ir::Root,
    sym: &str,
) -> asm::Shim {
    asm::thread_entry(target, sym, frames.get(root.func()).ret_size)
}

/// One codegen unit, from IR to object bytes.
/// Everything one emission's units share, computed once above the loop.
///
/// A struct rather than six more parameters, and the grouping is the real one:
/// every field here is a property of the *program and the target*, and none is
/// a property of the unit or of a part of one. `name` and `members` are the
/// unit's, and they stay arguments.
struct Whole<'a> {
    lib: &'static library::Library,
    program: &'a ir::Program,
    routes: &'a route::Routes<'a>,
    tables: &'a Tables,
    frames: &'a Dense<FuncIdx, jit::FrameSig>,
    root: &'a ir::Roots,
    target: abi::StencilTarget,
    /// `runtime::shares_counts`: whether the program can fan out, so its
    /// counts read `buri_rt_shared_mask` and its entry point says so.
    shares: bool,
}

/// How many of a unit's functions one part holds.
///
/// A constant, and deliberately not `members / cores`: the argument is at the
/// call site — a part boundary is visible in the emitted bytes, so it may not
/// depend on the machine. Five hundred and twelve is where the two costs meet.
/// Below it a part stops amortising what it cannot share with the parts beside
/// it — its constant pool is deduplicated within itself only, and glue it needs
/// is generated again under a namespace of its own ([`glue::symbol`]) — and
/// above it a unit of two thousand functions stops dividing usefully at all. It
/// was measured on a synthetic of that one-giant-unit shape: from 256 to 2048
/// the emission wall is the same to within the noise, and the object bytes grow
/// about 0.2% per halving, so this is the smallest part that costs about one
/// per cent. A unit smaller than one part is exactly what it was before: one
/// region, one pool, one helper namespace.
///
/// Public because `cli/tests/native/stencil.rs` builds a program *around* it —
/// a test that a unit spans several parts is not a test at all if the constant
/// moves above the program it generated.
pub const PART_MEMBERS: usize = 512;

/// One part of one unit: which functions, and which namespace its glue lands
/// in.
#[derive(Clone, Copy, Default)]
struct Job {
    /// The unit's index in the program, which is what `members` is indexed by.
    unit: usize,
    /// The part's index **within its unit**, which is its helper namespace.
    part: usize,
    lo: usize,
    hi: usize,
}

/// The whole emission's parts, and which of them belong to each wanted unit.
struct PartPlan {
    jobs: Vec<Job>,
    /// `(first, end)` into `jobs`, one per entry of `wanted` and in that order.
    spans: Vec<(usize, usize)>,
}

/// Where one unit's members are cut, as `(lo, hi)` in member order.
///
/// Contiguous and in member order, which is what makes the concatenation of the
/// parts the emission the single-threaded one was: `funcs_by_unit` yields a
/// unit's functions in ascending index, the object's symbol order is that
/// order, and reproducible output rests on it.
///
/// Divided evenly rather than into full parts and a remainder, because a last
/// part holding one function is a worker's turn spent on setup. A unit with no
/// members still gets one — empty — part: a unit with no functions is still an
/// object.
fn cut(len: usize) -> Vec<(usize, usize)> {
    let count = len.div_ceil(PART_MEMBERS).max(1);
    let step = len.div_ceil(count).max(1);
    let mut out = Vec::with_capacity(count);
    let mut lo = 0usize;
    loop {
        let hi = lo.saturating_add(step).min(len);
        out.push((lo, hi));
        lo = hi;
        if lo >= len {
            return out;
        }
    }
}

/// Every wanted unit's parts, as one flat work list.
fn part_plan(wanted: &[usize], members: &[&[FuncIdx]]) -> PartPlan {
    let mut jobs: Vec<Job> = Vec::with_capacity(wanted.len());
    let mut spans: Vec<(usize, usize)> = Vec::with_capacity(wanted.len());
    for unit in wanted {
        let len = members.get(*unit).map_or(0, |m| m.len());
        let first = jobs.len();
        for (part, (lo, hi)) in cut(len).into_iter().enumerate() {
            jobs.push(Job {
                unit: *unit,
                part,
                lo,
                hi,
            });
        }
        spans.push((first, jobs.len()));
    }
    PartPlan { jobs, spans }
}

/// Every part of one unit, emitted here rather than on the pool.
///
/// The path `parallel::map`'s fallback takes. A part is *handed over* to the
/// assembly rather than copied, so a unit whose assembly is retried — because
/// the worker that held it did not return — finds its parts gone and emits them
/// again. `parallel.rs`'s header is explicit that a missing result is
/// recomputed and never defaulted, and an empty part list is not a slower
/// answer, it is an object with no code in it.
fn parts_of<'a>(
    w: &Whole<'a>,
    cycles: &std::sync::Arc<crate::compiler::middle::layout::Cycles>,
    members: &[FuncIdx],
) -> Vec<Part> {
    let mut scratch = jit::Scratch::new(w.tables, std::sync::Arc::clone(cycles));
    let mut out = Vec::new();
    for (part, (lo, hi)) in cut(members.len()).into_iter().enumerate() {
        let mine = members.get(lo..hi).unwrap_or_default();
        let (p, held) = emit_part(w, scratch, part, mine);
        scratch = held;
        out.push(p);
    }
    out
}

/// One part of a unit, emitted.
///
/// Every offset in here is relative to the part's own zero; [`assemble_unit`]
/// is where they become the unit's.
struct Part {
    emitted: region::Emitted,
    /// Where each of this part's members was laid out, in member order.
    entries: Vec<u64>,
    /// The helpers this part generated.
    helpers: Vec<jit::HelperSymbol>,
    /// Its operations that name their place when they abort.
    placed: Vec<jit::Placed>,
}

/// One part of one codegen unit, from IR to a movable region.
///
/// A free function taking the [`jit::Scratch`] by value and handing it back,
/// because `parallel::map_with` deals a worker its items one at a time and the
/// two memo tables inside are worth more than the part that filled them.
fn emit_part<'a>(
    w: &Whole<'a>,
    scratch: jit::Scratch<'a>,
    part: usize,
    members: &[FuncIdx],
) -> (Part, jit::Scratch<'a>) {
    let Whole {
        lib,
        program,
        routes,
        tables,
        frames,
        target,
        shares,
        ..
    } = *w;
    let mut j = jit::Jit::new(lib, routes, tables, frames, target, scratch, part);
    j.shares = shares;
    j.compile_part(program, members);
    let entries: Vec<u64> = members.iter().map(|i| j.entry_of(*i)).collect();
    let helpers = j.helper_symbols();
    let placed = std::mem::take(&mut j.placed);
    let emitted = std::mem::take(&mut j.region).finish();
    (
        Part {
            emitted,
            entries,
            helpers,
            placed,
        },
        j.into_scratch(),
    )
}

fn assemble_unit(
    w: &Whole<'_>,
    name: &str,
    members: &[FuncIdx],
    parts: Vec<Part>,
) -> Result<Emitted, Vec<String>> {
    let Whole {
        program,
        tables,
        frames,
        root,
        target,
        shares,
        ..
    } = *w;

    // The parts, concatenated in part order: one code section, one constant
    // pool, and every offset either part-relative and moved or a relocation and
    // left alone ([`region::Emitted::append`]). The first part's offsets are
    // already the unit's, so it is the base the others are appended to rather
    // than a copy: most units are one part, and copying it was a second
    // unit-sized buffer written for nothing.
    let mut parts = parts.into_iter();
    let (mut emitted, mut entries, mut helper_symbols, mut placed) = match parts.next() {
        Some(first) => (first.emitted, first.entries, first.helpers, first.placed),
        None => Default::default(),
    };
    let rest = parts.as_slice();
    emitted.reserve_for(rest.iter().map(|p| &p.emitted));
    entries.reserve(members.len().saturating_sub(entries.len()));
    for p in parts {
        crate::profile::work(
            crate::profile::Work::UnitCodeBytesCopied,
            p.emitted.code.len(),
        );
        let base = emitted.append(p.emitted);
        placed.extend(p.placed);
        entries.extend(p.entries.iter().map(|e| e.saturating_add(base)));
        helper_symbols.extend(p.helpers.into_iter().map(|h| jit::HelperSymbol {
            at: h.at.saturating_add(base),
            end: h.end.saturating_add(base),
            ..h
        }));
    }
    let mut code = emitted.code;

    // The entry point goes in the unit that owns `main`, so that a program is
    // one `_start`-adjacent symbol and the other units are libraries. A test
    // binary has no `main` to own it, so it goes in the unit that owns the
    // *first* test — the same rule `llvm/mod.rs` applies to the root that
    // exists.
    //
    // **The thread doors ride with it**, in the same unit and for the same
    // reason: `main` and a door are the two ways into this program's Buri
    // code, they name the same roots, and a unit that has one and not the
    // other would leave a symbol nothing defines. `task_thread.rs` is the
    // signature; `asm::thread_entry` is this backend's half of it.
    let mut shims: Vec<(String, asm::Shim)> = Vec::new();
    // The one fact an entry point states that no `Func` in it carries.
    let marking = asm::Marking::of(shares);
    match root {
        ir::Roots::Main(main) if members.contains(&main.root.func()) => {
            let sym = jit::symbol_of(program, main.root.func());
            shims.push((
                String::from(ENTRY_SYMBOL),
                asm::program_entry(target, sym, main_result(program, tables, main.ret), marking),
            ));
            shims.push((
                String::from(task_thread::MAIN_ENTRY),
                thread_door(target, frames, main.root, sym),
            ));
        }
        ir::Roots::Tests(tests) if tests.first().is_some_and(|t| members.contains(&t.func())) => {
            let names: Vec<String> = tests
                .iter()
                .map(|t| String::from(jit::symbol_of(program, t.func())))
                .collect();
            shims.push((
                String::from(ENTRY_SYMBOL),
                asm::test_entry(target, &names, marking),
            ));
            for (i, (t, sym)) in tests.iter().zip(&names).enumerate() {
                shims.push((
                    task_thread::test_entry(i),
                    thread_door(target, frames, *t, sym),
                ));
            }
        }
        _ => {}
    }

    let mut symbols: Vec<object::Symbol> = Vec::new();
    let mut index: crate::hash::Map<String, usize> = crate::hash::Map::default();
    let want = |symbols: &mut Vec<object::Symbol>,
                index: &mut crate::hash::Map<String, usize>,
                name: &str|
     -> usize {
        if let Some(i) = index.get(name) {
            return *i;
        }
        // The name lives in `index` until every symbol is known, and moves
        // onto its symbol then: one copy of it, not two.
        let i = symbols.len();
        symbols.push(object::Symbol {
            name: String::new(),
            defined: None,
            global: true,
            weak: false,
        });
        index.insert(String::from(name), i);
        i
    };
    // Defines the symbol `want` handed out as `i`: where, whether it is global
    // and whether it is weak.
    #[expect(
        clippy::indexing_slicing,
        reason = "`want` pushed the symbol `i` names before handing `i` out"
    )]
    fn define(
        symbols: &mut [object::Symbol],
        i: usize,
        def: object::Definition,
        global: bool,
        weak: bool,
    ) {
        let s = &mut symbols[i];
        s.defined = Some(def);
        s.global = global;
        s.weak = weak;
    }

    // Every member of this unit is defined here and visible outside it: a call
    // from another unit is a relocation against this name.
    for (i, entry) in members.iter().zip(&entries) {
        let sym = jit::symbol_of(program, *i);
        let at = want(&mut symbols, &mut index, sym);
        let def = object::Definition {
            section: 0,
            offset: *entry,
        };
        define(&mut symbols, at, def, true, false);
    }

    // The functions the unit generated for itself (`glue.rs`). Drop and copy
    // glue is a weak definition under its program-wide name, so the linker
    // keeps one copy however many units emit it. A second part of this unit
    // that emitted the same glue keeps its bytes under a local name nothing
    // calls, and dead-stripping drops them. The rest are local symbols, one
    // namespace per part (`glue::symbol`).
    let mut glue: Vec<(usize, u64, u64)> = Vec::new();
    for h in helper_symbols {
        #[expect(
            clippy::indexing_slicing,
            reason = "`want` filed each name under the index of the symbol it pushed"
        )]
        let repeat = h.shared
            && index
                .get(&h.name)
                .is_some_and(|i| symbols[*i].defined.is_some());
        let name = if repeat {
            format!("{}$again{}", h.name, glue.len())
        } else {
            h.name
        };
        let ix = want(&mut symbols, &mut index, &name);
        let def = object::Definition {
            section: CODE,
            offset: h.at,
        };
        let global = h.shared && !repeat;
        define(&mut symbols, ix, def, global, global);
        if h.shared {
            glue.push((ix, h.at, h.end));
        }
    }

    let mut out: Vec<object::Reloc> = Vec::new();
    // Borrowed, because a name is only copied the first time `want` meets it.
    fn name_of<'n>(
        program: &'n ir::Program,
        target: &'n region::Target,
    ) -> std::borrow::Cow<'n, str> {
        match target {
            region::Target::Func(f) => std::borrow::Cow::Borrowed(jit::symbol_of(program, *f)),
            region::Target::Symbol(s) => std::borrow::Cow::Borrowed(s.as_ref()),
            // The pool's own base, under a local name no Buri symbol can
            // collide with: Mach-O has no "this section" relocation that is
            // not scattered, so an offset into the pool is a symbol plus an
            // addend.
            region::Target::Here(_) | region::Target::Pool => {
                std::borrow::Cow::Borrowed(POOL_ANCHOR)
            }
            region::Target::Zero => std::borrow::Cow::Borrowed(ZERO_ANCHOR),
        }
    }
    // Mach-O carries an instruction's addend in a signed 24-bit field
    // (`object.rs`), so a pool slot further than that from the last anchor
    // gets an anchor of its own, defined at the slot. Every reference into the pool, a pool word's
    // included, names the last anchor at or before the byte it reaches, so a
    // linker that splits the pool at its symbols keeps each piece whole.
    // A pool no longer than that has the one anchor, since every slot is in
    // it, and needs no scan to say so: most units' pools are far shorter.
    let pool_slot =
        |r: &region::Reloc| matches!(r.target, region::Target::Pool).then_some(r.addend);
    let mut anchors: Vec<i64> = vec![0];
    if emitted.pool.len() as u64 > object::MAX_ADDEND.unsigned_abs() {
        let mut slots: Vec<i64> = emitted.code_relocs.iter().filter_map(pool_slot).collect();
        slots.sort_unstable();
        let mut last = 0;
        for slot in slots {
            if slot.saturating_sub(last) > object::MAX_ADDEND {
                anchors.push(slot);
                last = slot;
            }
        }
    }
    // Most relocations name the pool or a function of the program, so those
    // two remember their symbol rather than hashing its name every time.
    let mut pool_sym: Vec<Option<usize>> = vec![None; anchors.len()];
    let mut func_sym: crate::hash::Map<FuncIdx, usize> = crate::hash::Map::default();
    // A runtime symbol a stencil names is a borrowed literal, so where it lies
    // stands for its name and a call need not hash the name again. Its length
    // too: one literal may lie at the start of another.
    let mut literal_sym: crate::hash::Map<(*const u8, usize), usize> = crate::hash::Map::default();
    // Where the code's relocations end, which is where a shim's go.
    let code_relocs = emitted.code_relocs.len();
    out.reserve(code_relocs.saturating_add(emitted.pool_relocs.len()));
    for (section, r) in emitted
        .code_relocs
        .iter()
        .map(|r| (CODE, r))
        .chain(emitted.pool_relocs.iter().map(|r| (POOL, r)))
    {
        let (sym, addend) = match r.target {
            region::Target::Here(_) | region::Target::Pool => {
                let k = anchors
                    .partition_point(|a| *a <= r.addend)
                    .saturating_sub(1);
                let at = anchors.get(k).copied().unwrap_or(0);
                #[expect(
                    clippy::indexing_slicing,
                    reason = "`k` is a position in `anchors`, which `pool_sym` is as long as"
                )]
                let sym = *pool_sym[k]
                    .get_or_insert_with(|| want(&mut symbols, &mut index, &pool_anchor(k)));
                (sym, r.addend.saturating_sub(at))
            }
            region::Target::Zero => (want(&mut symbols, &mut index, ZERO_ANCHOR), r.addend),
            region::Target::Func(f) => (
                *func_sym.entry(f).or_insert_with(|| {
                    want(&mut symbols, &mut index, &name_of(program, &r.target))
                }),
                r.addend,
            ),
            region::Target::Symbol(std::borrow::Cow::Borrowed(s)) => (
                *literal_sym
                    .entry((s.as_ptr(), s.len()))
                    .or_insert_with(|| want(&mut symbols, &mut index, s)),
                r.addend,
            ),
            region::Target::Symbol(_) => (
                want(&mut symbols, &mut index, &name_of(program, &r.target)),
                r.addend,
            ),
        };
        out.push(object::Reloc {
            section,
            offset: r.at,
            kind: r.kind,
            symbol: sym,
            addend,
        });
    }
    for (k, at) in anchors.iter().enumerate() {
        let anchor = want(&mut symbols, &mut index, &pool_anchor(k));
        let def = object::Definition {
            section: POOL,
            offset: at.unsigned_abs(),
        };
        define(&mut symbols, anchor, def, false, false);
    }

    // The three sections a unit has, under whichever container's names. Only
    // the spelling differs: a Mach-O section is `segment,section` and an ELF
    // one is a name and a flag word, and `elf.rs` reads the flags off
    // `attributes` and `zerofill` exactly as `object.rs` does.
    let (text, text_seg) = if target.is_elf() {
        (".text", "")
    } else {
        ("__text", "__TEXT")
    };
    // **`.data.rel.ro` and not `.rodata`**, which is the ELF spelling of the
    // `__DATA_CONST,__const` beside it rather than a different decision. The
    // pool holds *addresses* — every `Abs64` in `pool_relocs` writes one — and
    // in a position-independent executable an address is not known until the
    // image is placed, so the word has to be written at startup. A linker
    // asked to put a run-time-written word in a read-only section refuses:
    // `mold: relocation at offset 0x8 against symbol `buri$stencil$pool` can
    // not be used; recompile with -fPIC`, which is what a `-static-pie` link
    // of a `.rodata` pool actually says. `.data.rel.ro` is the section the ELF
    // world has for exactly this — writable while the dynamic relocations are
    // applied, then folded into the `PT_GNU_RELRO` segment and made read-only
    // again before `main` — so the constant pool ends up as constant as it was,
    // one page later. Mach-O's `__DATA_CONST` has always been the same bargain,
    // which is why only the spelling differs here.
    let (const_, const_seg) = if target.is_elf() {
        (".data.rel.ro", "")
    } else {
        ("__const", "__DATA_CONST")
    };
    let (bss, bss_seg) = if target.is_elf() {
        (".bss", "")
    } else {
        ("__bss", "__DATA")
    };
    // Every section but the code, which goes in front once its bytes are final.
    let mut sections = vec![object::Section {
        name: const_,
        segment: const_seg,
        align: if target.is_arm64() {
            region::POOL_ALIGN
        } else {
            region::POOL_ALIGN_X86_64
        },
        attributes: 0,
        zerofill: 0,
        group: None,
        data: emitted.pool,
    }];
    let zero = emitted.zero;

    if !placed.is_empty() {
        let at = sections.len().saturating_add(1);
        let (section, starts) = sites::section(
            program,
            target,
            &placed,
            at,
            |name| want(&mut symbols, &mut index, name),
            &mut out,
        );
        sections.push(section);
        // ELF keeps or drops the whole section with the unit's code
        // (`SHF_LINK_ORDER`), so only Mach-O's blocks need a symbol each.
        for offset in starts.into_iter().filter(|_| !target.is_elf()) {
            symbols.push(object::Symbol {
                name: String::from("buri$sites"),
                defined: Some(object::Definition {
                    section: at,
                    offset,
                }),
                global: false,
                weak: false,
            });
        }
    }

    let shims_had = !shims.is_empty();
    if shims_had {
        // The shims go after the bodies rather than before them, so that the
        // offsets the bodies' relocations name stay where they are, and so do
        // their relocations: after the code's and before the pool's, which
        // keeps them in the order `object.rs` writes them in.
        let mut relocs = Vec::new();
        for (name, shim) in shims {
            while !code.len().is_multiple_of(16) {
                code.push(0);
            }
            let at = code.len() as u64;
            code.extend_from_slice(&shim.bytes);
            let ix = want(&mut symbols, &mut index, &name);
            let def = object::Definition {
                section: 0,
                offset: at,
            };
            define(&mut symbols, ix, def, true, false);
            for (off, kind, target, addend) in shim.relocs {
                let sym = want(&mut symbols, &mut index, &name_of(program, &target));
                relocs.push(object::Reloc {
                    section: CODE,
                    offset: at.saturating_add(off),
                    kind,
                    symbol: sym,
                    addend,
                });
            }
        }
        out.splice(code_relocs..code_relocs, relocs);
        // The Buri stack, in its own zero-filled section so that it costs no
        // bytes in the object or in the artifact.
        sections.push(object::Section {
            name: bss,
            segment: bss_seg,
            align: asm::STACK_ALIGN,
            attributes: 0,
            zerofill: asm::STACK_BYTES,
            group: None,
            data: Vec::new(),
        });
        let stack = want(&mut symbols, &mut index, asm::STACK_SYMBOL);
        let def = object::Definition {
            section: sections.len(),
            offset: 0,
        };
        define(&mut symbols, stack, def, true, false);
    }
    // The constant lists' blocks (`region::Target::Zero`), zero-filled too:
    // after the stack's guard where the unit has the stack, so that there is
    // one zero-filled section either way.
    if zero > 0 {
        let offset = if shims_had { asm::STACK_BYTES } else { 0 };
        if offset == 0 {
            sections.push(object::Section {
                name: bss,
                segment: bss_seg,
                align: 4,
                attributes: 0,
                zerofill: 0,
                group: None,
                data: Vec::new(),
            });
        }
        (sections.last_mut().into_iter()).for_each(|s| s.zerofill = offset.saturating_add(zero));
        let anchor = want(&mut symbols, &mut index, ZERO_ANCHOR);
        let def = object::Definition {
            section: sections.len(),
            offset,
        };
        define(&mut symbols, anchor, def, false, false);
    }
    #[expect(
        clippy::indexing_slicing,
        reason = "`want` filed each name under the index of the symbol it pushed"
    )]
    for (name, i) in index {
        symbols[i].name = name;
    }

    if target.is_elf() {
        let first = sections.len().saturating_add(1);
        sections.extend(carve(&mut code, &mut symbols, &mut out, &glue, first));
    }
    sections.insert(
        CODE,
        object::Section {
            name: text,
            segment: text_seg,
            align: region::CODE_ALIGN,
            attributes: object::CODE_ATTRIBUTES,
            zerofill: 0,
            group: None,
            data: code,
        },
    );
    let bytes = if target.is_elf() {
        elf::write(target, &sections, &symbols, &out)
    } else {
        object::write(&sections, &symbols, &out)
    }
    .map_err(|e| vec![e])?;

    // No key: the `codegen` key is the build system's (`Backend::emit`), and
    // `build::actions::unit_hashes` computed it before this unit was asked for.
    Ok(Emitted {
        name: format!("{name}.o"),
        key: None,
        bytes,
    })
}

/// Moves each glue function out of the code section into a section of its
/// own, for ELF. The new sections are numbered from `first`.
///
/// ELF has no `.subsections_via_symbols`: the linker discards whole sections,
/// so one weak definition per COMDAT group is what lets it keep one copy of the
/// glue per program. A repeat copy (a local symbol) gets a section with no
/// group, which `--gc-sections` drops because nothing references it.
///
/// Nothing branches into a glue body without a relocation, and a body's own
/// branches stay inside it, so cutting the bytes out moves every offset after
/// them back by the bytes removed and changes nothing else.
fn carve(
    code: &mut Vec<u8>,
    symbols: &mut [object::Symbol],
    relocs: &mut [object::Reloc],
    glue: &[(usize, u64, u64)],
    first: usize,
) -> Vec<object::Section> {
    let mut cuts: Vec<(usize, u64, u64)> = glue.to_vec();
    cuts.sort_by_key(|c| c.1);
    // `upto[k]`: the bytes the first `k` cuts remove.
    let upto: Vec<u64> = std::iter::once(0)
        .chain(cuts.iter().scan(0u64, |sum, (_, at, end)| {
            *sum = sum.saturating_add(end.saturating_sub(*at));
            Some(*sum)
        }))
        .collect();
    // Where an offset in the old code section lands: a carved section and the
    // offset within it, or the code section and the offset less what was cut
    // before it. The cuts don't overlap, so only the last one starting at or
    // before the offset can hold it, and a binary search finds that one: a
    // walk of the cuts for every symbol and relocation was quadratic in a
    // unit's glue.
    let searched = std::cell::Cell::new(0usize);
    let place = |offset: u64| -> (usize, u64) {
        let k = cuts.partition_point(|c| {
            searched.set(searched.get().saturating_add(1));
            c.1 <= offset
        });
        match cuts.get(k.wrapping_sub(1)).filter(|c| offset < c.2) {
            Some((_, at, _)) => (
                first.saturating_add(k.saturating_sub(1)),
                offset.saturating_sub(*at),
            ),
            None => (
                CODE,
                offset.saturating_sub(upto.get(k).copied().unwrap_or(0)),
            ),
        }
    };
    for s in symbols.iter_mut() {
        if let Some(d) = s.defined.as_mut().filter(|d| d.section == CODE) {
            (d.section, d.offset) = place(d.offset);
        }
    }
    for r in relocs.iter_mut().filter(|r| r.section == CODE) {
        (r.section, r.offset) = place(r.offset);
    }
    crate::profile::work(crate::profile::Work::GlueCutsSearched, searched.get());
    let mut kept = Vec::with_capacity(code.len());
    let mut sections = Vec::with_capacity(cuts.len());
    let mut from = 0u64;
    for (sym, at, end) in &cuts {
        kept.extend_from_slice(code.get(from as usize..*at as usize).unwrap_or_default());
        let symbol = symbols.get(*sym);
        sections.push(object::Section {
            name: ".text",
            segment: "",
            align: region::CODE_ALIGN,
            attributes: object::CODE_ATTRIBUTES,
            zerofill: 0,
            group: symbol.is_some_and(|s| s.weak).then_some(*sym),
            data: code
                .get(*at as usize..*end as usize)
                .unwrap_or_default()
                .to_vec(),
        });
        from = *end;
    }
    kept.extend_from_slice(code.get(from as usize..).unwrap_or_default());
    *code = kept;
    sections
}

/// The local symbol every pool offset is measured from.
///
/// `$` cannot appear in a Buri path, so no `ir::Func::symbol` can collide with
/// it (`monomorphize::Func::symbol`).
const POOL_ANCHOR: &str = "buri$stencil$pool";

/// The local symbol every offset into the unit's zero-filled blocks is
/// measured from (`region::Target::Zero`).
const ZERO_ANCHOR: &str = "buri$stencil$zero";

/// The pool's `k`th anchor: [`POOL_ANCHOR`] itself, then one per stretch of
/// the pool past what an instruction's addend reaches.
fn pool_anchor(k: usize) -> std::borrow::Cow<'static, str> {
    if k == 0 {
        std::borrow::Cow::Borrowed(POOL_ANCHOR)
    } else {
        std::borrow::Cow::Owned(format!("{POOL_ANCHOR}${k}"))
    }
}

/// The sections a unit's object has, in the order `object::write` takes them:
/// the code, the constant pool, the places its aborts name ([`sites`]) where
/// it has any, and — in the unit that owns `main` — the Buri stack, which has
/// to be last because it is the zero-filled one. The constant lists' blocks
/// are zero-filled too, after the stack or in a section of their own.
const CODE: usize = 0;
const POOL: usize = 1;

/// Where a `main` returning `Result<(), Str>` keeps its answer.
///
/// Read off `middle::layout` here so that `asm.rs` never learns a layout rule.
fn main_result(program: &ir::Program, tables: &Tables, e: ir::EnumTy) -> asm::MainResult {
    let mut layouts = Layouts::new(tables);
    let l = layouts.of_enum(&program.types.enum_head(e));
    let (repr, variants) = (&l.repr, &l.variants);
    // `.Err(msg)`'s payload is a `Str` at the variant's first field.
    let payload = variants.get(VariantId::ERR).get(FieldId::FIRST).bytes();
    let message = (
        payload,
        payload.saturating_add(8),
        payload.saturating_add(16),
    );
    match repr {
        EnumRepr::Bare { tag } | EnumRepr::Tagged { tag, .. } => asm::MainResult {
            tag: (0, tag.size()),
            niche: None,
            message,
        },
        EnumRepr::Niche { null_at, .. } => asm::MainResult {
            tag: (null_at.bytes(), 8),
            niche: Some(null_at.bytes()),
            message,
        },
        EnumRepr::PointerNiche { .. } => asm::MainResult {
            tag: (0, 8),
            niche: Some(0),
            message,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_backend_is_named_in_every_key_it_produces() {
        assert_eq!(Stencil.name(), "stencil");
    }

    /// The identity has to move when the stencils do, because the stencils are
    /// most of what the emitted bytes are.
    #[test]
    fn the_identity_is_the_librarys_hash() {
        let id = Stencil.identity();
        assert!(id.starts_with("stencil "), "{id}");
        // One digest per target, space-separated after the name.
        assert_eq!(
            id.len(),
            "stencil".len() + abi::StencilTarget::ALL.len() * (1 + 64)
        );
    }

    /// `library` indexes `LIBS` by a target's position in
    /// `StencilTarget::ALL`, so the two must not drift: a slot that held another
    /// target's library would serve arm64 stencils to an x86-64 build.
    #[test]
    fn the_libraries_are_indexed_by_their_own_order() {
        for (i, t) in abi::StencilTarget::ALL.iter().enumerate() {
            assert_eq!(abi::StencilTarget::ALL.iter().position(|x| x == t), Some(i));
        }
        // And no two targets share a blob.
        for a in abi::StencilTarget::ALL {
            for b in abi::StencilTarget::ALL {
                if a != b && available_for(a) {
                    assert_ne!(blob(a).1, blob(b).1, "{} and {}", a.slug(), b.slug());
                }
            }
        }
    }

    /// `Library::fold_twin` and `Library::fold_twins` answer by index what the
    /// emitter used to ask by name, and they must agree for **every** stencil
    /// in every library this toolchain baked.
    ///
    /// A twin that the index missed is a fold that stops being applied — the
    /// emitted code stays correct and gets bigger and slower, which is exactly
    /// the kind of regression no other test in this file would notice.
    #[test]
    fn every_fold_twin_is_found_by_index_and_by_name() {
        for t in abi::StencilTarget::ALL {
            if !available_for(t) {
                continue;
            }
            let lib = load(t).expect("a library this toolchain baked decodes");
            let mut twins = 0usize;
            for (i, st) in lib.iter().enumerate() {
                for (k, suffix) in library::FOLD_SUFFIXES.iter().enumerate() {
                    let by_name = lib.get(&format!("{}{suffix}", st.name)).map(|f| &f.name);
                    let by_index = lib.fold_twin(i, k).map(|f| &f.name);
                    assert_eq!(by_name, by_index, "{} {}{suffix}", t.slug(), st.name);
                    twins += usize::from(by_index.is_some());
                }
                // The emitter asks for them all at once, in slot order.
                let each: Vec<&String> = (0..library::FOLD_SUFFIXES.len())
                    .filter_map(|k| lib.fold_twin(i, k))
                    .map(|f| &f.name)
                    .collect();
                let all: Vec<&String> = lib.fold_twins(st).map(|f| &f.name).collect();
                assert_eq!(all, each, "{} {}", t.slug(), st.name);
            }
            // A library with no twins at all would make the assertion above
            // vacuous. The folds are an AArch64 `imm12` question
            // (`extract::fold_addressing`), so it is the arm64 libraries that
            // have to have some.
            assert_eq!(
                twins > 0,
                t.is_arm64(),
                "{} has {twins} folded twins",
                t.slug()
            );
        }
    }

    /// A narrow twin is its stencil less one word per pair it turned into a
    /// `movz`, ending in the same continuation, and the arm64 libraries have
    /// them: a twin that stopped being built would only make code slower.
    #[test]
    fn every_narrow_twin_drops_one_word_per_pair() {
        for t in abi::StencilTarget::ALL {
            if !available_for(t) {
                continue;
            }
            let lib = load(t).expect("a library this toolchain baked decodes");
            let mut twins = 0usize;
            for st in lib.iter() {
                let Some(n) = st.narrow.as_deref() else {
                    continue;
                };
                twins += 1;
                let movz: usize = n.holes.iter().map(|h| h.movz.len()).sum();
                assert!(movz > 0, "{}", st.name);
                assert_eq!(n.code.len() + 4 * movz, st.code.len(), "{}", st.name);
                for (h, m) in st.holes.iter().zip(&n.holes) {
                    assert_eq!(h.name, m.name, "{}", st.name);
                    assert_eq!(h.pairs.len(), m.pairs.len() + m.movz.len(), "{}", st.name);
                }
                let tail =
                    |s: &library::Stencil| s.tail.map(|i| s.holes.get(i).map(|h| h.name.clone()));
                assert_eq!(tail(st), tail(n), "{}", st.name);
            }
            assert_eq!(
                twins > 0,
                t.is_arm64(),
                "{} has {twins} narrow twins",
                t.slug()
            );
        }
    }

    /// The extractor's name guard, asserted against the libraries this
    /// toolchain actually baked rather than against a synthetic name.
    ///
    /// `library::refuse_hole_name` is what makes a compiler that outlines half
    /// a stencil a build failure; this is the standing check that it did. Before
    /// it existed the `macos-arm64` blob shipped a `Branch` hole named
    /// `st_decref_drop.cold.1` — a jump into a function no library carries — and
    /// nothing in the tree said so, because the only reader that noticed was
    /// ELF's and it noticed the *section*, not the name.
    ///
    /// Stencil names are not checked here: a library key is `bin/add/i64/ff/f`
    /// and its variants, which is not a C identifier and is not meant to be.
    /// The extractor checks the C function name, which is, and does it before
    /// the key is assigned.
    #[test]
    fn no_shipped_hole_names_a_function_the_compiler_invented() {
        for t in abi::StencilTarget::ALL {
            let Ok(lib) = load(t) else { continue };
            for s in lib.iter() {
                for h in &s.holes {
                    assert_eq!(
                        names::outlining_artifact(&h.name.to_string()),
                        None,
                        "{}: {} reaches {}",
                        t.slug(),
                        s.name,
                        h.name
                    );
                }
            }
        }
    }

    /// `jit::Key` cuts a spelling at `KEY_INLINE` bytes. That is only a miss
    /// while every name is shorter, so a cut key names nothing.
    #[test]
    fn every_shipped_name_is_shorter_than_a_key() {
        for t in abi::StencilTarget::ALL {
            let Ok(lib) = load(t) else { continue };
            for s in lib.iter() {
                assert!(s.name.len() < jit::KEY_INLINE, "{}: {}", t.slug(), s.name);
            }
        }
    }

    /// The emitter writes every patch over bytes it has just copied, without
    /// a check: each site a hole names has its whole field inside the stencil.
    /// The elided tail branch is inside it too, and an x86-64 literal rewrite
    /// has its whole seven-byte instruction there.
    #[test]
    fn the_shipped_patch_sites_are_inside_their_stencils() {
        for t in abi::StencilTarget::ALL {
            let Ok(lib) = load(t) else { continue };
            for s in lib.iter() {
                let len = s.code.len() as u64;
                let inside = |off: u32| u64::from(off) + 4 <= len;
                for h in &s.holes {
                    let fields = h
                        .branches
                        .iter()
                        .chain(&h.conds)
                        .chain(h.lo12.iter().map(|(o, _)| o))
                        .chain(h.pairs.iter().flat_map(|(a, b)| [a, b]));
                    for off in fields {
                        // An x86-64 pair's first offset is an instruction's
                        // end, which may be the stencil's.
                        let x86_end = !t.is_arm64() && h.pairs.iter().any(|(e, _)| e == off);
                        assert!(
                            inside(*off) || (x86_end && u64::from(*off) <= len),
                            "{}: {} {} at {off}",
                            t.slug(),
                            s.name,
                            h.name
                        );
                    }
                    if !t.is_arm64() && h.kind == library::HoleKind::Imm32 {
                        for (end, field) in &h.pairs {
                            assert!(*end == field + 4 && *end >= 7, "{}: {}", t.slug(), s.name);
                        }
                    }
                }
                if s.tail.is_some() {
                    let tail = if t.is_arm64() { 4 } else { 5 };
                    assert!(len >= tail, "{}: {}", t.slug(), s.name);
                }
            }
        }
    }

    /// A host with a library must have one that decodes; a host without must
    /// say so rather than fail to build.
    #[test]
    fn the_library_matches_its_availability() {
        for t in abi::StencilTarget::ALL {
            assert_eq!(available_for(t), load(t).is_ok(), "{}", t.slug());
        }
    }

    /// `AVAILABLE` is "this host can build a runnable program", which needs the
    /// host's own library.
    #[test]
    fn availability_on_this_host_implies_a_library() {
        if AVAILABLE {
            let host = host_stencil_target().expect("an available host has a stencil target");
            assert!(
                available_for(host),
                "{} is available with no library",
                host.slug()
            );
        }
    }

    /// **Every slots-only runtime call has to arrive folded, or it is a
    /// pessimisation rather than an optimisation.**
    ///
    /// `rtcall::c_call_to` chooses the `crts` family on the belief that each of
    /// its argument holes becomes the `imm12` of one load. Unfolded, the same
    /// stencil materialises an offset into a register per argument and the call
    /// is *longer* than the array-passing form it replaced — and nothing at run
    /// time would say so, because both compute the same answer. `Jit::emit`
    /// silently takes the unfolded twin when there is no folded one, so the
    /// check belongs here, against the library the toolchain actually built.
    #[test]
    fn every_slots_runtime_call_has_a_folded_twin_that_is_shorter() {
        let Ok(lib) = load(abi::StencilTarget::MacosArm64) else {
            return;
        };
        let mut checked = 0;
        for ni in 0..=abi::MAX_INT_ARGS {
            for nf in 0..=abi::MAX_FLOAT_ARGS {
                for ret in ["v", "i", "w", "d", "b", "h", "u"] {
                    let key = format!("crts/{ni}/{nf}/{ret}");
                    let plain = lib.get(&key).unwrap_or_else(|| panic!("no {key}"));
                    checked += 1;
                    // The one shape with nothing to fold: no arguments and no
                    // result, so no offset appears in it at all.
                    let holes = ni + nf + usize::from(ret != "v");
                    if holes == 0 {
                        continue;
                    }
                    let folded = lib
                        .get(&format!("{key}+fold"))
                        .unwrap_or_else(|| panic!("{key} has no folded twin"));
                    assert!(
                        folded.code.len() < plain.code.len(),
                        "{key}: folded {} is not shorter than unfolded {}",
                        folded.code.len(),
                        plain.code.len()
                    );
                    // One `imm12` site per argument, plus the destination where
                    // the shape has one: a hole left with an `adrp`/`add` pair
                    // is an argument the fold did not reach.
                    let sites: usize = folded.holes.iter().map(|h| h.lo12.len()).sum();
                    let pairs: usize = folded.holes.iter().map(|h| h.pairs.len()).sum();
                    assert_eq!(
                        (sites, pairs),
                        (holes, 0),
                        "{key}: {ni} + {nf} arguments, {sites} folded and {pairs} not"
                    );
                }
            }
        }
        assert_eq!(
            checked,
            (abi::MAX_INT_ARGS + 1) * (abi::MAX_FLOAT_ARGS + 1) * 7
        );
    }
    /// A stencil key without its fold suffixes: the operation and operand
    /// shape the emitter looks up, before `Jit::emit` narrows to whichever
    /// twin's fields the operands fit.
    #[cfg(test)]
    fn base_keys(lib: &library::Library) -> std::collections::BTreeSet<String> {
        lib.keys()
            .map(|k| k.split('+').next().unwrap_or(k).to_string())
            .collect()
    }

    /// **The two arm64 libraries must cover exactly the same operations.**
    ///
    /// This is the check that makes `linux-arm64` a container port rather than
    /// a second backend. The *bytes* are not the same and are not expected to
    /// be — Darwin's arm64 ABI mandates a frame record, so a stencil that makes
    /// a call opens with `stp x29, x30, [sp, #-16]!` where Linux's opens with
    /// `str x30, [sp, #-16]!`, and the two drivers schedule differently — but
    /// every key the emitter can ask for has to exist on both, or a program
    /// that compiles for macOS would be refused for Linux with no reason a user
    /// could act on.
    ///
    /// Fold *twins* are deliberately not compared: whether `+ifold` applies is
    /// a property of the instructions clang chose, so the two libraries differ
    /// by a few dozen twins in both directions and `Jit::emit` already falls
    /// back to the unfolded key when a twin is absent.
    #[test]
    fn the_two_arm64_libraries_cover_the_same_operations() {
        let (Ok(m), Ok(l)) = (
            load(abi::StencilTarget::MacosArm64),
            load(abi::StencilTarget::LinuxArm64),
        ) else {
            return;
        };
        let (bm, bl) = (base_keys(m), base_keys(l));
        let only_macos: Vec<&String> = bm.difference(&bl).collect();
        let only_linux: Vec<&String> = bl.difference(&bm).collect();
        assert!(
            only_macos.is_empty() && only_linux.is_empty(),
            "only macos-arm64: {only_macos:?}; only linux-arm64: {only_linux:?}"
        );
        assert!(bm.len() > 10_000, "{} base keys is not a library", bm.len());
    }

    /// **The three libraries cover exactly the same operations.**
    ///
    /// x86-64 used to drop thirty keys of thirteen thousand nine hundred, in
    /// three families where AArch64 has an instruction and x86-64 has a
    /// constant clang spilled into `.rodata`:
    ///
    ///  * `un/neg/f32`, `un/neg/f64` — `fneg` against an `xorps` with a sign
    ///    mask;
    ///  * `cvt/u2f` — `ucvtf` against the two-bias `unsigned long long` to
    ///    `double` sequence;
    ///  * `chk/div/i128` — the 128-bit divide's zero check, which spills its
    ///    comparison constant.
    ///
    /// The spilled bytes now travel with the stencil and the emitter copies
    /// them into the unit's own constant pool (`library::ConstRef`), so the
    /// list is empty and this asserts that it stays empty. A drop that
    /// reappeared would be a silent loss of coverage on the one target that has
    /// no second backend behind it.
    #[test]
    fn the_x86_64_library_covers_what_the_arm64_ones_do() {
        let (Ok(m), Ok(x)) = (
            load(abi::StencilTarget::MacosArm64),
            load(abi::StencilTarget::LinuxX86_64),
        ) else {
            return;
        };
        let missing: Vec<String> = base_keys(m).difference(&base_keys(x)).cloned().collect();
        assert!(missing.is_empty(), "x86-64 has no {missing:?}");
    }

    /// **No arm64 stencil fuses a multiply and an add.** A fused `a * b + c`
    /// rounds once where LLVM and JavaScript round twice, so it prints
    /// different bits. Baseline x86-64 has no FMA, so arm64 is where it can happen.
    #[test]
    fn no_stencil_fuses_a_multiply_and_an_add() {
        for t in [
            abi::StencilTarget::MacosArm64,
            abi::StencilTarget::LinuxArm64,
        ] {
            let Ok(lib) = load(t) else { continue };
            for s in lib.iter() {
                for w in s.code.as_chunks::<4>().0 {
                    let w = u32::from_le_bytes(*w);
                    // `fmadd`/`fmsub`/`fnmadd`/`fnmsub`, then vector `fmla`/`fmls`.
                    let scalar = w & 0xff00_0000 == 0x1f00_0000;
                    let vector = w & 0xbf20_fc00 == 0x0e20_cc00;
                    assert!(
                        !scalar && !vector,
                        "{} fuses: {w:#010x} in {}",
                        s.name,
                        t.slug()
                    );
                }
            }
        }
    }

    /// And the spilled constants are actually carried, rather than the three
    /// families having quietly stopped needing them: a `cvt/u2f` with no
    /// `ConstRef` would be a stencil reading `.rodata` that is not there.
    #[test]
    fn the_spilled_constant_families_carry_their_bytes() {
        let Ok(x) = load(abi::StencilTarget::LinuxX86_64) else {
            return;
        };
        let s = x.get("cvt/u2f").unwrap_or_else(|| panic!("no cvt/u2f"));
        assert!(
            !s.const_refs.is_empty(),
            "cvt/u2f reads no spilled constant"
        );
        let carriers = x.iter().filter(|s| !s.const_refs.is_empty()).count();
        assert!(
            carriers >= 4,
            "only {carriers} stencils carry spilled constants"
        );
        for s in x.iter() {
            assert_eq!(s.consts.is_empty(), s.const_refs.is_empty(), "{}", s.name);
            assert!(
                s.consts_align <= 16,
                "{} asks for {} alignment",
                s.name,
                s.consts_align
            );
            for c in &s.const_refs {
                assert!(
                    c.insn_end > c.field,
                    "{}: a field past its instruction",
                    s.name
                );
                assert!(
                    c.insn_end - c.field <= 8,
                    "{}: an eight-byte trailer",
                    s.name
                );
                assert!(
                    (c.at as usize) < s.consts.len(),
                    "{}: a reference past the bytes",
                    s.name
                );
                assert!(
                    (c.insn_end as usize) <= s.code.len(),
                    "{}: a field outside the body",
                    s.name
                );
            }
        }
        // No AArch64 stencil has any: `extract.rs` refuses an object that
        // spilled anything at all.
        let Ok(m) = load(abi::StencilTarget::MacosArm64) else {
            return;
        };
        assert!(m
            .iter()
            .all(|s| s.const_refs.is_empty() && s.consts.is_empty()));
    }

    /// Every key in the x86-64 library has exactly one entry — no fold twins —
    /// which is `x86.rs`'s claim that three of the four AArch64 folds are
    /// answered by the instruction set. A `+fold` key here would mean the
    /// arm64 rewrites had been let loose on x86-64 bytes.
    #[test]
    fn the_x86_64_library_has_no_folded_twins() {
        let Ok(x) = load(abi::StencilTarget::LinuxX86_64) else {
            return;
        };
        assert!(
            !x.keys().any(|k| k.contains('+')),
            "the x86-64 library has fold twins, which nothing produces"
        );
        assert_eq!(x.len(), base_keys(x).len());
    }
}
