//! `BURI_PROFILE=1`: where one run's work went, by compiler phase.
//!
//! Each thread keeps the phase it is in. Whenever that changes, the thread
//! reads its own counters and adds what they moved by to the phase it is
//! leaving. Reading per thread is what makes the split right when phases run
//! side by side: `buri test` checks one suite while it links another.
//!
//! The counters are the thread's instructions retired (macOS only), its CPU
//! time, the wall time it spent in the phase, and its allocations when the
//! binary was built with `--features alloc-counter`. A child process the phase
//! waited for adds its own instructions and CPU time (macOS only), since a
//! linker's or a test binary's work is none of this process's threads'. Instructions don't move
//! with the machine's load, which is the point: one run gives a figure that
//! two toolchains can be compared on.
//!
//! Off, a phase change is one load of a flag that was read once.
#![allow(
    clippy::arithmetic_side_effects,
    reason = "counter deltas and sums over one process's lifetime; a wrapped \
              figure is a wrong profile line, never a wrong build"
)]

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Instant;

/// What a thread is doing. `Other` is everything outside a named phase:
/// loading the workspace, hashing for the action cache, reading and writing it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Other,
    Parse,
    Check,
    Monomorphize,
    Middle,
    Emit,
    Link,
    Run,
}

const PHASES: usize = 8;

impl Phase {
    const ALL: [Phase; PHASES] = [
        Phase::Parse,
        Phase::Check,
        Phase::Monomorphize,
        Phase::Middle,
        Phase::Emit,
        Phase::Link,
        Phase::Run,
        Phase::Other,
    ];

    fn name(self) -> &'static str {
        match self {
            Phase::Other => "other",
            Phase::Parse => "lex+parse",
            Phase::Check => "check",
            Phase::Monomorphize => "monomorphize",
            Phase::Middle => "middle",
            Phase::Emit => "emit",
            Phase::Link => "link",
            Phase::Run => "run",
        }
    }
}

/// Whether `BURI_PROFILE` is set to something other than empty or `0`.
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("BURI_PROFILE").is_some_and(|v| !v.is_empty() && v != "0"))
}

/// One thread's counters at one moment.
#[derive(Clone, Copy)]
struct Reading {
    instructions: u64,
    cpu_ns: u64,
    at: Instant,
    allocations: u64,
}

/// Per phase: instructions, CPU nanoseconds, wall nanoseconds, allocations, and
/// the instructions and CPU nanoseconds of the child processes it waited for.
static TOTALS: [[AtomicU64; 6]; PHASES] = [const { [const { AtomicU64::new(0) }; 6] }; PHASES];

/// `phase`'s row of [`TOTALS`].
fn totals(phase: Phase) -> &'static [AtomicU64; 6] {
    let [other, parse, check, monomorphize, middle, emit, link, run] = &TOTALS;
    match phase {
        Phase::Other => other,
        Phase::Parse => parse,
        Phase::Check => check,
        Phase::Monomorphize => monomorphize,
        Phase::Middle => middle,
        Phase::Emit => emit,
        Phase::Link => link,
        Phase::Run => run,
    }
}

thread_local! {
    static CURRENT: Mutex<Option<(Phase, Reading)>> = const { Mutex::new(None) };
    static ALLOCATIONS: AtomicU64 = const { AtomicU64::new(0) };
}

/// This thread's phase and the reading taken when it started.
fn now_in() -> Option<(Phase, Reading)> {
    CURRENT
        .try_with(|c| *c.lock().unwrap_or_else(PoisonError::into_inner))
        .ok()
        .flatten()
}

/// Counts one allocation on this thread, which is the only writer.
fn count_allocation() {
    let _ = ALLOCATIONS.try_with(|n| n.store(n.load(Relaxed).wrapping_add(1), Relaxed));
}

/// Adds what this thread did since its last change to the phase it was in, and
/// puts it in `next`.
fn switch(next: Option<Phase>) {
    let now = read();
    let before = CURRENT
        .try_with(|c| {
            std::mem::replace(
                &mut *c.lock().unwrap_or_else(PoisonError::into_inner),
                next.map(|p| (p, now)),
            )
        })
        .ok()
        .flatten();
    collect::crossed(before.map(|(p, _)| p), next);
    if let Some((phase, then)) = before {
        let moved = [
            now.instructions.saturating_sub(then.instructions),
            now.cpu_ns.saturating_sub(then.cpu_ns),
            u64::try_from(now.at.duration_since(then.at).as_nanos()).unwrap_or(u64::MAX),
            now.allocations.saturating_sub(then.allocations),
        ];
        for (total, by) in totals(phase).iter().zip(moved) {
            total.fetch_add(by, Relaxed);
        }
    }
}

