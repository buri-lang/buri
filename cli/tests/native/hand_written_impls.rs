//! A type's own `Show` and `Equal` where a value used to be read by its shape:
//! a failing assertion's report, and a signal deciding whether a write changed
//! anything. Same root cause as #258.
//!
//! Each run is a real `buri test` over a repository, under the heap check, on
//! JavaScript and on every native backend this toolchain has built in.

use std::path::Path;
use std::process::Command;

fn workspace(name: &str) -> crate::sweep::Owned {
    crate::sweep::owned("native-hand-written-impls", name)
}

fn write(at: &Path, body: &str) {
    if let Some(dir) = at.parent() {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(at, body).unwrap();
}

/// A repository holding one library, `//lib`, whose test source is `test`.
pub(crate) fn repository(name: &str, test: &str) -> crate::sweep::Owned {
    let repo = workspace(name);
    write(&repo.join("REPO.buri"), "");
    write(
        &repo.join("lib/BUILD.buri"),
        "library {\n    sources: [\"unused.buri\"]\n\n    test {\n        \
         sources: [\"test/lib_test.buri\"]\n    }\n}\n",
    );
    write(
        &repo.join("lib/lib.buri"),
        "from \"//lib/unused.buri\" export { unused };\n",
    );
    write(
        &repo.join("lib/unused.buri"),
        "export fn unused(): Int {\n    0\n}\n",
    );
    write(&repo.join("lib/test/lib_test.buri"), test);
    repo
}

/// `buri test //lib` on every backend, as `(backend, exit status, stdout,
/// stderr)`.
pub(crate) fn every_backend(repo: &Path) -> Vec<(&'static str, i32, String, String)> {
    let mut modes = crate::e2e::build_modes();
    modes.push(("js", &["--output=js"]));
    modes
        .into_iter()
        .map(|(backend, flags)| {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_buri"));
            cmd.current_dir(repo)
                .arg("test")
                .args(flags)
                .arg("//lib")
                .arg("--force");
            let ran = crate::shared::ran_command(crate::shared::heap_checked(&mut cmd));
            (backend, ran.status, ran.stdout, ran.stderr)
        })
        .collect()
}

const REPORTS: &str = r#"from "core/testing/assert" import * as assert;
from "core/testing/check" import * as check;
from "platform/effect" import { Allocator };

struct Secret {
    value: Str,
}

impl Show for Secret {
    fn show<C: Allocator>(self, ctx: C): Str {
        "***"
    }
}

derive Equal for Secret;

struct Login {
    user: Str,
    secret: Secret,
}

derive Equal, Show for Login;

// No `Show` at all, so the report walks it and still reaches `Secret`'s.
struct Bare {
    secret: Secret,
    pair: (Int, Secret),
}

derive Equal for Bare;

// Equal by label alone.
struct Tag {
    label: Str,
    noise: Int,
}

impl Equal for Tag {
    fn equal(self, other: Tag): Bool {
        self.label == other.label
    }
}

struct Item {
    tag: Tag,
    count: Int,
}

derive Equal for Item;

fn one(): Secret {
    Secret { value: "hunter2" }
}

fn two(): Secret {
    Secret { value: "swordfish" }
}

test "a derived Show" {
    assert.equal(Login { user: "ann", secret: one() }, Login { user: "ann", secret: two() });
}

test "no Show" {
    assert.equal(Bare { secret: one(), pair: (1, one()) }, Bare { secret: two(), pair: (1, two()) });
}

test "a list" {
    assert.equal([one()], []);
}

test "contains" {
    assert.contains([one()], two());
}

test "ok" {
    let r: Result<Int, Secret> = .Err(one());
    let _ = assert.ok(r);
}

test "none" {
    assert.none(.Some(one()));
}

test "a property's counterexample" {
    check.forAll(fn(g) => (one(), g), fn(_s) => false);
}

test "a hand-written Equal decides" {
    assert.equal(Tag { label: "a", noise: 1 }, Tag { label: "a", noise: 2 });
    assert.notEqual(Tag { label: "a", noise: 1 }, Tag { label: "b", noise: 1 });
    assert.equal(Item { tag: Tag { label: "a", noise: 1 }, count: 3 }, Item { tag: Tag { label: "a", noise: 2 }, count: 3 });
    assert.contains([Tag { label: "a", noise: 1 }], Tag { label: "a", noise: 9 });
}
"#;

/// A failing assertion renders both values through their `Show`, hand-written
/// or derived, and a type with no `Show` still reaches a field's own. The
/// comparison goes through the type's `Equal`.
#[test]
fn a_failing_assert_renders_values_through_their_show_on_every_backend() {
    let repo = repository("reports", REPORTS);
    let expected = [
        "    actual:   Login { user: \"ann\", secret: *** }\n    expected: Login { user: \"ann\", secret: *** }\n",
        "    actual:   Bare { secret: ***, pair: (1, ***) }\n    expected: Bare { secret: ***, pair: (1, ***) }\n",
        "    actual:   [***]\n    expected: []\n",
        "  assert.contains failed\n    actual:   [***]\n    expected: [***]\n",
        "  assert.ok failed\n    actual:   ***\n",
        "  assert.none failed\n    actual:   .Some(***)\n",
        ", case: *** })\n",
    ];
    for (backend, status, stdout, stderr) in every_backend(&repo) {
        let context = format!("{backend}:\n{stdout}\n{stderr}");
        assert_eq!(status, 1, "{context}");
        assert!(stdout.contains("1 passed, 7 failed"), "{context}");
        assert!(
            !stdout.contains("hunter2") && !stdout.contains("swordfish"),
            "{context}"
        );
        for line in expected {
            assert!(
                stdout.contains(line),
                "{backend}: missing\n{line}\nin\n{stdout}\n{stderr}"
            );
        }
    }
}

const SIGNALS: &str = r#"from "core/testing/assert" import * as assert;
from "platform/effect" import { Ui, Watch };
from "platform/effect/testing" import { headless, observer, recorder };
from "ui/signal" import { signal, watch };

// Equal by label alone.
struct Tag {
    label: Str,
    noise: Int,
}

impl Equal for Tag {
    fn equal(self, other: Tag): Bool {
        self.label == other.label
    }
}

// Never equal, not even to itself.
struct Never {
    value: Int,
}

impl Equal for Never {
    fn equal(self, other: Never): Bool {
        false
    }
}

struct Item {
    tag: Tag,
    count: Int,
}

derive Equal for Item;

// No `Equal` at all.
struct Loose {
    tag: Tag,
}

struct Plain {
    value: Int,
}

struct Held {
    tag: Tag,
    run: fn(Int) => Int,
}

enum Tree {
    Leaf(Tag),
    Node([Tree]),
}

test "a write its Equal calls equal fires nothing" {
    let ctx = context { Ui: headless(), Watch: observer() };
    let cell = signal(ctx, Tag { label: "a", noise: 1 });
    let seen = recorder();
    watch(ctx, fn(s) => {
        let _ = seen.note(cell.get(s).noise);
        ()
    });
    cell.set(ctx, Tag { label: "a", noise: 2 });
    assert.equal(seen.noted(), [1]);
    cell.set(ctx, Tag { label: "b", noise: 3 });
    assert.equal(seen.noted(), [1, 3]);
}

test "a write its Equal calls different fires" {
    let ctx = context { Ui: headless(), Watch: observer() };
    let cell = signal(ctx, Never { value: 1 });
    let seen = recorder();
    watch(ctx, fn(s) => {
        let _ = seen.note(cell.get(s).value);
        ()
    });
    cell.set(ctx, Never { value: 1 });
    assert.equal(seen.noted(), [1, 1]);
}

test "a derived Equal over a hand-written one" {
    let ctx = context { Ui: headless(), Watch: observer() };
    let cell = signal(ctx, Item { tag: Tag { label: "a", noise: 1 }, count: 1 });
    let seen = recorder();
    watch(ctx, fn(s) => {
        let _ = seen.note(cell.get(s).tag.noise);
        ()
    });
    cell.set(ctx, Item { tag: Tag { label: "a", noise: 2 }, count: 1 });
    cell.set(ctx, Item { tag: Tag { label: "b", noise: 3 }, count: 1 });
    assert.equal(seen.noted(), [1, 3]);
}

test "a list and a tuple" {
    let ctx = context { Ui: headless(), Watch: observer() };
    let list = signal(ctx, [Tag { label: "a", noise: 1 }]);
    let pair = signal(ctx, (Tag { label: "a", noise: 1 }, 1));
    let seen = recorder();
    watch(ctx, fn(s) => {
        let _ = seen.note(list.get(s).length() + pair.get(s).1);
        ()
    });
    list.set(ctx, [Tag { label: "a", noise: 2 }]);
    pair.set(ctx, (Tag { label: "a", noise: 2 }, 1));
    assert.equal(seen.noted(), [2]);
    pair.set(ctx, (Tag { label: "a", noise: 2 }, 5));
    assert.equal(seen.noted(), [2, 6]);
}

test "every write to a type with no Equal fires" {
    let ctx = context { Ui: headless(), Watch: observer() };
    let loose = signal(ctx, Loose { tag: Tag { label: "a", noise: 1 } });
    let plain = signal(ctx, Plain { value: 1 });
    let seen = recorder();
    watch(ctx, fn(s) => {
        let _ = seen.note(loose.get(s).tag.noise + plain.get(s).value);
        ()
    });
    loose.set(ctx, Loose { tag: Tag { label: "a", noise: 2 } });
    plain.set(ctx, Plain { value: 1 });
    assert.equal(seen.noted(), [2, 3, 3]);
    plain.set(ctx, Plain { value: 4 });
    assert.equal(seen.noted(), [2, 3, 3, 6]);
}

test "a recursive type with no Equal" {
    let ctx = context { Ui: headless(), Watch: observer() };
    let cell = signal(ctx, Tree.Node([.Leaf(Tag { label: "a", noise: 1 })]));
    let seen = recorder();
    watch(ctx, fn(s) => {
        let _ = cell.get(s);
        let _ = seen.note(1);
        ()
    });
    cell.set(ctx, Tree.Node([.Leaf(Tag { label: "a", noise: 7 })]));
    assert.equal(seen.noted(), [1, 1]);
    cell.set(ctx, Tree.Node([.Leaf(Tag { label: "b", noise: 7 }), .Node([])]));
    assert.equal(seen.noted(), [1, 1, 1]);
}

test "a value holding a function" {
    let ctx = context { Ui: headless(), Watch: observer() };
    let f = fn(x: Int) => x + 1;
    let cell = signal(ctx, Held { tag: Tag { label: "a", noise: 1 }, run: f });
    let seen = recorder();
    watch(ctx, fn(s) => {
        let _ = seen.note(cell.get(s).tag.noise);
        ()
    });
    cell.set(ctx, Held { tag: Tag { label: "b", noise: 2 }, run: f });
    assert.equal(seen.noted(), [1, 2]);
}
"#;

/// A signal decides whether a write changed anything with the type's `Equal`,
/// hand-written or derived. Every write to a type with no `Equal` fires.
#[test]
fn a_signal_compares_with_the_types_equal_on_every_backend() {
    let repo = repository("signals", SIGNALS);
    for (backend, status, stdout, stderr) in every_backend(&repo) {
        assert!(
            status == 0 && stdout.contains("7 passed, 0 failed"),
            "{backend}:\n{stdout}\n{stderr}"
        );
    }
}

const CALLED_ONCE: &str = r#"from "core/testing/assert" import * as assert;
from "platform/effect" import { Ui, Watch };
from "platform/effect/testing" import { headless, observer, recorder };
from "ui/signal" import { signal, watch };

// Equal by label alone.
struct Tag {
    label: Str,
    noise: Int,
}

impl Equal for Tag {
    fn equal(self, other: Tag): Bool {
        self.label == other.label
    }
}

test "an Equal the program calls once is still the signal's" {
    let same = Tag { label: "a", noise: 1 } == Tag { label: "a", noise: 2 };
    let ctx = context { Ui: headless(), Watch: observer() };
    let cell = signal(ctx, Tag { label: "a", noise: 1 });
    let seen = recorder();
    watch(ctx, fn(s) => {
        let _ = seen.note(cell.get(s).noise);
        ()
    });
    cell.set(ctx, Tag { label: "a", noise: 2 });
    cell.set(ctx, Tag { label: "b", noise: 3 });
    assert.equal(seen.noted(), [1, 3]);
    assert.isTrue(same);
}
"#;

/// A type's `Equal` that the program calls in one place is pasted there, body
/// and all, and a signal over the type still compares with it.
#[test]
fn an_equal_called_once_still_decides_a_signals_write_on_every_backend() {
    let repo = repository("called_once", CALLED_ONCE);
    for (backend, status, stdout, stderr) in every_backend(&repo) {
        assert!(
            status == 0 && stdout.contains("1 passed, 0 failed"),
            "{backend}:\n{stdout}\n{stderr}"
        );
    }
}

const MAPS: &str = r#"from "core/testing/assert" import * as assert;
from "core/orderedmap" import * as ordmap;
from "core/orderedmap" import { OrderedMap };
from "platform/effect" import { Allocator, Ui, Watch };
from "platform/effect/testing" import { alloc, headless, observer, recorder };
from "ui/signal" import { signal, watch };

// No `Show` and no `Equal`, so neither of the map's own applies to a map of it.
struct Item {
    weight: Int,
}

struct Bag {
    items: OrderedMap<Int, Item>,
}

struct Secret {
    value: Str,
}

impl Show for Secret {
    fn show<C: Allocator>(self, ctx: C): Str {
        "***"
    }
}

struct Vault {
    secrets: OrderedMap<Int, Secret>,
}

fn weight(bag: Bag, key: Int): Int {
    bag.items.get(key).map(fn(item) => item.weight).withDefault(0)
}

test "some unwraps a bag" {
    let held: Option<Bag> = .Some(Bag { items: ordmap.empty() });
    assert.equal(weight(assert.some(held), 1), 0);
}

test "a bag in a signal" {
    let ctx = context { Ui: headless(), Watch: observer() };
    let cell = signal(ctx, Bag { items: ordmap.empty() });
    let seen = recorder();
    watch(ctx, fn(s) => {
        let _ = seen.note(weight(cell.get(s), 1));
        ()
    });
    cell.set(ctx, Bag { items: ordmap.empty().insert(alloc(), 1, Item { weight: 4 }) });
    assert.equal(seen.noted(), [0, 4]);
}

test "a map whose values show renders through the map's Show" {
    assert.none(.Some(Vault { secrets: ordmap.empty().insert(alloc(), 1, Secret { value: "hunter2" }) }));
}
"#;

/// A map's `Show` and `Equal` need its values' (#269). Where the values have
/// none, a report or a signal walks the map as it walks any type with no
/// `impl`, rather than calling one that does not apply. Where they have one,
/// the map's own renders it.
#[test]
fn a_map_whose_values_lack_show_or_equal_is_walked_on_every_backend() {
    let repo = repository("maps", MAPS);
    for (backend, status, stdout, stderr) in every_backend(&repo) {
        let context = format!("{backend}:\n{stdout}\n{stderr}");
        assert_eq!(status, 1, "{context}");
        assert!(stdout.contains("2 passed, 1 failed"), "{context}");
        assert!(
            stdout.contains("actual:   .Some(Vault { secrets: {1: ***} })\n"),
            "{context}"
        );
        assert!(!stdout.contains("hunter2"), "{context}");
    }
}

const UNMET_BOUNDS: &str = r#"from "core/actor" import { Address };
from "core/orderedmap" import * as ordmap;
from "core/orderedmap" import { OrderedMap };
from "core/testing/assert" import * as assert;
from "platform/effect" import { Ui, Watch };
from "platform/effect/testing" import { alloc, headless, observer, recorder };
from "ui/signal" import { signal, watch };

derive Equal, Show for Wrap;
struct Wrap<T> {
    weight: Int,
    inner: T,
}

// No `Show` or `Equal`, and an address holds functions.
struct Plain<C> {
    to: Address<C, Int, Int, Int>,
}

struct Bag<C> {
    items: OrderedMap<Int, Wrap<Plain<C>>>,
}

fn empty<C>(): Bag<C> {
    Bag { items: ordmap.empty() }
}

fn weight<C>(bag: Bag<C>, key: Int): Int {
    bag.items.get(key).map(fn(item) => item.weight).withDefault(0)
}

fn weighOne<C>(ctx: C): Int {
    let bag: Option<Bag<C>> = .Some(empty());
    weight(assert.some(bag), 1)
}

// No `Show` either, and nothing in it is a function.
struct Count {
    n: Int,
}

struct Tally {
    counts: OrderedMap<Str, Count>,
}

test "a bag of addresses weighs nothing" {
    assert.equal(weighOne(alloc()), 0);
}

test "a signal of addresses" {
    let ctx = context { Ui: headless(), Watch: observer() };
    let cell = signal(ctx, empty());
    let seen = recorder();
    watch(ctx, fn(s) => {
        let _ = seen.note(weight(cell.get(s), 1));
        ()
    });
    cell.set(ctx, empty());
    assert.equal(seen.noted().length() > 0, true);
}

test "a map whose values have no Show" {
    let tally: Option<Tally> = .None;
    let _ = assert.some(tally);
}

test "a map of them that fails" {
    let tally = Tally { counts: ordmap.empty().insert(alloc(), "a", Count { n: 1 }) };
    assert.none(.Some(tally));
}
"#;

/// A failure report and a signal reach a hand-written `impl` whose bounds the
/// type does not meet, such as `OrderedMap`'s `Show` over values with none.
/// Each compiles on every backend and agrees on what it prints (#270).
#[test]
fn a_hand_written_impl_whose_bounds_fail_is_walked_by_shape_on_every_backend() {
    let repo = repository("unmet-bounds", UNMET_BOUNDS);
    let mut printed = Vec::new();
    for (backend, status, stdout, stderr) in every_backend(&repo) {
        let context = format!("{backend}:\n{stdout}\n{stderr}");
        assert_eq!(status, 1, "{context}");
        assert!(stdout.contains("2 passed, 2 failed"), "{context}");
        assert!(
            stdout.contains("assert.some failed\n    actual:   .None\n"),
            "{context}"
        );
        let failure = stdout
            .split("assert.none failed")
            .nth(1)
            .unwrap_or_default();
        let shown = failure.lines().nth(1).unwrap_or_default().to_string();
        assert!(shown.contains("Count { n: 1 }"), "{context}");
        printed.push((backend, shown));
    }
    for (backend, shown) in &printed {
        assert_eq!(
            shown, &printed[0].1,
            "{backend} disagrees with {}",
            printed[0].0
        );
    }
}

const WIDE: &str = r#"from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator };

struct Secret {
    value: Str,
}

impl Show for Secret {
    fn show<C: Allocator>(self, ctx: C): Str {
        "***"
    }
}

// Too wide to travel in registers, and reaching a hand-written `Show`.
struct Wide {
    secret: Secret,
    a: Str,
    b: Str,
    c: Str,
    d: Str,
    e: Str,
    f: Str,
    g: Str,
    h: Str,
    i: Str,
    j: Str,
    k: Str,
}

fn wide(on: Bool): Option<Wide> {
    if (on) {
        .Some(Wide { secret: Secret { value: "hunter2" }, a: "a", b: "b", c: "c", d: "d", e: "e", f: "f", g: "g", h: "h", i: "i", j: "j", k: "k" })
    } else {
        .None
    }
}

fn result(on: Bool): Result<Wide, Secret> {
    match (wide(on)) {
        .Some(w) => .Ok(w),
        .None => .Err(Secret { value: "swordfish" }),
    }
}

test "some" {
    assert.equal(assert.some(wide(true)).k, "k");
}

test "ok" {
    assert.equal(assert.ok(result(true)).a, "a");
}

test "none is not some" {
    let _ = assert.some(wide(false));
}

test "an error is not ok" {
    let _ = assert.ok(result(false));
}
"#;

/// A value too wide for registers, whose type reaches a hand-written `Show`,
/// comes out of `assert.some` and `assert.ok`, and their failures render
/// through that `Show`.
#[test]
fn a_wide_value_reaching_a_hand_written_show_comes_out_of_an_assertion_on_every_backend() {
    let repo = repository("wide", WIDE);
    let expected = [
        "  assert.some failed\n    actual:   .None\n",
        "  assert.ok failed\n    actual:   ***\n",
    ];
    for (backend, status, stdout, stderr) in every_backend(&repo) {
        let context = format!("{backend}:\n{stdout}\n{stderr}");
        assert_eq!(status, 1, "{context}");
        assert!(stdout.contains("2 passed, 2 failed"), "{context}");
        assert!(!stdout.contains("swordfish"), "{context}");
        for line in expected {
            assert!(
                stdout.contains(line),
                "{backend}: missing\n{line}\nin\n{stdout}\n{stderr}"
            );
        }
    }
}

const MIXED: &str = r#"from "core/testing/assert" import * as assert;
from "core/orderedmap" import * as ordmap;
from "core/orderedmap" import { OrderedMap };
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };

