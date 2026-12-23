//! Turning codegen units into an executable.
//!
//! This is the native platforms' linker, [`CDriver`], and the
//! directory layout the link step works in. It lives under `build/` rather than
//! under `backend/` on purpose: `stencil` and `llvm` both hand their objects
//! to the same linker, so a linker is not a property of a backend — and what is
//! in here is *not* code generation. It is process invocation, `PATH` probing,
//! a manifest file, and a cache key, which is the build system's subject
//! matter.
//!
//! # The invocation
//!
//! **The link is always driven through the platform C compiler**, never by
//! invoking `ld` directly. The driver is what knows
//! where `crt1.o`, `libc`, and `libSystem.tbd` live, which SDK is selected, and
//! what a `-syslibroot` should be; reimplementing that is reimplementing the
//! part of a toolchain that changes with every OS release. The driver is asked
//! once per toolchain what it would run (`-###`), and later links run that
//! linker command directly ([`Replay`]); the driver still chose every flag.
//! Which *linker* the driver runs is chosen with `-fuse-ld=`:
//!
//! ```text
//! linux   cc -fuse-ld=mold  -o A u0.o u1.o libburi_rt.a -Wl,--build-id=none -Wl,--gc-sections \
//!            --target=aarch64-unknown-linux-musl -B musl/lib -L musl/lib \
//!            -L /usr/lib/gcc/aarch64-linux-gnu/15 -static-pie -unwindlib=none -lunwind
//!         cc -fuse-ld=lld   ...                          (mold absent)
//!         cc                ...                          (neither present)
//! macos   cc -fuse-ld=lld   -o A u0.o u1.o libburi_rt.a -Wl,-dead_strip
//!         cc                ...                          (ld64.lld absent)
//! ```
//!
//! **That rule is narrowed on Linux and not reversed.** The extra flags answer
//! one question — *which libc* — with bytes this binary carries
//! ([`crate::build::musl`]) rather than with whatever is in `/usr/lib`, and
//! they answer it by putting one directory in front of the driver's own search
//! path. **Which files a link needs, and in what order, stays entirely the
//! driver's**: clang is what knows that `-static-pie` selects `rcrt1.o` over
//! `crt1.o` and `crtbeginS.o` over `crtbegin.o`, and where `crti.o … crtn.o`
//! bracket the inputs. `-nostdlib` with a hand-assembled crt sequence was the
//! alternative and was rejected on exactly that: five objects in a fixed order
//! is the part of a link that changes with a libc release, and it is already
//! inside the driver.
//!
//! The one library the driver must **not** choose is the unwinder. Its default
//! is glibc's `libgcc_eh.a`, which is not libc-neutral: a link that keeps it
//! ends at `undefined symbol: _dl_find_object`, glibc's unwinder reaching for a
//! glibc-only loader entry point from inside a binary that has just left glibc
//! behind. `-unwindlib=none` drops it and `-lunwind` names the baked
//! `libunwind.a`. `-lgcc` and `-lc` stay the driver's: `-lc` finds the staged
//! `libc.a` because `-L musl/lib` is searched first, and `-lgcc` finds the
//! host's `libgcc.a` through a second `-L` the driver names
//! (`-print-libgcc-file-name`, asked without `--target=`). It is compiler
//! builtins — `__addtf3` and its family, arithmetic that knows nothing about a
//! libc, and which **musl's own `libc.a` needs** in order to print a
//! long double.
//!
//! mold first on Linux because it is 3-10x faster than lld on its own
//! benchmarks; mold is **not** an option on macOS (it is ELF-only, and its
//! Mach-O fork `sold` was archived in November 2024), so there the choice is
//! `ld64.lld` or Apple's own `ld`. `ld64.lld` is preferred when it is on `PATH`
//! because the toolchain's devShell puts it there, and a linker that came with
//! the pinned toolchain is a linker that is the same on every machine — which
//! is the property `--check-reproducible` is about. When it is absent the
//! system linker does the job — it is what every macOS SDK assumption is built
//! around — and either way the fallback is not a failure mode: **there is
//! no case in which a build fails for want of a particular linker**, and no
//! flag that has to be set to get a working one.
//!
//! A replayed link goes through `<linker>-resident` when that sits beside the
//! linker ([`resident`]): one process that starts lld once and forks a child
//! per link, rather than a linker started per link.
//!
//! **The release archives ship lld**, as `libexec/buri/ld64.lld` on macOS and
//! `libexec/buri/ld.lld` on Linux, with its resident form beside it
//! (`.github/linker.sh`). That one comes before the one on `PATH`. One that
//! doesn't start on this machine is passed over with a warning, and the links
//! use the next choice ([`shipped`]).
//!
//! `BURI_LINKER` forces the choice — `mold`, `lld`, or `cc` — and is the escape
//! hatch for a `cc` too old to understand `-fuse-ld=mold`. It is not a hole in
//! hermeticity: the linker's name and version are in the `link` key
//! ([`CDriver::version`]), so two choices are two cache entries rather than one
//! entry that might hold either's bytes.
//!
//! # Which libc, on Linux
//!
//! **A Linux artifact is a static-PIE musl executable, or it is a refusal.**
//! The output's portability is a property of the toolchain rather than of the
//! machine that ran it: the executable `buri build` produces has to run on a
//! Linux that is not this one, and a glibc link cannot promise that. A
//! statically linked glibc still dlopens a matching `libnss_*.so` from inside
//! `getaddrinfo`, so the "static" binary resolves no hostnames on the older
//! machine the staticness was for. musl was designed for this link.
//!
//! Three tiers, in order, and `BURI_MUSL` (`baked` | `system` | `off`, and
//! nothing else — `forced_libc` refuses a fourth spelling rather than ignoring
//! it) forces the choice the way `BURI_LINKER` forces the flavour:
//!
//! 1. **Baked** — `cli/build.rs` copied musl's `libc.a`, `libunwind.a` and the
//!    nine crt objects out of this rustc's self-contained directory, and
//!    [`CDriver::stage_libc`] stages them into `<link dir>/musl/lib` for
//!    `-B musl/lib -L musl/lib` to find. Needs a driver that
//!    understands `--target=<musl triple>`, which is [`accepts_target`]'s one
//!    memoized probe.
//! 2. **System** — the host is itself musl (Alpine: `cc -dumpmachine` says so)
//!    or carries a `musl-clang`/`musl-gcc` wrapper. The wrapper becomes the
//!    driver, `-static-pie` still goes on the line, and nothing points it
//!    anywhere: the machine's musl is already the driver's own libc.
//! 3. **Neither** — [`select`] refuses. There is no silent glibc fallback,
//!    because the failure it would hide is invisible until the artifact is
//!    copied to another machine, which is after every test in this repository
//!    has passed.
//!
//! `BURI_MUSL=off` is the escape hatch for a toolchain whose runtime is glibc,
//! and refused for one whose runtime is musl. It is the only path on which
//! `-lpthread -ldl -lm` are still passed. They are dropped everywhere else, and
//! that is a hard requirement rather than tidiness: musl folds all three into
//! `libc.a` and ships no `libpthread.a` stub, so `-lpthread` against the baked
//! sysroot is `cannot find -lpthread` and the link ends there.
//!
//! **`-static-pie` and not `-static`**. The stencil and LLVM backends emit
//! position-independent code — the LLVM one through `RelocMode::PIC`, the
//! stencil one through the `.data.rel.ro` constant pool `stencil/mod.rs`
//! argues for — musl ships the `rcrt1.o` that self-relocates a static PIE
//! before `main`, and both mold and ld.lld implement the mode. The same flag
//! in `debug` and in `release`: a dynamic musl executable needs a
//! `ld-musl-*.so.1` that a glibc distribution does not have, so the
//! profile-dependent variant would be a development build that runs in fewer
//! places than the release one.
//!
//! # Reproducibility
//!
//! A link has three sources of nondeterminism, and the two that belong to the
//! linker are closed here rather than compared for:
//!
//! - **`LC_UUID`** stays: ld64's UUID is a content digest, so two identical
//!   links carry one UUID. It used to be removed with `-no_uuid`, until macOS
//!   26's dyld (under Xcode 26 tooling) started rejecting binaries without one.
//! - **The GNU build id** is removed with `--build-id=none` on Linux, for the
//!   same reason and one more: it is a hash of content that is about to be
//!   compared byte for byte, so it can only ever restate the answer.
//! - **Timestamps** never enter: `SOURCE_DATE_EPOCH=0` and `ZERO_AR_DATE=1` are
//!   in the linker's environment, the runtime archive is embedded bytes rather
//!   than a freshly-`ar`'d one, and nothing here stamps a file.
//!
//! The third source, absolute paths in debug info, doesn't arise: no backend
//! writes a path into an object.
//!
//! # The directory
//!
//! ```text
//! .buri/link/<link-key>/manifest        unit name -> codegen key -> cached|run
//! .buri/link/<link-key>/<unit>.o        an object the cache doesn't hold; the
//!                                       linker reads the cache's files in place
//! .buri/link/<link-key>/libburi_rt.a    the embedded runtime archive, when
//!                                       these objects reference it
//! .buri/link/<link-key>/musl/lib/*      the baked musl sysroot, on the Linux
//!                                       path that uses it
//! ```
//!
//! A link writes these into a directory of its own,
//! `.buri/link/<link-key>.<process>.<n>`, and renames that over
//! `<link-key>/` when it is done ([`run`]). Two links of one key at once never
//! write into one directory, so `<link-key>/` is always some link's whole
//! record.
//!
//! Every link stages and names the archive. Every Buri program names the
//! runtime through its entry point, so no link asks its objects whether they
//! need it (see [`CDriver::link`]).
//!
//! It exists because a linker takes paths and [`CDriver::link`] takes bytes, and
//! because the manifest is what makes "which objects changed" answerable from
//! outside.

use crate::build::buildfile::Platform;
use crate::build::cache::{hash_bytes, ActionKey, Cache};
use crate::build::libsystem;
use crate::build::members;
use crate::build::musl::{self, Libc};
use crate::build::resident;
use crate::build::runtime_cross::{self, Cross};
use crate::build::spawn;
use crate::compiler::backend::runtime_native;
use crate::compiler::backend::{Emitted, LinkOptions, Profile, Target};
use crate::diagnostics::{Diagnostic, Diagnostics, Span};
use std::path::{Path, PathBuf};
use std::process::Command;

// ---------------------------------------------------------------------------
// What the host can link
// ---------------------------------------------------------------------------

pub use crate::build::buildfile::{host_arch, host_platform};

/// Whether this machine can link an artifact for `target`.
///
/// The shape is fixed rather than symmetric: **any host builds any Linux
/// target, a macOS host builds macOS and Linux, and no Linux host builds a
/// macOS artifact.** A Linux artifact is self-contained — static-PIE musl, no
/// SDK — so the runtime archive and sysroot can be cross-built for it from
/// anywhere ([`runtime_cross`]); a macOS artifact links against Apple's
/// `libSystem` stubs, which do not ship, so it can only be built on a macOS
/// host.
///
/// So the rule is: the target's own host ([`is_host_target`]) always links, and
/// on top of that any host links a Linux target. The one direction left refused
/// is Linux → macOS, and `native_gap`'s diagnostic owes that direction the
/// honest "build this on a macOS host" rather than a promise the toolchain
/// cannot keep.
pub fn can_link(target: Target) -> bool {
    is_host_target(target) || target.platform == Platform::Linux
}

/// Whether `target` is served by the archive and sysroot `cli/build.rs` baked
/// into this binary — the host's own platform and architecture.
///
/// This is the old `can_link`, kept under a name that says what it now means:
/// the *baked* runtime is the host's, so a target that is not the host's is a
/// cross target and its runtime comes from [`runtime_cross`] instead. `arch:
/// None` means the host's architecture, so it is a host target.
pub fn is_host_target(target: Target) -> bool {
    host_platform() == Some(target.platform) && target.arch.is_none_or(|a| host_arch() == Some(a))
}

// ---------------------------------------------------------------------------
// The manifest
// ---------------------------------------------------------------------------

/// One unit's row in `.buri/link/<link-key>/manifest`.
///
/// The key is the hex text rather than an `ActionKey`, so that writing the file
/// and reading it back are the same shape: a key that has been through a file
/// is a string, and re-wrapping it in a type whose only constructor hashes
/// would be inventing a hash of a hash.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Row {
    /// The codegen unit's name, without the `.o`: `core_list`, `main`.
    pub unit: String,
    /// Its `codegen` key, in full.
    pub key: String,
    /// Whether the object came from the cache rather than from this build.
    pub cached: bool,
}

impl Row {
    pub fn status(&self) -> &'static str {
        if self.cached {
            "cached"
        } else {
            "run"
        }
    }
}

/// The manifest's text: one line per unit, columns aligned to the longest name.
///
/// ```text
/// core_list  3f9a1c2b8d4e...  cached
/// main       8b2e01f4c7a9...  run
/// ```
fn manifest_text(rows: &[Row]) -> String {
    let width = rows.iter().map(|r| r.unit.len()).max().unwrap_or(0);
    let mut out = String::new();
    for row in rows {
        let pad = width.saturating_sub(row.unit.len());
        out.push_str(&row.unit);
        for _ in 0..pad {
            out.push(' ');
        }
        out.push(' ');
        out.push_str(&row.key);
        out.push(' ');
        out.push_str(row.status());
        out.push('\n');
    }
    out
}

/// `.buri/link/<name>`, the directory one output's links run in.
pub fn dir(root: &Path, name: &str) -> PathBuf {
    root.join(".buri/link").join(name)
}

// ---------------------------------------------------------------------------
// Which linker
// ---------------------------------------------------------------------------

/// Why this machine has no linker for a target, in the shape a diagnostic
/// wants.
///
/// A `String` was enough while the only two refusals were "wrong platform" and
/// "no `cc`", both of which are one sentence with one remedy. The musl refusal
/// is not: a reader who meets it needs to be told what the rule is, which half
/// of the toolchain broke it, and that `BURI_MUSL=off` exists — and folding
/// that into one `message` would put four sentences on the `error:` line, which
/// is the shape this repository's diagnostics are built to avoid.
///
/// One `fix` and not three, because [`Diagnostic::fix`] is one field and "every
/// diagnostic has one": the alternatives are joined into it with "or", and the
/// background lives in `notes`.
///
/// [`Diagnostic::fix`]: crate::diagnostics::Diagnostic::fix
#[derive(Clone, Debug)]
pub struct Refusal {
    /// The `error:` line.
    pub message: String,
    /// The `= ...` lines: what the rule is, and what broke it.
    pub notes: Vec<String>,
    /// The edit that resolves it.
    pub fix: String,
}

impl Refusal {
    fn new(message: impl Into<String>, fix: impl Into<String>) -> Refusal {
        Refusal {
            message: message.into(),
            notes: Vec::new(),
            fix: fix.into(),
        }
    }

    fn with_note(mut self, note: impl Into<String>) -> Refusal {
        self.notes.push(note.into());
        self
    }

    /// The refusal as a diagnostic at `span`.
    pub fn diagnostic(self, span: Span) -> Diagnostic {
        let mut d = Diagnostic::error(span, self.message);
        for note in self.notes {
            d.note(note);
        }
        d.with_fix(self.fix)
    }

    /// The whole refusal as one block of text, for a caller with no
    /// `Diagnostic` to hand — `commands/build.rs`'s `--check-reproducible`
    /// path prints to stderr directly.
    pub fn text(&self) -> String {
        let mut out = format!("error: {}", self.message);
        for note in &self.notes {
            out.push_str("\n  note: ");
            out.push_str(note);
        }
        out.push_str("\n  fix: ");
        out.push_str(&self.fix);
        out
    }
}

/// An ELF link's debug information left out of the artifact.
///
/// The backends write none for Buri code, so all of it is the runtime's,
/// `std`'s and the C library's, and most of that describes code
/// `--gc-sections` dropped. The linker merged and relocated all of it into
/// every program: 47 M of a 213 M-instruction link, and 3.3 MB of a 5.7 MB
/// artifact. A macOS link never copies it either; `ld64` leaves it in the
/// archive.
///
/// A toolchain built with the `valgrind` feature keeps it. Without it musl's
/// hand-written assembly has no unwind table Valgrind can read, so a stack
/// stops at `pthread_create` or `???`, and every frame loses its file and line:
/// a report can no longer tell the C library's and `std`'s own locks from the
/// runtime's (`cli/tests/native/valgrind.rs`, `UNSEEN`).
const STRIP_DEBUG: &[&str] = if cfg!(feature = "valgrind") {
    &[]
} else {
    &["-Wl,--strip-debug"]
};

/// Which linker the C driver is told to run.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Flavour {
    /// `-fuse-ld=mold`. Linux only.
    Mold,
    /// `-fuse-ld=lld`: `ld.lld` on Linux, `ld64.lld` on macOS.
    Lld,
    /// Whatever the driver defaults to.
    System,
}

impl Flavour {
    pub fn name(self) -> &'static str {
        match self {
            Flavour::Mold => "cc+mold",
            Flavour::Lld => "cc+lld",
            Flavour::System => "cc",
        }
    }

    /// The program whose presence on `PATH` this flavour needs, and whose
    /// `--version` enters the key.
    fn program(self, platform: Option<Platform>) -> Option<&'static str> {
        match (self, platform) {
            (Flavour::Mold, _) => Some("mold"),
            (Flavour::Lld, Some(Platform::Macos)) => Some("ld64.lld"),
            (Flavour::Lld, _) => Some("ld.lld"),
            (Flavour::System, _) => None,
        }
    }

    /// The driver arguments that pick this flavour's linker.
    ///
    /// mold links in a child process by default and hands the output over
    /// while the child frees its memory. That is a second process per link
    /// for a wall-clock saving no build waits on: 49 M of the 275 M
    /// instructions one link retired. So `--no-fork` goes with it.
    ///
    /// Both linkers start a thread per core by default. Past four, the extra
    /// threads mostly contend: four cut a link's CPU by half under mold and a
    /// fifth under lld, and its wall time too.
    fn driver_flags(self) -> &'static [&'static str] {
        match self {
            Flavour::Mold => &["-fuse-ld=mold", "-Wl,--no-fork", "-Wl,--threads=4"],
            Flavour::Lld => &["-fuse-ld=lld", "-Wl,--threads=4"],
            Flavour::System => &[],
        }
    }
}

/// The C driver, and the linker it is told to run.
///
/// One type for all three flavours rather than a `Lld`, a `Mold` and a
/// `CDriver` that would differ by a single argument: what varies is one flag
/// and one probe, and three structs whose `link` bodies were copies of each
/// other would be three places for a platform flag to be fixed in two of them.
#[derive(Clone)]
pub struct CDriver {
    /// `.buri/link/<link-key>`: where the objects and the archive are written.
    dir: PathBuf,
    /// The driver: `$CC`, or `cc`.
    driver: PathBuf,
    flavour: Flavour,
    target: Target,
    /// Which libc this link answers with, decided once in [`select`] and read
    /// in three places: the flags, the staging, and the `link` key. One field
    /// rather than three calls to [`libc_for`], so that a key can never be
    /// built from a different answer than the command line was.
    libc: LibcMode,
    /// Why no C driver here can link this, when only `buri` can: a written
    /// link that falls back is refused with it.
    refused: Option<Refusal>,
    /// The cross runtime this link is against, on a cross target only
    /// ([`LibcMode::MuslCross`]). `None` for a host link, which is every link on
    /// this machine's own platform: the runtime and sysroot are then the baked
    /// ones. Present for a cross link, and it carries the cached archive, the
    /// staged sysroot and the two digests the `link` key is built from.
    cross: Option<Cross>,
    /// The directory holding the lld this link drives, passed as `-B` so the
    /// driver finds it there rather than on `PATH`: on a cross link the
    /// `gcc-ld` directory of rustc's bundled `ld.lld`
    /// ([`runtime_cross::rust_lld_dir`]), and on a host lld link that of the
    /// lld chosen, shipped with `buri` ([`shipped_dir`]) or on `PATH`. `None`
    /// on any other host link, whose command line then has nothing added to
    /// it.
    lld_dir: Option<PathBuf>,
    /// Shared with every other `CDriver` this process selected for the same
    /// driver and flavour, so the two `--version` spawns happen once (see
    /// [`PROBED`]).
    version: std::sync::Arc<Identity>,
    /// The cache the objects came from, where there is one. An object or a
    /// runtime archive that is already an entry there is hard-linked into the
    /// link directory rather than written into it again (see [`stage_from`]).
    /// `None` for a link with the cache off, `--check-reproducible`'s, which
    /// writes every file as it always did.
    store: Option<Cache>,
    /// Whether the artifact leaves out local symbols ([`strips_locals`]).
    strip_locals: bool,
    /// Whether a Mach-O artifact keeps its read-only-after-fixups data in
    /// `__DATA` ([`merges_data_const`]).
    merge_data_const: bool,
}