/// Work a pass counts in its own units, at a step that was once `n²`. Unlike
/// instructions, each is the same on every run of one tree, whatever the load,
/// so a growth bound can read it once. The report prints each as `<name> <n>`.
#[derive(Clone, Copy)]
pub enum Work {
    /// Expression nodes the derived functions are, and the nodes of each
    /// operand copied to inline an operation at a field (`derives.rs`).
    DeriveNodesBuilt,
    /// Entries of reference counting's live set written, read in a walk or
    /// copied (`rc.rs`).
    RcLiveEntriesTouched,
    /// Expression nodes forwarding field reads visited (`forward.rs`).
    ForwardNodesVisited,
    /// The locals in every function's table once closure conversion has lifted
    /// the lambdas (`closures.rs`).
    LocalsAfterClosures,
    /// Rows of a pattern matrix specialized by a constructor (`exhaustiveness.rs`).
    ExhaustivenessRowsSpecialized,
    /// Types, and the types inside them, asked whether they carry an effect or
    /// may (`types.rs`).
    EffectTypesWalked,
    /// Bindings a lookup of a local's name compared with it (`inference.rs`).
    LocalsCompared,
    /// Entries of the formatter's comment table looked at past a binary search
    /// (`formatting.rs`).
    CommentEntriesExamined,
    /// JavaScript expression nodes copied (`javascript.rs`).
    JsNodesCopied,
    /// Lists of the values an IR instruction or terminator reads, read
    /// (`ir.rs`, and the stencil backend's copy of them in `jit.rs`).
    OperandListsRead,
    /// Blocks the dominator tree's passes looked at, and steps up the tree
    /// (`ir.rs`).
    DominatorSteps,
    /// Field types worked out in a list of a struct's, a tuple's or a variant's
    /// (`types.rs`).
    FieldTypesWorkedOut,
    /// Keys of the testing filesystem a test process walked, as its blocks' `left`
    /// lines report them (`cli/runtime/testing.rs`).
    TestFsKeysWalked,
    /// Function bodies the checker inferred (`inference.rs`).
    BodiesChecked,
    /// Declarations lint's type census compared with an identifier, to tell a
    /// type's mention of itself from a use (`lint.rs`).
    DeclarationsCompared,
    /// Expression nodes `unused-context` walked for the call sites its fixes
    /// edit (`lint.rs`).
    CallSitesSought,
    /// Bytes of a file walked to turn an offset into a line and a column
    /// (`language_server/convert.rs`).
    PositionBytesWalked,
    /// Findings the language server keyed to drop repeats
    /// (`language_server/mod.rs`).
    FindingsKeyed,
    /// Functions monomorphization walked for the styles their values may hold.
    FunctionsSurveyedForStyles,
    /// Declarations' parts of the style graph added to it, whether walked or
    /// taken from another restyle (`styles.rs`).
    StylePartsDrawn,
    /// Demands the style pass walked to sum up what each leaf reads
    /// (`styles.rs`): each once per run, however many leaves read it.
    StyleDemandsSummed,
    /// Reads the style pass's escape loop followed from what a node reads
    /// (`styles.rs`): each once, however many rounds the loop takes.
    StyleReadsReached,
    /// Reads whose demand the style pass's graph looked up (`styles.rs`):
    /// a leaf's as it goes in, any other only when a walk follows it.
    StyleReadsNumbered,
    /// Reads the style pass's graph placed by what reads them (`styles.rs`):
    /// each once as it goes in, and again only where a redraw took out a
    /// read beside it.
    StyleReadsSorted,
    /// Reads the style pass's escape loop read through for ones from what
    /// it found (`styles.rs`): only those drawn after its first round.
    StyleReadsScanned,
    /// Locals the style pass's escape loop walked from the escaping roots
    /// (`styles.rs`): once each, and again only in a function a round redrew.
    StyleLocalsWalkedForEscapes,
    /// Reads of a part another restyle kept that were numbered again as it
    /// went in with the parts kept before (`styles.rs`): none for the first.
    StyleReadsRenumbered,
    /// Functions a JavaScript artifact declares (`generate.rs`).
    JsFunctionsDeclared,
    /// Functions the JavaScript minifier folds (`javascript.rs`).
    JsFunctionsFolded,
    /// Functions monomorphization instantiated (`monomorphize.rs`).
    FunctionsInstantiated,
    /// Function bodies walked for a cross build's first call into what its
    /// runtime lacks (`backend/mod.rs`): each once per family of operations.
    BodiesWalkedForCrossCalls,
    /// Functions monomorphization named (`monomorphize.rs`): only a program
    /// that will be compiled is.
    FunctionsNamed,
    /// Functions monomorphization's table moved to grow (`monomorphize.rs`).
    FunctionRowsMoved,
    /// Function bodies walked to replace structural calls (`derives.rs`).
    BodiesRewrittenForDerives,
    /// Function bodies walked for the parameters they consume (`rc.rs`).
    BodiesWalkedForConsumingUses,
    /// Function bodies walked for their calls and effects (`rc.rs`).
    BodiesWalkedForCallsAndEffects,
    /// Function bodies walked for the structural calls and primitive types
    /// they hold (`derives.rs`).
    BodiesWalkedForDerives,
    /// Function bodies walked to rewrite their matches into decisions
    /// (`decision.rs`).
    BodiesWalkedForDecisions,
    /// Expression nodes the inliner walked for calls to paste
    /// (`inline.rs`).
    NodesWalkedForInlining,
    /// `impl`s the search for endless instantiations looked through for the
    /// method a call on a type parameter may reach (`endless.rs`).
    ImplsSoughtForEndlessCalls,
    /// Trait method calls the search for endless instantiations followed to
    /// the `impl`s they may run (`endless.rs`).
    TraitCallsFollowedForEndless,
    /// Sources hashed for the cache keys of builds and test runs
    /// (`build/actions.rs`).
    SourcesHashedForKeys,
    /// Rules whose identity and source digests a cache key worked out
    /// (`build/actions.rs`).
    RulesKeyed,
    /// Generated modules whose text was hashed for cache keys
    /// (`build/generators.rs`).
    GeneratedModulesHashed,
    /// Bytes of a source's program text, what its key reads in place of its
    /// bytes (`build/actions.rs`).
    ProgramBytesKeyed,
    /// Function bodies lint walked for an assertion a test reaches (`lint.rs`).
    BodiesWalkedForAssertions,
    /// Functions, and the runtime's operations, read for which of their type
    /// parameters are erasable (`erase.rs`).
    FunctionsReadForErasure,
    /// Runtime keys monomorphization spelled for a function (`monomorphize.rs`).
    RuntimeKeysSpelled,
    /// Bytes of code the stencil backend copied to join a unit's parts
    /// (`stencil/mod.rs`).
    UnitCodeBytesCopied,
    /// Bytes the stencil backend copied to write a unit's object, past
    /// writing each byte where it ends up (`stencil/elf.rs`, `object.rs`).
    ObjectBytesCopied,
    /// Results a fold over the cores held until every one was made
    /// (`parallel.rs`).
    ResultsHeldForAFold,
    /// Names lint looked up for the identifiers a module writes (`lint.rs`).
    NamesLookedUpForLint,
    /// Types whose layout a native program's unit keys rendered
    /// (`build/actions.rs`).
    TypeLayoutsKeyed,
    /// Statements and expressions in a function body, once for each round of
    /// the JavaScript minifier's local cleanup that the body goes through
    /// (`javascript.rs`).
    JsCleanupNodes,
    /// Functions the copy-and-patch emitter searched for loops to keep in
    /// registers, past the ones it could tell have none (`jit.rs`).
    LoopSearches,
    /// Identifiers the JavaScript minifier's dead-code pass read to find what
    /// a program reaches (`javascript.rs`).
    JsDeadCodeNames,
    /// Types reference counting's classifier walked to tell whether a value
    /// of one carries a count (`rc.rs`).
    TypesWalkedForCounts,
    /// Names of codegen units the partition built, once for each module it
    /// first meets (`lower.rs`).
    UnitNamesBuilt,
    /// Source texts hashed in memory, once a file however many caches key on
    /// it (`diagnostics.rs`).
    SourceTextsHashed,
    /// Sources lint read from disk to key its records, because no analysis
    /// had them loaded (`lint_cache.rs`).
    SourcesReadForLint,
    /// Values freed as the command ends, which only `BURI_FREE_AT_EXIT`
    /// frees (`parallel.rs`).
    ValuesFreedAtExit,
    /// Lint indexes written, one for each run that took a record down
    /// (`lint_cache.rs`).
    LintIndexesWritten,
    /// Directories lint listed for one package's files, where the repository
    /// listing it already had could not stand in (`lint.rs`).
    PackageDirectoriesListed,
    /// Functions a call's callee was compared with to tell whether the call
    /// reads a list's element (`lower/lists.rs`).
    CalleesComparedForListReads,
    /// Derived types a walk of their components entered, to tell whether they
    /// satisfy a trait or render structurally (`derived_walk.rs`).
    DerivedTypesWalked,
    /// Descriptors a derived function's shape key spelled out, rather than
    /// naming by the hash of a key already made (`derives.rs`).
    DerivedTypesKeyed,
    /// Files lint lexed again, because their parse kept nothing of what its
    /// token rules read or the parser lost its place in them (`lint.rs`).
    FilesLexedForLint,
    /// Files read to digest for a record of the reads its key doesn't
    /// cover, once a run however many records list them (`build/actions.rs`).
    RecordedReadsDigested,
    /// Rules whose generated code's files were walked, once each until a
    /// generator's outcome is recorded (`build/generators.rs`).
    GeneratedReadsWalked,
    /// Files a load read that were looked for among the files its key's
    /// rules list, one lookup a file (`build/actions.rs`).
    ReadPathsLookedUp,
    /// Files a generating rule's code was worked out from that were looked
    /// for among the files a load's rules list, once each a pass while no
    /// rule's files are read in between (`build/actions.rs`).
    GeneratedReadsLookedUp,
    /// Threads started to help whole-program work, which live as long as the
    /// process (`parallel.rs`).
    HelperThreadsStarted,
    /// JavaScript programs minified and printed (`build/actions.rs`).
    JsProgramsRendered,
    /// JavaScript programs whose minified text an earlier build's cache
    /// held, for the same generated code (`build/actions.rs`).
    JsProgramsReused,
    /// Types lowering worked out the machine shape of, once a function each
    /// (`lower.rs`).
    TypesShapedForLowering,
    /// Function bodies walked for names bound to a function and called
    /// directly (`known_calls.rs`).
    BodiesWalkedForKnownCalls,
    /// Function bodies searched for a map insert to move ahead of the match
    /// that reads the key (`vacate.rs`).
    BodiesSearchedForInserts,
    /// Instructions between an `incref` and its candidate `decref` judged for
    /// whether the pair may cancel (`pairs.rs`).
    InstructionsJudgedForPairs,
    /// Entries of the repository's source listing asked what they are beyond
    /// what the directory listing said: only symbolic links
    /// (`commands/format.rs`).
    ListedEntriesAsked,
    /// Nodes counted for the reads of a local that `split.rs` would take
    /// apart where it is read in pieces.
    NodesTalliedForSplits,
    /// Lint findings made for a rule the repository has turned off, and
    /// dropped on the way out (`commands/lint.rs`).
    FindingsMadeForRulesOff,
    /// Names a lint keeps per module for `unused-import` to ask about
    /// (`commands/lint.rs`).
    NamesKeptForUnusedImports,
    /// Imports `dead-code` resolves, each a question to the disk
    /// (`commands/lint.rs`).
    ImportsResolvedForDeadCode,
    /// Expressions lint's one walk of each body visits, shared by the census
    /// and the rules that read a body a node at a time (`commands/lint.rs`).
    NodesWalkedForLint,
    /// Times a buffer the rc plan reuses from one function to the next had
    /// to grow: the scan's per-node buffers, the locals a `let` binds, and
    /// the locals a body consumes (`rc.rs`).
    RcBuffersGrown,
    /// Times the buffer `split.rs` keeps the paths of reads in, reused from
    /// one function to the next, had to grow.
    SplitPathsGrown,
    /// Bodies of recursive functions walked for the loop variables a
    /// `Continue` hands on owned (`rc.rs`).
    BodiesWalkedForLoopVariables,
    /// Glue cuts the stencil backend compared an offset with, to place the
    /// symbols and relocations of an ELF unit's code once its glue is carved
    /// out (`stencil/mod.rs`).
    GlueCutsSearched,
    /// Nodes the JavaScript emitter remembered as having marked their
    /// locals, so a node reached twice marks once (`js/generate.rs`).
    JsNodesRememberedAsMarked,
    /// Function bodies the JavaScript emitter walked for where their sharing
    /// marks go (`js/generate.rs`).
    JsBodiesWalkedForMarks,
    /// Intrinsics the JavaScript emitter expanded against placeholders, to
    /// see whether a call to one may be pasted (`js/generate.rs`).
    JsIntrinsicExpansionsProbed,
    /// Bytes `todo-comment` searched for its markers (`lint.rs`).
    BytesSearchedForMarkers,
    /// Nodes `oversized-function` read for the tables a module's bodies
    /// hold (`lint.rs`).
    NodesReadForTables,
    /// Directories the repository walk listed, one `read_dir` each, for the
    /// packages it holds and the sources lint reads (`commands/format.rs`).
    RepositoryDirectoriesListed,
    /// Linkers chosen for the build keys of a run's suites
    /// (`build/actions.rs`).
    LinkersSelectedForKeys,
    /// Files read off the disk to key an action (`build/mod.rs`).
    FilesReadForKeys,
    /// Directories the repository walk asked the disk whether a `REPO.buri`
    /// makes them a root of their own (`commands/format.rs`).
    DirectoriesAskedForRoots,
    /// Rows of the tables whose rows name the block they describe, which the
    /// stencil backend keeps from one function to the next, cleared for a
    /// function with more values than any before it (`ir.rs`).
    StampedRowsCleared,
    /// Bytes the count of lines of code searched for newlines: each byte of a
    /// text up to its last token once, however many tokens it holds
    /// (`profile.rs`).
    BytesSearchedForLineEnds,
    /// Source files read off the disk, for a key or a parse (`diagnostics.rs`).
    SourceFilesRead,
    /// Import lines read to find which modules each target of a shared
    /// compilation holds: each module's once, however many targets reach it
    /// (`driver.rs`).
    ImportLinesReadForReach,
}