// No `Show`, so the map's own doesn't apply to a map of it.
struct Item {
    weight: Int,
}

struct Secret {
    value: Str,
}

impl Show for Secret {
    fn show<C: Allocator>(self, ctx: C): Str {
        "***"
    }
}

// One map whose values have a `Show`, and one whose values have none.
struct Shelf {
    secrets: OrderedMap<Int, Secret>,
    items: OrderedMap<Int, Item>,
}

test "a shelf that fails" {
    let shelf = Shelf {
        secrets: ordmap.empty().insert(alloc(), 1, Secret { value: "hunter2" }),
        items: ordmap.empty().insert(alloc(), 2, Item { weight: 4 }),
    };
    assert.none(.Some(shelf));
}
"#;

/// A report of a type with one field whose hand-written `Show` applies and one
/// whose doesn't renders the first through it and walks the second by shape.
#[test]
fn a_type_mixing_maps_that_show_and_maps_that_dont_is_reported_on_every_backend() {
    let repo = repository("mixed", MIXED);
    let mut printed = Vec::new();
    for (backend, status, stdout, stderr) in every_backend(&repo) {
        let context = format!("{backend}:\n{stdout}\n{stderr}");
        assert_eq!(status, 1, "{context}");
        assert!(stdout.contains("0 passed, 1 failed"), "{context}");
        let failure = stdout
            .split("assert.none failed")
            .nth(1)
            .unwrap_or_default();
        let shown = failure.lines().nth(1).unwrap_or_default().to_string();
        assert!(shown.contains("secrets: {1: ***}"), "{context}");
        assert!(shown.contains("Item { weight: 4 }"), "{context}");
        assert!(!stdout.contains("hunter2"), "{context}");
        printed.push((backend, shown));
    }
    for (backend, shown) in &printed {
        assert_eq!(
            shown, &printed[0].1,
            "{backend} disagrees with {}",
            printed[0].0
        );
    }
}

