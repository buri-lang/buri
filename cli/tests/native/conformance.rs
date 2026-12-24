//! The conformance corpus, compiled and run **natively**.
//!
//! `language/conformance.rs` drives the same corpus through `buri test`, which
//! is the JavaScript backend because every `BUILD.buri` in the corpus says so:
//! it is the suite that says what the language does. This
//! file asks the other half of the question — whether the native backend
//! *agrees* — by taking the same `.buri` files, compiling each one through
//! `middle::run` → `middle::native` → `middle::lower` → `backend::stencil`,
//! linking, running, and checking that every `test` block in it passed.
//!
//! # How a test file becomes a program
//!
//! It does not. The file is compiled exactly as it is, with
//! `monomorphize::Roots::Tests`, and the stencil backend emits a `main` that
//! calls every `test` block in order (`stencil/asm.rs`'s
//! `test_entry`) — which is the other half of what this file needs:
//! without a native test entry point there is nothing to run, and without
//! `core/testing/assert`'s three bodies there is nothing to assert.
//!
//! A failed assertion **ends the process**, because SPEC 6.9 says an abort is
//! a write and an `_exit` and there is nothing to catch. So the exit status is
//! the result: zero means every block in the file passed, and one means the
//! first failure printed `assert.<kind> failed` and stopped. That is a worse
//! *report* than `buri test` gives and it is not a different answer, which is
//! what this file is checking.
//!
//! # Which packages are in the native set, and which are not
//!
//! [`PACKAGES`] is the list, with the reason beside each exclusion. **A hundred
//! and twenty-one of the hundred and twenty-seven files are in it** — the
//! number the harness prints, re-derived from it rather than incremented by
//! hand, and one the prose has drifted from more than once. Seventeen that
//! joined together are `core/buri/ast` and everything downstream of it — the
//! five `buri_ast/` files, the two `generators/` and the five `proto_gen/` —
//! plus the five the inexact conversions were holding:
//! `numbers/conversions.buri`, `text/json.buri`, `proto/json.buri`,
//! `calendar/fractions.buri` and `vectors/convert.buri`. Two refusals went to
//! let them in: a frame is measured for the element its own `[T]` loops stage
//! rather than reserving a fixed 320 bytes for one (buri-lang/buri#48), and
//! `emit.rs`'s `convert_checked` has the other three shapes SPEC 6.2.1 gives an
//! inexact conversion — a float source, `U32 -> Char`, and `F64 -> F32`
//! (buri-lang/buri#43). The ordinals in the paragraphs below record *when* a
//! file joined the set and are not a running total of it; `crypto/sha512.buri`,
//! `calendar/timestamps.buri` and `uuid/uuid.buri` are the latest of the older
//! ones, and their own entries say why they are in. `semantics/http.buri` is
//! the thirty-first — `Request` and `Response`, which are two structs over a
//! `[Header]` and a `[U8]` and reach nothing past `core/bytes`'s UTF-8 pair.
//! `semantics/host_testing.buri` is the thirtieth — `platform/effect/testing`'s
//! seven doubles, which are handles over the table `cli/runtime/testing.rs`
//! already carried, so it needed nothing the archive did not have.
//! `semantics/anonymous.buri` is the twenty-ninth and `semantics/elision.buri`
//! the twenty-eighth, with `collections/orderedmap.buri` the twenty-seventh;
//! none of them needed anything the backend did not already have.
//! `proto/binary.buri` was the twenty-sixth: it compiled and passed all along
//! and was held out for a *middle-end* cost, `middle/rc.rs`'s exponential
//! `Scan::short_circuit`, which is linear now. `bignum/hashing.buri` and
//! `uuid/hashing.buri` came in when `middle::lower` built `deriveArrayHash`'s
//! loop. `numbers/floats.buri` and `random/gaussian.buri` came in with
//! `core/math`'s transcendentals (#331).
//!
//! The document and its serialization are in the set too. The *graph* came in
//! when `cli/runtime/ui.rs` ported it, the *reconciler* when the renderer
//! landed, the *CSS/theme artifacts* when #53 phase 5 surfaced them, and phase
//! 6 moved `markup()` to the headerless scene document both backends write — so
//! `ui/reactivity`, `ui/reactive`, `ui/render`, `ui/styling`, `ui/tree` and
//! `ui/theme` all run here, compared to the JavaScript backend by
//! `native::differential`. The one thing that could not cross — `ui/node`'s
//! real page `mount`, a live document a browser owns — is the one block split
//! into `ui_mount/mount.buri`, which stays out.
//!
//! `semantics/generics.buri` was refused until a type parameter a program
//! never determines stopped being a free variable: `Subst::default_unconstrained`
//! makes it `()`, which every backend already lays out.
//!
//! # The `platform/effect/testing` migration, and why this list did not move
//!
//! Several of the reasons below are written in terms of a context that binds
//! every effect whether a test uses one or not, because that is what the
//! corpus used to write. Every one of those sites now names only what the
//! function under test needs — four hundred and sixty-four rewritten in three
//! batches, then two hundred and forty-seven narrowed again once
//! `unused-context-bound` had removed the dead bounds keeping their bindings
//! alive — and the old module they were written against is gone.
//!
//! **Not one row of the table below moved.** The migration reached three
//! excluded files — `json/decoding.buri`, `json/encoding.buri` and
//! `proto/json.buri` — and none of them was excluded for a context: the
//! reasons were `json.decode`, `derivePrimJson` — now `ToJson::toJson` at a
//! primitive, the derive's leaf having landed — and an inexact `F64 -> I64`.
//! It reached two more in batch three, `numbers/floats.buri` and
//! `text/json.buri`, excluded for `core/math`'s transcendentals and for
//! `number.U32.toChar`; neither reason was ever about the testing context.
//! [`the_excluded_packages_are_excluded_for_the_stated_reason`] was re-run at
//! every step and still reported each of them. Three of the five are in the
//! set now, and none of them moved for a context: what let them in was the
//! inexact conversions landing.
//!
//! That is the honest report: the migration removed the pressure the
//! exclusions named, and no excluded file was waiting on it. The historical
//! reasons are left where they are — what a ledger records is why a file *was*
//! out — with a note beside the ones the migration has overtaken.
//!
//! # The narrowing pass, and the answer to the question this section asked
//!
//! The migration derived each *migrated* site's bindings from the compiler, so
//! those were minimal the day they were written. What it could not reach was
//! the contexts nobody migrated — the ones written by hand — and the bindings
//! a **dead bound** kept alive. `unused-context-bound`'s fix over the two
//! corpora settled both, in that order, because the second follows from the
//! first: `fn note<C: Allocator + Stdout>` whose body only prints forces
//! `Allocator: alloc()` into the context of every test that calls it.
//!
//! Fifteen dead bounds went, over three rounds (the rule has a fixed point and
//! reaching it takes as many passes as the call graph is deep), and **two
//! hundred and forty-seven contexts then shrank** — two hundred and thirty-nine
//! here and eight in `cli/tests/example` — dropping 251 bindings: 176 `Allocator`,
//! 72 `Watch` and 3 `Network`. Fifty-eight of them were reachable *only* after the
//! bounds went, measured by running the same sweep against the tree before
//! them.
//!
//! **The contexts the migration derived are almost exactly where it left
//! them**, which is the measurement that says its fixpoint was minimal rather
//! than merely settled. Of the six files that moved, three are `lib/ui`, a
//! package the migration never listed; `semantics/effects.buri` is one of the
//! two files it was told to hold; and `semantics/host_testing.buri` was
//! written by hand against `platform/effect/testing` rather than rewritten from a
//! world assembled for it — no commit in its history builds one. That leaves
//! `semantics/evaluation.buri`, which is migrated and dropped fifty-one
//! `Allocator`s: fifty of them are the dead bound on `note` and its nine
//! neighbours, which the migration could not have seen, and the fifty-first is
//! one binding it genuinely left behind, out of the four hundred and
//! sixty-four sites its three batches wrote here.
//!
//! **The table below is unchanged, and this time the question was live.**
//! Several exclusion reasons are written in terms of a context that
//! instantiates everything, and the three `lib/ui` files are the ones that
//! actually carried surplus bindings — 64 `Watch` between them.
//! [`the_excluded_packages_are_excluded_for_the_stated_reason`] still names what
//! each refusal names. #53 phase 6 retired two: `ui/theme.buri` and
//! `ui/tree.buri` are in the set now, because `markup()` is the headerless scene
//! document on both backends rather than HTML on one. `ui/tree.buri`'s one
//! `mount` block is split into `ui_mount/mount.buri`, which stays `Refused` for
//! `ui/node`'s WEB-only page mount. The graph, the reconciler, the CSS/theme
//! artifacts and the scene markup are all in the set.
//!
//! The half of this the corpus keeps for itself is
//! `language::conformance::no_conformance_context_asks_for_a_bound_it_does_not_use`:
//! this corpus is deliberately not lint-clean, and that one code is the one it
//! is held to zero over, because a dead bound put back here is contexts put
//! back everywhere that calls it.
//!
//! # The harness used to be the biggest exclusion, and it was never about the
//! backend
//!
//! Eleven files import `//lib/<package>`, and this compiled each one as a
//! snippet against the standard library **with no repository** — so the front
//! end refused them and eleven files' worth of conformance was invisible.
//! `cli/tests/conformance/REPO.buri` has been there all along;
//! [`repository`] opens it, and [`analyze`] compiles each file as a test source
//! of its own package, which is what it is. That alone moved
//! `codegen/equality.buri` and `codegen/tail_calls.buri` into the set with no
//! backend change at all, and it is what made the four `//lib/semantics` files
//! reachable enough to find what they *did* need.
//!
//! # What the backend gained to take the rest
//!
//!  * **`cli/runtime/lib.rs` §2.1, a `Result<T, E>` a runtime entry can
//!    answer** — the shape that was recorded as deferred twice over. The
//!    filesystem double's four methods are the first entries to use it, and
//!    they are what
//!    `semantics/effects.buri` and `semantics/evaluation.buri` were waiting
//!    for.
//!  * **`core/character`'s eight** (`cli/runtime/character.rs`), including
//!    `\p{L}` as a table this repository carries. `data/strings.buri`.
//!  * **`core/bytes`'s six** (`cli/runtime/bytes.rs`) — the UTF-8 pair and the
//!    four IEEE 754 byte-pattern entries. `crypto/sha256.buri`,
//!    `text/bytes.buri`, `proto/binary.buri` and `proto/failures.buri`.
//!
//! The exclusions are checked as well as stated:
//! [`the_excluded_packages_are_excluded_for_the_stated_reason`] compiles each
//! refused file and asserts the backend still refuses it. A package that
//! quietly becomes compilable is a failing test rather than a stale comment.
use crate::shard;
use crate::stencil_host::unavailable_reason as stencil_unavailable_reason;
use buri::build::buildfile::Platform;
use buri::build::workspace::Workspace;
use buri::compiler::backend::runtime_native::AVAILABLE;
use buri::compiler::backend::stencil::Stencil;
use buri::compiler::backend::{Backend, Options, Profile, Target};
use buri::compiler::driver;
use buri::compiler::middle::{self, monomorphize};
use buri::compiler::modules::Role;
use buri::diagnostics::{Diagnostics, SourceMap};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// One conformance file, and whether the native backend is expected to
/// compile it.
struct Case {
    /// `lib/<package>/test/<file>.buri`, relative to the corpus root.
    path: &'static str,
    /// `None` when the file is in the native set; `Some(..)` when it is not,
    /// and the reason is what a reader gets instead of a surprise.
    out: Option<Out>,
}