const WORKS: usize = Work::ImportLinesReadForReach as usize + 1;

const WORK_NAMES: [&str; WORKS] = [
    "derive nodes built",
    "rc live entries touched",
    "forward nodes visited",
    "locals after closure conversion",
    "pattern rows specialized",
    "types asked whether they carry an effect",
    "locals compared in a lookup",
    "comment entries examined",
    "javascript nodes copied",
    "ir operand lists read",
    "dominator steps",
    "field types worked out",
    "testing filesystem keys walked",
    "bodies checked",
    "declarations compared with an identifier",
    "nodes walked for call sites",
    "bytes walked to a position",
    "findings keyed",
    "functions surveyed for styles",
    "style parts drawn",
    "style demands summed for leaves",
    "style reads reached",
    "style reads numbered",
    "style reads sorted",
    "style reads scanned",
    "style locals walked for escapes",
    "style reads renumbered",
    "javascript functions declared",
    "javascript functions folded",
    "functions instantiated",
    "bodies walked for cross calls",
    "functions named",
    "function rows moved",
    "bodies rewritten for derives",
    "bodies walked for consuming uses",
    "bodies walked for calls and effects",
    "bodies walked for derives",
    "bodies walked for decisions",
    "nodes walked for inlining",
    "impls sought for endless calls",
    "trait calls followed for endless calls",
    "sources hashed for keys",
    "rules keyed",
    "generated modules hashed",
    "program bytes keyed",
    "bodies walked for assertions",
    "functions read for erasure",
    "runtime keys spelled",
    "unit code bytes copied",
    "object bytes copied",
    "results held for a fold",
    "names looked up for lint",
    "type layouts keyed",
    "javascript cleanup nodes",
    "functions searched for loops",
    "javascript names read for dead code",
    "types walked for counts",
    "unit names built",
    "source texts hashed",
    "sources read for lint",
    "values freed at exit",
    "lint indexes written",
    "package directories listed",
    "callees compared for list reads",
    "derived types walked",
    "derived types keyed",
    "files lexed again for lint",
    "recorded reads digested",
    "generated code's files walked",
    "read paths looked up",
    "generated reads looked up",
    "helper threads started",
    "javascript programs rendered",
    "javascript programs reused",
    "types shaped for lowering",
    "bodies walked for known calls",
    "bodies searched for inserts",
    "instructions judged for pairs",
    "listed entries asked about",
    "nodes tallied for splits",
    "lint findings made for rules turned off",
    "lint names kept for unused imports",
    "lint imports resolved for dead code",
    "nodes lint walks in bodies",
    "rc buffers grown",
    "split path buffers grown",
    "bodies walked for loop variables",
    "glue cuts searched",
    "javascript nodes remembered as marked",
    "javascript bodies walked for marks",
    "javascript intrinsic expansions probed",
    "comment bytes searched for markers",
    "nodes read for tables",
    "repository directories listed",
    "linkers selected for keys",
    "files read for keys",
    "directories asked for roots",
    "stamped rows cleared",
    "bytes searched for line ends",
    "source files read",
    "import lines read for reach",
];