/// Whether a link under `profile` leaves out the `__DATA_CONST` segment, on
/// macOS: `-no_data_const` puts the GOT and the constants that need fixups in
/// `__DATA` instead. A segment is page-aligned, so its 16 KiB page was 16 528
/// bytes of every release program, 12% of hello world. What is lost is that
/// those words are no longer made read-only once the fixups are done; a
/// release program is the one whose size counts.
fn merges_data_const(profile: Profile) -> bool {
    profile == Profile::Release
}

/// Whether a link under `profile` leaves local symbols out of the artifact.
///
/// A release program's local symbols were about a quarter of its file, and
/// nothing reads them when it runs: an abort names its place from a section
/// of its own. A profiler does read them, to name the functions it samples,
/// so setting `BURI_KEEP_SYMBOLS` keeps them. A debug link keeps them, and so
/// does a `valgrind` toolchain ([`keeps_symbols`]).
fn strips_locals(profile: Profile) -> bool {
    profile == Profile::Release && !keeps_symbols()
}

/// Whether a release link keeps local symbols: with `BURI_KEEP_SYMBOLS` set.
#[cfg(not(feature = "valgrind"))]
fn keeps_symbols() -> bool {
    std::env::var_os(KEEP_SYMBOLS).is_some()
}

/// A `valgrind` toolchain keeps every symbol, so its reports name each frame.
#[cfg(feature = "valgrind")]
fn keeps_symbols() -> bool {
    true
}

/// A Linux release link's way of leaving out local symbols: all of `.symtab`.
///
/// `--discard-all` drops only symbols local in the inputs. The runtime's and
/// the program's hidden globals become local in the output and stay, about 300
/// of them. A static executable exports nothing, so `.symtab` holds only local
/// symbols, and `.dynsym`, which the loader reads, is kept.
const STRIP_ALL: &str = "-Wl,--strip-all";

/// The variable that keeps a release program's local symbols, for a profiler.
pub const KEEP_SYMBOLS: &str = "BURI_KEEP_SYMBOLS";

/// `<flavour>:<sha256 of the driver's and the linker's `--version`>`, probed on
/// a thread of its own.
///
/// Asking two programs for their version is two process spawns, and where the
/// driver is a wrapper script it is two shells as well: 100 ms on this
/// toolchain. Nothing between [`select`] and
/// [`crate::build::actions::link_key`] reads the answer, and what lies between
/// them is the entire front and middle end — so the probe runs beside that work
/// rather than in front of it. It is the same two commands producing the same
/// string; only the thread it happens on is new.
///
/// Probed once, because [`CDriver::version`] is called per key and shelling out
/// per key would be a process per key. **Once per process**, not once per
/// [`select`]: `buri test //...` selects a linker per suite, and on a repository
/// of five small suites the same two `--version` banners were the largest single
/// item in the run — 100 ms each time, against a front end that finishes in one.
/// The registry below is what makes the count one, and the term it produces is
/// the same string it always was.
struct Identity {
    flavour: &'static str,
    /// The two programs the probe asks, kept so that the answer can always be
    /// computed here as well.
    programs: Vec<PathBuf>,
    ready: std::sync::OnceLock<String>,
    probe: std::sync::Mutex<Option<std::thread::JoinHandle<String>>>,
}

impl Identity {
    /// The finished identity, waiting for the probe if it is still running.
    ///
    /// **A probe that did not run is asked here instead of being skipped.** The
    /// hash of the two `--version` banners is the term that keeps two different
    /// linkers out of each other's cache entries, so an empty one would be a
    /// key that merges them — the exact shape of a stale artifact served for a
    /// linker that never produced it. The thread is a way of paying for this
    /// term earlier, never a way of doing without it.
    fn get(&self) -> String {
        if let Some(ready) = self.ready.get() {
            return ready.clone();
        }
        let handle = self.probe.lock().ok().and_then(|mut slot| slot.take());
        let hashed = handle
            .and_then(|handle| handle.join().ok())
            .unwrap_or_else(|| probe(&self.programs));
        let value = format!("{}:{hashed}", self.flavour);
        let _ = self.ready.set(value.clone());
        self.ready.get().cloned().unwrap_or(value)
    }
}

/// The hash of every named program's `--version`, in order.
///
/// One thread per program, joined in order, so the string is the concatenation
/// it has always been while the spawns overlap: on a toolchain whose `cc` is a
/// wrapper script the driver's banner costs twice what the linker's does, and
/// asking them one after the other pays for both.
///
/// **Asked once per toolchain, not once per process.** Almost every `buri`
/// process links once, so the memo in [`PROBED`] saved nothing across a run of
/// many small builds: the full test suite asked `clang --version` 782 times.
/// The answer is kept under `~/.buri/linker-identity/`, named by
/// [`probe_record`], and read back while every program is the same file it was.
fn probe(programs: &[PathBuf]) -> String {
    let record = probe_record(programs);
    if let Some(found) = record
        .as_ref()
        .and_then(|r| std::fs::read_to_string(r).ok())
    {
        if found.len() == 64 && found.bytes().all(|b| b.is_ascii_hexdigit()) {
            return found;
        }
    }
    let mut identity = String::new();
    let mut answered = true;
    let mut started = Vec::with_capacity(programs.len());
    for program in programs {
        let owned = program.clone();
        started.push(
            std::thread::Builder::new()
                .name("buri-linker-version".into())
                .spawn(move || version_of(&owned))
                .ok(),
        );
    }
    // In order, and a thread that could not be started or did not return is
    // asked for here rather than left out: a missing banner would shorten the
    // term that keeps two linkers out of each other's cache entries.
    for (program, handle) in programs.iter().zip(started) {
        let banner = handle
            .and_then(|handle| handle.join().ok())
            .unwrap_or_else(|| version_of(program));
        answered &= banner.is_some();
        identity.push_str(&banner.unwrap_or_else(|| program.display().to_string()));
    }
    let hashed = hash_bytes(identity.as_bytes());
    // A program that did not answer is asked again by the next process rather
    // than remembered as silent: the failure may have been this process's.
    if let Some(record) = record.filter(|_| answered) {
        remember(&record, &hashed);
    }
    hashed
}

/// Where [`probe`]'s answer for these programs is kept: a name that changes
/// whenever anything that could change a banner does.
///
/// That is each program's path and the file it resolves to, which a new
/// toolchain moves. Its size, times, device and inode, so that a program
/// replaced in place moves it too. The environment the replay key reads
/// ([`shapes_the_link`]), because a driver that is a script finds what it runs
/// through it. And on macOS the developer directory `xcode-select` chose,
/// which is where `/usr/bin/cc` finds the clang it runs.
///
/// `None` when a program cannot be examined or there is no home to keep the
/// answer in, and then every process asks, as every process used to.
fn probe_record(programs: &[PathBuf]) -> Option<PathBuf> {
    record_for("linker-identity", "linker identity v1", programs)
}

/// [`probe_record`]'s name, for an answer kept under `~/.buri/<dir>/` that
/// `header` tells apart from every other.
fn record_for(dir: &str, header: &str, programs: &[PathBuf]) -> Option<PathBuf> {
    let mut text = format!("{header}\0");
    for program in programs {
        let meta = std::fs::metadata(program).ok()?;
        let resolved = std::fs::canonicalize(program).ok()?;
        text.push_str(&format!(
            "{}\0{}\0{}\0",
            program.display(),
            resolved.display(),
            file_identity(&meta)
        ));
    }
    text.push_str(shaping_environment());
    if let Ok(chosen) = std::fs::read_link("/var/db/xcode_select_link") {
        text.push_str(&format!("xcode-select={}\0", chosen.display()));
    }
    Some(
        runtime_cross::buri_home()
            .ok()?
            .join(dir)
            .join(hash_bytes(text.as_bytes())),
    )
}

/// A file's size, times and place on disk, as text.
#[cfg(unix)]
fn file_identity(meta: &std::fs::Metadata) -> String {
    use std::os::unix::fs::MetadataExt;
    format!(
        "{} {} {}.{} {}.{} {}",
        meta.dev(),
        meta.ino(),
        meta.mtime(),
        meta.mtime_nsec(),
        meta.ctime(),
        meta.ctime_nsec(),
        meta.len()
    )
}

/// A file's size and modification time, as text.
#[cfg(not(unix))]
fn file_identity(meta: &std::fs::Metadata) -> String {
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    format!("{} {:?}", meta.len(), modified)
}

/// Writes `text` to `record` through a rename, so a process reading it at the
/// same moment sees all of it or none. Failing to write is not failing: the
/// next process asks again.
fn remember(record: &Path, text: impl AsRef<[u8]>) {
    crate::build::create_parent(record);
    let partial = record.with_file_name(format!(
        ".partial-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    if std::fs::write(&partial, text).is_err() || std::fs::rename(&partial, record).is_err() {
        let _ = std::fs::remove_file(&partial);
    }
}

/// The identity probes this process has already started, by the programs they
/// ask.
///
/// Process-global because the answer is: two `--version` banners are a fact
/// about the machine, and a `buri test //...` that selects a linker per suite
/// was asking the same two programs the same question once per suite. The key is
/// the flavour and the resolved program paths, which is everything [`probe`]
/// reads — so two entries differ exactly when the string they produce could.
///
/// The scope is the process, which is the scope a `--watch` loop's passes share.
/// A linker replaced underneath a running `buri test --watch` keeps the banner
/// it had when the loop started; that is the same window `Identity`'s own
/// `OnceLock` has always had within one build, widened to the process that a
/// user would have to restart anyway to pick up a new toolchain.
static PROBED: std::sync::Mutex<Vec<(String, std::sync::Arc<Identity>)>> =
    std::sync::Mutex::new(Vec::new());

/// The shared identity for one flavour and one set of programs, starting the
/// probe the first time it is asked for.
fn identity_of(flavour: Flavour, programs: Vec<PathBuf>) -> std::sync::Arc<Identity> {
    let mut name = String::from(flavour.name());
    for program in &programs {
        name.push('\u{0}');
        name.push_str(&program.to_string_lossy());
    }
    let fresh = || {
        let probed = programs.clone();
        // Under `BURI_THREADS=1` the first `link` key asks it instead, on its
        // own thread, so a counted build counts the same every time.
        let started = (!crate::parallel::one_thread())
            .then(|| {
                std::thread::Builder::new()
                    .name("buri-linker-version".into())
                    .spawn(move || probe(&probed))
                    .ok()
            })
            .flatten();
        std::sync::Arc::new(Identity {
            flavour: flavour.name(),
            programs,
            ready: std::sync::OnceLock::new(),
            probe: std::sync::Mutex::new(started),
        })
    };
    remembered(&PROBED, name, fresh)
}

/// The answer `table` holds for `name`, or else `fresh`'s, which it then holds.
///
/// The lock is held over `fresh`, so callers side by side ask once. Nothing
/// panics while holding it, so it is never poisoned.
fn remembered<T: Clone>(
    table: &std::sync::Mutex<Vec<(String, T)>>,
    name: String,
    fresh: impl FnOnce() -> T,
) -> T {
    let mut table = table
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, answer)) = table.iter().find(|(key, _)| *key == name) {
        return answer.clone();
    }
    let answer = fresh();
    table.push((name, answer.clone()));
    answer
}

/// What a macOS link needs of libSystem before its own objects: libSystem's
/// exports, and the ones the archives on its command line need.
struct SystemNeeds {
    exports: libsystem::Exports,
    archives: Vec<Vec<u8>>,
}

/// [`SystemNeeds`] for a link replaying `replay`, whose command line is
/// `argv`, run in `dir`. Read once per process for each replay.
fn system_needs(
    replay: &Replay,
    argv: &[String],
    dir: &Path,
) -> Option<std::sync::Arc<SystemNeeds>> {
    static READ: std::sync::Mutex<Vec<(String, Option<std::sync::Arc<SystemNeeds>>)>> =
        std::sync::Mutex::new(Vec::new());
    let key = format!("{:?} {:?}", replay.before, replay.after);
    remembered(&READ, key, || {
        let tbd = libsystem::find(argv)?;
        (tbd.extension()? == "tbd").then_some(())?;
        let arch = argv.iter().skip_while(|arg| *arg != "-arch").nth(1)?;
        let text = std::fs::read_to_string(tbd).ok()?;
        let exports = libsystem::Exports::read(&text, &format!("{arch}-macos"))?;
        // lld names `dyld_stub_binder` itself, when libSystem has it.
        let mut archives: std::collections::HashSet<Vec<u8>> = [b"dyld_stub_binder".to_vec()]
            .into_iter()
            .filter(|name| exports.has(name))
            .collect();
        for arg in argv.iter().filter(|arg| arg.ends_with(".a")) {
            let bytes = std::fs::read(dir.join(arg)).ok()?;
            libsystem::archive_undefined(&bytes, |name| {
                if exports.has(name) {
                    archives.insert(name.to_vec());
                }
            })?;
        }
        Some(std::sync::Arc::new(SystemNeeds {
            exports,
            archives: archives.into_iter().collect(),
        }))
    })
}

/// Waits for the identity probes this process started and never needed.
///
/// [`warm`] starts one before anything knows a link will follow. A process
/// that ends without linking left it running, so its answer went unremembered
/// whenever the exit came first, and the next process asked again. Joining
/// costs nothing once the answer is remembered: the probe reads one file.
pub fn settle() {
    let table = PROBED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for (_, identity) in table.iter() {
        let handle = identity.probe.lock().ok().and_then(|mut slot| slot.take());
        if let Some(Ok(hashed)) = handle.map(std::thread::JoinHandle::join) {
            let _ = identity.ready.set(format!("{}:{hashed}", identity.flavour));
        }
    }
}

/// Starts the linker-identity probe for `target` without needing a link.
///
/// The probe runs on a thread and is joined by the first `link` key that is
/// built. On a repository whose suites compile in a millisecond there is nothing
/// between the two for it to hide behind, so `buri test` asks for it once before
/// the first suite instead — the thread then runs beside the front end of the
/// whole pass rather than beside one suite's.
///
/// The caller has already asked [`can_link`], as [`select`] requires.
pub fn warm(target: Target, profile: Profile) {
    let _ = select(target, profile);
}

/// Has dyld look up each C library import in every loaded library's own
/// exports, rather than search libSystem's 39 re-exported libraries through
/// their re-export list: half the cost at startup, the same functions found.
/// `build::splice::FLAT_LOOKUP` says why, for the links `buri` writes.
const FLAT_NAMESPACE: &str = "-Wl,-flat_namespace";

/// The driver and the linker for one target, probing `PATH`.
///
/// The link directory is *not* a parameter, because it is named by the `link`
/// key and the `link` key is built from [`CDriver::version`] — so the linker has
/// to exist before the directory it will work in has a name.
/// [`CDriver::in_dir`] closes the loop.
///
/// `target` is one [`can_link`] accepts. Every caller refuses the others first,
/// through `actions::native_gap` or `buri test`'s `native_ready`.
///
/// `Err` names the thing that is missing, in the form a diagnostic wants. There
/// are two ways to get one: a `cc` that is not installed — which no fallback
/// story covers, because there is no link at all without a C driver — and a
/// Linux host that cannot produce a hermetic executable ([`libc_for`]). A link
/// `buri` writes under `profile` (`build::direct::wanted`) needs no driver, so
/// the second waits for the link to fall back to one.
pub fn select(target: Target, profile: Profile) -> Result<CDriver, Refusal> {
    let driver = c_driver()?;
    // A cross target — a Linux output on a machine that is not that Linux — is
    // linked against the runtime and sysroot `runtime_cross` cross-built and
    // cached, with `rustc`'s own recipe for the triple. Split here so the host
    // path below stays byte-identical: none of `libc_for`'s tiers apply to a
    // cross link, and the flavour is fixed to `lld` because the recipe names the
    // crt objects itself and `-fuse-ld=lld` is the linker it was proven with.
    if !is_host_target(target) {
        return select_cross(target, driver, profile);
    }
    // The libc question can replace the driver (the `musl-clang` tier), so it
    // is answered before the identity probe: the term in the `link` key has to
    // be the version of the program that will actually run.
    let written = crate::build::direct::wanted(target, profile);
    let (driver, libc, refused) = libc_for(target, driver, written)?;
    let (flavour, linker) = choose(target.platform);
    // The driver finds the lld chosen here through `-B`, as a cross link
    // finds rustc's. Without it clang runs the `ld.lld` installed beside
    // itself ahead of the one on `PATH`, whose version the key names.
    let lld_dir = linker
        .as_deref()
        .filter(|_| flavour == Flavour::Lld)
        .and_then(Path::parent)
        .map(Path::to_path_buf);
    let mut programs = vec![driver.clone()];
    programs.extend(linker);
    let version = identity_of(flavour, programs);
    Ok(CDriver {
        dir: PathBuf::new(),
        driver,
        flavour,
        target,
        libc,
        refused,
        cross: None,
        lld_dir,
        version,
        store: None,
        strip_locals: strips_locals(profile),
        merge_data_const: merges_data_const(profile),
    })
}

/// The C driver a link is driven through: `CC`, or `cc`, on `PATH`.
fn c_driver() -> Result<PathBuf, Refusal> {
    let name = std::env::var("CC").unwrap_or_else(|_| String::from("cc"));
    spawn::resolve(&name).ok_or_else(|| {
        Refusal::new(
            format!("no C compiler on PATH to drive the link (looked for `{name}`)"),
            "install a C toolchain — the link is driven through `cc`, which is what knows where \
             this platform's libc and startup files live",
        )
    })
}

/// Whether [`select`] for `target` goes on to resolve a cross runtime: a cross
/// target, and a C driver that can be pointed at its triple.
pub fn reaches_cross_runtime(target: Target) -> bool {
    !is_host_target(target)
        && c_driver().is_ok_and(|driver| {
            accepts_target(
                &driver,
                &crate::compiler::backend::linux_triple(target.arch),
            )
        })
}

/// [`select`] for a cross target: resolve the cached cross runtime and pin the
/// `lld` recipe.
///
/// The driver must understand `--target=<musl triple>` — the whole cross link
/// rests on it — so a `cc` that does not (a gcc) is refused here with a sentence
/// rather than left to fail deep in the link. The runtime itself is
/// [`runtime_cross::resolve`]'s to build or serve from `~/.buri`, and its
/// refusals (no `rust-std` for the triple, an unreachable dependency tree) are
/// returned as they are.
fn select_cross(target: Target, driver: PathBuf, profile: Profile) -> Result<CDriver, Refusal> {
    let triple = crate::compiler::backend::linux_triple(target.arch);
    if !accepts_target(&driver, &triple) {
        return Err(Refusal::new(
            format!("the C driver cannot be pointed at {triple}, so it cannot cross-link"),
            "install a clang that understands `--target=`, or set `CC` to one — a cross link is \
             driven through it",
        )
        .with_note(
            "a cross Linux artifact is linked with the target's musl sysroot and clang's \
             `--target=`; a gcc that rejects the flag cannot produce one",
        ));
    }
    let cross = runtime_cross::resolve(target)?;
    // `lld`, not the platform's usual mold-first probe: the cross recipe names
    // the crt objects by hand and was proven with `-fuse-ld=lld`. A fixed
    // flavour also keeps the link line the same on every host that
    // cross-builds.
    let flavour = Flavour::Lld;
    // **Rustc's own `ld.lld`, not a system one.** Apple's `clang` ships no lld
    // and rejects the bare `-fuse-ld=lld` outright — `invalid linker name in
    // argument '-fuse-ld=lld'` — so a cross link that leaned on a system lld
    // being on `PATH` worked only where one happened to be installed, which is
    // exactly the CI leg #194 was first reverted for. Every Rust toolchain
    // carries an `ld.lld` shim under `gcc-ld/`, and passing that directory as
    // `-B` (below, in [`CDriver::link`]) makes clang accept `-fuse-ld=lld` and
    // find it there rather than on `PATH`. A shim that doesn't start
    // ([`starts`]) gives way to the `ld.lld` on `PATH`, by its directory for the
    // same `-B`. `None` when neither starts, and then the flag falls back to
    // whatever the driver finds.
    let lld_dir = runtime_cross::rust_lld_dir()
        .filter(|dir| starts(&dir.join("ld.lld")))
        .or_else(|| {
            flavour
                .program(Some(target.platform))
                .and_then(spawn::resolve)
                .filter(|lld| starts(lld))
                .and_then(|lld| lld.parent().map(Path::to_path_buf))
        });
    let mut programs = vec![driver.clone()];
    // The linker whose `--version` enters the `link` key is the one that will
    // actually run: rustc's `ld.lld` when it was found, and only otherwise the
    // `PATH` probe the host path uses.
    match &lld_dir {
        Some(dir) => programs.push(dir.join("ld.lld")),
        None => programs.extend(
            flavour
                .program(Some(target.platform))
                .and_then(spawn::resolve),
        ),
    }
    let version = identity_of(flavour, programs);
    Ok(CDriver {
        dir: PathBuf::new(),
        driver,
        flavour,
        target,
        libc: LibcMode::MuslCross,
        refused: None,
        cross: Some(cross),
        lld_dir,
        version,
        store: None,
        strip_locals: strips_locals(profile),
        merge_data_const: merges_data_const(profile),
    })
}