const SHAPELESS: &str = r#"from "core/testing/assert" import * as assert;
from "core/testing/check" import * as check;
from "core/orderedmap" import * as ordmap;
from "platform/effect" import { Allocator };
from "platform/effect/testing" import { alloc };

struct Secret {
    value: Str,
}

impl Show for Secret {
    fn show<C: Allocator>(self, ctx: C): Str {
        "***"
    }
}

struct Held {
    secret: Secret,
    run: fn(Int) => Int,
}

enum Action {
    Run(fn(Int) => Int),
    Keep(Secret),
}

enum Chain {
    End,
    Link(fn(Int) => Int, Chain),
}

struct Boxed<T> {
    inner: T,
}

fn one(): Secret {
    Secret { value: "hunter2" }
}

test "a tuple" {
    assert.isEmpty([(1, fn(x: Int) => x + 1)]);
}

test "a tuple with a secret" {
    assert.isEmpty([(one(), fn(x: Int) => x + 1)]);
}

test "a struct" {
    assert.isEmpty([Held { secret: one(), run: fn(x: Int) => x + 1 }]);
}

test "an enum" {
    assert.isEmpty([Action.Run(fn(x: Int) => x + 1), Action.Keep(one())]);
}

test "a bare function" {
    assert.none(.Some(fn(x: Int) => x + 1));
}

