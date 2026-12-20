//! What one run spent its build on, counted rather than timed.
//!
//! An edit-and-rerun of `buri test` spends most of its time in the first launch
//! of each newly written runner, then in the link. Neither shows up in an
//! instruction count, so these count the operations themselves. Each is the
//! same on every run of one tree, whatever the load, so a test can pin it
//! exactly. `BURI_PROFILE` prints them.
//!
//! Off, each count is one load of a flag that was read once.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};

use crate::build::cache::{Action, Status};

#[derive(Clone, Copy)]
pub enum Count {
    /// A suite's program compiled: `run build` in `--explain`.
    SuitesBuilt,
    /// A suite's binary or bundle taken from the cache and run again: `cached build`.
    SuitesRestored,
    /// A suite's verdict taken from the cache, nothing run: `cached test`.
    SuitesReused,
    /// A codegen unit emitted, once however many programs report it `run codegen`.
    ObjectsCompiled,
    /// A codegen unit a program took from the cache rather than emitting it:
    /// `cached codegen`, or `run codegen` for one another program emitted.
    ObjectsRestored,
    /// A restored codegen unit this program never lowered, because another
    /// program over the same `Tables` lowered the same unit first.
    UnitsRestoredUnlowered,
    /// A function the native middle end skipped, because another program over
    /// the same `Tables` made the same function first.
    FunctionsReused,
    /// A function whose code a program took from another program over the
    /// same `Tables` that made the same function, rather than lowering it.
    FunctionsRestored,
    /// A function a program made that another program over the same
    /// `Tables` made before it, kept for the programs after.
    FunctionsKept,
    /// A function body lowered to IR, once each time a program lowers it.
    FunctionsLowered,
    /// A function in a codegen unit emitted, so one generic function's
    /// instantiations count once each.
    FunctionsCompiled,
    /// A linker run.
    Links,
    /// A process started to link: the linker, the C driver, or a resident
    /// linker that then answers many links (`build/resident.rs`).
    LinkProcesses,
    /// A suite's objects linked into an image for the test host
    /// (`build/image.rs`).
    ImagesLinked,
    /// What the test host does to an image as it loads it
    /// (`build/image.rs`): an address word it adds an address to, or an
    /// import's stub it fills.
    ImageFixups,
    /// A member of the baked archives handed to the linker, on a link that
    /// hands over only the members the program needs
    /// (`build/members.rs`).
    ArchiveMembers,
    /// A byte of the host toolchain's `libgcc.a` read to work out which of
    /// those members a link needs. Read once per toolchain, then kept under
    /// `~/.buri/libgcc-needs/`.
    ToolchainArchiveBytes,
    /// A member file under `~/.buri/archive-members/` looked for on disk,
    /// because no earlier link had said it was there.
    ArchiveMemberChecks,
    /// A member of the host's `libgcc.a` handed to a Linux link.
    ToolchainArchiveMembers,
    /// A relocation of a section a Linux link written in process kept
    /// (`build/direct_elf.rs`).
    LinkRelocations,
    /// A name, discarded section or GOT slot a Linux link written in
    /// process looked up in a table: a few per symbol, and none for most
    /// relocations.
    LinkLookups,
    /// An `R_*_RELATIVE` entry an in-process ELF link writes after one at a
    /// higher address.
    RelativeDisorder,
    /// A section's name an in-process ELF link read to work out an address:
    /// only for a section it left out, which no kept one reaches but for an
    /// `.eh_frame`.
    LinkSectionNames,
    /// A libSystem symbol a macOS link's cut `libSystem.tbd` named
    /// (`build/libsystem.rs`).
    SystemSymbols,
    /// The first start of an executable this run wrote as a new file, which
    /// macOS checks before it runs.
    NewExecutables,
    /// A process running tests, native or JavaScript.
    TestProcesses,
    /// A byte of a test process's program, arguments and environment, as
    /// `buri` hands them to the launcher (`build/launcher.rs`).
    TestProcessBytes,
    /// A process running a generator's tool, kept or answering once.
    ToolProcesses,
    /// A byte of a tool's answer, as the tool wrote it: one answer for each
    /// request no cache entry answered.
    ToolAnswerBytes,
    /// An anchor of a tool's answer read from a JSON value rather than
    /// straight from the answer's text, which only an answer that is not the
    /// usual shape costs (`generators::read_answer`).
    AnchorsAsValues,
    /// An anchor of a tool's answer read at all, as a value or straight from
    /// the text. One written the usual way is read only once something asks
    /// for it, which a build never does (`generators::Anchors`).
    AnchorsRead,
    /// A byte of a source read to key an action.
    KeyedBytes,
    /// A cache entry opened to read it back: once a round, since the entry
    /// stays open, and never for one this process stored.
    EntriesOpened,
    /// A cache entry stored, in place or renamed into place.
    EntriesStored,
    /// A cache entry stored with a hash of its bytes in its tag: an object,
    /// which is read back checked. Every other entry's tag is its length.
    EntriesHashed,
    /// A cache entry written beside its name, then renamed into place.
    EntriesRenamed,
    /// A cache entry found unused for an hour or more, and marked used again.
    EntriesMarked,
    /// A cache entry a sweep removed, unused for longer than it keeps one.
    EntriesRemoved,
    /// A page whose hash a program's signature holds, hashed by `buri`
    /// rather than by a linker (`build/splice.rs`).
    PagesHashed,
}