/// The flavour for a platform, honouring `BURI_LINKER` and otherwise probing,
/// with its linker as found on `PATH`.
fn choose(platform: Platform) -> (Flavour, Option<PathBuf>) {
    let forced = std::env::var("BURI_LINKER").unwrap_or_default();
    let candidates: &[Flavour] = match platform {
        // mold is ELF-only and refuses macOS by name; `sold`, the Mach-O fork,
        // was archived in November 2024 with its author recommending Apple's
        // linker instead.
        Platform::Macos => &[Flavour::Lld],
        Platform::Linux => &[Flavour::Mold, Flavour::Lld],
        // Exhaustive rather than a catch-all, which would have handed a WEB
        // target a native linker to probe for. A JavaScript artifact is not
        // linked; nothing reaches this with one, and now nothing can.
        Platform::Js | Platform::Web => &[],
    };
    // The linker shipped with this `buri` first, then the one on `PATH`.
    let found = |flavour: Flavour| {
        let program = flavour.program(Some(platform))?;
        shipped(program).or_else(|| spawn::resolve(program))
    };
    let flavour = match forced.as_str() {
        "cc" | "system" => Flavour::System,
        "mold" => Flavour::Mold,
        "lld" => Flavour::Lld,
        _ => {
            for &flavour in candidates {
                if let Some(linker) = found(flavour).filter(|l| starts(l)) {
                    return (flavour, Some(linker));
                }
            }
            Flavour::System
        }
    };
    (flavour, found(flavour))
}

/// `libexec/buri/` beside the `bin/` that holds this executable, where the
/// release archives put the linker they ship (`.github/linker.sh`). Found
/// through the executable's real path, so a `bin/buri` that is a link to it, as
/// Homebrew and Nix install it, finds it too.
fn shipped_dir() -> Option<&'static Path> {
    static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let exe = std::fs::canonicalize(std::env::current_exe().ok()?).ok()?;
        Some(exe.parent()?.parent()?.join("libexec").join("buri"))
    })
    .as_deref()
}

/// The linker `program` shipped with this `buri`, when it is there and starts.
///
/// One that is there but doesn't start, such as one built for a newer system
/// than this one, is passed over for the linker on `PATH` or the system's, and
/// says so once a process: the build still links, more slowly.
#[expect(
    clippy::print_stderr,
    reason = "the linker is chosen where no session is at hand, and this warning is about the \
              toolchain, not a source file a diagnostic could point at"
)]
fn shipped(program: &str) -> Option<PathBuf> {
    let linker = shipped_dir()?.join(program);
    if !linker.is_file() {
        return None;
    }
    if starts(&linker) {
        return Some(linker);
    }
    static WARNED: std::sync::Once = std::sync::Once::new();
    WARNED.call_once(|| {
        let _above = crate::progress::hold();
        eprintln!(
            "warning: the linker shipped with buri doesn't start here, so links use another one"
        );
        eprintln!("  = {}", linker.display());
    });
    None
}

/// A program's `--version`, hashed into the linker's identity.
///
/// The bytes rather than a parsed version number: what has to be true is that
/// two different linkers produce two different strings, and a version banner
/// already does that without this having to know the shape of anyone's.
/// `None` for a driver that does not answer `--version`; [`probe`] puts the
/// program's own path in its place, so the field is never silently empty.
///
/// Asked once per process for each program, so [`starts`] and the identity
/// probe share the one spawn.
fn version_of(program: &Path) -> Option<String> {
    type Banner = std::sync::Arc<std::sync::OnceLock<Option<String>>>;
    static ASKED: std::sync::Mutex<Vec<(String, Banner)>> = std::sync::Mutex::new(Vec::new());
    let banner = remembered(&ASKED, program.display().to_string(), Banner::default);
    banner
        .get_or_init(|| {
            let out = spawn::output(Command::new(program).arg("--version")).ok()?;
            out.status
                .success()
                .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
        })
        .clone()
}

/// Whether `linker` starts: whether it answers `--version`.
///
/// A linker found where one is looked for can still be unable to run. rustc's
/// `rust-lld` loads the `libLLVM.dylib` that only its `llvm-tools` component
/// installs, so on a toolchain without it every link through rustc's `ld.lld`
/// died in dyld (`Abort trap: 6`). A linker that doesn't start is passed over
/// for the next choice, as one that isn't there is.
///
/// Once it has answered, the answer is kept under `~/.buri/linker-starts/`,
/// as [`probe`]'s is, so a later process asks nothing.
fn starts(linker: &Path) -> bool {
    let record = record_for("linker-starts", "linker starts v1", &[linker.to_path_buf()]);
    if record.as_ref().is_some_and(|r| r.is_file()) {
        return true;
    }
    let started = version_of(linker).is_some();
    if let Some(record) = record.filter(|_| started) {
        remember(&record, "starts");
    }
    started
}

// ---------------------------------------------------------------------------
// Which libc
// ---------------------------------------------------------------------------

/// How one link answers "which libc", which on Linux is the whole of whether
/// the artifact is hermetic.
///
/// Not [`musl::Libc`] reused: that enum says what `cli/build.rs` built the
/// *runtime archive* against, which is a fact about this binary, and this says
/// what the *link* is about to do, which is a fact about a command line. The
/// two are compared in [`libc_for`] and disagreeing is the refusal — a
/// comparison that could not be written if one type were doing both jobs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LibcMode {
    /// musl, from the sysroot baked into this binary and staged into the link
    /// directory. The intended state of every Linux toolchain.
    MuslBaked,
    /// musl, from the machine: an Alpine host, or a `musl-clang`/`musl-gcc`
    /// wrapper that is now the driver. Still `-static-pie`, no sysroot flags.
    MuslSystem,
    /// musl, cross-built for a foreign Linux triple: the archive and the sysroot
    /// come from [`runtime_cross`]'s `~/.buri` cache rather than from this
    /// binary, and the link line is `rustc`'s own recipe for the triple
    /// (`-nodefaultlibs -nostartfiles`, the crt objects named by hand) because a
    /// cross host has no `libgcc` for the foreign architecture to leave to the
    /// driver.
    MuslCross,
    /// The host's glibc, and therefore an artifact that runs where that glibc
    /// does. `BURI_MUSL=off` and nothing else reaches this.
    Glibc,
    /// Not a Linux link. macOS, where libSystem is the only answer and there
    /// was never a question.
    NotLinux,
}

impl LibcMode {
    /// The term this mode contributes to the `link` key.
    ///
    /// Spelled out rather than `{:?}`: a `Debug` rendering is a convenience
    /// that a `derive` may change, and this string is a cache key, so two
    /// toolchains that disagree about it would serve each other's artifacts.
    fn key(self) -> &'static str {
        match self {
            LibcMode::MuslBaked => "musl-baked",
            LibcMode::MuslSystem => "musl-system",
            LibcMode::MuslCross => "musl-cross",
            LibcMode::Glibc => "glibc",
            LibcMode::NotLinux => "not-linux",
        }
    }

    /// Whether this link is hermetic, which is the question every caller
    /// outside this module is actually asking.
    pub fn is_musl(self) -> bool {
        matches!(
            self,
            LibcMode::MuslBaked | LibcMode::MuslSystem | LibcMode::MuslCross
        )
    }
}

/// The libc for one link, and the driver that will produce it.
///
/// The driver comes back because tier 2 can replace it: `musl-clang` is a
/// wrapper around the host clang that puts musl's headers and libraries in
/// front of glibc's, and using it means spawning it rather than passing a flag.
///
/// `BURI_MUSL` narrows the candidate list; it does **not** skip the probes, and
/// that is the first of two ways it differs from `BURI_LINKER`.
/// `BURI_LINKER=mold` on a machine with no mold is a link that fails with a
/// message naming mold, which is a fine escape hatch for an escape hatch.
/// `BURI_MUSL=baked` on a toolchain with no baked sysroot would instead be a
/// link that succeeds against the host's glibc — a silent loss of the property
/// the flag was asking for — so the forced choice is checked and refused rather
/// than taken on trust. The second way is [`forced_libc`]: a value that is not
/// one of the three is refused too, for the same reason and against the same
/// mistake made one letter earlier.
///
/// A `written` link takes the baked musl and runs no driver, so where no driver
/// can link musl the refusal comes back beside the baked mode rather than in
/// place of it, for a link that falls back to the driver.
fn libc_for(
    target: Target,
    driver: PathBuf,
    written: bool,
) -> Result<(PathBuf, LibcMode, Option<Refusal>), Refusal> {
    if target.platform != Platform::Linux {
        // Before the variable is read, and deliberately: `BURI_MUSL` is a
        // question about a Linux link, and a macOS build that refused because
        // of a stale export in someone's shell profile would be refusing a
        // build the variable has nothing to say about.
        return Ok((driver, LibcMode::NotLinux, None));
    }
    let forced = forced_libc(&std::env::var("BURI_MUSL").unwrap_or_default())?;
    if forced == Forced::Off {
        // A musl archive linked against glibc often links cleanly and then
        // crashes: musl's `pthread_attr_t` is 56 bytes on arm64, glibc's 64.
        return match runtime_native::libc() {
            Libc::MuslBaked | Libc::MuslSystem => Err(Refusal::new(
                "`BURI_MUSL=off` links against glibc, but this toolchain's runtime was built \
                 against musl",
                "unset `BURI_MUSL` to link against musl",
            )
            .with_note(
                "a musl runtime linked against glibc builds a program that crashes, because \
                 the two libcs lay out their structs differently",
            )),
            Libc::Glibc | Libc::Absent => Ok((driver, LibcMode::Glibc, None)),
        };
    }
    match musl_tier(target, driver.clone(), forced) {
        Ok((driver, libc)) => Ok((driver, libc, None)),
        Err(refused) if written && forced != Forced::System && musl::BAKED => {
            Ok((driver, LibcMode::MuslBaked, Some(forced.explain(refused))))
        }
        Err(refused) => Err(forced.explain(refused)),
    }
}

/// [`libc_for`]'s two musl tiers, the ones `forced` leaves.
fn musl_tier(
    target: Target,
    driver: PathBuf,
    forced: Forced,
) -> Result<(PathBuf, LibcMode), Refusal> {
    let triple = crate::compiler::backend::linux_triple(target.arch);

    // Tier 1. Bytes first, because the probe costs a process and the bytes
    // cost a `is_empty`.
    if forced != Forced::System && musl::BAKED && accepts_target(&driver, &triple) {
        return agrees(driver, LibcMode::MuslBaked, &triple);
    }
    // Tier 2.
    if forced != Forced::Baked {
        if let Some(system) = system_musl(&driver)? {
            return agrees(system, LibcMode::MuslSystem, &triple);
        }
    }
    Err(refusal(&triple).with_note(match (forced, musl::BAKED) {
        (Forced::Baked, false) => {
            "this toolchain baked no musl sysroot, so it has nothing to link against"
        }
        (Forced::Baked, true) => {
            "this toolchain baked a musl sysroot, but its C driver does not understand \
             `--target=` and so cannot be pointed at one"
        }
        (Forced::System, _) => "no musl driver is on PATH",
        // `Forced::Off` returned above, so the variable is unset and both
        // tiers were tried.
        (_, false) => "this toolchain baked no musl sysroot, and no musl driver is on PATH either",
        _ => {
            "this toolchain's C driver does not understand `--target=`, and no musl driver is on \
             PATH either"
        }
    }))
}

/// What `BURI_MUSL` was set to, once, in a form the tiers below can be matched
/// against.
///
/// An enum rather than the string compared four times: "not one of the three"
/// is then a case the compiler makes [`forced_libc`] answer, instead of a
/// spelling that matches no comparison and lands on the unset behaviour.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Forced {
    /// Unset. The three tiers are tried in order and the first that answers
    /// wins.
    Unset,
    /// `baked`. Tier 1 only.
    Baked,
    /// `system`. Tier 2 only.
    System,
    /// `off`. The glibc escape hatch, which is not a tier at all.
    Off,
}

impl Forced {
    /// A musl refusal, with a note naming the tier a forced value skipped.
    ///
    /// Which tier failed, and why, depends on the machine: whether this rustc
    /// had a musl standard library to bake from, and whether the driver is a
    /// clang. That the force decided which tiers ran does not, so it is said
    /// on every machine.
    fn explain(self, refused: Refusal) -> Refusal {
        match self {
            Forced::Baked => {
                refused.with_note("`BURI_MUSL=baked` was set, so no musl driver on PATH was tried")
            }
            Forced::System => refused
                .with_note("`BURI_MUSL=system` was set, so the baked musl sysroot was not tried"),
            Forced::Unset | Forced::Off => refused,
        }
    }
}

/// `BURI_MUSL`'s value, and a refusal for anything that is not one of the
/// three.
///
/// **A value this does not know is a hard error**, which is [`libc_for`]'s own
/// argument applied to the flag rather than to the toolchain. That function's
/// doc says the forced choice is *checked* and not taken on trust, because
/// `BURI_MUSL=baked` on a toolchain with no baked sysroot would otherwise be a
/// link that quietly succeeded against the host's glibc — a silent loss of the
/// property the flag was asking for. `BURI_MUSL=bakde` is that case with two
/// letters transposed: it matches nothing, every comparison in `libc_for`
/// falls through, and the build takes the unset path while the person who
/// typed it believes they pinned the opposite. A typo'd force is exactly the
/// failure the checking was for.
///
/// **`BURI_LINKER` is left as it is, and the asymmetry is on purpose.**
/// [`choose`]'s `match` ends in `_ => {}`, so an unknown flavour is probed for
/// as if the variable were unset — right there and wrong here, because the two
/// mistakes are not the same size. A wrong linker is *loudly* wrong: the
/// flavour enters the `link` key and the link either runs the linker that was
/// named or fails naming it, so nothing about the artifact is in question. A
/// wrong libc is *silently* wrong: the link succeeds, every test on this
/// machine passes, and what was lost — an executable that runs on a Linux that
/// is not this one — is not observable until it is copied to one.
///
/// The unset case is `Ok(Forced::Unset)` and not an error, because an unset
/// variable is how nearly every build reaches here.
fn forced_libc(value: &str) -> Result<Forced, Refusal> {
    match value {
        "" => Ok(Forced::Unset),
        "baked" => Ok(Forced::Baked),
        "system" => Ok(Forced::System),
        "off" => Ok(Forced::Off),
        other => Err(Refusal::new(
            format!("`BURI_MUSL={other}` is not a libc this toolchain can be forced to"),
            "set `BURI_MUSL` to `baked`, `system` or `off`, or unset it and let the \
             toolchain choose",
        )
        .with_note(
            "`baked` is the musl sysroot this binary carries, `system` is a musl driver on \
             PATH, and `off` links against this machine's glibc",
        )
        .with_note(
            "the value is refused rather than ignored: a misspelled force would silently \
             take the path it was set to avoid",
        )),
    }
}

/// [`libc_for`]'s last step: the link's answer must be the archive's answer.
///
/// The runtime archive is half of every Buri executable, and `cli/build.rs`
/// records which libc it was compiled against
/// ([`runtime_native::libc`]). A glibc archive dropped onto a musl command line
/// is not a portability question — it is `undefined reference to
/// `__libc_start_main`` at best and a binary that segfaults in `getaddrinfo` at
/// worst — so the disagreement is refused here rather than discovered by
/// whoever runs the artifact.
///
/// [`Libc::Absent`] agrees with everything, because it is the answer of a
/// toolchain with no archive at all: there is nothing for the link to
/// contradict.
fn agrees(driver: PathBuf, mode: LibcMode, triple: &str) -> Result<(PathBuf, LibcMode), Refusal> {
    match runtime_native::libc() {
        Libc::Glibc => {
            Err(refusal(triple)
                .with_note("this toolchain's runtime archive was built against glibc"))
        }
        Libc::MuslBaked | Libc::MuslSystem | Libc::Absent => Ok((driver, mode)),
    }
}

/// The shared skeleton of the hermetic-link refusal.
///
/// One wording with one `note` slot, because there is one rule being broken and
/// several ways to break it: a reader who typed `buri build` cares first that
/// the artifact would not have been portable, and only then which half of the
/// toolchain is why.
fn refusal(triple: &str) -> Refusal {
    let refused = Refusal::new(
        "this toolchain cannot produce a hermetic Linux executable",
        format!(
            "`rustup target add {triple}` and rebuild the toolchain, or install `musl-tools` \
             (Debian/Ubuntu) for a system musl driver"
        ),
    )
    .with_note(
        "Linux artifacts are statically linked against musl so that they run in any Linux \
         environment",
    );
    // A musl runtime can't link against glibc, so `off` is no way out there.
    match runtime_native::libc() {
        Libc::MuslBaked | Libc::MuslSystem => refused,
        Libc::Glibc | Libc::Absent => refused.with_note(
            "`BURI_MUSL=off` links against this machine's glibc instead, and the executable \
             then runs only where that glibc does",
        ),
    }
}

/// Whether the driver can be pointed at a triple.
///
/// The question is asked by **compiling** a translation unit for it rather than
/// by matching the driver's name or its `--version` banner. `--target=` is
/// clang's spelling and gcc rejects it outright, but "is this clang" is not the
/// property that matters — the property is that this driver will accept the
/// flag and produce code for that triple, and a `cc` that is a wrapper script,
/// a ccache shim, or a cross toolchain with its own opinions can answer that
/// differently from what its name suggests.
///
/// The source includes nothing, so no sysroot and no headers are needed: the
/// probe is about the driver's own target support and must not fail merely
/// because musl's `stdio.h` is not installed. `-c -o /dev/null` because the
/// object is not wanted and a temporary file would be one more thing to clean
/// up.
///
/// Memoized for the process, for [`PROBED`]'s reason: `buri test //...` selects
/// a linker per suite, and this would otherwise be one `clang -c` per suite.
fn accepts_target(driver: &Path, triple: &str) -> bool {
    static ASKED: std::sync::Mutex<Vec<(String, bool)>> = std::sync::Mutex::new(Vec::new());
    let name = format!("{}\u{0}{triple}", driver.display());
    // Held over the probe, so programs built side by side ask once.
    let mut asked = ASKED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, answer)) = asked.iter().find(|(key, _)| *key == name) {
        return *answer;
    }
    let answer = target_remembered(driver, triple);
    asked.push((name, answer));
    answer
}

/// [`probe_target`], **asked once per driver and triple, not once per
/// process**, for [`probe`]'s reason: every `buri` that links for musl
/// compiled a file to ask. A yes is kept under `~/.buri/target/`, named by
/// [`record_for`], and read back while the driver is the same file it was. A
/// no is asked again by the next process, since it is an error the user may
/// fix without changing the driver.
fn target_remembered(driver: &Path, triple: &str) -> bool {
    let header = format!("target v1\0{triple}");
    let record = record_for("target", &header, &[driver.to_path_buf()]);
    if record.as_ref().is_some_and(|r| r.is_file()) {
        return true;
    }
    let answer = probe_target(driver, triple);
    if let Some(record) = record.filter(|_| answer) {
        remember(&record, triple);
    }
    answer
}

