//! **The native backends**, and the runtime they link against.
//!
//! One binary for the whole domain, with the feature gates at the module
//! declarations below rather than inside the files. A toolchain built without
//! a backend still compiles and runs this suite; the modules that need one
//! are simply not there, which is what "degrades rather than breaks" means for
//! a test.
//!
//! | Module | Gate | Question |
//! |---|---|---|
//! | [`link`] | none | Bytes in, an executable out: object caching, the link key, reproducibility. Objects come from `cc`, because the layer neither knows nor can know which backend made them. |
//! | [`runtime`] | none | The `buri_rt_*` C ABI, driven from C (`driver.c`, beside this file): the archive links, the reference-count header and drop glue behave and leak nothing, every abort message is byte-identical to the JavaScript backend's, and each host capability answers what `platform/effect` declares. |
//! | [`float_parity`] | none | Does a native `show` of a `Float` print what a JavaScript one prints, over 3 807 072 doubles and a million singles? Needs a JavaScript engine and takes seconds; `--skip float_parity` leaves the rest fast. |
//! | [`stencil`] | `backend-stencil` | The same for the copy-and-patch backend: the frame-threaded convention, the hand-written `main`, the constant pool as its own section, and that a refusal is a diagnostic. |
//! | [`conformance`] | `backend-stencil` | The `conformance/` corpus again, compiled natively rather than to JavaScript — the other half of `language::conformance`. Every program in it runs under the runtime's heap check, so "no block was leaked" is an invariant of the corpus rather than of a handful of leak tests. |
//! | [`differential`] | `backend-stencil` | The same corpus through *both* pipelines, compared **per `test` block**: the same verdict on JavaScript and natively, for every block in every package the two can run. |
//! | [`llvm`] | `backend-llvm` | The same for the LLVM backend, plus the attribute discipline read off the optimized IR. |
//! | [`agreement`] | either native backend | Every way the backends could differ, run under each native backend and compared against JavaScript. |
//! | [`reproducible`] | either native backend | Do two cold builds of one program, in two repositories, write the same executable on each backend? |
//!
//! # The net around `middle::rc`, and the bugs it was shown to catch
//!
//! `middle::rc` is a whole-program analysis whose failures are **silent**: a
//! missing decrement leaks, an extra one releases a block something is still
//! reading, and neither shows up in what a program printed until the recycled
//! memory happens to hold something that changes an answer. Five such defects
//! have shipped. Every one was found by a person running a program and
//! noticing that the answer was wrong — and the sixth, the under-decrement
//! half of #33 below, is the first this net found instead, on the day the heap
//! check went on for every program in the domain.
//!
//! So this domain carries four layers, and each one turns a class of that
//! silence into a red test. None of them reads a pass, an IR, a plan or a
//! symbol: what every layer observes is what a compiled program *did* — the
//! bytes it wrote, the status it exited with, and what its allocator was
//! holding when it stopped. That is deliberate, and it is the property that
//! makes the net worth having while the pass under it is rewritten.
//!
//! | | Layer | Where | What it sees |
//! |---|---|---|---|
//! | 1 | **The exit audit** | `cli/runtime/memory.rs`, on for every program this domain runs (`shared::ran`) | a block allocated and never freed — an *under*-decrement |
//! | 2 | **The quarantine** | the same section: freed blocks are poisoned and held, not recycled | a reference operation or a write that reached a freed block — an *over*-decrement |
//! | 3 | **The corpus differential** | [`differential`] | a `test` block whose verdict differs between the reference backend and a native one |
//! | 4 | **The ownership generator** | `cli/tests/fuzz.rs` | all of the above, over programs nobody wrote, in the shapes the five reports name |
//!
//! ## The kill matrix
//!
//! Each row is an experiment: the fix was reverted in a worktree, the net was
//! run, and the tree was restored. **A layer that catches nothing it was built
//! for is a layer that gets fixed or gets written down**, and the three rows
//! that need a paragraph have one below.
//!
//! | Defect, re-introduced | 1 audit | 2 quarantine | 3 differential | 4 generator | First red, and how long |
//! |---|---|---|---|---|---|
//! | **#33a** `rc.rs`: a projection borrows a tail-shaped base | no | no | no | no | **not caught** — see below |
//! | **#33b** `rc.rs`: `fresh` does not see a tail-shaped projection | **yes** | no | no | **yes** | 46 s — 2 agreement rows and 2 `e2e` rows; 97 s through the generator |
//! | **#39** `rc.rs`: a match does not keep its scrutinee's root | no | **yes** | no | **yes** | 47 s — `a_match_arms_bindings_survive_a_sibling_field_read` exits `-1` |
//! | **#29a** `tail_calls.rs`: a merged group's slots typed by position | no | no | no | **yes** | 0.1 s — `every_ownership_program_compiles`; 88 s through the agreement row |
//! | **#29b** `rc.rs`: a `Loop`'s entries balanced against each other | no | no | no | no | **not caught** — see below |
//! | **#41** `stencil/lists.rs`: `LOOP_SCRATCH` inside the reserved run | **yes** | no | no | **yes** | 74 s — the `sortBy` row leaks 16 blocks |
//! | synthetic **over**-decrement (a projection stops retaining) | yes | **yes** | **yes** | **yes** | 78 s — 30 native tests, 112 verdict disagreements, 17 use-after-free reports |
//! | synthetic **under**-decrement (a projection retains twice) | **yes** | no | no | **yes** | 47 s — 25 native tests |
//!
//! ### The three rows with a paragraph
//!
//! **#29b is not caught, and the reason is that the same commit fixed it
//! twice.** `rc.rs` stopped balancing a `Loop`'s entries against each other,
//! *and* `tail_calls` began binding, in the entry that owns it, every slot
//! that entry never reads. With the second half in place the first is
//! redundant: there is no unbound slot left for a balance to release, so
//! putting the balance back changes nothing a program can observe. The
//! experiment reverts one half and the other holds. That is a fact about the
//! fix rather than a hole in the net — but it is also the honest answer to
//! "would this have caught #29b", and the answer is no.
//!
//! **#33 is one defect with two halves, and only the second half is caught.**
//! Issue #33 was reported as corruption: a projection off a value that arrives
//! through a tail — `identity(outer()).inner`, which the inliner turns into a
//! projection off a `Block` — borrowed its base, so the block released its own
//! binding between the call and the field read. Owning the base instead is
//! **#33a**, and reverting it is not caught by any of the four layers: the
//! corruption no longer reproduces from that revert alone, the programs in
//! the rows answer correctly, and their heaps balance. What is red is
//! `lower.rs`'s `a_projection_never_reads_a_base_this_block_has_already_released`,
//! in 0.8 s — a unit test that reads the emitted instructions, which is
//! exactly the kind of assertion none of these four layers makes. That is not
//! a hole to fix here; it is where the coverage for that half lives.
//!
//! **#33b is the other half, and it shipped for as long as #33a did.** Owning
//! the base means the projection increfs the field it hands on and releases
//! the base there, so what comes out is an owned reference with no name — and
//! `rc::fresh`, the function that says which values those are, read a
//! projection as a temporary only when its base was a construction or a call.
//! A base the inliner turned into a `Block` is neither, so the count went out
//! and never came back. That is a plain under-decrement and the audit sees it:
//! the two agreement rows carried it as a known leak of exactly one block each
//! for as long as it was open, and the ownership generator finds it too, once
//! `fuzz.rs` was allowed to draw the `wrapped(.Some(..))` shape it had been
//! holding back *because* of this leak.
//!
//! ### What the matrix does not say
//!
//! Layer 3 fired on one row of eight. That is not a surprise and not a
//! failure: a verdict differs only when a defect changes an *answer*, and four
//! of these seven change only a count. It is in the net for the defect that
//! does change an answer, which is the one a leak check cannot see — and the
//! synthetic over-decrement row is what shows it can.
//!
//! ```text
//! cargo test -p buri --test native                                  # default features
//! cargo test -p buri --test native --features backend-llvm          # and the LLVM half
//! cargo test -p buri --test native -- --skip float_parity           # the fast ones
//! ```

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::arithmetic_side_effects,
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "test code. The lint set in `Cargo.toml` pins a promise about the \
              toolchain — that no input panics it — and a harness that drives \
              the toolchain is not the toolchain. A test that unwraps fails on \
              the line that broke, which is what a test is for, and threading \
              `?` through an assertion buys nothing. `clippy.toml` exempts \
              `#[test]` functions already; this covers the helpers around them."
)]

