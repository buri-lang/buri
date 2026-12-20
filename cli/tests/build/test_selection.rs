//! Which tests of an edited suite run again.
//!
//! An edit runs again only the tests whose code it could change, and the rest
//! of the suite reports as cached. Each test here edits one kind of thing a
//! test can depend on so that the test depending on it now fails, which proves
//! it ran, and counts the cached tests in the summary, which proves the others
//! didn't.
use crate::harness::*;

/// `N` from the summary's `(1.2s, N cached)`, or 0 when it names none.
fn cached(run: &Run) -> usize {
    let out = run.all();
    let summary = out
        .lines()
        .rev()
        .find(|l| l.contains(" passed, "))
        .unwrap_or_else(|| panic!("no summary line:\n{}", indent(&out)));
    summary
        .rsplit_once(", ")
        .and_then(|(_, tail)| tail.strip_suffix(" cached)"))
        .map_or(0, |n| n.parse().expect("a count"))
}

/// The lines naming each failed test.
fn failed(run: &Run) -> Vec<String> {
    run.stdout
        .lines()
        .filter(|l| l.starts_with("FAIL "))
        .map(str::to_string)
        .collect()
}

/// `//lib/p`, with `lib` as its code and `tests` as its one suite.
fn package(name: &str, lib: &str, tests: &str) -> Scratch {
    let scratch = Scratch::repo(name);
    scratch.write(
        "lib/p/BUILD.buri",
        "library {\n    test {\n        sources: [\"test/t.buri\"]\n    }\n}\n",
    );
    scratch.write("lib/p/lib.buri", lib);
    scratch.write(
        "lib/p/test/t.buri",
        &format!(
            "from \"//lib/p\" import * as p;\n\
             from \"core/testing/assert\" import * as assert;\n\n{tests}"
        ),
    );
    scratch
}

/// Runs `//lib/p` once, so every test passed and its verdict is cached.
fn passed_once(scratch: &Scratch, tests: usize) {
    let first = scratch.run(&["test", "//lib/p"]);
    first.ok();
    assert_eq!(first.tests_passed(), tests, "{}", indent(&first.all()));
}

/// Runs `//lib/p` after an edit that broke the test `broken`: it ran and
/// failed, and the other `cached` tests were served.
fn only_broken_ran(scratch: &Scratch, broken: &str, want_cached: usize) {
    let run = scratch.run(&["test", "//lib/p"]);
    run.exits(1);
    let failed = failed(&run);
    assert!(
        failed.len() == 1 && failed[0].contains(&format!("\"{broken}\"")),
        "the edit should fail \"{broken}\" alone:\n{}",
        indent(&run.all())
    );
    assert_eq!(
        cached(&run),
        want_cached,
        "the tests the edit can't reach should be cached:\n{}",
        indent(&run.all())
    );
}

const TWO_FUNCTIONS: &str = "export fn one(): I64 { 1 }\n\nexport fn two(): I64 { 2 }\n";

const TWO_TESTS: &str = "test \"one\" {\n    assert.equal(p.one(), 1);\n}\n\n\
     test \"two\" {\n    assert.equal(p.two(), 2);\n}\n";

#[test]
fn editing_a_function_runs_only_the_tests_that_call_it() {
    let scratch = package("select-function", TWO_FUNCTIONS, TWO_TESTS);
    passed_once(&scratch, 2);
    scratch.write(
        "lib/p/lib.buri",
        "export fn one(): I64 { 5 }\n\nexport fn two(): I64 { 2 }\n",
    );
    only_broken_ran(&scratch, "one", 1);
}

#[test]
fn an_edit_that_keeps_every_answer_still_runs_the_tests_it_reaches() {
    let scratch = package("select-same-answer", TWO_FUNCTIONS, TWO_TESTS);
    passed_once(&scratch, 2);
    scratch.write(
        "lib/p/lib.buri",
        "export fn one(): I64 { 2 - 1 }\n\nexport fn two(): I64 { 2 }\n",
    );
    let run = scratch.run(&["test", "//lib/p"]);
    run.ok();
    assert_eq!(run.tests_passed(), 2, "{}", indent(&run.all()));
    assert_eq!(cached(&run), 1, "{}", indent(&run.all()));
}

#[test]
fn reordering_an_enum_runs_the_tests_that_compare_it() {
    let scratch = package(
        "select-type",
        "export enum Level {\n    Low,\n    High,\n}\n\n\
         derive Equal, Ordered for Level;\n\n\
         export fn low(): Level { Level.Low }\n\n\
         export fn high(): Level { Level.High }\n\n\
         export fn two(): I64 { 2 }\n",
        "test \"order\" {\n    assert.isTrue(p.low() < p.high());\n}\n\n\
         test \"two\" {\n    assert.equal(p.two(), 2);\n}\n",
    );
    passed_once(&scratch, 2);
    scratch.write(
        "lib/p/lib.buri",
        "export enum Level {\n    High,\n    Low,\n}\n\n\
         derive Equal, Ordered for Level;\n\n\
         export fn low(): Level { Level.Low }\n\n\
         export fn high(): Level { Level.High }\n\n\
         export fn two(): I64 { 2 }\n",
    );
    only_broken_ran(&scratch, "order", 1);
}