/// Why a file stays out.
///
/// One reason is left: the backend **refuses** the file and names what it has
/// no body for. Two others retired. `Costly` held `proto/binary.buri` while
/// `middle/rc.rs`'s `Scan::short_circuit` scanned its right operand twice; the
/// scan is linear now and the file is in the set. `Wrong` held a file the
/// backend compiled and ran but answered wrong — `ui/tree.buri` and
/// `ui/theme.buri` while `render(...).markup()` was HTML on one backend and the
/// scene document on the other; #53 phase 6 unified the format, `markup()` is
/// the headerless scene on both, and both files are in the shared set, so the
/// category has no members and is gone.
enum Out {
    /// **The backend refuses it**, and names what it has no body for.
    /// [`the_excluded_packages_are_excluded_for_the_stated_reason`] compiles
    /// each and asserts the refusal is still there.
    Refused(&'static str),
}

impl Out {
    fn why(&self) -> &'static str {
        match self {
            Out::Refused(why) => why,
        }
    }
}

const fn included(path: &'static str) -> Case {
    Case { path, out: None }
}

const fn excluded(path: &'static str, why: &'static str) -> Case {
    Case {
        path,
        out: Some(Out::Refused(why)),
    }
}

/// Every file in `cli/tests/conformance/lib`, in or out, with the reason.
///
/// The list is exhaustive by construction:
/// [`every_conformance_file_is_accounted_for`] walks the corpus and fails on
/// a file that is in neither column, so a package added next door cannot be
/// silently skipped here.
const PACKAGES: &[Case] = &[
    // -- in the native set --------------------------------------------
    //
    // `core/actor`'s whole surface, through the nine runtime entries that move
    // a Buri block by its two words. It is in rather than excluded because
    // every one of those entries is in both runtime tables, and the answers it
    // asserts are answers rather than timings.
    included("actor/counter.buri"),
    // What a message, a state and an answer may carry: a block whose element
    // occupies no bytes, a list, text outside the basic plane, a struct two
    // deep, and one actor's address as another actor's state. In for the same
    // reason, and with more of the boundary in it — each backend generates the
    // release and the copy walk for the concrete `T` itself.
    included("actor/payloads.buri"),
    // The same surface driven from inside `core/alloc::scoped`, which is where
    // the four values `core/actor` hands the runtime have to be copies made
    // outside every arena rather than blocks the scope is about to unmap. It is
    // a *native* case in the way `memory/copyout.buri` is: on JavaScript the
    // assertions are answers, and here they are answers plus the pages.
    included("actor/scoped.buri"),
    // `core/lazy`, whose whole claim on a native build is that it does
    // nothing: `middle::chunks` replaces every `load(f)` with `f` where there
    // is no second file to fetch. So this is the file that says the identity
    // holds here — a divergence would be the JavaScript run and this one
    // disagreeing about what `load` answers, which is exactly what a
    // conformance corpus is for.
    included("lazy/load.buri"),
    // `core/tasks`'s background half, through the six runtime entries that
    // hold a spawned task by its two words. In for `actor/counter.buri`'s
    // reason exactly — the entries are in both runtime tables, and every
    // assertion is a line of captured output rather than a timing.
    included("tasks/scope.buri"),
    // The edges around that promise: what a body may answer, a scope inside a
    // scope, a timer of no time and one a month long, and the three orders the
    // double schedules a spawn in. Answers and captured lines throughout.
    included("tasks/background.buri"),
    //
    // `core/buri/ast` and `core/codegen` are ordinary Buri over lists, strings
    // and tuples, with no host effect anywhere in them, so every assertion
    // here is an answer rather than something a platform decides. All seven
    // are in, and six of them were out for a backend limit rather than a
    // platform one: an `ast.Item` is 448 bytes and the stencil backend staged
    // a `[T]` element in a fixed 320 (buri-lang/buri#48). Every one of these
    // files holds a `[Item]`, because that is what a module is. The frame is
    // measured for the element its own loops stage now
    // (`jit.rs::staged`), so the room follows the type instead of the type
    // having to fit the room, and it costs a frame that stages nothing wide
    // nothing at all.
    //
    // `buri_ast/tokens.buri` was the exception that was already in: `tokenize`
    // answers a `[Token]`, whose element is a small enum, a `Str` and two
    // `Int`s, and nothing in that file builds a declaration. Running it here
    // is what said a lexer a generator depends on reads the same bytes under
    // both backends, spans and all; the other six say the same of the parser
    // and the printer.
    included("buri_ast/tokens.buri"),
    included("buri_ast/anchors.buri"),
    included("buri_ast/expressions.buri"),
    included("buri_ast/items.buri"),
    included("buri_ast/module.buri"),
    included("buri_ast/parsing.buri"),
    included("buri_ast/edges.buri"),
    included("buri_ast/reading.buri"),
    included("buri_ast/lexing.buri"),
    included("generators/wire.buri"),
    included("generators/failure.buri"),
    //
    // The `.proto` generator, ported to Buri. The reader is ordinary parsing
    // over `[Char]` and this backend compiles it; the emitter builds
    // `core/buri/ast` nodes, so it carries the same 448-byte `ast.Item` — and
    // three narrower ones — that kept `buri_ast/` out above, and it came in
    // with them.
    included("proto_schema/reading.buri"),
    included("proto_schema/refusals.buri"),
    included("proto_schema/edges.buri"),
    included("proto_schema/malformed.buri"),
    included("proto_gen/codecs.buri"),
    included("proto_gen/entry.buri"),
    included("proto_gen/failures.buri"),
    included("proto_gen/mapping.buri"),
    included("proto_gen/origins.buri"),
    included("proto_gen/scalars.buri"),
    included("proto_gen/wellknown.buri"),
    //
    // Five files, and between them they are `core/bits` entire,
    // `Checked`/`Wrapping`/`Saturating`/`Bounded` at every width including
    // 128, the bitwise and string codegen corpora, and `core/simd`.
    included("codegen/bitwise.buri"),
    included("mutual_imports/mutual.buri"),
    included("numbers/bits.buri"),
    included("numbers/integers.buri"),
    // `core/simd` turned out to need no vector intrinsic at all: it is
    // written in Buri over fixed-size tuples, and the only entries it
    // reaches outside the language are `math.squareRoot` and `math.absoluteFloat`.
    included("vectors/simd.buri"),
    // It used to be the only file that built a testing context and still
    // compiled, because the one it builds is `alloc` and that one reads no
    // state. The *stateful* half — a captured stream, a stdin, a clock, a
    // seeded generator, an environment, a filesystem — is in the archive now
    // (`cli/runtime/testing.rs`), which is what moved the four files below it
    // into this set.
    included("codegen/strings.buri"),
    // `core/alloc`'s three allocators, and the numbers the cost model
    // defines. This one is the payoff of a model that is *defined* rather
    // than measured: the assertions are integers written into the file, and
    // the JavaScript suite next door runs the identical file and gets the
    // identical integers. A backend that disagreed would be wrong, not
    // merely different.
    included("memory/allocators.buri"),
    // `core/alloc`'s scope, on the same terms: every effect forwarding through
    // a `Scoped<C>` and `Allocator` not forwarding are both claims about *who was
    // charged*, which is the defined model and so the same integers here as on
    // the JavaScript side. The arena's pages are the other half of the slice
    // and are asserted where they are visible — `cli/runtime/memory.rs`'s own
    // cases, through `buri_rt_heap_stats`.
    //
    // **Its `Listen` cases were the last thing this backend could not run.** An
    // acceptor that *invokes* a handler a wrapper rebuilt used to fault here,
    // and on the LLVM backend too: `middle/monomorphize.rs` retyped the handler
    // down to the implementation and rewrote the wrapper's own type on the way
    // past. It adapts the call instead now, and both of the forward's paths are
    // in the file. `agreement.rs`'s
    // `a_handler_a_wrapper_rebuilt_is_entered_on_every_backend` is the same
    // shape with no `core/alloc` in it at all.
    included("memory/scoped.buri"),
    included("memory/updates.buri"),
    // G5's half of the same slice: the value that *leaves* a scope. Every case
    // in it builds its answer out of blocks the program allocated — never a
    // literal, which is immortal and in no arena — and reads it after the
    // scope has ended, so on this backend a pointer that still named the
    // arena's mappings would be a read of unmapped memory rather than a wrong
    // string. That is why the file is worth running here and not only on the
    // reference backend, where the copy is the identity.
    included("memory/copyout.buri"),
    // What a closure may do to what it captured. Every case builds a list the
    // program grew — never a literal, which is immortal and can never be the
    // unique owner the in-place operations look for — hands it to a closure
    // that runs several times, and asserts the answers. The bug it pins was
    // the reference backend's alone, and this side is what says so: a rule
    // about who owns a capture is a rule `middle::rc` states once for every
    // backend, so the file is worth running where the lifted body reads it out
    // of an environment as well as where it does not.
    included("memory/captures.buri"),
    // What a `let` gives back. A destructuring pattern hands each position it
    // names to a binding and used to leave the ones it skips with no name at
    // all — and `middle::rc` releases a value through a name, so nothing
    // released those. On the reference backend the file only says the answers
    // are right, because a leaked block changes no answer; **this** is the
    // side the file is written for, where the heap check reads the skipped
    // position back as a block nobody gave back. It is the reproduction of the
    // thirteen `proto_schema/refusals.buri` leaked, and it is the reason
    // `KNOWN_LEAKS` is empty again.
    included("memory/discards.buri"),
    // A match arm's guard borrows what it reads. On the reference backend the
    // answers are simply right; this side is where a guard that released a heap
    // `Str` its fall-through arm still held read a freed block (issue #198).
    included("memory/guards.buri"),
    // A recursive struct's boxed field, updated and read: what a generated
    // protobuf message with a recursive map does.
    included("memory/boxes.buri"),
    // What `&&` and `||` keep alive for a right operand that may not run. The
    // heap check is the side that reads a local released early, twice or
    // never.
    included("memory/short_circuit.buri"),
    // It was excluded for `list.fold` until the backend grew the loop
    // over a closure, and
    // `the_excluded_packages_are_excluded_for_the_stated_reason` is what
    // said so on the day it stopped being true.
    included("canary/canary.buri"),
    // The two that the testing context and `list.sortBy` between them let in.
    // Both were excluded for a context that bound every effect whether a test
    // used it or not, and `calendar/date.buri` for `list.sortBy` as well.
    // `the_excluded_packages_are_excluded_for_the_stated_reason` is what said
    // so on the day each stopped being true.
    //
    // Neither builds one any more: both name `Allocator` alone. The reason above is
    // why each *was* out, and it is left standing because the reason a file was
    // excluded is the thing this ledger records — but the pressure it names is
    // gone from those files and from every other in the corpus.
    included("calendar/date.buri"),
    // `core/time`'s `Duration` beside the calendar it used to live in: pure
    // integer arithmetic, a hand-written `Show` over `str.format` and
    // `padStart`, and the test platform's clock — all of it surface this
    // backend already had, so the file was in from the day it was written.
    included("calendar/duration.buri"),
    // `time.secondsFloat` turns a count of seconds into nanoseconds, which is
    // a conversion whose source is a float — the shape that held five files
    // out until `emit.rs`'s `convert_checked` grew the other three arms SPEC
    // 6.2.1 names (buri-lang/buri#43).
    included("calendar/fractions.buri"),
    // RFC 3339, RFC 9110 dates and `Zoned`, on `calendar/date.buri`'s terms:
    // integer calendar arithmetic and `core/str`, with the clock appearing
    // nowhere. Every answer is a timestamp somebody else wrote down.
    included("calendar/timestamps.buri"),
    // `derive Flags`: a struct of `Bool`s stored as one word, in every place a
    // value lives, at every width, through `Show`, JSON and `Ordered`.
    included("collections/flags.buri"),
    // `core/indexset`: `derive Index` and the set of words over it, with
    // members at every word boundary and at the top of `U64`, and through
    // `Show`, JSON and `Hash`.
    included("collections/indexset.buri"),
    // It was the one file the backend compiled and got *wrong*, held out under
    // the retired `Wrong` reason until the day three premature-release defects
    // behind it were fixed: `middle/rc.rs`'s
    // deferred drops being flushed by a sibling and its consumed scrutinee
    // being dropped twice, and `middle/layout.rs` niching `Option<T>` on a
    // list pointer that is null whenever the list is empty — which is what
    // `pop` produces the moment it empties a side.
    included("collections/queue.buri"),
    // The four the closure surface's last six entries and `deriveArrayShow`
    // let in. `core/list` has no gap left after them: every key in `list.buri`
    // is either a row in the runtime table or a loop in the backend, so a file
    // that only wanted a list is now a file that compiles.
    //
    //  * `collections/map.buri` wanted `find` and `flatten`;
    //  * `data/lists.buri` wanted all six, and is the file the closure surface
    //    exists for;
    //  * `data/optionresult.buri` wanted `find` and `foldResult`;
    //  * `data/patterns.buri` wanted `deriveArrayShow`, which appends each
    //    element through the element's generated `show`.
    included("collections/map.buri"),
    // `core/orderedmap` and `core/orderedset` are ordinary Buri over a recursive enum,
    // which the backend boxes, and `core/list`'s splicing — so the file that
    // exercises them reaches nothing the four above do not, and is in the
    // native set from the day it was written.
    included("collections/orderedmap.buri"),
    // `core/heap` is the same kind of thing one more time: a recursive enum the
    // backend boxes, `push` onto a `[Tree<T>]`, and a fold over the pairs. It
    // reaches nothing `collections/orderedmap.buri` does not, so it is in from the
    // day it was written.
    included("collections/heap.buri"),
    // `core/set` and `core/orderedset`'s own file. Both are wrappers over the two
    // maps above, and `distinct` is a fold whose accumulator is a tuple — a
    // shape the backend already stages for `insertInto`'s `(Grown, Bool)`.
    included("collections/sets.buri"),
    included("data/lists.buri"),
    // The same combinators with a step that **waits**, which is a native case
    // in the way `actor/counter.buri` is: on JavaScript the file is about the
    // `await` the combinator now puts around its step, and here it is about
    // the answer being the same without one. A `*Ctx` step reaching
    // `sendMessage` is `core/list`'s open-coded loops and the closure
    // trampoline both calling into `core/actor`'s runtime entries, and those
    // are in both tables already.
    included("data/steps.buri"),
    // `core/order`'s combinators and comparison on `[T]`. Every one of them is
    // ordinary Buri over a function value, and the file's `sortBy` and
    // `[T].compare` are what `data/lists.buri` and `codegen/ordering.buri`
    // already reach — so it is in the native set from the day it was written,
    // and the `NaN` cases are the reason it is worth running here: `totalFloat`
    // is a claim about IEEE comparison on both backends.
    included("data/ordering.buri"),
    // The assertions that pass, which is the half a conformance suite can
    // make of `core/testing/assert`. It reaches `report` and `failWith`, both
    // of which this backend has, and the failing half is
    // `cli/tests/failing/assertion_kinds` on the reference backend.
    included("data/assertions.buri"),
    // `core/testing/check`, whose whole surface is ordinary Buri over a
    // function value and `core/random`'s `Generator`: a generator is a closure this
    // backend already returns from a function, and the counterexample it
    // reports goes through `assert.none`, which is `failExpected` — the same
    // door `data/assertions.buri` uses. The draws are the point of running it
    // here: a seeded sequence that came out differently under two backends
    // would make every property test unreplayable, and this file pins the
    // numbers.
    included("data/properties.buri"),
    // `core/testing/statemachine`, bounded BFS over a flat node list and
    // `core/set` reporting failures through `core/testing/assert`. Pure Buri
    // with no backend-specific entries.
    included("data/statemachine.buri"),
    included("data/optionresult.buri"),
    included("data/patterns.buri"),
    // `core/character`'s eight, which used to be excluded as "a
    // General_Category table Rust does not expose". It still is not one Rust
    // exposes; `cli/runtime/character.rs` carries it, generated from the
    // engine the JavaScript backend runs on, and says so.
    included("data/strings.buri"),
    // `core/character`'s classifiers and `core/str`'s Unicode four, whose tables are
    // *Buri* — string literals `unicode_tables.py` writes into `character.buri` and
    // `str.buri` — so nothing here asks the backend for anything the string and
    // list entries did not already answer.
    included("data/characters.buri"),
    included("data/unicode.buri"),
    // `core/character`'s eight, which used to be "a General Category table
    // Rust does not expose" and now is `cli/runtime/character.rs` — a table
    // this repository carries, generated from the engine the JavaScript
    // backend runs on.
    // The two that cost nothing but opening the repository this corpus has
    // always been. They were excluded for `imports //lib/codegen`, which was
    // never a statement about the backend — see [`repository`].
    included("codegen/equality.buri"),
    // The other half of what a derived conformance means, and the file that
    // `deriveArrayCompare` landing made runnable: `derive Ordered` where the field
    // is a `[T]` used to be a program the front end accepted and this backend
    // refused by name (buri-lang/buri#27). Its element types are the three that
    // reach different leaves — a scalar, a `Str` and a struct — so it is also
    // the check that the derived order and `Str.compare` agree.
    included("codegen/ordering.buri"),
    included("codegen/tail_calls.buri"),
    // The four `//lib/semantics` files. Two of them reach the filesystem
    // double's methods and were waiting on `cli/runtime/lib.rs` §2.1 — the
    // `Result<T, E>` shape — as well as on the repository; the other two built
    // a context binding a filesystem whether a test read a file or not.
    included("semantics/effects.buri"),
    included("semantics/evaluation.buri"),
    included("semantics/lambdas.buri"),
    included("semantics/traits.buri"),
    // `Either.Right(1)` names neither `Left`'s type nor a value of it, and the
    // fourth file is full of that shape. It was excluded while such a parameter
    // stayed a free inference variable, which no backend has a layout for;
    // `Subst::default_unconstrained` makes it `()`.
    included("semantics/generics.buri"),
    // The fifth: which positions of a type constructor hand a value back
    // (SPEC 10.2). It reaches nothing the four above do not — a test context,
    // `list.mapCtx`, `[Str].join` and `str.format` — so it is in the
    // native set from the day it was written.
    included("semantics/variance.buri"),
    // The sixth: a field a literal leaves out is an explicit `.None` by the
    // time either backend sees it, which is the claim this file is here to put
    // to the native one as well as to the reference one (SPEC 5.6).
    included("semantics/elision.buri"),
    // The seventh: a literal that leaves its type name out is the same
    // `StructLit` node by the time either backend sees it — the head is read
    // by the checker and never reaches a backend — so this file is here to say
    // that out loud on the native one too.
    included("semantics/anonymous.buri"),
    // The eighth: `platform/effect/testing`'s ten doubles. Seven of them are handles
    // over `cli/runtime/testing.rs`'s table; `TestAllocator` is the two
    // instructions both backends open-code, and `TestNetwork` and `TestProcess` are
    // Buri bodies with no row at all. So the file reaches nothing the archive
    // did not already have. It is here rather than folded into `effects.buri`
    // because the two ask different questions: `effects.buri` is about contexts
    // and `host_testing.buri` is about the doubles a context binds.
    included("semantics/host_testing.buri"),
    // The ninth: `Request` and `Response`, the two types `Network.fetch` speaks in.
    // No `Network` call in it reaches the network — a fresh `net()` refuses and the rest
    // is construction — so what this proves natively is the *shape*: a struct
    // holding a `[Header]` and a `[U8]`, its derived `Equal` and `Show`, and the
    // `core/bytes` pair underneath the text constructors.
    included("semantics/http.buri"),
    // The tenth: an enum reached through a namespace import. The alias is
    // resolved away by the checker, so what reaches a backend is the same
    // variant construction and the same decision tree as any other file here —
    // which is the point. If the native set ever disagreed with the reference
    // one on `ns.Enum.Variant`, the disagreement would be about the spelling
    // rather than about the value, and no backend gets to see the spelling.
    included("semantics/namespaces.buri"),
    // A `Bool` from a comparison, branched on after other work or in another
    // function. The stencil backend once redid the comparison at the branch,
    // from operands that work had overwritten (buri-lang/buri#297).
    included("semantics/conditions.buri"),
    // An arm after a guarded one, reached when the guard fails.
    included("semantics/reachability.buri"),
    // A plain string beside a template in a match, an `if` or an array.
    included("semantics/template_joins.buri"),
    // Types that hold themselves through an `Option`, a later enum and a
    // list, built and taken apart.
    included("semantics/values.buri"),
    // Generic functions handed a context, or any value, they never read: one
    // answer at every context, effects in order, and every value released.
    included("semantics/handed_on.buri"),
    // `core/cli`, driven end to end through `run` — which means the
    // environment double, two captured streams, and a handler reached through
    // a `fn(C, Arguments)` stored in a struct field. Nothing in it is an
    // intrinsic: the parse is Buri over `[Str]`, `Map` and `Set`, and the help
    // pages are `str.format` and `padEnd`. It is in the native set for
    // `semantics/host_testing.buri`'s reason — the doubles are the archive's
    // table — plus one of its own: a closure called through a struct field,
    // which a command's `run` is.
    included("cli/arguments.buri"),
    // Every conversion SPEC 6.2.1 defines, in one file, and it is the file the
    // inexact ones were written against: a float source with `NaN`, the
    // infinities and a fractional value to answer for, `U32 -> Char` where the
    // target is a set of scalar values rather than a range, `F64 -> F32`, and
    // the integer narrowings that were compiled all along. Every `.Err` in it
    // is a `RangeError`, which is two `Str`s the backend builds — the value
    // rendered and the target named — so this is also the file that says the
    // two backends render a refused value the same way.
    included("numbers/conversions.buri"),
    // -- out: the backend has no body for what they reach ---------------
    //
    // Every one of these is reported by `Backend::missing_intrinsics`
    // before a byte of code is generated, which is what that hook is for,
    // and `the_excluded_packages_are_excluded_for_the_stated_reason`
    // checks that the reason is still true.
    // `json.decode` gets its body from `middle::derives`, a decoder per type
    // (buri-lang/buri#279).
    included("json/decoding.buri"),
    // `ToJson::toJson` called on a primitive itself gets `derivePrimJson` as
    // its body, the leaf a derived `ToJson` reaches at the same field.
    included("json/encoding.buri"),
    // Trailing commas, surrogate pairs and where a number's sign may go.
    included("json/parsing.buri"),
    // `core/bytes` and `character.toDigit` are emitted now, and this file needs
    // nothing else.
    included("proto/failures.buri"),
    // Held out as `Out::Costly` until `middle/rc.rs`'s `Scan::short_circuit`
    // stopped scanning its right operand twice. It compiled and all
    // twenty-nine blocks passed the whole time; what it cost was the 2ⁿ that
    // cost bought over the `&&` chain `middle/derives.rs`'s `eq_fields`
    // right-nests, one link per field of a generated message. About 280
    // seconds then, about three now.
    included("proto/binary.buri"),
    // The proto3 JSON mapping. Held out for `number.F64.toI64` — a JSON number
    // reaches a generated decoder as an `F64` and every integer field converts
    // — which is buri-lang/buri#43 exactly, and
    // `cli/tests/repositories/proto/json_codec_natively` is that issue's own
    // repository under `buri test`. Its repeated fields are also what found
    // `rc.rs`'s `x?.method(…)` leak: the list a `?` unwrapped and handed to a
    // borrowing loop had nobody to release it.
    included("proto/json.buri"),
    // The exact bytes of nested, repeated and packed fields, and the offsets
    // errors inside a nested message report (buri-lang/buri#254).
    included("proto/wire.buri"),
    // NaN, the infinities and the 64-bit extremes in proto3 JSON.
    included("proto/json_numbers.buri"),
    // The well-known types at their defaults, and on input that ends early.
    included("proto/known_types.buri"),
    // `map<K, V>` fields, as `OrderedMap<K, V>`.
    included("proto/maps.buri"),
    // The well-known types and their JSON.
    included("proto/wellknown.buri"),
    // Truncated and malformed input at each place the codecs read.
    included("proto/edges.buri"),
    // The same types declared in a schema of one's own, with explicit presence
    // (buri-lang/buri#268).
    included("proto_presence/explicit.buri"),
    // `core/bytes`'s six intrinsics — the UTF-8 pair and the four IEEE 754
    // byte-pattern entries — are `cli/runtime/bytes.rs` now, which is the one
    // surface each of these two was waiting for.
    included("crypto/sha256.buri"),
    // SHA-512, HMAC-SHA-512 and SHA-1, on `crypto/sha256.buri`'s terms exactly:
    // ordinary Buri over wrapping arithmetic, two shifts standing in for a
    // rotate, and tail recursion, with every answer a digest NIST published. The
    // width is what it adds — `U64` arithmetic and a 128-byte block — and that
    // is a claim about both backends rather than about one.
    included("crypto/sha512.buri"),
    // `core/hash` — FNV-1a, CRC-32C and SipHash-2-4 against their published
    // vectors. Native on the same terms `crypto/sha256.buri` is: ordinary Buri
    // over U32 and U64 wrapping arithmetic, the two shifts and tail recursion,
    // reaching no host, with every answer a number somebody else published.
    included("checksum/checksum.buri"),
    // The seeded `Entropy` double and the two doors onto it. Native from the
    // day it landed: `TestEntropy` shares `Slot::Rand` with `TestRandom` in
    // `cli/runtime/testing.rs`, so the sequence this file writes down is the
    // one both backends draw.
    included("crypto/entropy.buri"),
    // `seal`, `open` and the three signature checks: `cli/runtime/crypto.rs`
    // through `ring`, held to the same RFC and Wycheproof vectors `runtime.js` is.
    included("crypto/rs256_wycheproof.buri"),
    included("crypto/seal.buri"),
    included("crypto/signatures.buri"),
    // `Generator`, which is ordinary Buri and reaches no host: U64 wrapping
    // arithmetic, shifts, tail recursion and a tuple returned from every
    // method. It is on the native set from the day it landed for the reason
    // `crypto/sha256.buri` is — a second implementation of an algorithm both
    // backends have to agree about, with every answer written into the file.
    included("random/gen.buri"),
    // The three draws from a list. Ordinary Buri over `[T]` and `core/orderedmap`,
    // reaching no host: `nextShuffle` is Fisher-Yates over the tree, and the
    // two doors are one algorithm. In for `random/gen.buri`'s reason — a
    // sequence both backends have to agree about, with every property written
    // into the file.
    included("random/draws.buri"),
    // `nextGaussian` is the polar method, which reaches `math.ln`; it came in
    // with `core/math`'s transcendentals (#331).
    included("random/gaussian.buri"),
    // `core/bigint` and `core/decimal`: pure Buri over `Int` and `[Int]`, with
    // no host anywhere in either. Every answer in both files is a number
    // somebody else published — known factorials, powers, modular
    // exponentiations, and the rounding a column of money wants — which is
    // `crypto/sha256.buri`'s reason for being in the native set.
    included("bignum/bigint.buri"),
    included("bignum/decimal.buri"),
    // A `BigInt` is a sign and a `[Int]`, so its derived `Hash` is a
    // `deriveArrayHash` loop.
    included("bignum/hashing.buri"),
    // `F32x4.toInt`, which truncates a `Float` into an `Int`. A conversion
    // whose source is a float, so it came in with the other four.
    included("vectors/convert.buri"),
    // `core/uuid`, over the two seeded doubles. Native on `crypto/entropy.buri`'s
    // terms — `TestEntropy` and `TestClock` are both `cli/runtime/testing.rs`
    // slots, so the identifiers this file writes down are the ones both backends
    // mint — plus sixteen-element array literals and a derived `Hash` over a
    // `[U8]`, neither of which needed anything new.
    included("uuid/uuid.buri"),
    // `core/secret`: a struct of one field and a hand-written `Show`, so
    // nothing in it needs more than `core/crypto`'s HMAC already does.
    included("secret/secret.buri"),
    // `derive Hash for Uuid;` over a `[U8]` field, a `deriveArrayHash` loop.
    included("uuid/hashing.buri"),
    // Both variants of an `Option` and a `Result` over each held type, so the
    // derived `Equal`, `Hash`, `Ordered` and `Show` each backend generates
    // per instantiation answer alike on every one of them.
    included("variants/variants.buri"),
    included("variants/stdlib.buri"),
    included("text/bytes.buri"),
    // Hexadecimal across four modules — `character.fromDigit`, `number.toHex`,
    // `str.toRadix` and `core/bytes`' pair. Every conversion in it is exact, so
    // none of it meets the `Result<T, RangeError>` shape that holds
    // `numbers/conversions.buri` out.
    included("text/hex.buri"),
    // `core/path` is pure string work over a `Str` the module normalized once,
    // so it reaches nothing but `core/str` and `core/list` and needed nothing
    // from either backend. It is in the corpus rather than beside `core/fs`'s
    // blocks for that reason: a path is not a filesystem.
    included("text/path.buri"),
    // `core/csv` is pure string work: a character at a time through a tail
    // call, `str.fromChars` and `[T].push`. It reaches no host and no shape the
    // three files above do not, so it is native from the day it landed.
    included("csv/csv.buri"),
    // `core/compression` is DEFLATE and gzip written in Buri: bit shifts, two
    // sorts, tail recursion and `[U8].push`. Every vector in it was written by
    // zlib, so a divergence between the two backends would be one of them
    // disagreeing with the format rather than with the other.
    included("compression/deflate.buri"),
    // `core/net/http`'s hand-written half: repeated header fields, cookies,
    // form bodies, status lines and content types, and the bound a `Request`
    // carries. All of it is string work over two structs and reaches no host,
    // which is why it is here rather than beside `semantics/http.buri`.
    included("http/messages.buri"),
    // `core/net/tcp` against `platform/effect/testing`'s `tcp()` double, which opens
    // no socket: seven runtime entries in both tables and a `[TcpCall]` coming
    // back through one of them. The socket half is `e2e`'s
    // `a_native_binary_speaks_over_a_socket_it_dialled`, which is a whole
    // program against a real loopback peer.
    included("tcp/stream.buri"),
    // `core/net/url` is the same: percent-encoding over `[Char]`, RFC 3986's
    // reference resolution over string views, and a six-field struct that
    // derives `Equal` and `Show`. No effect, and nothing on either backend to
    // disagree about but the answers.
    included("url/url.buri"),
    // The four packages the filesystem, the environment, a child process and
    // the two whole-input readers brought with them. Every one of them is in
    // for `semantics/host_testing.buri`'s reason: the doubles are rows in the
    // archive's own table, so what a block asserts here is what the archive
    // answers rather than what the machine running the suite holds. Nothing in
    // the four reaches a real file, a real environment or a real process —
    // `native::e2e` is where those are, and it is where the answers that vary
    // by machine belong.
    included("filesystem/fs.buri"),
    included("filesystem/parents.buri"),
    included("filesystem/rename.buri"),
    included("environment/env.buri"),
    included("process/process.buri"),
    included("streams/io.buri"),
    included("numbers/floats.buri"),
    // `core/math`'s `INFINITY`, `NEG_INFINITY` and `NAN`, split out of the file
    // above precisely so that both backends read them. A named constant being
    // the same value on JavaScript and here is the whole argument for defining
    // the three as IEEE-754 divisions instead of as `1.0e400`, and an argument
    // no run of the reference backend alone can make. Nothing in it reaches a
    // transcendental: it is division by zero, `signum`, the three classifiers,
    // `squareRoot`, `floor`, `ceiling`, `absoluteFloat` and rendering, each of them exact.
    included("numbers/special_floats.buri"),
    // `core/math`'s transcendentals, fdlibm's in both `cli/runtime/math.rs`
    // and `runtime.js`, so every value is the same bits on each backend.
    included("numbers/transcendentals.buri"),
    // `compare`'s total order at a float (#272), which each backend spells on
    // its own: the method, a derived `Ordered` over a float field, and an
    // operator behind an `Ordered` bound. All of it is exact.
    included("numbers/float_order.buri"),
    // `core/json`'s unescaping reaches `number.U32.toChar` — an *inexact*
    // conversion, because not every `U32` is a Unicode scalar value — and that
    // one call was the whole of what held this file out.
    included("text/json.buri"),
    // The two below are excluded for a reason no later wave of this backend
    // retires: the reactive graph is a *runtime* — a mutable dependency graph
    // with a scheduler — and it lives in the JavaScript runtime alone. There
    // is no `cli/runtime/*.rs` for `$ui_*`, and until a native target renders
    // anything there is nothing for one to be right about.
    // The reactive graph, natively. `cli/runtime/ui.rs` is the graph and
    // `Extra::Compute` is the boundary: a memo's and a watcher's body is a
    // Buri closure the runtime keeps and calls back into long after the call
    // that handed it over, which is the one shape neither backend generated.
    // Its two neighbours below stay out, and for a reason no wave retires:
    // they are the *document*.
    included("ui/reactivity.buri"),
    // #332's four proposal drawings, rendered with no browser. `BUILD.buri`
    // lists it too, so `buri test` runs it on JavaScript.
    included("ui/drawings.buri"),
    // The handlers a headless interaction runs: `onFocus` as the focus moves
    // and `onHover` as the pointer does. `BUILD.buri` lists it too.
    included("ui/handlers.buri"),
    // What the caret keys do in a text field: the arrows, Home and End.
    // `BUILD.buri` lists it too.
    included("ui/caret.buri"),
    // What a browser does with a value a field or a slider can't hold, and a
    // form holding an address that isn't one. `BUILD.buri` lists it too.
    included("ui/constraints.buri"),
    // Where the focus goes when a dialog shuts: back to the element that had
    // it before the dialog opened. `BUILD.buri` lists it too.
    included("ui/dialogs.buri"),
    // What a disabled control refuses, control by control: the focus order,
    // a `hasFocus` write, a flip, a fill and a key. `BUILD.buri` lists it too.
    included("ui/disabled.buri"),
    // The keys a browser handles by itself: Escape shuts a dialog, Enter and
    // Space press a button, arrows move a radio group or a slider, Enter
    // submits a form. `BUILD.buri` lists it too.
    included("ui/keys.buri"),
    // What a reader hears each element called, in `spoken()` and `markup()`.
    // `BUILD.buri` lists it too.
    included("ui/names.buri"),
    // The native renderer's static half (#53): `render`/`markup`/`text`/`count`
    // over trees with no reactivity, pinned byte-for-byte to the headerless
    // `describe`. `BUILD.buri` lists it too, so `buri test` runs it on
    // JavaScript.
    included("ui/render.buri"),
    // The native renderer's reactive half (#53, phase 3): a leaf prop patches
    // the element it was rendered into, and `computed`/`choose` rebuild their
    // subtree with a fresh identity and dispose what the previous build made.
    // Unlike its neighbour above it runs on **both** backends — every block
    // reads the reconciled document through `identity`/`text`/`count` and an
    // effect log, never `markup()`, whose format is phase 6's to unify — so it
    // is in `BUILD.buri`'s `sources` for the JavaScript run and here for this
    // one, one file asserting the same reconciler on two renderers.
    included("ui/reactive.buri"),
    // The native renderer's CSS/theme artifacts (#53, phase 5): `stylesheet` is
    // the compiler's extracted sheet, and `install`/`variables` are the `:root`
    // block `ui/theme` resolves — a switching theme re-read after its signal
    // flips. Like its neighbour it runs on **both** backends: every assertion
    // reads one of those strings, never `markup()`, so it is in `BUILD.buri`'s
    // `sources` for the JavaScript run and here for this one.
    // `Style` as an ordinary enum: matched, passed around, compared and shown
    // as the source wrote it, and extracted only where a node is given it.
    included("ui/style_values.buri"),
    included("ui/styling.buri"),
    // The render suite's body (#53 phase 6): `render`/`markup`/`text`/`count`/
    // `identity`/`press`/`fill`/`flip`/`submit` over the scene document both
    // backends now write, byte for byte. It runs on both — `BUILD.buri`'s
    // `sources` for the default (native) run and this driver beside it, compared
    // by `native::differential`. The one block that reached `ui/node`'s real
    // page `mount` is split into `ui_mount/mount.buri`, which stays JS-only.
    included("ui/tree.buri"),
    // The native renderer's theme artifacts and its scene markup (#53 phase 6):
    // `install`/`variables`/`stylesheet` were already native (phase 5), and now
    // `markup()` is the headerless scene document on both backends rather than
    // HTML, so every block agrees. It runs on both — `BUILD.buri`'s `sources`
    // for the JavaScript run and this driver for the native one.
    included("ui/theme.buri"),
    // `platform/effect`'s scheduler (#125) under `headless()`: `after` and
    // `cancel` on the virtual clock `elapse` drives, which both backends have
    // since #256.
    included("ui/timers.buri"),
    excluded(
        "ui_mount/mount.buri",
        "`ui/node`'s `mount` — the real page mount, a live document a browser \
             owns, WEB-only with none on this side to render into. It is the one \
             block of the render suite that reaches `mount` rather than the \
             test-only `render`; #53 phase 6 split it here so `ui/tree.buri` can \
             run on both backends, and it keeps `backends: [JS]`",
    ),
    excluded(
        "web/document.buri",
        "`ui/web`'s `render` and `shell`, which are the same document one \
             level along: a tree rendered to HTML for a worker to send. A \
             website is built for `web` and a worker platform, both of them on \
             the `JS` backend, so there is no native artifact for this to be \
             the answer of",
    ),
    // The router beside it, and *in* the set: `navigate` and `replace` are
    // ordinary Buri over the graph — a write to the cell `route` wraps, with
    // the history entry the browser keeps behind an effect method the headless
    // address bar implements in Buri too. Nothing here is a document, so the
    // one thing that could hold it out is absent.
    included("web/routing.buri"),
    // A route link followed, and opened in a new tab, in the headless scene
    // `render` builds on both backends: no worker and no HTML document.
    included("web/follow.buri"),
    // `web/clipboard/testing`'s clipboard is ordinary Buri, so a native test
    // of a copy button runs it as a page's does.
    included("web/clipboard.buri"),
    // So is `web/timezone/testing`'s zone.
    included("web/timezone.buri"),
    excluded(
        "web_unstyled/document.buri",
        "`ui/web`'s `shell` around a body written by hand, for `web/document.buri`'s \
             reason: a website is built for `web` and a worker platform, both of \
             them on the `JS` backend",
    ),
];