/// [`accepts_target`] without either memo.
fn probe_target(driver: &Path, triple: &str) -> bool {
    use std::io::Write as _;
    let spawned = spawn::start(
        Command::new(driver)
            .arg(format!("--target={triple}"))
            .args(["-c", "-x", "c", "-", "-o", "/dev/null"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null()),
    );
    let Ok(mut child) = spawned else { return false };
    // Closed once written, so the driver reads to the end.
    let _ = child
        .stdin
        .take()
        .map(|mut stdin| stdin.write_all(b"int buri_musl_probe(void) { return 0; }\n"));
    child.wait().is_ok_and(|status| status.success())
}

/// The directory of the driver's own `libgcc.a`, asked without `--target=`.
///
/// clang looks for a GCC installation per target triple, and clang 21 finds
/// none for a musl triple on a glibc distribution, so `-lgcc` on the musl link
/// line was `library not found: gcc`. Asked for the host triple, the same
/// driver names the `libgcc.a` it would link a glibc program with, and the
/// builtins in it are libc-neutral. `None` when the driver names no absolute
/// path, as a driver with no `libgcc` at all doesn't.
///
/// Memoized for the process, for [`accepts_target`]'s reason, and **asked once
/// per driver, not once per process**, for [`probe`]'s: every `buri` that
/// links for musl asked. The answer is kept
/// under `~/.buri/libgcc/`, named by [`record_for`], and read back while the
/// driver is the same file it was and the file it named is still there.
fn builtins_dir(driver: &Path) -> Option<PathBuf> {
    static ASKED: std::sync::Mutex<Vec<(String, Option<PathBuf>)>> =
        std::sync::Mutex::new(Vec::new());
    remembered(&ASKED, driver.display().to_string(), || {
        let record = record_for("libgcc", "libgcc v1", &[driver.to_path_buf()]);
        // A driver with no `libgcc` names a bare file name, which names no
        // file here, so the next process asks again: one may be installed by
        // then.
        let file = record
            .as_ref()
            .and_then(|r| std::fs::read_to_string(r).ok())
            .map(PathBuf::from)
            .filter(|file| file.is_file())
            .or_else(|| {
                let out =
                    spawn::output(Command::new(driver).arg("-print-libgcc-file-name")).ok()?;
                let file = String::from_utf8_lossy(&out.stdout).trim().to_string();
                record.iter().for_each(|r| remember(r, &file));
                Some(PathBuf::from(file))
            })?;
        file.parent()
            .filter(|dir| dir.is_absolute())
            .map(Path::to_path_buf)
    })
}

/// The machine's own musl driver, if it has one.
///
/// Two shapes, and the first is not a program at all. On Alpine the *host* is
/// musl: `cc` is already a musl compiler, `cc -dumpmachine` says
/// `<arch>-alpine-linux-musl`, and there is nothing to install and nothing to
/// swap. Everywhere else the wrapper is a separate program, and
/// `musl-clang` is preferred over `musl-gcc` because `-static-pie` under gcc
/// wants a `libgcc` built for musl and Debian's is not. `libc_flags` names the
/// baked unwinder so that Debian's glibc `libgcc_eh.a` is never reached.
///
/// The `-dumpmachine` spawn is only reached when tier 1 has already failed: a
/// `cc` that is a gcc, which is Ubuntu's default. A driver that can't run at
/// all is refused here, rather than quietly replaced by a wrapper.
fn system_musl(driver: &Path) -> Result<Option<PathBuf>, Refusal> {
    let host = spawn::output(Command::new(driver).arg("-dumpmachine")).map_err(|e| {
        Refusal::new(
            format!("cannot run {}: {e}", driver.display()),
            "install a C toolchain, or set `CC` to one",
        )
    })?;
    if host.status.success() && String::from_utf8_lossy(&host.stdout).contains("musl") {
        return Ok(Some(driver.to_path_buf()));
    }
    Ok(["musl-clang", "musl-gcc"]
        .iter()
        .find_map(|name| spawn::resolve(name)))
}

/// Writes the baked musl sysroot into `<dir>/musl/lib`.
///
/// The names are musl's own and [`musl::FILES`] carries them, because a driver
/// given `-B <dir>` looks for `rcrt1.o` and its siblings by exactly those
/// names.
///
/// This is eleven files and about 6.6 MB, so with a cache each is written there
/// once and hard-linked into every link directory from there
/// ([`stage_constant`]), the way the runtime archive is. Without one each is
/// written in place, skipped when a file of the same length is already there.
fn stage_sysroot(dir: &Path, store: Option<&Cache>) -> std::io::Result<()> {
    stage_baked(dir, store, &musl::FILES)
}

/// Only the baked `libunwind.a`, for a link through the machine's own musl
/// driver (see `libc_flags`).
fn stage_unwinder(dir: &Path, store: Option<&Cache>) -> std::io::Result<()> {
    stage_baked(dir, store, &[("libunwind.a", musl::LIBUNWIND_A)])
}

fn stage_baked(dir: &Path, store: Option<&Cache>, files: &[(&str, &[u8])]) -> std::io::Result<()> {
    let lib = dir.join("musl").join("lib");
    std::fs::create_dir_all(&lib)?;
    let digest = musl::sysroot_hash();
    for (name, bytes) in files {
        stage_constant(
            store,
            &format!("musl sysroot {digest} {name}"),
            bytes,
            &lib.join(name),
        )?;
    }
    Ok(())
}

/// Puts `bytes`, a constant of this binary, at `dest`.
///
/// With a cache, the bytes are written there once, as an entry keyed on
/// `name` (which carries their digest), and `dest` is a hard link to that
/// entry. A link directory staged this way costs the disk nothing the cache
/// has not already paid for. Without a cache, or if the cache cannot take the
/// entry, they are written in place ([`replace_with`]).
///
/// `dest` is never there yet: a link directory starts with nothing but the
/// objects of the last link ([`run`]).
///
/// An entry changed since it was stored is written again
/// ([`Cache::entry_stamped`]). These entries are hard-linked into every link
/// directory, where an edit in place reaches them, and such an edit keeps the
/// length, so a length alone would not notice it.
fn stage_constant(
    store: Option<&Cache>,
    name: &str,
    bytes: &[u8],
    dest: &Path,
) -> std::io::Result<()> {
    let Some(cache) = store else {
        return replace_with(dest, bytes);
    };
    let key = ActionKey::of(name.as_bytes());
    let entry = cache.entry_stamped(&key).or_else(|| {
        cache.put_stamped(&key, bytes);
        cache.entry(&key)
    });
    match entry {
        Some(entry) => stage_from(&entry, dest),
        None => replace_with(dest, bytes),
    }
}

/// Writes the **cross** sysroot into `<dir>/musl/lib`, copied from
/// `runtime_cross`'s `~/.buri` cache rather than from this binary.
///
/// [`stage_sysroot`]'s shape, over the cache's files rather than the baked
/// constants: the names are the same eleven, because the linker looks for them
/// by those names whichever tier staged them. Each is hard-linked from that
/// cache where the filesystem allows it ([`stage_from`]).
fn stage_cross_sysroot(cross: &Cross, dir: &Path) -> std::io::Result<()> {
    let src = cross.dir().join("musl").join("lib");
    let lib = dir.join("musl").join("lib");
    std::fs::create_dir_all(&lib)?;
    for (name, _) in musl::FILES {
        stage_from(&src.join(name), &lib.join(name))?;
    }
    Ok(())
}

/// Puts the file at `src` at `dest`, hard-linked where the filesystem allows
/// it and copied where it does not.
///
/// `src` is a file nothing writes to once it exists: a cache entry, or the
/// cross runtime in `~/.buri`. A hard link is the same file under a second
/// name, so a link directory staged this way costs only its directory entries.
///
/// **Nothing is ever written through `dest`.** It may be a hard link to a
/// cache entry from an earlier link, and writing into it would change that
/// entry. So the link or copy is made beside it and renamed over it
/// ([`replace_with`]'s rule). Two processes staging one key then take the same
/// path whichever is first, and `dest` is never missing.
fn stage_from(src: &Path, dest: &Path) -> std::io::Result<()> {
    let fresh = beside(dest);
    let staged = std::fs::hard_link(src, &fresh)
        .or_else(|_| std::fs::copy(src, &fresh).map(drop))
        .and_then(|()| std::fs::rename(&fresh, dest));
    // Still there after a failure, or after a rename onto the same file.
    let _ = std::fs::remove_file(&fresh);
    staged
}

/// Writes `bytes` to a new file renamed over `dest`, rather than into `dest`.
///
/// `dest` may be a hard link to a cache entry ([`stage_from`]), and truncating
/// it would rewrite that entry in place. And a process reading `dest`
/// meanwhile, such as the engine another `buri run` of the same program
/// started, reads the old file or the new one, never part of one.
pub(crate) fn replace_with(dest: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let fresh = beside(dest);
    // The temporary is left only by a failure.
    std::fs::write(&fresh, bytes)
        .and_then(|()| std::fs::rename(&fresh, dest))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&fresh);
        })
}

/// The members a Linux link can be handed, for
/// [`CDriver::only_needed_members`]: the baked archives' and the host's
/// `libgcc.a`'s.
struct Members {
    /// The host's `libgcc.a`.
    libgcc: PathBuf,
    /// Its bytes, once this process has read them.
    libgcc_bytes: std::sync::OnceLock<Option<Vec<u8>>>,
    /// The [`members::index`] of the runtime archive, `libc.a`, `libunwind.a`
    /// and `libgcc.a`, rooted at the crt objects.
    index: Vec<u8>,
    /// Where the member files are written, named by the index's record.
    dir: PathBuf,
}

/// The [`Members`] for `driver`'s `libgcc.a`, or `None` where the driver
/// names none, or an archive doesn't read.
///
/// The index is kept under `~/.buri/archive-index/`, named by the
/// `libgcc.a`'s identity and the baked archives' digests ([`record_for`]), so
/// a toolchain's few megabytes are read and indexed once.
fn archive_members(driver: &Path) -> Option<std::sync::Arc<Members>> {
    static READ: std::sync::Mutex<Vec<(String, Option<std::sync::Arc<Members>>)>> =
        std::sync::Mutex::new(Vec::new());
    remembered(&READ, driver.display().to_string(), || {
        let libgcc = builtins_dir(driver)?.join("libgcc.a");
        let header = format!(
            "archive index v1 {} {}",
            crate::build::actions::runtime_archive_hash(),
            musl::sysroot_hash()
        );
        let record = record_for("archive-index", &header, std::slice::from_ref(&libgcc))?;
        let dir = std::path::absolute(runtime_cross::buri_home().ok()?)
            .ok()?
            .join("archive-members")
            .join(record.file_name()?.to_str()?.get(..16)?);
        let libgcc_bytes = std::sync::OnceLock::new();
        let index = match std::fs::read(&record) {
            Ok(index) => index,
            Err(_) => {
                let bytes = read_toolchain_archive(&libgcc);
                let index = members::index(
                    &[
                        runtime_native::ARCHIVE,
                        musl::LIBC_A,
                        musl::LIBUNWIND_A,
                        bytes.as_deref()?,
                    ],
                    &musl::FILES
                        .iter()
                        .filter(|(name, _)| name.ends_with(".o"))
                        .map(|(_, bytes)| *bytes)
                        .collect::<Vec<_>>(),
                )?;
                remember(&record, &index);
                let _ = libgcc_bytes.set(bytes);
                index
            }
        };
        Some(std::sync::Arc::new(Members {
            libgcc,
            libgcc_bytes,
            index,
            dir,
        }))
    })
}

/// The bytes of a toolchain archive, counted as `toolchain archive bytes read`.
fn read_toolchain_archive(file: &Path) -> Option<Vec<u8>> {
    let bytes = std::fs::read(file).ok()?;
    crate::build::counted::add_n(
        crate::build::counted::Count::ToolchainArchiveBytes,
        bytes.len() as u64,
    );
    Some(bytes)
}

/// The archives cut to the `kept` members, each as the bytes of a thin
/// archive naming the members' files in `members.dir`, in
/// [`members::ARCHIVES`]'s order.
///
/// The directory is named by the archives' identities, so a member file holds
/// the bytes its name says while it has the length it was written with. A
/// member is written the first time a link needs it. Which members are there
/// is kept in the directory's [`WRITTEN`] file, so a process checks only the
/// members no earlier one did, rather than every member a link names. A link
/// the cut archives fail forgets that file ([`forget_member_files`]).
fn cut_archives(
    members: &Members,
    index: &members::Index<'_>,
    kept: &[bool],
) -> Option<[Thin; members::ARCHIVES]> {
    let archive = |a: usize| match a {
        0 => Some(runtime_native::ARCHIVE),
        1 => Some(musl::LIBC_A),
        2 => Some(musl::LIBUNWIND_A),
        _ => members
            .libgcc_bytes
            .get_or_init(|| read_toolchain_archive(&members.libgcc))
            .as_deref(),
    };
    let dir = &members.dir;
    let mut all = MEMBERS_CHECKED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let at = match all.iter().position(|(known, _)| known == dir) {
        Some(at) => at,
        None => {
            // Written by an earlier process. One of another length is
            // another index's, and is read as nothing.
            let written = std::fs::read(dir.join(WRITTEN)).unwrap_or_default();
            let mut checked = vec![false; index.members()];
            if written.len() == checked.len() {
                for (slot, byte) in checked.iter_mut().zip(written) {
                    *slot = byte == 1;
                }
            }
            all.push((dir.clone(), checked));
            all.len().checked_sub(1)?
        }
    };
    let checked = &mut all.get_mut(at)?.1;
    let prefix = dir.to_str()?.as_bytes();
    let mut cut: [Thin; members::ARCHIVES] = Default::default();
    let mut newly = false;
    for (m, _) in kept.iter().enumerate().filter(|(_, &keep)| keep) {
        let (a, start, len) = index.member(m)?;
        let mut digits = [0; 20];
        let number = decimal(m, &mut digits);
        let slot = checked.get_mut(m)?;
        if !*slot {
            crate::build::counted::add(crate::build::counted::Count::ArchiveMemberChecks);
            let mut name = number.to_vec();
            name.extend_from_slice(b".o");
            let file = dir.join(std::str::from_utf8(&name).ok()?);
            let there = std::fs::metadata(&file).is_ok_and(|meta| meta.len() == len as u64);
            if !there {
                let bytes = archive(a)?.get(start..start.checked_add(len)?)?;
                crate::build::create_parent(&file);
                replace_with(&file, bytes).ok()?;
            }
            *slot = true;
            newly = true;
        }
        cut.get_mut(a)?.push(&[prefix, b"/", number, b".o"], len);
    }
    if newly {
        let written: Vec<u8> = checked.iter().map(|&c| u8::from(c)).collect();
        // A file that can't be written only costs the next process its checks.
        let _ = replace_with(&dir.join(WRITTEN), &written);
    }
    Some(cut)
}

/// The file in a member directory that says which members are there: a byte
/// per member of the index, 1 for each one written.
const WRITTEN: &str = "written";

/// Which members this process knows are in each member directory, one flag
/// per member of the directory's index.
static MEMBERS_CHECKED: std::sync::Mutex<Vec<(PathBuf, Vec<bool>)>> =
    std::sync::Mutex::new(Vec::new());

/// Forgets which member files are there, after a link the cut archives
/// failed: the next one checks each member it names again, and writes the
/// ones that have gone.
fn forget_member_files() {
    let known = std::mem::take(
        &mut *MEMBERS_CHECKED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    for (dir, _) in known {
        let _ = std::fs::remove_file(dir.join(WRITTEN));
    }
}

/// The thin archive [`CDriver::as_one_input`] writes. Every unit's object ends
/// in `.o`, so no unit can take this name.
const OBJECTS_ARCHIVE: &str = "objects.a";

/// A GNU thin archive being built: the table of member paths, and each
/// member's place in it and length.
#[derive(Default)]
struct Thin {
    paths: Vec<u8>,
    members: Vec<(usize, usize)>,
}

impl Thin {
    /// Adds a member of `len` bytes, its path the concatenation of `path`.
    fn push(&mut self, path: &[&[u8]], len: usize) {
        self.members.push((self.paths.len(), len));
        for piece in path {
            self.paths.extend_from_slice(piece);
        }
        self.paths.extend_from_slice(b"/\n");
    }

    /// The archive: the table of paths, then one header per member and no
    /// contents.
    fn finish(self) -> Vec<u8> {
        let mut out = b"!<thin>\n".to_vec();
        ar_header(&mut out, b"//", None, self.paths.len());
        out.extend_from_slice(&self.paths);
        // Members start on an even offset, so an odd table is padded by a byte.
        out.extend(std::iter::repeat_n(b'\n', self.paths.len() % 2));
        for (at, len) in self.members {
            ar_header(&mut out, b"/", Some(at), len);
        }
        out
    }
}

/// `n` in decimal, written into the end of `digits`.
fn decimal(mut n: usize, digits: &mut [u8; 20]) -> &[u8] {
    let mut at = 0;
    for (i, d) in digits.iter_mut().enumerate().rev() {
        *d = b'0' | u8::try_from(n % 10).unwrap_or(0);
        n /= 10;
        if n == 0 {
            at = i;
            break;
        }
    }
    digits.get(at..).unwrap_or_default()
}

/// An archive member header with the name and size left blank: time, owner
/// and group 0, mode 644.
const AR_HEADER: &[u8; 60] = b"                0           0     0     644               `\n";

/// One 60-byte archive member header, filled into [`AR_HEADER`]: `name`, then
/// `number` in decimal if there is one, and `size`. Formatting the fields
/// cost about 2,000 instructions a header, and `fmt` about 400.
fn ar_header(out: &mut Vec<u8>, name: &[u8], number: Option<usize>, size: usize) {
    let mut header = *AR_HEADER;
    let mut digits = [0; 20];
    let number = number.map_or(&[][..], |n| decimal(n, &mut digits));
    let mut size_digits = [0; 20];
    let size = decimal(size, &mut size_digits);
    fill(header.iter_mut().take(16), &[name, number]);
    fill(header.iter_mut().skip(48).take(10), &[size]);
    out.extend_from_slice(&header);
}

/// Copies `pieces` one after another into `field`, leaving off whatever would
/// run past its end.
fn fill<'a>(field: impl Iterator<Item = &'a mut u8>, pieces: &[&[u8]]) {
    for (slot, &byte) in field.zip(pieces.iter().copied().flatten()) {
        *slot = byte;
    }
}

// ---------------------------------------------------------------------------
// The link
// ---------------------------------------------------------------------------

impl CDriver {
    /// The directory the objects are written into — `.buri/link/<link-key>`,
    /// which is only nameable once this linker's version has entered that key.
    pub fn in_dir(mut self, dir: PathBuf) -> CDriver {
        self.dir = dir;
        self
    }

    /// The same driver, keeping local symbols as [`KEEP_SYMBOLS`] does.
    pub fn keeping_symbols(mut self) -> CDriver {
        self.strip_locals = false;
        self
    }

    /// The same driver, staging from `cache` where it already holds a file.
    pub fn from_cache(mut self, cache: Cache) -> CDriver {
        self.store = Some(cache);
        self
    }

    /// The directory the objects are written into.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Where a finished link's bytes are kept until something takes them.
    ///
    /// The driver writes `artifact`, and a successful link immediately renames
    /// that to this: a file beside the directory rather than in it, because
    /// [`run`] links in a directory of its own and then puts that directory
    /// where the shared one was ([`publish`]), which would take the file with
    /// it.
    ///
    /// Not the driver's `-o` argument, deliberately: the driver is given the
    /// relative name `artifact` because a name that varies is a name that could
    /// vary the bytes, and the byte-for-byte rebuild check is a promise this
    /// file does not test its luck against.
    fn claimed(&self) -> PathBuf {
        let mut name = self.dir.file_name().unwrap_or_default().to_os_string();
        name.push(".artifact");
        self.dir.with_file_name(name)
    }

    /// The same driver, working in a directory no other link uses:
    /// `<link-key>.<process>.<n>`, beside the shared one.
    ///
    /// Two links of one key at once are ordinary — two targets of a suite can
    /// share a key, and `buri test` links on a pool of threads — and in one
    /// shared directory each removed and renamed files the other's driver was
    /// reading, and both claimed the same `artifact`.
    fn private(&self) -> CDriver {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut name = self.dir.file_name().unwrap_or_default().to_os_string();
        name.push(format!(".{}.{n}", std::process::id()));
        CDriver {
            dir: self.dir.with_file_name(name),
            ..self.clone()
        }
    }

    /// Which libc this link will answer with.
    ///
    /// Public because it is what a test asks to know whether it is looking at a
    /// hermetic link, and because a harness that reproduces the product's
    /// command line has to be able to say which one it reproduced.
    pub fn libc(&self) -> LibcMode {
        self.libc
    }