test "ok" {
    let r: Result<Int, fn(Int) => Int> = .Err(fn(x: Int) => x + 1);
    let _ = assert.ok(r);
}

test "a recursive type" {
    assert.isEmpty([Chain.Link(fn(x: Int) => x + 1, .End)]);
}

test "a generic struct" {
    assert.isEmpty([Boxed { inner: fn(x: Int) => x + 1 }]);
}

test "a map" {
    assert.none(.Some(ordmap.empty().insert(alloc(), 1, fn(x: Int) => x + 1)));
}

test "a property's counterexample" {
    check.forAll(fn(g) => ((one(), fn(x: Int) => x + 1), g), fn(_s) => false);
}

test "a context" {
    let ctx = context { Allocator: alloc() };
    assert.none(.Some(ctx));
}
"#;

/// A failing assertion whose value holds a function or a context renders it
/// as `<function>` or `<context>`, never its code, and still renders every
/// hand-written `Show` beside it.
#[test]
fn a_failing_assert_on_a_value_holding_a_function_hides_it_on_every_backend() {
    let repo = repository("shapeless", SHAPELESS);
    let expected = [
        "    actual:   [(1, <function>)]\n",
        "    actual:   [(***, <function>)]\n",
        "    actual:   [Held { secret: ***, run: <function> }]\n",
        "    actual:   [.Run(<function>), .Keep(***)]\n",
        "  assert.none failed\n    actual:   .Some(<function>)\n",
        "  assert.ok failed\n    actual:   <function>\n",
        "    actual:   [.Link(<function>, .End)]\n",
        "    actual:   [Boxed { inner: <function> }]\n",
        "  assert.none failed\n    actual:   .Some({1: <function>})\n",
        "case: (***, <function>) })\n",
        "    actual:   .Some(<context>)\n",
    ];
    for (backend, status, stdout, stderr) in every_backend(&repo) {
        let context = format!("{backend}:\n{stdout}\n{stderr}");
        assert_eq!(status, 1, "{context}");
        assert!(stdout.contains("0 passed, 11 failed"), "{context}");
        assert!(
            !stdout.contains("hunter2") && !stdout.contains("x + 1") && !stdout.contains("=>"),
            "{context}"
        );
        for line in expected {
            assert!(
                stdout.contains(line),
                "{backend}: missing\n{line}\nin\n{stdout}\n{stderr}"
            );
        }
    }
}