/// Why this host cannot build and run a native artifact, or `None`.
///
/// The host question belongs to `stencil_host::unavailable_reason`, which is "this
/// host has a stencil library and an entry point to put in front of it"
/// answered as a sentence — so this suite runs unchanged wherever the backend
/// does, and says which half is missing where it does not.
pub(crate) fn skip_reason() -> Option<String> {
    if !AVAILABLE {
        return Some(String::from(
            "this toolchain carries no native runtime archive",
        ));
    }
    stencil_unavailable_reason()
}

/// Whether this host can build and run a native artifact. Where it cannot,
/// the test fails with the reason (`harness/ci.rs`): a host that ran none of
/// the corpus must not report the same passing tests as one that ran it all.
fn supported() -> bool {
    match skip_reason() {
        Some(why) => !crate::ci::missing("native conformance", &why),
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

fn corpus() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/conformance/lib")
}

/// The conformance corpus **as the repository it is**, opened once per process.
///
/// `cli/tests/conformance/REPO.buri` has been there all along; this harness
/// simply never opened it, and compiled each file as a snippet against the
/// standard library with no repository. Eleven files import `//lib/<package>`,
/// so the *front end* refused them — a limit of the harness that said nothing
/// about the backend, and the single largest reason a conformance file was not
/// running natively.
///
/// [`driver::analyze_snippet_on`] takes a workspace and the package the text
/// stands in for, which is exactly what a test source of that package is. The
/// text still comes from the string this harness read rather than from the
/// loader, because [`the_native_set_can_fail`] edits one assertion and
/// recompiles, and a file re-read from disk would silently undo that.
fn repository() -> Option<&'static Workspace> {
    crate::shared::conformance_repository()
}