// Not the whole harness: this domain drives the backends in process rather than
// the CLI, so the only thing it wants from `cli/tests/harness/` is the sweep of
// the scratch root — which it wants more than any other binary does, because its
// per-process trees are the ones nothing deletes.
#[path = "../harness/sweep.rs"]
mod sweep;

// A suite started from a background job or `nohup` has signals ignored, and
// every program this domain runs would inherit that. `signals.rs` says why that is the
// harness's to undo.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[path = "../harness/signals.rs"]
mod signals;

// The other thing every suite in here wants, and for the same reason the sweep
// is here: `ci::skipped` is what turns this domain's `if !supported()` guards
// from "a quiet pass on a host without a backend" into "a red X on a runner
// that was supposed to have one". Its own doc comment is the argument.
#[path = "../harness/ci.rs"]
mod ci;

// And the third: the hand-written WebSocket server the client rows in `e2e`
// dial. It lives in `harness/` rather than beside `shared::Talking` because
// `language::conformance` dials it too, from the other test binary.
#[path = "../harness/websocket.rs"]
mod websocket;

#[macro_use]
#[path = "../harness/shard.rs"]
mod shard;

#[path = "../harness/product_link.rs"]
mod product_link;

// The cap every child waits under: a program that spins or swells is killed
// and its test fails by name, rather than outliving the job.
#[path = "../harness/hang.rs"]
mod hang;