/// One past the last `Count`, so the tables below have a slot for each.
const COUNTS_LEN: usize = Count::PagesHashed as usize + 1;

const NAMES: [&str; COUNTS_LEN] = [
    "suites built",
    "suites restored",
    "suites reused",
    "objects compiled",
    "objects restored",
    "units restored before lowering",
    "functions reused from another program",
    "functions restored from another program",
    "functions kept for other programs",
    "function bodies lowered",
    "functions compiled",
    "links",
    "link processes",
    "images linked",
    "image fixups",
    "archive members linked",
    "toolchain archive bytes read",
    "archive member files checked",
    "toolchain archive members linked",
    "relocations linked in process",
    "lookups linking in process",
    "relative relocations out of order",
    "section names read linking in process",
    "system library symbols linked",
    "new executables launched",
    "test processes",
    "bytes handed to test processes",
    "tool processes",
    "bytes answered by tools",
    "anchors read as JSON values",
    "anchors read",
    "bytes keyed",
    "cache entries opened",
    "cache entries stored",
    "cache entries hashed",
    "cache entries renamed into place",
    "cache entries marked used",
    "cache entries removed",
    "pages hashed for signatures",
];

static COUNTS: [AtomicU64; COUNTS_LEN] = [const { AtomicU64::new(0) }; COUNTS_LEN];

/// Executables this run wrote as new files and has not started yet.
static FRESH: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// The first [`HANDED_KEPT`] tests handed to a test process, as
/// `<label> "<test>"`, in the order they were handed out.
static HANDED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// How many of the first tests handed out the profile names.
const HANDED_KEPT: usize = 10;

pub fn add(count: Count) {
    add_n(count, 1);
}

#[expect(
    clippy::indexing_slicing,
    reason = "`COUNTS` is `COUNTS_LEN` long, one slot per `Count`"
)]
pub fn add_n(count: Count, n: u64) {
    if crate::profile::enabled() {
        COUNTS[count as usize].fetch_add(n, Relaxed);
    }
}

/// Counts what an `--explain` line says was done or reused.
pub fn explained(status: Status, action: Action) {
    let count = match (status, action) {
        (Status::Run, Action::Build) => Count::SuitesBuilt,
        (Status::Cached, Action::Build) => Count::SuitesRestored,
        (Status::Cached, Action::Test) => Count::SuitesReused,
        (Status::Cached, Action::Codegen) => Count::ObjectsRestored,
        _ => return,
    };
    add(count);
}

/// Notes that `path` is an executable just written as a new file.
pub fn placed(path: &Path) {
    if crate::profile::enabled() {
        FRESH
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(std::fs::canonicalize(path).ok());
    }
}

/// Notes that the executable [`placed`] noted at `from` now starts as `to`, or,
/// with no `to`, as a file an earlier run already started.
pub fn moved(from: &Path, to: Option<&Path>) {
    if !crate::profile::enabled() {
        return;
    }
    // A path that doesn't resolve is none of the noted ones, which all did.
    let from = std::fs::canonicalize(from).ok();
    let mut fresh = FRESH.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(at) = fresh.iter().position(|p| from.as_ref() == Some(p)) else {
        return;
    };
    fresh.swap_remove(at);
    if let Some(to) = to.and_then(|to| std::fs::canonicalize(to).ok()) {
        fresh.push(to);
    }
}

/// Counts a start of `program` that is the first since [`placed`] noted it.
pub fn started(program: &std::ffi::OsStr) {
    if !crate::profile::enabled() {
        return;
    }
    // Looked up only when some executable is still fresh.
    let program = std::cell::LazyCell::new(|| std::fs::canonicalize(program).ok());
    let mut fresh = FRESH.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(at) = fresh.iter().position(|p| program.as_ref() == Some(p)) {
        fresh.swap_remove(at);
        drop(fresh);
        add(Count::NewExecutables);
    }
}

/// Notes that the test `name` of the suite `label` was handed to a
/// test process, native or JavaScript, which shows the order a run started
/// its tests in.
pub fn handed(label: &str, name: &str) {
    if !crate::profile::enabled() {
        return;
    }
    let mut handed = HANDED.lock().unwrap_or_else(PoisonError::into_inner);
    if handed.len() < HANDED_KEPT {
        handed.push(format!("{label} \"{name}\""));
    }
}

/// One `<name> <count>` line per count, for the profile report, then the first
/// tests handed out, when any were.
pub fn lines() -> String {
    let mut out: String = NAMES
        .iter()
        .zip(&COUNTS)
        .map(|(name, n)| format!("{name} {}\n", n.load(Relaxed)))
        .collect();
    // LLVM counts its own, since a module is built below the unit loop.
    out.push_str(&format!(
        "llvm modules built {}\n",
        crate::compiler::backend::llvm_modules_built()
    ));
    let handed = HANDED.lock().unwrap_or_else(PoisonError::into_inner);
    if !handed.is_empty() {
        out.push_str(&format!("first tests handed out: {}\n", handed.join(", ")));
    }
    out
}
