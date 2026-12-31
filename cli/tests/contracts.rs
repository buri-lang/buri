//! End-to-end tests for Buri's contract language surface: syntax, formatting,
//! semantic checks, runtime invariant/requires/ensures guards, JS boundary
//! crossings, and `BUILD.buri` `proofs` declarations.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "integration test harness"
)]

use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "buri-contracts-e2e-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let me = Self { root };
        me.write("REPO.buri", "");
        me
    }

    fn write(&self, rel: &str, content: &str) {
        let p = self.root.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(p, content).unwrap();
    }

    fn buri(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_buri"))
            .args(args)
            .current_dir(&self.root)
            .output()
            .expect("spawn buri")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn assert_ok(label: &str, out: &Output) {
    assert!(
        out.status.success(),
        "{label} failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

fn assert_fails(label: &str, out: &Output) {
    assert!(
        !out.status.success(),
        "{label} unexpectedly succeeded:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
fn format_and_parse_all_contract_constructs() {
    let s = Scratch::new("format-all");
    s.write("lib/m/BUILD.buri", "library {}\n");
    s.write(
        "lib/m/lib.buri",
        r#"export struct EmptyWithInv {
    invariant (true),
}

export struct EmptyNoInv {}

export struct Counter {
    export val: Int,
    invariant (self.val >= 0),
    transition (old.val <= new.val),
}

export fn inc(c: Counter): Counter
    requires nonneg (c.val >= 0)
    ensures grew (return.val == old(c.val) + 1)
    decreases m (0)
    onCrash durable (true)
{
    Counter { val: c.val + 1 }
}

export fn unnamed(x: Int): Int
    requires (forall (i: Int) (i == i))
    ensures (forall (i: Int) (i >= 0 && i < 2 => return >= x))
    onCrash (true)
{
    x
}

export fn idCounter(c: Counter): Counter {
    c
}

refinement Empty {}

refinement NonEmptyProj {
    project(c: Counter, x: Int): Int {
        c.val + x
    }
}

refinement FullFmt {
    project(): Int {}
    init zero(): Counter { val: 0 } => 0;
    init zeroEns()
        ensures (true);
    step keep(c: Counter)
        requires (c.val >= 0): idCounter(c) => c.val;
    step keepEns(c: Counter)
        requires (c.val >= 0)
        ensures (c.val >= 0);
    internal noop(c: Counter)
        requires (c.val >= 0)
        decreases (c.val): c;
    internal noopNoDec(c: Counter): c;
}
"#,
    );

    let out = s.buri(&["format", "lib/m/lib.buri"]);
    assert_ok("format", &out);
    let formatted = std::fs::read_to_string(s.root.join("lib/m/lib.buri")).unwrap();
    assert!(formatted.contains("invariant (self.val >= 0)"));
    assert!(formatted.contains("transition (old.val <= new.val)"));
    assert!(formatted.contains("decreases m (0)"));
    assert!(formatted.contains("onCrash durable (true)"));
    assert!(formatted.contains("refinement Empty {}"));
    assert!(formatted.contains("refinement FullFmt"));

    // Parse recovery errors for refinement blocks and reserved `unreachable`.
    for (label, src) in [
        ("unclosed-eof", "refinement Unclosed {\n"),
        (
            "bad-internal-ident",
            "export struct S { export x: Int }\nrefinement R {\n    internal bad(s: S) notdecreases: s;\n}\n",
        ),
        (
            "reserved-unreachable",
            "export fn bad(): Int { unreachable }\n",
        ),
    ] {
        let p = Scratch::new(&format!("parse-err-{label}"));
        p.write("lib/m/BUILD.buri", "library {}\n");
        p.write("lib/m/lib.buri", src);
        let out = p.buri(&["build", "//lib/m"]);
        assert_fails(label, &out);
    }
}

#[test]
fn contract_semantic_checks_and_errors() {
    // 1. Valid contracts: structural recursion on enum & array rest, map/set in contract,
    //    ghost-omitted allocator in contract, refinement with tuple & ctx params, struct with Map<K, Inv>.
    let s = Scratch::new("sem-valid");
    s.write(
        "lib/m/BUILD.buri",
        r#"library {
    proofs {
        sources: ["proofs/dummy.lean"]
        guarantees: ["foo"]
    }
}
"#,
    );
    s.write("lib/m/proofs/dummy.lean", "-- placeholder\n");
    s.write(
        "lib/m/lib.buri",
        r#"from "core/map" import { Map };
from "core/set" import { Set };
from "platform/effect" import { Allocator };

export enum Tree {
    Leaf(Int),
    Node(Tree, Tree),
}

export fn treeSum(t: Tree): Int {
    match (t) {
        .Leaf(v) => v,
        .Node(l, r) => treeSum(l) + treeSum(r),
    }
}

export fn listSum(xs: [Int]): Int {
    match (xs) {
        [] => 0,
        [h, ..rest] => h + listSum(rest),
    }
}

export fn boundedRec(n: Int): Int
    requires (n >= 0)
    recurses (n decreases)
    terminates (n <= 0)
{
    if (n <= 0) { 0 } else { 1 + boundedRec(n - 1) }
}

export fn callTree(t: Tree): Int
    ensures (return == treeSum(t) + treeSum(t))
{
    treeSum(t) + treeSum(t)
}

fn pureLeaf(x: Int): Int { x }
fn helperWithEns(x: Int): Int
    ensures (return == x)
{ x }
fn callPureLeaf(x: Int): Int { pureLeaf(x) + helperWithEns(x) }
export fn usePureLeaf(x: Int): Int
    ensures (return == callPureLeaf(x))
{
    callPureLeaf(x)
}

export fn callList(xs: [Int]): Int
    ensures (return == listSum(xs))
{
    listSum(xs)
}

export fn allocHelper<C: Allocator, T: Equal>(ctx: C, a: T, b: T): Bool {
    let _ = ctx;
    a == b
}

export fn useGhostAlloc(x: Int): Int
    ensures (allocHelper(x, return))
{
    x
}

export fn useMapSet<C: Allocator>(ctx: C, m: Map<Int, Int>, st: Set<Int>): Bool
    ensures (m.has(1) || st.has(1) || true)
{
    let _ = ctx;
    m.has(1) || st.has(1)
}

export trait PureCheck {
    fn ok(self): Bool;
}

export fn pureTraitInContract<T: PureCheck>(x: T, n: Int): Int
    requires (x.ok())
    ensures (boundedRec(0) == 0)
{
    let old = fn(v: Int): Int => v;
    let invarians = old(n);
    let refinemexx = invarians;
    let unreachaxxx = refinemexx;
    unreachaxxx
}

export struct FieldNamedTransition {
    transition: Int,
}

export struct Pos {
    export x: Int,
    invariant (self.x > 0),
}
derive Equal for Pos;

export struct Table {
    export items: Map<Int, Pos>,
}

export struct PlainTable {
    export items: Map<Int, Int>,
    export count: Int,
}

export struct HasResultPos {
    export r: Result<Int, Pos>,
}

export fn mkTable(m: Map<Int, Pos>): Table { Table { items: m } }
export fn mkPlainTable(m: Map<Int, Int>): PlainTable { PlainTable { items: m, count: 0 } }
export fn mkPos(): Pos { Pos { x: 1 } }
export fn mkHasRes(r: Result<Int, Pos>): HasResultPos { HasResultPos { r: r } }

export struct FlagsWithInv {
    export a: Bool,
    export b: Bool,
    invariant (self.a || !self.b),
}

export fn stepTuple(p: Pos): (Pos, Int) {
    (Pos { x: p.x + 1 }, p.x)
}

refinement PosRef<C: Allocator> {
    project(ctx: C, p: Pos): Int {
        let _ = ctx;
        p.x
    }

    init mk(ctx: C): Pos { x: 1 } => 1;
    init mkEns(ctx: C)
        ensures (true);
    step bump(ctx: C, p: Pos)
        requires (p.x > 0): stepTuple(p) => (p.x + 1, p.x);
    step bumpEns(ctx: C, p: Pos)
        requires (p.x > 0)
        ensures (p.x > 0);
    internal stay(ctx: C, p: Pos)
        requires (p.x > 0)
        decreases (p.x): p;
    internal stayNoDec(ctx: C, p: Pos): p;
    internal stayWithEff(eff: C, p: Pos): p;
    step tripleStep(ctx: C, p: Pos): (p, 1, 2) => (p.x, 1, 2);
}

refinement NoProj<C: Allocator> {
    init z(ctx: C): Pos { x: 1 } => 1;
    step s(ctx: C, p: Pos): (p, 1, 2) => (1, 1, 2);
    internal noState(ctx: C): Pos { x: 1 };
    internal withEffAndVal(eff: C, p: Pos): p;
}
"#,
    );
    let out = s.buri(&["build", "//lib/m"]);
    assert_ok("sem-valid", &out);

    // 2. Semantic error cases in contracts.
    let error_cases: &[(&str, &str)] = &[
        (
            "context-expr-in-contract",
            r#"export fn f(x: Int): Int
    requires ({ let _ = context {}; x >= 0 })
{ x }
"#,
        ),
        (
            "context-call-in-contract",
            r#"context MyCtx {}
export fn f(x: Int): Int
    requires ({ let _ = MyCtx(); x >= 0 })
{ x }
"#,
        ),
        (
            "old-outside-ensures",
            r#"export fn f(x: Int): Int
    requires (old(x) >= 0)
{ x }
"#,
        ),
        (
            "return-inside-old",
            r#"export fn f(x: Int): Int
    ensures (old(return) == x)
{ x }
"#,
        ),
        (
            "old-wrong-arity",
            r#"export fn f(x: Int, y: Int): Int
    ensures (old(x, y) == x)
{ x }
"#,
        ),
        (
            "try-in-contract",
            r#"export fn f(r: Result<Int, Str>): Bool
    ensures (r? == 0 || true)
{ true }
"#,
        ),
        (
            "effect-fn-in-contract",
            r#"from "platform/effect" import { Stdout };
fn logIt<C: Stdout>(ctx: C): Bool { let _ = ctx; true }
export fn f<C: Stdout>(ctx: C): Int
    requires (logIt(ctx))
{ 0 }
"#,
        ),
        (
            "effect-trait-in-contract",
            r#"from "platform/effect" import { Stdout };
export fn f<C: Stdout>(ctx: C): Int
    requires ({ let _ = ctx.write("hi"); true })
{ 0 }
"#,
        ),
        (
            "dup-recurses-and-terminates",
            r#"export fn f(n: Int): Int
    recurses (n decreases)
    recurses (n decreases)
    terminates (n <= 0)
    terminates (n <= 0)
{ if (n <= 0) { 0 } else { f(n - 1) } }
"#,
        ),
        (
            "non-int-recurses",
            r#"export fn f(b: Bool): Int
    recurses (b decreases)
    terminates (b)
{ if (b) { 0 } else { f(true) } }
"#,
        ),
        (
            "non-terminating-in-contract",
            r#"fn loopForever(n: Int): Int { loopForever(n) }
export fn f(n: Int): Int
    ensures (loopForever(n) == 0)
{ 0 }
"#,
        ),
        (
            "mutual-recursion-in-contract",
            r#"fn ping(n: Int): Int { pong(n) }
fn pong(n: Int): Int { ping(n) }
export fn f(n: Int): Int
    ensures (ping(n) == 0)
{ 0 }
"#,
        ),
        (
            "invariant-derive-from-json",
            r#"from "core/json" import { FromJson };
export struct S {
    export x: Int,
    invariant (self.x > 0),
}
derive FromJson for S;
"#,
        ),
        (
            "invariant-derive-flags",
            r#"from "core/flags" import { Flags };
export struct Mode {
    export a: Bool,
    export b: Bool,
    invariant (self.a || !self.b),
}
derive Flags for Mode;
"#,
        ),
        (
            "dup-decreases-and-recurses",
            r#"export fn f(n: Int): Int
    decreases (n)
    decreases (n)
{ if (n <= 0) { 0 } else { f(n - 1) } }
"#,
        ),
        (
            "error-ty-recurses",
            r#"export fn f(n: Int): Int
    recurses (unknownVar decreases)
    terminates (n <= 0)
{ if (n <= 0) { 0 } else { f(n - 1) } }
"#,
        ),
        (
            "ghost-alloc-with-extra-effect",
            r#"from "platform/effect" import { Allocator, Stdout };
fn both<C: Allocator + Stdout>(ctx: C, x: Int): Bool { let _ = ctx; x >= 0 }
export fn f(x: Int): Int
    requires (both(x))
{ x }
"#,
        ),
        (
            "transitive-non-terminating-in-contract",
            r#"fn infLoop(n: Int): Int { infLoop(n) }
fn wrapper(n: Int): Int { infLoop(n) }
export fn f(n: Int): Int
    ensures (wrapper(n) == 0)
{ 0 }
"#,
        ),
        (
            "unpaired-recurses-in-contract",
            r#"fn halfRec(n: Int): Int
    recurses (n decreases)
{ if (n <= 0) { 0 } else { halfRec(n - 1) } }
export fn f(n: Int): Int
    ensures (halfRec(n) == 0)
{ 0 }
"#,
        ),
        (
            "non-structural-recursion-shapes",
            r#"export enum Tree {
    Leaf(Int),
    Node(Tree, Tree),
}
fn helper(n: Int): Int { n }
fn badTree(t: Tree, xs: [Int], n: Int): Int {
    let local = n;
    let x1 = match (n + 1) { _ => 0 };
    let x2 = match (local) { _ => 0 };
    let x3 = match (xs) { [..rest] => rest.length(), [] => 0 };
    let x4 = match (xs) { all => all.length() };
    let a = helper(x1 + x2 + x3 + x4);
    match (t) {
        .Leaf(v) => v + a,
        .Node(l, r) => badTree(t, xs, n) + helper(0) + match (l) { _ => 0 } + match (r) { _ => 0 },
    }
}
export fn f(t: Tree, xs: [Int], n: Int): Int
    ensures (badTree(t, xs, n) == 0)
{ 0 }
"#,
        ),
        (
            "dec-only-in-contract",
            r#"export fn decOnly(n: Int): Int
    decreases (n)
{
    if (n <= 0) { 0 } else { decOnly(n - 1) }
}
export fn callDecOnly(n: Int): Int
    ensures (return == decOnly(n))
{
    decOnly(n)
}
"#,
        ),
        (
            "parser-edge-recovery",
            r#"export fn badRecovery(x: Int): Int
    requires (x >= 0)
    unknownClause (x >= 0)
{
    let y = ;
    let _ = (1 + refinement);
    x + y
}
type MissingRhs =
refinement AfterRecovery {}
export enum UnclosedVariant {
    V { a: Int,
fn nextFn(): Int { 0 }
"#,
        ),
    ];

    for (label, src) in error_cases {
        let e = Scratch::new(&format!("sem-err-{label}"));
        e.write("lib/m/BUILD.buri", "library {}\n");
        e.write("lib/m/lib.buri", src);
        let out = e.buri(&["build", "//lib/m"]);
        assert_fails(label, &out);
    }
}

#[test]
fn runtime_invariant_guards_and_boundary_crossings() {
    // Native binary exercising struct invariant runtime abort, tuple/enum invariant
    // guards, cached invariant guard fn, internal proof-only requires/invariant,
    // and ArrayRest::Bound monomorphization.
    let s = Scratch::new("native-guards");
    s.write(
        "cmd/app/BUILD.buri",
        r#"binary {
    outputs: [{ platform: "native" }]
}
"#,
    );
    s.write(
        "cmd/app/main.buri",
        r#"from "native" import { NativeHost };

struct InnerBox {
    x: Int,
}

export struct Pos {
    export x: Int,
    invariant (InnerBox { x: self.x }.x > 0),
}

export enum MaybePos {
    Empty,
    Full(Pos),
}

struct InternalProof {
    n: Int,
    invariant (self.n >= 0),
    invariant (forall (i: Int) (0 <= i && i < self.n => i >= 0)),
}

struct OnlyForallProof {
    n: Int,
    invariant (forall (i: Int) (0 <= i && i < self.n => i >= 0)),
}

fn takeInternalProof(p: InternalProof): Int {
    p.n
}

fn internalProofFn(n: Int): Int
    requires (forall (i: Int) (0 <= i && i < n => i >= 0))
{
    let p = InternalProof { n: n };
    let q = OnlyForallProof { n: n };
    takeInternalProof(p) + q.n
}

fn arrayRestInContract(xs: [Int]): Int
    requires (match (xs) {
        [h, ..rest] => h >= 0 && rest.length() >= 0,
        [] => true,
    })
{
    xs.length()
}

fn useGuards(a: Pos, b: Pos, pair: (Int, Pos), m: MaybePos): Int {
    let _ = b;
    let (_, p) = pair;
    match (m) {
        .Empty => a.x + p.x,
        .Full(q) => a.x + p.x + q.x,
    }
}

fn sumRest(xs: [Int]): Int {
    match (xs) {
        [] => 0,
        [h, ..rest] => h + rest.length(),
    }
}

export fn main(host: NativeHost): Result<(), Str> {
    let _ = host;
    let p = Pos { x: 1 };
    let r = useGuards(p, p, (0, p), .Full(p));
    let _ = internalProofFn(2);
    let _ = arrayRestInContract([1, 2, 3]);
    let _ = sumRest([1, 2, 3]);
    if (r == 3) { .Ok(()) } else { .Err("bad") }
}
"#,
    );
    let out = s.buri(&["run", "//cmd/app"]);
    assert_ok("native-guards-ok", &out);

    // Runtime invariant violation aborts cleanly.
    let bad = Scratch::new("native-inv-abort");
    bad.write(
        "cmd/app/BUILD.buri",
        r#"binary {
    outputs: [{ platform: "native" }]
}
"#,
    );
    bad.write(
        "cmd/app/main.buri",
        r#"from "native" import { NativeHost };

export struct Pos {
    export x: Int,
    invariant (self.x > 0),
}

export fn main(host: NativeHost): Result<(), Str> {
    let _ = host;
    let p = Pos { x: -1 };
    let _ = p.x;
    .Ok(())
}
"#,
    );
    let out = bad.buri(&["run", "//cmd/app"]);
    assert_fails("native-inv-abort", &out);

    // JS platform boundary crossings: valid crossings (`Pos`, `[Int]`, JS effect returning `Pos`).
    let js = Scratch::new("js-crossing");
    js.write(
        "lib/types/BUILD.buri",
        "library {\n    visibility: [\"//visibility:public\"]\n}\n",
    );
    js.write(
        "lib/types/lib.buri",
        r#"export struct Pos {
    export x: Int,
    invariant (self.x > 0),
}

export struct Wrap {
    export p: Pos,
    export n: Int,
}

export enum MaybePos {
    Empty,
    Full(Pos),
}
"#,
    );
    js.write(
        "platform/api/BUILD.buri",
        r#"platform {
    dependencies: ["//lib/types"]

    entry {
        name: "api"
        backend: JS
        js: "api.mjs"
        handlers: ["entry", "takeList", "takeStrs", "takeWrap", "takePair", "takeMaybe"]
    }
}
"#,
    );
    js.write(
        "platform/api/platform.buri",
        r#"from "//lib/types" import { Pos, Wrap, MaybePos };
export trait PosSource {
    fn makePos(self): Pos;
}
export struct ApiPos {}
impl PosSource for ApiPos {
    fn makePos(self): Pos;
}
export struct ApiHost {
    export src: ApiPos,
}
export fn entry(host: ApiHost, p: Pos): Int;
export fn takeList(xs: [Int]): [Int];
export fn takeStrs(xs: [Str]): [Str];
export fn takeWrap(w: Wrap): Int;
export fn takePair(pair: (Int, Pos)): Int;
export fn takeMaybe(m: Option<Pos>): Int;
"#,
    );
    js.write(
        "platform/api/api.mjs",
        r#"import { entry, takeList, takeStrs, takeWrap, takePair, takeMaybe } from "buri:program";
export const ApiPos = { makePos: (_self) => ({ x: 1n }) };
export default { entry, takeList, takeStrs, takeWrap, takePair, takeMaybe };
"#,
    );
    js.write(
        "cmd/app/BUILD.buri",
        r#"binary {
    dependencies: ["//lib/types"]
    outputs: [{ platform: "//platform/api" }]
}
"#,
    );
    js.write(
        "cmd/app/main.buri",
        r#"from "//lib/types" import { Pos, Wrap, MaybePos };
from "//platform/api" import { ApiHost, PosSource };
export fn entry(host: ApiHost, p: Pos): Int { let q = host.src.makePos(); p.x + q.x }
export fn takeList(xs: [Int]): [Int] { xs }
export fn takeStrs(xs: [Str]): [Str] { xs }
export fn takeWrap(w: Wrap): Int { w.p.x + w.n }
export fn takePair(pair: (Int, Pos)): Int { let (a, p) = pair; a + p.x }
export fn takeMaybe(m: Option<Pos>): Int { match (m) { .None => 0, .Some(p) => p.x } }
"#,
    );
    let out = js.buri(&["build", "//cmd/app"]);
    assert_ok("js-crossing-build", &out);

    // Rejected JS crossings: flags word, private field, phantom type param,
    // and proof-only (`forall`) requires and struct invariant at JS external boundary.
    for (label, plat_sig, main_src) in [
        (
            "non-crossable-flags-priv-phantom",
            r#"from "//lib/types" import { FlagsStruct, PrivateField, Phantom };
export fn takeFlags(f: FlagsStruct): FlagsStruct;
export fn takePriv(p: PrivateField): PrivateField;
export fn takePhantom(p: Phantom<Int>): Phantom<Int>;
"#,
            r#"from "//lib/types" import { FlagsStruct, PrivateField, Phantom };
export fn takeFlags(f: FlagsStruct): FlagsStruct { f }
export fn takePriv(p: PrivateField): PrivateField { p }
export fn takePhantom(p: Phantom<Int>): Phantom<Int> { p }
"#,
        ),
        (
            "proof-only-requires-at-external-boundary",
            "export fn entry(n: Int): Int;\n",
            r#"export fn entry(n: Int): Int
    requires (forall (i: Int) (i >= 0 && i < n => i >= 0))
{ n }
"#,
        ),
        (
            "proof-only-invariant-at-external-boundary",
            "from \"//lib/types\" import { ProofInv };\nexport fn entry(p: ProofInv): Int;\n",
            r#"from "//lib/types" import { ProofInv };
export fn entry(p: ProofInv): Int { p.n }
"#,
        ),
    ] {
        let b = Scratch::new(label);
        b.write(
            "lib/types/BUILD.buri",
            "library {\n    visibility: [\"//visibility:public\"]\n}\n",
        );
        b.write(
            "lib/types/lib.buri",
            r#"from "core/flags" import { Flags };
export struct FlagsStruct {
    export a: Bool,
    export b: Bool,
}
derive Flags for FlagsStruct;

export struct PrivateField {
    secret: Int,
}

export struct Phantom<T> {
    export tag: Int,
}

export struct ProofInv {
    export n: Int,
    invariant (forall (i: Int) (i >= 0 && i < self.n => i >= 0)),
}
"#,
        );
        let handlers = if label == "non-crossable-flags-priv-phantom" {
            r#"["takeFlags", "takePriv", "takePhantom"]"#
        } else {
            r#"["entry"]"#
        };
        b.write(
            "platform/api/BUILD.buri",
            &format!(
                r#"platform {{
    dependencies: ["//lib/types"]

    entry {{
        name: "api"
        backend: JS
        js: "api.mjs"
        handlers: {handlers}
    }}
}}
"#
            ),
        );
        b.write("platform/api/platform.buri", plat_sig);
        b.write(
            "platform/api/api.mjs",
            "import * as p from \"buri:program\";\nexport default p;\n",
        );
        b.write(
            "cmd/app/BUILD.buri",
            r#"binary {
    dependencies: ["//lib/types"]
    outputs: [{ platform: "//platform/api" }]
}
"#,
        );
        b.write("cmd/app/main.buri", main_src);
        let out = b.buri(&["build", "//cmd/app"]);
        assert_fails(label, &out);
    }

    // Two identical files inside one library exercise `flat::Tree` retagging on parse cache hit.
    let dup = Scratch::new("retag-extras");
    let identical_src = r#"export struct Boxed {
    export x: Int,
    invariant (self.x >= 0),
}
export fn id(b: Boxed): Boxed
    requires (b.x >= 0)
{ b }
refinement R {
    project(b: Boxed): Int { b.x }
    init z(): Boxed { x: 0 } => 0;
}
"#;
    dup.write(
        "lib/a/BUILD.buri",
        "library {\n    sources: [\"a.buri\", \"b.buri\"]\n}\n",
    );
    dup.write(
        "lib/a/lib.buri",
        r#"from "//lib/a/a.buri" import { Boxed as BoxA, id as idA };
from "//lib/a/b.buri" import { Boxed as BoxB, id as idB };
export fn root(): Int {
    idA(BoxA { x: 1 }).x + idB(BoxB { x: 2 }).x
}
"#,
    );
    dup.write("lib/a/a.buri", identical_src);
    dup.write("lib/a/b.buri", identical_src);
    let out = dup.buri(&["build", "//lib/a"]);
    assert_ok("retag-extras", &out);
}