/// One conformance file, loaded and checked as a test source of its own
/// package.
///
/// `case_path` is `semantics/effects.buri`, and the package is `lib/semantics`
/// — the same split [`read`] makes, for the same reason.
fn analyze(case_path: &str, source: &str, map: &mut SourceMap) -> driver::Analysis {
    let repository = repository();
    let package = repository.and_then(|w| {
        let (package, _) = case_path.split_once('/')?;
        w.package_by_path(&format!("lib/{package}"))
    });
    let mut cache = buri::parsing::parser::Cache::new();
    driver::analyze_snippet_on(
        repository,
        package,
        map,
        &mut cache,
        "main",
        source,
        Role::TestSource,
        None,
    )
}

/// What compiling one conformance file as a test binary produced.
#[derive(Clone)]
pub(crate) enum Built {
    /// The executable, and how many `test` declarations it holds.
    Linked(PathBuf, usize),
    /// The **front end** refused it, with its first errors. A failure for
    /// every caller: a corpus file the front end refuses is a broken corpus
    /// file, and [`the_native_set_passes`] and `differential.rs` both say so.
    FrontEnd(String),
    /// The **backend** refused it, or is missing an intrinsic. A failure for a
    /// file in the native set; for one outside it, the gap [`PACKAGES`]
    /// excludes it for — `differential.rs` takes the second reading and
    /// [`the_native_set_passes`] the first.
    Unsupported(String),
}