const COLLECTIONS: &str = r#"from "core/bigint" import * as bigint;
from "core/heap" import * as heap;
from "core/map" import * as map;
from "core/map" import { Map };
from "core/orderedmap" import * as ordmap;
from "core/orderedset" import * as ordset;
from "core/queue" import * as queue;
from "core/set" import * as set;
from "core/testing/assert" import * as assert;
from "platform/effect/testing" import { alloc };

struct Count {
    n: Int,
}

derive Equal, Hash for Point;
struct Point {
    x: Int,
}

struct Tally {
    counts: Map<Str, Int>,
}

test "a map" {
    let m = map.empty<Str, Int>().insert(alloc(), "b", 2).insert(alloc(), "a", 1);
    assert.equalWith(alloc(), m, m, fn(c, a, b) => false);
}

test "a map whose values have no Show" {
    assert.none(.Some(map.empty<Str, Count>().insert(alloc(), "a", Count { n: 1 })));
}

test "a map inside a type with no Show" {
    assert.none(.Some(Tally { counts: map.empty<Str, Int>().insert(alloc(), "z", 26) }));
}

test "a set" {
    assert.none(.Some(set.of(alloc(), [3, 1])));
}

test "a set whose members have no Show" {
    assert.none(.Some(set.of(alloc(), [Point { x: 7 }])));
}