    /// Writes into the link directory the libc files [`platform_flags`] and
    /// [`prelink_args`] name, by relative path, for this link's libc.
    ///
    /// Eleven files under `musl/lib/` for a baked host link (`-B musl/lib -L
    /// musl/lib`) or a cross link (`-L musl/lib` and the crt objects by name),
    /// only `libunwind.a` for a link through the machine's own musl driver (an
    /// empty one, which the flags don't name, on a toolchain that baked none),
    /// and nothing otherwise. The baked bytes come from this binary; the cross bytes
    /// come from `runtime_cross`'s `~/.buri` cache.
    ///
    /// One function for every link that runs these flags, the product's and a
    /// test harness's, because which files the flags name depends on the C
    /// driver: a harness that staged only the baked sysroot linked on clang and
    /// failed every link on Alpine's gcc, whose flags name `libunwind.a` alone.
    ///
    /// [`platform_flags`]: CDriver::platform_flags
    pub fn stage_libc(&self) -> std::io::Result<()> {
        match (self.libc, &self.cross) {
            (LibcMode::MuslBaked, _) => stage_sysroot(&self.dir, self.store.as_ref()),
            (LibcMode::MuslSystem, _) => stage_unwinder(&self.dir, self.store.as_ref()),
            (LibcMode::MuslCross, Some(cross)) => stage_cross_sysroot(cross, &self.dir),
            _ => Ok(()),
        }
    }

    /// The program this link starts: `$CC`, or `cc`.
    pub fn driver(&self) -> &Path {
        &self.driver
    }

    /// Where one unit's object is written: in the link directory, under its
    /// name with every separator made a `_`.
    ///
    /// `Emitted::name` is documented as "stable, deterministic, and a
    /// filename". It is not trusted to be one: a separator would write outside
    /// the link directory.
    fn object_path(&self, name: &str) -> PathBuf {
        self.dir.join(name.replace(std::path::is_separator, "_"))
    }

    /// The flags that are the platform's, in the order the design states them.
    pub fn platform_flags(&self) -> Vec<String> {
        let mut flags: Vec<String> = Vec::new();
        match self.target.platform {
            Platform::Macos => {
                // No `-no_uuid`: macOS 26's dyld refuses a binary without an
                // LC_UUID, and ld64's UUID is a content digest, so keeping it
                // costs no reproducibility.
                flags.push("-Wl,-dead_strip".into());
                // Nothing loads an executable, so it needs no export trie.
                flags.push("-Wl,-no_exported_symbols".into());
                flags.push(FLAT_NAMESPACE.into());
                // The third source of nondeterminism, on the linker's side of
                // it. `ld64` records an `N_OSO` stab naming every input that
                // carries debug information, as an absolute path — and the
                // runtime archive carries debug information, so the artifact
                // held `<repository>/.buri/link/<key>/libburi_rt.a` and
                // therefore depended on where the repository was checked out
                // and on which cache key this link had. `-oso_prefix` strips a
                // prefix from those names, and the link runs *in* the link
                // directory (see `CDriver::link`), so `.` strips all of it: the
                // recorded name is `libburi_rt.a(...)`, which is a fact about
                // the link rather than about the machine.
                flags.push("-Wl,-oso_prefix,.".into());
                if self.strip_locals {
                    flags.push("-Wl,-S".into());
                    flags.push("-Wl,-x".into());
                }
                if self.merge_data_const {
                    flags.push("-Wl,-no_data_const".into());
                }
                // `-platform_version` is deliberately *not* passed. The driver
                // computes it from the selected SDK and passes its own, and a
                // second one is an error rather than an override; pinning it
                // here would also mean pinning a deployment target the runtime
                // archive was not built for.
            }
            _ if self.libc == LibcMode::MuslCross => {
                // The **post-object** half of the cross recipe. Everything that
                // precedes the objects — the mode flags and the crt-begin
                // objects — is [`prelink_args`], because a link line resolves
                // left to right and the crt objects are positional. Here go the
                // library search path, the two libraries the archive did not
                // carry, and the crt-end objects that close the sequence:
                // `libburi_rt.a` precedes `-lc` so musl's own `__addtf3`
                // references resolve against the archive's `compiler_builtins`,
                // and `-lunwind` names the baked unwinder.
                flags.push("-L".into());
                flags.push("musl/lib".into());
                flags.push("-lc".into());
                flags.push("-lunwind".into());
                flags.push("musl/lib/crtendS.o".into());
                flags.push("musl/lib/crtn.o".into());
                flags.extend(STRIP_DEBUG.iter().map(|&flag| flag.into()));
                flags.extend(self.strip_locals.then_some(STRIP_ALL.into()));
            }
            _ => {
                // A build id is a hash of content that is about to be compared
                // byte for byte.
                flags.push("-Wl,--build-id=none".into());
                flags.extend(STRIP_DEBUG.iter().map(|&flag| flag.into()));
                // `-dead_strip`'s counterpart: the artifact keeps the part of
                // the archive it reaches. Measured by relinking the x86-64
                // Linux CI job's own objects and archive with and without it,
                // debug information removed from both: 373 936 bytes against
                // 673 440. It does not touch `.debug_*` — the linked file is
                // 2.19 MB either way — which is why the test that polices this
                // measures the stripped size.
                flags.push("-Wl,--gc-sections".into());
                flags.extend(self.strip_locals.then_some(STRIP_ALL.into()));
                flags.extend(self.libc_flags());
            }
        }
        flags
    }

    /// The arguments that must precede the objects on a cross link, empty on
    /// every other link.
    ///
    /// A link line resolves left to right and the crt startup objects are
    /// positional: `rcrt1.o`, `crti.o` and `crtbeginS.o` come *before* the
    /// program's objects, and `crtendS.o`/`crtn.o` (in [`platform_flags`]) after
    /// the archive. The mode flags ride here too — `-nodefaultlibs
    /// -nostartfiles` because a cross host has no `libgcc` for the foreign
    /// architecture to leave to the driver, `--target=` to select the psABI, and
    /// the reproducibility pair — so that the whole line matches the recipe the
    /// cross link was proven with. Empty for a host link, which is what keeps
    /// that path byte-identical.
    fn prelink_args(&self) -> Vec<String> {
        if self.libc != LibcMode::MuslCross {
            return Vec::new();
        }
        let mut flags: Vec<String> = Vec::new();
        flags.push(format!(
            "--target={}",
            crate::compiler::backend::linux_triple(self.target.arch)
        ));
        flags.push("-static-pie".into());
        flags.push("-nodefaultlibs".into());
        flags.push("-nostartfiles".into());
        flags.push("-Wl,--gc-sections".into());
        flags.push("-Wl,--build-id=none".into());
        flags.push("musl/lib/rcrt1.o".into());
        flags.push("musl/lib/crti.o".into());
        flags.push("musl/lib/crtbeginS.o".into());
        flags
    }

    /// The half of [`platform_flags`] that answers "which libc", which on
    /// Linux is the half that decides whether the artifact is hermetic.
    ///
    /// [`platform_flags`]: CDriver::platform_flags
    fn libc_flags(&self) -> Vec<String> {
        let mut flags: Vec<String> = Vec::new();
        match self.libc {
            LibcMode::MuslBaked => {
                // `--target=` is what makes clang select musl's crt sequence
                // — `rcrt1.o crti.o crtbeginS.o … crtendS.o crtn.o`, in that
                // order — rather than the host glibc's; `-B` and `-L` are what
                // make it find them in the copy this binary carries instead of
                // in `/usr/lib`. Both prefixes are searched *before* the
                // driver's own directories, which is the whole mechanism.
                //
                // **No `--sysroot=musl`, and that is a measurement rather than
                // an omission.** It was the obvious flag and it makes the link
                // fail: clang locates its GCC installation relative to the
                // sysroot, a staged directory has none, and the link ended at
                // `mold: fatal: cannot open crtbeginS.o` — then, once those
                // were baked too, at `mold: fatal: library not found: gcc`.
                // The flag buys nothing the two prefixes do not already buy,
                // because a link reads no headers.
                //
                // Every path is **relative**, and the driver is run with
                // `current_dir` set to the link directory (`CDriver::link`).
                // That is the same reproducibility discipline the object names
                // are under: an absolute `-L` would put the checkout's path on
                // the command line, and a command line is what
                // `--check-reproducible` compares two of.
                flags.push(format!(
                    "--target={}",
                    crate::compiler::backend::linux_triple(self.target.arch)
                ));
                flags.push("-B".into());
                flags.push("musl/lib".into());
                flags.push("-L".into());
                flags.push("musl/lib".into());
                // Where the driver's own `libgcc.a` is, for `-lgcc` below. A
                // clang that finds no GCC installation for the musl triple —
                // clang 21 on Ubuntu 26.04 — still finds its host's, and the
                // two are one architecture on this path. The path is
                // absolute, and it names this machine's toolchain rather than
                // the checkout, the same fact the driver's version already
                // puts in the `link` key.
                flags.extend(
                    builtins_dir(&self.driver)
                        .into_iter()
                        .flat_map(|dir| ["-L".into(), dir.display().to_string()]),
                );
                flags.push("-static-pie".into());
                // **The unwinder is the one library the driver must not
                // choose**, and it is the narrowest place the rule in this
                // file's header could be narrowed to. clang's default for a
                // Linux target is glibc's `libgcc_eh.a`, and that archive is
                // not libc-neutral the way the rest of `libgcc` is: linking it
                // gave `undefined symbol: _dl_find_object, referenced by
                // libgcc_eh.a(unwind-dw2-fde-dip.o)` — glibc's unwinder
                // reaching for a glibc-only loader entry point from inside a
                // binary that has just left glibc behind. `-unwindlib=none`
                // drops it; `-lunwind` names the `libunwind.a` this toolchain
                // baked (`musl::LIBUNWIND_A`, staged beside `libc.a` and found
                // through the `-L` above).
                //
                // `-lgcc` and `-lc` are left to the driver on purpose. `-lc`
                // resolves to the staged `libc.a`, because `-L musl/lib` is
                // searched first. `-lgcc` resolves to the host's, through the
                // `-L` of [`builtins_dir`], and that is correct rather than
                // tolerated: it is the compiler builtins —
                // `__addtf3`, `__floatsitf`, `__fixunstfsi` — which are
                // arithmetic and know nothing about a libc.
                //
                // **`-nodefaultlibs`, with the builtins taken from
                // `libburi_rt.a`'s own `compiler_builtins`, was tried and is
                // wrong: musl's `libc.a` needs builtins too.** Its
                // `vfprintf.lo` reaches for `__addtf3`, `__netf2`,
                // `__floatsitf` and `__fixunstfsi` to format a long double, and
                // libc is scanned *after* the archive — so a link with no
                // runtime archive on the line, which is every link in
                // `tests/native/link.rs`, ended at four undefined symbols
                // inside libc itself. (`-rtlib=compiler-rt` is not the escape
                // either: Debian ships no `libclang_rt.builtins.a` for a musl
                // triple.)
                //
                // `-lunwind` comes after `libburi_rt.a` on the command line,
                // because `platform_flags` is appended after the inputs and an
                // ELF linker resolves left to right.
                flags.push("-unwindlib=none".into());
                flags.push("-lunwind".into());
            }
            // The machine's musl is already the driver's own libc, so there is
            // nothing to point it at, only the mode to ask for and the
            // unwinder. A Debian `musl-gcc` leaves unwinding to the host's
            // `libgcc_eh.a`, built for glibc, and the link ended at `undefined
            // symbol: _dl_find_object`. The baked `libunwind.a`, after the
            // runtime archive, answers every `_Unwind_*` first.
            LibcMode::MuslSystem => {
                flags.push("-static-pie".into());
                if musl::BAKED {
                    flags.push("musl/lib/libunwind.a".into());
                }
            }
            LibcMode::Glibc => {
                // **The `BURI_MUSL=off` path, and the only one that keeps
                // these three.** What `std` and the runtime archive reach for,
                // and what macOS gets for free because libSystem is all of
                // them at once. Harmless where glibc has folded them in, and
                // required where it has not — the same three
                // `tests/native/runtime.rs` passes for the same archive.
                //
                // The reason `-lm` was load-bearing survives the flag's
                // removal from every other path: `tokio`'s multi-thread worker
                // calls libm's `power` (its mean-poll-time estimator), and since
                // the thread pool made `rt::Launch::launch` reachable,
                // `libburi_rt.a` carries that worker in every Buri program. On
                // glibc that call needs `-lm` and a link without it ends at
                // `undefined reference to 'pow'`. On musl it needs nothing:
                // `power` is *in* `libc.a`, along with everything `-lpthread`
                // and `-ldl` used to name, and musl ships no `libpthread.a`
                // stub for `-lpthread` to find — so passing them against the
                // baked sysroot is not a harmless extra but `cannot find
                // -lpthread`, a hard error before a single symbol is resolved.
                //
                // They come *after* the archive on the command line
                // (`CDriver::link` below), which is the half that matters to a
                // left-to-right ELF linker: `-lm` ahead of `libburi_rt.a`
                // resolves nothing.
                flags.push("-lpthread".into());
                flags.push("-ldl".into());
                flags.push("-lm".into());
            }
            // Unreachable from the `_` arm this is called under: a cross link
            // takes `platform_flags`'s own `MuslCross` branch above and never
            // reaches here, and `NotLinux` is macOS. Spelled out rather than
            // caught by a wildcard so that a fourth platform cannot silently
            // inherit a Linux libc.
            LibcMode::MuslCross | LibcMode::NotLinux => {}
        }
        flags
    }
}

/// What a linker contributes to the `link` key: who links (its name and
/// `--version` banner) and how ([`CDriver::link_identity`]: the libc, the
/// sysroot and the flags).
pub struct LinkerIdentity {
    pub name: String,
    pub version: String,
    pub link: String,
}

impl CDriver {
    /// The three terms [`crate::build::actions::link_key_of`] reads.
    pub fn identity(&self) -> LinkerIdentity {
        LinkerIdentity {
            name: self.name().to_string(),
            version: self.version(),
            link: self.link_identity(),
        }
    }

    /// The linker as the user chose it: `CC` and `BURI_LINKER` as set, or the
    /// machine's own driver when the link uses no sysroot of this toolchain's.
    /// `None` when the link is this toolchain's alone.
    pub fn chosen_outside(&self) -> Option<String> {
        let own = matches!(self.libc, LibcMode::MuslBaked | LibcMode::MuslCross);
        let driver = match std::env::var("CC") {
            Ok(cc) => Some(format!("`CC={cc}`")),
            Err(_) => (!own).then(|| format!("`{}`", self.driver.display())),
        };
        let forced = std::env::var("BURI_LINKER")
            .ok()
            .map(|l| format!("`BURI_LINKER={l}`"));
        match (driver, forced) {
            (Some(d), Some(f)) => Some(format!("{d} with {f}")),
            (one, other) => one.or(other),
        }
    }

    /// Whether a written link takes the baked musl: also when a gcc `cc` sent the
    /// linker to a musl driver on `PATH`, unless `BURI_MUSL=system` was set.
    fn writes_baked(&self) -> bool {
        match self.libc {
            LibcMode::MuslBaked => true,
            LibcMode::MuslSystem if musl::BAKED => {
                std::env::var_os("BURI_MUSL").is_none_or(|forced| forced != "system")
            }
            _ => false,
        }
    }