impl Built {
    /// The verdict file [`linked_for_the_run`] leaves beside a build.
    fn written(&self) -> String {
        match self {
            Built::Linked(_, blocks) => format!("linked {blocks}"),
            Built::FrontEnd(why) => format!("front end {why}"),
            Built::Unsupported(why) => format!("unsupported {why}"),
        }
    }

    /// [`Built::written`] read back, for the build in `dir`.
    fn read(said: &str, dir: &Path) -> Built {
        if let Some(blocks) = said.strip_prefix("linked ") {
            return Built::Linked(dir.join("program"), blocks.parse().unwrap());
        }
        if let Some(why) = said.strip_prefix("unsupported ") {
            return Built::Unsupported(why.to_string());
        }
        let why = said
            .strip_prefix("front end ")
            .unwrap_or_else(|| panic!("{} is not a verdict", dir.display()));
        Built::FrontEnd(why.to_string())
    }
}

/// Compile one conformance file as a **test binary**, link it, and answer
/// where the executable is and how many `test` declarations it holds.
///
/// **Memoized on the source text**, which is what lets the corpus be walked
/// more than once for the price of one: [`the_native_set_passes`] asks for the
/// verdict and `differential.rs` asks the same binary a second question, and a
/// compile-and-link of the corpus is twenty seconds. The *source* is the key
/// rather than the path because [`the_native_set_can_fail`] edits one
/// assertion and recompiles, and a cache keyed by name would hand it the
/// binary it is trying to break.
///
/// **And shared by the whole run.** nextest runs every test in a process of
/// its own, so a memo in this process would build the corpus once per shard
/// that asks. [`linked_for_the_run`] keeps one build per source on disk for
/// the run instead.
pub(crate) fn linked(name: &str, source: &str) -> Built {
    static BUILT: OnceLock<std::sync::Mutex<HashMap<(String, String), Built>>> = OnceLock::new();
    let cache = BUILT.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    let key = (name.to_string(), source.to_string());
    if let Some(hit) = cache.lock().unwrap().get(&key) {
        return hit.clone();
    }
    let built = linked_for_the_run(name, source);
    cache.lock().unwrap().insert(key, built.clone());
    built
}