#[test]
fn adding_a_field_runs_the_tests_that_hold_the_record() {
    let lib = |fields: &str, made: &str| {
        format!(
            "export struct Pair {{\n{fields}}}\n\n\
             export fn made(): Pair {{ {made} }}\n\n\
             export fn two(): I64 {{ 2 }}\n"
        )
    };
    let scratch = package(
        "select-layout",
        &lib("    export a: I64,\n", "Pair { a: 1 }"),
        "test \"pair\" {\n    assert.equal(p.made().a, 1);\n}\n\n\
         test \"two\" {\n    assert.equal(p.two(), 2);\n}\n",
    );
    passed_once(&scratch, 2);
    scratch.write(
        "lib/p/lib.buri",
        &lib(
            "    export b: I8,\n    export a: I64,\n",
            "Pair { b: 1, a: 3 }",
        ),
    );
    only_broken_ran(&scratch, "pair", 1);
}

#[test]
fn editing_a_constant_runs_the_tests_that_read_it() {
    let lib =
        |limit: u8| format!("export let LIMIT: I64 = {limit};\n\nexport fn two(): I64 {{ 2 }}\n");
    let scratch = package(
        "select-constant",
        &lib(3),
        "test \"limit\" {\n    assert.equal(p.LIMIT, 3);\n}\n\n\
         test \"two\" {\n    assert.equal(p.two(), 2);\n}\n",
    );
    passed_once(&scratch, 2);
    scratch.write("lib/p/lib.buri", &lib(4));
    only_broken_ran(&scratch, "limit", 1);
}

#[test]
fn editing_what_a_generic_instance_calls_runs_its_tests() {
    let lib = |base: u8| {
        format!(
            "fn base(): I64 {{ {base} }}\n\n\
             export fn sized<T>(x: T): I64 {{ base() }}\n\n\
             export fn two(): I64 {{ 2 }}\n"
        )
    };
    let scratch = package(
        "select-generic",
        &lib(1),
        "test \"sized\" {\n    assert.equal(p.sized(\"a\"), 1);\n}\n\n\
         test \"two\" {\n    assert.equal(p.two(), 2);\n}\n",
    );
    passed_once(&scratch, 2);
    scratch.write("lib/p/lib.buri", &lib(7));
    only_broken_ran(&scratch, "sized", 1);
}

#[test]
fn editing_a_closure_runs_the_tests_that_call_it() {
    let lib = |step: u8| {
        format!(
            "export fn adder(): fn(I64) => I64 {{ fn(x) => x + {step} }}\n\n\
             export fn two(): I64 {{ 2 }}\n"
        )
    };
    let scratch = package(
        "select-closure",
        &lib(1),
        "test \"adder\" {\n    let add = p.adder();\n    assert.equal(add(1), 2);\n}\n\n\
         test \"two\" {\n    assert.equal(p.two(), 2);\n}\n",
    );
    passed_once(&scratch, 2);
    scratch.write("lib/p/lib.buri", &lib(5));
    only_broken_ran(&scratch, "adder", 1);
}

#[test]
fn editing_a_trait_implementation_runs_the_tests_that_use_it() {
    let lib = |area: &str| {
        format!(
            "export trait Area {{\n    fn area(self): I64;\n}}\n\n\
             export struct Square {{\n    side: I64,\n}}\n\n\
             impl Area for Square {{\n    fn area(self): I64 {{ {area} }}\n}}\n\n\
             export fn square(side: I64): Square {{ Square {{ side: side }} }}\n\n\
             export fn two(): I64 {{ 2 }}\n"
        )
    };
    let scratch = package(
        "select-trait",
        &lib("self.side * self.side"),
        "test \"area\" {\n    assert.equal(p.square(3).area(), 9);\n}\n\n\
         test \"two\" {\n    assert.equal(p.two(), 2);\n}\n",
    );
    passed_once(&scratch, 2);
    scratch.write("lib/p/lib.buri", &lib("self.side + self.side"));
    only_broken_ran(&scratch, "area", 1);
}