static WORK: [AtomicU64; WORKS] = [const { AtomicU64::new(0) }; WORKS];

/// False once a step has found that [`work`] counts nothing in this run.
static MAY_COUNT_WORK: AtomicBool = AtomicBool::new(true);

/// Adds `n` to `work`'s count. Off, one load of a flag and a branch, inlined
/// into hot steps such as each type asked whether it carries an effect.
#[inline]
pub fn work(work: Work, n: usize) {
    if counts_work() {
        add_work(work, n);
    }
}

/// Whether [`work`] counts, for a step whose count costs something to work
/// out. Off, one load of a flag and a branch.
#[inline]
pub fn counts_work() -> bool {
    MAY_COUNT_WORK.load(Relaxed) && still_counting_work()
}

/// Out of line, so a hot step that counts carries only the flag's load.
#[cold]
#[inline(never)]
fn still_counting_work() -> bool {
    let on = counting_work();
    if !on {
        MAY_COUNT_WORK.store(false, Relaxed);
    }
    on
}

/// What a hot recursive step tallies its [`Work`] into: a `usize` when
/// [`counts_work`], and `()` otherwise, so the step a build without the
/// profile runs counts nothing at all.
pub trait Tally {
    fn tally(&mut self);
}

impl Tally for () {
    #[inline]
    fn tally(&mut self) {}
}

impl Tally for usize {
    #[inline]
    fn tally(&mut self) {
        *self = self.saturating_add(1);
    }
}

thread_local! {
    /// Whether this thread is in [`uncounted`].
    static UNCOUNTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `step` without counting its [`Work`] on this thread, for a check a
/// debug build runs beside the build, whose work isn't the build's.
pub fn uncounted<T>(step: impl FnOnce() -> T) -> T {
    let was = UNCOUNTED.replace(true);
    let out = step();
    UNCOUNTED.set(was);
    out
}

#[cold]
#[inline(never)]
fn add_work(work: Work, n: usize) {
    if UNCOUNTED.get() {
        return;
    }
    // Every `Work` has a counter, so this always adds.
    let _ = WORK
        .get(work as usize)
        .map(|count| count.fetch_add(n as u64, Relaxed));
}

/// Whether [`work`] counts: under `BURI_PROFILE`, except while callgrind
/// measures the build (`BURI_PROFILE_COLLECT` is set). That measures what a
/// build does without the profile, and it reads no work counts.
fn counting_work() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| enabled() && std::env::var_os("BURI_PROFILE_COLLECT").is_none())
}

/// The source files this run lexed, each once, and their lines of code.
static SOURCES: Mutex<Option<std::collections::HashSet<(u64, usize)>>> = Mutex::new(None);
static SOURCE_LINES: AtomicU64 = AtomicU64::new(0);