/// One build per source per test run, in a directory named for both
/// (`sweep::run_name`), the way `shared::runtime_archive` is one archive per
/// run.
///
/// The first process to take the directory's lock builds and writes its
/// verdict beside the binary; every later one waits for the lock and reads the
/// verdict. A build that panics leaves no verdict, so the next one to ask
/// builds again and panics with the same message.
fn linked_for_the_run(name: &str, source: &str) -> Built {
    use std::hash::{Hash, Hasher};
    crate::sweep::once();
    // The same binary in every process, so the same hash for the same source.
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (name, source, Build::chosen().label()).hash(&mut hasher);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("native-linked-{}", crate::sweep::run_name()))
        .join(format!(
            "{}-{:016x}",
            name.replace('/', "-"),
            hasher.finish()
        ));
    std::fs::create_dir_all(&dir).unwrap();
    let lock = std::fs::File::options()
        .create(true)
        .append(true)
        .open(dir.join("lock"))
        .unwrap();
    lock.lock().unwrap();
    let verdict = dir.join("verdict");
    if let Ok(said) = std::fs::read_to_string(&verdict) {
        return Built::read(&said, &dir);
    }
    let built = build(name, source, &dir);
    std::fs::write(&verdict, built.written()).unwrap();
    built
}

/// The reason [`PACKAGES`] gives for keeping `path` out of the native set,
/// or `None` for a file in the set or not in the corpus.
pub(crate) fn excluded_because(path: &str) -> Option<&'static str> {
    PACKAGES
        .iter()
        .find(|c| c.path == path)
        .and_then(|c| c.out.as_ref())
        .map(Out::why)
}

/// The packages with a file out of the native set, which a whole-corpus
/// `buri test` leaves on JavaScript.
pub(crate) fn javascript_only_packages() -> std::collections::BTreeSet<&'static str> {
    PACKAGES
        .iter()
        .filter(|c| c.out.is_some())
        .filter_map(|c| c.path.split('/').next())
        .collect()
}

/// What the native set is built with: the development backend, unless
/// `BURI_CONFORMANCE_BUILD` names `llvm-debug` or `llvm-release`, the memcheck
/// job's other two builds (cli/tests/README.md).
#[derive(Clone, Copy)]
pub(crate) enum Build {
    Stencil,
    LlvmDebug,
    LlvmRelease,
}

impl Build {
    pub(crate) fn chosen() -> Build {
        match std::env::var("BURI_CONFORMANCE_BUILD").as_deref() {
            Err(_) | Ok("" | "stencil") => Build::Stencil,
            Ok("llvm-debug") => Build::LlvmDebug,
            Ok("llvm-release") => Build::LlvmRelease,
            Ok(other) => panic!(
                "BURI_CONFORMANCE_BUILD={other}: expected `stencil`, `llvm-debug` or `llvm-release`"
            ),
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Build::Stencil => "stencil debug",
            Build::LlvmDebug => "llvm debug",
            Build::LlvmRelease => "llvm release",
        }
    }

    fn profile(self) -> Profile {
        match self {
            Build::LlvmRelease => Profile::Release,
            Build::Stencil | Build::LlvmDebug => Profile::Debug,
        }
    }

    fn backend(self) -> Box<dyn Backend> {
        match self {
            Build::Stencil => Box::new(Stencil::default()),
            Build::LlvmDebug | Build::LlvmRelease => crate::agreement::llvm(self.label()),
        }
    }
}

/// [`linked`] without the memo, which is where the work is, into `dir`.
fn build(name: &str, source: &str, dir: &Path) -> Built {
    let mut map = SourceMap::new();
    let analysis = analyze(name, source, &mut map);
    if analysis.diagnostics.has_errors() {
        return Built::FrontEnd(front_end_errors(&analysis.diagnostics));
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
        return Built::Unsupported(String::from("monomorphization failed"));
    }
    // The extracted sheet, taken here where it is still a value on the program,
    // the way `commands::test` takes it before the link. It is written beside
    // the binary below, where the runtime's `stylesheet()` looks for it.
    let sheet = program.stylesheet.clone();
    middle::use_runtime_seeks(&mut program, false);
    middle::run(&mut program, &middle::Options::default());
    middle::native(&mut program);
    let blocks = program.roots.tests().len();

    let target = Target {
        platform: host_platform(),
        arch: None,
    };
    let build = Build::chosen();
    let opts = Options {
        profile: build.profile(),
        target,
    };
    let mut backend = build.backend();
    let missing = backend.missing_intrinsics(&program, &analysis.checked.tables);
    if !missing.is_empty() {
        return Built::Unsupported(format!("the backend is missing {missing:?}"));
    }
    let units = match backend.emit(&program, &analysis.checked.tables, &opts) {
        Ok(units) => units,
        Err(d) => {
            return Built::Unsupported(format!(
                "the backend refused the program: {:?}",
                d.items
                    .iter()
                    .map(|i| i.message.clone())
                    .collect::<Vec<_>>()
            ))
        }
    };

    let mut objects = Vec::new();
    for unit in &units {
        let path = dir.join(&unit.name);
        std::fs::write(&path, &unit.bytes).unwrap();
        objects.push(path);
    }
    let binary = dir.join("program");
    // The extracted sheet, beside the binary as `<binary>.css`, which is where
    // the runtime's `stylesheet()` looks when no `buri test` named it in the
    // environment (`cli/runtime/snapshot.rs`). A program with no static styles
    // wrote none, and that reads back as the empty sheet a test asserts on.
    if !sheet.is_empty() {
        std::fs::write(binary.with_extension("css"), &sheet).unwrap();
    }
    // `build/link.rs`'s driver and its trailing arguments — the product's link
    // line and not a second idea of it (`shared::link_program`). On Linux it is
    // a static-PIE musl link, which is not something a harness can spell out
    // in three `-l`s.
    let built = match build {
        Build::Stencil => crate::shared::place_program(&objects, &binary),
        Build::LlvmDebug | Build::LlvmRelease => crate::shared::link_program(&objects, &binary),
    };
    assert!(
        built.status.success(),
        "{name}: the link failed:\n{}",
        String::from_utf8_lossy(&built.stderr)
    );
    crate::sweep::kept::settle(&binary);
    Built::Linked(binary, blocks)
}

/// Compile one conformance file as a test binary, link it, run it.
///
/// Answers `(status, stdout, stderr, blocks)`, where `blocks` is how many
/// `test` declarations the file holds — the count this harness reports, and
/// the one that makes "it passed" mean something.
///
/// **Under the heap check**, which is what makes "every block was freed" an
/// invariant of the whole corpus rather than of the handful of programs a leak
/// test was written for. `shared::ran_checked` is the environment, and
/// `cli/runtime/memory.rs`'s heap-check section is what reads it.
fn run(name: &str, source: &str) -> Result<(i32, String, String, usize), String> {
    let (binary, blocks) = match linked(name, source) {
        Built::Linked(binary, blocks) => (binary, blocks),
        Built::FrontEnd(why) => return Err(why),
        Built::Unsupported(why) => panic!("{name}: {why}"),
    };
    let ran = crate::shared::ran_built(&binary, Build::chosen().label());
    Ok((ran.status, ran.stdout, ran.stderr, blocks))
}

// ---------------------------------------------------------------------------
// The leak ledger
// ---------------------------------------------------------------------------

/// The corpus files that do **not** come back with an empty heap, with how
/// many blocks each leaves and why the row is here.
///
/// **A row is a finding, not a permission.** The count is exact and is
/// asserted in both directions: a file that leaks one block more fails, and so
/// does a file that has stopped leaking — the second says to delete the row.
/// So the ledger cannot rot into a place where a regression hides, and the
/// list only ever gets shorter.
///
/// These were all already true the day the invariant was switched on; none of
/// them is a cost of switching it on. Every one is a *pre-existing*
/// under-decrement somewhere between `middle::rc` and the runtime entries the
/// file reaches, and the shape of each is in `BURI_RT_HEAP_CHECK=trace`'s dump
/// — which prints every surviving block's size, count and first bytes.
///
/// **It is empty**, and the sentence above is why that is worth writing down
/// rather than deleting: every corpus file comes back with an empty heap, so
/// the loop below asserts it of all of them and this table is the place a new
/// finding goes while it is being worked on. Four defects in `middle::rc` have
/// emptied it, and not one of them was in the file whose row named it — a `?`
/// that left the function without releasing what an enclosing construct would
/// have released after it, a `let _ = …` that bound nothing and so released
/// nothing, a `..base` update that threw away the reference the base held for
/// the field it replaced, and a destructuring `let` that left the positions
/// its pattern skipped with no name for anything to release them by.
///
/// The last of those is the row that was here: `proto_schema/refusals.buri`,
/// thirteen blocks and fourteen bytes, every one of them a token the `.proto`
/// reader stepped over with `let (q, _) = nextToken(ctx, p)`. The row read the
/// shape as a `codegen.Diagnostic` the 32-diagnostic cap discarded, which the
/// trace says it never was: the surviving blocks are one and two bytes of
/// `{`, `=`, `;` and the odd word. `rc::name_discards` is the fix and
/// `memory/discards.buri` is the reproduction.
const KNOWN_LEAKS: &[(&str, u64, &str)] = &[];

/// What the ledger says a file leaks, or zero.
fn allowed_leak(path: &str) -> u64 {
    KNOWN_LEAKS
        .iter()
        .find(|(p, _, _)| *p == path)
        .map_or(0, |(_, n, _)| *n)
}

/// Why the native backend will not compile a source, or the empty string
/// where it will.
///
/// **Both halves**, and the second is not optional. `missing_intrinsics`
/// answers before emission and is where an unimplemented `FuncKind::Intrinsic`
/// shows up — but a `deriveArray*` is an `ExprKind::Intrinsic` inside a body
/// `middle::derives` generated, so it is not in the program that hook is
/// handed. `native/agreement.rs`'s `emitted` says
/// the same thing and asks the same two questions; this used to ask only the
/// first, and `data/patterns.buri` — refused for `deriveArrayShow` and for
/// nothing the hook can see — is the file that made the difference visible.
fn refusal(name: &str, source: &str) -> Result<String, String> {
    let mut map = SourceMap::new();
    let analysis = analyze(name, source, &mut map);
    if analysis.diagnostics.has_errors() {
        return Err(front_end_errors(&analysis.diagnostics));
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
        return Err(String::from("monomorphization failed"));
    }
    middle::use_runtime_seeks(&mut program, false);
    middle::run(&mut program, &middle::Options::default());
    middle::native(&mut program);
    let missing = Stencil::default().missing_intrinsics(&program, &analysis.checked.tables);
    if !missing.is_empty() {
        return Ok(missing.join("; "));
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
        Ok(_) => Ok(String::new()),
        Err(d) => Ok(d
            .items
            .iter()
            .map(|i| i.message.clone())
            .collect::<Vec<_>>()
            .join("; ")),
    }
}

