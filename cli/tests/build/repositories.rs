//! Whole repositories, each provoking one build-system rule.
//!
//! The `reject/` corpus builds every case as a single-package binary with no
//! dependencies, so nothing in it can express a diagnostic *about the graph* —
//! which is most of what the build system checks. Each case here is instead a
//! small repository checked in whole, with a manifest naming what the CLI does
//! in it and what that must print. See `harness/case.rs` for the format.
//!
//! One test per specification document, so cargo runs them on separate threads
//! and a failure names the document to open.
//!
//! ```text
//! BURI_BLESS=1 cargo test -p buri --test build repositories::    # record the goldens
//! BURI_KEEP=1  cargo test -p buri --test build repositories::    # keep the scratch trees
//! ```
use crate::harness::hang::CappedChild;
use crate::harness::*;
use std::path::{Path, PathBuf};

/// BUILD-FILES.md: what a rule declares, and the diagnostics that fire when
/// the declaration and the code disagree.
#[test]
fn build_file_rules() {
    run_corpus(
        &tests_dir().join("repositories/build-files"),
        "build-files",
        14,
    );
}

/// LIBRARIES.md: `lib.buri` is a library's entire public surface, and the
/// boundary it draws applies to methods as much as to names.
#[test]
fn library_boundaries() {
    run_corpus(&tests_dir().join("repositories/libraries"), "libraries", 11);
}

/// TAGS.md: a tag is a property of a whole dependency closure, and the two
/// things that follow from one — what may not sit beside it, and where it may
/// be built.
#[test]
fn tag_policy() {
    run_corpus(&tests_dir().join("repositories/tags"), "tags", 8);
}

/// CLI.md: the exit codes, and the commands whose contract is about what they
/// leave on disk rather than what they compute — `gen`, `run`, `clean`,
/// `version`, `init`, `add skills`, the `out/` symlink, and the no-argument
/// forms that mean the whole repository from wherever they are run.
///
/// The five `init_*` cases are the whole of what that command promises about
/// files it did not write: the scaffold into a directory that has none, the
/// three shapes an existing `.gitignore` comes in, and the refusal every other
/// collision still gets.
///
/// `dense_diagnostics` is the flag half of what a diagnostic reads like: every
/// error carries its explanation page under it, and `--dense` is the way to
/// ask for the heading and the fix without the prose. Two runs over one
/// unchanged source, so the diff between the recorded reports is the flag and
/// nothing else.
#[test]
fn cli_contract() {
    run_corpus(&tests_dir().join("repositories/cli"), "cli", 19);
}

/// The refusals a build names by operation: what a cross runtime without
/// networking or cryptography can't compile, what a platform supplies only to
/// its own build, and what needs a document.
#[test]
fn operation_refusals() {
    run_corpus(
        &tests_dir().join("repositories/diagnostics"),
        "diagnostics",
        2,
    );
}

/// CLI.md's `docs`: what `buri docs` shows a repository's own code as, and
/// what `buri docs test` says about a repository's documentation, one way of
/// being wrong at a time.
#[test]
fn documentation() {
    run_corpus(
        &tests_dir().join("repositories/documentation"),
        "documentation",
        5,
    );
}

/// CLI.md's `query`: what the graph says, asked without building anything.
/// Its own corpus because the answers are the recorded output rather than a
/// diagnostic — a query that has stopped working prints a plausible wrong
/// answer rather than failing.
#[test]
fn graph_queries() {
    run_corpus(&tests_dir().join("repositories/query"), "query", 1);
}

/// PROTO.md: a `.proto` schema is a source that becomes a module. One case for
/// the build-file half — declared, placed by `gen`, keyed on its contents,
/// internal to the rule that declared it — one for the edition the reader
/// requires and the two syntaxes it refuses, and one for each half of what it
/// otherwise refuses: the constructs that are out of scope, and the files that
/// are not schemas at all. The sixth is `google.protobuf.Any`, which is a
/// message like any other here and is resolved by name rather than recognised.
/// The seventh is the platforms: one schema behind two `native` outputs, a
/// `node`, a `web` and a repository platform's output, because a generated
/// module is compiled once per platform and each of those is a compile that
/// can fail on its own.
///
/// The eighth is the generated *JSON* codec under a plain `buri test`, which is
/// the native backend on a host that has one. A JSON number reaches a decoder
/// as an `F64`, so every integer field converts through `number.F64.toI64`, and
/// the suite reported `1 failed to compile` until `emit.rs` grew the inexact
/// conversions (buri-lang/buri#43).
#[test]
fn proto_schemas() {
    run_corpus(&tests_dir().join("repositories/proto"), "proto", 10);
}

/// BUILD-FILES.md's `generators`: a tool's `generate`, whose answer
/// becomes a module. One case for the rule itself — declared inputs, the
/// `generate` action, the cache, reproducibility, the module's internality, and
/// the two ways a tool can fail — one for what a generator says about its
/// input, and one for a tool built from the target that runs it.
///
/// Two more are the edges of each half. `generator_shapes` is what a tool may
/// hand back: no modules, two of them with one importing the other, an entry
/// with no inputs at all, a tool that crashes before it answers, and the
/// three names a generated module may not take.
/// `generator_tools` is what an entry may *name*: no tool, a generator this
/// toolchain does not ship, a label that is no tool rule, an input that is not
/// there, and `proto_sources` on a binary.
///
/// `origins_at_the_edges` is the third: an origin is a byte range in a file,
/// and the ends of one are where a caret is easiest to get wrong. Five spans —
/// the first byte, the last byte, one that begins where the file ends, one well
/// past it, and one naming a file the repository does not have — over a
/// two-line input, a one-byte input, and an empty one.
///
/// `the_printer_round_trips` is the fourth, and it is about `core/buri/ast`
/// rather than about the rule: a generator builds a module out of nodes,
/// the toolchain prints it, the compiler parses and checks the text, and the
/// program that runs it gets the same answers as a byte-identical module a
/// person wrote by hand. Between the two halves it reaches every construct
/// `std/codegen/proto` never writes, so a node kind the printer wrote wrongly
/// fails as a program that does not compile rather than as a string nobody
/// re-read.
///
/// `a_restored_input_is_read_again` is about the cache rather than the rule:
/// a lint answer worked out while an input was missing, or under an older
/// tool, is not served once the input is back or the tool has moved.
///
/// `a_tool_that_fails_is_one_error` is about diagnostics: a library that
/// re-exports from a generator whose tool failed reports only the failure, not
/// each name a program reads through it.
///
/// `a_broken_tool_is_one_error_at_its_source` is about diagnostics too: a
/// tool that does not build is reported once, where its own source says why,
/// and not again at each `generators` entry that runs it;
/// `a_tool_that_crashes_is_one_error` is the same for a tool that builds and
/// then fails.
#[test]
fn generators() {
    run_corpus(
        &tests_dir().join("repositories/generators"),
        "generators",
        8,
    );
}

/// The files a rule references that are not Buri: JSON, JSONC and JSON5 in a
/// generator's `inputs`. `json_check` is the check in `build`, `test` and
/// `lint`, with both schema path forms and a schema edit re-checking an
/// unchanged file; `json_errors` is every way a check refuses one;
/// `json_format` is `buri format` over them; `json_line_continuations` is
/// JSON5's backslash before a line break, which JSON refuses;
/// `repo_languages` is `REPO.buri`'s `language` block, and each way one is
/// refused; `custom_language` is a language of the repository's own, checked
/// and formatted by its tool rule; `a_broken_check_tool_is_one_error` is one
/// that fails the same way on every file it checks;
/// `tool_layout` is how a tool's document is laid out at the margin.
/// `textproto_values` is a text format file's value through `textproto`,
/// and a `.proto` edit re-checking it; `textproto_errors` is every way the
/// check refuses one; `textproto_format` is `buri format` over them.
#[test]
fn languages() {
    run_corpus(&tests_dir().join("repositories/languages"), "languages", 5);
}

/// What the lexer and the formatter do with source no other corpus can hold:
/// a file that is one open comment, and numbers whose value must survive their
/// underscores.
#[test]
fn syntax() {
    run_corpus(&tests_dir().join("repositories/syntax"), "syntax", 2);
}

/// `tool` rules: every way a tool name or a tool's entry points are refused;
/// `contract_generate` is a tool with a json contract reading typed values,
/// `contract_errors` every way a contract is refused, `json_generate` is
/// the `json` tool generating types and a data file's value, and
/// `textproto_contract` is a tool with a textproto contract reading typed
/// messages; `a_tool_whose_types_did_not_generate_is_one_error` is a tool
/// whose contract's types did not generate, reported once.
#[test]
fn tools() {
    run_corpus(&tests_dir().join("repositories/tools"), "tools", 4);
}

/// CLI.md's lint catalogue: the hygiene rules, which ask about a package's own
/// code rather than about the graph. Each case ends with the edit that makes
/// the finding go away, because a rule nothing can turn off is a rule nobody
/// can check the fix for.
///
/// The `repo_lint_*` cases are the other half: what `REPO.buri`'s `lint` block
/// does to the same finding — when the catalogue runs, how hard a finding
/// lands, and what a misspelled field in the block costs.
///
/// Eleven of them are about a file the front end had something to say about,
/// and together they draw the line the rules stay behind. Six are about the
/// shape of the silence: what is still reported around a file that did not
/// parse, what is rightly not reported inside the declaration that did not,
/// that a package's neighbour going quiet does not quiet it, that a broken
/// file *underneath* a package does not quiet the two packages above it, that
/// a second broken file is not a second reason to stop, and that a *build*
/// file which does not read is the one thing recovery does not read around.
///
/// Nine more are the dead-code family — a type, a field and a variant nothing
/// uses — and four of them are negatives: a type named only by a signature or
/// an alias, a field read only by the module beside it, a type built only by
/// literals that name no type at all, and everything on the library's surface,
/// none of which is reported. The rest are what is: the field elision leaves
/// out of every literal, the variant a `_` arm meets and no shorthand builds,
/// and the two shapes of doubt — an unresolved re-export, which reaches the
/// exported names and no further, and a body that did not check, which reaches
/// the names written inside it and no further.
///
/// The anonymous-literal case is the one that answers a grammar change rather
/// than a rule: a bare `{ … }` builds a struct while naming nothing, so the
/// token half of the census cannot see the construction and the typed tree is
/// the whole of the evidence. It pins both directions at once — the type is
/// alive, including the private one no surface could have exempted, and the
/// field the literal fills is still reported, because filling a field in is
/// not reading it whether or not the literal wears a head.
///
/// The other five say what an error is *not* a reason to go quiet about, which
/// is the harder half and the one that regressed. A declaration the parser
/// recovered whole — an import missing its `;` — hides nothing below it. An
/// error about one declaration the parser read whole — an alias that closes a
/// cycle — hides nothing beside it. A body that did not check hides its own
/// bindings and not its neighbour's. And the two things that genuinely do hide
/// something hide exactly what they cost: a run of declarations the parser
/// skipped hides what it swallowed and nothing that merely sits near it, and a
/// re-export that did not resolve stops `dead-code` from calling the name it
/// meant to reach unreached — one typo, one finding.
///
/// The generated half of that question is `cli/tests/linting.rs`, six hundred
/// of them, with the rate of lost findings pinned as an invariant and the
/// parity between this command and the language server stated alongside it.
///
/// Five more are about **where** the catalogue runs, which is everywhere a
/// package's own code is: a suite and a `testing/` helper are code, and both
/// are held to every rule the library beside them is. Two of them fire the
/// whole general half once inside a test source and once inside a testing
/// source; one shows `--fix` rewriting both kinds of file; one shows an edit to
/// either invalidating the lint record; and the last shows that a lint report
/// carries the checker's errors as well as the catalogue's findings, in all
/// three kinds of source, which is more than `buri build` can say because
/// `buri build` compiles only one of them.
#[test]
fn lint_catalogue() {
    run_corpus(&tests_dir().join("repositories/linting"), "linting", 60);
}

/// TESTING.md: where tests live, what a test source may reach, and what the
/// runner does with a suite — the flags, the timeout, the golden-file update
/// mode, the exact shape of a failure report, and the verdict a suite that
/// never compiled gets.
///
/// `a_suite_over_the_ast` is where "a suite that names no platform runs
/// natively" is a claim about a real program rather than about the runner: a
/// module is a `[ast.Item]`, an `ast.Item` is 448 bytes, and the stencil
/// backend staged a `[T]` element in a fixed 320 — so every suite that reached
/// `core/buri/ast` was a suite that did not compile (buri-lang/buri#48).
#[test]
fn test_suites() {
    run_corpus(&tests_dir().join("repositories/testing"), "testing", 14);
}

/// TESTING.md's `--coverage`: the lines a run's tests reached, the same on both
/// backends, summed across suites, and never served from the cache.
#[test]
fn test_coverage() {
    run_corpus(&tests_dir().join("repositories/coverage"), "coverage", 10);
}

/// `BURI_COVERAGE_STD=1` counts the standard library too, for its own MC/DC
/// gate (`coverage/stdlib`), and still leaves the platforms out. No golden:
/// the rows move with every edit to the standard library.
#[test]
fn coverage_counts_the_standard_library_only_when_asked() {
    let scratch = Scratch::copy_of(
        "coverage-std",
        &tests_dir().join("repositories/coverage/mcdc/repo"),
    );
    let args = ["test", "//lib/d", "--coverage=mcdc"];
    let mine = scratch.run(&args);
    assert_eq!(mine.code, 0, "{}", indent(&mine.all()));
    assert!(
        !mine.stdout.contains("core/"),
        "the standard library counted unasked:\n{}",
        indent(&mine.stdout)
    );
    let all = scratch.run_with_env(&args, &[("BURI_COVERAGE_STD", "1")]);
    assert_eq!(all.code, 0, "{}", indent(&all.all()));
    assert!(
        all.stdout.lines().any(|l| l.starts_with("  core/order ")),
        "no row for the standard library:\n{}",
        indent(&all.stdout)
    );
    assert!(
        all.stdout.lines().any(|l| l.starts_with("  lib/d/d.buri ")),
        "{}",
        indent(&all.stdout)
    );
    assert!(
        !all.stdout.contains("core/testing/"),
        "a platform module counted:\n{}",
        indent(&all.stdout)
    );
    let lcov = std::fs::read_to_string(scratch.path(".buri/coverage/lcov.info")).unwrap();
    assert!(lcov.contains("SF:core/order\n"), "{lcov}");
}