// A child's instructions, counted inside its own process.
#[path = "../harness/counted.rs"]
mod counted;

// A loopback port a dial is refused on, as the runtime's own tests use.
#[path = "../harness/refused_port.rs"]
mod refused_port;

// Why this host can't run a stencil program, which `stencil` and `agreement`
// skip on.
#[cfg(feature = "backend-stencil")]
#[path = "../harness/stencil_host.rs"]
mod stencil_host;

// What more than one backend suite needs: the allocation probe, the shape a
// run produces, the conformance corpus as a repository, and the product's own
// link line. One copy, because what those suites assert is that the backends
// agree.
//
// **Not gated on a backend**, though most of it is only read when one is
// built. `runtime` and `float_parity` link a C driver against the runtime
// archive on every host, so they need `product_cc` and `product_link_args`
// too — and a second copy of the link line for the ungated half is exactly the
// duplication that let the Linux flags rot. `#![allow(dead_code)]` at the top
// of the file is what makes the unread rest of it free.
mod shared;

// The check that a scenario which once wrote into a checked-in fixture leaves
// it unchanged.
#[path = "../harness/source_tree.rs"]
mod source_tree;

// The scheduled Valgrind jobs' hook: `shared` runs each program it built
// under memcheck or helgrind when `BURI_MEMCHECK` or `BURI_HELGRIND` is set.
mod valgrind;