/// A cell's comparison is called by the runtime, not by the test, when the
/// test writes the cell.
#[test]
fn editing_a_cells_comparison_runs_the_tests_that_write_the_cell() {
    let lib = |equal: &str| {
        format!(
            "export struct Pair {{\n    export a: I64,\n    export b: I64,\n}}\n\n\
             impl Equal for Pair {{\n    fn equal(self, other: Pair): Bool {{ {equal} }}\n}}\n\n\
             export fn two(): I64 {{ 2 }}\n"
        )
    };
    let scratch = package(
        "select-cell",
        &lib("self.a == other.a"),
        "from \"platform/effect\" import { Ui, Watch };\n\
         from \"platform/effect/testing\" import { headless, observer };\n\
         from \"ui/signal\" import { signal };\n\n\
         test \"cell\" {\n    \
           let ctx = context { Ui: headless(), Watch: observer() };\n    \
           let pair = signal(ctx, p.Pair { a: 1, b: 1 });\n    \
           pair.set(ctx, p.Pair { a: 1, b: 2 });\n    \
           assert.equal(pair.get(ctx).b, 1);\n}\n\n\
         test \"two\" {\n    assert.equal(p.two(), 2);\n}\n",
    );
    passed_once(&scratch, 2);
    scratch.write(
        "lib/p/lib.buri",
        &lib("self.a == other.a && self.b == other.b"),
    );
    only_broken_ran(&scratch, "cell", 1);
}

#[test]
fn a_failing_test_runs_again_beside_cached_ones() {
    let lib = |three: u8| {
        format!(
            "export fn one(): I64 {{ 1 }}\n\nexport fn two(): I64 {{ 2 }}\n\n\
             export fn three(): I64 {{ {three} }}\n"
        )
    };
    let scratch = package(
        "select-failing",
        &lib(3),
        "test \"one\" {\n    assert.equal(p.one(), 1);\n}\n\n\
         test \"two\" {\n    assert.equal(p.two(), 5);\n}\n\n\
         test \"three\" {\n    assert.equal(p.three(), 3);\n}\n",
    );
    scratch.run(&["test", "//lib/p"]).exits(1);
    // `three` moves to the same answer: it runs again, `two` runs again
    // because it failed, and `one` is cached.
    scratch.write("lib/p/lib.buri", &lib(3).replace("{ 3 }", "{ 4 - 1 }"));
    let run = scratch.run(&["test", "//lib/p"]);
    run.exits(1);
    let failed = failed(&run);
    assert!(
        failed.len() == 1 && failed[0].contains("\"two\""),
        "{}",
        indent(&run.all())
    );
    assert_eq!(cached(&run), 1, "{}", indent(&run.all()));
}

#[test]
fn force_runs_every_test_of_an_edited_suite() {
    let scratch = package("select-force", TWO_FUNCTIONS, TWO_TESTS);
    passed_once(&scratch, 2);
    scratch.write(
        "lib/p/lib.buri",
        "export fn one(): I64 { 2 - 1 }\n\nexport fn two(): I64 { 2 }\n",
    );
    let run = scratch.run(&["test", "//lib/p", "--force"]);
    run.ok();
    assert_eq!(run.tests_passed(), 2, "{}", indent(&run.all()));
    assert_eq!(cached(&run), 0, "{}", indent(&run.all()));
}

#[test]
fn a_rebuilt_toolchain_runs_every_test_again() {
    let scratch = package("select-toolchain", TWO_FUNCTIONS, TWO_TESTS);
    passed_once(&scratch, 2);
    // Only `one` is edited, but the tests were cached by another toolchain.
    scratch.write(
        "lib/p/lib.buri",
        "export fn one(): I64 { 2 - 1 }\n\nexport fn two(): I64 { 2 }\n",
    );
    scratch.write(".buri/cache/.toolchain", "a-different-toolchain");
    let run = scratch.run(&["test", "//lib/p"]);
    run.ok();
    assert_eq!(run.tests_passed(), 2, "{}", indent(&run.all()));
    assert_eq!(cached(&run), 0, "{}", indent(&run.all()));
}

/// A golden is what a snapshot test compares against, so changing one runs the
/// test that reads it.
#[test]
fn changing_a_golden_runs_the_test_that_reads_it() {
    let scratch = package(
        "select-golden",
        "export fn two(): I64 { 2 }\n",
        "from \"platform/effect\" import { Allocator, Ui };\n\
         from \"platform/effect/testing\" import { alloc, headless, snapshot };\n\
         from \"ui/node\" import * as ui;\n\n\
         test \"panel\" {\n    \
           let ctx = context { Allocator: alloc(), Ui: headless() };\n    \
           snapshot(\n        ctx,\n        \"panel\",\n        \
             ui.text({ content: .Const(\"p\"), headingLevel: .None, styles: .Some([]) }),\n        \
             .Hover,\n        [],\n    );\n}\n\n\
         test \"other\" {\n    \
           let ctx = context { Allocator: alloc(), Ui: headless() };\n    \
           snapshot(\n        ctx,\n        \"other\",\n        \
             ui.text({ content: .Const(\"a longer line\"), headingLevel: .None, styles: .Some([]) }),\n        \
             .Hover,\n        [],\n    );\n}\n\n\
         test \"two\" {\n    assert.equal(p.two(), 2);\n}\n",
    );
    scratch
        .run(&["test", "//lib/p", "--update"])
        .ok()
        .says("3 passed, 0 failed, 0 skipped");
    passed_once(&scratch, 3);
    let goldens = scratch.path("lib/p/test/__snapshots__");
    std::fs::copy(goldens.join("other.png"), goldens.join("panel.png"))
        .expect("the goldens were recorded");
    let run = scratch.run(&["test", "//lib/p"]);
    run.exits(1);
    let failed = failed(&run);
    assert!(
        failed.len() == 1 && failed[0].contains("\"panel\""),
        "{}",
        indent(&run.all())
    );
}