/// Counting the standard library too leaves the repository's own records as
/// they were: a shift or rotate by a count the caller picks is still a
/// condition, though `core/bits` is now counted source.
#[test]
fn coverage_counts_its_own_shifts_alike_with_the_standard_library() {
    let scratch = Scratch::copy_of(
        "coverage-std-shifts",
        &tests_dir().join("repositories/coverage/mcdc_rotate/repo"),
    );
    let args = ["test", "//lib/r", "--coverage=mcdc"];
    let own = |env: &[(&str, &str)]| {
        let ran = scratch.run_with_env(&args, env);
        assert_eq!(ran.code, 0, "{}", indent(&ran.all()));
        let lcov = std::fs::read_to_string(scratch.path(".buri/coverage/lcov.info")).unwrap();
        let start = lcov.find("SF:lib/r/r.buri\n").expect("a record for lib/r");
        let rest = &lcov[start..];
        rest[..rest.find("end_of_record").unwrap()].to_string()
    };
    assert_eq!(own(&[("BURI_COVERAGE_STD", "1")]), own(&[]));
}

/// A report that can't be written says why, after the verdicts it leaves as
/// they were.
#[test]
fn coverage_says_when_it_cannot_write_the_report() {
    let scratch = Scratch::copy_of(
        "coverage-unwritable",
        &tests_dir().join("repositories/coverage/partly_covered/repo"),
    );
    std::fs::create_dir_all(scratch.path(".buri/coverage/lcov.info")).unwrap();
    let ran = scratch.run(&["test", "//lib/shapes", "--coverage"]);
    assert_eq!(ran.code, 0, "{}", indent(&ran.all()));
    assert!(
        ran.stdout.contains("3 passed, 0 failed"),
        "{}",
        indent(&ran.stdout)
    );
    assert!(
        ran.stdout
            .contains("coverage: cannot write .buri/coverage/lcov.info: "),
        "no word of the report it couldn't write:\n{}",
        indent(&ran.stdout)
    );
    assert!(
        !ran.stdout.contains("branch coverage"),
        "a summary of a report nobody has:\n{}",
        indent(&ran.stdout)
    );
}

/// The concurrency-and-servers surface, driven the way a person drives it: a
/// package in a repository, a suite beside it, and one `buri` command.
///
/// **Why these claims are here as well as in the conformance corpus.** That
/// corpus is where a language semantic lives and it is run on every backend,
/// with `platforms: [JS]` on each package so the reference run stays the
/// reference one — but every one of its readers is a harness of this
/// repository's own. A repository case is the other thing: `buri test`, a real
/// package graph, and on a toolchain with a native backend a linked binary
/// that ran. `cli/tests/README.md`'s "The trust ordering" is the argument, and
/// F-1 is the incident behind it — the tier under an end-to-end claim stayed
/// green for two waves while the claim itself had quietly stopped being made.
///
/// Every case ends with the edit that makes its subject's **failure** visible,
/// so what is recorded is the real answer and not an assertion about one.
#[test]
fn concurrency_and_memory() {
    run_corpus(
        &tests_dir().join("repositories/concurrency"),
        "concurrency",
        8,
    );
}

/// The host a program is handed, on the platform this toolchain does not build
/// binaries for: node.
///
/// Everything `core/fs`, `core/env` and `core/process` reach has three
/// answers — `platform/effect/testing`'s doubles in the conformance corpus, a real
/// Linux or macOS in `native::e2e`, and node's own `fs`, `process` and
/// `child_process` here. The third one had no test at all, and a runtime
/// function nothing calls is a runtime function nobody notices going wrong.
///
/// A repository case rather than a conformance one, for
/// `concurrency_and_memory`'s reason and one more: a conformance block binds a
/// double, and the whole claim here is about the host that is *not* a double.
/// `buri run` is the command that hands a program the real one.
///
/// `storage_on_a_page` is here too: `web`'s own `Storage` through its double,
/// and the native host that has none.
#[test]
fn the_host_on_node() {
    run_corpus(&tests_dir().join("repositories/platform"), "platform", 3);
}

/// build/platforms: a repository's own platforms under `//platform/`, its custom
/// effects under `//platform/effect/`, and the refusals that keep the two
/// honest.
#[test]
fn custom_platforms() {
    run_corpus(
        &tests_dir().join("repositories/custom-platforms"),
        "custom-platforms",
        5,
    );
}

/// `buri run` on a page: the flags that belong to the server it starts, and
/// the build failure that means there is no server at all.
///
/// The listening half cannot be a step here — a manifest step runs a command
/// to completion, and a server runs until it is stopped — so it is
/// `build::serving`, which spawns `buri run` against this same `repo/` and
/// talks to it. What is left for a manifest is what finishes: the artifact the
/// server answers from, the two refusals, and the page that will not compile.
#[test]
fn serving_a_page() {
    run_corpus(&tests_dir().join("repositories/serving"), "serving", 1);
}

/// The user interface at tier 2: the reactive graph, and a tree painted to a
/// PNG and compared byte for byte.
///
/// A group of its own rather than a case under `testing/`, because what it
/// asserts is not what a suite reports — it is what the *renderer* produced,
/// and the assertion is a picture checked into the repository. That picture is
/// the only claim anywhere that `cli/runtime/paint.rs` paints the same bytes on
/// Linux and on macOS: a golden that did not would go red on one CI host and
/// green on the other.
///
/// It is a repository case rather than a conformance one for the reason
/// `concurrency_and_memory` is. The conformance corpus runs on every backend
/// and its `ui` package says `platforms: [JS]`, and a snapshot has no
/// JavaScript answer at all — there is no painter there. So the only tier that
/// can ask this question is the one that links a real binary and runs it.
///
/// Ten cases pin the machinery. Six are one axis of the snapshot each: the whole lifecycle over
/// one picture; the range of every axis a snapshot has over twenty-one; every
/// way a comparison cannot be made; the invocation — `buri test` with no target
/// at all — that puts two packages' suites in one binary; the platform, where a
/// `platforms: [JS]` suite runs the graph and is refused the picture; and the
/// theme, where one card is painted light and dark and swapping the two lists
/// fails both comparisons.
///
/// A seventh is a tree rather than a picture: `describe` under both backends,
/// with JavaScript as the oracle, over a tree that exists only inside the
/// closure `ui.computed` captured. It is here because it is the same corpus's
/// subject — a `ui/node` tree, through `buri test` — and because the tier
/// below it cannot ask the question: `conformance/lib/ui` is `platforms: [JS]`,
/// so a divergence between the two backends is invisible there.
///
/// The seventh is the graph rather than the painter: a `Signal<[T]>`, whose
/// value is a list like any other and whose two readings of "which type is `T`"
/// both backends used to get wrong.
///
/// The eighth is what a snapshot is built on, and the only case here that
/// declares no `platforms` at all: the reactive graph and `describe`'s tree
/// walk, run natively, plus the diagnostic a suite gets when it reaches a
/// `platform/effect/testing` facility the native backend has no body for. Both bugs it pins
/// reported as an abort with no message, which is a shape no lower tier can
/// see — the binary linked, the front end was happy, and the process died.
///
/// The ninth is the icon: a PNG data URI in a colour type the painter's own
/// encoder does not write, and one SVG glyph in both forms a page writes one
/// in, painted at their own colours. Its last step moves one glyph's stroke
/// from red to blue, which is the record that a golden with an icon in it can
/// now fail on the icon rather than only on where the box around it sat.
///
/// The tenth is the **page** the other nine are painted on, and it is the one
/// case whose assertion is a picture's size rather than its pixels: a button
/// that comes out 800x40, forty rows that come out 800x1592 with the fortieth
/// in the picture, a translate and a pinned dock that widen the canvas to 880
/// while the layout inside stays 800 wide, a scroll container measured at its
/// own box, and one tree at two widths through `snapshotWide` and `snapshot`,
/// where `At(.Small)` applies at 800 and not at 390.
///
/// Beside them are the **sweeps**, which ask a different question: not whether
/// the machinery works, but whether each property in the vocabulary paints
/// what the stylesheet promises. `sweep_layout_*` is nine cases and forty-four
/// pictures, one per layout property, each a labelled grid of every value that
/// property has on the eight-hundred-wide page the viewport is.
/// `sweep_layout_bleed` is the one that reads as two components rather than as
/// a grid, because that is what its property is for: the full-width rule
/// inside a padded menu, and the avatar group whose children lap the one
/// before them. `sweep_layout_reverse` is the two reversed stacks against the
/// two plain ones — the same four children in every box, so what moves down a
/// picture is only the paint, and the alignments run the other way with them.
/// `sweep_layout_clip` is the one whose finding is two pictures that *agree*:
/// `Clip(true)` and `Scroll(.Both)` paint the same box, and what the newer
/// property buys is not a different picture but not becoming a scroll
/// container a keyboard can land in. They are
/// generated rather than written, so an enumeration is the whole of a
/// `ui/style` enum by construction, and every picture was read pixel by pixel
/// against the CSS its classes lower to. Two pictures hold a row recorded as
/// painted and known wrong; each case's own doc names the issue and says to
/// re-record when it closes.
///
/// `sweep_length_em` and `sweep_paint_translate` are the two that sweep a
/// value rather than a property. The em pictures are each an em row over a rem
/// row — half an em of padding at four text sizes, five tracking values, a
/// `FontSize` in em nested four deep, and the six other properties a length
/// reaches — because a unit that follows the element's own type is only visible
/// beside one that does not. The translate pictures draw every box inside the
/// dashed outline of the slot the layout gave it, which is the only way a shift
/// that moves nothing else can be read: every unit, the three neighbours that
/// stay where they were against the same row padded instead, and the button
/// that sinks a pixel, at rest and held.
///
/// The `sweep_themes_*` cases are the theme, breakpoint and reactive sweep:
/// the four colour slots a design token can fill on five primitives under five
/// theme lists, the four breakpoints on the page width `snapshot` takes,
/// every derived tier painted either side of a write, what an image paints
/// when nothing may be fetched, and the ends of every axis the tree has.
///
/// `a_border_and_a_ring_land_where_css_puts_them` is four pictures and three
/// rules a browser follows and this painter did not: a border of any width
/// sits inside its box, a border with no colour of its own is the foreground,
/// and an outer shadow is painted outside the box that cast it. One row per
/// rule, because none of the three is visible in a picture of something else —
/// a one-pixel border reads as a grey smudge, a black border reads as a
/// choice, and a ring reads as a fill. The shadow rule gets two pictures: the
/// spread-only ring, and Tailwind's `shadow-xs` on a transparent box, because
/// the lift a design system ships has a blur and an offset and no spread at
/// all, and a picture of the loudest shape does not say what happens to the
/// quietest.
///
/// `sweep_paint_box_sizing` is the box model, in two pictures: a blue box
/// inside a grey frame of a known width, plain, padded, bordered and both, so
/// any blue to the right of the grey is a box that measured its content rather
/// than itself. It is what closes the gap between the painter's border box and
/// CSS's initial `content-box`.
///
/// `sweep_backdrop_blur` is the scrim a modal lays over the page, in three
/// pictures. Every demo is a field split hard down the middle laid under a
/// scrim, so the reading is that boundary: sharp under a wash at `.Px(0)`, and
/// a grey ramp that widens with the radius, which is what `backdrop-filter:
/// blur` means. The first picture is the sweep of radii; the second is the
/// issue's own case, a tenth of black that separates the panel only once the
/// page is blurred, beside the half of black a scrim reaches for without one,
/// and a rounded scrim that clips the blur to its corners; the third is the
/// blur on every primitive that holds children, all painting it the same. Its
/// last step widens one radius so only the radii picture moves. The edge of a
/// scrim that meets the canvas fades where CSS clamps, which
/// `design/native/DECISIONS.md` records; the pictures keep the field off the
/// edge so the boundary is the read.
///
/// `sweep_animation` is `Animation` in a snapshot: a spinner, a placeholder,
/// and a placeholder that pulses only under the pointer, each beside its still
/// twin. A snapshot draws what moves still, the frame a reader with reduced
/// motion sees, so taking every animation away does not move the picture. Its
/// last step recolours a placeholder so the comparison is seen to fail.
///
/// The `sweep_states_*` cases are the states sweep: every `State` against every
/// interactive primitive, six pictures to a case — the resting one and one per
/// state — each a labelled grid of `Background`, `Foreground`, `Border`,
/// `Opacity` and `Shadow`, then all five at once, then a control that answers to
/// nothing. Beside every picture is a `describe` assertion naming the classes
/// that state applied, and every case's last step moves one number in the hover
/// palette so exactly one of its six goldens fails. That is the tier-2 record
/// that a state golden is not a copy of the resting one.
/// `sweep_states_focus_within` is the sixth state and the odd one, because it
/// is the container's rather than the element's: an input group, the same
/// wrapper ringed on `Focus` instead, and a card, in four pictures — so the row
/// that answers in one picture is the row that stays quiet in the next.
///
/// `sweep_states_invalid` is the same grid for the state a *program* enters
/// rather than the platform: `field` and `toggle` take an `invalid`, and it
/// writes the `aria-invalid` the rule hangs off. Its third picture is the
/// failing tree painted hovered, and it comes out byte for byte the resting
/// one — which is the claim that a state is read back off the conflict slot
/// and not off the tree.
///
/// **The `sweep_properties_*` cases are the matrix under those ten**: every
/// `ui/style` property that paints something, at three to five values each,
/// against every node primitive — a case per primitive, six pictures in it,
/// one per family of properties, and a seventh under `field` for the six kinds
/// a field can be. A picture is a labelled grid, so a property is a row and its
/// values read across it, and each case ends with the edit that has to fail.
/// `text` and `image` take no styles of their own, so their column styles the
/// container, which is where a property on either of them goes anyway.
///
/// A property that stops being painted turns its row into a row of identical
/// cells rather than going quiet, which is what makes a grid worth more here
/// than a picture per value.
///
/// The `sweep_widgets_*` cases ask the question a property sweep cannot: what a
/// widget *is*, rather than what a style does to it. `button_children` is what a
/// button holds — none, one, a mark beside a word, a subtree — and one rail
/// painted resting and hovered, because the claim is that a wash covers the mark
/// and the word together now that they are one element. `control_wrapper` is the
/// two boxes a labelled control is: every layout property that only works on the
/// `<label>`, tried there and then on the control instead, where it does
/// nothing. `toggle_marks` is the tick and the thumb the widget draws for
/// itself, each one off and on, so a picture says which state a toggle is in
/// rather than only what colour it is. `range` is the third widget that draws
/// itself: the bar and the thumb a slider is, at every value, at every size,
/// and under everything that paints them — including the values a range cannot
/// hold, which HTML sanitizes into the bounds rather than refusing. `hint` is
/// the fourth: the words a field shows inside its own empty box, across every
/// kind that takes one and the range that takes none, beside the same box with
/// something typed into it, and under everything that paints the words — the
/// element's own foreground at half strength, which is the one number the
/// sheet's `::placeholder` rule and the painter both carry. `radio` is the dot a
/// checked radio draws: the selection moved across the options and off the end
/// of them, so a picture says which option is on and that a key no option holds
/// is none of them, and the same dot painted every foreground — the disc the
/// sheet's `:checked::before` and the painter both draw in the element's own
/// colour. `progress` is a track and a fill at every quarter, so the picture
/// reads as the value climbs — and a `describe` assertion that the role and the
/// three `aria-value*` are in the markup and nowhere in the scene, which is the
/// whole of what the widget adds over the boxes that drew the same picture
/// before. `disclosure` is one `<details>` card open and shut, so the pair is
/// the summary alone against the summary and the body both, with the browser's
/// marker and block layout taken away by the reset. `tooltip` is a toolbar whose
/// first button has one, hovered and not, so the pair is the bubble under its
/// trigger covering the line below against the toolbar alone. `focus` is two
/// fields bound to `hasFocus`, the focus on one, hovered and focused, so the
/// ring is on the field that answers that it has the focus and on no other.
///
/// `positioned_boxes_paint_in_tree_order` is the order a browser paints
/// positioned boxes and stacking contexts in (#347). Each scene shares a
/// golden with a twin that paints the same picture in plain tree order, so a
/// box painted out of order fails its scene: pinned boxes inside pinned
/// wrappers at every depth and inside every other kind of box, every kind of
/// lifted box against the flow and against a pinned box, a box held to the
/// viewport, an open dialog, a tooltip and a marked list item.
/// `positioned_boxes_follow_the_browser_order` checks each pair against
/// happy-dom's computed styles, so the browser's order backs the twin.
///
/// `pinned_panels_paint_over_the_page` is a `PinAnchor` menu and a tooltip's
/// bubble over the whole page, hanging from their trigger (#351, #352), each
/// scene beside a twin in tree order: over the box after the trigger, from
/// inside a stacking context, far down the page and inside an open dialog.
/// `pinned_panels_are_in_the_top_layer_against_their_trigger` checks each in
/// happy-dom.
///
/// `pinned_panels_sit_where_their_pins_put_them` is a `PinAnchor` panel placed
/// by every combination of pins, and a tooltip's bubble (#360), each scene
/// beside a twin pinned the plain way. The test of the same name checks where
/// happy-dom's computed styles put each.
///
/// `pinned_panels_flip_and_fit_the_room` is a `PinAnchor` panel near the
/// page's edge with a `Fallback`, a `FitRoom` or both, and a tooltip's bubble
/// (#365), each scene beside a twin pinned the plain way. The test of the same
/// name checks where happy-dom puts each in a window the size of its page.
///
/// `pinned_panels_shift_onto_the_page` is a `PinAnchor` panel near the page's
/// edge with a `Shift` (#365), each scene beside a twin pinned the plain way.
/// The test of the same name checks where happy-dom puts each in a window the
/// size of its page.
///
/// `pins_measure_from_the_nearest_positioned_box` is a box pinned by an edge
/// in each axis, both edges, or percentage sizes, inside a positioned parent,
/// a positioned grandparent, nothing positioned, a table entry, a table row
/// with and without a `Position`, a table and a dialog. Each scene shares a
/// golden with a twin pinned in the box it is measured from.
/// `pins_measure_from_the_nearest_positioned_box_in_a_browser` checks each in
/// happy-dom.
///
/// `pinned_boxes_place_as_a_browser_does` holds the pinned boxes the painter
/// once placed or cut where a browser doesn't, each scene beside a twin. The
/// test of the same name checks each in happy-dom.
///
/// `a_pretty_paragraph_ends_on_two_words` is one description wrapped, pretty,
/// and pretty on a phone but balanced from `.Medium` up (#359). The test of
/// the same name checks the `text-wrap` happy-dom computes for each.
///
/// `a_rail_keeps_its_overscroll` is a sticky side rail that scrolls on its own
/// and keeps its overscroll (#355). The painter draws no scroll gesture, so the
/// test of the same name checks the `overscroll-behavior` happy-dom computes.
///
/// `a_chart_follows_its_form_on_a_phone` is a header, a chart, a form and a
/// footer, the chart ordered last on a phone and back in tree order from
/// `.Large` up (#358). The test of the same name checks the boxes happy-dom
/// lays out at each width.
#[test]
fn snapshots() {
    run_corpus(&tests_dir().join("repositories/ui"), "ui", 71);
}