/// The first two front-end errors, as one line.
fn front_end_errors(diagnostics: &Diagnostics) -> String {
    diagnostics
        .items
        .iter()
        .take(2)
        .map(|d| d.message.clone())
        .collect::<Vec<_>>()
        .join("; ")
}

/// Whether the native backend can compile a source at all, without linking.
///
/// The hook's half of [`refusal`], for the callers that want the keys rather
/// than a sentence.
fn missing_for(name: &str, source: &str) -> Result<Vec<String>, String> {
    let mut map = SourceMap::new();
    let analysis = analyze(name, source, &mut map);
    if analysis.diagnostics.has_errors() {
        return Err(front_end_errors(&analysis.diagnostics));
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
        return Err(String::from("monomorphization failed"));
    }
    middle::use_runtime_seeks(&mut program, false);
    middle::run(&mut program, &middle::Options::default());
    middle::native(&mut program);
    Ok(Stencil::default().missing_intrinsics(&program, &analysis.checked.tables))
}

/// `calendar/date.buri` names `lib/calendar/test/date.buri`: the corpus
/// puts a package's test sources under `test/`, and the key here drops that
/// because every file in the list is one.
fn read(case: &Case) -> String {
    let (package, file) = case.path.split_once('/').unwrap_or((case.path, ""));
    let path = corpus().join(package).join("test").join(file);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

// -----------------------------------------------------------------------

/// The list above covers the corpus, so a package added next door is a
/// failing test here rather than a silent omission.
#[test]
fn every_conformance_file_is_accounted_for() {
    let root = corpus();
    let mut found: Vec<String> = Vec::new();
    let mut packages: Vec<_> = std::fs::read_dir(&root)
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
            found.push(format!(
                "{}/{}",
                package.file_name().to_string_lossy(),
                file.file_name().to_string_lossy()
            ));
        }
    }
    for path in &found {
        assert!(
            PACKAGES.iter().any(|c| c.path == path),
            "`{path}` is in the conformance corpus and in neither column of \
                 `PACKAGES`: put it in the native set, or exclude it with a reason"
        );
    }
    for case in PACKAGES {
        assert!(
            found.iter().any(|f| f == case.path),
            "`{}` no longer exists",
            case.path
        );
    }
}

/// The excluded set is excluded because the backend refuses it, not because
/// somebody wrote a comment.
///
/// This is the test that keeps the reasons above honest: if a package
/// becomes compilable — because a later wave landed `json.*` or the closure
/// surface — this fails and the reason has to be deleted rather than left
/// to rot.
#[test]
fn the_excluded_packages_are_excluded_for_the_stated_reason() {
    if !supported() {
        return;
    }
    for case in PACKAGES
        .iter()
        .filter(|c| matches!(c.out, Some(Out::Refused(_))))
    {
        let source = read(case);
        match refusal(case.path, &source) {
            // An excluded file still has to compile: a front-end error would
            // hide whether the refusal it is excluded for is still there.
            Err(e) => panic!("`{}`: the front end refused it: {e}", case.path),
            Ok(why) => assert!(
                !why.is_empty(),
                "`{}` is listed as excluded ({}), but the backend now \
                     compiles it — delete the exclusion",
                case.path,
                case.out.as_ref().map(Out::why).unwrap_or_default()
            ),
        }
    }
}

/// Every file in the native set compiles, links, runs, and every `test`
/// block in it passes.
///
/// The bar is the block count, not the exit status alone: a file that
/// compiled to no tests at all would exit zero and prove nothing, which is
/// the same reason `language/conformance.rs` counts its assertions.
///
/// The set is eight tests, `the_native_set_passes::shard_0` to `shard_7`, so
/// nextest can run them side by side (`harness/shard.rs`). Each shard holds
/// itself to having run at least one file, which the eight together make
/// stronger than the one-test bar of at least one file in the whole set.
fn native_set_shard(at: usize, count: usize) {
    if !supported() {
        return;
    }
    let set = native_set();
    let mine = shard::of(&set, at, count);
    let mut total = 0usize;
    let mut ran = 0usize;
    let mut leaking: Vec<String> = Vec::new();
    let mut failures: Vec<String> = Vec::new();
    let executables = crate::shared::new_executables();
    for &&case in &mine {
        let source = read(case);
        // A file the *front end* refuses fails like any other: a native-set
        // file that does not compile is a file this shard did not run. The
        // build asks the backend's two questions itself, so the file goes
        // through the front and middle ends once.
        let (binary, blocks) = match linked(case.path, &source) {
            Built::Linked(binary, blocks) => (binary, blocks),
            Built::FrontEnd(e) => {
                failures.push(format!("`{}`: the front end refused it: {e}", case.path));
                continue;
            }
            Built::Unsupported(why) => {
                panic!("`{}` is in the native set but {why}", case.path)
            }
        };
        let output = crate::shared::ran_built(&binary, Build::chosen().label());
        let (status, out, err) = (output.status, output.stdout, output.stderr);
        // The heap invariant, and it is a *different* verdict from the one
        // above: a program that failed an assertion aborts, which is status 1
        // and suppresses the audit, so this status can only mean every block
        // in the file passed and the heap did not come back empty.
        if let Some(why) = crate::shared::heap_check_failure(status, &err) {
            let allowed = allowed_leak(case.path);
            match crate::shared::leaked_blocks(status, &err) {
                Some(n) if n == allowed => {
                    leaking.push(format!("{} ({n} block(s), in the ledger)", case.path));
                }
                Some(n) => failures.push(format!(
                    "`{}` leaked {n} block(s) and the ledger says {allowed}.\n  {why}\n  \
                     `BURI_RT_HEAP_CHECK=trace` prints every surviving block; update \
                     `KNOWN_LEAKS` only with the reason beside the number",
                    case.path
                )),
                None => failures.push(format!("`{}`: {why}", case.path)),
            }
        } else if status != 0 {
            failures.push(format!(
                "`{}` exited {status}:\nstdout:\n{out}\nstderr:\n{err}",
                case.path
            ));
        } else if allowed_leak(case.path) != 0 {
            failures.push(format!(
                "`{}` no longer leaks, and `KNOWN_LEAKS` still holds a row for it — \
                 delete the row",
                case.path
            ));
        }
        assert!(blocks > 0, "`{}` holds no `test` blocks", case.path);
        total += blocks;
        ran += 1;
    }
    // Every failing file, not the first: two platforms failing on two
    // different files is one report here and two runs otherwise.
    assert!(
        failures.is_empty(),
        "{} files failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
    for l in &leaking {
        eprintln!("native conformance: known leak {l}");
    }
    eprintln!(
        "native conformance, shard {at} of {count}: {ran} files, {total} test blocks, \
         0 failures, {} of {ran} came back with an empty heap",
        ran - leaking.len()
    );
    assert!(
        ran > 0,
        "no conformance file in shard {at} of {count} ran natively"
    );
    // Loaded into the test host, the shard's files are no new executables for
    // macOS to check.
    if crate::shared::LOADED && matches!(Build::chosen(), Build::Stencil) {
        assert_eq!(
            crate::shared::new_executables(),
            executables,
            "shard {at} of {count} linked executables"
        );
    }
}

shards! {
    the_native_set_passes(native_set_shard, native_set_size) =
        shard_0 shard_1 shard_2 shard_3 shard_4 shard_5 shard_6 shard_7;
}

/// The files [`native_set_shard`] runs: every [`PACKAGES`] row with no
/// exclusion.
fn native_set() -> Vec<&'static Case> {
    PACKAGES.iter().filter(|c| c.out.is_none()).collect()
}

fn native_set_size() -> usize {
    native_set().len()
}

/// A ledger row for a file that is not in the native set at all is a row
/// nothing can retire, so it is checked rather than left to rot.
#[test]
fn every_leak_row_names_a_file_the_native_set_runs() {
    for (path, _, _) in KNOWN_LEAKS {
        assert!(
            native_set().iter().any(|c| c.path == *path),
            "`{path}` is in `KNOWN_LEAKS` and is not a file the native set runs"
        );
    }
}