    /// Enters the `link` key, with [`CDriver::version`].
    pub fn name(&self) -> &'static str {
        self.flavour.name()
    }

    /// The linker's own identity, for the same reason `Backend::identity`
    /// exists: `ld64` and `mold` do not produce the same bytes.
    pub fn version(&self) -> String {
        self.version.get()
    }

    /// The libc, the sysroot's digest, and the flags — hashed, because the
    /// flags are a list and a key term is a string.
    ///
    /// All three and not one of them. The **mode** is what a reader would
    /// think of first and is the weakest of the three on its own: two
    /// toolchains can both say `musl-baked`. The **sysroot digest** is what
    /// separates them, and it belongs here for the same reason
    /// `runtime_archive_hash` is in this key — a link's output depends on
    /// musl's `libc.a` exactly as it depends on `libburi_rt.a`, so a toolchain
    /// built against a different musl must miss. The **flags** are the
    /// backstop: they are the thing that actually reaches the driver, and a
    /// future flag added on one path and not another would move the bytes
    /// without moving either of the other two terms. `musl::sysroot_hash` is
    /// valid on a toolchain that baked nothing, so no branch is needed for the
    /// empty case.
    pub fn link_identity(&self) -> String {
        let mut text = String::from(self.libc.key());
        // Under one musl driver, a written link and `BURI_MUSL=system`'s are two files.
        if self.writes_baked() {
            text.push_str("\u{0}baked");
        }
        text.push('\u{0}');
        // The sysroot this link stages: the baked one on a host link, and the
        // cross cache's on a cross link. Both are digests of the exact bytes the
        // link uses, so a toolchain built against a different musl misses.
        let sysroot = self
            .cross
            .as_ref()
            .map_or_else(musl::sysroot_hash, |c| c.sysroot_hash().to_string());
        text.push_str(&sysroot);
        // The whole command line the link runs, prelude included. On a host link
        // `prelink_args` is empty, so this is exactly the string it always was.
        for flag in self.prelink_args().into_iter().chain(self.platform_flags()) {
            text.push('\u{0}');
            text.push_str(&flag);
        }
        // The cross archive's digest, because the `link` key's own `runtime`
        // term is the *host* archive's (`build::actions::runtime_archive_hash`)
        // and would not move when the cross one did. On a host link there is no
        // cross archive and that term already covers the runtime.
        if let Some(cross) = &self.cross {
            text.push('\u{0}');
            text.push_str(cross.archive_hash());
        }
        hash_bytes(text.as_bytes())
    }

    /// Writes the objects and the runtime archive into the link directory and
    /// runs the driver over them.
    ///
    /// No shipping linker links incrementally — mold rejected it as
    /// irreproducible, LLD calls it a non-goal, and Zig's Mach-O in-place
    /// patcher is unfinished — so the link itself is always full. An object the
    /// cache holds is linked where it is, so only the units this build emitted
    /// are written. The saving that matters is upstream of here, in the codegen
    /// units that were never re-emitted.
    pub fn link(
        &self,
        units: &[Emitted],
        out: &Path,
        opts: &LinkOptions,
    ) -> Result<(), Diagnostics> {
        let _phase = crate::profile::enter(crate::profile::Phase::Link);
        crate::build::counted::add(crate::build::counted::Count::Links);
        let mut diagnostics = Diagnostics::new();
        if let Err(e) = std::fs::create_dir_all(&self.dir) {
            diagnostics.push(
                Diagnostic::error(
                    Span::NONE,
                    format!("cannot create {}: {e}", self.dir.display()),
                )
                .with_fix("check the directory exists and is writable"),
            );
            return Err(diagnostics);
        }

        // Written whole, with no linker process, where it can be; the linker
        // links what it can't.
        if crate::build::direct::wanted(opts.target, opts.profile) {
            use crate::build::direct_elf::{self, Source};
            let objects: Vec<&[u8]> = units.iter().map(|u| u.bytes.as_slice()).collect();
            let artifact = self.dir.join("artifact");
            let written = match (self.libc, &self.cross) {
                (LibcMode::NotLinux, _) => crate::build::direct::link(&objects, &artifact),
                _ if self.writes_baked() => {
                    direct_elf::link(opts.target, Source::Baked, &objects, &artifact)
                }
                (LibcMode::MuslCross, Some(cross)) => {
                    direct_elf::link(opts.target, Source::Cross(cross.dir()), &objects, &artifact)
                }
                _ => Err("only a musl link this toolchain carries is written directly".into()),
            };
            #[cfg(feature = "test-hooks")]
            let written = match std::env::var_os(crate::build::direct::FALL_BACK) {
                Some(_) => Err(format!("{} is set", crate::build::direct::FALL_BACK)),
                None => written,
            };
            match written {
                Ok(()) => {
                    crate::build::create_parent(out);
                    return self.claim(out);
                }
                Err(why) => {
                    crate::build::fell_back::note(crate::build::fell_back::Way::Linked, &why);
                    if let Some(refused) = &self.refused {
                        let note = format!("buri can't write this program itself: {why}");
                        diagnostics.push(refused.clone().with_note(note).diagnostic(Span::NONE));
                        return Err(diagnostics);
                    }
                }
            }
        }

        // One unit per worker. Every unit writes its own file and reads nothing
        // any other unit writes, so the only thing the division decides is
        // which core does the `read`, and the order of `objects` — which the
        // command line depends on, and which `parallel::map` preserves. A
        // program of several hundred units is several hundred `open`/`read`
        // round trips over eight megabytes.
        #[expect(
            clippy::result_large_err,
            reason = "every error ends up in `diagnostics` as a `Diagnostic`, and boxing it would \
                      only be unboxed again below"
        )]
        let staged: Vec<Result<PathBuf, Diagnostic>> =
            crate::parallel::map_items(units, |_, unit| {
                let path = self.object_path(&unit.name);
                // The cache's own file, where it holds these bytes: the linker
                // reads it where it is, so a link directory costs the disk nothing
                // the cache has not already paid for, and a cold link makes no
                // hard link per object (about 0.3 ms each on APFS). The length is
                // checked because the entry is named by the unit's key, and the
                // bytes in hand are what this link is of. That check is the
                // whole of what `Cache::entry` adds, against the stored length
                // rather than the length in hand, so one `stat` answers both
                // and the entry's tag is not read again. An entry is only ever a
                // file, and one another process is still writing is shorter
                // than its bytes, so its length is all the `stat` has to
                // answer. A unit the cache could not take has no entry.
                let entry = self
                    .store
                    .as_ref()
                    .zip(unit.key.as_ref())
                    .map(|(cache, key)| cache.path(key))
                    .filter(|e| {
                        std::fs::metadata(e).is_ok_and(|m| m.len() == unit.bytes.len() as u64)
                    });
                if let Some(entry) = entry {
                    return Ok(entry);
                }
                // A unit this build emitted, or a link with no cache.
                replace_with(&path, &unit.bytes)
                    .map_err(|e| {
                        Diagnostic::error(
                            Span::NONE,
                            format!("cannot write {}: {e}", path.display()),
                        )
                    })
                    .map(|()| path)
            });
        let mut objects: Vec<PathBuf> = Vec::with_capacity(units.len());
        for one in staged {
            match one {
                Ok(path) => objects.push(path),
                Err(d) => {
                    diagnostics.push(d);
                    return Err(diagnostics);
                }
            }
        }

        let staged_sysroot = self.stage_libc();
        if let Err(e) = staged_sysroot {
            diagnostics.push(Diagnostic::error(
                Span::NONE,
                format!(
                    "cannot write the musl sysroot into {}: {e}",
                    self.dir.display()
                ),
            ));
            return Err(diagnostics);
        }

        // Every link names the archive: every Buri entry point calls into it, and
        // `actions::native_gap` refuses native outputs on a toolchain without one.
        //
        // The bytes are the baked host archive, or — on a cross link — the
        // one `runtime_cross` built and cached for the target. Staged under
        // the one name the command line uses either way. The "write only if
        // the size differs" guard is worth most here: the archive is the
        // largest file the link touches and a `--watch` loop reuses the
        // directory on every pass.
        //
        // The host archive is a constant of this binary, so with a cache it
        // is written there once, as an entry keyed on its digest, and
        // hard-linked into every link directory from there. Sixteen
        // megabytes per link directory was most of what a cold `buri test`
        // wrote to disk.
        let archive = self.dir.join(runtime_native::ARCHIVE_NAME);
        let written = match (&self.cross, &self.store) {
            (Some(cross), _) => stage_from(&cross.archive(), &archive),
            (None, store) => stage_constant(
                store.as_ref(),
                &format!(
                    "runtime archive {}",
                    crate::build::actions::runtime_archive_hash()
                ),
                runtime_native::ARCHIVE,
                &archive,
            ),
        };
        if let Err(e) = written {
            diagnostics.push(Diagnostic::error(
                Span::NONE,
                format!("cannot write {}: {e}", archive.display()),
            ));
            return Err(diagnostics);
        }

        crate::build::create_parent(out);
        // The driver writes inside the link directory, and [`place_from`] puts
        // the bytes at `out`, the same way a `link` cache hit does
        // (`actions::write_executable`). Unchanged bytes leave `out` alone.
        //
        // What the driver wrote is *claimed* rather than read into memory:
        // renamed to a name this process owns, copied from there to `out`, and
        // handed back to the caller as a [`Staged`] for the cache to move in.
        // See [`Staged`] for why the linked bytes reach the cache by a rename
        // rather than by a second write of the same hundred megabytes.
        //
        // The driver is *run in* the link directory and every path it is given
        // is relative to it, which is the other half of the third source of
        // nondeterminism. `ld64` records an input's path in an `N_OSO` stab for
        // every input that carries debug information, and the runtime archive
        // does: an artifact linked from `.buri/link/<key>/libburi_rt.a` carried
        // that absolute path, so the same objects linked in two directories —
        // which is exactly what `--check-reproducible` arranges — produced two
        // different executables, and two checkouts at two paths produced two
        // different executables for the same reason. Relative names make the
        // recorded path `libburi_rt.a(...)`, which is a fact about the link and
        // not about the machine.
        //
        // An object read from the cache is named by its absolute path. No
        // backend writes debug information, so no `N_OSO` names it and the
        // bytes are the ones a staged copy links to.
        // `two_checkouts_of_one_tree_build_identical_bytes` fails the day one does.
        let names: Vec<String> = objects
            .iter()
            .map(|path| {
                if path.parent() == Some(self.dir.as_path()) {
                    path.file_name()
                        .unwrap_or(path.as_os_str())
                        .to_string_lossy()
                        .into_owned()
                } else {
                    std::path::absolute(path)
                        .unwrap_or_else(|_| path.clone())
                        .to_string_lossy()
                        .into_owned()
                }
            })
            .collect();
        let args = self.driver_args(&names);

        // The linker itself, with the command the driver would have run (see
        // `Replay`). A failure falls through to the driver, which either links
        // or reports the error in its own words.
        let keep = self.store.is_some();
        let replay = self.replay(&args, &names, keep);
        if let Some(replay) = &replay {
            let inputs = self.as_one_input(&names, units);
            let cut = self.cuts_archives();
            if cut {
                let _ = self.only_needed_members(units);
            }
            let whole = replay.argv(inputs.as_deref().unwrap_or(&names));
            let system = self.cut_libsystem(replay, &whole, units);
            let mut argv = system.as_ref().map_or(&whole, |(argv, _)| argv);
            let mut linked = self.run_linker(&replay.program, argv);
            // A symbol the cut `libSystem.tbd` left out fails the link, which
            // runs again with the whole one.
            if let Some((_, symbols)) = &system {
                if linked {
                    crate::build::counted::add_n(
                        crate::build::counted::Count::SystemSymbols,
                        *symbols as u64,
                    );
                } else {
                    argv = &whole;
                    linked = self.run_linker(&replay.program, argv);
                }
            }
            // The whole archives go back, as every other link leaves them.
            // A link the cut broke, say because a member file was deleted,
            // runs again with them, so the replay isn't taken for stale, and
            // the next link checks each member file again. One that can't be
            // written is the driver's to report.
            if cut {
                let _ = self.stage_whole_archives();
                if !linked {
                    forget_member_files();
                    linked = self.run_linker(&replay.program, argv);
                }
            }
            // Only this link reads the archive, so it isn't left in the link
            // directory. One that can't be removed is harmless: the next link
            // replaces it.
            if inputs.is_some() {
                let _ = std::fs::remove_file(self.dir.join(OBJECTS_ARCHIVE));
            }
            if linked {
                return self.claim(out);
            }
        }

        let mut command = Command::new(&self.driver);
        self.pin(&mut command);
        command.args(&args);
        let spelled = format!("cd {} && {}", self.dir.display(), command_line(&command));
        crate::build::counted::add(crate::build::counted::Count::LinkProcesses);
        match spawn::output(&mut command) {
            Ok(status) if status.status.success() => {
                if replay.is_some() {
                    // The replay failed where the driver did not, so it is stale.
                    self.forget_replay(keep);
                }
                self.claim(out)
            }
            Ok(out) => {
                let text = String::from_utf8_lossy(&out.stderr);
                let mut d = Diagnostic::error(
                    Span::NONE,
                    format!("the link failed ({})", self.flavour.name()),
                );
                for line in text.lines().take(20) {
                    d = d.with_note(line.to_string());
                }
                diagnostics.push(d.with_note(spelled).with_fix(
                    "if the C compiler does not understand the chosen linker, set \
                     `BURI_LINKER=cc` to use the system default",
                ));
                Err(diagnostics)
            }
            Err(e) => {
                diagnostics.push(
                    Diagnostic::error(
                        Span::NONE,
                        format!("cannot run {}: {e}", self.driver.display()),
                    )
                    .with_fix("install a C toolchain, or set `CC` to one"),
                );
                Err(diagnostics)
            }
        }
    }

    /// Runs `linker` with `argv` in the link directory, and whether it linked:
    /// through the resident linker beside it where there is one
    /// (`build/resident.rs`), and otherwise as a process of its own.
    fn run_linker(&self, linker: &Path, argv: &[String]) -> bool {
        if let Some(linked) = resident::link(linker, &self.dir, argv, |c| self.pin(c)) {
            return linked;
        }
        crate::build::counted::add(crate::build::counted::Count::LinkProcesses);
        let mut direct = Command::new(linker);
        self.pin(&mut direct);
        direct.args(argv);
        spawn::output(&mut direct).is_ok_and(|done| done.status.success())
    }

    /// The objects as one linker argument, on an ELF link: a thin archive in
    /// the link directory that names each object, loaded whole.
    ///
    /// mold checks every argument against each of its options, twice, and
    /// opens each input file on its own. A unit named on the command line
    /// cost a link about 500 k instructions more than the same unit as an
    /// archive member. A thin archive holds only the paths, so writing one
    /// costs a few kilobytes. `--whole-archive` keeps every unit, as naming
    /// it did, and the linked bytes are the same. `ld64` reads no thin
    /// archive, so a macOS link still names each object.
    fn as_one_input(&self, names: &[String], units: &[Emitted]) -> Option<Vec<String>> {
        if self.target.platform != Platform::Linux {
            return None;
        }
        let mut thin = Thin::default();
        for (name, unit) in names.iter().zip(units) {
            thin.push(&[name.as_bytes()], unit.bytes.len());
        }
        replace_with(&self.dir.join(OBJECTS_ARCHIVE), &thin.finish()).ok()?;
        Some(
            ["--whole-archive", OBJECTS_ARCHIVE, "--no-whole-archive"]
                .map(String::from)
                .to_vec(),
        )
    }

    /// Where the runtime archive, `libc.a`, `libunwind.a` and a cut
    /// `libgcc.a` are staged, in [`members::ARCHIVES`]'s order. The cut
    /// `libgcc.a` is first on the library path, ahead of the host's.
    fn cut_archive_paths(&self) -> [PathBuf; members::ARCHIVES] {
        let lib = self.dir.join("musl").join("lib");
        [
            self.dir.join(runtime_native::ARCHIVE_NAME),
            lib.join("libc.a"),
            lib.join("libunwind.a"),
            lib.join("libgcc.a"),
        ]
    }

    /// Stages the whole baked archives again, over cut ones, and takes the
    /// cut `libgcc.a` away, so the host's is found again.
    fn stage_whole_archives(&self) -> std::io::Result<()> {
        let [.., libgcc] = self.cut_archive_paths();
        let _ = std::fs::remove_file(libgcc);
        stage_baked(
            &self.dir,
            self.store.as_ref(),
            &[("libc.a", musl::LIBC_A), ("libunwind.a", musl::LIBUNWIND_A)],
        )?;
        stage_constant(
            self.store.as_ref(),
            &format!(
                "runtime archive {}",
                crate::build::actions::runtime_archive_hash()
            ),
            runtime_native::ARCHIVE,
            &self.dir.join(runtime_native::ARCHIVE_NAME),
        )
    }

    /// Whether this link hands mold cut archives: a mold link against the
    /// baked sysroot, which a cross link never is. lld reads only the members
    /// the archive's symbol index leads it to, so there is nothing to gain
    /// there.
    fn cuts_archives(&self) -> bool {
        self.libc == LibcMode::MuslBaked && matches!(self.flavour, Flavour::Mold)
    }

    /// Replaces the staged runtime archive, `libc.a` and `libunwind.a`, and
    /// the host's `libgcc.a`, with thin archives of only the members this
    /// program can need, where [`CDriver::cuts_archives`].
    ///
    /// mold reads every member of every archive it is handed, needed or not,
    /// so its cost followed the archives' size rather than the program's. A
    /// small program needs about a fifth of the members, and a link handed
    /// only those took 29% fewer instructions and wrote the same bytes.
    ///
    /// The members are `build/members.rs`'s answer for the symbols the
    /// program's objects need. Each is a file under `~/.buri/archive-members/`,
    /// written the first time a link needs it, and the thin archives name them
    /// there, so a link writes a few kilobytes rather than the members'
    /// megabytes.
    ///
    /// `None` when something can't be read or written. The caller stages the
    /// whole archives again after the link either way.
    fn only_needed_members(&self, units: &[Emitted]) -> Option<()> {
        let members = archive_members(&self.driver)?;
        let index = members::Index::read(&members.index)?;
        let mut needs = Vec::new();
        for unit in units {
            members::undefined(&unit.bytes, &mut needs)?;
        }
        let kept = index.keep(needs);
        let [runtime, libc, unwind, libgcc] = cut_archives(&members, &index, &kept)?;
        let baked: usize = [&runtime, &libc, &unwind]
            .iter()
            .map(|cut| cut.members.len())
            .sum();
        let toolchain = libgcc.members.len();
        self.cut_archive_paths()
            .iter()
            .zip([runtime, libc, unwind, libgcc])
            .try_for_each(|(path, cut)| replace_with(path, &cut.finish()))
            .ok()?;
        crate::build::counted::add_n(crate::build::counted::Count::ArchiveMembers, baked as u64);
        crate::build::counted::add_n(
            crate::build::counted::Count::ToolchainArchiveMembers,
            toolchain as u64,
        );
        Some(())
    }

    /// `argv`, a macOS link's, with `-lSystem` swapped for a `libSystem.tbd`
    /// in the cache naming only what the inputs need
    /// (`build/libsystem.rs`), and how many symbols it names. `None` when
    /// there's no cache, nothing to swap, or something can't be read or written.
    fn cut_libsystem(
        &self,
        replay: &Replay,
        argv: &[String],
        units: &[Emitted],
    ) -> Option<(Vec<String>, usize)> {
        let cache = self.store.as_ref()?;
        if self.target.platform != Platform::Macos {
            return None;
        }
        let at = argv.iter().position(|arg| arg == "-lSystem")?;
        let system = system_needs(replay, argv, &self.dir)?;
        let mut names: Vec<&[u8]> = system.archives.iter().map(Vec::as_slice).collect();
        for unit in units {
            libsystem::undefined(&unit.bytes, |name| {
                if system.exports.has(name) {
                    names.push(name);
                }
            })?;
        }
        names.sort_unstable();
        names.dedup();
        // Kept in the cache by its bytes, so the links of a program edited
        // again find it there rather than write it again.
        let text = system.exports.cut(&names);
        let key = ActionKey::of(text.as_bytes());
        let tbd = cache.entry(&key).or_else(|| {
            cache.put(&key, text.as_bytes());
            cache.entry(&key)
        })?;
        let mut cut = argv.to_vec();
        *cut.get_mut(at)? = tbd.to_string_lossy().into_owned();
        Some((cut, names.len()))
    }

    /// Takes the `artifact` a successful link wrote and puts its bytes at `out`.
    fn claim(&self, out: &Path) -> Result<(), Diagnostics> {
        let mut diagnostics = Diagnostics::new();
        let staged = self.dir.join("artifact");
        // Claimed before anything reads it. Two builds of one key share this
        // directory — the directory *is* the key — so `artifact` is a name a
        // second process's linker may truncate at any moment. Renaming it into
        // a name this process owns closes that window to the length of a
        // rename.
        let claimed = self.claimed();
        if let Err(e) = std::fs::rename(&staged, &claimed) {
            diagnostics.push(Diagnostic::error(
                Span::NONE,
                format!("the link produced no {}: {e}", staged.display()),
            ));
            return Err(diagnostics);
        }
        if let Err(e) = place_from(&claimed, out) {
            // A failed link owes the link directory no hundred-megabyte file.
            let _ = std::fs::remove_file(&claimed);
            diagnostics.push(
                Diagnostic::error(Span::NONE, format!("cannot write {}: {e}", out.display()))
                    .with_fix("check the directory exists and is writable"),
            );
            return Err(diagnostics);
        }
        Ok(())
    }

    /// Runs `command` in the link directory with the environment pinned.
    ///
    /// The parent's environment, unlike every other action this toolchain
    /// spawns (`build/spawn.rs` clears it). A C driver finds its assembler, its
    /// own linker and its SDK through `PATH`, `DEVELOPER_DIR` and `SDKROOT`, so
    /// clearing them would make the link fail rather than deterministic. What
    /// is pinned instead is everything that could reach the *bytes*.
    pub fn pin(&self, command: &mut Command) {
        command.current_dir(&self.dir);
        command.env("SOURCE_DATE_EPOCH", spawn::SOURCE_DATE_EPOCH);
        command.env("TZ", "UTC");
        command.env("LC_ALL", "C");
        command.env("ZERO_AR_DATE", "1");
    }

    /// The driver's arguments for a link of these objects, in order.
    pub fn driver_args(&self, objects: &[String]) -> Vec<std::ffi::OsString> {
        let mut args: Vec<std::ffi::OsString> = Vec::new();
        args.extend(self.flavour.driver_flags().iter().map(Into::into));
        // On a cross link, `-B <gcc-ld dir>` makes `-fuse-ld=lld` find rustc's
        // bundled `ld.lld`, so no system lld need be on `PATH` (see
        // `select_cross`).
        if let Some(dir) = &self.lld_dir {
            args.push("-B".into());
            args.push(dir.into());
        }
        args.push("-o".into());
        args.push("artifact".into());
        // The cross prelude comes before the objects because a link line
        // resolves left to right (see `prelink_args`).
        args.extend(self.prelink_args().into_iter().map(Into::into));
        args.extend(objects.iter().map(Into::into));
        args.push(runtime_native::ARCHIVE_NAME.into());
        args.extend(self.platform_flags().into_iter().map(Into::into));
        args
    }

    /// Links a host in `dir` from `main.o` and all of `libburi_rt.a`, both
    /// already there, into `dir/<name>` (`build/test_host.rs`). The error is
    /// the linker's own words.
    pub fn link_test_host(&self, dir: &Path, name: &str) -> Result<(), String> {
        let _phase = crate::profile::enter(crate::profile::Phase::Link);
        crate::build::counted::add(crate::build::counted::Count::Links);
        let mut command = Command::new(&self.driver);
        self.clone().in_dir(dir.to_path_buf()).pin(&mut command);
        command.args(self.flavour.driver_flags());
        command.args(["-o", name, "main.o"]);
        command.arg(format!("-Wl,-force_load,{}", runtime_native::ARCHIVE_NAME));
        command.arg(FLAT_NAMESPACE);
        crate::build::counted::add(crate::build::counted::Count::LinkProcesses);
        match spawn::output(&mut command) {
            Ok(out) if out.status.success() => Ok(()),
            // Without the warnings, which an SDK older than the archive's
            // objects prints one of per object.
            Ok(out) => Err(String::from_utf8_lossy(&out.stderr)
                .lines()
                .filter(|line| !line.contains("warning:"))
                .collect::<Vec<_>>()
                .join("\n")),
            Err(e) => Err(format!("cannot run {}: {e}", self.driver.display())),
        }
    }
}

// ---------------------------------------------------------------------------
// Calling the linker directly
// ---------------------------------------------------------------------------

/// The linker command the driver runs, with the objects cut out.
///
/// Every link used to start three processes: the nix `cc` wrapper's bash,
/// clang, then the linker. clang and lld each pay libLLVM's static
/// initializers just to start, which was more CPU than compiling hello world.
/// So the driver is asked once, with `-###`, what it would run:
///
/// ```text
/// cc -### -fuse-ld=lld -o artifact main.o libburi_rt.a -Wl,-dead_strip -Wl,-oso_prefix,.
///  "/nix/store/…-lld-21.1.7/bin/ld64.lld" "-demangle" "-dynamic" "-arch" "arm64" … "-o" "artifact"
///      "-L…" "main.o" "libburi_rt.a" "-dead_strip" "-oso_prefix" "." "-lSystem" "…/libclang_rt.osx.a"
/// ```
///
/// and every later link runs that line with its own objects spliced in. The
/// driver still decides every flag, crt object and library; it just decides
/// once per toolchain instead of once per link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replay {
    program: PathBuf,
    /// The linker's arguments up to the first object.
    before: Vec<String>,
    /// Its arguments after the last object.
    after: Vec<String>,
}