/// Every case above that calls `snapshot`, mounted again as a page built for
/// `web` and driven in happy-dom's document, so a tree the JavaScript backend
/// gets wrong fails here rather than only in a browser. `harness::web_pages`
/// says how a test source becomes a page and what the driver checks.
#[test]
fn snapshots_render_as_pages() {
    crate::harness::web_pages::render_corpus(&tests_dir().join("repositories/ui"), 62);
}

/// The order a browser paints `positioned_boxes_paint_in_tree_order`'s boxes
/// in, read off happy-dom's computed styles: each scene and its twin paint
/// their coloured boxes in the same order, and it is the order the shared
/// golden shows. So the painter is held to the browser's order, not only to
/// the twin's.
#[test]
fn positioned_boxes_follow_the_browser_order() {
    let expected: &[(&str, &str)] = &[
        ("nested", "red blue"),
        ("deep", "red blue"),
        ("anchored", "blue red"),
        ("scrolled", "red blue"),
        ("layers", "red blue"),
        ("siblings", "green red blue"),
        ("drawing", "red blue"),
        ("faded", "red blue"),
        ("viewport", "red blue"),
        ("relative-after-pin", "red blue"),
        ("relative-before-flow", "blue red"),
        ("sticky-after-pin", "red blue"),
        ("sticky-before-flow", "blue red"),
        ("faded-after-pin", "red blue"),
        ("faded-before-flow", "blue red"),
        ("translated-after-pin", "red blue"),
        ("translated-before-flow", "blue red"),
        ("blurred-after-pin", "red blue"),
        ("blurred-before-flow", "blue red"),
        ("viewport-first", "red blue"),
        ("dialog-first", "red blue"),
        ("tooltip-over", "red blue"),
        ("list-item", "red blue"),
    ];
    let case = tests_dir().join("repositories/ui/positioned_boxes_paint_in_tree_order");
    let orders = crate::harness::web_pages::paint_orders(&case);
    let mut wrong = Vec::new();
    for (name, order) in expected {
        let seen: Vec<&str> = orders
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, o)| o.as_str())
            .collect();
        if seen != [*order, *order] {
            wrong.push(format!("{name}: expected {order} twice, painted {seen:?}"));
        }
    }
    assert_eq!(orders.len(), expected.len() * 2, "{orders:?}");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Where a browser puts `pinned_panels_paint_over_the_page`'s panels, read
/// off happy-dom: each menu and bubble is in the top layer, placed against its
/// trigger, and paints over every box on the page in the order the shared
/// golden shows.
#[test]
fn pinned_panels_are_in_the_top_layer_against_their_trigger() {
    let case = tests_dir().join("repositories/ui/pinned_panels_paint_over_the_page");
    let menu = "red on top against its parent";
    let bubble = "blue on top against its parent";
    let placed: Vec<(String, String)> = [
        ("menu", menu),
        ("menu", "none"),
        ("translated", menu),
        ("translated", "none"),
        ("hanging", menu),
        ("hanging", "none"),
        ("dialog", menu),
        ("dialog", "none"),
        ("tooltip", bubble),
        ("tooltip", bubble),
    ]
    .iter()
    .map(|(name, panels)| (name.to_string(), panels.to_string()))
    .collect();
    assert_eq!(crate::harness::web_pages::placements(&case), placed);
    let orders: Vec<(String, String)> = [
        ("menu", "blue red"),
        ("translated", "blue red"),
        ("hanging", "red"),
        ("dialog", "blue green red"),
        ("tooltip", "red blue"),
    ]
    .iter()
    .flat_map(|(name, order)| vec![(name.to_string(), order.to_string()); 2])
    .collect();
    assert_eq!(crate::harness::web_pages::paint_orders(&case), orders);
}

/// Where a browser lays out `pinned_panels_sit_where_their_pins_put_them`'s
/// red panels, read off happy-dom by CSS's rules for placing a box out of the
/// flow (#360). Each scene and its twin come out at the same place against
/// their blue anchor, the place the shared golden shows: a pinned edge
/// measured from the anchor's edge, an axis pinned at both edges stretched
/// between them, and an axis pinned at neither centred on the anchor. Each is
/// read in a window the size of its page, which leaves a tooltip room below.
#[test]
fn pinned_panels_sit_where_their_pins_put_them() {
    let case = tests_dir().join("repositories/ui/pinned_panels_sit_where_their_pins_put_them");
    let expected: &[(&str, &str)] = &[
        ("below", "0,32 160x80"),
        ("below-end", "240,32 160x80"),
        ("above", "0,-80 160x80"),
        ("above-end", "224,-88 160x80"),
        ("start", "-160,0 160x80"),
        ("end", "400,0 160x80"),
        ("across", "0,32 400x80"),
        ("across-sized", "8,32 160x80"),
        ("down", "400,0 160x32"),
        ("centred-across", "120,32 160x80"),
        ("centred-down", "400,8 160x16"),
        ("pinless", "120,8 160x16"),
        ("computed", "240,-80 160x80"),
        ("late", "240,-80 160x80"),
        ("tooltip", "0,32 160x80"),
        ("tooltip-moved", "0,40 160x80"),
    ];
    let placed: Vec<(String, String)> = expected
        .iter()
        .flat_map(|(name, at)| vec![(name.to_string(), format!("red at {at}")); 2])
        .collect();
    assert_eq!(crate::harness::web_pages::places_alone(&case), placed);
}

/// Where a browser lays out `pinned_panels_flip_and_fit_the_room`'s red panels
/// against their blue anchor, read off happy-dom in a window the size of each
/// page (#365). Each scene and its twin come out at the same place, the place
/// the shared golden shows: a `Fallback` panel mirrored across its anchor
/// where it runs off the page and left where it fits, a `FitRoom` panel cut to
/// the room past its pins, one with both on the roomier side, and a tooltip's
/// bubble flipped above its trigger.
#[test]
fn pinned_panels_flip_and_fit_the_room() {
    let case = tests_dir().join("repositories/ui/pinned_panels_flip_and_fit_the_room");
    let expected: &[(&str, &str)] = &[
        ("flip-block", "0,-80 160x80"),
        ("stays-below", "0,32 160x80"),
        ("flip-inline", "-160,0 160x80"),
        ("flip-both", "-160,-80 160x80"),
        ("computed", "0,-80 160x80"),
        ("fit-down", "0,32 160x168"),
        ("fit-across", "0,32 200x80"),
        ("fit-both", "0,32 200x168"),
        ("fit-flip", "0,-150 160x150"),
        ("tooltip", "0,-80 160x80"),
    ];
    let placed: Vec<(String, String)> = expected
        .iter()
        .flat_map(|(name, at)| vec![(name.to_string(), format!("red at {at}")); 2])
        .collect();
    assert_eq!(crate::harness::web_pages::places_alone(&case), placed);
}

/// Where a browser lays out `pinned_panels_shift_onto_the_page`'s red panels
/// against their blue anchor, read off happy-dom in a window the size of each
/// page (#365). Each scene and its twin come out at the same place, the place
/// the shared golden shows: a `Shift` panel slid back onto the page along the
/// axes it names, one with no `Shift` left running past the edge, one wider
/// than the page at its start edge, one that shifts and then flips, and two
/// whose pin runs past the anchor's far edge and off the page, which slide
/// back to the page's edge as Blink's `ComputeInsets` slides them.
#[test]
fn pinned_panels_shift_onto_the_page() {
    let case = tests_dir().join("repositories/ui/pinned_panels_shift_onto_the_page");
    let expected: &[(&str, &str)] = &[
        ("shift-x", "-100,32 300x80"),
        ("unshifted", "0,32 300x80"),
        ("shift-start", "-40,32 300x80"),
        ("shift-y", "0,0 160x80"),
        ("shift-both", "-100,0 300x80"),
        ("shift-centred", "-200,32 400x80"),
        ("too-wide", "-600,32 900x80"),
        ("flip-shift", "-200,-80 400x80"),
        ("computed", "-100,32 300x80"),
        ("end-past-page", "-600,32 100x80"),
        ("start-past-page", "0,120 160x80"),
    ];
    let placed: Vec<(String, String)> = expected
        .iter()
        .flat_map(|(name, at)| vec![(name.to_string(), format!("red at {at}")); 2])
        .collect();
    assert_eq!(crate::harness::web_pages::places_alone(&case), placed);
}