/// `platform/effect/testing`, natively, against the numbers and strings the
/// JavaScript runner answers.
///
/// The stateful half of the test platform is a **handle table on the runner's
/// side** (`host_testing.buri`'s header), which on JavaScript is
/// `runtime.js`'s `$t.h` and natively is `cli/runtime/testing.rs`. A
/// conformance file may bind a double and never read it back, so a table that
/// answered the empty string to every `captured()` would pass the suite above
/// unchanged. This is the test that would not.
///
/// Every assertion is a literal written into the source, so the two backends
/// either both pass it or disagree about the language — which is the argument
/// `memory/allocators.buri` makes for a *defined* cost model, applied to a
/// *defined* fixture. The identical source is a package in
/// `scratchpad/tctxcheck` and `buri test` runs it on the JavaScript backend:
/// **12 passed, 0 failed**, the same twelve blocks this runs natively.
///
/// The seeded rows are the load-bearing ones. `rand` is xorshift32 and the
/// *sequence* is part of what a seeded test asserts, so `69, 89` from a seed of
/// zero checks that the two runtimes are the same generator rather than two
/// reproducible ones.
///
/// # The fixture reads its `Option`s with `assert.some`
///
/// It wrote the `match` out until `middle/rc.rs`'s `match_` stopped dropping a
/// consumed scrutinee twice — once at the arm entry and once from
/// `Scan::balance`, because the arm that reports the failure mentions the
/// `Option` itself and so put it in the union the arms are balanced against.
/// `assert.ok` never had it: its failing arm names the payload rather than the
/// `Result`. `rc.rs`'s `a_consumed_scrutinee_is_dropped_once_on_every_arm` is
/// that shape as a unit test; these blocks are it through the real assertion.
#[test]
fn the_test_platform_agrees_with_the_runner() {
    if !supported() {
        return;
    }
    const SOURCE: &str = r##"from "platform/effect" import { Allocator, Clock, Environment, Random, Stderr, Stdin, Stdout };
from "core/env" import * as env;
from "platform/effect/testing" import {
  alloc, clock, env, rand, stderr, stdin, stdout,
};
from "core/io" import * as io;
from "core/list" import * as list;
from "core/random" import * as random;
from "core/str" import * as str;
from "core/testing/assert" import * as assert;
from "core/time" import * as time;

fn speak<C: Stdout>(ctx: C, what: Str): () {
  let _ = io.print(ctx, "[").ignore();
  let _ = io.print(ctx, what).ignore();
  let _ = io.println(ctx, "]").ignore();
  ()
}

fn shout<C: Stderr>(ctx: C, what: Str): () {
  let _ = io.eprint(ctx, "<").ignore();
  let _ = io.eprintln(ctx, what).ignore();
  ()
}

test "captured reads back what a function printed" {
  let sink = stdout();
  let ctx = context { Allocator: alloc(), Stdout: sink };
  speak(ctx, "hello");
  assert.equal(sink.captured(), "[hello]\n");
}

test "a fresh sink is empty and stays independent" {
  let first = stdout();
  let second = stdout();
  let ctx = context { Allocator: alloc(), Stdout: first };
  speak(ctx, "one");
  assert.equal(second.captured(), "");
  assert.equal(first.captured(), "[one]\n");
}

test "captured accumulates in the order things were printed" {
  let sink = stdout();
  let ctx = context { Allocator: alloc(), Stdout: sink };
  let _ = io.print(ctx, "a").ignore();
  let _ = io.println(ctx, "b").ignore();
  let _ = io.print(ctx, "c").ignore();
  assert.equal(sink.captured(), "ab\nc");
}

test "writeBytes is captured as the text the octets spell" {
  let sink = stdout();
  let ctx = context { Allocator: alloc(), Stdout: sink };
  let _ = io.writeBytes(ctx, [104, 105]).ignore();
  assert.equal(sink.captured(), "hi");
}

test "standard error is its own transcript" {
  let out = stdout();
  let err = stderr();
  let ctx = context { Allocator: alloc(), Stdout: out, Stderr: err };
  shout(ctx, "bad");
  assert.equal(err.captured(), "<bad\n");
  assert.equal(out.captured(), "");
}

test "a test clock starts where it was put and moves only when moved" {
  let dial = clock().at(1000);
  let ctx = context { Allocator: alloc(), Clock: dial };
  assert.equal(time.now(ctx).0, 1000);
  assert.equal(time.now(ctx).0, 1000);
  let _ = time.sleep(ctx, time.milliseconds(5));
  assert.equal(time.now(ctx).0, 1005);
  let _ = time.sleep(dial, time.milliseconds(10));
  assert.equal(time.now(ctx).0, 1015);
}

test "a seeded generator is the same sequence on every backend" {
  let ctx = context { Allocator: alloc(), Random: rand().seed(0) };
  assert.equal(random.int(ctx, 0, 100), 69);
  assert.equal(random.int(ctx, 0, 100), 89);
  assert.equal(random.int(ctx, 10, 11), 10);
  let ctx2 = context { Allocator: alloc(), Random: rand().seed(7) };
  assert.equal(random.int(ctx2, 0, 1000), 583);
}

test "two generators with the same seed agree with each other" {
  let a = context { Allocator: alloc(), Random: rand().seed(42) };
  let b = context { Allocator: alloc(), Random: rand().seed(42) };
  assert.equal(random.int(a, 0, 1000000), random.int(b, 0, 1000000));
}

test "an environment holds what it was given and nothing else" {
  let ctx = context {
    Allocator: alloc(),
    Environment: env().variables([("HOME", "/tmp"), ("LANG", "C")]).withArguments(["--verbose", "x"]),
  };
  assert.equal(assert.some(env.get(ctx, "HOME")).reveal(), "/tmp");
  assert.equal(assert.some(env.get(ctx, "LANG")).reveal(), "C");
  assert.isTrue(env.get(ctx, "PATH").isNone());
  let args = env.arguments(ctx);
  assert.equal(args.length(), 2);
  assert.equal(args.join(ctx, " "), "--verbose x");
}

test "an empty environment has no variables and no arguments" {
  let ctx = context { Allocator: alloc(), Environment: env() };
  assert.isTrue(env.get(ctx, "HOME").isNone());
  assert.equal(env.arguments(ctx).length(), 0);
}

test "stdin reads its lines, then end of input" {
  let ctx = context { Allocator: alloc(), Stdin: stdin().lines(["one", "two"]) };
  assert.equal(assert.some(io.readLine(ctx)), "one");
  assert.equal(assert.some(io.readLine(ctx)), "two");
  assert.isTrue(io.readLine(ctx).isNone());
}

test "a stdin of octets reads them, and readLine finds nothing there" {
  let ctx = context { Allocator: alloc(), Stdin: stdin().bytes([1, 2, 3, 4]) };
  let first = assert.some(io.readBytes(ctx, 3));
  assert.equal(first.length(), 3);
  assert.equal(assert.some(first.get(0)), 1);
  assert.equal(assert.some(first.get(2)), 3);
  let rest = assert.some(io.readBytes(ctx, 3));
  assert.equal(rest.length(), 1);
  assert.equal(assert.some(rest.get(0)), 4);
  assert.isTrue(io.readBytes(ctx, 1).isNone());
  assert.isTrue(io.readLine(ctx).isNone());
}
"##;
    if let Err(e) = refusal("host-testing", SOURCE) {
        panic!("the front end refused the host-testing fixture: {e}");
    }
    let (status, out, err, blocks) = run("host-testing", SOURCE)
        .unwrap_or_else(|e| panic!("the front end refused the host-testing fixture: {e}"));
    assert_eq!(status, 0, "stdout:\n{out}\nstderr:\n{err}");
    assert_eq!(blocks, 12, "the fixture lost a `test` block");
}

/// `Self` through a context, natively, as a test that cannot be skipped.
///
/// The blocks this mirrors live in `semantics/effects.buri` and run in
/// [`the_native_set_passes`] above, which fails a file the front end refuses.
/// A handler that reads a field off the implementation it is handed does not
/// typecheck at all when `Self` is the receiver, so this fixture keeps the case
/// in one small source of its own, where a refusal panics naming what the fix
/// was for.
///
/// Both halves are here in one source:
///
/// * `server.serve(ctx, …)` with a **context value**, whose handler *prints* —
///   an effect this context grants and `OneShotListen` does not. `run` calls
///   the handler itself, under the context `serve` was given, so what arrives
///   is the caller's whole context by construction. When the effect still took
///   the handler and invoked it, the acceptor arrived instead and the process
///   died reading its bytes.
/// * `serveOnce(ctx, …)` and `runInOrder(ctx, …)`, which reach the same
///   library through a **bounded type parameter**, so the call is one layer
///   further from the context. Before `rewrite_call_args`, this exited `-1`
///   with no stdout and no stderr.
///
/// And the rule's other side, which is `Tasks.parallel`'s: a step is handed the
/// caller's **context**, spelled `ctx: C` in the declaration rather than `Self`.
/// `tasks.parallel(ctx, …)`'s step reads a clock the scheduler does not have,
/// and
/// `runInOrderNamed` allocates inside a step reached through a bound — the
/// first is a wrong answer if the wrong value arrives, the second does not
/// compile at all.
#[test]
fn self_through_a_context_is_the_implementing_type() {
    if !supported() {
        return;
    }
    const SOURCE: &str = r#"from "platform/effect" import {
  Allocator, Clock, Listen, Network, Request, Response, Sockets, Stdout, Tasks,
};
from "platform/effect/testing" import { alloc, clock, stdout };
from "core/io" import * as io;
from "core/net/server" import * as server;
from "core/tasks" import * as tasks;
from "core/testing/assert" import * as assert;
from "core/time" import * as time;
from "//lib/semantics" import {
  OneShotListen, QuietSockets, SerialTasks, TeapotNet, runInOrder, runInOrderNamed, serveOnce,
};

test "the handler is handed the caller's context" {
  let sink = stdout();
  let ctx = context {
    Allocator: alloc(),
    Listen: OneShotListen { bindsTo: "10.0.0.1" },
    Stdout: sink,
    Tasks: SerialTasks { label: "serial", bias: 4 },
  };
  assert.ok(server.serve(ctx, server.Server {
    port: 0,
    address: .Some("10.0.0.1"),
    onRequest: fn(c, request) => {
      io.println(c, "hit ${request.url}").ignore();
      Response { status: 200, headers: [], body: [] }
    },
  }));
  assert.equal(sink.captured(), "hit 10.0.0.1\n");
}

test "and a task is handed the context" {
  let ctx = context {
    Allocator: alloc(),
    Clock: clock().at(5),
    Tasks: SerialTasks { label: "serial", bias: 4 },
  };
  let out = tasks.parallel(ctx, [1], fn(c, i, item) => time.now(c).0 + item);
  assert.equal(out[0].withDefault(0), 6);
}

test "and through a bound the call still lands" {
  let ctx = context {
    Allocator: alloc(),
    Listen: OneShotListen { bindsTo: "127.0.0.1" },
    Network: TeapotNet { body: [] },
    Sockets: QuietSockets {},
    Tasks: SerialTasks { label: "serial", bias: 0 },
  };
  assert.equal(serveOnce(ctx, "http://example.com/ping"), 418);
  assert.equal(runInOrder(ctx, [3, 4]), 107);
  assert.equal(runInOrderNamed(ctx, [3, 4]), ["0:3", "1:4"]);
}
"#;
    let Ok((status, out, err, blocks)) = run("semantics/self-through-a-context.buri", SOURCE)
    else {
        panic!(
            "the front end refused the `Self`-through-a-context fixture — which is what it did \
             before `rewrite_call_args`, because a handler cannot use an effect the acceptor \
             does not grant"
        );
    };
    assert_eq!(status, 0, "stdout:\n{out}\nstderr:\n{err}");
    assert_eq!(blocks, 3, "the fixture lost a `test` block");
}

/// The harness has to be able to fail.
///
/// `language/conformance.rs` has the same test for the same reason: a suite that
/// cannot fail proves nothing. It breaks one assertion in a file that is in
/// the native set and checks that the native binary exits non-zero and says
/// which assertion it was. `numbers/bits.buri` rather than the canary
/// package, which is in the set itself now and whose own failure would be a
/// second thing to explain.
#[test]
fn the_native_set_can_fail() {
    if !supported() {
        return;
    }
    let case = Case {
        path: "numbers/bits.buri",
        out: None,
    };
    let source = read(&case);
    if let Err(e) = missing_for("bits-broken", &source) {
        panic!("the front end refused `numbers/bits.buri`: {e}");
    }
    // The value, not a name: renaming a constant and its use together would
    // leave the assertion true. `assert!` on the marker means a corpus that
    // stopped containing it fails here rather than passing vacuously.
    const MARKER: &str = "assert.equal(bits.shiftLeft(1, 10), 1024);";
    assert!(
        source.contains(MARKER),
        "`numbers/bits.buri` no longer contains the assertion this test edits"
    );
    let broken = source.replace(MARKER, "assert.equal(bits.shiftLeft(1, 10), 1025);");
    let (status, out, err, _) = run("bits-broken", &broken).unwrap_or_else(|e| {
        panic!("the front end refused `numbers/bits.buri` with one assertion edited: {e}")
    });
    assert_ne!(status, 0, "a broken assertion still passed:\n{out}\n{err}");
    assert!(
        err.contains("assert.equal failed"),
        "the failure did not name the assertion:\nstdout:\n{out}\nstderr:\n{err}"
    );
}