/// Where the objects go in a stored [`Replay`].
const OBJECTS: &str = "\u{1}objects";

impl Replay {
    /// The linker the driver would have started.
    pub fn program(&self) -> &Path {
        &self.program
    }

    pub fn argv(&self, objects: &[String]) -> Vec<String> {
        let mut argv = self.before.clone();
        argv.extend(objects.iter().cloned());
        argv.extend(self.after.iter().cloned());
        argv
    }

    /// One linker command line from a `-###` run's stderr, cut around
    /// `objects`.
    ///
    /// `None` unless the driver printed exactly one command, every argument
    /// quoted the way clang quotes them, and the objects appear once, together.
    /// gcc prints its `collect2` unquoted and so is never replayed: `collect2`
    /// reads the environment gcc sets up for it.
    fn from_dry_run(stderr: &str, objects: &[String]) -> Option<Replay> {
        if stderr.lines().any(|line| line.contains("error:")) {
            return None;
        }
        let mut commands = stderr.lines().filter(|line| line.starts_with(" \""));
        let (Some(line), None) = (commands.next(), commands.next()) else {
            return None;
        };
        let mut argv = unquote(line)?.into_iter();
        let program = PathBuf::from(argv.next()?);
        let argv: Vec<String> = argv.collect();
        // At least one wide, so no objects at all match no window and are
        // refused like objects the driver split.
        let mut at = argv
            .windows(objects.len().max(1))
            .enumerate()
            .filter(|(_, w)| *w == objects);
        let (Some((start, _)), None) = (at.next(), at.next()) else {
            return None;
        };
        let (before, rest) = argv.split_at_checked(start)?;
        Some(Replay {
            program,
            before: searched_once(before),
            after: searched_once(rest.get(objects.len()..)?),
        })
    }

    fn to_text(&self) -> String {
        let mut fields = vec![self.program.to_string_lossy().into_owned()];
        fields.extend(self.before.iter().cloned());
        fields.push(OBJECTS.to_string());
        fields.extend(self.after.iter().cloned());
        fields.join("\0")
    }

    fn from_text(text: &str) -> Option<Replay> {
        let mut fields = text.split('\0').map(String::from);
        let program = PathBuf::from(fields.next().filter(|p| !p.is_empty())?);
        let fields: Vec<String> = fields.collect();
        let at = fields.iter().position(|f| f == OBJECTS)?;
        let (before, rest) = fields.split_at_checked(at)?;
        Some(Replay {
            program,
            before: before.to_vec(),
            after: rest.get(1..)?.to_vec(),
        })
    }

    /// This command less each absolute library directory that holds none of
    /// the libraries it names, on an ELF link.
    ///
    /// The linker checks every argument against each of its options, so a
    /// directory costs a link about 100 k instructions whether or not anything
    /// is found there, and nix's wrappers name twenty. A directory with no
    /// file a `-l` would take can't change what's found. A macOS link keeps
    /// them all: `ld64` looks for them under its SDK root, not here.
    fn searching_only_where_it_finds(mut self) -> Replay {
        let files: Vec<String> = self
            .before
            .iter()
            .chain(&self.after)
            .filter_map(|arg| arg.strip_prefix("-l"))
            .flat_map(|lib| match lib.strip_prefix(':') {
                Some(name) => vec![name.to_string()],
                None => vec![format!("lib{lib}.a"), format!("lib{lib}.so")],
            })
            .collect();
        let finds = |arg: &String| match arg.strip_prefix("-L") {
            Some(dir) if dir.starts_with('/') => {
                files.iter().any(|f| Path::new(dir).join(f).exists())
            }
            _ => true,
        };
        self.before.retain(finds);
        self.after.retain(finds);
        self
    }

    /// Whether this command can run without the driver around it.
    ///
    /// The linker has to be an absolute path to a binary. A script, like nix's
    /// `ld` wrapper, reads variables the `cc` wrapper exports for it, so it
    /// keeps going through the driver. So does any line that names the link
    /// directory, which would not be valid in the next one.
    fn stands_alone(&self, dir: &Path) -> bool {
        use std::io::Read as _;
        let mut magic = [0u8; 2];
        let binary = self.program.is_absolute()
            && std::fs::File::open(&self.program)
                .and_then(|mut f| f.read_exact(&mut magic))
                .is_ok()
            && &magic != b"#!";
        let dirs: Vec<String> = [Some(dir.to_path_buf()), dir.canonicalize().ok()]
            .into_iter()
            .flatten()
            .map(|d| d.to_string_lossy().into_owned())
            .filter(|d| !d.is_empty())
            .collect();
        binary
            && !self
                .before
                .iter()
                .chain(&self.after)
                .any(|a| dirs.iter().any(|d| a.contains(d)))
    }
}

/// `args` with each absolute library directory after its first `-L/<dir>`
/// dropped.
///
/// A linker searches the directories in order and takes the first match, so a
/// directory named again can't change what's found. nix's wrappers name each
/// of theirs three times or more, and the linker checks every one for every
/// library: 59 M of a 784 M-instruction `ld64.lld` link, and 13 M of a 275 M
/// mold one. Every directory they name is absolute, so a relative one and the
/// two-argument `-L <dir>` are left alone.
fn searched_once(args: &[String]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    args.iter()
        .filter(|arg| !arg.starts_with("-L/") || seen.insert(arg.as_str()))
        .cloned()
        .collect()
}

/// The arguments of one `-###` line: each in double quotes, with `"`, `\` and
/// `$` escaped by a backslash.
fn unquote(line: &str) -> Option<Vec<String>> {
    let mut args = Vec::new();
    let mut chars = line.chars();
    loop {
        match chars.next() {
            None => return Some(args),
            Some(' ') => {}
            Some('"') => {
                let mut arg = String::new();
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => arg.push(chars.next()?),
                        c => arg.push(c),
                    }
                }
                args.push(arg);
            }
            Some(_) => return None,
        }
    }
}

/// Whether an environment variable can change the command the driver prints.
///
/// The nix `cc` wrapper turns `NIX_*` into flags, `SDKROOT` and friends pick
/// the SDK, and `PATH` picks the linker. `NIX_BUILD_TOP` is left out: it names
/// each `nix develop` shell's own temporary directory and adds no flag.
fn shapes_the_link(name: &str) -> bool {
    (name.starts_with("NIX_") && name != "NIX_BUILD_TOP")
        || name.starts_with("SDKROOT")
        || name.starts_with("DEVELOPER_DIR")
        || name.contains("DEPLOYMENT_TARGET")
        || matches!(
            name,
            "PATH" | "LIBRARY_PATH" | "COMPILER_PATH" | "GCC_EXEC_PREFIX" | "CCC_OVERRIDE_OPTIONS"
        )
}

/// Every variable [`shapes_the_link`] names, with its value, sorted. Read once
/// per process, since nothing in `buri` changes its own environment.
fn shaping_environment() -> &'static str {
    static TEXT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TEXT.get_or_init(|| {
        let mut env: Vec<(String, String)> = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v)))
            .filter(|(k, _)| shapes_the_link(k))
            .map(|(k, v)| (k, v.to_string_lossy().into_owned()))
            .collect();
        env.sort();
        env.iter().map(|(k, v)| format!("{k}={v}\0")).collect()
    })
}

/// The replays this process has captured or read, `None` where the driver's
/// line cannot be replayed.
static REPLAYS: std::sync::Mutex<Vec<(String, Option<Replay>)>> = std::sync::Mutex::new(Vec::new());

impl CDriver {
    /// The key a [`Replay`] is stored under: everything that can change what
    /// the driver prints.
    fn replay_key(&self) -> ActionKey {
        let mut text = format!(
            "link replay v4\0{}\0{}\0{}\0{}\0{}\0",
            crate::build::cache::running_exe_identity().unwrap_or_default(),
            self.driver.display(),
            self.version(),
            self.link_identity(),
            self.lld_dir
                .as_deref()
                .map(Path::display)
                .map(|d| d.to_string())
                .unwrap_or_default(),
        );
        text.push_str(shaping_environment());
        ActionKey::of(text.as_bytes())
    }

    /// The linker command for this link, captured from the driver the first
    /// time this toolchain links and read back every time after.
    ///
    /// Held under one lock, so that parallel first links wait for one capture
    /// rather than each running their own. `keep` is whether the command is
    /// kept between processes ([`replay_record`]).
    pub fn replay(
        &self,
        args: &[std::ffi::OsString],
        objects: &[String],
        keep: bool,
    ) -> Option<Replay> {
        let key = self.replay_key();
        let mut table = REPLAYS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((_, known)) = table.iter().find(|(k, _)| k == key.as_str()) {
            return known.clone();
        }
        let record = replay_record(&key).filter(|_| keep);
        let stored = record
            .as_ref()
            .and_then(|r| std::fs::read_to_string(r).ok());
        let found = match stored {
            Some(text) => Replay::from_text(&text),
            None => {
                let captured = self.capture(args, objects);
                if let Some(record) = &record {
                    remember(
                        record,
                        captured.as_ref().map(Replay::to_text).unwrap_or_default(),
                    );
                }
                captured
            }
        };
        // Trimmed on each process's first use, whether the command was just
        // captured or read back, so the kept record is the driver's whole
        // command and every process that links for Linux trims the same way.
        let found = found.map(|replay| match self.target.platform {
            Platform::Linux => replay.searching_only_where_it_finds(),
            _ => replay,
        });
        table.push((key.as_str().to_string(), found.clone()));
        found
    }

    /// Asks the driver what it would run for this link.
    fn capture(&self, args: &[std::ffi::OsString], objects: &[String]) -> Option<Replay> {
        let mut command = Command::new(&self.driver);
        self.pin(&mut command);
        let out = spawn::output(command.arg("-###").args(args)).ok()?;
        if !out.status.success() {
            return None;
        }
        Replay::from_dry_run(&String::from_utf8_lossy(&out.stderr), objects)
            .filter(|replay| replay.stands_alone(&self.dir))
    }

    /// Stops replaying this link's command, in this process and, where `keep`
    /// says it was kept, between processes.
    pub fn forget_replay(&self, keep: bool) {
        let key = self.replay_key();
        let mut table = REPLAYS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        table.retain(|(k, _)| k != key.as_str());
        table.push((key.as_str().to_string(), None));
        drop(table);
        if let Some(record) = replay_record(&key).filter(|_| keep) {
            remember(&record, "");
        }
    }
}

/// Where the replay for `key` is kept between processes:
/// `~/.buri/link-replay/<key>`, beside the linker's identity.
///
/// Per toolchain rather than per repository, because the key already holds
/// everything that can change what the driver prints, and the repository is
/// not part of it. In the repository's cache, every fresh repository and
/// every `buri clean` started the driver again just to print the same line.
///
/// A link with the cache off keeps nothing between processes, as before, so
/// [`CDriver::link`] asks for this only when it has a cache.
fn replay_record(key: &ActionKey) -> Option<PathBuf> {
    Some(
        runtime_cross::buri_home()
            .ok()?
            .join("link-replay")
            .join(key.as_str()),
    )
}

/// A linked artifact on disk, owned by this process until something takes it.
///
/// Returned by [`run`] so that the caller can hand the bytes to the cache **by
/// moving the file** rather than by writing them a second time. A debug test
/// binary for a real repository is about a hundred megabytes, and it used to
/// reach disk three times per link: once from the driver, once at the output
/// path, and once more as a cache entry copied out of a full read of the
/// output. The third write and the read that fed it are both this type: a
/// `rename` inside `.buri/` costs one directory entry.
///
/// The `Drop` is what makes that safe to hand out. A caller with no use for
/// the file — `--check-reproducible`, which compares two links and keeps
/// neither — drops it and the file goes, so "the cache took it" and "nobody
/// wanted it" are the same code path from the link's point of view. Once
/// [`crate::build::cache::Cache::put_file`] has moved it the removal fails and
/// is ignored, which is the whole of the interaction between the two.
pub struct Staged {
    path: PathBuf,
}

impl Staged {
    /// The file, for the one caller that moves it into the cache.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// A megabyte, which is the unit every part of [`place_from`] works in — the
/// comparison that decides whether to write, and the write.
///
/// Big enough that a hundred-megabyte artifact is a hundred reads rather than
/// a hundred thousand, and small enough that comparing two of them is a buffer
/// and not a copy of the artifact. What it replaces is a `Vec<u8>` per file:
/// the old path held the whole artifact in memory twice — once out of the
/// cache and once out of the file it was being compared with — for the length
/// of the comparison.
const CHUNK: u64 = 1 << 20;

/// Whether two open files hold the same bytes, read a chunk at a time.
///
/// Both files are read from wherever they are positioned, and the caller is
/// what has positioned them. A difference ends the loop at the chunk it is in,
/// so the common failure — an artifact whose first section moved — is not a
/// full read of either file.
fn same_contents(a: &mut std::fs::File, b: &mut std::fs::File) -> std::io::Result<bool> {
    use std::io::Read;
    let mut left = Vec::new();
    let mut right = Vec::new();
    loop {
        left.clear();
        right.clear();
        a.by_ref().take(CHUNK).read_to_end(&mut left)?;
        b.by_ref().take(CHUNK).read_to_end(&mut right)?;
        if left != right {
            return Ok(false);
        }
        if left.is_empty() {
            return Ok(true);
        }
    }
}

/// Whether `dest` already holds `src`'s bytes, so [`place_from`] would leave it alone.
pub fn holds_same(src: &Path, dest: &Path) -> bool {
    let (Ok(mut source), Ok(mut existing)) = (std::fs::File::open(src), std::fs::File::open(dest))
    else {
        return false;
    };
    // The lengths first, so a binary that moved isn't read.
    let len = |f: &std::fs::File| f.metadata().map(|m| m.len()).ok();
    len(&source) == len(&existing) && same_contents(&mut source, &mut existing).unwrap_or(false)
}

/// Puts `src`'s bytes at `dest` as an executable. Answers how many bytes it is.
///
/// **New bytes go in a new file, renamed over `dest`.** Never truncate and
/// rewrite an executable in place. macOS caches the code signature on the file's
/// inode, and an in-place rewrite can leave that cache stale. When it does,
/// the kernel kills every later run of that inode with `SIGKILL` before it
/// starts, and logs `load_code_signature: embedded signature doesn't match
/// attached signature`. A crash between rewrites makes this near certain (two
/// small C programs and one file: 54 of 60 runs killed). Heavy load does it
/// rarely without one: `ui/sweep_states_nested` lost all six blocks of a step
/// to it.
///
/// A new inode costs one first execution, about 0.2 s, or 1.2 s for a 108 MB
/// test runner. A file whose bytes already match is left alone, so only a
/// rebuild that changed the binary pays it.
///
/// The output and the cache entry are always separate inodes: a hard link would
/// let anything that writes the artifact change the cache. The new file is a
/// copy, which on APFS is a clone: a separate inode that shares the source's
/// blocks until one of them is written, so placing a two-gigabyte test binary
/// writes almost nothing.
pub fn place_from(src: &Path, dest: &Path) -> std::io::Result<u64> {
    let mut source = std::fs::File::open(src)?;
    let len = source.metadata()?.len();
    let settled = match std::fs::File::open(dest) {
        Ok(mut existing) => {
            existing.metadata().is_ok_and(|m| m.len() == len)
                // A failed comparison spends a write rather than trusting a
                // read that did not finish.
                && same_contents(&mut source, &mut existing).unwrap_or(false)
        }
        Err(_) => false,
    };
    if settled {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dest)
                .map(|m| m.permissions().mode() & 0o777)
                .unwrap_or(0);
            if mode != 0o755 {
                std::fs::set_permissions(dest, std::fs::Permissions::from_mode(0o755))?;
            }
        }
        return Ok(len);
    }
    drop(source);
    let fresh = beside(dest);
    let placed = copy_fresh(src, &fresh).and_then(|()| std::fs::rename(&fresh, dest));
    if placed.is_err() {
        let _ = std::fs::remove_file(&fresh);
    } else {
        crate::build::counted::placed(dest);
    }
    placed.map(|()| len)
}

/// A name next to `dest` that no other placement, in this process or another,
/// is using.
fn beside(dest: &Path) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    dest.with_file_name(format!(".{name}.{}.{n}.partial", std::process::id()))
}