test "an ordered map whose values have no Show" {
    assert.none(.Some(ordmap.empty().insert(alloc(), "o", Count { n: 5 })));
}

test "an ordered set" {
    assert.none(.Some(ordset.of(alloc(), [30, 10, 20])));
}

test "a heap" {
    assert.none(.Some(heap.of(alloc(), [8, 4, 6])));
}

test "a queue" {
    assert.none(.Some(queue.of([40, 50]).pushFront(alloc(), 30)));
}

test "a big integer" {
    assert.none(.Some(bigint.of(123456789)));
}
"#;

/// A failing assertion renders a collection by its entries, in its iteration
/// order, and never by the fields it is stored in. The same holds where the
/// entries have no `Show`, and where the collection sits in a type with none.
#[test]
fn a_failing_assert_renders_a_collection_by_its_entries_on_every_backend() {
    let repo = repository("collections", COLLECTIONS);
    let expected = [
        "    actual:   {b: 2, a: 1}\n    expected: {b: 2, a: 1}\n",
        "    actual:   .Some({a: Count { n: 1 }})\n",
        "    actual:   .Some(Tally { counts: {z: 26} })\n",
        "    actual:   .Some([3, 1])\n",
        "    actual:   .Some([Point { x: 7 }])\n",
        "    actual:   .Some({o: Count { n: 5 }})\n",
        "    actual:   .Some([10, 20, 30])\n",
        "    actual:   .Some([4, 6, 8])\n",
        "    actual:   .Some([30, 40, 50])\n",
        "    actual:   .Some(123456789)\n",
    ];
    for (backend, status, stdout, stderr) in every_backend(&repo) {
        let context = format!("{backend}:\n{stdout}\n{stderr}");
        assert_eq!(status, 1, "{context}");
        assert!(stdout.contains("0 passed, 10 failed"), "{context}");
        for line in expected {
            assert!(
                stdout.contains(line),
                "{backend}: missing\n{line}\nin\n{stdout}\n{stderr}"
            );
        }
    }
}