/// Counts `text`'s lines of code toward the report, once per distinct text
/// however many times it's lexed. `spans` are its tokens' byte ranges. The
/// counting is charged to `other`, so it doesn't inflate `lex+parse`. Call it
/// only when [`enabled`].
pub fn lexed(text: &str, spans: impl Iterator<Item = (u32, u32)>) {
    let _counting = enter(Phase::Other);
    let key = {
        use std::hash::{Hash, Hasher};
        let mut h = buri_hash::hash::FxHasher::default();
        text.hash(&mut h);
        (h.finish(), text.len())
    };
    let new = SOURCES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_with(Default::default)
        .insert(key);
    if new {
        SOURCE_LINES.fetch_add(code_lines(text, spans) as u64, Relaxed);
    }
}

/// The lines of `text` that hold part of a token: blank lines and lines of
/// nothing but comments don't count. `spans` are its tokens' byte ranges, in
/// order.
///
/// Each token's lines come from counting newlines since the last token's, so
/// the text is read once, however many tokens it holds.
pub fn code_lines(text: &str, spans: impl Iterator<Item = (u32, u32)>) -> usize {
    let bytes = text.as_bytes();
    let (mut at, mut line) = (0, 0);
    let mut line_of = |to: usize| {
        let to = to.clamp(at, bytes.len());
        line += bytes
            .get(at..to)
            .map_or(0, |b| b.iter().filter(|&&c| c == b'\n').count());
        at = to;
        line
    };
    // Lines before `counted` are counted.
    let (mut code, mut counted) = (0, 0);
    for (start, end) in spans.filter(|(s, e)| s < e) {
        let first = line_of(start as usize);
        let last = line_of(end as usize - 1);
        code += (last + 1).saturating_sub(first.max(counted));
        counted = counted.max(last + 1);
    }
    work(Work::BytesSearchedForLineEnds, at);
    code
}

/// Charges child `pid`'s instructions and CPU time to this thread's phase.
///
/// Call it once the child's output is drained and before reaping it: it waits
/// for the child to exit, and leaves reaping to the caller.
pub fn reaped(pid: u32) {
    if !enabled() {
        return;
    }
    // A thread outside any phase, such as one `std::thread::spawn` started.
    let phase = current().unwrap_or(Phase::Other);
    let Some((instructions, cpu_ns)) = os::exited_child(pid) else {
        return;
    };
    charge(phase, instructions, cpu_ns);
}

/// Charges work a child did for this thread's phase, which a process other
/// than this one reaped: a link through a resident linker
/// (`cli/src/build/resident.rs`), which forks the linker and reports its cost.
///
/// The kernel's count of this process's children leaves such a child out, so
/// its CPU time is added to the report's `child processes` line too.
pub fn charge_child(instructions: u64, cpu_ns: u64) {
    if enabled() {
        charge(current().unwrap_or(Phase::Other), instructions, cpu_ns);
        UNREAPED_CHILD_NS.fetch_add(cpu_ns, Relaxed);
    }
}

/// The CPU time [`charge_child`] charged.
static UNREAPED_CHILD_NS: AtomicU64 = AtomicU64::new(0);

fn charge(phase: Phase, instructions: u64, cpu_ns: u64) {
    let [.., child_instructions, child_cpu] = totals(phase);
    child_instructions.fetch_add(instructions, Relaxed);
    child_cpu.fetch_add(cpu_ns, Relaxed);
}

/// The instructions child `pid` retired, once it exits: macOS only, and `None`
/// elsewhere or where the kernel won't say. Waits like [`reaped`], and leaves
/// reaping to the caller.
pub fn exited_instructions(pid: u32) -> Option<u64> {
    os::exited_child(pid)
        .map(|(instructions, _)| instructions)
        .filter(|&n| n > 0)
}

thread_local! {
    /// What this thread's instructions are being added to, for [`counted`]. A
    /// thread no `counted` covers adds to one of its own that nothing reads.
    static TALLY: std::cell::RefCell<std::sync::Arc<AtomicU64>> = std::cell::RefCell::default();
}

/// `work`'s answer, and the instructions it retired on this thread and on
/// every `parallel` worker it started: macOS only, and 0 elsewhere or where
/// the kernel won't say.
pub fn counted<T>(work: impl FnOnce() -> T) -> (T, u64) {
    let tally = std::sync::Arc::new(AtomicU64::new(0));
    let out = tallied(std::sync::Arc::clone(&tally), work);
    (out, tally.load(Relaxed))
}

/// The tally this thread adds to, for a worker it starts to add to as well.
pub fn tally() -> std::sync::Arc<AtomicU64> {
    TALLY.with(|t| t.borrow().clone())
}

/// Runs `work`, adding the instructions this thread retires in it to `tally`.
pub fn tallied<T>(tally: std::sync::Arc<AtomicU64>, work: impl FnOnce() -> T) -> T {
    let previous = TALLY.with(|t| t.replace(std::sync::Arc::clone(&tally)));
    let before = thread_instructions();
    let out = work();
    tally.fetch_add(thread_instructions().saturating_sub(before), Relaxed);
    TALLY.with(|t| *t.borrow_mut() = previous);
    out
}

/// This thread's instructions retired so far: macOS only, and 0 elsewhere or
/// where the kernel won't say, such as in a virtual machine.
pub fn thread_instructions() -> u64 {
    os::thread_instructions()
}

/// The page faults this process has taken so far, as the kernel counts them.
pub fn page_faults() -> u64 {
    os::page_faults()
}

/// The instructions and CPU nanoseconds child `pid` spent, once it exits:
/// `None` off macOS or where the kernel won't say. Waits like [`reaped`], and
/// leaves reaping to the caller.
pub fn exited_child(pid: u32) -> Option<(u64, u64)> {
    os::exited_child(pid)
}

/// This thread's CPU time so far, in nanoseconds.
pub fn thread_cpu_ns() -> u64 {
    os::thread_cpu_ns()
}

/// The instructions each [`Steps::step`] of `round` retires on this thread,
/// the fewest over `rounds` rounds after a first round that counts nothing. 0s
/// where the kernel won't say.
///
/// The count includes the kernel's work on this thread, such as interrupts and
/// switching threads, and that work only ever adds. The first round takes lazy
/// setup and first touches, and a short step usually has one round the kernel
/// left alone.
pub fn fewest(rounds: usize, mut round: impl FnMut(&mut Steps)) -> Vec<u64> {
    let mut steps = Steps::default();
    for counting in std::iter::once(false).chain(std::iter::repeat_n(true, rounds)) {
        (steps.counting, steps.at) = (counting, 0);
        round(&mut steps);
    }
    steps.fewest
}