/// Copies `src` into a new executable file at `path`.
///
/// `std::fs::copy`, which on macOS clones the file where the filesystem can
/// (`fclonefileat`) and on Linux asks the kernel to copy it
/// (`copy_file_range`, a reflink where the filesystem has them). Either way
/// the bytes do not pass through this process.
///
/// Inside [`spawn::writing_executable`], so no child forked meanwhile holds it
/// open and makes running it fail with `ETXTBSY`.
fn copy_fresh(src: &Path, path: &Path) -> std::io::Result<()> {
    spawn::writing_executable(|| std::fs::copy(src, path))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// The command as a person would type it, for a failure to quote back.
fn command_line(command: &Command) -> String {
    let mut out = command.get_program().to_string_lossy().into_owned();
    for arg in command.get_args() {
        out.push(' ');
        out.push_str(&arg.to_string_lossy());
    }
    out
}

/// The whole link step: the manifest, then the linker.
///
/// Separate from [`CDriver::link`] because the manifest is the build system's
/// record and not the linker's input: `--explain`'s per-unit lines come from
/// these rows rather than from anything a linker returns.
///
/// The link runs in a directory of its own ([`CDriver::private`]), which then
/// takes the shared directory's place ([`publish`]). So `linker.dir()` is
/// still where the last link's manifest and objects are, and no two links ever
/// write into one directory.
pub fn run(
    units: &[Emitted],
    rows: &[Row],
    linker: &CDriver,
    out: &Path,
    opts: &LinkOptions,
) -> Result<Staged, Diagnostics> {
    let work = linker.private();
    // A directory a killed process of the same id left behind.
    let _ = std::fs::remove_dir_all(work.dir());
    // The last link's directory, taken whole: its objects this link still
    // names stay, and everything else in it goes. Hard-linking every object
    // into a fresh directory cost about half a millisecond each on APFS.
    if std::fs::rename(linker.dir(), work.dir()).is_ok() {
        keep_only_objects(work.dir(), units);
    } else {
        let _ = std::fs::create_dir_all(work.dir());
    }
    let _ = std::fs::write(work.dir().join("manifest"), manifest_text(rows));
    let linked = work.link(units, out, opts);
    publish(work.dir(), linker.dir());
    if let Err(mut diagnostics) = linked {
        // What a failure names is the directory a reader can still `cd` into.
        let (from, to) = (
            work.dir().display().to_string(),
            linker.dir().display().to_string(),
        );
        for d in &mut diagnostics.items {
            d.message = d.message.replace(&from, &to);
            for note in &mut d.notes {
                *note = note.replace(&from, &to);
            }
        }
        return Err(diagnostics);
    }
    // The bytes are at `out` and they are also still beside the link
    // directory, where the caller can move them from rather than write them
    // again. A caller that does not is a caller that drops this, and dropping
    // it is what removes the file — see [`Staged`].
    Ok(Staged {
        path: work.claimed(),
    })
}

/// Empties a link directory taken over from the last link of its output, but
/// for the objects this link names.
fn keep_only_objects(dir: &Path, units: &[Emitted]) {
    let names: std::collections::HashSet<&std::ffi::OsStr> = units
        .iter()
        .map(|u| std::ffi::OsStr::new(u.name.as_str()))
        .collect();
    // A directory that can't be read leaves nothing to empty.
    for entry in std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
    {
        let is_file = entry.file_type().is_ok_and(|t| t.is_file());
        if is_file && names.contains(entry.file_name().as_os_str()) {
            continue;
        }
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = std::fs::remove_dir_all(&path);
        } else {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Puts a finished link's directory where the shared one is, or drops it.
///
/// Whatever was there is removed first; nothing works in a shared directory,
/// so nothing is reading it. Of two links publishing at once one rename wins
/// and the other finds the place taken, and that one's directory goes: either
/// is a true record of a link of this key.
fn publish(work: &Path, shared: &Path) {
    let _ = std::fs::remove_dir_all(shared);
    let _ = std::fs::rename(work, shared);
    // Gone already when the rename won. Unconditional, so which of two
    // links wins is not a branch the coverage gate sees flip.
    let _ = std::fs::remove_dir_all(work);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::buildfile::Arch;

    fn rows() -> Vec<Row> {
        vec![
            Row {
                unit: "core_list".into(),
                key: "3f9a1c2b8d4e".into(),
                cached: true,
            },
            Row {
                unit: "main".into(),
                key: "8b2e01f4c7a9".into(),
                cached: false,
            },
        ]
    }

    /// The manifest is the answer to "which objects changed": one row per unit,
    /// names aligned. `tests/native/link.rs` reads one back.
    #[test]
    fn a_manifest_lines_up_its_rows() {
        let text = manifest_text(&rows());
        assert_eq!(
            text,
            "core_list 3f9a1c2b8d4e cached\nmain      8b2e01f4c7a9 run\n"
        );
    }

    /// Where a placement test works, named for the test so that two of them
    /// in one process are two directories.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("buri-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a temporary directory");
        dir
    }

    /// New bytes replace the output with a new file and never touch the old
    /// one, which keeps macOS's per-inode signature cache from going stale
    /// (see [`place_from`]). Matching bytes leave the output alone.
    #[cfg(unix)]
    #[test]
    fn a_placed_artifact_never_rewrites_the_file_it_replaces() {
        use std::io::Read;
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let dir = scratch("place-identity");
        let id = |p: &Path| {
            let m = std::fs::metadata(p).expect("the file exists");
            (m.dev(), m.ino())
        };
        // Longer than one `CHUNK`, so the write loops and ends on a partial
        // chunk — the two places an off-by-one would live.
        let a = vec![b'a'; CHUNK as usize + 7];
        let b = vec![b'b'; CHUNK as usize + 7];
        let first = dir.join("first");
        let second = dir.join("second");
        std::fs::write(&first, &a).expect("writing a source");
        std::fs::write(&second, &b).expect("writing another source");

        let out = dir.join("artifact");
        assert_eq!(
            place_from(&first, &out).expect("the first placement"),
            a.len() as u64
        );
        assert_eq!(std::fs::read(&out).expect("the output"), a);
        assert_eq!(
            std::fs::metadata(&out)
                .expect("the output")
                .permissions()
                .mode()
                & 0o777,
            0o755,
            "a placed artifact is not executable"
        );

        // Held open the way a running program holds its executable.
        let mut held = std::fs::File::open(&out).expect("opening the output");
        let before = id(&out);
        assert_eq!(
            place_from(&second, &out).expect("a second placement"),
            b.len() as u64
        );
        assert_ne!(id(&out), before, "new bytes were written into the old file");
        assert_eq!(std::fs::read(&out).expect("the output"), b);
        assert_ne!(
            id(&out),
            id(&second),
            "the output is a hard link to its source"
        );
        let mut old = Vec::new();
        held.read_to_end(&mut old).expect("reading the old file");
        assert_eq!(old, a, "the old file changed under its reader");

        let settled = id(&out);
        assert_eq!(
            place_from(&second, &out).expect("a settled placement"),
            b.len() as u64
        );
        assert_eq!(id(&out), settled, "matching bytes replaced the file");

        let short = dir.join("short");
        std::fs::write(&short, b"cc").expect("writing a short source");
        assert_eq!(place_from(&short, &out).expect("a shorter placement"), 2);
        assert_eq!(std::fs::read(&out).expect("the output"), b"cc");

        let mut left: Vec<String> = std::fs::read_dir(&dir)
            .expect("listing the directory")
            .map(|e| {
                e.expect("an entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        left.sort();
        assert_eq!(
            left,
            ["artifact", "first", "second", "short"],
            "a placement left a file behind"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A [`Staged`] nobody takes removes its file, and one the cache has
    /// already moved is not an error.
    ///
    /// The two are one claim: `--check-reproducible` links twice and keeps
    /// neither artifact, and a hundred megabytes left in `.buri/link/` per
    /// discarded link is the cost of getting this wrong in one direction while
    /// a failed `remove_file` after `Cache::put_file` is the cost of getting it
    /// wrong in the other.
    #[test]
    fn a_staged_artifact_nobody_takes_is_removed() {
        let dir = scratch("place-staged");
        let path = dir.join("artifact.1234");
        std::fs::write(&path, b"an artifact").expect("writing a staged artifact");
        drop(Staged { path: path.clone() });
        assert!(!path.exists(), "a dropped Staged left its file behind");
        // Dropping one whose file is already gone — the cache took it — is the
        // same code path and is silent.
        drop(Staged { path: path.clone() });
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A unit name is a filename. Anything else would write outside the link
    /// directory, and the name comes from a backend rather than from a
    /// constant.
    #[test]
    fn a_unit_name_that_is_a_path_stays_in_the_link_directory() {
        let cc = select(
            Target {
                platform: host_platform().unwrap_or(Platform::Linux),
                arch: None,
            },
            Profile::Release,
        )
        .map(|cc| cc.in_dir(PathBuf::from("/tmp/buri-link-test")))
        .unwrap_or_else(|refusal| panic!("{}", refusal.text()));
        let dir = Path::new("/tmp/buri-link-test");
        assert_eq!(cc.object_path("main.o"), dir.join("main.o"));
        assert_eq!(cc.object_path("../escape.o"), dir.join(".._escape.o"));
        assert_eq!(cc.object_path("a/b.o"), dir.join("a_b.o"));
    }

    /// Two selections in one process ask the linker its version once, and get
    /// the same term.
    ///
    /// Two claims, and both matter. **The same string**, because it is a field
    /// of every `link` key and a run whose second suite keyed on a different
    /// term would store its executable somewhere the first could not find it.
    /// **The same probe**, because that is the whole saving: `buri test //...`
    /// selects a linker per suite, and two `--version` spawns per suite were the
    /// largest single item in a five-suite run.
    #[test]
    fn a_linker_is_asked_its_version_once_per_process() {
        let host = host_platform().expect("a linkable host platform");
        let target = Target {
            platform: host,
            arch: None,
        };
        let pick = || {
            select(target, Profile::Debug).unwrap_or_else(|refusal| panic!("{}", refusal.text()))
        };
        let (first, second) = (pick(), pick());
        assert!(std::sync::Arc::ptr_eq(&first.version, &second.version));
        let term = first.version();
        assert_eq!(term, second.version());
        assert!(
            term.starts_with(first.name()),
            "the flavour is part of the term: {term}"
        );
        // A term that is only the flavour is a term that does not tell two
        // linkers apart, which is the thing it exists to do.
        assert!(
            term.len() > first.name().len() + 1,
            "no banner hash in {term}"
        );
    }

    /// The libc a link answers with, and the flags that answer it.
    ///
    /// Three claims, and each of them is a bug this repository has already had
    /// or is one flag away from having.
    ///
    /// **macOS asks no libc question.** `Libc::Absent` is a fourth variant
    /// precisely so that "not applicable" is not reported as glibc, and a macOS
    /// link that grew a `-static-pie` or a `--sysroot` would fail on every
    /// developer machine in the repository.
    ///
    /// **`-lpthread` never appears beside a musl sysroot.** musl ships no
    /// `libpthread.a` stub, so it is not a harmless extra: it is
    /// `cannot find -lpthread` before a symbol is resolved.
    ///
    /// **`-static-pie` appears exactly on the musl paths.** It is the whole of
    /// what makes the artifact run on a Linux that is not this one.
    #[test]
    fn the_libc_flags_are_the_libc_the_link_chose() {
        let host = host_platform().expect("a linkable host platform");
        let cc = select(
            Target {
                platform: host,
                arch: host_arch(),
            },
            Profile::Release,
        )
        .unwrap_or_else(|refusal| panic!("{}", refusal.text()));
        let flags = cc.platform_flags();
        let has = |flag: &str| flags.iter().any(|f| f == flag);
        if host == Platform::Macos {
            assert_eq!(
                cc.libc(),
                LibcMode::NotLinux,
                "macOS has no Linux libc question"
            );
            assert!(
                has("-Wl,-dead_strip"),
                "the macOS link lost -dead_strip: {flags:?}"
            );
            assert!(
                !has("-static-pie"),
                "a Mach-O link asked for -static-pie: {flags:?}"
            );
            assert!(
                !has("-lunwind"),
                "a Mach-O link named musl's unwinder: {flags:?}"
            );
            return;
        }
        assert!(
            has("-Wl,--gc-sections"),
            "the Linux link lost --gc-sections: {flags:?}"
        );
        if cc.libc().is_musl() {
            assert!(
                has("-static-pie"),
                "a musl link is not static-pie: {flags:?}"
            );
            for absent in ["-lpthread", "-ldl", "-lm"] {
                assert!(
                    !has(absent),
                    "{absent} is on a musl command line: {flags:?}"
                );
            }
        }
        if cc.libc() == LibcMode::MuslBaked {
            assert!(
                has("musl/lib"),
                "-B/-L do not point at the staged sysroot: {flags:?}"
            );
            assert!(
                has("-unwindlib=none"),
                "glibc's unwinder was left on the line: {flags:?}"
            );
            assert!(
                has("-lunwind"),
                "the baked unwinder is not named: {flags:?}"
            );
            assert!(
                flags
                    .iter()
                    .any(|f| f.starts_with("--target=") && f.ends_with("-linux-musl")),
                "the driver is not pointed at a musl triple: {flags:?}"
            );
        }
        if cc.libc() == LibcMode::Glibc {
            // `BURI_MUSL=off`, the one path that keeps them. `-lm` is
            // load-bearing there: `tokio`'s worker calls `power`.
            for present in ["-lpthread", "-ldl", "-lm"] {
                assert!(has(present), "{present} left the glibc path: {flags:?}");
            }
        }
    }

    /// `BURI_MUSL` has three values, and a fourth is a refusal rather than a
    /// silent unset.
    ///
    /// **Asked of [`forced_libc`] and not of the environment.** A `set_var`
    /// here would be a data race against every other test in this binary —
    /// they share one process, they run in parallel, and several of them
    /// select a linker — and the parse is the whole of what this claim is
    /// about. What the force then *does* is the test above's subject, and it
    /// reads the variable the way a build does.
    ///
    /// The refusal has to name the offending value, because a typo is only
    /// obvious once it is quoted back, and the three that would have worked,
    /// because a reader who misspelled one does not know which three they were
    /// choosing between.
    #[test]
    fn an_unknown_buri_musl_is_refused_rather_than_ignored() {
        assert_eq!(forced_libc("").unwrap(), Forced::Unset);
        assert_eq!(forced_libc("baked").unwrap(), Forced::Baked);
        assert_eq!(forced_libc("system").unwrap(), Forced::System);
        assert_eq!(forced_libc("off").unwrap(), Forced::Off);
        // The near-misses, which are the values this exists for: a transposed
        // `baked`, a plausible synonym, and the case-shifted spelling of a
        // value that is otherwise right.
        for typo in ["bakde", "musl", "none", "OFF", "off "] {
            let refused = forced_libc(typo).expect_err("a value that is not one of the three");
            let text = refused.text();
            assert!(
                text.contains(typo),
                "the refusal does not quote `{typo}`:\n{text}"
            );
            for valid in ["baked", "system", "off"] {
                assert!(
                    text.contains(valid),
                    "the refusal does not name `{valid}`:\n{text}"
                );
            }
        }
    }

    /// The staged sysroot is the bytes this binary carries, under the names
    /// musl's own crt objects have — which is what `-B musl/lib` looks for.
    /// Only a Linux toolchain carries one.
    #[cfg_attr(not(target_os = "linux"), ignore = "not run here: needs a Linux host")]
    #[test]
    fn the_sysroot_is_staged_under_musls_own_names() {
        if !musl::BAKED {
            panic!("this toolchain carries no musl sysroot: `rustup target add` the musl target");
        }
        let dir = std::env::temp_dir().join(format!("buri-sysroot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        stage_sysroot(&dir, None).expect("staging the sysroot");
        for (name, bytes) in musl::FILES {
            let path = dir.join("musl").join("lib").join(name);
            let on_disk = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(
                on_disk.len(),
                bytes.len(),
                "{name} was staged at the wrong length"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    /// The driver's one linker line is cut around the objects, and anything
    /// that is not exactly one clang-quoted line is refused.
    #[test]
    fn a_dry_run_is_cut_around_the_objects() {
        let objects = strings(&["a.o", "b.o"]);
        let stderr = "clang version 21.1.7\nTarget: arm64-apple-darwin\n \
             \"/bin/ld64.lld\" \"-o\" \"artifact\" \"a.o\" \"b.o\" \"lib\\\"q\\\\.a\" \"-lSystem\"\n";
        let replay = Replay::from_dry_run(stderr, &objects).expect("one linker line");
        assert_eq!(replay.program, PathBuf::from("/bin/ld64.lld"));
        assert_eq!(replay.before, strings(&["-o", "artifact"]));
        assert_eq!(replay.after, strings(&["lib\"q\\.a", "-lSystem"]));
        assert_eq!(Replay::from_text(&replay.to_text()), Some(replay.clone()));
        assert_eq!(
            replay.argv(&strings(&["c.o"])),
            strings(&["-o", "artifact", "c.o", "lib\"q\\.a", "-lSystem"])
        );

        let refused = [
            // gcc's `collect2`, unquoted.
            " /usr/libexec/gcc/collect2 \"-o\" \"artifact\" \"a.o\" \"b.o\"\n",
            // Two jobs.
            " \"/bin/ld\" \"a.o\" \"b.o\"\n \"/bin/dsymutil\" \"artifact\"\n",
            // The objects split apart, or named twice.
            " \"/bin/ld\" \"a.o\" \"-x\" \"b.o\"\n",
            " \"/bin/ld\" \"a.o\" \"b.o\" \"a.o\" \"b.o\"\n",
            // A driver that complained.
            "clang: error: no such file or directory: 'a.o'\n \"/bin/ld\" \"a.o\" \"b.o\"\n",
        ];
        for stderr in refused {
            assert_eq!(Replay::from_dry_run(stderr, &objects), None, "{stderr}");
        }
        assert_eq!(
            Replay::from_dry_run(stderr, &[]),
            None,
            "a link of no objects"
        );
        assert_eq!(
            Replay::from_text(""),
            None,
            "an empty entry means no replay"
        );
    }

    /// A library directory named again is dropped from the replay, in both
    /// halves, and the two-argument `-L <dir>` is kept as it is.
    #[test]
    fn a_replay_searches_each_library_directory_once() {
        let objects = strings(&["a.o"]);
        let stderr = " \"/bin/ld\" \"-L/x\" \"-L/y\" \"-L/x\" \"-L\" \"/x\" \"-L\" \"/x\" \
             \"a.o\" \"-L/y\" \"-L/z\" \"-lc\" \"-L/z\"\n";
        let replay = Replay::from_dry_run(stderr, &objects).expect("one linker line");
        assert_eq!(
            replay.before,
            strings(&["-L/x", "-L/y", "-L", "/x", "-L", "/x"])
        );
        assert_eq!(replay.after, strings(&["-L/y", "-L/z", "-lc"]));
    }

    /// A replayed link writes the same bytes the driver writes.
    #[test]
    fn a_replayed_link_matches_the_drivers() {
        let Some(host) = host_platform() else { return };
        let target = Target {
            platform: host,
            arch: host_arch(),
        };
        let Ok(cc) = select(target, Profile::Release) else {
            return;
        };
        let root = scratch("replay");
        let (direct, driven) = (root.join("direct"), root.join("driven"));
        for dir in [&direct, &driven] {
            std::fs::create_dir_all(dir).expect("a link directory");
        }
        let source = root.join("main.c");
        std::fs::write(&source, "int main(void) { return 0; }\n").expect("writing main.c");
        let object = root.join("main.o");
        let compiled = Command::new(&cc.driver)
            .args(
                (cc.libc() == LibcMode::MuslBaked)
                    .then(|| crate::compiler::backend::triple_text(target))
                    .flatten()
                    .map(|t| format!("--target={t}")),
            )
            .arg("-c")
            .arg(&source)
            .arg("-o")
            .arg(&object)
            .status()
            .is_ok_and(|s| s.success());
        assert!(compiled, "compiling main.c");
        let unit = Emitted {
            name: String::from("main.o"),
            key: Some(ActionKey::of(b"a replayed link")),
            bytes: std::fs::read(&object).expect("main.o"),
        };

        let cc = cc.in_dir(direct.clone());
        let out = root.join("out-direct");
        // A release link: a dev build may be written without a linker.
        let opts = LinkOptions {
            profile: crate::compiler::backend::Profile::Release,
            target,
        };
        assert!(
            cc.link(std::slice::from_ref(&unit), &out, &opts).is_ok(),
            "the replayed link"
        );
        let names = strings(&["main.o"]);
        let replayed = cc.replay(&cc.driver_args(&names), &names, true);
        if host == Platform::Macos && cc.flavour == Flavour::Lld {
            assert!(replayed.is_some(), "ld64.lld was not called directly");
        }

        let cc = cc.in_dir(driven.clone());
        std::fs::write(driven.join("main.o"), &unit.bytes).expect("staging main.o");
        std::fs::hard_link(
            direct.join(runtime_native::ARCHIVE_NAME),
            driven.join(runtime_native::ARCHIVE_NAME),
        )
        .expect("staging the runtime archive");
        cc.stage_libc().expect("staging the libc");
        let mut command = Command::new(&cc.driver);
        cc.pin(&mut command);
        let linked = command
            .args(cc.driver_args(&names))
            .status()
            .is_ok_and(|s| s.success());
        assert!(linked, "the driver's link");
        assert!(
            std::fs::read(&out).expect("the replayed artifact")
                == std::fs::read(driven.join("artifact")).expect("the driver's artifact"),
            "the replayed link wrote different bytes"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// mold is ELF-only and refuses macOS by name, so it must never be
    /// offered there whatever is on `PATH`.
    #[test]
    fn mold_is_never_chosen_on_macos() {
        if std::env::var_os("BURI_LINKER").is_some() {
            return;
        }
        assert_ne!(choose(Platform::Macos).0, Flavour::Mold);
    }

    /// The cross rule: any host links any Linux target, a macOS host links
    /// macOS and Linux, and no Linux host links a macOS artifact. This is what
    /// keeps a declared macOS output on a Linux host producing a diagnostic,
    /// while a Linux output on a mac now links.
    #[test]
    fn any_host_links_linux_and_only_a_macos_host_links_macos() {
        // Neither JavaScript platform is a native link at all, and `Web` is the
        // one that could be mistaken for a native target by a `!= Js` predicate.
        assert!(!can_link(Target {
            platform: Platform::Js,
            arch: None
        }));
        assert!(!can_link(Target {
            platform: Platform::Web,
            arch: None
        }));

        // Every Linux target links from every host: the runtime archive and the
        // musl sysroot are cross-built and cached, not baked per host.
        assert!(can_link(Target {
            platform: Platform::Linux,
            arch: Some(Arch::X86_64)
        }));
        assert!(can_link(Target {
            platform: Platform::Linux,
            arch: Some(Arch::Arm64)
        }));
        assert!(can_link(Target {
            platform: Platform::Linux,
            arch: None
        }));

        let Some(host) = host_platform() else { return };
        // The host's own platform and architecture always link, from the baked
        // runtime — which is what `is_host_target` names.
        let own = Target {
            platform: host,
            arch: host_arch(),
        };
        assert!(can_link(own));
        assert!(is_host_target(own));
        assert!(can_link(Target {
            platform: host,
            arch: None
        }));

        // A macOS artifact links only on a macOS host, and there only for the
        // host's own architecture — there is no cross-arch macOS runtime, and
        // Apple's libSystem stubs do not ship for a Linux host to link against.
        let macos_x86 = Target {
            platform: Platform::Macos,
            arch: Some(Arch::X86_64),
        };
        assert_eq!(
            can_link(macos_x86),
            host == Platform::Macos && host_arch() == Some(Arch::X86_64)
        );
        // The one direction always refused.
        if host == Platform::Linux {
            for arch in [None, Some(Arch::X86_64), Some(Arch::Arm64)] {
                assert!(!can_link(Target {
                    platform: Platform::Macos,
                    arch
                }));
            }
        }
    }

    /// A cross Linux target is linkable but is *not* a host target: it is served
    /// by the cross runtime, not the baked one. This is the distinction the two
    /// predicates draw, and the reason `select` splits on it.
    #[test]
    fn a_cross_linux_target_is_linkable_but_not_the_host() {
        let Some(host) = host_platform() else { return };
        if host == Platform::Macos {
            let linux = Target {
                platform: Platform::Linux,
                arch: Some(Arch::X86_64),
            };
            assert!(can_link(linux), "a mac links Linux");
            assert!(!is_host_target(linux), "a Linux target is cross on a mac");
        }
    }
}