/// `//lib/core` with `slot` and `two`, and suites `//lib/b` and `//lib/c`,
/// each with one test calling each, the second comparing a record. `//lib/a`'s
/// suite reaches neither, comes first in the binary they all share, runs
/// tasks, and compares a record of the same shape.
fn suites_sharing_a_library(name: &str, slot: &str) -> Scratch {
    let scratch = Scratch::repo(name);
    scratch.write(
        "lib/core/BUILD.buri",
        "library {\n  visibility: [\"//visibility:public\"]\n}\n",
    );
    scratch.write(
        "lib/core/lib.buri",
        &format!("export fn slot(x: I64): I64 {{ {slot} }}\n\nexport fn two(): I64 {{ 2 }}\n"),
    );
    scratch.write(
        "lib/a/BUILD.buri",
        "library {\n    test {\n        sources: [\"test/t.buri\"]\n    }\n}\n",
    );
    scratch.write(
        "lib/a/lib.buri",
        "export struct Three {\n    export n: I64,\n}\n\nderive Equal for Three;\n\n\
         export fn three(): I64 { 3 }\n",
    );
    scratch.write(
        "lib/a/test/t.buri",
        "from \"//lib/a\" import * as a;\n\
         from \"core/tasks\" import * as tasks;\n\
         from \"core/testing/assert\" import * as assert;\n\
         from \"platform/effect\" import { Allocator, Tasks };\n\
         from \"platform/effect/testing\" import { alloc, tasks };\n\n\
         test \"a three\" {\n    assert.equal(a.Three { n: a.three() } == a.Three { n: 3 }, true);\n}\n\n\
         test \"a six\" {\n    let ctx = context { Allocator: alloc(), Tasks: tasks() };\n    \
         assert.equal(tasks.parallel(ctx, [1, 2], fn(_c, _i, x) => x * a.three()), [3, 6]);\n}\n",
    );
    for suite in ["b", "c"] {
        scratch.write(
            &format!("lib/{suite}/BUILD.buri"),
            "library {\n    test {\n        sources: [\"test/t.buri\"]\n        \
             dependencies: [\"//lib/core\"]\n    }\n}\n",
        );
        scratch.write(
            &format!("lib/{suite}/lib.buri"),
            "export struct Two {\n    export n: I64,\n}\n\nderive Equal for Two;\n\n\
             export fn id(x: I64): I64 { x }\n",
        );
        scratch.write(
            &format!("lib/{suite}/test/t.buri"),
            &format!(
                "from \"//lib/core\" import * as core;\n\
                 from \"//lib/{suite}\" import * as s;\n\
                 from \"core/testing/assert\" import * as assert;\n\n\
                 test \"{suite} slot\" {{\n    assert.equal(s.id(core.slot(3)), 4);\n}}\n\n\
                 test \"{suite} two\" {{\n    \
                 assert.equal(s.Two {{ n: s.id(core.two()) }} == s.Two {{ n: 2 }}, true);\n}}\n"
            ),
        );
    }
    scratch
}

/// The edit rebuilds `//lib/b` and `//lib/c` into a binary without
/// `//lib/a`, which numbers their tests another way, holds its comparisons
/// another way, and runs no task.
#[test]
fn editing_a_shared_library_runs_only_the_tests_that_reach_it_in_every_suite() {
    let scratch = suites_sharing_a_library("select-shared", "x + 1");
    let first = scratch.run(&["test", "//..."]);
    first.ok();
    assert_eq!(first.tests_passed(), 6, "{}", indent(&first.all()));
    scratch.write(
        "lib/core/lib.buri",
        "export fn slot(x: I64): I64 { x + 2 }\n\nexport fn two(): I64 { 2 }\n",
    );
    let run = scratch.run(&["test", "//..."]);
    run.exits(1);
    let failed = failed(&run);
    assert!(
        failed.len() == 2 && failed.iter().all(|l| l.contains(" slot\"")),
        "the edit should fail the two slot tests alone:\n{}",
        indent(&run.all())
    );
    assert_eq!(cached(&run), 4, "{}", indent(&run.all()));
}