#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod agreement;
// Deep recursion through functions with many arms that never run.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod arm_frames;
// `core/character` and `core/str`'s Unicode answers, pinned at one version
// on every backend.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod endless;
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod unicode;
// The end-to-end tier: whole programs, a real process, a real socket. Gated
// like `agreement` — it needs *a* native backend and does not care which — and
// its module doc is `cli/tests/README.md`'s "The trust ordering" applied.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod e2e;
// A reader that goes away: a compiled program gets an `Err`, on every backend.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod closed_pipe;
// `process.start`: children signalled and waited on, natively and on
// JavaScript, under repetition and concurrency.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod started;
// A program started ignoring a signal passes that on to its children,
// natively and on JavaScript.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod dispositions;
// A JavaScript program run through `buri` recurses as deep as it does natively.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod js_stack;
// Cross-compilation to Linux, end to end through the `buri` binary: a
// linux/x86_64 executable built from whatever host runs this, proven to be a
// real ELF and, on an x86_64 Linux host, to run.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod cross;
// Two cold builds of one program, through the `buri` binary, write the same
// executable — on each native backend built in.
#[cfg(feature = "backend-stencil")]
mod conformance;
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod reproducible;
// The direct link: a dev build written whole by `buri`, with only the runtime
// it reaches, runs as the linker's link of it does.
#[cfg(all(
    feature = "backend-stencil",
    any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", not(feature = "valgrind"))
    )
))]
mod direct;
// A program whose constants run past 8 MB runs, with either linker.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod big_constants;
// A native build whose cache is read-only still builds the changed program.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod read_only_cache;
// The conformance corpus under `--coverage` and `--coverage=mcdc` gives every
// test the verdict it gets without, on JavaScript and every backend built in.
#[cfg(feature = "backend-stencil")]
mod coverage_agrees;
// The native-set files of the packages one excluded file keeps on JavaScript,
// through `buri test` on the debug backend.
#[cfg(feature = "backend-stencil")]
mod split_packages;
// Generated packages whose every line, branch and condition has a known count,
// against what `--coverage` and `--coverage=mcdc` report, on JavaScript and every
// backend built in, from `cli/tests/coverage_counts/`.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod coverage_counts;
// The whole corpus through both pipelines, verdict by verdict. Beside
// `conformance` and gated with it, because the native half of the comparison
// is that module's memoized build.
#[cfg(feature = "backend-stencil")]
mod differential;
mod float_parity;
mod link;
// The threads a fan-out wakes, counted rather than timed, under the heap check,
// on the release backend: the only one that fans out.
#[cfg(feature = "backend-llvm")]
mod fan_out;
#[cfg(feature = "backend-llvm")]
mod llvm;
// Buri suites under `buri test --release`, from `release/` and the corpus.
mod abort_sites;
#[cfg(feature = "backend-llvm")]
mod release;
// How big a small release program is, and that it says the same.
#[cfg(feature = "backend-llvm")]
mod release_size;
mod runtime;
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod side_by_side;
#[cfg(feature = "backend-stencil")]
mod stencil;
// Scalar indices into long strings: the work counted rather than timed, and the
// release backend's open-coded concatenation, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod strings;
// A list grown through a record's field: the pushes counted rather than timed,
// and every second reader of the record left reading the old value, on every
// backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod fields;
// An ordered map edited a node at a time: the splices counted rather than
// timed, and every other name for the map left as it was, on every backend
// built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod collections;
// What a `core/map` of `Int` or `F64` keys costs against the bits its keys differ in:
// bytes and instructions counted rather than timed, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod map_keys;
// What a value taken apart by a pattern, handed on by a fold's step, or read by
// a match arm's guard owes: the pushes counted rather than timed, and the heap
// checked, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod matches;
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod ownership;
// A context the runtime supplies to a walk it drives: a test context holding a
// heap value through `buri test`, under the heap check, on every backend built
// in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod supplied_context;
// A context with state read on every effect call, and a test context passed
// down a recursion, twice to one callee and stored by it, under the heap check.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod context_passing;
// A function generic over its caller's context, called from contexts binding
// other effects as well, in other orders, under the heap check.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod context_narrowing;
// The test processes `buri test` starts, under the harness's Valgrind tool.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod test_processes;
// In-memory WebSocket frame parser transport (`diallingWire`, `acceptingWire`).
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod websocket_wire;
// `after` under `headless()`, fired by `elapse` on a virtual clock: the order,
// ties, and timers scheduled from a timer, under the heap check, on every
// backend built in and on JavaScript.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod headless_timers;
// Two rows with one key in `render`'s document, refused naming the key, on
// every backend built in and on JavaScript.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod duplicate_keys;
// A scope in a test that binds its own `Tasks` runs as its program does, on
// every native backend built in, under the heap check.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod own_scheduler;
// A failing assertion's report and a signal's write, through a type's own
// `Show` and `Equal`, under the heap check, on every backend built in and on
// JavaScript.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod hand_written_impls;
// A context built in a generic function, binding a value of its type
// parameter, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod generic_context_binding;
// A derived `Hash` over a value holding `()`, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod unit_hashes;
// A `?` whose payload goes straight to a reader (#276): a method's receiver, a
// field, an index, an argument, a scrutinee, under the heap check, on every
// backend built in and on JavaScript.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod lent_try;
// A tail-recursive function returning a value on one path and calling itself
// on several others, under the heap check, on every backend built in and on
// JavaScript.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod tail_jumps;
// List elements three, five, six and seven bytes wide, and a string literal
// past sixteen mebibytes, under the heap check, on every backend built in and
// on JavaScript.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod odd_sizes;
// A region `ui.rebuild` keys on a heap value read from a signal, rebuilt by a
// fill, under the heap check, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod rebuild_key;
// A list grown in a program that starts an actor or fans out tasks: the pushes
// counted rather than timed, and a list grown on several tasks at once left
// with each task's own answer, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod marked;
// An actor driven from inside `alloc.scoped`: the crossing's copies counted
// rather than timed, and everything the scope posted read back after it.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod actor_scoped;
// Generated programs that grow a list, a string, or a record holding a list
// through the shapes ownership bugs came from: what each prints, on every
// backend, and the blocks it allocates bounded, from `cli/tests/growth/`.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod from_json;
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod growth;
// What a `derive Flags` value costs: the bytes a list of a thousand allocates,
// read off the runtime's heap statistics, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod flags;
// What a `core/indexset` set costs: the bytes a moving window allocates, and
// the instructions `has` and the set operations take against its size.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod indexset;
// Lists grown large by pushing: what they answer, the peak memory building
// one holds, and the pages building them again faults in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod growing_blocks;
// Strings grown large by concatenation, `replace` and `join`: what they
// answer, and the peak memory building one holds.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod growing_strings;
// A string, a list and an ordered map grown a step at a time, owned and
// shared: what each answers, and what an owned step costs, counted.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod growing_steps;
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod wrapping;
// What an ordered map's lookups and a list's projections cost against the
// width of the element: instructions and blocks counted rather than timed, on
// every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod collection_costs;
// Values still live as a program ends: what it prints, what the heap check
// finds, and what giving them back costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod exit_frees;
// A block allocated and freed every step, counted rather than timed, and
// blocks moved between threads and actors, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod alloc_churn;
// An integer and a float rendered as text: the text at every length, and what
// one rendering costs, counted rather than timed, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod number_text;
// A string split and searched: the pieces and positions at every count and
// needle length, and what one costs, counted rather than timed, on every
// backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod split_text;
// A string hashed: the number at every length and for text that isn't ASCII,
// and what one hash costs, counted rather than timed, on every backend built
// in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod hash_text;
// An integer hashed: the number at every width, and what one `Int` hash
// costs, counted rather than timed, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod int_hashes;
// Text read a character at a time and split into words: `charAt` and
// `isSpace` on ASCII text and text that isn't, and what one `words` costs,
// counted rather than timed, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod ascii_reads;
// Text cut into slices, read a character at a time and pushed onto lists:
// what each answers at every edge, and what a step costs, counted rather than
// timed, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod text_slices;
// A square root: the root at the ends of the float range, and what one costs,
// counted rather than timed, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod square_roots;
// Lists `list.range` and `reverse` fill: their elements at every length,
// stride and end of `Int`, and what an element costs, counted rather than
// timed, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod list_fills;
// Text read as UTF-8: where `bytes.fromUtf8` stops on bytes that aren't
// text, and what decoding and `toInt` cost a byte, counted rather than
// timed, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod utf8_reads;
// A snapshot recorded: the picture each recording writes, and what one more
// costs, counted rather than timed, on the stencil backend.
#[cfg(feature = "backend-stencil")]
mod snapshot_costs;
// `str.repeat`: the text at every count, and what a byte of it costs,
// counted rather than timed, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod repeat_text;
// Appending to a string the loop alone holds: the text, and what an append
// costs, counted rather than timed, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod append_text;
// `list.get` with a default in a loop: the answer, a read past the end
// included, and what a read costs, counted rather than timed, on every
// backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod indexed_reads;
// A map's value matched on and read, then let go: the answer, a missing key
// included, and what a lookup costs, counted rather than timed, on every
// backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod borrowed_reads;
// Checked squares: where they abort, and what a step of trial division by
// `d` while `d * d <= n` costs, counted rather than timed, on every backend
// built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod checked_squares;
// Remainders of a loop's counter, each in its own arm of a `match`: the
// answer, and what a step costs, counted rather than timed, on every backend
// built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod counter_remainders;
// Lists built in a zeroed block: what `filter` keeps at every length, in
// blocks that held other text, and what mapping a short list costs, counted
// rather than timed, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod zeroed_blocks;
// `str.toInt`: the number for text with spaces, signs and characters that
// aren't ASCII, and what reading one costs, counted rather than timed, on
// every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod int_text;
// `str.fromInt` of numbers below 10000: what the program prints, and what a
// step costs, counted rather than timed, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod small_ints;
// Interpolations of three parts or more: what each prints, how many blocks a
// template takes, and what a step costs, counted rather than timed, on every
// backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod templates;
// Lookups down a tree and a map, and lookup answers that outlive the lookup:
// what they print, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod descents;
// A tree rebuilt along one path beside an arm that keeps the node whole: what
// each rebuild answers, and what a step costs, counted rather than timed, on
// every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod rebuilt_paths;
// Short lists built by pushes: what each holds at every length, beside lists
// that share a prefix, and what building one costs, counted rather than
// timed, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod short_lists;
// A sort whose comparator compares integers: its answers at every width and
// order, and its instructions counted rather than timed, on every backend.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod passed_functions;
mod sort_comparators;
// A sort of a list nothing else holds, and `toUtf8` and `fromUtf8`, which
// answer the block they were handed: the answer whether or not the value is
// held, everywhere, and the blocks each allocates, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod sorts_in_place;
// Tests of one value against literal after literal: each literal's arm, and
// what such a chain costs, counted rather than timed, on every backend.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod match_chains;
// A record a loop rebuilds from its own fields each step: what each step
// reads, and what a step costs, counted rather than timed, on every backend.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod loop_records;
// A function with several loops, each reading what the one before it left:
// what it answers, on every backend built in, and what a step costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod loop_registers;
// Loops whose values a dev build keeps in registers: what programs answer,
// and what a step of a dev build costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod register_choice;
// A match testing variants arm by arm: each variant's arm, at every tag width,
// and its instructions counted rather than timed, on every backend.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod variant_tests;
// Records and enums of several strings and lists, shared and released under
// the heap check, and what retaining and releasing one field costs, on every
// backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod glue_counts;
// A `match` on a value its function is done with, taken apart by every
// shape of pattern: what each arm answers, under the heap check, on every
// backend built in and on JavaScript, and what a step through one costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod match_moves;
// The children of a shared node taken apart: what each step answers, under
// the heap check, and what a step costs, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod shared_children;
// A field taken out of a record nothing reads again: what it answers, under
// the heap check, on every backend built in and on JavaScript, and what a
// step costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod field_moves;
// A collection updated through what looked like a second name for it: what
// each pattern answers, under the heap check, on every backend built in and on
// JavaScript, and that none of them copies.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod accidental_sharing;
// What `core/hash`'s `crc32c` costs an octet against `fnv1a32`'s fold:
// instructions counted rather than timed, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod checksum_costs;
// `core/bits` in a loop: what it answers and what a step costs, counted, on
// every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod bits_costs;
// A `Str` or a list a runtime function answers: what the program prints and
// what a step costs, counted, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod answer_slots;
// A list of records holding text, released: what the program prints and what
// an element costs, counted, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod element_releases;
// Lists whose element size is no power of two, released: what the program
// prints and what a step costs, counted, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod list_ends;
// Edges back into a match's join, in functions with no loop and in one with
// a loop around the match: what they answer, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod join_edges;
// A function that answers what the sides of a test pass to where they meet:
// what it answers and what a call costs, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod join_returns;
// A function that answers a large value made on the way to where its arms
// meet: what it answers and what a lookup costs, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod large_answers;
// A value one stencil stores and the next reads straight back: what the
// program answers and what a step costs, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod store_reloads;
// A loop that calls out beside one in registers: what the program prints and
// what an element costs, counted, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod loop_temps;
// Loops that read text literals: what the program prints and what a pass
// costs, counted, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod loop_literals;
// Wrapping arithmetic on a constant: what the program prints and what a step
// costs, counted, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod wrapping_constants;
// Text trimmed at both ends: what the program prints and what a trim costs,
// counted, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod trims;
// A map keyed by text: what the program prints and what a lookup costs,
// counted, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod text_keyed_maps;
// The programs the fast paths are for, at the size they're for: fan-outs of
// every width, maps of colliding-shaped keys, wide ordered maps, deep trees and
// long sorts, on JavaScript and every backend built in, under the heap check.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod at_scale;
// A Linux link hands mold only the archive members its program can need,
// counted, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod archive_members;
// A macOS link hands lld only the libSystem symbols its program needs,
// counted, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod system_library;
// A macOS program looks up its C library imports flat, not through
// libSystem's re-exports, on every backend built in and every linker.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod startup_lookups;
// A crash's core dump holds what the program used, not the 32 GiB its heap
// reserved. Linux only: macOS writes no cores unless asked.
#[cfg(all(
    target_os = "linux",
    any(feature = "backend-llvm", feature = "backend-stencil")
))]
mod core_dump;
// A recursive enum's fieldless variants in boxed fields: what they answer on
// every backend built in, and how many blocks a tree costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod fieldless_boxes;
// A recursive enum's variants with small fields packed beside the tag: what
// they answer on every backend, and how many bytes a node takes.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod packed_variants;
// Two texts compared every way a program asks, at every length that takes
// its own path, and what a step of comparisons costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod text_compares;
// `replaceAt` and `insertAt` on a list something else holds: what each answer
// holds, and what the copy costs, counted rather than timed, on every backend
// built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod shared_splices;
// `replaceAt`, `insertAt` and `removeAt` on a list nothing else holds: that
// each answers what the same splice of a held list answers, and what one
// costs, counted rather than timed, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod unique_splices;
// A map's `pop` of a key and then an `insert` of it: the answer, and the
// blocks the pair takes, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod map_pop_insert;
// A struct of one field compared through its derives, every way an operand is
// written: what each answers, and what a step costs next to the field itself.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod one_field_derives;
// A small struct of several fields compared through its derives: what each
// way of writing the operands answers, and what a step costs next to
// comparing the fields by hand.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod small_derives;
// A list loop's step written every way: what each answers, and what an
// element of a `map` through a small lambda costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod list_steps;
// Lists made every way, those that store every element and those that keep
// some: what each holds, and what mapping to a wide record costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod filled_lists;
// Arithmetic a bound makes safe, and arithmetic that can still overflow,
// through `buri run` on every backend.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod narrowed_steps;
// A small function called with a capturing lambda from more than one place:
// what it answers, and what a call costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod handed_lambdas;
// Functions held as values in a list: what each answers when what it
// captured is a few bytes wide or none.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod held_closures;
// A value compared with a fieldless variant: what each way of writing it
// answers, and what a step costs next to matching the tag by hand.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod fieldless_equality;
// Small functions of another unit, copied into their callers in release:
// what they answer, and what a call costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod cross_unit_copies;
// List literals of constant numbers: what programs that read, change and
// share them answer, and what reading one in a loop costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod constant_tables;
// Records of constant fields passed as a default: what programs that take
// one answer, and what a read that does not take it costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod record_defaults;
// Numbers and Bools passed as a default: what programs that take one answer,
// and what a read that does not take it costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod scalar_defaults;
// Records of fields narrower than a word: what programs that read them every
// way answer, and what a round that reads them at their own type costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod narrow_fields;
// Sixteen-byte values at frame offsets that are not a multiple of sixteen:
// what programs that copy them answer, and what a step costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod sixteen_byte_slots;