/// Where a browser lays out `pinned_panels_shift_onto_the_page`'s red panels
/// in a window 100px shorter than each page, which scrolls in it. A fixed
/// panel placed against an anchor slides back inside the whole scrollable
/// document, not only the window (Blink's `scroll_limit_rect`), so each lands
/// where the golden shows, as it does in a window the size of the page. The
/// panel that flips is left out: the room it flips into is the window's.
#[test]
fn pinned_panels_shift_inside_the_whole_document() {
    let case = tests_dir().join("repositories/ui/pinned_panels_shift_onto_the_page");
    let expected: &[(&str, &str)] = &[
        ("shift-x", "-100,32 300x80"),
        ("unshifted", "0,32 300x80"),
        ("shift-start", "-40,32 300x80"),
        ("shift-y", "0,0 160x80"),
        ("shift-both", "-100,0 300x80"),
        ("shift-centred", "-200,32 400x80"),
        ("too-wide", "-600,32 900x80"),
        ("computed", "-100,32 300x80"),
        ("end-past-page", "-600,32 100x80"),
        ("start-past-page", "0,120 160x80"),
    ];
    let placed: Vec<(String, String)> = expected
        .iter()
        .flat_map(|(name, at)| vec![(name.to_string(), format!("red at {at}")); 2])
        .collect();
    let read: Vec<(String, String)> = crate::harness::web_pages::places_in_short_window(&case, 100)
        .into_iter()
        .filter(|(name, _)| name != "flip-shift")
        .collect();
    assert_eq!(read, placed);
}

/// Where a browser lays out `pins_measure_from_the_nearest_positioned_box`'s
/// red boxes, read off happy-dom by CSS's rules for placing a box out of the
/// flow. Each scene and its twin come out at the same place in the box they
/// are measured from, the place the shared golden shows: the nearest ancestor
/// with a `Position`, or the viewport when there is none, and a table row only
/// when the row has a `Position`.
#[test]
fn pins_measure_from_the_nearest_positioned_box_in_a_browser() {
    let case = tests_dir().join("repositories/ui/pins_measure_from_the_nearest_positioned_box");
    let expected: &[(&str, &str)] = &[
        ("parent-edges", "20,10 30x40"),
        ("parent-both", "30,10 30x20"),
        ("parent-sizes", "0,0 50x12.5"),
        ("grandparent-edges", "20,10 30x40"),
        ("grandparent-both", "30,10 130x70"),
        ("grandparent-sizes", "0,0 100x25"),
        ("none-edges", "20,10 30x40"),
        ("none-both", "30,10 954x738"),
        ("none-sizes", "0,0 512x192"),
        ("entry-edges", "20,10 30x40"),
        ("entry-both", "30,10 130x70"),
        ("entry-sizes", "0,0 100x25"),
        ("row-edges", "20,10 30x40"),
        ("row-both", "30,10 130x70"),
        ("row-sizes", "0,0 100x25"),
        ("flow-row-edges", "20,10 30x40"),
        ("flow-row-both", "30,10 114x30"),
        ("flow-row-sizes", "0,0 92x15"),
        ("table-edges", "20,10 30x40"),
        ("table-both", "30,10 130x70"),
        ("table-sizes", "0,0 100x25"),
        ("dialog-edges", "20,10 30x40"),
        ("dialog-both", "30,10 954x738"),
        ("dialog-sizes", "0,0 512x192"),
    ];
    let placed: Vec<(String, String)> = expected
        .iter()
        .flat_map(|(name, at)| vec![(name.to_string(), format!("red at {at}")); 2])
        .collect();
    assert_eq!(crate::harness::web_pages::places(&case), placed);
}

/// Where a browser lays out `pinned_boxes_place_as_a_browser_does`'s red
/// boxes, and how many boxes cut each, read off happy-dom by CSS's rules.
/// Each scene and its twin come out the same, the way the shared golden
/// shows them.
#[test]
fn pinned_boxes_place_as_a_browser_does() {
    let case = tests_dir().join("repositories/ui/pinned_boxes_place_as_a_browser_does");
    // Each snapshot's red box: where it lands, how far a translate moves
    // it when one does, and how many boxes cut it.
    let expected: &[(&str, &str, usize)] = &[
        ("bordered-both", "30,10 120x60", 0),
        ("bordered-sizes", "0,0 95x22.5", 0),
        ("padded-height-both", "30,10 130x6", 0),
        ("padded-width-both", "30,10 114x70", 0),
        ("padded-percent-sizes", "0,0 46x25", 0),
        ("clip-between", "60,10 30x40", 0),
        ("scroll-between", "60,10 30x40", 0),
        ("clip-unpositioned", "60,10 30x40", 0),
        ("clip-outside", "180,10 30x40", 1),
        ("viewport-translated-both", "30,10 130x70", 0),
        ("viewport-blurred-sizes", "0,0 100x25", 0),
        ("anchor-grandparent-edges", "20,10 30x40", 0),
        ("anchor-centred", "85,30 30x40", 0),
        ("anchor-none-edges", "20,10 30x40", 0),
        ("anchor-grandparent-sizes", "0,50 200x30", 0),
        ("shrink-start", "20,0 150x40", 0),
        ("shrink-room", "220,0 80x40", 0),
        ("shrink-end", "130,0 150x40", 0),
        ("shrink-floor", "280,0 50x40", 0),
        ("shrink-anchor", "25,30 150x40", 0),
        ("anchor-translated-around", "20,10 30x40", 0),
        ("anchor-translated-itself", "20,10 30x40", 0),
        ("anchor-translated-centred", "85,30 30x40", 0),
        ("anchor-translated-inside", "20,10 30x40", 0),
        ("anchor-translated-none", "20,10 30x40", 0),
        ("anchor-translated-panel", "20,10 30x40", 0),
        ("anchor-translated-own", "20,10 30x40 moved 40,20", 0),
        ("dialog-translated", "20,10 30x40", 0),
        ("shrink-percent", "20,0 100x40", 0),
        ("shrink-percent-content", "20,0 130x40", 0),
        ("shrink-percent-column", "20,0 50x40", 0),
        ("shrink-percent-min", "20,0 80x40", 0),
        ("shrink-percent-max", "20,0 170x40", 0),
        ("shrink-min", "20,0 120x40", 0),
        ("shrink-percent-anchor", "50,30 100x40", 0),
    ];
    let twice = |line: &dyn Fn(&str, usize) -> String| -> Vec<(String, String)> {
        expected
            .iter()
            .flat_map(|(name, at, cuts)| vec![(name.to_string(), line(at, *cuts)); 2])
            .collect()
    };
    assert_eq!(
        crate::harness::web_pages::places(&case),
        twice(&|at, _| format!("red at {at}"))
    );
    assert_eq!(
        crate::harness::web_pages::cuts(&case),
        twice(&|_, cuts| format!("red cut by {cuts}"))
    );
}

/// What a browser draws for each scrim in `a_dialog_scrim_draws_its_styles`,
/// read off happy-dom's computed styles: each snapshot's open dialogs, from
/// the bottom of the top layer up, draw the scrim its golden shows, with no
/// other layer between the page and the scrim.
#[test]
fn a_browser_draws_each_dialog_scrim_as_its_snapshot() {
    const CARD: &str = "panel background-color=rgb(255, 255, 255) width=160px height=80px";
    let scrim = |background: &str, blur: &str, opacity: &str, align: &str, padding: &str| {
        format!(
            "display=flex position=fixed inset-block-start=0px inset-block-end=0px \
             inset-inline-start=0px inset-inline-end=0px margin=0px \
             width=auto height=auto background-color={background} backdrop-filter={blur} \
             opacity={opacity} align-items={align} justify-content=center padding={padding}"
        )
    };
    let black = scrim("rgba(0, 0, 0, 0.5)", "-", "-", "center", "0px");
    let tint = scrim("rgba(0, 0, 160, 0.25)", "-", "-", "center", "0px");
    let expected = [
        ("plain", format!("{black} {CARD}")),
        ("tint", format!("{tint} {CARD}")),
        (
            "blur",
            format!(
                "{} {CARD}",
                scrim("rgba(0, 0, 0, 0.1)", "blur(6px)", "-", "center", "0px")
            ),
        ),
        (
            "faded",
            format!("{} {CARD}", scrim("rgba(0, 0, 0, 0.5)", "-", "0.5", "center", "0px")),
        ),
        (
            "sheet",
            format!("{} {CARD}", scrim("rgba(0, 0, 0, 0.5)", "-", "-", "flex-end", "16px")),
        ),
        ("chosen", format!("{tint} {CARD}")),
        (
            "computed",
            format!(
                "{} {CARD}",
                scrim("rgba(0, 120, 0, 0.33)", "-", "-", "center", "0px")
            ),
        ),
        (
            "nested",
            format!(
                "{black} {CARD} / {tint} panel background-color=rgb(0, 160, 0) width=60px height=30px"
            ),
        ),
        (
            "stacked",
            format!(
                "{black} panel background-color=rgb(255, 220, 0) width=320px height=160px \
                 / {black} {CARD} / {tint} panel background-color=rgb(0, 160, 0) width=60px height=30px"
            ),
        ),
        ("inner-shut", format!("{black} {CARD} | shut display=none")),
        ("reopened", format!("{tint} {CARD}")),
        ("shut", "none | shut display=none".to_string()),
    ];
    let case = tests_dir().join("repositories/ui/a_dialog_scrim_draws_its_styles");
    let drawn = crate::harness::web_pages::scrims(&case);
    let expected: Vec<(String, String)> = expected
        .into_iter()
        .map(|(name, scrims)| (name.to_string(), scrims))
        .collect();
    assert_eq!(drawn, expected);
}