/// One round of [`fewest`]: the steps it counts, in the same order each round.
#[derive(Default)]
pub struct Steps {
    counting: bool,
    at: usize,
    fewest: Vec<u64>,
}

impl Steps {
    /// Runs `work` as this round's next step.
    pub fn step<T>(&mut self, work: impl FnOnce() -> T) -> T {
        let before = thread_instructions();
        let out = work();
        let n = thread_instructions().saturating_sub(before);
        if self.counting {
            match self.fewest.get_mut(self.at) {
                Some(fewest) => *fewest = (*fewest).min(n),
                None => self.fewest.push(n),
            }
            self.at += 1;
        }
        out
    }
}

/// The phase this thread is in, for a worker to start in.
pub fn current() -> Option<Phase> {
    if !enabled() {
        return None;
    }
    now_in().map(|(p, _)| p)
}

/// Puts this thread in `phase` until the guard drops, then back in the phase
/// it was in before (or in none, on a worker's first).
#[must_use = "the phase ends when the guard drops"]
pub fn enter(phase: Phase) -> Guard {
    if !enabled() {
        return Guard {
            active: false,
            previous: None,
        };
    }
    let previous = now_in().map(|(p, _)| p);
    switch(Some(phase));
    Guard {
        active: true,
        previous,
    }
}

/// [`enter`] for a worker: the phase its spawner was in, or nothing.
pub fn adopt(phase: Option<Phase>) -> Option<Guard> {
    phase.map(enter)
}

pub struct Guard {
    active: bool,
    previous: Option<Phase>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        if self.active {
            switch(self.previous);
        }
    }
}

/// The global allocator `buri` installs under `--features alloc-counter`. It
/// counts on the allocating thread, so the count lands in that thread's phase.
pub struct Counting;

// SAFETY: every call is forwarded unchanged to the system allocator. Bumping a
// thread-local `AtomicU64` allocates nothing and registers no destructor.
unsafe impl std::alloc::GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        count_allocation();
        // SAFETY: the caller's contract, passed through.
        unsafe { std::alloc::System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
        count_allocation();
        // SAFETY: the caller's contract, passed through.
        unsafe { std::alloc::System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, size: usize) -> *mut u8 {
        count_allocation();
        // SAFETY: the caller's contract, passed through.
        unsafe { std::alloc::System.realloc(ptr, layout, size) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        // SAFETY: the caller's contract, passed through.
        unsafe { std::alloc::System.dealloc(ptr, layout) }
    }
}

fn read() -> Reading {
    Reading {
        instructions: os::thread_instructions(),
        cpu_ns: os::thread_cpu_ns(),
        at: Instant::now(),
        allocations: ALLOCATIONS.try_with(|n| n.load(Relaxed)).unwrap_or(0),
    }
}

/// The table, or `None` when profiling is off. Call it once, at the end of the
/// command, from the thread that ran it.
pub fn report(started: Instant) -> Option<String> {
    if !enabled() {
        return None;
    }
    // Close this thread's open phase so its last stretch is counted.
    let open = current();
    switch(open);
    let rows: Vec<(Phase, [u64; 6])> = Phase::ALL
        .iter()
        .map(|&p| (p, totals(p).each_ref().map(|v| v.load(Relaxed))))
        .collect();
    let counted_allocations = rows
        .iter()
        .any(|(_, [_, _, _, allocated, ..])| *allocated != 0);
    let counted_children = rows.iter().any(|(_, [.., cpu])| *cpu != 0);
    let columns = Columns {
        allocations: counted_allocations,
        children: counted_children,
    };
    let mut out = String::from("buri profile           instructions        cpu       busy");
    if counted_allocations {
        out.push_str("   allocations");
    }
    if counted_children {
        out.push_str("  child instructions  child cpu");
    }
    out.push('\n');
    let mut sum = [0u64; 6];
    for (phase, row) in &rows {
        if row.iter().all(|&v| v == 0) {
            continue;
        }
        for (s, v) in sum.iter_mut().zip(row) {
            *s += v;
        }
        out.push_str(&line(phase.name(), row, &columns));
    }
    out.push_str(&line("all phases", &sum, &columns));
    out.push_str(&format!(
        "wall {}\n",
        seconds(u64::try_from(started.elapsed().as_nanos()).unwrap_or(0))
    ));
    if counting_work() {
        for (name, count) in WORK_NAMES.iter().zip(&WORK) {
            out.push_str(&format!("{name} {}\n", count.load(Relaxed)));
        }
    }
    out.push_str(&format!(
        "source: {} lines of code lexed, each file once\n",
        SOURCE_LINES.load(Relaxed)
    ));
    out.push_str(&format!("page faults {}\n", page_faults()));
    if let Some(p) = os::process() {
        out.push_str(&format!(
            "process: {} instructions, {} cpu, {} runnable but not running, peak {} MB\n\
             child processes: {} cpu\n",
            billions(p.instructions),
            seconds(p.cpu_ns),
            seconds(p.runnable_ns),
            p.peak_bytes / 1_000_000,
            seconds(p.child_cpu_ns + UNREAPED_CHILD_NS.load(Relaxed)),
        ));
    }
    Some(out)
}

/// Which optional columns the table has.
struct Columns {
    allocations: bool,
    children: bool,
}

fn line(name: &str, row: &[u64; 6], columns: &Columns) -> String {
    let [count, cpu, busy, allocated, child_count, child_cpu] = *row;
    let mut s = format!(
        "  {name:<14} {:>17} {:>10} {:>10}",
        mega(count),
        seconds(cpu),
        seconds(busy)
    );
    if columns.allocations {
        s.push_str(&format!(" {allocated:>13}"));
    }
    if columns.children {
        s.push_str(&format!(
            " {:>19} {:>10}",
            mega(child_count),
            seconds(child_cpu)
        ));
    }
    s.push('\n');
    s
}

/// Millions of instructions. None counted reads `-`, not 0: Linux and a
/// virtual machine have no counters and count CPU time but no instructions,
/// and a phase that waited for no child ran no child instructions.
fn mega(n: u64) -> String {
    if n == 0 {
        return "-".to_string();
    }
    format!("{:.1} M", n as f64 / 1e6)
}

fn billions(n: u64) -> String {
    format!("{:.3} B", n as f64 / 1e9)
}

fn seconds(ns: u64) -> String {
    format!("{:.3} s", ns as f64 / 1e9)
}

/// `BURI_PROFILE_COLLECT=<group>`: callgrind counts only while a thread is in
/// one of the group's phases, for `cargo bench --bench compiler -- --goals`.
/// Run under `valgrind --tool=callgrind --collect-atstart=no`, which starts
/// every thread not counting. The groups are `parse`, `check` and `other`,
/// which takes in `run`: the test runner's own work around the tests a `buri
/// test` starts. Any other group, such as the goals' `whole`, toggles nothing.
/// Under every group, [`work`] counts nothing.
mod collect {
    use super::Phase;
    use std::sync::OnceLock;

    fn group() -> Option<&'static [Phase]> {
        static GROUP: OnceLock<Option<&'static [Phase]>> = OnceLock::new();
        *GROUP.get_or_init(
            || match std::env::var("BURI_PROFILE_COLLECT").ok()?.as_str() {
                "parse" => Some(&[Phase::Parse]),
                "check" => Some(&[Phase::Check]),
                "other" => Some(&[Phase::Other, Phase::Run]),
                _ => None,
            },
        )
    }

    /// Turns this thread's counting on or off as it moves from `from` to `to`.
    pub fn crossed(from: Option<Phase>, to: Option<Phase>) {
        let Some(group) = group() else {
            return;
        };
        let inside = |p: Option<Phase>| p.is_some_and(|p| group.contains(&p));
        if inside(from) != inside(to) {
            toggle();
        }
    }

    /// Callgrind's `CALLGRIND_TOGGLE_COLLECT`, which flips counting for the
    /// calling thread. Outside valgrind the sequence changes no register and
    /// does nothing.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn toggle() {
        let request: [u64; 6] = [TOGGLE_COLLECT, 0, 0, 0, 0, 0];
        // SAFETY: valgrind's client-request preamble. The four rotations
        // total 128 bits, so `rdi` ends as it began, and `xchg rbx, rbx`
        // swaps a register with itself. Valgrind reads `request` through
        // `rax` and writes its answer to `rdx`.
        unsafe {
            std::arch::asm!(
                "rol rdi, 3",
                "rol rdi, 13",
                "rol rdi, 61",
                "rol rdi, 51",
                "xchg rbx, rbx",
                in("rax") request.as_ptr(),
                inout("rdx") 0u64 => _,
                options(nostack),
            );
        }
    }

    /// [`toggle`]'s arm64 form: the answer is in `x3`, the request in `x4`.
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    fn toggle() {
        let request: [u64; 6] = [TOGGLE_COLLECT, 0, 0, 0, 0, 0];
        // SAFETY: as for x86_64. The rotations of `x12` total 128 bits and
        // `orr x10, x10, x10` writes `x10` back unchanged.
        unsafe {
            std::arch::asm!(
                "ror x12, x12, #3",
                "ror x12, x12, #13",
                "ror x12, x12, #51",
                "ror x12, x12, #61",
                "orr x10, x10, x10",
                in("x4") request.as_ptr(),
                inout("x3") 0u64 => _,
                options(nostack),
            );
        }
    }

    #[cfg(not(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )))]
    fn toggle() {}

    /// `VG_USERREQ_TOOL_BASE('C', 'T') + 2`, from valgrind's `callgrind.h`.
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    const TOGGLE_COLLECT: u64 = 0x4354_0002;
}