// Reads of a list element with a default: what programs answer, and what a
// read costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod default_reads;

// A `Bool` made on each side of a test and tested again where they meet:
// what programs answer.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod bool_joins;
// A comparison an `if` tests where two sides meet: what programs answer and
// what a step of a dev build costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod compare_joins;
// An `if` on the `Order` `compare` answers at a number: what programs answer
// and what a step of a dev build costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod order_branches;
// A list read at an index worked out just before its bounds check: what
// programs answer and what a step of a dev build costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod checked_indices;
// A push onto a list held once with room: what programs answer for every
// element width, and what a push costs in a dev build.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod inline_pushes;
// What a step of a loop costs in a dev build `buri build` made.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod dev_steps;
// An `Int` divided by a literal: what a program answers and what a step of a
// dev build costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod literal_divisors;
// A list that `removeAt` empties and pushes refill: what such programs
// answer, and how many blocks the refills take.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod emptying_removes;
// A large heap freed and built again, or freed before the program goes on
// small: how many pages go back to the system and come back.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod page_decay;
// A list read in a call's later argument after an earlier one handed it on:
// what each way of writing it answers, and what a step costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod read_first;
// A loop that swaps elements of a list with `replaceAt`: what it answers,
// held once or shared, and what a pass costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod swap_loops;
// Loops whose indices walk inside a list: what they answer with one test
// before the loop in place of the checks inside it.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod versioned_loops;
// Loops over a list that only compute: what they answer, and that one whose
// `Int` arithmetic overflows stops with an overflow wherever that happens.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod deferred_overflow;
// Loops that count an index down to `0` over a list: what they answer, where
// they stop, and what a trip costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod countdown_loops;
// Loops that count an index up to a constant over lists: what they answer,
// where they stop, and what a trip costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod bounded_loops;
// Loops that count an index up to a value from before them: what they
// answer, where they stop, and what a trip costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod upto_loops;