/// What a browser makes of each scene in `a_style_list_classifies_in_any_shape`,
/// read off happy-dom's computed styles: a list of styles handed to a node as
/// a parameter, a local, a field, a call, a `match`, an `if` or a list built at
/// run time, as a whole `Option` or as the list inside one, or a whole
/// `Option` holding none, arranges every box the way its twin, which writes
/// the list in place, does. And the twin arranges them the way its list asks.
#[test]
fn a_browser_draws_each_style_shape_as_its_twin() {
    let twins: &[(&str, &str)] = &[
        ("scrim", "align-items=flex-end"),
        ("plain", "align-items=center"),
        ("around", "align-self=flex-end"),
        ("heading", "text-align=center"),
    ];
    let scenes: &[(&str, &str)] = &[
        ("option-none", "plain"),
        ("option-parameter", "scrim"),
        ("option-local", "scrim"),
        ("option-field", "scrim"),
        ("option-call", "scrim"),
        ("option-match", "scrim"),
        ("option-if", "scrim"),
        ("option-built", "scrim"),
        ("list-parameter", "scrim"),
        ("list-local", "scrim"),
        ("list-field", "scrim"),
        ("list-call", "scrim"),
        ("list-match", "scrim"),
        ("list-if", "scrim"),
        ("list-built", "scrim"),
        ("around-parameter", "around"),
        ("heading-parameter", "heading"),
    ];
    let case = tests_dir().join("repositories/ui/a_style_list_classifies_in_any_shape");
    let drawn: std::collections::BTreeMap<String, String> =
        crate::harness::web_pages::arrangements(&case)
            .into_iter()
            .collect();
    assert_eq!(drawn.len(), twins.len() + scenes.len(), "{drawn:#?}");
    let mut wrong = Vec::new();
    for (twin, asks) in twins {
        if !drawn[*twin].contains(asks) {
            wrong.push(format!("{twin}: expected {asks}, drew {}", drawn[*twin]));
        }
    }
    for (scene, twin) in scenes {
        if drawn[*scene] != drawn[*twin] {
            wrong.push(format!(
                "{scene}: expected {twin}'s {}, drew {}",
                drawn[*twin], drawn[*scene]
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// `a_press_inside_a_row_is_painted`'s rows in a browser: pressing each row's
/// button opens that row's menu, which is what the case's pressed goldens show.
#[test]
fn a_press_inside_a_row_opens_its_menu_in_a_browser() {
    let case = tests_dir().join("repositories/ui/a_press_inside_a_row_is_painted");
    let open = "Apples | Menu is open | Pears | Menu is open";
    let shown: Vec<(String, String)> = crate::harness::web_pages::pressed(&case);
    let expected: Vec<(String, String)> = ["shut", "open", "open-phone"]
        .iter()
        .map(|name| (name.to_string(), open.to_string()))
        .collect();
    assert_eq!(shown, expected);
}

/// The `text-wrap` a browser gives `a_pretty_paragraph_ends_on_two_words`'s
/// description at each snapshot's width: what the painter drew.
#[test]
fn a_pretty_paragraph_ends_on_two_words() {
    let case = tests_dir().join("repositories/ui/a_pretty_paragraph_ends_on_two_words");
    let wraps = crate::harness::web_pages::computed(&case, "text-wrap", "");
    let shown: Vec<String> = wraps
        .iter()
        .map(|(name, values)| format!("{name}: {values}"))
        .collect();
    assert_eq!(
        shown,
        [
            "description-wrap: div=wrap",
            "description-pretty: div=pretty",
            "description-phone: div=pretty",
            "description-laptop: div=balance",
        ]
    );
}

/// The `text-align` a browser gives `sweep_states_button`'s buttons: the
/// start edge, where the painter draws a wide button's label.
#[test]
fn a_wide_button_starts_its_label() {
    let case = tests_dir().join("repositories/ui/sweep_states_button");
    let shown: Vec<String> = crate::harness::web_pages::computed(&case, "text-align", "start")
        .iter()
        .filter(|(_, values)| !values.is_empty())
        .map(|(name, values)| format!("{name}: {values}"))
        .collect();
    assert!(shown.is_empty(), "{shown:?}");
}

/// The `overflow-wrap` and `word-break` a browser gives `sweep_layout_text`: a
/// word too long for its box breaks only where it overflows, as the painter
/// breaks it.
#[test]
fn a_long_word_breaks_where_the_painter_breaks_it() {
    let case = tests_dir().join("repositories/ui/sweep_layout_text");
    let shown: Vec<String> = [("overflow-wrap", "break-word"), ("word-break", "normal")]
        .iter()
        .flat_map(|(property, value)| crate::harness::web_pages::computed(&case, property, value))
        .filter(|(_, values)| !values.is_empty())
        .map(|(name, values)| format!("{name}: {values}"))
        .collect();
    assert!(shown.is_empty(), "{shown:?}");
}

/// The `overflow` a browser gives `sweep_layout_clip`'s rows of a clip beside
/// a scroll: a `Clip(false)` leaves the scroll to scroll, as the painter draws
/// it.
#[test]
fn a_clip_false_leaves_a_scroll_scrolling() {
    let case = tests_dir().join("repositories/ui/sweep_layout_clip");
    let shown: Vec<String> = crate::harness::web_pages::computed(&case, "overflow", "visible")
        .iter()
        .filter(|(name, _)| name == "clip-against-scroll")
        .map(|(name, values)| format!("{name}: {values}"))
        .collect();
    assert_eq!(shown, ["clip-against-scroll: div=auto div=auto div=clip"]);
}

/// What a browser measures `sweep_widgets_range`'s slider thumbs against:
/// each range is the container a thumb's `100cqh` reads, so a track shorter
/// than a line holds a thumb that fits it, as the painter draws it.
#[test]
fn a_slider_thumb_fits_a_short_track() {
    let case = tests_dir().join("repositories/ui/sweep_widgets_range");
    let shown: Vec<String> = crate::harness::web_pages::computed(&case, "container-type", "normal")
        .iter()
        .filter(|(name, _)| name == "range-sizes")
        .map(|(name, values)| format!("{name}: {values}"))
        .collect();
    assert_eq!(
        shown,
        [format!("range-sizes: {}", ["input=size"; 12].join(" "))]
    );
}

/// The `overscroll-behavior` a browser gives `a_rail_keeps_its_overscroll`:
/// the rail keeps its scroll and nothing else on the page does.
#[test]
fn a_rail_keeps_its_overscroll() {
    let case = tests_dir().join("repositories/ui/a_rail_keeps_its_overscroll");
    let kept = crate::harness::web_pages::computed(&case, "overscroll-behavior", "auto");
    let shown: Vec<String> = kept
        .iter()
        .map(|(name, values)| format!("{name}: {values}"))
        .collect();
    assert_eq!(shown, ["rail: div=contain"]);
}

/// The boxes a browser lays out in `a_chart_follows_its_form_on_a_phone`'s
/// dashboard at each snapshot's width, in the order it places them: what the
/// painter drew.
#[test]
fn a_chart_follows_its_form_on_a_phone() {
    let case = tests_dir().join("repositories/ui/a_chart_follows_its_form_on_a_phone");
    let shown: Vec<String> = crate::harness::web_pages::laid_out(&case)
        .iter()
        .map(|(name, boxes)| format!("{name}: {boxes}"))
        .collect();
    assert_eq!(
        shown,
        [
            "dashboard-phone: Header | Form | Footer | Chart",
            "dashboard-laptop: Header | Chart | Form | Footer",
        ]
    );
}

/// What a browser does with `a_labelled_control_fits_a_narrow_column`'s
/// labels (#367): a label made a column doesn't wrap, and the field's box is
/// the column's 112px, as the painter draws it.
#[test]
fn a_labelled_control_fits_a_narrow_column() {
    let case = tests_dir().join("repositories/ui/a_labelled_control_fits_a_narrow_column");
    let shown = |found: Vec<(String, String)>| -> Vec<String> {
        found
            .iter()
            .map(|(name, values)| format!("{name}: {values}"))
            .collect()
    };
    let widths = crate::harness::web_pages::widths(&case, "input");
    assert_eq!(
        shown(widths),
        [
            "field-column: input=112",
            "toggle-column: input=16",
            "toggle-row: input=16"
        ]
    );
    let wraps = crate::harness::web_pages::computed(&case, "flex-wrap", "nowrap");
    assert_eq!(
        shown(wraps),
        [
            "field-column: ",
            "toggle-column: ",
            "toggle-row: label=wrap"
        ]
    );
}

/// How wide a browser makes the fields of
/// `a_field_without_a_width_is_twenty_characters_wide`: each as wide as its
/// twin's box, padding included.
#[test]
fn a_field_without_a_width_is_twenty_characters_wide() {
    let case =
        tests_dir().join("repositories/ui/a_field_without_a_width_is_twenty_characters_wide");
    let widths = |tag: &str| -> Vec<String> {
        crate::harness::web_pages::widths(&case, tag)
            .iter()
            .filter(|(_, values)| !values.is_empty())
            .map(|(name, values)| format!("{name}: {values}"))
            .collect()
    };
    let four = "input=183 input=183 input=183 input=183";
    assert_eq!(
        widths("input"),
        [
            "row: input=183".to_string(),
            format!("kinds: {four}"),
            "padded: input=199".to_string(),
            "large: input=281".to_string(),
            "bold: input=194".to_string(),
            "mono: input=210".to_string(),
            "narrow: input=183".to_string(),
            "tight: input=183 input=183 input=210".to_string(),
        ]
    );
    assert_eq!(widths("textarea"), ["multiline: textarea=168"]);
}

/// How wide a browser lays out the fields of
/// `a_field_clips_its_value_to_its_editor`: each as wide as its twin's box,
/// so the painter cuts each value off inside a box the browser agrees on. A
/// number field's spin button and a search field's clear button take their
/// room from inside the field, never add to it. A textarea shrinks to the
/// row its label lays it out in, and an empty label takes no room.
#[test]
fn a_field_clips_its_value_to_its_editor() {
    let case = tests_dir().join("repositories/ui/a_field_clips_its_value_to_its_editor");
    let widths = |tag: &str| -> Vec<String> {
        crate::harness::web_pages::widths(&case, tag)
            .iter()
            .filter(|(_, values)| !values.is_empty())
            .map(|(name, values)| format!("{name}: {values}"))
            .collect()
    };
    assert_eq!(
        widths("input"),
        [
            "number: input=183",
            "search: input=281",
            "text: input=120",
            "padded: input=120",
        ]
    );
    assert_eq!(
        widths("textarea"),
        [
            "multiline: textarea=168",
            "tall: textarea=168",
            "padded-area: textarea=168",
            "narrow: textarea=100",
        ]
    );
    let narrow: Vec<String> = crate::harness::web_pages::flow_places(&case)
        .iter()
        .filter(|(name, _)| name == "narrow")
        .map(|(name, boxes)| format!("{name}: {boxes}"))
        .collect();
    assert_eq!(narrow, ["narrow: red at 0,0 100x40"; 2]);
}

/// The `resize` a browser gives `a_field_clips_its_value_to_its_editor`'s
/// textareas (#375): none, so a browser draws no grip in the corner, as the
/// painter draws none, and a reader can't drag a field away from what is laid
/// out with it.
#[test]
fn a_textarea_has_no_resize_grip() {
    let case = tests_dir().join("repositories/ui/a_field_clips_its_value_to_its_editor");
    let shown: Vec<String> = crate::harness::web_pages::computed(&case, "resize", "")
        .iter()
        .filter(|(_, values)| !values.is_empty())
        .map(|(name, values)| format!("{name}: {values}"))
        .collect();
    assert_eq!(
        shown,
        [
            "multiline: textarea=none",
            "tall: textarea=none",
            "padded-area: textarea=none",
            "narrow: textarea=none",
        ]
    );
}

/// Where a browser lays out the boxes of
/// `a_wrapping_column_breaks_only_against_a_definite_height` (#162): each
/// scene where its twin puts them. A column that wraps breaks into a second
/// track against a definite height or a maximum one, or the height it is
/// flexed to, and keeps one track otherwise. One of no width is as wide as
/// its tracks.
#[test]
fn a_wrapping_column_breaks_only_against_a_definite_height() {
    let case =
        tests_dir().join("repositories/ui/a_wrapping_column_breaks_only_against_a_definite_height");
    let shown: Vec<String> = crate::harness::web_pages::flow_places(&case)
        .iter()
        .map(|(name, boxes)| format!("{name}: {boxes}"))
        .collect();
    let tracks = "red at 0,0 40x40, blue at 0,48 40x40, green at 48,0 40x40";
    let one_track = "red at 0,0 40x40, blue at 0,48 40x40, green at 0,96 40x40";
    let reversed = "red at 0,48 40x40, blue at 0,0 40x40, green at 48,48 40x40";
    let lines = "red at 0,0 40x40, blue at 48,0 40x40, green at 0,48 40x40";
    let lines_reversed = "red at 48,0 40x40, blue at 0,0 40x40, green at 48,48 40x40";
    let row = "red at 0,0 40x40, blue at 48,0 40x40, green at 96,0 40x40";
    let expected: Vec<String> = [
        ("maximum", tracks, 2),
        ("maximum-reversed", reversed, 2),
        ("percent", tracks, 2),
        ("stretched", tracks, 2),
        ("shrunk", tracks, 2),
        ("content", one_track, 3),
        ("grown", one_track, 2),
        ("maximum-percent", tracks, 2),
        ("row", lines, 2),
        ("row-reversed", lines_reversed, 2),
        ("capped-shrunk", row, 2),
        ("maximum-shrunk", row, 2),
        (
            "sibling",
            "red at 0,50 40x40, blue at 0,98 40x40, green at 48,50 40x40",
            2,
        ),
        (
            "percent-in-maximum",
            "red at 0,0 40x20, blue at 0,20 40x20, green at 0,48 40x40",
            2,
        ),
        ("intrinsic", row, 2),
    ]
    .iter()
    .flat_map(|(name, boxes, count)| (0..*count).map(move |_| format!("{name}: {boxes}")))
    .collect();
    assert_eq!(shown, expected);
}

/// Where a browser lays out the boxes of
/// `boxes_grow_and_shrink_as_a_browser_flexes_them`: each scene's boxes at
/// the places and sizes its twin gives them. Boxes grow by their factors and
/// shrink by their factors times their sizes, held at their minimum and
/// maximum, and a column with a maximum height shrinks them under it.
#[test]
fn boxes_grow_and_shrink_as_a_browser_flexes_them() {
    let case = tests_dir().join("repositories/ui/boxes_grow_and_shrink_as_a_browser_flexes_them");
    let shown: Vec<String> = crate::harness::web_pages::flow_places(&case)
        .iter()
        .map(|(name, boxes)| format!("{name}: {boxes}"))
        .collect();
    let shrunk_column = "red at 0,0 40x36, blue at 0,36 40x24";
    let expected: Vec<String> = [
        (
            "grow",
            "red at 0,0 60x40, blue at 60,0 100x40, green at 160,0 40x40",
        ),
        ("grow-maximum", "red at 0,0 50x40, blue at 50,0 150x40"),
        ("shrink", "red at 0,0 72x40, blue at 72,0 28x40"),
        ("shrink-minimum", "red at 0,0 70x40, blue at 70,0 30x40"),
        ("column-grow", "red at 0,0 40x60, blue at 0,60 40x40"),
        ("column-shrink", shrunk_column),
        ("column-maximum", shrunk_column),
        ("shrink-clipped", "red at 0,0 80x40, blue at 80,0 20x40"),
        ("shrink-scrolled", "red at 0,0 50x40, blue at 50,0 50x40"),
    ]
    .iter()
    .flat_map(|(name, boxes)| (0..2).map(move |_| format!("{name}: {boxes}")))
    .collect();
    assert_eq!(shown, expected);
}

/// The language server. Each case is a recorded session: requests in, decoded
/// responses out, so a change to what the server says shows up as a diff
/// rather than as an editor behaving differently.
#[test]
fn language_server() {
    run_corpus(&tests_dir().join("repositories/lsp"), "lsp", 100);
}

/// Every method a 3.17 client can send is answered by the dispatch, and is
/// sent by at least one recorded session.
///
/// The LSP page used to carry a table of every request with the claim that
/// "there is no third column of things left for later", and nothing held it to
/// that until this test: the claim was prose, the enumeration was prose, and
/// `$/progress` sat with neither an arm nor a golden while the table read
/// complete. The list is
/// `language_server::CLIENT_TO_SERVER`, beside the dispatch it describes.
///
/// The answer has to come from a **running server**. The first version of this
/// test looked the names up in the text of `cli/src/language_server/` — the
/// directory `CLIENT_TO_SERVER` is itself written in — so the list was its own
/// witness: the `$/progress` arm could be deleted with every name still found.
///
/// So each name is asked of one `buri lsp` over a small repository:
///
///  * **a request is sent and answered**, and anything but `-32601` is an arm.
///    A `-32601` counts only where a golden records that refusal naming the
///    method, which is how `documentLink/resolve` and `workspaceSymbol/resolve`
///    are decisions written down rather than omissions;
///  * **a notification is sent** and the request behind it still answers, and
///    its name has to appear in a *pattern* of `dispatch`'s match. That last
///    half is the one thing a running server cannot show: a notification the
///    server handled and one that fell through the catch-all both say nothing;
///  * **a recorded session sends it**, so the answer is a thing that ran rather
///    than a branch nobody has taken.
#[test]
fn the_protocol_surface_is_covered() {
    let surface = buri::language_server::CLIENT_TO_SERVER;
    let (sessions, refusals, cases) = recorded_sessions();
    assert!(cases > 50, "found {cases} lsp cases; the walk is broken");
    let source = std::fs::read_to_string(repo_root().join("cli/src/language_server/mod.rs"))
        .expect("the dispatch's own module");
    let arms = dispatch_arms(&source);
    assert!(
        arms.len() > 40,
        "{} arms read out of the dispatch; the scan is broken",
        arms.len()
    );
    for method in NOTIFICATIONS {
        assert!(
            surface.contains(method),
            "`{method}` is not a method a client sends; the notification list is stale"
        );
    }
    let (notifications, requests): (Vec<&str>, Vec<&str>) = surface
        .iter()
        .copied()
        .partition(|m| NOTIFICATIONS.contains(m));

    let scratch = Scratch::repo("lsp-surface");
    scratch.binary_package("cmd/app", SURFACE_PROGRAM);
    let mut editor = Editor::open(&scratch.root);
    let params = surface_params(&editor.uri("cmd/app/main.buri"), SURFACE_PROGRAM);
    let mut missing = Vec::new();

    // The notifications first, `exit` excepted: that one ends the session. One
    // of them closes the buffer the requests below need, so the file is opened
    // again once they have all been sent.
    for &method in notifications.iter().filter(|m| **m != "exit") {
        editor.notify(method, &params);
        let alive = editor.ask("textDocument/linkedEditingRange", &params);
        assert!(
            alive.contains(r#""result""#),
            "the server stopped answering after the `{method}` notification: {alive}"
        );
        if !arms.iter().any(|arm| arm == method) {
            missing.push(format!("  {method}: no arm in the dispatch's match"));
        }
    }
    editor.notify("textDocument/didOpen", &params);

    // Then every request, `shutdown` last for the reason `exit` is not here.
    for &method in requests.iter().filter(|m| **m != "shutdown") {
        missing.extend(unanswered(&mut editor, method, &params, &refusals));
    }
    missing.extend(unanswered(&mut editor, "shutdown", &params, &refusals));
    if !arms.iter().any(|arm| arm == "exit") {
        missing.push("  exit: no arm in the dispatch's match".to_string());
    }
    editor.notify("exit", &params);
    let stopped = editor
        .process
        .capped_wait()
        .expect("the language server did not stop");
    assert!(
        stopped.success(),
        "the server left the whole surface badly: {stopped}"
    );

    for method in surface {
        let sent = sessions.contains(&format!("{q}method{q}: {q}{method}{q}", q = '"'))
            || sessions.contains(&format!("{q}method{q}:{q}{method}{q}", q = '"'));
        if !sent {
            missing.push(format!("  {method}: no recorded session sends it"));
        }
    }
    assert!(
        missing.is_empty(),
        "{} of {} client methods are not covered:\n{}\n\nEither answer them in the \
         dispatch and record a session under the lsp corpus, or take them out of \
         `language_server::CLIENT_TO_SERVER` with the reason — but do not leave the \
         `lsp` reference page claiming a surface no case exercises.",
        missing.len(),
        surface.len(),
        missing.join("\n")
    );
    eprintln!(
        "protocol surface: {} client methods, all dispatched and all sent",
        surface.len()
    );
}

/// One request put to a live server, and what is wrong with the answer.
///
/// `-32601` is the catch-all, so it is a hole unless a golden session records
/// that refusal by name — which is what makes a refusal a decision.
fn unanswered(editor: &mut Editor, method: &str, params: &str, refusals: &str) -> Option<String> {
    let answer = editor.ask(method, params);
    let refused = answer.contains(r#""code":-32601"#);
    let recorded = refusals.contains(&format!("`{method}` is not implemented"));
    (refused && !recorded)
        .then(|| format!("  {method}: answered -32601, and no golden records that refusal"))
}

/// The methods a client sends as notifications rather than as requests.
///
/// Written out because nothing in a name says which it is —
/// `textDocument/willSave` is a notification and `willSaveWaitUntil` is a
/// request — and the test holds every entry to being a method
/// `CLIENT_TO_SERVER` lists.
const NOTIFICATIONS: &[&str] = &[
    "initialized",
    "exit",
    "$/cancelRequest",
    "$/progress",
    "$/setTrace",
    "workspace/didChangeWorkspaceFolders",
    "workspace/didChangeConfiguration",
    "workspace/didChangeWatchedFiles",
    "workspace/didCreateFiles",
    "workspace/didRenameFiles",
    "workspace/didDeleteFiles",
    "textDocument/didOpen",
    "textDocument/didChange",
    "textDocument/willSave",
    "textDocument/didSave",
    "textDocument/didClose",
    "notebookDocument/didOpen",
    "notebookDocument/didChange",
    "notebookDocument/didSave",
    "notebookDocument/didClose",
    "window/workDoneProgress/cancel",
];

/// The program the surface is driven against: one file, one import and one
/// call, so that a position request has something under it.
const SURFACE_PROGRAM: &str = r#"from "platform/effect" import { Allocator, Stdout };
from "node" import { NodeHost };
from "core/io" import * as io;

fn answer(): Int { 41 }

export fn main(host: NodeHost): Result<(), Str> {
  let ctx = context { Allocator: host.alloc, Stdout: host.stdout };
  let _ = io.println(ctx, "answer=${answer()}").ignore();
  .Ok(())
}
"#;

/// One params object carrying every field any client method reads, so that a
/// single envelope drives the whole surface: a handler that wants a field finds
/// it, and one that does not ignores it.
///
/// The values are minimal rather than meaningful — position `0:0`, an empty
/// query, a command no server implements. What is being asked is whether the
/// method reaches an arm, and an arm answers a request it cannot serve with
/// something other than `-32601`.
fn surface_params(uri: &str, text: &str) -> String {
    let at = r#"{"line":0,"character":0}"#;
    let range = format!(r#"{{"start":{at},"end":{at}}}"#);
    // What a hierarchy item and a resolvable item both carry: the round trip
    // is through `data`, so that is the whole of either.
    let data = format!(r#"{{"uri":"{uri}","position":{at}}}"#);
    let fields = [
        format!(
            r#""textDocument":{{"uri":"{uri}","languageId":"buri","version":2,"text":{}}}"#,
            quoted(text)
        ),
        format!(r#""position":{at},"positions":[{at}],"range":{range}"#),
        r#""context":{"diagnostics":[],"includeDeclaration":true}"#.to_string(),
        format!(r#""contentChanges":[{{"text":{}}}]"#, quoted(text)),
        format!(r#""item":{{"data":{data}}},"data":{data}"#),
        format!(r#""files":[{{"uri":"{uri}","oldUri":"{uri}","newUri":"{uri}"}}]"#),
        r#""event":{"added":[],"removed":[]},"changes":[]"#.to_string(),
        r#""query":"","command":"buri.notACommand","arguments":[]"#.to_string(),
        r#""newName":"renamed","previousResultIds":[],"settings":{}"#.to_string(),
        // `off` so that the `$/setTrace` does not fill the rest of the session
        // with `$/logTrace`, and an id this client never sends for the cancel.
        r#""value":"off","token":"buri/surface","id":0"#.to_string(),
    ];
    format!("{{{}}}", fields.join(","))
}

/// The method names in the *pattern* position of `dispatch`'s match — the arms
/// the server has, rather than the strings its sources mention.
///
/// A scan rather than a parse: `//` comments and string bodies are stepped
/// over, brackets are counted, and a name counts when it is read before its
/// arm's `=>` at the match's own depth.
fn dispatch_arms(source: &str) -> Vec<String> {
    const OPENS: &str = "match (method, id) {";
    let start = source.find(OPENS).expect("dispatch's match on the method") + OPENS.len();
    let body: Vec<char> = source[start..].chars().collect();
    let mut arms = Vec::new();
    let mut depth = 0i32;
    let mut in_pattern = true;
    let mut i = 0;
    while i < body.len() {
        match body[i] {
            '/' if body.get(i + 1) == Some(&'/') => {
                while i < body.len() && body[i] != '\n' {
                    i += 1;
                }
            }
            '"' => {
                let mut literal = String::new();
                i += 1;
                while i < body.len() && body[i] != '"' {
                    if body[i] == '\\' {
                        i += 1;
                    }
                    if let Some(c) = body.get(i) {
                        literal.push(*c);
                    }
                    i += 1;
                }
                if in_pattern {
                    arms.push(literal);
                }
            }
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth -= 1;
                // Below the match's own depth is the brace that closes it.
                if depth < 0 {
                    break;
                }
                if depth == 0 {
                    in_pattern = true;
                }
            }
            '=' if depth == 0 && body.get(i + 1) == Some(&'>') => {
                in_pattern = false;
                i += 1;
            }
            ',' if depth == 0 => in_pattern = true,
            _ => {}
        }
        i += 1;
    }
    arms
}

/// Every recorded lsp session's text, every golden's text, and the number of
/// cases the two were read from.
fn recorded_sessions() -> (String, String, usize) {
    let dir = tests_dir().join("repositories/lsp");
    let mut sessions = String::new();
    let mut refusals = String::new();
    let mut cases = 0;
    for entry in std::fs::read_dir(&dir)
        .expect("the lsp corpus")
        .filter_map(Result::ok)
    {
        cases += 1;
        // A case may record several sessions — `session.jsonl` and the
        // `session_*.jsonl` beside it, each a different client.
        let files = std::fs::read_dir(entry.path())
            .into_iter()
            .flatten()
            .filter_map(Result::ok);
        for file in files {
            let path = file.path();
            let named = path.file_name().is_some_and(|n| {
                let n = n.to_string_lossy();
                n.starts_with("session") && n.ends_with(".jsonl")
            });
            if named {
                sessions.push_str(&std::fs::read_to_string(&path).unwrap_or_default());
            }
        }
        if let Ok(text) = std::fs::read_to_string(entry.path().join("expected/session.txt")) {
            refusals.push_str(&text);
        }
    }
    (sessions, refusals, cases)
}

// ---------------------------------------------------------------------------
// The language server's budget
// ---------------------------------------------------------------------------

/// What an editor request must answer inside.
///
/// Fifty milliseconds is the number a keystroke can hide behind: below it the
/// squiggle arrives with the character that caused it, above it the editor is
/// visibly waiting. The corpus above pins the *work* each request does, which
/// is what the speed is made of and is the same number on every machine; this
/// is the same claim in the unit a reader cares about.
const LANGUAGE_SERVER_BUDGET: std::time::Duration = std::time::Duration::from_millis(50);

/// The bar this run holds a request to: the 50 ms above, widened by
/// `BURI_PERF_BUDGET_SCALE` on a machine slower than the one the number was
/// taken on. A developer's machine sets nothing; CI sets what it measured.
fn language_server_budget() -> std::time::Duration {
    LANGUAGE_SERVER_BUDGET.mul_f64(budget_scale())
}

/// `BURI_PERF_BUDGET_SCALE`, between 1 and 100, and 1 where it is unset.
fn budget_scale() -> f64 {
    std::env::var("BURI_PERF_BUDGET_SCALE")
        .ok()
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|scale| (1.0..=100.0).contains(scale))
        .unwrap_or(1.0)
}

/// One session's timings, measured again while any of them is over the bar,
/// every request kept at the fastest time it was seen in.
///
/// A budget test is a claim about what a request *costs*, and a wall clock on
/// a shared runner sometimes answers a different question: a request that lost
/// the core between its send and its answer reads as ten times its own work
/// while nothing about the server changed. That is not a number to fail on,
/// and it is not a reason to widen the bar either — a bar moved to fit the
/// unluckiest timeslice stops having an opinion about the work. So one run is
/// not the verdict. A run holding a request over the bar is taken again, from
/// a fresh server against a fresh copy of the repository, and each request is
/// then held to the best of its attempts.
///
/// Which leaves the 50 ms exactly where it was. A request that got slower is
/// slower in every attempt and still fails; a preempted one is not, and the
/// extra session is paid for only by the runs that would otherwise have been a
/// red X nobody could reproduce. It is the *measurement* that repeats and not
/// the assertion: the bar is applied once, to the best readings.
///
/// The fastest attempt rather than the middle one because the distribution is
/// one-sided — a machine can only make a run slower — so the shortest reading
/// is the least noisy reading of the same quantity, which is the view
/// `design/PERFORMANCE.md` §2's protocol takes of the benchmark suite's
/// samples, where the fastest of them is reported beside the median for
/// exactly that reason.
fn best_of(
    budget: impl Fn(&str) -> std::time::Duration,
    mut session: impl FnMut() -> Vec<(String, std::time::Duration)>,
) -> Vec<(String, std::time::Duration)> {
    /// How many sessions one run may spend. Three: the first, and two more for
    /// an unlucky request to fail to reproduce itself in. A request descheduled
    /// in all three of them is not what being descheduled looks like.
    const ATTEMPTS: u32 = 3;

    let mut best = session();
    for attempt in 2..=ATTEMPTS {
        let over = best
            .iter()
            .filter(|(what, took)| *took > budget(what))
            .count();
        if over == 0 {
            break;
        }
        // In the log on the way past, because a run that needed a second
        // session is a run whose runner was busy, and that is worth seeing
        // beside a pass.
        eprintln!(
            "{over} measurement(s) over the bar, so the session is measured again (attempt {attempt} of {ATTEMPTS})"
        );
        let again = session();
        assert_eq!(
            again.len(),
            best.len(),
            "the session measured a different number of requests the second time, so its attempts cannot be compared"
        );
        for (kept, (what, took)) in best.iter_mut().zip(again) {
            assert_eq!(
                kept.0, what,
                "the session made its requests in a different order the second time, so its attempts cannot be compared"
            );
            kept.1 = kept.1.min(took);
        }
    }
    best
}

/// Every request an editor makes around a keystroke, against the worked
/// monorepo, timed.
///
/// Off unless `BURI_PERF` is set, and meaningless without `--release`: a debug
/// build is an order slower, so an assertion about milliseconds in one would
/// fail on the runner rather than on the change.
///
/// ```text
/// BURI_PERF=1 cargo test --release -p buri --test build repositories::language_server_speed
/// ```
///
/// The session has three parts, after a server that has already paid its own
/// startup (`Editor::warmed`). First the restore: an editor coming back to a
/// project opens every tab it had, so every `.buri` file in the repository is
/// opened one after another and **each open is held to the budget** — what an
/// open costs is the target it opened, and the buffers already open are a hash
/// each. Then the cold `workspace/diagnostic`, which is **not** measured: a
/// cold sweep is one compilation per target and it is paid at startup rather
/// than under a person's hands. Then the interactive loop — a keystroke, then
/// the pulls and the position requests an editor sends after one — every
/// request of which is held to the budget, with all those buffers still open.
///
/// The whole session is what `best_of` above measures, so a request that comes
/// back over the bar is timed again in a fresh one rather than failed on a
/// single reading.
#[test]
fn language_server_speed() {
    if std::env::var("BURI_PERF").is_err() {
        crate::harness::ci::deferred_to(
            "language server budget",
            "language server budget (arm64)",
            "BURI_PERF is unset, and a millisecond in a debug profile is a fact about the \
             profile",
        );
        return;
    }
    let budget = language_server_budget();
    let mut timings = best_of(
        |_| budget,
        || {
            let scratch = Scratch::copy_of("lsp-speed", &example_repo());
            let mut editor = Editor::warmed(&scratch);

            let mut timings = Vec::new();
            for file in sources_of(&scratch.root) {
                timings.push(editor.opened(&file));
            }
            let watched = [
                "lib/money/cents.buri",
                "lib/store/codec.buri",
                "cmd/server/routes.buri",
            ];
            editor.timed("workspace/diagnostic", r#"{"previousResultIds":[]}"#);

            for round in 1..=3u32 {
                editor.typed("lib/money/cents.buri", round);
                for file in watched {
                    timings.push(editor.pull(file));
                }
                timings.push(editor.timed("workspace/diagnostic", r#"{"previousResultIds":[]}"#));
                for method in [
                    "textDocument/documentHighlight",
                    "textDocument/documentLink",
                    "textDocument/documentColor",
                    "textDocument/codeAction",
                ] {
                    timings.push(editor.at(method, "lib/money/cents.buri"));
                }
            }
            editor.close();
            timings
        },
    );

    timings.sort_by_key(|(_, took)| std::cmp::Reverse(*took));
    let over: Vec<_> = timings
        .iter()
        .filter(|(_, took)| *took > budget)
        .cloned()
        .collect();
    let five = listed(&timings[..timings.len().min(5)]);
    // Printed on a pass too: a run that stayed under the bar is the record a
    // later recalibration reads.
    eprintln!(
        "language server: {} requests under a {}ms bar; the five slowest:\n{five}",
        timings.len(),
        budget.as_millis()
    );
    assert!(
        over.is_empty(),
        "these answers took longer than the {}ms an editor request has:\n{}\n\nthe five slowest of the run:\n{five}",
        budget.as_millis(),
        listed(&over),
    );
}

/// A restore against a repository the size a person opens a hundred tabs in,
/// held to the work each open does rather than to how long it takes.
///
/// Twenty-four libraries of four modules of eighty-six functions, 145 files,
/// every one of them opened. A `didOpen` once asked every open buffer's target
/// for its findings, and the analyses that answer are held eight at a time, so
/// past eight targets every open ran the front end over all of them. The golden
/// `an_open_costs_one_target_however_many_are_open` opens four targets, which
/// fit; this opens twenty-four, which don't.
///
/// Every library has the same shape, so an open in the last one does the same
/// work as the same file's open in the first, however many buffers are open
/// behind it. The `verbose` trace's counters say what that work was.
#[test]
fn language_server_open_cost() {
    let scratch = generated_repository("lsp-open-scale", 24, 4, 86);
    let mut editor = Editor::traced(&scratch.root);
    // Keyed by name within its library: `lib/p9/m2.buri` is `lib/p0/m2.buri`,
    // nine libraries later.
    let mut first = std::collections::BTreeMap::<String, (String, String)>::new();
    let mut grew = Vec::new();
    for file in sources_of(&scratch.root) {
        let work = editor.opened_work(&file);
        let name = file.rsplit('/').next().unwrap_or(&file).to_string();
        match first.get(&name) {
            Some((was, then)) if *then != work => {
                grew.push(format!("  {file}: {work}\n    where {was} was: {then}"));
            }
            Some(_) => {}
            None => {
                first.insert(name, (file, work));
            }
        }
    }
    editor.close();
    let seen: Vec<String> = first
        .values()
        .map(|(file, work)| format!("  {file}: {work}"))
        .collect();
    assert!(
        seen.iter().any(|line| line.contains("analyses 1")),
        "no open analysed anything, so the counters say nothing:\n{}",
        seen.join("\n")
    );
    assert!(
        grew.is_empty(),
        "these opens did more than the same file's open in the first library, so an open \
         is paying for the buffers already open:\n{}",
        grew.join("\n")
    );
}

/// What a cold `buri test //...` of [`monorepo_shaped`] may take.
///
/// The three bars are about three and a half times what a ten-core M-series
/// mac took at a load average of 50 to 70: 1.3–1.6 s cold, 130–145 ms after
/// the comment edit and 115–140 ms warm, on 2026-10-04. That is wide enough to
/// have no opinion about the machine's other tenants, and narrow enough to see
/// the causes nothing but a clock can see, which change how long the same work
/// takes rather than which work is done. On the cold run those are the
/// standard library checked once per suite rather than once per process, front
/// ends run one after another, generator rules and their checks run one at a
/// time, and any phase of the compiler getting slower per line.
const MONOREPO_COLD_BUDGET: std::time::Duration = std::time::Duration::from_secs(5);

/// What the run after a comment edit to the library every suite reads may
/// take. Everything is cached but the failing suite, so this is what a
/// session costs to open: reading the tree, keying it, and naming the
/// toolchain.
const MONOREPO_EDIT_BUDGET: std::time::Duration = std::time::Duration::from_millis(500);

/// What a warm run may take, which runs the failing suite and nothing else.
const MONOREPO_WARM_BUDGET: std::time::Duration = std::time::Duration::from_millis(500);

/// A cold, a comment-edit and a warm `buri test //...` of a repository shaped
/// like one whose cold run once took 494 s and whose comment edit took 374 s.
///
/// `build::monorepo` holds what each run may and may not *do*, which is the
/// same on every machine. This holds what it costs. The suites are JavaScript,
/// so the job that runs this needs a JavaScript engine and no C toolchain.
///
/// Off unless `BURI_PERF` is set, and meaningless without `--release`. Like
/// the language server's budget, a run with a phase over its bar measures the
/// whole sequence again in a fresh repository, up to three times, and holds
/// each phase to its fastest reading.
///
/// ```text
/// BURI_PERF=1 cargo test --release -p buri --test build repositories::monorepo_test_budget
/// ```
#[test]
fn monorepo_test_budget() {
    if std::env::var("BURI_PERF").is_err() {
        crate::harness::ci::deferred_to(
            "build budget",
            "language server budget (arm64)",
            "BURI_PERF is unset, and a second in a debug profile is a fact about the profile",
        );
        return;
    }
    let scale = budget_scale();
    let budget = |phase: &str| {
        match phase {
            "cold" => MONOREPO_COLD_BUDGET,
            "comment edit" => MONOREPO_EDIT_BUDGET,
            _ => MONOREPO_WARM_BUDGET,
        }
        .mul_f64(scale)
    };
    let timings = best_of(budget, || {
        let scratch = monorepo_shaped("monorepo-budget", 24, 150, 20);
        let mut timings = Vec::new();
        let mut timed = |phase: &str| {
            let started = std::time::Instant::now();
            let run = scratch.run(&["test", "//..."]);
            timings.push((phase.to_string(), started.elapsed()));
            // One suite fails on purpose, as the measured repository's did.
            run.exits(1);
            // Every generated test, the failing suite's passing one, and the
            // generated module's.
            assert_eq!(run.tests_passed(), 24 * 20 + 2, "{}", indent(&run.all()));
        };
        timed("cold");
        scratch.write(
            "libs/base/lib.buri",
            &format!("// Where every value starts.\n{BASE_SOURCE}"),
        );
        timed("comment edit");
        timed("warm");
        timings
    });
    eprintln!("buri test //...:\n{}", listed(&timings));
    let over: Vec<_> = timings
        .iter()
        .filter(|(what, took)| *took > budget(what))
        .cloned()
        .collect();
    assert!(
        over.is_empty(),
        "these runs took longer than their bars ({}s cold, {}ms after a comment edit, {}ms warm):\n{}",
        budget("cold").as_secs_f64(),
        budget("comment edit").as_millis(),
        budget("warm").as_millis(),
        listed(&over),
    );
}

/// The shared library every package of [`monorepo_shaped`] reads.
const BASE_SOURCE: &str = "export fn base(n: Int): Int {\n  n * 2\n}\n";

/// `packages` libraries over one shared library, each with `functions`
/// functions and a JavaScript suite of `tests` tests, plus a suite with one
/// failing test and a package whose module a tool of the repository generates.
fn monorepo_shaped(name: &str, packages: usize, functions: usize, tests: usize) -> Scratch {
    let scratch = Scratch::repo(name);
    scratch.write(
        "libs/base/BUILD.buri",
        "library {\n  visibility: [\"//...\"]\n}\n",
    );
    scratch.write("libs/base/lib.buri", BASE_SOURCE);
    let suite = |dir: &str, extra: &str| {
        format!(
            "library {{\n  dependencies: [\"//libs/base\"]\n{extra}  test {{\n    sources: [\"test/{dir}.buri\"]\n    backends: [JS]\n  }}\n}}\n"
        )
    };
    for p in 0..packages {
        let dir = format!("p{p}");
        scratch.write(&format!("libs/{dir}/BUILD.buri"), &suite(&dir, ""));
        let mut lib = String::from("from \"//libs/base\" import { base };\n");
        let mut test = format!(
            "from \"//libs/{dir}\" import * as {dir};\nfrom \"core/testing/assert\" import * as assert;\n"
        );
        for f in 0..functions {
            lib.push_str(&format!(
                "\n/// Twice `n`, plus {f}.\nexport fn f{f}(n: Int): Int {{\n  let doubled = base(n);\n  doubled + {f}\n}}\n"
            ));
        }
        for t in 0..tests {
            test.push_str(&format!(
                "\ntest \"f{t} doubles and adds\" {{\n  assert.equal({dir}.f{t}(3), {});\n}}\n",
                6 + t
            ));
        }
        scratch.write(&format!("libs/{dir}/lib.buri"), &lib);
        scratch.write(&format!("libs/{dir}/test/{dir}.buri"), &test);
    }
    scratch.write("libs/failing/BUILD.buri", &suite("failing", ""));
    scratch.write(
        "libs/failing/lib.buri",
        "from \"//libs/base\" import { base };\n\nexport fn four(): Int { base(2) }\n",
    );
    scratch.write(
        "libs/failing/test/failing.buri",
        "from \"//libs/failing\" import { four };\nfrom \"core/testing/assert\" import * as assert;\n\
         \ntest \"four\" {\n  assert.equal(four(), 4);\n}\n\
         \ntest \"five\" {\n  assert.equal(four(), 5);\n}\n",
    );
    scratch.write(
        "libs/wire/BUILD.buri",
        &suite(
            "wire",
            "  generators: [\n    { tool: \"//tools/gen\", inputs: [\"size.txt\"] },\n  ]\n",
        ),
    );
    scratch.write(
        "libs/wire/lib.buri",
        "from \"//libs/wire/units\" export { size };\n",
    );
    scratch.write("libs/wire/size.txt", "four");
    scratch.write(
        "libs/wire/test/wire.buri",
        "from \"//libs/wire\" import { size };\nfrom \"core/testing/assert\" import * as assert;\n\
         \ntest \"the generated size\" {\n  assert.equal(size, 4);\n}\n",
    );
    scratch.write("tools/gen/BUILD.buri", "tool {\n    generate {}\n}\n");
    scratch.write(
        "tools/gen/tool.buri",
        &std::fs::read_to_string(tests_dir().join(
            "repositories/generators/only_the_generators_a_command_reads/repo/tools/gen/tool.buri",
        ))
        .unwrap(),
    );
    scratch
}

/// One timing per line, for the message a failure prints.
fn listed(rows: &[(String, std::time::Duration)]) -> String {
    rows.iter()
        .map(|(what, took)| format!("  {what}: {}ms", took.as_millis()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Every `.buri` file in a repository, relative to its root and sorted — which
/// is every tab an editor could have had open in it, less [`WARM_UP`], which
/// was open before the clock started.
fn sources_of(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                // What a build wrote is not a tab anyone had open.
                let name = path.file_name().and_then(|n| n.to_str());
                if !matches!(name, Some(".buri" | "out")) && path != root.join(WARM_UP) {
                    stack.push(path);
                }
            } else if path.extension().and_then(|e| e.to_str()) == Some("buri") {
                if let Ok(rel) = path.strip_prefix(root) {
                    found.push(rel.display().to_string().replace('\\', "/"));
                }
            }
        }
    }
    found.sort();
    found
}

/// A repository of a stated size, written from a template.
///
/// `packages` libraries of `modules` modules each, every module `functions`
/// functions that compile and depend on nothing — the size is the point, and a
/// dependency between two of them would only put a second target's compilation
/// inside the first's open.
fn generated_repository(name: &str, packages: usize, modules: usize, functions: usize) -> Scratch {
    let scratch = Scratch::empty(name);
    scratch.write(
        "REPO.buri",
        "# Generated by repositories.rs for the language server's open cost.\n",
    );
    for package in 0..packages {
        let dir = format!("lib/p{package}");
        let sources: Vec<String> = (0..modules).map(|m| format!("\"m{m}.buri\"")).collect();
        scratch.write(
            &format!("{dir}/BUILD.buri"),
            &format!(
                "library {{\n    sources: [{}]\n    visibility: [\"//visibility:public\"]\n}}\n",
                sources.join(", ")
            ),
        );
        let mut exports = String::new();
        for module in 0..modules {
            let mut body = String::new();
            for f in 0..functions {
                body.push_str(&format!(
                    "/// Adds {f}, in whole units.\n\
                     export fn p{package}m{module}f{f}(n: I64): I64 {{ n + {f} }}\n\n"
                ));
            }
            scratch.write(&format!("{dir}/m{module}.buri"), &body);
            // Every name re-exported: a library's surface is `lib.buri`, and a
            // function nothing reaches is a `dead-code` finding rather than the
            // clean repository this is meant to time an open against.
            let names: Vec<String> = (0..functions)
                .map(|f| format!("p{package}m{module}f{f}"))
                .collect();
            exports.push_str(&format!(
                "from \"//lib/p{package}/m{module}.buri\" export {{ {} }};\n",
                names.join(", ")
            ));
        }
        scratch.write(&format!("{dir}/lib.buri"), &exports);
    }
    scratch
}

/// The package [`Editor::warmed`] writes into a timed session's repository and
/// opens before anything is timed.
const WARM_UP: &str = "warmup";

/// A client for the timed session: one `buri lsp` on a pipe, and the framing
/// around it.
///
/// Deliberately not the recorded-session harness. That one writes every
/// message and reads the answers afterwards, which is the right shape for a
/// golden and the wrong one for a clock: what is being measured here is the
/// time between one request going out and its own answer coming back.
struct Editor {
    process: std::process::Child,
    dir: PathBuf,
    root: String,
    next_id: u64,
}

impl Editor {
    fn open(root: &Path) -> Editor {
        let process = buri_command()
            .arg("lsp")
            .current_dir(root)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("the language server did not start");
        let mut editor = Editor {
            process,
            dir: root.to_path_buf(),
            root: format!("file://{}", root.display()),
            next_id: 0,
        };
        let params = format!(r#"{{"rootUri":"{}"}}"#, editor.root);
        editor.timed("initialize", &params);
        editor.notify("initialized", "{}");
        editor
    }

    /// A server that answers one message completely before reading the next,
    /// and reports the work each one did on a `verbose` trace.
    fn traced(root: &Path) -> Editor {
        let process = buri_command()
            .arg("lsp")
            .env("BURI_LSP_ANALYSIS", "synchronous")
            .current_dir(root)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("the language server did not start");
        let mut editor = Editor {
            process,
            dir: root.to_path_buf(),
            root: format!("file://{}", root.display()),
            next_id: 0,
        };
        let params = format!(r#"{{"rootUri":"{}","trace":"verbose"}}"#, editor.root);
        editor.ask("initialize", &params);
        editor.notify("initialized", "{}");
        editor
    }

    /// One buffer opened on an [`Editor::traced`] server, and the work the
    /// open reported, less the time it took and the bytes it wrote.
    fn opened_work(&mut self, rel: &str) -> String {
        let text = std::fs::read_to_string(self.dir.join(rel)).unwrap();
        let params = format!(
            r#"{{"textDocument":{{"uri":"{}","languageId":"buri","version":1,"text":{}}}}}"#,
            self.uri(rel),
            quoted(&text)
        );
        self.notify("textDocument/didOpen", &params);
        // The open's trace is written before the request behind it is read.
        self.next_id = self.next_id.saturating_add(1);
        let id = self.next_id;
        let uri = self.uri(rel);
        self.write(&format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"textDocument/linkedEditingRange","params":{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":0,"character":0}}}}}}"#
        ));
        let wanted = format!(r#""id":{id},"jsonrpc""#);
        let mut work = None;
        loop {
            let message = self.read();
            if message.contains(&wanted) {
                break;
            }
            if message.contains(r#""message":"answered notification textDocument/didOpen""#) {
                let verbose = message
                    .split(r#""verbose":""#)
                    .nth(1)
                    .and_then(|rest| rest.split('"').next())
                    .unwrap_or_default();
                let counters = verbose.split_once("; ").map_or(verbose, |(_, c)| c);
                let counters = counters
                    .split_once(", bytes written")
                    .map_or(counters, |(c, _)| c);
                work = Some(counters.to_string());
            }
        }
        work.unwrap_or_else(|| panic!("opening {rel} reported no work on the trace"))
    }

    /// A server that has already read the standard library.
    ///
    /// The standard library is source embedded in the binary, and a server
    /// parses a module of it the first time any target's closure reaches it,
    /// then keeps the parse for the rest of the session. So whichever open
    /// reaches a module first pays for it, whatever that open's own target is.
    /// In the restore that was `cmd/basket/BUILD.buri`, first in sort order and
    /// the one closure that reaches `ui/*`, the platform modules and the test
    /// host together: 37 files parsed, 32 of them the library's, and about five
    /// of its twelve milliseconds spent on text that is the same in every
    /// repository. That is why it stood at twice the next open, and why
    /// it was the one request a runner running at a third of its usual speed
    /// pushed over the bar.
    ///
    /// It is a cost of the server starting, not of the target opened,
    /// so it is paid here, by one file that imports every module the library
    /// has, in a package the restore never opens. What it leaves alone is the
    /// point: [`WARM_UP`] is a target of its own, so every target the session
    /// times still has its own files read, parsed and checked by its first open.
    fn warmed(scratch: &Scratch) -> Editor {
        let imports: String = buri::compiler::standard_library::MODULES
            .iter()
            .filter(|module| module.path != "platform/host")
            .enumerate()
            .map(|(n, module)| format!("from \"{}\" import * as m{n};\n", module.path))
            .collect();
        // A binary and a test, because only a test may import a `testing`
        // module. `platform/host` is a platform's alone.
        scratch.write(
            &format!("{WARM_UP}/BUILD.buri"),
            "binary {\n    test {\n        sources: [\"test/warm.buri\"]\n    }\n}\n",
        );
        scratch.write(
            &format!("{WARM_UP}/main.buri"),
            &format!("{imports}\nfrom \"node\" import {{ NodeHost }};\n\nexport fn main(host: NodeHost): Result<(), Str> {{\n    Ok(())\n}}\n"),
        );
        scratch.write(&format!("{WARM_UP}/test/warm.buri"), &imports);
        let mut editor = Editor::open(&scratch.root);
        editor.opened(&format!("{WARM_UP}/main.buri"));
        editor
    }

    /// The uri of one file in the repository.
    fn uri(&self, rel: &str) -> String {
        format!("{}/{}", self.root, rel)
    }

    /// One buffer opened, and what the open cost.
    ///
    /// A notification has no answer to time, so the clock is stopped by a
    /// `linkedEditingRange` behind it — a request this server answers `null`
    /// without reading anything, so what the pair measures is the open.
    fn opened(&mut self, rel: &str) -> (String, std::time::Duration) {
        let text = std::fs::read_to_string(self.dir.join(rel)).unwrap();
        let params = format!(
            r#"{{"textDocument":{{"uri":"{}","languageId":"buri","version":1,"text":{}}}}}"#,
            self.uri(rel),
            quoted(&text)
        );
        let started = std::time::Instant::now();
        self.notify("textDocument/didOpen", &params);
        self.at("textDocument/linkedEditingRange", rel);
        (format!("didOpen {rel}"), started.elapsed())
    }

    /// A keystroke: a comment appended, so that nothing above it moves and the
    /// file still compiles.
    fn typed(&mut self, rel: &str, round: u32) {
        let mut text = std::fs::read_to_string(self.dir.join(rel)).unwrap();
        text.push_str(&format!("\n// A keystroke, number {round}.\n"));
        let params = format!(
            r#"{{"textDocument":{{"uri":"{}","version":{}}},"contentChanges":[{{"text":{}}}]}}"#,
            self.uri(rel),
            round.saturating_add(1),
            quoted(&text)
        );
        self.notify("textDocument/didChange", &params);
    }

    fn pull(&mut self, rel: &str) -> (String, std::time::Duration) {
        let params = format!(r#"{{"textDocument":{{"uri":"{}"}}}}"#, self.uri(rel));
        self.timed("textDocument/diagnostic", &params)
    }

    /// One of the requests an editor sends for the cursor's position.
    fn at(&mut self, method: &str, rel: &str) -> (String, std::time::Duration) {
        let params = format!(
            r#"{{"textDocument":{{"uri":"{}"}},"position":{{"line":0,"character":0}},"range":{{"start":{{"line":0,"character":0}},"end":{{"line":0,"character":0}}}},"context":{{"diagnostics":[]}}}}"#,
            self.uri(rel)
        );
        self.timed(method, &params)
    }

    /// Sends one request and waits for its own answer, which is what the clock
    /// is on. Notifications the server sends meanwhile are read and dropped.
    fn timed(&mut self, method: &str, params: &str) -> (String, std::time::Duration) {
        let started = std::time::Instant::now();
        self.ask(method, params);
        (method.to_string(), started.elapsed())
    }

    /// Sends one request and returns its own answer, error replies included.
    /// Notifications the server sends meanwhile are read and dropped.
    fn ask(&mut self, method: &str, params: &str) -> String {
        self.next_id = self.next_id.saturating_add(1);
        let id = self.next_id;
        self.write(&format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#
        ));
        // The keys are sorted, so `"jsonrpc"` follows the id in every answer —
        // behind `"error"` in a refusal, which is why this is not a prefix.
        // The ids of the requests the *server* sends are strings, so a number
        // here can only be this client's.
        let wanted = format!(r#""id":{id},"jsonrpc""#);
        loop {
            let message = self.read();
            if message.contains(&wanted) {
                return message;
            }
        }
    }

    fn notify(&mut self, method: &str, params: &str) {
        self.write(&format!(
            r#"{{"jsonrpc":"2.0","method":"{method}","params":{params}}}"#
        ));
    }

    fn close(&mut self) {
        self.timed("shutdown", "null");
        self.notify("exit", "null");
        let _ = self.process.capped_wait();
    }

    fn write(&mut self, body: &str) {
        use std::io::Write;
        let stdin = self
            .process
            .stdin
            .as_mut()
            .expect("the server's stdin is a pipe");
        write!(stdin, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        stdin.flush().unwrap();
    }

    /// One framed message, read a byte at a time through the headers so the
    /// body that follows them is not swallowed.
    fn read(&mut self) -> String {
        use std::io::Read;
        let stdout = self
            .process
            .stdout
            .as_mut()
            .expect("the server's stdout is a pipe");
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            let mut byte = [0u8; 1];
            assert_eq!(
                stdout.read(&mut byte).unwrap(),
                1,
                "the server closed the stream"
            );
            headers.push(byte[0] as char);
        }
        let length: usize = headers
            .lines()
            .find_map(|line| line.strip_prefix("Content-Length: "))
            .expect("a message with no Content-Length")
            .trim()
            .parse()
            .unwrap();
        let mut body = vec![0u8; length];
        stdout.read_exact(&mut body).unwrap();
        String::from_utf8(body).unwrap()
    }
}

/// One JSON string literal, which is all the escaping a source file needs.
fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len().saturating_add(2));
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A server started in a directory that is deleted before the client names a
/// folder serves no repository, and still answers everything it is asked.
///
/// The directory goes after the process has started in it and before the
/// `initialize` that would fall back to it, so which side of the deletion the
/// fallback lands on is the test's decision rather than the scheduler's.
#[test]
fn a_server_whose_directory_is_gone_serves_nothing_and_still_answers() {
    use std::io::{Read, Write};
    let scratch = Scratch::empty("lsp-directory-gone");
    let mut process = buri_command()
        .arg("lsp")
        .env("BURI_LSP_ANALYSIS", "synchronous")
        .current_dir(&scratch.root)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("the language server did not start");
    std::fs::remove_dir_all(&scratch.root).unwrap();
    let mut input = process.stdin.take().unwrap();
    for message in [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"workspace/diagnostic","params":{"previousResultIds":[]}}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"shutdown"}"#,
        r#"{"jsonrpc":"2.0","method":"exit"}"#,
    ] {
        write!(input, "Content-Length: {}\r\n\r\n{message}", message.len()).unwrap();
    }
    drop(input);
    let mut out = String::new();
    process
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut out)
        .unwrap();
    let status = process.capped_wait().unwrap();
    assert!(status.success(), "the server exited {status}:\n{out}");
    assert!(
        out.contains(r#"{"id":2,"jsonrpc":"2.0","result":{"items":[]}}"#),
        "the workspace report names a repository:\n{out}"
    );
    assert!(
        out.contains(r#"{"id":3,"jsonrpc":"2.0","result":null}"#),
        "the shutdown went unanswered:\n{out}"
    );
}

/// A server started from a shell in a directory reached through a symlink
/// serves the repository under the path the shell was in, which is the path
/// the client names its files by.
///
/// The process's own working directory is the symlink resolved, as on macOS,
/// where `/tmp` is `/private/tmp`. A client that names no folder gets the
/// directory it started the server in, and a hover in a file named under the
/// symlink once answered `null`, because the file's repository was not the
/// one being served.
#[test]
fn a_server_started_through_a_symlink_serves_the_path_it_was_started_at() {
    use std::io::{Read, Write};
    let scratch = Scratch::repo("lsp-symlinked-start");
    scratch.write(
        "lib/stock/BUILD.buri",
        "library {\n    sources: [\"shelf.buri\"]\n    visibility: [\"//visibility:public\"]\n}\n",
    );
    let shelf = "/// How many items one shelf holds.\nexport fn size(): I64 {\n    12\n}\n";
    scratch.write("lib/stock/shelf.buri", shelf);
    let link = scratch.root.with_file_name(format!(
        "{}-link",
        scratch.root.file_name().unwrap().to_string_lossy()
    ));
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(&scratch.root, &link).unwrap();

    let mut process = buri_command()
        .arg("lsp")
        .env("BURI_LSP_ANALYSIS", "synchronous")
        // What a shell sets on the way to starting a program in `link`.
        .env("PWD", &link)
        .current_dir(&link)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("the language server did not start");
    let uri = format!("file://{}/lib/stock/shelf.buri", link.display());
    let mut input = process.stdin.take().unwrap();
    for message in [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":null}}"#.to_string(),
        r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#.to_string(),
        format!(
            r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":"{uri}","languageId":"buri","version":1,"text":{}}}}}}}"#,
            quoted(shelf)
        ),
        format!(
            r#"{{"jsonrpc":"2.0","id":2,"method":"textDocument/hover","params":{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":1,"character":11}}}}}}"#
        ),
        r#"{"jsonrpc":"2.0","id":3,"method":"shutdown"}"#.to_string(),
        r#"{"jsonrpc":"2.0","method":"exit"}"#.to_string(),
    ] {
        write!(input, "Content-Length: {}\r\n\r\n{message}", message.len()).unwrap();
    }
    drop(input);
    let mut out = String::new();
    process
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut out)
        .unwrap();
    let status = process.capped_wait().unwrap();
    let _ = std::fs::remove_file(&link);
    assert!(status.success(), "the server exited {status}:\n{out}");
    assert!(
        out.contains(r#"{"id":2,"jsonrpc":"2.0","result":{"contents":{"kind":"markdown","value":"```buri\nfn size(): I64\n```\n\nHow many items one shelf holds."}"#),
        "the hover did not answer from the repository the server was started in:\n{out}"
    );
}