/// What the whole process did, from the kernel's own accounting.
struct Process {
    instructions: u64,
    cpu_ns: u64,
    child_cpu_ns: u64,
    runnable_ns: u64,
    peak_bytes: u64,
}

#[cfg(target_os = "macos")]
mod os {
    use std::ffi::{c_char, c_void};
    use std::sync::OnceLock;

    type SelfCounts = unsafe extern "C" fn(i32, *mut u64, usize) -> i32;

    unsafe extern "C" {
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn clock_gettime_nsec_np(clock: u32) -> u64;
        fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut u64) -> i32;
        fn getpid() -> i32;
        fn mach_timebase_info(info: *mut [u32; 2]) -> i32;
        fn waitid(idtype: i32, id: u32, info: *mut [u64; 16], options: i32) -> i32;
    }

    /// `thread_selfcounts`, looked up rather than linked: it isn't public API,
    /// and a binary that named it would fail to start on a system without it.
    /// Where it is missing, a stand-in writes nothing, as a failed call does.
    fn self_counts() -> SelfCounts {
        static FOUND: OnceLock<SelfCounts> = OnceLock::new();
        *FOUND.get_or_init(|| {
            const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;
            // SAFETY: a lookup by a NUL-terminated name in the loaded images.
            let f = unsafe { dlsym(RTLD_DEFAULT, c"thread_selfcounts".as_ptr()) };
            // SAFETY: the kernel's `thread_selfcounts(int, void *, size_t)`.
            let found = (!f.is_null())
                .then(|| unsafe { std::mem::transmute::<*mut c_void, SelfCounts>(f) });
            found.unwrap_or(missing)
        })
    }

    extern "C" fn missing(_kind: i32, _counts: *mut u64, _size: usize) -> i32 {
        -1
    }

    /// This thread's instructions retired, or 0 where the kernel won't say.
    pub fn thread_instructions() -> u64 {
        let f = self_counts();
        let mut counts = [0u64; 2];
        // SAFETY: kind 1 fills instructions and cycles, two `u64`s. A call that
        // fails, as it does in a virtual machine, writes nothing and leaves 0.
        let _ = unsafe { f(1, counts.as_mut_ptr(), std::mem::size_of_val(&counts)) };
        let [instructions, _cycles] = counts;
        instructions
    }

    pub fn thread_cpu_ns() -> u64 {
        const CLOCK_THREAD_CPUTIME_ID: u32 = 16;
        // SAFETY: reads a clock; touches no memory of ours.
        unsafe { clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID) }
    }

    /// `rusage_info_v4` for `pid`, and a converter from its ticks to
    /// nanoseconds. `None` where the kernel won't say.
    fn rusage(pid: i32) -> Option<([u64; 37], impl Fn(u64) -> u64)> {
        const RUSAGE_INFO_V4: i32 = 4;
        let mut info = [0u64; 37];
        // SAFETY: `rusage_info_v4` is 37 `u64`s (a 16-byte UUID, then 35 counters).
        let status = unsafe { proc_pid_rusage(pid, RUSAGE_INFO_V4, info.as_mut_ptr()) };
        (status == 0).then_some(())?;
        let mut base = [0u32; 2];
        // SAFETY: fills a `{ numer, denom }` pair.
        unsafe { mach_timebase_info(&mut base) };
        let [numer, denom] = base;
        let ns = move |ticks: u64| {
            (u128::from(ticks) * u128::from(numer) / u128::from(denom.max(1))) as u64
        };
        Some((info, ns))
    }

    /// Waits for child `pid` to exit without reaping it, then reads its
    /// instructions and CPU nanoseconds. Best effort: `None` where the wait
    /// or the read fails.
    pub fn exited_child(pid: u32) -> Option<(u64, u64)> {
        const P_PID: i32 = 1;
        const WEXITED: i32 = 4;
        const WNOWAIT: i32 = 32;
        let mut info = [0u64; 16];
        // SAFETY: `info` is larger than the 104-byte `siginfo_t`.
        let status = unsafe { waitid(P_PID, pid, &mut info, WEXITED | WNOWAIT) };
        (status == 0).then_some(())?;
        let (info, ns) = rusage(i32::try_from(pid).ok()?)?;
        let at = |i: usize| info.get(i).copied().unwrap_or(0);
        Some((at(31), ns(at(2) + at(3))))
    }

    /// The page faults this process has taken: each first touch of a page,
    /// and each write to one shared with a process started by a `fork`.
    pub fn page_faults() -> u64 {
        unsafe extern "C" {
            static mach_task_self_: u32;
            fn task_info(task: u32, flavor: i32, info: *mut i32, count: *mut u32) -> i32;
        }
        const TASK_EVENTS_INFO: i32 = 2;
        // `task_events_info`: faults, then seven more counters.
        let mut info = [0i32; 8];
        let mut count = 8u32;
        // SAFETY: fills at most `count` integers of `info`.
        unsafe {
            task_info(
                mach_task_self_,
                TASK_EVENTS_INFO,
                info.as_mut_ptr(),
                &mut count,
            )
        };
        u64::try_from(info[0]).unwrap_or(0)
    }

    pub(super) fn process() -> Option<super::Process> {
        // SAFETY: no arguments, no memory.
        let (info, ns) = rusage(unsafe { getpid() })?;
        let at = |i: usize| info.get(i).copied().unwrap_or(0);
        Some(super::Process {
            instructions: at(31),
            cpu_ns: ns(at(2) + at(3)),
            child_cpu_ns: ns(at(12) + at(13)),
            runnable_ns: ns(at(36)),
            peak_bytes: at(30),
        })
    }
}