// Loops over every pair of a list's indices: what they answer and what a
// pair costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod pair_loops;
// Loops that walk a list by what they read from it: what they answer, and
// what a walk that replaces nothing costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod walk_loops;
// Removes from a list's end, start and middle: what they answer, and what a
// queue pop costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod queue_pops;
// Loops that count down and push once a trip: what they answer with the
// list's room set aside on the way in, and how many blocks they take.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod counted_pushes;
// A loop that pushes onto a list it holds alone: what it answers, and what
// a push costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod held_calls;
// A stack machine whose stack small functions pop and combine: what it
// answers, and what an operation costs.
mod held_pushes;
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod stack_helpers;
// A stack pushed onto and popped again: what it answers, and what a push or
// a pop costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod stack_bursts;
// A forest whose paths a find halves: what it answers, and what a query
// costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod halving_finds;
// An element moved within a short list: what it answers, and what a move
// costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod short_shifts;
// A large function called once inside a loop: what it answers, and what a
// call costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod single_callers;
// A brainfuck interpreter whose index steps past a `get`: what it answers,
// and what an operation costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod stepped_indices;
// A board scan through divided indices: what it answers, and what a square
// costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod divided_indices;
// A map of `Int` keys counted with `alter`: what it answers after counts and
// removals, and what a count costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod counted_keys;
// A record of lists placed on by a function while its caller keeps it: what
// it answers, and what a placement costs.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod lent_records;
// Chains over a `list.range`: what they answer, in what order their effects
// run, and that they allocate nothing.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod counted_ranges;
// Lists built from a `list.range`: what they answer, and that building one
// builds no range.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod streamed_lists;
// Lists a recursive function builds and only folds read: what they answer,
// that an effect in between keeps its place, and that none is built.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod streamed_builders;
// Lambdas a function binds and calls where it is written: what the calls
// answer, and what a lookup through two of them costs, counted rather than
// timed, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod called_lambdas;
// Functions that answer a value built from parts of a borrowed argument: what
// their callers read, and what a lookup through one costs, counted rather
// than timed, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod lent_builds;
// Matches on a tuple of values read out of other values: what their arms
// read, and what a step of a loop over them costs, counted rather than timed,
// on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod tuple_matches;
// Parameters a function stores on some paths and drops on the others: what
// their callers read, and what a fold that hands one on costs, counted
// rather than timed, on every backend built in.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod sometimes_stored;
// Calls between a program's own functions: what they answer for parameters
// of every width, and what a call costs in a dev build.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod call_costs;
// Deterministic cooperative task scheduler (`TestTasks.interleaved`).
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod deterministic_scheduler;
// Actor contention points under `TestTasks.interleaved()`.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod actor_contention;
// Combined `#4` + `#5` + `#6` integration and nested scheduler edge cases.
#[cfg(any(feature = "backend-llvm", feature = "backend-stencil"))]
mod deterministic_integration;