#[cfg(not(target_os = "macos"))]
mod os {
    unsafe extern "C" {
        fn clock_gettime(clock: i32, out: *mut [i64; 2]) -> i32;
    }

    pub fn thread_instructions() -> u64 {
        0
    }

    pub fn thread_cpu_ns() -> u64 {
        const CLOCK_THREAD_CPUTIME_ID: i32 = 3;
        let mut t = [0i64; 2];
        // SAFETY: fills a 64-bit `timespec`. A call that fails leaves it zero,
        // which reads as 0 below.
        unsafe { clock_gettime(CLOCK_THREAD_CPUTIME_ID, &mut t) };
        let [secs, nanos] = t;
        u64::try_from(secs).unwrap_or(0) * 1_000_000_000 + u64::try_from(nanos).unwrap_or(0)
    }

    pub fn exited_child(_pid: u32) -> Option<(u64, u64)> {
        None
    }

    /// The page faults this process has taken: each first touch of a page,
    /// and each write to one shared with a process started by a `fork`.
    pub fn page_faults() -> u64 {
        unsafe extern "C" {
            fn getrusage(who: i32, usage: *mut [i64; 18]) -> i32;
        }
        const RUSAGE_SELF: i32 = 0;
        let mut usage = [0i64; 18];
        // SAFETY: `struct rusage` is two `timeval`s, then 14 `long`s.
        unsafe { getrusage(RUSAGE_SELF, &mut usage) };
        let [.., minor, major, _, _, _, _, _, _, _, _] = usage;
        u64::try_from(minor + major).unwrap_or(0)
    }

    pub(super) fn process() -> Option<super::Process> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A virtual machine counts a child's CPU time and none of its
    /// instructions, and the row says so rather than reading 0.
    #[test]
    fn a_child_whose_instructions_went_uncounted_shows_a_dash() {
        let columns = Columns {
            allocations: false,
            children: true,
        };
        let row = line("run", &[0, 0, 0, 0, 0, 8_000_000], &columns);
        let words: Vec<&str> = row.split_whitespace().collect();
        assert_eq!(words[words.len() - 3..], ["-", "0.008", "s"], "{row}");
    }

    /// The count matches marking each token's lines by searching for them,
    /// for tokens on one line, spanning lines and past the end.
    #[test]
    fn code_lines_counts_each_line_a_token_touches_once() {
        let searched = |text: &str, spans: &[(u32, u32)]| {
            let starts: Vec<usize> = std::iter::once(0)
                .chain(text.match_indices('\n').map(|(i, _)| i + 1))
                .collect();
            let line_of = |at: usize| starts.partition_point(|&s| s <= at) - 1;
            let mut code = vec![false; starts.len()];
            for &(s, e) in spans.iter().filter(|(s, e)| s < e) {
                code[line_of(s as usize)..=line_of(e as usize - 1)].fill(true);
            }
            code.iter().filter(|&&c| c).count()
        };
        let text = "let a = 1\n\n// note\nlet s = \"x\ny\"\n  \nb\n";
        let cases: [&[(u32, u32)]; 4] = [
            &[(0, 3), (4, 5), (8, 9), (19, 22), (27, 32), (36, 37)],
            &[(0, 3), (27, 32), (36, 37)],
            &[(0, 0), (8, 9), (8, 9)],
            &[(9, 10), (35, 36), (36, 90)],
        ];
        for spans in cases {
            let counted = code_lines(text, spans.iter().copied());
            assert_eq!(counted, searched(text, spans), "{spans:?}");
        }
        assert_eq!(code_lines(text, cases[0].iter().copied()), 4);
    }

    #[test]
    fn a_child_whose_instructions_were_counted_shows_them() {
        let columns = Columns {
            allocations: false,
            children: true,
        };
        let row = line("run", &[0, 0, 0, 0, 2_500_000, 8_000_000], &columns);
        assert!(row.contains(" 2.5 M "), "{row}");
    }
}
